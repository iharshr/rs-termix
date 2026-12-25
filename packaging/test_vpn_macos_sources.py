"""Exercise source/provenance decisions using synthetic kegs and bytes."""
from hashlib import sha256
import json
from pathlib import Path
from subprocess import CompletedProcess
import tempfile
import unittest
from unittest.mock import patch

import vpn_macos_sources as src


class SourceTests(unittest.TestCase):
    def test_tampered_download_is_removed_and_http_is_never_requested(self):
        with tempfile.TemporaryDirectory() as tmp:
            path = Path(tmp) / "library.tar.gz"
            def download(args):
                path.write_bytes(b"tampered")
                return CompletedProcess(args, 0)
            with patch.object(src.subprocess, "run", side_effect=download) as get:
                with self.assertRaises(RuntimeError):
                    src.checked_download(["http://unsafe.invalid", "https://example.invalid"],
                                         "1" * 64, path)
                get.assert_called_once()
                self.assertFalse(path.exists())

    def test_pins_and_notices_are_bound_to_the_installed_version(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp).resolve()
            keg = root / "cellar" / "test" / "1.2_1"
            (keg / ".brew").mkdir(parents=True)
            digest = sha256(b"fixture").hexdigest()
            (keg / ".brew/test.rb").write_text('  sha256 "' + digest + '"')
            (keg / "LICENSE").write_text("notice")
            row = dict(name="test", versions=dict(stable="1.2"), tap="homebrew/core", license="MIT",
                       revision=1, urls=dict(stable=dict(url="https://example.invalid/test.tar", checksum=digest)))
            def download(args):
                Path(args[args.index("--output") + 1]).write_bytes(b"fixture")
                return CompletedProcess(args, 0)
            with patch.object(src, "brew", return_value=str(keg)), patch.object(src.subprocess, "run", side_effect=download):
                src.collect_keg(row, root, root / "cellar")
                record = json.loads((root / "test/source.json").read_text())
                self.assertEqual(record["sha256"], digest)
                self.assertEqual((root / "test/LICENSE").read_text(), "notice")
                row["revision"] = 2
                with self.assertRaisesRegex(ValueError, "mismatched"):
                    src.collect_keg(row, root, root / "cellar")

    def test_openvpn_needs_both_licence_texts(self):
        for names, complete in ((("COPYING",), False), (("COPYING", "COPYRIGHT.GPL"), True)):
            with self.subTest(names=names), tempfile.TemporaryDirectory() as tmp:
                root = Path(tmp).resolve()
                keg = root / "cellar" / "openvpn" / "2.7.10"
                (keg / ".brew").mkdir(parents=True)
                digest = sha256(b"fixture").hexdigest()
                (keg / ".brew/openvpn.rb").write_text('  sha256 "' + digest + '"')
                for name in names:
                    (keg / name).write_text("licence")
                row = dict(name="openvpn", versions=dict(stable="2.7.10"), tap="homebrew/core", license="GPL-2.0",
                           urls=dict(stable=dict(url="https://example.invalid/openvpn.tar", checksum=digest)))
                def download(args):
                    Path(args[args.index("--output") + 1]).write_bytes(b"fixture")
                    return CompletedProcess(args, 0)
                with patch.object(src, "brew", return_value=str(keg)), patch.object(src.subprocess, "run", side_effect=download):
                    if complete:
                        src.collect_keg(row, root, root / "cellar")
                        self.assertTrue((root / "openvpn/COPYRIGHT.GPL").is_file())
                    else:
                        with self.assertRaisesRegex(ValueError, "licence"):
                            src.collect_keg(row, root, root / "cellar")

    def test_rejects_unverified_sources(self):
        with self.assertRaises(ValueError):
            src.checked_download(["https://example.invalid"], None, Path("unused"))
        with self.assertRaises(ValueError):
            src.collect_keg({"name": "test", "tap": "custom/tap"}, None, None)
        with self.assertRaises(ValueError):
            src.collect(set(), None)
        with self.assertRaises(ValueError):
            src.collect({"openconnect"}, None)
