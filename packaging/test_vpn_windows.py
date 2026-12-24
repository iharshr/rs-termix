import importlib.util
from pathlib import Path
import tempfile
import unittest
from unittest.mock import patch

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


if __name__ == '__main__':
    unittest.main()
