"""Synthetic packages and command fixtures; no download, elevation or host install."""
import json
from pathlib import Path
import subprocess
import sys
import tempfile
import unittest
from unittest.mock import patch
import zipfile

import vpn_linux as vpn

TARGET = {'distro': 'ubuntu', 'version': '24.04', 'arch': 'x86_64', 'format': 'deb'}


@unittest.skipUnless(sys.platform.startswith("linux"), "Linux private staging and mode checks")
class LinuxVpnTests(unittest.TestCase):
    def fixture(self, root, kind='deb'):
        target = dict(TARGET) if kind == 'deb' else dict(distro='fedora', version='43', arch='x86_64', format='rpm')
        app = root / ('app.' + kind)
        app.write_bytes(b'synthetic rs-termix package')
        upstream = [root / (name + '.' + kind) for name in ('openconnect', 'plugin', 'openvpn', 'ovpn-plugin')]
        for package in upstream:
            package.write_bytes(b'synthetic upstream package ' + package.name.encode())
        names = vpn.expected_names(kind)
        mapping = dict(zip([app.name, *[p.name for p in upstream]], names))
        def metadata(path, package_kind):
            name = mapping.get(path.name)
            if name is None and path.name.startswith('package-'):
                name = names[int(path.stem.split('-')[1])]
            self.assertEqual(package_kind, kind)
            return {'name': name, 'version': '1.2.3-1', 'arch': 'amd64' if kind == 'deb' else 'x86_64'}
        output = root / 'test.run'
        with patch.object(vpn, 'host', return_value=target), patch.object(vpn, 'metadata', side_effect=metadata), patch.object(vpn, 'download', return_value=upstream):
            vpn.build(app, output)
        return output, target, metadata

    def test_archive_is_executable_and_info_needs_no_package_tools(self):
        with tempfile.TemporaryDirectory() as temporary:
            output, _, _ = self.fixture(Path(temporary))
            self.assertTrue(output.stat().st_mode & 0o111)
            result = subprocess.run([sys.executable, '-I', str(output), '--info'], capture_output=True, text=True, check=True)
            manifest = json.loads(result.stdout)
            self.assertEqual([p['name'] for p in manifest['packages']], vpn.expected_names('deb'))
            self.assertEqual(manifest['version'], '24.04')
            with zipfile.ZipFile(output) as archive:
                for package in manifest['packages']:
                    self.assertGreater(len(archive.read(package['file'])), 0)

    def test_one_elevation_only_native_manager_private_paths_and_cleanup(self):
        with tempfile.TemporaryDirectory() as temporary:
            output, target, metadata = self.fixture(Path(temporary))
            staged = []
            def execute(command, **kwargs):
                self.assertEqual(command[:2], ['/usr/bin/pkexec', '/usr/bin/apt-get'])
                self.assertIn('--no-remove', command)
                self.assertNotIn('python3', ' '.join(command))
                staged.extend(Path(arg) for arg in command if arg.endswith('.deb'))
                self.assertEqual(len(staged), 5)
                self.assertIn('APT::Install-Recommends=true', command)
                self.assertEqual(staged[0].parent.stat().st_mode & 0o777, 0o700)
                self.assertTrue(all(path.is_file() and path.is_absolute() for path in staged))
                self.assertEqual(kwargs['cwd'], '/')
                self.assertNotIn('PYTHONPATH', kwargs['env'])
                return subprocess.CompletedProcess(command, 0)
            with patch.object(vpn, 'host', return_value=target), patch.object(vpn, 'metadata', side_effect=metadata), patch.object(vpn, 'installed', return_value=False), patch.object(vpn.os, 'geteuid', return_value=1000), patch.object(vpn.subprocess, 'run', side_effect=execute):
                vpn.install(output)
            self.assertTrue(staged)
            self.assertTrue(all(not path.exists() for path in staged))

    def test_simulation_never_requests_elevation(self):
        with tempfile.TemporaryDirectory() as temporary:
            output, target, metadata = self.fixture(Path(temporary))
            with patch.object(vpn, 'host', return_value=target), patch.object(vpn, 'metadata', side_effect=metadata), patch.object(vpn, 'installed', return_value=False), patch.object(vpn.subprocess, 'run', return_value=subprocess.CompletedProcess([], 0)) as execute:
                vpn.install(output, simulate=True)
            command = execute.call_args.args[0]
            self.assertEqual(command[0], '/usr/bin/apt-get')
            self.assertIn('-s', command)
            self.assertNotIn('/usr/bin/pkexec', command)

    def test_existing_newer_packages_are_not_passed_to_solver(self):
        with tempfile.TemporaryDirectory() as temporary:
            output, target, metadata = self.fixture(Path(temporary))
            with patch.object(vpn, 'host', return_value=target), patch.object(vpn, 'metadata', side_effect=metadata), patch.object(vpn, 'installed', side_effect=[False, True, True, True, True]), patch.object(vpn.os, 'geteuid', return_value=1000), patch.object(vpn.subprocess, 'run', return_value=subprocess.CompletedProcess([], 0)) as execute:
                vpn.install(output)
            self.assertEqual(len([arg for arg in execute.call_args.args[0] if arg.endswith('.deb')]), 1)

    def test_wrong_distribution_version_and_root_refused_before_extraction(self):
        with tempfile.TemporaryDirectory() as temporary:
            output, target, _ = self.fixture(Path(temporary))
            with patch.object(vpn, 'unpack') as unpack:
                for changed in ({**target, 'distro': 'debian'}, {**target, 'version': '22.04'}):
                    with patch.object(vpn, 'host', return_value=changed), self.assertRaises(ValueError):
                        vpn.install(output)
                with patch.object(vpn, 'host', return_value=target), patch.object(vpn.os, 'geteuid', return_value=0), self.assertRaises(ValueError):
                    vpn.install(output)
                unpack.assert_not_called()

    def rewrite(self, original, destination, mutate):
        with zipfile.ZipFile(original) as source:
            entries = {name: source.read(name) for name in source.namelist()}
        mutate(entries)
        with zipfile.ZipFile(destination, 'w') as archive:
            for name, data in entries.items():
                archive.writestr(name, data)

    def test_traversal_extra_entry_and_missing_payload_rejected(self):
        with tempfile.TemporaryDirectory() as temporary:
            root = Path(temporary)
            output, _, _ = self.fixture(root)
            for index, mutate in enumerate((lambda data: data.update({'../escape': b'bad'}), lambda data: data.pop('package-1.deb'))):
                bad = root / f'bad{index}.run'
                self.rewrite(output, bad, mutate)
                with zipfile.ZipFile(bad) as archive:
                    with self.assertRaises((ValueError, KeyError)):
                        vpn.read_manifest(archive)
            self.assertFalse((root.parent / 'escape').exists())

    def test_hash_corruption_rejected_before_any_package_manager(self):
        with tempfile.TemporaryDirectory() as temporary:
            root = Path(temporary)
            output, target, metadata = self.fixture(root)
            bad = root / 'bad.run'
            self.rewrite(output, bad, lambda data: data.update({'package-1.deb': b'x' * len(data['package-1.deb'])}))
            with patch.object(vpn, 'host', return_value=target), patch.object(vpn, 'metadata', side_effect=metadata), patch.object(vpn.os, 'geteuid', return_value=1000), patch.object(vpn.subprocess, 'run') as execute, self.assertRaises(ValueError):
                vpn.install(bad)
            execute.assert_not_called()

    def test_failed_transaction_also_cleans_staging(self):
        with tempfile.TemporaryDirectory() as temporary:
            output, target, metadata = self.fixture(Path(temporary))
            staged = []
            def execute(command, **kwargs):
                staged.extend(Path(arg) for arg in command if arg.endswith('.deb'))
                return subprocess.CompletedProcess(command, 100)
            with patch.object(vpn, 'host', return_value=target), patch.object(vpn, 'metadata', side_effect=metadata), patch.object(vpn, 'installed', return_value=False), patch.object(vpn.os, 'geteuid', return_value=1000), patch.object(vpn.subprocess, 'run', side_effect=execute), self.assertRaises(subprocess.CalledProcessError):
                vpn.install(output)
            self.assertTrue(all(not path.exists() for path in staged))

    def test_native_debian_version_comparison_handles_epochs(self):
        item = {'name': 'openconnect', 'version': '1:9.12-1'}
        with patch.object(vpn, 'run', side_effect=[subprocess.CompletedProcess([], 0, 'installed\n2:8.0-1\n'), subprocess.CompletedProcess([], 0)]) as execute:
            self.assertTrue(vpn.installed(item, 'deb'))
        self.assertEqual(execute.call_args.args[0], ['/usr/bin/dpkg', '--compare-versions', '2:8.0-1', 'ge', '1:9.12-1'])

    def test_native_rpm_version_comparison_and_injection_rejection(self):
        item = {'name': 'openconnect', 'version': '0:9.12-1.fc43'}
        with patch.object(vpn, 'run', side_effect=[subprocess.CompletedProcess([], 0, '1:9.10-1.fc43\n'), subprocess.CompletedProcess([], 0, '1\n')]):
            self.assertTrue(vpn.installed(item, 'rpm'))
        with patch.object(vpn, 'run', return_value=subprocess.CompletedProcess([], 0, "1');bad()\n")), self.assertRaises(ValueError):
            vpn.installed(item, 'rpm')

    def test_fedora_command_disallows_removals_and_downgrades(self):
        command = vpn.install_command([Path('/tmp/private/package-0.rpm')], 'rpm', False)
        self.assertEqual(command[:2], ['/usr/bin/pkexec', '/usr/bin/dnf5'])
        self.assertIn('--no-allow-downgrade', command)
        self.assertIn('--setopt=protected_packages=*', command)
        self.assertIn('--setopt=obsoletes=False', command)
        self.assertNotIn('--allowerasing', command)
        self.assertIn('--setopt=install_weak_deps=True', command)

    def test_both_clients_and_plugins_are_expected(self):
        self.assertEqual(vpn.expected_names('deb')[1:], ['openconnect', 'network-manager-openconnect', 'openvpn', 'network-manager-openvpn'])
        self.assertEqual(vpn.expected_names('rpm')[1:], ['openconnect', 'NetworkManager-openconnect', 'openvpn', 'NetworkManager-openvpn'])

    def test_unsigned_or_untrusted_rpm_rejected(self):
        for report in ('digests OK', 'Header Signature: NOKEY', 'Header Signature: NOT OK',
                       'Header signature: UNKNOWN\nPayload SHA256 digest: OK'):
            with patch.object(vpn, 'run', return_value=subprocess.CompletedProcess([], 0, report, '')), self.assertRaises(ValueError):
                vpn.signature(Path('synthetic.rpm'))
        with patch.object(vpn, 'run', return_value=subprocess.CompletedProcess([], 0, 'Header Signature: OK\nPayload digest: OK', '')):
            vpn.signature(Path('synthetic.rpm'))
        report = '    Header OpenPGP V4 RSA/SHA256 signature, key fingerprint: 1234abcd: OK\n    Header SHA256 digest: OK\n'
        with patch.object(vpn, 'run', return_value=subprocess.CompletedProcess([], 0, report, '')):
            vpn.signature(Path('rpm6.rpm'))

    def test_download_uses_authenticated_native_repository_paths(self):
        with tempfile.TemporaryDirectory() as temporary:
            root = Path(temporary)
            names = vpn.expected_names('deb')[1:]
            packages = [root / (name + '.deb') for name in names]
            for package in packages:
                package.write_bytes(b'fixture')
            def metadata(path, kind):
                return {'name': path.stem}
            with patch.object(vpn, 'run') as execute, patch.object(vpn, 'metadata', side_effect=metadata):
                self.assertEqual(vpn.download(root, 'deb'), packages)
            self.assertIn('APT::Get::AllowUnauthenticated=false', execute.call_args.args[0])
            self.assertEqual(execute.call_args.args[0][-4:], [name + ':amd64' for name in names])
            self.assertNotIn('--allow-unauthenticated', execute.call_args.args[0])

    def test_rpm_preview_failure_is_not_claimed_successful(self):
        with tempfile.TemporaryDirectory() as temporary:
            output, target, metadata = self.fixture(Path(temporary), 'rpm')
            with patch.object(vpn, 'host', return_value=target), patch.object(vpn, 'metadata', side_effect=metadata), patch.object(vpn, 'signature'), patch.object(vpn, 'installed', return_value=False), patch.object(vpn.subprocess, 'run', return_value=subprocess.CompletedProcess([], 1)), self.assertRaises(RuntimeError):
                vpn.install(output, simulate=True)


if __name__ == '__main__':
    unittest.main()
