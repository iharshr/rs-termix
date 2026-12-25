"""Build unsigned desktop archives/packages without installing them."""
import argparse
import hashlib
import json
from pathlib import Path
import platform
import plistlib
import shutil
import subprocess
import tarfile
import tempfile
import tomllib
import zipfile

ROOT = Path(__file__).resolve().parent.parent


def run(*args):
    subprocess.run([str(a) for a in args], check=True)


def copy_binary(binary, destination):
    destination.parent.mkdir(parents=True, exist_ok=True)
    shutil.copy2(binary, destination)
    destination.chmod(0o755)


def write(path, text):
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_text(text, encoding="utf-8")


def portable_mode(member):
    # Windows file metadata cannot represent Unix executable permission bits.
    # Set them on the archive entry so the same tarball works on either OS.
    if member.isfile() and member.name.endswith("/rs-termix"):
        member.mode = 0o755
    return member


def verify(binary, target, scratch):
    native = not (target == "x86_64-apple-darwin" and platform.machine() == "arm64")
    if target.endswith("apple-darwin"):
        arch = "arm64" if target.startswith("aarch64") else "x86_64"
        run("lipo", binary, "-verify_arch", arch)
    if native:
        output = subprocess.check_output(
            [str(binary), "--db", str(scratch / "smoke.sqlite3"), "hosts"],
            text=True,
        )
        if json.loads(output) != []:
            raise RuntimeError("Expected an empty isolated host catalog")
    else:
        print("Intel macOS binary architecture checked; execution needs an Intel host")


def linux_packages(binary, version, stage, output, *, kind=None):
    if kind not in (None, "rpm", "deb"):
        raise ValueError("Expected a native RPM or DEB")
    tree = stage / "deb"
    copy_binary(binary, tree / "usr/bin/rs-termix")
    desktop = """[Desktop Entry]
Type=Application
Name=rs-termix
Comment=SSH workspace
Exec=rs-termix
Terminal=false
Categories=System;TerminalEmulator;
"""
    write(tree / "usr/share/applications/rs-termix.desktop", desktop)
    write(tree / "usr/share/doc/rs-termix/README.md", (ROOT / "packaging/README.md").read_text())
    write(tree / "usr/share/doc/rs-termix/copyright",
          "rs-termix is licensed under GPL-3.0-only. Third-party components keep their own licences.\n\n"
          + (ROOT / "LICENSE").read_text(encoding="utf-8"))
    shutil.copy2(ROOT / "LICENSE", tree / "usr/share/doc/rs-termix/LICENSE")
    write(tree / "usr/share/doc/rs-termix/OFL.txt", (ROOT / "crates/runtime/fonts/OFL.txt").read_text())
    write(tree / "DEBIAN/control", f"""Package: rs-termix
Version: {version}
Section: net
Priority: optional
Architecture: amd64
Maintainer: rs-termix contributors <noreply@localhost>
Depends: libc6 (>= 2.39), libgcc-s1, libstdc++6, libfontconfig1, libxkbcommon0, libx11-6, libxcb1, libwayland-client0, libxkbcommon-x11-0, libxcursor1, libxi6, libxrandr2, libxrender1
Recommends: openssh-client, xdg-desktop-portal, network-manager, network-manager-openconnect, openconnect, libsecret-tools, network-manager-openvpn, openvpn
Suggests: network-manager-openconnect-gnome
Description: Local SSH workspace with native and browser interfaces
 Development preview with a Slint desktop and embedded browser workspace.
""")
    (tree / "DEBIAN").chmod(0o755)
    if kind != "rpm":
        run("dpkg-deb", "--root-owner-group", "--build", tree,
            output / f"rs-termix_{version}_amd64.deb")
    if kind == "deb":
        return
    rpm = stage / "rpm"
    for directory in ("BUILD", "BUILDROOT", "RPMS", "SOURCES", "SPECS", "SRPMS"):
        (rpm / directory).mkdir(parents=True)
    # Keep user-supplied file names out of RPM macros and shell source.
    for path in ("usr/bin/rs-termix", "usr/share/doc/rs-termix/OFL.txt",
                 "usr/share/doc/rs-termix/LICENSE", "usr/share/applications/rs-termix.desktop"):
        shutil.copy2(tree / path, rpm / "SOURCES")
    # The payload is already built; rpmbuild must not strip or rewrite it.
    spec = rpm / "SPECS/rs-termix.spec"
    write(spec, f"""Name: rs-termix
Version: {version}
Release: 1
Summary: Local SSH workspace with native and browser interfaces
License: GPL-3.0-only
BuildArch: x86_64
Requires: fontconfig, libxkbcommon, libxkbcommon-x11, libX11, libxcb, libXcursor, libXi, libXrandr, libXrender, libwayland-client
Recommends: openssh-clients, xdg-desktop-portal
Recommends: NetworkManager, NetworkManager-openconnect, openconnect, libsecret, NetworkManager-openvpn, openvpn
%global __os_install_post %{{nil}}
%global debug_package %{{nil}}
%description
Development preview with a Slint desktop and embedded browser workspace.
%install
mkdir -p %{{buildroot}}/usr/bin %{{buildroot}}/usr/share/applications
cp "%{{_sourcedir}}/rs-termix" %{{buildroot}}/usr/bin/rs-termix
mkdir -p %{{buildroot}}/usr/share/licenses/rs-termix
cp "%{{_sourcedir}}/OFL.txt" %{{buildroot}}/usr/share/licenses/rs-termix/OFL.txt
cp "%{{_sourcedir}}/LICENSE" %{{buildroot}}/usr/share/licenses/rs-termix/LICENSE
cp "%{{_sourcedir}}/rs-termix.desktop" %{{buildroot}}/usr/share/applications/rs-termix.desktop
%files
%attr(0755,root,root) /usr/bin/rs-termix
%license /usr/share/licenses/rs-termix/LICENSE
%license /usr/share/licenses/rs-termix/OFL.txt
/usr/share/applications/rs-termix.desktop
""")
    run("rpmbuild", "--define", f"_topdir {rpm}", "-bb", spec)
    for package in (rpm / "RPMS").rglob("*.rpm"):
        shutil.copy2(package, output / package.name)


def package(args):
    version = tomllib.loads((ROOT / "crates/runtime/Cargo.toml").read_text())["package"]["version"]
    windows = args.target.endswith("windows-msvc")
    binary = ROOT / "target" / args.target / "release" / ("rs-termix.exe" if windows else "rs-termix")
    if not binary.is_file():
        raise FileNotFoundError(binary)
    output = ROOT / "target/packages"
    output.mkdir(parents=True, exist_ok=True)
    # A separate output directory per matrix job keeps manifests independent.
    if any(output.iterdir()):
        raise RuntimeError(f"Output must be empty: {output}")
    with tempfile.TemporaryDirectory(prefix="rs-termix-package-") as scratch:
        stage = Path(scratch)
        verify(binary, args.target, stage)
        name = f"rs-termix-{version}-{args.platform}"
        # Publish the tested executable itself as well as the optional bundle.
        copy_binary(binary, output / (name + (".exe" if windows else "")))
        bundle = stage / name
        bundle.mkdir()
        shutil.copy2(ROOT / "packaging/README.md", bundle / "README.md")
        shutil.copy2(ROOT / "LICENSE", bundle / "LICENSE")
        shutil.copy2(ROOT / "crates/runtime/fonts/OFL.txt", bundle / "OFL.txt")
        if args.target.endswith("apple-darwin"):
            contents = bundle / "rs-termix.app/Contents"
            copy_binary(binary, contents / "MacOS/rs-termix")
            with (contents / "Info.plist").open("wb") as file:
                plistlib.dump({"CFBundleName": "rs-termix", "CFBundleDisplayName": "rs-termix",
                    "CFBundleIdentifier": "io.github.rs-termix.desktop", "CFBundleExecutable": "rs-termix",
                    "CFBundlePackageType": "APPL", "CFBundleVersion": version,
                    "CFBundleShortVersionString": version, "LSMinimumSystemVersion": "12.0",
                    "NSHighResolutionCapable": True}, file)
        else:
            copy_binary(binary, bundle / binary.name)
        if windows:
            with zipfile.ZipFile(output / f"{name}.zip", "w", zipfile.ZIP_DEFLATED) as archive:
                for file in bundle.rglob("*"):
                    if file.is_file():
                        archive.write(file, file.relative_to(stage))
        else:
            with tarfile.open(output / f"{name}.tar.gz", "w:gz") as archive:
                archive.add(bundle, arcname=name, filter=portable_mode)
        if args.platform == "linux-x64":
            linux_packages(binary, version, stage, output)
    manifest = []
    for file in sorted(output.iterdir()):
        with file.open("rb") as handle:
            digest = hashlib.file_digest(handle, "sha256").hexdigest()
        manifest.append(f"{digest}  {file.name}\n")
    write(output / "SHA256SUMS", "".join(manifest))
    print("".join(manifest), end="")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--target", required=True, choices=["x86_64-unknown-linux-gnu", "x86_64-pc-windows-msvc", "aarch64-apple-darwin", "x86_64-apple-darwin"])
    parser.add_argument("--platform", required=True, choices=["linux-x64", "windows-x64", "macos-arm64", "macos-x64"])
    package(parser.parse_args())
