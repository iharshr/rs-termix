"""Exercise dispatch choices and real checksum checks without publishing to GitHub."""
import hashlib
import importlib.util
import os
from pathlib import Path
import tempfile
import unittest
from unittest.mock import patch

spec = importlib.util.spec_from_file_location("desktop_release", Path(__file__).with_name("release.py"))
release = importlib.util.module_from_spec(spec)
spec.loader.exec_module(release)


class ReleaseTests(unittest.TestCase):
    def setUp(self):
        temp = tempfile.TemporaryDirectory()
        self.addCleanup(temp.cleanup)
        root = Path(temp.name)
        self.assets = root / "target/release-assets"
        self.summary = root / "summary.md"
        manifest = root / "crates/runtime/Cargo.toml"
        manifest.parent.mkdir(parents=True)
        manifest.write_text('[package]\nversion = "1.2.3"\n')
        self.enterContext(patch.object(release, "ROOT", root))
        self.enterContext(patch.dict(os.environ, {
            "GITHUB_EVENT_NAME": "workflow_dispatch",
            "GITHUB_REPOSITORY": "example/rs-termix",
            "GITHUB_SHA": "a" * 40,
            "GITHUB_RUN_NUMBER": "17",
            "GITHUB_STEP_SUMMARY": str(self.summary),
        }))
        self.gh = self.enterContext(patch.object(release.subprocess, "check_output", return_value=""))

    def fixtures(self):
        for platform in ("macos-arm64", "macos-x64", "linux-x64", "windows-x64"):
            folder = self.assets / f"rs-termix-{platform}"
            folder.mkdir(parents=True)
            extension = "zip" if platform == "windows-x64" else "tar.gz"
            stem = f"rs-termix-1.2.3-{platform}"
            names = [stem + (".exe" if platform == "windows-x64" else ""), f"{stem}.{extension}"]
            if platform == "linux-x64":
                names.extend(["rs-termix_1.2.3_amd64.deb", "rs-termix-1.2.3-1.x86_64.rpm"])
            checksums = []
            for name in names:
                data = name.encode()
                (folder / name).write_bytes(data)
                checksums.append(f"{hashlib.sha256(data).hexdigest()}  {name}")
            (folder / "SHA256SUMS").write_bytes(("\r\n".join(checksums) + "\r\n").encode())

    def test_push_and_unknown_modes_fail_closed(self):
        with patch.dict(os.environ, GITHUB_EVENT_NAME="push"):
            with self.assertRaises(SystemExit):
                release.run("create", "publish")
        with self.assertRaises(ValueError):
            release.run("create", "other")
        self.gh.assert_not_called()

    def test_build_only_never_calls_github(self):
        release.run("check", "build-only")
        release.run("create", "build-only")
        self.gh.assert_not_called()

    def test_exact_tag_or_existing_draft_stops_before_build(self):
        for responses in (["refs/tags/v1.2.3\n"], ["refs/tags/v1.2.30\n", "v1.2.3\n"]):
            self.gh.side_effect = responses
            with self.assertRaises(SystemExit):
                release.run("check", "draft")
        self.assertTrue(all(call.args[0][:2] == ["gh", "api"] for call in self.gh.call_args_list))

    def test_publish_rechecks_tag_after_build(self):
        self.fixtures()
        self.gh.side_effect = ["refs/tags/v1.2.30\n", "", "refs/tags/v1.2.3\n"]
        release.run("check", "publish")
        with self.assertRaises(SystemExit):
            release.run("create", "publish")
        self.assertEqual(self.gh.call_count, 3)

    def test_corrupt_missing_or_extra_packages_block_publication(self):
        self.fixtures()
        folder = self.assets / "rs-termix-windows-x64"
        package = next(folder.glob("*.zip"))
        package.write_bytes(b"changed")
        with self.assertRaisesRegex(ValueError, "Checksum mismatch"):
            release.run("create", "publish")
        package.unlink()
        with self.assertRaisesRegex(ValueError, "missing files"):
            release.run("create", "publish")
        package.write_bytes(package.name.encode())
        (folder / "unexpected").write_bytes(b"unexpected")
        with self.assertRaisesRegex(ValueError, "Unexpected"):
            release.run("create", "publish")
        self.gh.assert_not_called()

    def test_missing_or_corrupt_executable_blocks_publication(self):
        self.fixtures()
        direct = self.assets / "rs-termix-windows-x64/rs-termix-1.2.3-windows-x64.exe"
        direct.write_bytes(b"changed")
        with self.assertRaisesRegex(ValueError, "Checksum mismatch"):
            release.run("create", "publish")
        direct.unlink()
        with self.assertRaisesRegex(ValueError, "missing files"):
            release.run("create", "publish")
        self.gh.assert_not_called()

    def check_create(self, mode, tag, flags):
        self.fixtures()
        self.gh.side_effect = ["", "", "https://example.invalid/release\n"]
        release.run("create", mode)
        command = self.gh.call_args.args[0]
        self.assertEqual(command[:4], ["gh", "release", "create", tag])
        self.assertEqual(command[command.index("--target") + 1], "a" * 40)
        self.assertEqual(set(command) & {"--draft", "--prerelease"}, flags)
        paths = [Path(item) for item in command[-11:]]
        self.assertEqual(paths[-1].name, "SHA256SUMS")
        names = {p.name for p in paths[:-1]}
        self.assertEqual(len(names), 10)
        notes = command[command.index("--notes") + 1]
        for suffix in ("windows-x64.exe", "linux-x64", "macos-arm64", "macos-x64"):
            filename = f"rs-termix-1.2.3-{suffix}"
            self.assertIn(filename, names)
            self.assertIn(f"https://github.com/example/rs-termix/releases/download/{tag}/{filename})", notes)
        self.assertEqual(sorted(paths[-1].read_text().splitlines()), sorted(
            f"{hashlib.sha256(p.read_bytes()).hexdigest()}  {p.name}" for p in paths[:-1]
        ))
        self.assertIn("https://example.invalid/release", self.summary.read_text(encoding="utf-8"))

    def test_draft(self):
        self.check_create("draft", "v1.2.3", {"--draft"})

    def test_prerelease(self):
        self.check_create("prerelease", "v1.2.3-rc.17", {"--prerelease"})

    def test_publish(self):
        self.check_create("publish", "v1.2.3", set())
