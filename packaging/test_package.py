"""Exercise standalone downloads and packaged copies using synthetic binaries."""
import hashlib
import importlib.util
from pathlib import Path
import plistlib
import tarfile
import tempfile
import unittest
from unittest.mock import patch
import zipfile
from argparse import Namespace

spec = importlib.util.spec_from_file_location("desktop_package", Path(__file__).with_name("package.py"))
module = importlib.util.module_from_spec(spec)
spec.loader.exec_module(module)


class ArchiveTests(unittest.TestCase):
    def test_native_vpn_build_uses_only_the_host_packager(self):
        for kind in ("deb", "rpm"):
            with self.subTest(kind=kind), tempfile.TemporaryDirectory() as temp:
                root = Path(temp)
                binary = root / "synthetic rs-termix"
                binary.write_bytes(b"synthetic runtime")
                stage = root / "build"
                with patch.object(module, "run") as command:
                    module.linux_packages(binary, "0.1.0", stage, root, kind=kind)
                command.assert_called_once()
                if kind == "rpm":
                    self.assertEqual(command.call_args.args[0], "rpmbuild")
                    spec_text = (stage / "rpm/SPECS/rs-termix.spec").read_text()
                    vpn = "NetworkManager, NetworkManager-openconnect, openconnect, libsecret, NetworkManager-openvpn, openvpn"
                    self.assertIn("Recommends: " + vpn + "\n", spec_text)
                    for line in spec_text.splitlines():
                        if line.startswith("Requires:"):
                            self.assertNotRegex(line, "NetworkManager|openconnect|openvpn|libsecret")
                    self.assertIn("libwayland-client", spec_text)
                    self.assertNotIn(str(binary), spec_text)
                    self.assertEqual((stage / "rpm/SOURCES/rs-termix").read_bytes(), binary.read_bytes())
                    self.assertIn("License: GPL-3.0-only\n", spec_text)
                    self.assertIn("%license /usr/share/licenses/rs-termix/LICENSE\n", spec_text)
                    self.assertEqual((stage / "rpm/SOURCES/LICENSE").read_bytes(),
                                     (module.ROOT / "LICENSE").read_bytes())
                else:
                    self.assertEqual(command.call_args.args[0], "dpkg-deb")
                    control = (stage / "deb/DEBIAN/control").read_text()
                    fields = dict(line.split(": ", 1) for line in control.splitlines() if ": " in line)
                    names = lambda key: fields[key].split(", ")
                    vpn = ["network-manager", "network-manager-openconnect", "openconnect",
                           "libsecret-tools", "network-manager-openvpn", "openvpn"]
                    self.assertLessEqual(set(vpn), set(names("Recommends")))
                    self.assertFalse(set(vpn) & set(names("Depends")))
                    self.assertEqual(names("Suggests"), ["network-manager-openconnect-gnome"])
                    notice = (stage / "deb/usr/share/doc/rs-termix/copyright").read_text(encoding="utf-8")
                    self.assertIn("GPL-3.0-only", notice)
                    self.assertIn("GNU GENERAL PUBLIC LICENSE", notice)

    def test_unix_archive_marks_executable_even_on_windows(self):
        member = tarfile.TarInfo("bundle/rs-termix.app/Contents/MacOS/rs-termix")
        member.mode = 0o644
        self.assertEqual(module.portable_mode(member).mode, 0o755)

    def test_apple_input_precedes_arch_list(self):
        with patch.object(module.platform, "machine", return_value="arm64"), patch.object(module, "run") as run:
            module.verify(Path("synthetic"), "x86_64-apple-darwin", None)
            run.assert_called_once_with("lipo", Path("synthetic"), "-verify_arch", "x86_64")

    def check_archive(self, target, platform):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            (root / "crates/runtime").mkdir(parents=True)
            (root / "crates/runtime/Cargo.toml").write_text('[package]\nversion="0.1.0"\n')
            (root / "crates/runtime/fonts").mkdir()
            (root / "crates/runtime/fonts/OFL.txt").write_text("Font notice")
            (root / "LICENSE").write_text("Project licence")
            (root / "packaging").mkdir()
            (root / "packaging/README.md").write_text('Synthetic usage notes')
            binary = root / "target" / target / "release" / ("rs-termix.exe" if "windows" in target else "rs-termix")
            binary.parent.mkdir(parents=True)
            binary.write_bytes(b"synthetic executable; never run")
            with patch.object(module, "ROOT", root), patch.object(module, "verify"), patch.object(module, "linux_packages"):
                module.package(Namespace(target=target, platform=platform))
            output = root / "target/packages"
            direct = output / (f"rs-termix-0.1.0-{platform}" + (".exe" if "windows" in target else ""))
            self.assertEqual(direct.read_bytes(), binary.read_bytes())
            if "windows" not in target and module.platform.system() != "Windows":
                self.assertTrue(direct.stat().st_mode & 0o111)
            lines = (output / "SHA256SUMS").read_text().splitlines()
            self.assertIn(f"{hashlib.sha256(binary.read_bytes()).hexdigest()}  {direct.name}", lines)
            for line in lines:
                digest, name = line.split("  ")
                self.assertEqual(digest, hashlib.sha256((output / name).read_bytes()).hexdigest())
            if "windows" in target:
                with zipfile.ZipFile(next(output.glob("*.zip"))) as archive:
                    self.assertEqual(archive.read(f"rs-termix-0.1.0-{platform}/rs-termix.exe"), direct.read_bytes())
                    self.assertTrue(any(name.endswith('/README.md') for name in archive.namelist()))
                    self.assertEqual(archive.read(f"rs-termix-0.1.0-{platform}/LICENSE"), b"Project licence")
            else:
                with tarfile.open(next(output.glob("*.tar.gz"))) as archive:
                    executable = next(info for info in archive.getmembers() if info.name.endswith('/rs-termix'))
                    self.assertTrue(executable.mode & 0o111)
                    self.assertEqual(archive.extractfile(executable).read(), direct.read_bytes())
                    self.assertEqual(archive.extractfile(f"rs-termix-0.1.0-{platform}/LICENSE").read(),
                                     b"Project licence")
                    if "apple" in target:
                        info = next(info for info in archive.getmembers() if info.name.endswith('/Info.plist'))
                        plist = plistlib.loads(archive.extractfile(info).read())
                        self.assertEqual(plist['CFBundleExecutable'], 'rs-termix')
                        self.assertEqual(plist['CFBundlePackageType'], 'APPL')
                        self.assertEqual(plist['LSMinimumSystemVersion'], '12.0')

    def test_linux_archive(self):
        self.check_archive('x86_64-unknown-linux-gnu', 'linux-x64')

    def test_windows_zip(self):
        self.check_archive('x86_64-pc-windows-msvc', 'windows-x64')

    def test_macos_arm_bundle(self):
        self.check_archive('aarch64-apple-darwin', 'macos-arm64')

    def test_macos_intel_bundle(self):
        self.check_archive('x86_64-apple-darwin', 'macos-x64')


if __name__ == '__main__':
    unittest.main()
