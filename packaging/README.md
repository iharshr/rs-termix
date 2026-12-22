# Desktop packages

`Desktop packages` runs on pushes to `main` and manual dispatch. It builds the
browser assets first and then the default Slint-enabled Rust release binary.
Artifacts are available on the Actions run for 14 days, with SHA-256 checksums.
They are development previews, unsigned and not notarized; the workflow does
not publish a release or use signing credentials.

- Linux x86-64: portable tar.gz, Debian/Ubuntu `.deb`, Fedora `.rpm`.
  Built on Ubuntu 24.04; the portable binary needs a compatible glibc and desktop
  system libraries. The packages declare desktop runtime dependencies. No
  libraries, SSH credentials or profile database are bundled.
- Windows x86-64 MSVC: portable zip with executable and usage notes. The
  Microsoft Visual C++ runtime must be available on the destination system.
- macOS Apple Silicon and Intel: separate tar.gz archives containing a basic
  `.app` bundle. Intel is cross-compiled on the macOS 15 ARM runner; it is not
  executed in CI. Native host builds run `hosts` against a throwaway database;
  this checks the CLI and binary loader, not the graphical desktop.

Extract the archive before running. Start `rs-termix` without arguments to open
the native desktop. For the browser workspace use `rs-termix serve
--enable-terminal` and open the full startup URL locally. SSH transfers and
terminals need the system OpenSSH tools. FTP is plaintext. Profiles are stored
in the normal per-user application data directory, outside the extracted app.

The macOS bundle is unsigned and may be blocked by Gatekeeper; review and
approve it through macOS Privacy & Security if you trust its source. Windows
may display a SmartScreen reputation prompt. Packaging does not bypass these
checks or install anything automatically.

To reproduce after building web assets and the Rust release target:

```sh
python3 packaging/package.py --target x86_64-unknown-linux-gnu --platform linux-x64
```

Requires Python 3.11+, and on Linux `dpkg-deb` and `rpmbuild`. Packaging uses
only standard-library Python and OS package tools. Outputs go to
`target/packages/`; temporary staging directories are deleted on completion.
