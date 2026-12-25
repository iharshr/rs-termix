import importlib.util
import io
from pathlib import Path
import sys
import tarfile
import tempfile
import zipfile
import unittest
from unittest.mock import patch

sys.path.insert(0, str(Path(__file__).parent))

spec = importlib.util.spec_from_file_location('vpn_windows', Path(__file__).with_name('vpn_windows.py'))
vpn = importlib.util.module_from_spec(spec)
spec.loader.exec_module(vpn)


class WindowsBundleTests(unittest.TestCase):
    def test_payload_mismatch_fails_closed(self):
        with tempfile.TemporaryDirectory() as temp:
            path = Path(temp)
            (path / 'openconnect.exe').write_bytes(b'fixture')
            with self.assertRaises((ValueError, FileNotFoundError)):
                vpn.validate_payload(path)

    def test_only_pinned_files_are_selected(self):
        with tempfile.TemporaryDirectory() as temp:
            path = Path(temp)
            (path / 'safe.dll').write_bytes(b'fixture')
            (path / 'unsafe.dll').write_bytes(b'extra')
            with patch.dict(vpn.LOCK, {'files': {'safe.dll': vpn.hashlib.sha256(b'fixture').hexdigest()}}):
                self.assertEqual(vpn.validate_payload(path), [path / 'safe.dll'])

    def test_hash_rejects_tampering(self):
        with tempfile.TemporaryDirectory() as temp:
            path = Path(temp) / 'download'
            path.write_bytes(b'tampered')
            with self.assertRaises(ValueError):
                vpn.verify(path, '0' * 64)

    def test_driver_and_routing_are_pinned(self):
        self.assertIn('vpnc-script-win.js', vpn.LOCK['files'])
        self.assertEqual(vpn.LOCK['files']['wintun.dll'], 'e5da8447dc2c320edc0fc52fa01885c103de8c118481f683643cacc3220dafce')
        self.assertFalse(vpn.LOCK['redistribution_approved'])

    def test_committed_placeholders_stop_the_build_and_are_named(self):
        with self.assertRaises(ValueError) as caught:
            vpn.vpn_bundle.require_pins(vpn.LOCK)
        for name in ('openvpn.artifact_sha256', 'drivers.ovpn-dco.url', 'drivers.tap-windows6.publisher',
                     'openvpn.files.OWNER_MUST_LIST_OPENVPN_LIBRARIES'):
            self.assertIn(name, str(caught.exception))

    def test_build_fails_before_fetching_when_unpinned(self):
        with tempfile.TemporaryDirectory() as temp:
            binary = Path(temp) / 'app.exe'
            binary.write_bytes(b'fixture')
            argv = ['vpn_windows.py', '--binary', str(binary), '--output', str(Path(temp) / 'o.exe'),
                    '--version', '1.0.0']
            errors = io.StringIO()
            with patch.object(sys, 'argv', argv), patch.object(vpn, 'fetch') as fetch, \
                    patch.object(sys, 'stderr', errors), self.assertRaises(SystemExit):
                vpn.main()
            fetch.assert_not_called()
            self.assertIn('placeholders', errors.getvalue())

    def pinned(self):
        digest = '0' * 64
        section = {'source_url': 'https://example.invalid/s', 'source_sha256': digest, 'files': {'a.exe': digest}}
        return {'openvpn': {**section, 'version': '2.7.10', 'artifact_url': 'https://example.invalid/a',
                            'artifact_sha256': digest},
                'drivers': {'d': {**section, 'url': 'https://example.invalid/d', 'sha256': digest}}}

    def test_complete_pins_pass_and_weak_ones_do_not(self):
        vpn.vpn_bundle.require_pins(self.pinned())
        for change in ({'version': '2.6.14'}, {'version': '2.7.9'}, {'version': '2.7_rc1'},
                       {'artifact_url': 'http://example.invalid'}, {'artifact_sha256': 'short'},
                       {'files': {}}, {'files': {'../a.exe': '0' * 64}}):
            lock = self.pinned()
            lock['openvpn'].update(change)
            with self.subTest(change=change), self.assertRaises(ValueError):
                vpn.vpn_bundle.require_pins(lock)

    def test_versions_agree_between_platforms(self):
        import vpn_macos
        self.assertEqual(vpn.LOCK['openvpn']['version'], vpn_macos.OPENVPN_VERSION)
        vpn.vpn_bundle.require_openvpn(vpn_macos.OPENVPN_VERSION)

    def test_msi_tree_selection_requires_every_pinned_copy_to_match(self):
        with tempfile.TemporaryDirectory() as temp:
            root = Path(temp)
            (root / 'bin').mkdir()
            (root / 'bin/openvpn.exe').write_bytes(b'fixture')
            (root / 'bin/extra.dll').write_bytes(b'unlisted')
            pins = {'openvpn.exe': vpn.hashlib.sha256(b'fixture').hexdigest()}
            self.assertEqual(vpn.pinned_from_tree(root, pins), [root / 'bin/openvpn.exe'])
            (root / 'openvpn.exe').write_bytes(b'different')
            with self.assertRaises(ValueError):
                vpn.pinned_from_tree(root, pins)
            with self.assertRaises(ValueError):
                vpn.pinned_from_tree(root, {'missing.dll': '0' * 64})

    def test_driver_archive_yields_only_pinned_amd64_members(self):
        with tempfile.TemporaryDirectory() as temp:
            root = Path(temp)
            archive = root / 'driver.zip'
            with zipfile.ZipFile(archive, 'w') as out:
                out.writestr('amd64/ovpn.inf', b'fixture')
                out.writestr('arm64/ovpn.inf', b'other')
                out.writestr('../escape.sys', b'bad')
            pins = {'ovpn.inf': vpn.hashlib.sha256(b'fixture').hexdigest()}
            chosen = vpn.pinned_from_zip(archive, pins, root / 'out')
            self.assertEqual([p.name for p in chosen], ['ovpn.inf'])
            self.assertEqual(sorted(p.name for p in (root / 'out').iterdir()), ['ovpn.inf'])
            self.assertFalse((root / 'escape.sys').exists())
            with self.assertRaises(ValueError):
                vpn.pinned_from_zip(archive, {'absent.cat': '0' * 64}, root / 'again')

    def test_licence_texts_are_required(self):
        with tempfile.TemporaryDirectory() as temp:
            root = Path(temp)
            (root / 'COPYING').write_text('licence')
            archive = root / 'source.tar.gz'
            with tarfile.open(archive, 'w:gz') as out:
                out.add(root / 'COPYING', 'openvpn-2.7.10/COPYING')
                out.add(root / 'COPYING', 'openvpn-2.7.10/deep/COPYING.other')
            vpn.vpn_bundle.licences(archive, root / 'notices', required=('COPYING',))
            self.assertEqual([p.name for p in (root / 'notices').iterdir()], ['COPYING'])
            with self.assertRaises(ValueError):
                vpn.vpn_bundle.licences(archive, root / 'more', required=('COPYRIGHT.GPL',))

    def test_openssl_folder_must_be_protected(self):
        with tempfile.TemporaryDirectory() as temp:
            library = Path(temp) / 'libcrypto-3-x64.dll'
            def build(folder):
                library.write_bytes(b'\0OPENSSLDIR: "' + folder + b'"\0')
                vpn.vpn_bundle.require_protected_openssl([library])
            build(rb'C:\Program Files\OpenVPN\ssl')
            build(rb'C:\\Program Files\\Common Files\\SSL')
            for folder in (rb'C:\openssl\ssl', rb'C:\Program Files\..\openssl', rb'\usr\local\ssl',
                           rb'C:\Windows\Temp\ssl', rb'C:\ProgramData\ssl'):
                with self.subTest(folder=folder), self.assertRaises(ValueError):
                    build(folder)
            library.write_bytes(b'nothing to read')
            with self.assertRaises(ValueError):
                vpn.vpn_bundle.require_protected_openssl([library])
            with self.assertRaises(ValueError):
                vpn.vpn_bundle.require_protected_openssl([])

    def test_setup_installs_both_programs_drivers_and_identity(self):
        setup = (vpn.ROOT / 'setup.iss').read_text()
        self.assertIn('{app}\\vpn\\openvpn', setup)
        self.assertIn("drivers.ps1'), 'Install'", setup)
        self.assertIn("drivers.ps1'), 'Remove'", setup)
        self.assertIn('AppUserModelID: "io.github.rs-termix.desktop"', setup)
        drivers = (vpn.ROOT / 'drivers.ps1').read_text()
        self.assertNotIn('/force /', drivers)
        self.assertNotIn('/delete-driver $name /', drivers)

    def test_recording_a_driver_never_recreates_the_record_key(self):
        drivers = (vpn.ROOT / 'drivers.ps1').read_text()
        creations = [line.strip() for line in drivers.splitlines() if 'New-Item -Path $record' in line]
        self.assertEqual(creations, ['if (-not (Test-Path -LiteralPath $record)) { New-Item -Path $record -Force | Out-Null }'])
        check = (vpn.ROOT / 'check-setup.ps1').read_text()
        self.assertIn('Added driver is not recorded', check)

    def test_setup_check_can_load_the_driver_cmdlets_under_pwsh(self):
        check = (vpn.ROOT / 'check-setup.ps1').read_text()
        self.assertNotIn('$env:PSModulePath =', check)
        self.assertIn('Import-Module "$env:SystemRoot\\System32\\WindowsPowerShell\\v1.0\\Modules\\Dism\\Dism.psd1"', check)

    def test_openvpn_needs_the_gpl_text_and_an_empty_openssl_configuration(self):
        source = Path(vpn.__file__).read_text()
        self.assertIn('required=vpn_bundle.OPENVPN_LICENCES', source)
        self.assertIn('vpn_bundle.write_openssl_conf(vpn)', source)
        self.assertIn('COPYRIGHT.GPL', vpn.vpn_bundle.OPENVPN_LICENCES)
        with tempfile.TemporaryDirectory() as temp:
            vpn.vpn_bundle.write_openssl_conf(Path(temp) / 'vpn')
            self.assertEqual((Path(temp) / 'vpn/openssl.cnf').read_bytes(), b'')


if __name__ == '__main__':
    unittest.main()
