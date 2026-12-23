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
and use the actual filename in both commands. For example, on Linux with v0.3.0 run

```sh
chmod +x rs-termix-0.3.0-linux-x64
./rs-termix-0.3.0-linux-x64
```

The optional archives bundle usage notes and the font license. The Mac archive
also provides a Finder-launchable `.app`. Compare your file's SHA-256 digest to
the entry with the same filename in `SHA256SUMS`. Each download has its own digest.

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
use `v<version>`, currently `v0.3.0`. Each run targets the exact commit selected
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
--enable-terminal` and open the full startup URL locally. SSH transfers and
terminals need the system OpenSSH tools. FTP is plaintext. Profiles are stored
in the normal per-user application data directory, outside the extracted app.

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
