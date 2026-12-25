# Desktop packages

## Download one file

Choose your platform under **Direct downloads** on the [release page](https://github.com/iharshr/rs-termix/releases).
The standalone executable contains both the native desktop and browser workspace.

| Platform | Standalone filename ending | How to start |
| --- | --- | --- |
| Windows x64 | `-windows-x64.exe` | Double-click the file |
| Linux x64 | `-linux-x64` | Run the file from a terminal |
| Mac with Apple Silicon | `-macos-arm64` | Run the file from Terminal |
| Mac with Intel | `-macos-x64` | Run the file from Terminal |

For a standalone Linux or Mac download, open a terminal in the download folder
and use the actual filename in both commands. For example, on Linux with v0.3.1 run

```sh
chmod +x rs-termix-0.3.1-linux-x64
./rs-termix-0.3.1-linux-x64
```

The optional archives bundle usage notes, the project licence and the font license. The Mac archive
also provides a Finder-launchable `.app`. Compare your file's SHA-256 digest to
the entry with the same filename in `SHA256SUMS`. Each download has its own digest.

## VPN setup preview

M7.3c.3 is available for internal testing on `main`. OpenVPN bundling on Windows and macOS is build-only: no real tunnel, driver installation or DNS change has been verified on those systems. The [manual Native VPN checks](https://github.com/iharshr/rs-termix/actions/workflows/vpn-platforms.yml) build and exercise installers on disposable runners with read-only repository access. They do not upload binaries, create releases or tag commits. The release workflow keeps the preview installers out of the asset list.

| Target | Install and launch |
| --- | --- |
| Windows x64 | Run the setup EXE and open rs-termix from Start. The protected Program Files installation includes OpenConnect, the routing script, runtime DLLs, the signed Wintun DLL, OpenVPN 2.7 and the signed ovpn-dco and tap-windows6 drivers. Windows starts the service on demand. Use Installed Apps to remove it. |
| macOS Intel and Apple Silicon | Use the matching architecture’s PKG and launch the Applications shortcut. The protected app includes OpenConnect, OpenVPN, private libraries, the routing script and the OpenVPN DNS script. The package checks the minimum macOS version. See [upgrade and removal](macos/README.md). |
| Ubuntu, Debian and Fedora x64 | Run the matching distro and version’s `.run` as the normal desktop user. It contains rs-termix, the distro OpenConnect and OpenVPN packages and both NetworkManager plugins. The package manager can fetch remaining dependencies online. Open rs-termix from the application menu. |

Disconnect and quit before upgrading or uninstalling. Installation never requests the VPN password. The installed client uses the helper without a per-connection administrator prompt. Machine policy, OS security checks and keyring access can still require approval. See the [connection guide](../docs/NETWORK.md#connect-a-system-vpn) for first login and certificate verification.

Portable Windows and macOS copies can start an OpenConnect VPN only from a folder that only administrators can change, such as Program Files or /usr/local/bin. A copy left in Downloads is refused. OpenVPN on Windows and macOS always needs the installed app.

### Linux packages and permissions

The DEB and RPM recommend NetworkManager, its OpenConnect and OpenVPN plugins, `openconnect`, `openvpn` and `secret-tool` instead of requiring them. A default installation still gets all of them. A server used only for SSH can leave them out, for example with `apt install --no-install-recommends` or `dnf install --setopt=install_weak_deps=False`. On Debian and Ubuntu, `network-manager-openconnect-gnome` is suggested for desktop sign-in.

- **polkit.** Connecting needs `org.freedesktop.NetworkManager.network-control` and `org.freedesktop.NetworkManager.settings.modify.own`. A local active desktop session normally has both, otherwise the desktop asks. Without a local desktop session an administrator has to allow them. The packages install no polkit rule.
- **SELinux.** With SELinux enforcing, the OpenVPN and vpnc domains may not read ordinary user or temporary files, so rs-termix labels its short-lived key files `home_cert_t` before writing them. The packages install no policy module. This has not been verified on a real enforcing desktop with a key file.

### Bundled OpenVPN and its advisories

Windows pins the release in `windows/dependencies.json`, macOS in `vpn_macos.py`; both builds refuse anything older than the minimum in `vpn_bundle.py`, currently 2.7.10. Checked on 25 December 2026 against public sources:

- [CVE-2025-10680](https://nvd.nist.gov/vuln/detail/CVE-2025-10680), server DNS values reaching `--dns-updown`, affects 2.7 development releases before 2.7_beta2. Stable releases have the fix, and [2.7.10](https://community.openvpn.net/openvpn/wiki/Downloads) hardens the same path again.
- [CVE-2021-3606](https://nvd.nist.gov/vuln/detail/CVE-2021-3606), an OpenSSL configuration file loaded on Windows from a user-writable folder, was fixed in 2.5.3. The Windows build also reads the folders compiled into the bundled `libcrypto` and fails unless they are under Program Files or Windows.
- **Open on macOS.** Homebrew's OpenSSL, and GnuTLS for OpenConnect, have their configuration folders inside the Homebrew prefix, which the Homebrew user can write on a target that has Homebrew. The launchd job sets `OPENSSL_CONF=/dev/null`, but that reaches a VPN client only if the service passes it on. Both packages install an empty file for the service to name in `OPENSSL_CONF`: `vpn\openssl.cnf` in the Windows program folder and `Contents/Resources/vpn/openssl.cnf` in the macOS app. Review this before any release.

The Windows build stops with the list of missing values until the owner replaces every `OWNER_MUST_...` entry in `windows/dependencies.json` with values verified against the upstream signatures.

### Build on the target OS

Build the web workspace and run `cargo build --locked --release -p rs-termix` first. Use Python 3.11 or later and the version from `crates/runtime/Cargo.toml`. These examples use the current development version.

- Windows builders need Inno Setup 6, 7-Zip, PowerShell and `openssl`. Run `python packaging/vpn_windows.py --binary target/release/rs-termix.exe --version 0.3.1 --output target/setup.exe`. The script checks the [pinned upstream artifact and individual files](windows/dependencies.json), validates the driver signatures, and checks on loopback that the bundled OpenConnect starts no browser. **Do not distribute the Windows installer.** The companion source archive is partial. [Dependency notices and source review](windows/NOTICES.md) remain open.
- Mac builders need Xcode command line tools and a current `brew install openconnect openvpn`. Run `python3 packaging/vpn_macos.py --binary target/release/rs-termix --version 0.3.1 --output target/setup.pkg`. Homebrew must offer exactly the pinned OpenVPN release. The script relocates library references, runs the same loopback browser check, verifies the routing script, collects matching source archives and generates a companion archive. It applies ad-hoc signatures. Developer ID signing and notarization are pending.
- Linux builders run `python3 packaging/vpn_linux.py --binary target/release/rs-termix --output target/setup.run` on a matching distro with fresh signed repository metadata. Use dpkg-deb and APT on Ubuntu 24.04 or Debian 13, or rpmbuild and DNF5 with the download command and trusted RPM keys on Fedora. Pass `--package PATH_TO_DEB_OR_RPM` in place of `--binary` to use a [previously built native package](#build-a-linux-package-locally). Run `./target/setup.run --info` to see the target and versions. `--simulate` skips elevation. A DNF refusal can indicate either the preview declining a transaction or a dependency error.

Check the installer against a trusted digest before running it. The embedded checksums verify package integrity. They cannot authenticate the installer itself. On Linux, Python 3.11+ and desktop polkit are needed by the `.run` launcher. Installing the normal DEB or RPM through the desktop package manager also pulls the recommended VPN clients, plugins and secret-tool automatically.

## Run a build or release

Open [Desktop packages and release](https://github.com/iharshr/rs-termix/actions/workflows/desktop.yml)
in GitHub Actions, select **Run workflow**, choose the branch (usually `main`),
pick a mode and click **Run workflow**. This workflow is manual only. Pushes
and pull requests still run CI tests.

| Mode | Result |
| --- | --- |
| `build-only` (default) | Download the platform packages from the Actions run for 14 days. No release or tag is created. |
| `draft` | Save an unpublished GitHub Release with all assets for review. Publish it from the [Releases page](https://github.com/iharshr/rs-termix/releases) when ready. |
| `prerelease` | Publish a numbered candidate, for example `v0.1.0-rc.17`. The number comes from the workflow run. |
| `publish` | Publish a regular release immediately after all builds and checksum checks succeed. |

The version comes from `crates/runtime/Cargo.toml`. Both `draft` and `publish`
use `v<version>`, currently `v0.3.1`. Each run targets the exact commit selected
when the run starts. An existing tag, release or draft with the same name
stops creation. To finish a draft, publish that draft in GitHub. For the
next stable version, update the runtime version and commit the corresponding
`Cargo.lock` change first.

The workflow builds the embedded browser workspace and Slint desktop together.
It verifies each platform's SHA-256 manifest and attaches four executables,
six packages and a combined `SHA256SUMS` to the release. Only the
release job gets repository write permission through GitHub's built-in token.
The packages are unsigned and the Mac apps have no notarization.

## Supported platforms

- Linux x86-64 builds include a standalone binary, portable tar.gz, Debian/Ubuntu `.deb` and Fedora `.rpm`.
  The portable binary is built on Ubuntu 24.04 and needs a compatible glibc and desktop
  system libraries. The packages declare desktop runtime dependencies. No
  libraries, SSH credentials or profile database are bundled.
- Windows x86-64 MSVC builds include a standalone `.exe` and a portable ZIP. The
  Microsoft Visual C++ runtime must be available on the destination system.
- macOS Apple Silicon and Intel builds each include a standalone executable and a
  tar.gz archive containing a basic `.app` bundle. CI cross-compiles the Intel
  version on the macOS 15 ARM runner and checks its architecture. Native host
  builds run `hosts` against a throwaway database to check the CLI and binary loader.

If you chose an archive, extract it first. Start `rs-termix` without arguments to open
the native desktop. For the browser workspace use `rs-termix serve
--enable-terminal` and open the full startup URL locally. SSH uses the built-in
engine and needs no SSH client. The system OpenSSH tools are needed only for
hosts set to that fallback engine and to check private key formats the built-in
engine cannot read. The v0.3.1 downloads predate the built-in engine and need
OpenSSH for terminals and transfers. FTP is plaintext. Profiles are stored
in the normal per-user application data directory, outside the extracted app.
Logs and crash reports go to `logs/` in the same directory. `rs-termix
diagnostics` prints a report for bug reports. Read it before sharing.

Windows release builds of the desktop open no console window. A command run from
a terminal writes to it, but the shell may not wait for it to finish. Use `start
/wait` or `Start-Process -Wait` where that matters. This has not been verified on
Windows.

## Licence

rs-termix is licensed under GPL-3.0-only. The archives include `LICENSE`, and the
`.deb` and `.rpm` install it with the package documentation. Third-party
components keep their own licences. Rust dependency notices are not yet
collected.

The macOS bundle is unsigned and may be blocked by Gatekeeper; review and
approve it through macOS Privacy & Security if you trust its source. Windows
may display a SmartScreen reputation prompt. Packaging does not bypass these
checks or install anything automatically.

## Build a Linux package locally

After building the web assets and the Rust release target, run the packaging script.

```sh
python3 packaging/package.py --target x86_64-unknown-linux-gnu --platform linux-x64
```

Requires Python 3.11+, and on Linux `dpkg-deb` and `rpmbuild`. Packaging uses
only standard-library Python and OS package tools. Outputs go to
`target/packages/`; temporary staging directories are deleted on completion.
