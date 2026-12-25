"""Synthetic Mach-O command fixtures; never launch or install a service."""
from pathlib import Path
import tempfile
import sys
import unittest
from unittest.mock import patch
import vpn_macos as vpn


@unittest.skipIf(sys.platform == "win32", "Mach-O relocation uses POSIX paths")
class MacPackagingTests(unittest.TestCase):
    def test_launchd_has_fixed_socket_and_executable(self):
        plist = vpn.launch_plist()
        self.assertEqual(plist['UserName'], 'root')
        self.assertEqual(plist['Sockets']['VPN']['SockPathName'], vpn.SOCKET)
        self.assertEqual(plist['ProgramArguments'], ['/Library/rs-termix/rs-termix.app/Contents/MacOS/rs-termix', '--vpn-service'])
        self.assertNotIn('RunAtLoad', plist)
        self.assertNotIn('KeepAlive', plist)
        # Longer than the broker's slowest clean stop (about 21 s), so launchd never kills it mid-teardown.
        self.assertGreaterEqual(plist['ExitTimeOut'], 30)

    def test_only_the_pinned_openvpn_release_is_packaged(self):
        def info(version):
            return '{"formulae": [{"versions": {"stable": "%s"}}]}' % version
        vpn.require_formula(info(vpn.OPENVPN_VERSION))
        for version in ('2.6.14', '2.7.9', '2.7.99', '2.8.0'):
            with self.subTest(version=version), self.assertRaises(ValueError):
                vpn.require_formula(info(version))

    def test_dns_hook_comes_from_the_keg_and_names_no_homebrew_path(self):
        with tempfile.TemporaryDirectory() as temporary:
            keg = Path(temporary).resolve() / 'keg'
            (keg / 'libexec').mkdir(parents=True)
            with self.assertRaises(RuntimeError):
                vpn.dns_updown(keg)
            script = keg / 'libexec/dns-updown'
            script.write_text('#!/bin/sh\n/usr/sbin/scutil\n')
            self.assertEqual(vpn.dns_updown(keg), script)
            script.write_text('. /opt/homebrew/etc/hook\n')
            with self.assertRaises(RuntimeError):
                vpn.dns_updown(keg)
            script.unlink()
            outside = keg.parent / 'dns-updown'
            outside.write_text('#!/bin/sh\n')
            script.symlink_to(outside)
            with self.assertRaises(RuntimeError):
                vpn.dns_updown(keg)

    def test_every_collected_notice_is_installed(self):
        with tempfile.TemporaryDirectory() as temporary:
            root = Path(temporary)
            wanted = ['openvpn/COPYING', 'openvpn/COPYRIGHT.GPL', 'openvpn/source.json',
                      'lib/COPYRIGHT', 'lib/NOTICE', 'lib/Licence', 'lib/LICENSE']
            for name in [*wanted, 'openvpn/openvpn-2.7.10.tar.gz', 'openvpn/openvpn.rb']:
                (root / 'sources' / name).parent.mkdir(parents=True, exist_ok=True)
                (root / 'sources' / name).write_text('fixture')
            vpn.install_notices(root / 'sources', root / 'notices')
            installed = [p.relative_to(root / 'notices').as_posix()
                         for p in (root / 'notices').rglob('*') if p.is_file()]
            self.assertEqual(sorted(installed), sorted(wanted))

    def test_setup_check_covers_both_clients(self):
        script = (vpn.ROOT / 'packaging/macos/check-setup.sh').read_text()
        for word in ('"$vpn/openvpn"', 'dns-updown', '--external-browser', 'OpenVPN 2.7.',
                     'COPYRIGHT.GPL', 'conf="$vpn/openssl.cnf"'):
            self.assertIn(word, script)

    def test_rejects_external_load_commands_after_relocation(self):
        with patch.object(vpn, 'dependencies', return_value=['/opt/homebrew/lib/evil.dylib']):
            with self.assertRaises(RuntimeError):
                vpn.verify_relocated([Path('image')])

    def test_preinstall_preserves_previous_app_and_rejects_collisions(self):
        script = (vpn.ROOT / 'packaging/macos/preinstall').read_text()
        self.assertNotIn('/bin/rm ', script)
        self.assertIn('readlink /Applications/rs-termix.app', script)
        self.assertIn('pkgutil --pkg-info', script)
        self.assertIn('! -user root', script)

    def test_dependencies_keep_paths_with_spaces(self):
        with patch.object(vpn, 'run', return_value='image:\n\t/a path/lib.dylib (compatibility version 1.0.0, current version 1.0.0)\n'):
            self.assertEqual(vpn.dependencies(Path('image')), ['/a path/lib.dylib'])

    def test_resolve_rpath_and_system(self):
        with tempfile.TemporaryDirectory() as temporary:
            directory = Path(temporary).resolve()
            library = directory / 'libtest.dylib'
            library.touch()
            with patch.object(vpn, 'rpaths', return_value=['@loader_path']):
                self.assertEqual(vpn.resolve('@rpath/libtest.dylib', directory / 'app', directory / 'app'), library)
                self.assertIsNone(vpn.resolve('/usr/lib/libSystem.B.dylib', directory / 'app', directory / 'app'))
                with self.assertRaises(RuntimeError):
                    vpn.resolve('@rpath/missing.dylib', directory / 'app', directory / 'app')

    def test_minimum_includes_transitive_dylib(self):
        with patch.object(vpn, 'run', side_effect=['cmd LC_BUILD_VERSION\n minos 12.0\n', 'cmd LC_BUILD_VERSION\n minos 15.0\n cmd LC_SOURCE_VERSION\n version 999.0\n']):
            self.assertEqual(vpn.minimum_version(['app', 'lib']), '15.0')

    def test_recursive_bundle_rewrites_and_signing_is_separate(self):
        with tempfile.TemporaryDirectory() as temporary:
            root = Path(temporary).resolve()
            cellar = root / 'Cellar'
            source = cellar / 'openconnect/1/sbin/openconnect'
            library = cellar / 'tls/2/lib/libtls.dylib'
            source.parent.mkdir(parents=True)
            library.parent.mkdir(parents=True)
            source.write_bytes(b'synthetic app')
            library.write_bytes(b'synthetic library')
            destination = root / 'app/openconnect'
            libdir = root / 'app/lib'
            def deps(image):
                return [str(library)] if image == source else ['/usr/lib/libSystem.B.dylib']
            with patch.object(vpn, 'dependencies', side_effect=deps), patch.object(vpn, 'rpaths', return_value=[]), patch.object(vpn, 'run') as command:
                images, formulae = vpn.bundle_images([(source, destination)], libdir, 'arm64', cellar)
            self.assertEqual(formulae, {'openconnect', 'tls'})
            self.assertEqual(len(images), 2)
            self.assertTrue((libdir / library.name).exists())
            self.assertIn(unittest.mock.call('install_name_tool', '-change', str(library), '@loader_path/lib/libtls.dylib', destination), command.call_args_list)


if __name__ == '__main__':
    unittest.main()
