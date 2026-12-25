# Handoff: checking rs-termix on Windows 11 and macOS

Written 2026-12-25 on the Linux development machine. You run the steps below on a Windows 11 PC and on a Mac, fill in the tables in section 7 and bring them back.

Conventions used here:

- "Main tree" is the repository checkout. "Newer packaging" is the copy of `packaging/` and `.github/workflows/` that bundles OpenVPN; it is now part of the main tree's working copy. Line numbers cited in this document were taken before the stage 3 VPN work and may have moved.
- "Not verified" means the command or expectation was derived from reading code and has never been executed on that OS.
- **EXPECTED TO FAIL** marks a step that should fail today, with the reason. A failure there is still worth recording, but it is not news.
- Use only synthetic hosts: a local VM or container running OpenSSH with a throwaway account and throwaway keys. Never a production server, never your real SSH keys, never a personal Termix database.

## 1. Status

1. Verified: everything so far was built and tested on Linux x86_64 only (the `AGENTS.md` verification list).
2. Not verified: no Windows or macOS code in this work has been run, and none has been compiled on its own system (item 3 covers one cross-check from Linux). Every Windows and macOS command and expectation in this document comes from reading source, scripts and workflows.
3. Cross-compile check from Linux (`cargo check`, logs in `~/.cache/rs-termix-agents/cross-check/` on the Linux machine): `x86_64-pc-windows-gnu` **passes** (`exit=0`) after the MinGW cross compiler was installed, with rustc 1.101.0. `x86_64-pc-windows-msvc` and `aarch64-apple-darwin` still end with `exit=101` in the C build scripts of `ring v0.17.14` and `libsqlite3-sys v0.30.1`, because the Linux host has no MSVC or Apple C toolchain; those failures are not product bugs. `x86_64-apple-darwin` was not attempted.
4. What that shows: the whole `rs-termix` runtime, including its `cfg(windows)` code, type-checks for Windows (GNU flavour) with two warnings, both `unused_mut` on a `DirBuilder` that only Unix configures (`crates/runtime/src/ai/runners.rs:117`, `crates/runtime/src/projects/files.rs:316`). `clippy -D warnings` on Windows would fail on those until they are fixed. It was a type check only: nothing was linked or run, and the MSVC flavour, which the real installer uses, was not checked. For macOS only `rs-termix-sync` was type-checked; there is no compile evidence for the macOS code.
5. Unknown: whether the MSVC build links, whether macOS compiles at all, whether `clippy -D warnings` passes on code Linux never lints, and all runtime behaviour (console, keyring, ConPTY, agent, VPN helper and service, installers). Hosted CI has Windows and macOS jobs defined (`desktop.yml`, `vpn-platforms.yml`), but there are no run results for the current working tree.
6. Stage 3 update (2026-12-25, after items 3 to 5 were written): the VPN was rebuilt with OpenVPN and OpenConnect backends. The Windows code got a compile-and-lint for the GNU target and the macOS code a type-check and lint with stand-in C tools. Nothing was linked or run on either system. Real tunnels ran only in Linux containers ([results](VERIFICATION.md#vpn-stage-3)). Do not treat any Windows or macOS VPN behaviour as verified until the steps here pass.

## 2. Getting the code onto the other machine

All of the work is uncommitted on branch `m1-foundation-hardening` on the Linux machine (about 95 modified and about 33 untracked files on top of commit `90c27c7` at the time of writing, and still changing; the branch has no copy on `origin`). The newer packaging is in that working tree, partly as untracked files. Decide how to move it; the options are:

- **Commit and push the branch** when you are ready, then clone on the other machine. This is also the only way to use the hosted-runner workflows in steps W30 and M30.
- **Carry a patch.** On Linux, `git diff HEAD --binary > work.patch` covers modified tracked files only; untracked files are not included, so copy them separately or use an archive of the whole working tree instead. Apply with `git apply work.patch` on a checkout of `90c27c7`.
- **Copy the working tree** (archive without `target/` and `apps/web/node_modules/`).

Whichever you choose:

- Make sure untracked files are included, among them `packaging/vpn_bundle.py`, `packaging/windows/drivers.ps1` and the new runtime sources. Steps W28 to W29b and M28 to M29b need them.
- On Windows, check out with LF line endings (see section 3). A CRLF checkout fails `format:check` on every file.
- Do not copy `target/`, any SQLite database, recordings, or anything from your real profile.

## 3. Before you start

### Both machines

- Rust stable (no `rust-toolchain` file; all crates are edition 2024; 1.100 and 1.101 were used on Linux), Node.js LTS with npm, Python 3.11 or newer (CI uses 3.13), Google Chrome, a C compiler (ring and bundled SQLite are built from C).
- A synthetic SSH host you own: a local Linux VM with OpenSSH, one password account, one key-only account, and a web server on some port for the tunnel check. It must be reachable on your LAN (bridged networking, not loopback or a host-only address) for the macOS local-network check in M19.
- Throwaway keys, generated on the test machine:

```
ssh-keygen -t ed25519 -N "" -f test_ed25519
ssh-keygen -t ed25519 -N "test-passphrase" -f test_ed25519_enc
```

- Set up the synthetic host. Copy the two `.pub` files to the VM first. The commands below were not run for this document; adjust them to the VM's distribution. Run them in the VM:

```sh
sudo useradd -m -s /bin/bash rstpass
sudo passwd rstpass                      # type a throwaway password
sudo useradd -m -s /bin/bash rstkey
sudo passwd -l rstkey                    # no password: key-only
sudo install -d -m 700 -o rstkey -g rstkey /home/rstkey/.ssh
cat test_ed25519.pub test_ed25519_enc.pub | sudo tee /home/rstkey/.ssh/authorized_keys
sudo chown rstkey:rstkey /home/rstkey/.ssh/authorized_keys
sudo chmod 600 /home/rstkey/.ssh/authorized_keys
python3 -m http.server 8000 --bind 127.0.0.1    # tunnel target; leave running
ip -4 addr                               # the LAN address to connect to
```

  Password login must be allowed in the VM's `sshd_config` (`PasswordAuthentication yes`) for the `rstpass` account. The tunnel steps (W22, M21) forward to port 8000 on the VM.

- Always pass `--db` with a temporary path unless a step says otherwise. Without it the app opens the real profile database (it looks at `XDG_DATA_HOME`, then `LOCALAPPDATA`, then `~/.local/share`).
- **Real profile pre-check.** Steps W10, W13, M11 (Finder double-click) and M12 deliberately start the app with no `--db`. Before those steps, check whether an rs-termix profile already exists on the machine: `%LOCALAPPDATA%\rs-termix` on Windows, `~/.local/share/rs-termix` on macOS, or `rs-termix` under `XDG_DATA_HOME` if that variable is set on either. If it exists, move it aside first and move it back when you have finished, so that an untested build never opens or migrates a real database:

```powershell
# Windows, PowerShell
echo $env:XDG_DATA_HOME
Test-Path "$env:LOCALAPPDATA\rs-termix"
Rename-Item "$env:LOCALAPPDATA\rs-termix" rs-termix.real     # only if it exists; rename back afterwards
```

```sh
# macOS
echo "$XDG_DATA_HOME"
ls -d ~/.local/share/rs-termix
mv ~/.local/share/rs-termix ~/.local/share/rs-termix.real   # only if it exists; move back afterwards
```

- **Keyring warning.** On Windows and macOS the app stores its SSH device key and remembered secrets in the real OS credential store (service `rs-termix`). Any step that attaches a private key or ticks "remember" writes there. The device key is one entry, `rs-termix` / `ssh-device-v1`, **shared by every database for that OS user**; `--db` does not separate it (`crates/runtime/src/identity.rs:115`). A throwaway database therefore uses the same device key as a real profile on the same account, and deleting that entry makes every key saved in the real profile undecryptable.
  - Before you start, list the existing `rs-termix` entries (`cmdkey /list | findstr rs-termix` on Windows; Keychain Access, search "rs-termix", on macOS) and write them down.
  - If `ssh-device-v1` already exists before testing: do not run the delete part of W16, and do not delete that entry at clean-up. Better, do every key step (W16 to W20, M16 to M18, M10) in a fresh OS user account or a VM.
  - At clean-up delete only entries that were not on your list.

### Windows 11 (x64)

Install commands. The `winget` package IDs are standard but were not verified from this project; `choco install innosetup` is the form the workflow uses.

```powershell
winget install Rustlang.Rustup
winget install Microsoft.VisualStudio.2022.BuildTools   # then add the "Desktop development with C++" workload in the installer
winget install OpenJS.NodeJS.LTS
winget install Python.Python.3.13
winget install Git.Git
winget install Google.Chrome
```

Check the toolchain and the OpenSSH client the app hard-codes:

```powershell
rustc --version; cargo --version; node --version; npm --version; python --version
Test-Path 'C:\Windows\System32\OpenSSH\ssh.exe'
git config core.autocrlf
```

If `Test-Path` prints `False`, add the optional feature from an elevated PowerShell:

```powershell
Add-WindowsCapability -Online -Name OpenSSH.Client~~~~0.0.1.0
```

Line endings: clone with `git clone -c core.autocrlf=false <url>`, or set `git config core.autocrlf false` and re-checkout.

Only for the feature checks: Docker Desktop, `terraform.exe`, Git for Windows, OpenConnect-GUI (so that `%ProgramFiles%\OpenConnect-GUI\openconnect.exe` and `vpnc-script-win.js` exist) and an OpenConnect test gateway you own (for example ocserv in a VM).

Only for the installer build (W28): Inno Setup 6, 7-Zip, `openssl` on PATH, Windows PowerShell 5.1, internet access.

```powershell
choco install innosetup --yes --no-progress
winget install 7zip.7zip
```

**Placeholders you must fill before the Windows installer can be built.** `packaging/windows/dependencies.json` (newer packaging) has 20 `OWNER_MUST_...` entries. `vpn_windows.py` stops with the full list until all are replaced.

| Section | Entries |
| --- | --- |
| `openvpn` | `artifact_sha256`, `source_sha256`, `files["openvpn.exe"]`, and the key `files.OWNER_MUST_LIST_OPENVPN_LIBRARIES` (replace with one `"<dll name>": "<sha256>"` per shipped library, including `libcrypto*.dll`) |
| `drivers.ovpn-dco` | `version`, `url`, `sha256`, `source_url`, `source_sha256`, `publisher`, `inf`, and the key `files.OWNER_MUST_LIST_OVPN_DCO_FILES` (one entry per driver file) |
| `drivers.tap-windows6` | `version`, `url`, `sha256`, `source_url`, `source_sha256`, `publisher`, `inf`, and the key `files.OWNER_MUST_LIST_TAP_WINDOWS6_FILES` (one entry per driver file) |

Rules the values must meet (`packaging/vpn_bundle.py`, `packaging/vpn_windows.py`): digests are 64 lowercase hex characters; URLs start with `https://`; file names contain no path; OpenVPN stays a stable 2.7.x at or above 2.7.10; each driver `url` is a ZIP with exactly one amd64 copy of every listed file; each `source_url` is a tar archive with licence files one level below its top folder (OpenVPN's must hold `COPYING` and `COPYRIGHT.GPL`); `publisher` must appear in the Authenticode signer subject of every `.sys`, `.cat` and `.dll`; `inf` must be one of the listed files. Take every hash from the upstream signed release, not from a download you have not checked.

### macOS (Apple Silicon and Intel, each separately)

```sh
xcode-select --install
curl --proto '=https' --tlsv1.2 -sSf https://sh.rustup.rs | sh
brew install node python
brew install --cask google-chrome
```

Check:

```sh
xcode-select -p; rustc --version; cargo --version; node --version; npm --version; python3 --version; ls -l /usr/bin/ssh
```

Only for the feature checks: Docker Desktop or podman (`podman machine start`), Terraform, and for portable VPN a MacPorts OpenConnect at `/opt/local/sbin/openconnect` (Homebrew's copy is rejected by design) plus a test gateway you own.

Only for the pkg build (M28): `brew install openconnect openvpn`. Homebrew must currently offer exactly OpenVPN 2.7.10 or the build stops. The macOS build does not read `dependencies.json`, so there are no placeholders to fill.

A disposable VM is required on either OS for any step that installs the VPN service, drivers or the pkg. Those steps are marked.

## 4. Windows 11 checklist

Run from the repository root. Command blocks are PowerShell unless a block is labelled `cmd.exe`; menu paths and manual actions are in plain blocks. In PowerShell write `$env:TEMP` and `$env:LOCALAPPDATA`; the `%TEMP%` form works only in `cmd.exe` (in PowerShell, `--db %TEMP%\...` would create a literal `%TEMP%` folder under the repository). Use a **local console session, not Remote Desktop or Hyper-V Enhanced Session**, for anything involving VPN. Record `winver`, whether Windows Terminal is the default terminal application, and whether the account is standard or administrator.

For every failed step capture: the exact command, the full first error (file and line for compiler errors), and `%LOCALAPPDATA%\rs-termix\logs\` (or `<db dir>\logs\` when `--db` is used).

### Build and automated checks

**W1. Web build.** The Rust build embeds `apps/web/dist`, so this comes first.

```powershell
npm --prefix apps/web ci
npm --prefix apps/web run format:check
npm --prefix apps/web run check
npm --prefix apps/web run build
```

Expected: all four succeed. If `format:check` fails on every file, the checkout has CRLF endings (section 3). Capture: the first failing file list.

**W2. Debug and release build.**

```powershell
cargo fmt --all --check
cargo build --locked -p rs-termix
cargo build --release --locked -p rs-termix
cargo check --locked -p rs-termix --no-default-features
```

Expected: no errors. This is the first time the Windows code meets a compiler, so errors are plausible. Capture: every `error[...]` with file and line, complete, in order. Stop here and report if the build fails; most later steps need the binary.

**W3. Unit tests.**

```powershell
cargo test --locked --workspace
```

Expected: pass. Not verified; tests that assume POSIX paths, `/bin/sh`, Unix sockets or file modes may fail. Run from a normal (non-SYSTEM) shell. Watch `network::vpn::windows` (pipe and peer tests), the service test `ordinary_user_is_not_system`, `vault::largest_login_fits_one_local_credential`, `credentials::windows_vpn` and anything in `diagnostics`. Capture: the list of failed test names and their output.

A green run here covers less than on Linux. These tests are compiled only on Unix and do not run on Windows at all: the Docker engine tests (`docker.rs:7`), the Projects module tests (`projects.rs:553`) and the Projects runner test (`projects/runner.rs:574`), the scripts tests (`scripts.rs:99`), the system-OpenSSH SFTP tests (`files/sftp.rs:845-912`), both SSH agent tests (`ssh/tests.rs:416`, `463`) and `serve_token_never_reaches_the_log` (`main.rs:1494`). Paths are under `crates/runtime/src/`. On Windows those areas are covered only by the manual steps W11, W18, W19, W21, W23 and W24.

**W4. Clippy.**

```powershell
cargo clippy --locked --workspace --all-targets -- -D warnings
```

Expected: no warnings. Likely to report dead-code or unused-import warnings in `cfg(windows)` blocks that Linux never lints. Capture: every diagnostic with file and line.

**W5. Packaging unit tests.**

```powershell
python -B -m unittest discover -s packaging -p 'test_*.py'
```

Expected: pass, with skips for the Linux-only, macOS-only and SSO tests.

**W6. VPN unit tests.**

```powershell
cargo test --locked -p rs-termix --bin rs-termix network::vpn::
```

Expected: pass.

**W7. Credential Manager roundtrip. Disposable VM only** (the test is marked for a disposable runner; it writes a synthetic entry to the real credential store).

```powershell
rustc --edition 2024 scripts\test-vpn-client.rs -o "$env:TEMP\vpn-client.exe"
$env:RS_TERMIX_TEST_VPN_CLIENT = "$env:TEMP\vpn-client.exe"
cargo test --locked -p rs-termix --bin rs-termix native_vpn_ -- --ignored --test-threads=1
cmdkey /list | findstr rs-termix:VPN
```

Expected: tests pass and the last command prints nothing.

**W8. Browser suites.** Set both variables first; the tests default to Linux paths.

```powershell
$env:CHROME_PATH = 'C:\Program Files\Google\Chrome\Application\chrome.exe'
$env:RS_TERMIX_BINARY = (Resolve-Path target\debug\rs-termix.exe).Path
npm --prefix apps/web run test:workspace
npm --prefix apps/web run test:files
npm --prefix apps/web run test:scripts
npm --prefix apps/web run test:network
npm --prefix apps/web run test:docker
npm --prefix apps/web run test:projects
npm --prefix apps/web run test:account
npm --prefix apps/web run test:smoke
npm --prefix apps/web run test:ai
npm --prefix apps/web run test:identity
npm --prefix apps/web run test:terminal
npm --prefix apps/web run test:account-live
```

Expected: the first seven use mock transports and should pass. `test:identity` runs only its first part on Windows (key import is Linux-gated). Not verified: whether the binary prints its `listening at http://127.0.0.1:PORT#token=` line to a piped stderr, which `smoke`, `ai`, `terminal` and `account-live` depend on.

**EXPECTED TO FAIL:** `test:account-live` and the second half of `test:terminal`. `apps/web/tests/harness.mjs:30-37` starts the child with only `PATH`, `HOME`, `LANG` and `TMPDIR`; `SystemRoot`, `USERPROFILE`, `LOCALAPPDATA` and `TEMP` are removed, so the binary may not start, or may fall back to the real profile. Capture: which suite, the assertion text and the child's stderr.

**W9. Do not run on Windows.** `scripts/test-ssh-engine.py` needs code changes first (`send_signal(SIGINT)` at line 259 raises on Windows; the environment filter at lines 166-177 drops required variables). Also skip `test-identity.py`, `test-loopback.py`, `test-network.py`, `test-projects.py`, `test-docker.py`, `test-compose-ssh.py`, `test-volume-ssh.py` (POSIX-only), and everything Linux- or Xvfb-only: `test-ai.py`, `test-vpn.py`, `test-vpn-lab.py`, `test-native-ssh.py`, `test-desktop.py`, `docs/benchmarks/installed.py`, `test-docker-engine.py`, `test-docker-volumes.py`, `test-docker-compose.py`, `packaging/check-vpn-linux.sh`. The native window therefore has no automated check; steps W10 onwards are manual.

### Feature checks (manual)

UI labels below describe the control's purpose; exact wording was not verified against the Windows build.

**W10. First start and window.** A double-click passes no `--db`, so the app uses the default profile location. Do the real profile pre-check from section 3 first.

```
Double-click target\release\rs-termix.exe
Then double-click target\debug\rs-termix.exe
```

Expected: release build opens the desktop window with no console window at any time. The debug build shows a console window behind it (expected; only release is representative). Capture: a screenshot of any console or terminal window that appears and what triggered it.

**W11. Console output from a GUI-subsystem executable.** Run both lists, each in its own shell.

`cmd.exe`:

```
target\release\rs-termix.exe --version
target\release\rs-termix.exe --help
target\release\rs-termix.exe --version > out.txt 2>&1
start /wait target\release\rs-termix.exe --db %TEMP%\rst\hosts.sqlite3 diagnostics > diag.txt
target\release\rs-termix.exe --db %TEMP%\rst\hosts.sqlite3 serve --port 0
```

PowerShell:

```powershell
target\release\rs-termix.exe --version
target\release\rs-termix.exe --help
target\release\rs-termix.exe --version > out.txt 2>&1
Start-Process -Wait target\release\rs-termix.exe -ArgumentList '--db',"$env:TEMP\rst\hosts.sqlite3",'diagnostics' -RedirectStandardOutput diag.txt
target\release\rs-termix.exe --db "$env:TEMP\rst\hosts.sqlite3" serve --port 0
```

Expected: text appears in the terminal (it may arrive after the prompt returns; note it if so); the files contain the output; no message box, no hang; `serve` prints a `rs-termix listening at http://127.0.0.1:PORT#token=...` line. Capture: what appeared where, and the timing relative to the prompt. **The text after `#token=` is the access token: replace it with `REDACTED` in anything you capture.**

Stopping `serve`. The shell does not wait for a GUI-subsystem program, so the server may keep running in the background after the prompt returns. On Windows its only shutdown path is Ctrl+C (`crates/runtime/src/main.rs:480-490`), and it is not verified that Ctrl+C reaches a process that only attached to the parent console. In each shell:

```
Press Ctrl+C in the same terminal
tasklist | findstr rs-termix
```

Expected: the server exits within a few seconds and `tasklist` prints nothing. If it is still listed, record that, then end it with `taskkill /IM rs-termix.exe /F` (close the desktop window first, since this ends every rs-termix process) and check `tasklist` again.

Token not in the log. The automated test for this is Unix-only, so check by hand after `serve` has stopped:

```powershell
Select-String -Path "$env:TEMP\rst\logs\*" -Pattern 'token='
```

Expected: no match. Report any match, with the token itself removed.

**W12. Startup error dialog.**

```
Create a shortcut whose target is:
  <path>\rs-termix.exe --db C:\Windows\System32\config\x\hosts.sqlite3
Double-click it. Then run the same command line from cmd.exe.
```

Expected: by double-click, one `rs-termix` message box with a readable error, and the process exits after OK. From `cmd.exe`, the error is printed in the terminal and there is no message box.

**W13. Default paths and permissions.** Do the real profile pre-check from section 3 first. Start the release build once with no options, close it, then:

```powershell
echo $env:XDG_DATA_HOME
dir "$env:LOCALAPPDATA\rs-termix"
dir "$env:LOCALAPPDATA\rs-termix\logs"
icacls "$env:LOCALAPPDATA\rs-termix"
icacls "$env:LOCALAPPDATA\rs-termix\hosts.sqlite3"
```

Expected: the first line prints nothing (if `XDG_DATA_HOME` is set, the database is there instead); `hosts.sqlite3` and `logs\` exist; only your user, SYSTEM and Administrators are listed, all inherited. The app sets no ACL itself. Capture: the `icacls` output. Afterwards delete the folder this step created and move your real profile back if you moved one aside.

For the remaining steps start the app with a throwaway database:

```powershell
target\release\rs-termix.exe --db "$env:TEMP\rst\hosts.sqlite3"
```

**W14. Add a host and connect with a password (built-in engine, the default).**

```
Hosts > add host > address, port and user of the synthetic host > password authentication > connect
```

Expected: an unknown-host-key prompt showing a fingerprint; after accepting, a working shell. Then: resize the window and run `stty size` (rows and columns follow); type non-ASCII text; paste several kilobytes. Reconnect: no host-key prompt. Capture: prompt text, any garbled output.

**W15. Changed host key.** On the synthetic host, regenerate its keys and restart sshd:

```sh
sudo rm /etc/ssh/ssh_host_*
sudo ssh-keygen -A
sudo systemctl restart ssh    # service name is "sshd" on some distributions
```

Then reconnect from rs-termix. Expected: the connection is refused with a changed-key message, and stays refused until you remove the old key deliberately in the app. It must never reconnect or switch engine on its own. Capture: the exact message.

**W16. Key authentication and the device key.**

```
Edit Host > paste the contents of test_ed25519 > save > connect
Quit, restart, connect again
cmdkey /list | findstr rs-termix
```

Expected: key authentication works before and after restart; Credential Manager has an entry for service `rs-termix`, user `ssh-device-v1`.

Delete part, **only if `ssh-device-v1` was not on your list from section 3** (that is, this test created it). The entry is shared by every rs-termix database for this Windows user, so deleting one that a real profile uses makes that profile's saved keys undecryptable. If it was not there before: delete the entry in Credential Manager and reconnect. Expected: a clear key-store failure, not a silently created new key. Otherwise mark this part Skipped with the reason "real device key present".

Also import the key from a file through the native file dialog instead of pasting (see W26b for what to check). Also try an unusual key format (a legacy PEM variant) and an obviously corrupt key: the valid one is accepted, the corrupt one rejected, and no console window flashes.

**W17. Keyring remember.**

```
Connect with "remember password" ticked > disconnect > connect again
Control Panel > Credential Manager > Windows Credentials
Use the app's "forget" control, then look again
```

Expected: an `rs-termix` entry appears; the second connect asks for nothing; forgetting removes the entry. Repeat with `test_ed25519_enc` and a remembered passphrase. If account sync is in scope: sign in with "remember this device", restart, and confirm you are still signed in. If saving fails on Windows only, report it (see risk 9).

**W18. SSH agent.**

```powershell
# (a) agent service stopped (the Windows 11 default): connect to the key-only account
# (b) elevated PowerShell:
Set-Service ssh-agent -StartupType Manual
Start-Service ssh-agent
ssh-add test_ed25519
# then connect again
```

Expected: (a) no hang; the app moves to the next method within about 5 seconds. (b) authenticated by the agent with no passphrase prompt. Optional (c): stop `ssh-agent`, load the key in Pageant, connect; expected authentication via Pageant.

**W19. System OpenSSH engine and ConPTY.**

```
C:\Windows\System32\OpenSSH\ssh.exe -V
Settings > SSH engine > system OpenSSH   (or start the app with --ssh-engine system)
Connect to the synthetic host
```

Expected: ssh's own host-key and password prompts appear inside the pane and accept typing; the shell works; no stray escape text such as `[?9001h` or a window-title string is printed; resize works; `exit` closes the session within about a second. Afterwards Task Manager shows no leftover `ssh.exe`, `conhost.exe` or `OpenConsole.exe` belonging to rs-termix, and the accepted key is in `%USERPROFILE%\.ssh\known_hosts`. Not verified: ssh.exe is started with a cleared environment and no `USERPROFILE`; if it cannot find `known_hosts`, record the message.

**W20. System OpenSSH with an attached key (plaintext key on disk).** With the system engine and the key attached in W16, connect, and while connected:

```powershell
Get-ChildItem -Force "$env:LOCALAPPDATA\.tmp*"
icacls "$env:LOCALAPPDATA\<the file shown>"
```

Expected: one temporary file during the session, readable only by your user, SYSTEM and Administrators; ssh.exe does not print `UNPROTECTED PRIVATE KEY FILE`; the file is gone after disconnect. Then repeat and end `rs-termix.exe` from Task Manager mid-session. **Expected weakness:** the decrypted key file is probably left behind. Record whether it is, then delete it by hand.

**W21. Files (SFTP).**

```
Open the Files tool on the synthetic host, built-in engine, then system engine
Upload and download: a file with a non-ASCII name, and a file larger than 100 MB, under %USERPROFILE%
certutil -hashfile <local file> SHA256
```

Expected: both engines succeed, hashes match the remote copies, no console window flashes.

**W22. Tunnels.**

```
Network > new local forward > 127.0.0.1:18080 to the web port on the synthetic host > start
curl http://127.0.0.1:18080
Stop the tunnel
netstat -ano | findstr 18080
```

Expected: a response from the remote service; after stop, `netstat` prints nothing. Repeat with each engine. Try a port already in use: a clear error.

**W23. Docker.**

```
Docker tool > this computer, with Docker Desktop running; then with it stopped
Docker tool > synthetic host over SSH, with each engine
```

Expected: containers and images listed with no console flashes; with Docker Desktop stopped, a clear "engine not running" style message and no hang. With `docker.exe` off PATH but present under `%ProgramFiles%\Docker\Docker\resources\bin`, record whether it is found. There is no direct named-pipe client: everything goes through the docker CLI's default context.

**W24. Projects and AI runners (optional, same pass).** With `terraform.exe` and Git for Windows installed, open the Projects tool. Expected: terraform and git show a version; ansible shows as not installed (there is no native Windows build). Open a folder holding a tiny config that uses only built-in resources (`terraform_data`), run plan and apply. Note whether the displayed path carries a `\\?\` prefix. Start a long apply and press Cancel: record how long it takes and whether terraform provider processes remain in Task Manager. **Expected weakness:** cancel kills only `terraform.exe` itself, and an apply may wait the full grace period first. AI runners are detected only as native `.exe` installs; npm `.cmd` shims are not run, by design.

**W25. VPN, portable build.** Needs OpenConnect-GUI, an administrator account, a local console session and your own test gateway. A portable copy starts a VPN only from a folder that only administrators can change, so copy the release executable into one first (from an administrator shell, for example `C:\Program Files\rst-portable\`).

```
copy target\release\rs-termix.exe "C:\Program Files\rst-portable\"     (administrator cmd, after mkdir)
"C:\Program Files\rst-portable\rs-termix.exe" --check-vpn
Then in that copy's desktop window: add an OpenConnect VPN, connect, check, disconnect
ipconfig
route print
```

Expected (from reading the code, not verified): `--check-vpn` prints "OpenConnect is installed. OpenVPN: VPN on this system needs the rs-termix installer, which is not released yet." and exits 0. Connect: one UAC prompt, no lasting console window, "Connected" only after the adapter has its address (`ipconfig` shows the Wintun adapter, `route print` the VPN routes). Disconnect: back to "Not connected" within about 20 seconds, routes and DNS restored, no `openconnect.exe` or elevated `rs-termix.exe` left. Decline UAC: "Connection cancelled." Save the sign-in with **Remember on this device**: `cmdkey /list | findstr rs-termix:VPN` shows an entry; **Forget sign-in** removes it. Also run the same executable from a folder you can write to: connect is refused with a message to move rs-termix to a protected folder.

**Likely to fail** (risks 2 to 4): the cross-integrity token check after UAC, the 5-second activation window, and a console window that stays visible under Windows Terminal. As a standard user typing another administrator's credentials at UAC, failure with "VPN peer user mismatch" is by design. Capture: exact status text, timing, `ipconfig` and `route print` before, during and after, and the log folder.

**W26. Diagnostics bundle and crash handler.**

```powershell
target\release\rs-termix.exe --db "$env:TEMP\rst\hosts.sqlite3" diagnostics --output "$env:TEMP\rst\diagnostics.txt"
dir "$env:TEMP\rst\logs"
```

Expected: `Diagnostics written to ...`; the file reports the OS, the ssh version from the System32 path, docker, git and terraform versions, and openconnect from `<exe dir>\vpn` when present; it contains no passwords, tokens or keys. Read it before attaching. For rotation, set `RS_TERMIX_LOG=debug`, run the desktop and a `serve` process on the same `--db`, and confirm a rotated log appears and neither process reports an error. There is no supported way to trigger a crash. If one happens, look for `logs\rs-termix-crash-*.txt`; no dialog is expected for a panic in a release desktop build (known gap).

**W26b. Browser links, native file dialogs and permissions of written files.** None of these Windows code paths has ever run.

```
(a) Account view > press each GitHub link or button
(b) Use the native file dialog for: importing a key from a file (Edit Host),
    choosing an upload source and a download destination (Files),
    choosing a backup or export destination (Manage, Docker)
    For each: open it and press Cancel once, then open it again and choose
(c) Docker tool > back up a volume into a new folder under %TEMP%\rst\backup
    Manage > back up or export the database into the same folder
```

```powershell
icacls "$env:TEMP\rst\backup"
icacls "$env:TEMP\rst\backup\*"
```

Expected: (a) the default browser opens the GitHub page, with no console window flash (it is started through `rundll32.exe url.dll,FileProtocolHandler`, `crates/runtime/src/desktop/account.rs:334-357`). (b) the Windows system dialog opens each time; Cancel changes nothing and shows no error; the chosen file or folder is the one used. Outside Linux the app assumes a chooser always exists (`desktop/mod.rs`, `chooser_missing`), so a dialog that fails to open looks the same as Cancel: if nothing appears at all, report it as a failure. (c) the backup files exist. **Expected weakness:** the app restricts these files to mode 0600 and the folder to 0700 only on Unix (`docker/backup.rs:76-92`, `desktop/destinations.rs:111`, `crates/core/src/schema.rs:377`); on Windows they get whatever the folder inherits. Capture the `icacls` output and report any entry other than your user, SYSTEM and Administrators.

### Packaging and installer

**W27. Portable package.** `target\packages` must be empty or absent.

```powershell
cargo build --release --locked -p rs-termix --target x86_64-pc-windows-msvc
python packaging/package.py --target x86_64-pc-windows-msvc --platform windows-x64
```

Expected: `rs-termix-0.3.1-windows-x64.exe`, `rs-termix-0.3.1-windows-x64.zip` and `SHA256SUMS` in `target\packages`. Not verified: the script runs `rs-termix.exe --db <tmp> hosts` and needs `[]` on stdout from a GUI-subsystem build. Capture: the script's error text if the smoke check fails.

**W28. Installer build.** Run it once before editing `dependencies.json`:

```powershell
python packaging/vpn_windows.py --binary target\x86_64-pc-windows-msvc\release\rs-termix.exe --version 0.3.1 --output target\setup.exe
```

**EXPECTED TO FAIL today:** it stops with the list of 20 placeholders (section 3). After you have pinned every value, run the same command again. Expected then: `target\setup.exe`, `target\setup-sources.tar.gz` and `target\setup.redistribution-pending.json`. Never run end to end, so a failure in the 7-Zip extraction, `msiexec /a` unpack, driver ZIP layout or signer check is plausible. Capture: the full script output.

**W29. Installer check, upgrade and uninstall. Disposable Windows 11 VM only, on the hypervisor's basic console.** `packaging/windows/check-setup.ps1` **cannot be used here**: it refuses to run outside a GitHub-hosted runner and is destructive. Use the manual procedure from `packaging/windows/NOTICES.md`:

```powershell
# elevated:
pnputil /enum-drivers > "$env:TEMP\drivers-before.txt"
Start-Process -Wait target\setup.exe -ArgumentList "/LOG=`"$env:TEMP\rst-setup.log`""
pnputil /enum-drivers > "$env:TEMP\drivers-installed.txt"
sc.exe qc rs-termix-vpn
sc.exe sdshow rs-termix-vpn
& "$env:ProgramFiles\rs-termix\vpn\openvpn\openvpn.exe" --version
# as a standard user in the console session:
Start-Process "$env:ProgramFiles\rs-termix\rs-termix.exe" -ArgumentList '--check-vpn' -Wait -PassThru
sc.exe query rs-termix-vpn
sc.exe stop rs-termix-vpn
sc.exe config rs-termix-vpn start= auto
sc.exe delete rs-termix-vpn
```

`setup.iss` has no `SetupLogging` directive, so a setup log exists only when `/LOG=` is passed as above.

Expected: service runs as LocalSystem, `DEMAND_START`, image `"C:\Program Files\rs-termix\rs-termix.exe" --vpn-service`; `sdshow` prints `D:P(A;;GA;;;SY)(A;;GA;;;BA)(A;;LCRP;;;IU)`; as a standard user `sc.exe query` works, and `sc.exe stop`, `sc.exe config` and `sc.exe delete` each fail with access denied (error 5); `--check-vpn` reports "Bundled OpenConnect and VPN service ready." with exit code 0 and the service is STOPPED afterwards. `drivers-installed.txt` differs from `drivers-before.txt` only by the drivers the setup added (Wintun, `ovpn-dco`, `tap-windows6`); record the added `oemNN.inf` names.

**Likely to fail** (risk 1). On `--check-vpn` the message is the raw error from the service probe. Not verified which one appears; candidates are "Cannot inspect VPN service token." (the SYSTEM token check of risk 1), "Invalid VPN service greeting.", "VPN service timed out." and "The VPN component is damaged. Repair the rs-termix installation." (service not registered as expected). Record the exact text, the exit code and the System event log entry for the service (exit code 31 means an internal check failed).

Then, with your test gateway: connect and disconnect as a standard user from the desktop. Expected: no UAC prompt, the same network results as W25, service RUNNING while connected, turning on a second VPN offers to switch, STOPPED after disconnect. If the connect fails because the service cannot be reached, the row is expected to show "The VPN component is damaged. Repair the rs-termix installation."

Over RDP (refusal is by design; the local-session test runs inside the service): run `--check-vpn` once and try one connect from the desktop. Expected, not verified: `--check-vpn` fails with one of the raw probe errors listed above (the service's own reason, "VPN requires a local interactive session.", stays inside the service), and the connect attempt shows an error on the VPN row. Record the exact text in both cases.

Run `rs-termix.exe --vpn-service` from a normal shell: "VPN service must be started by Windows SCM." and a non-zero exit.

Upgrade and uninstall: run the same `setup.exe` command again over the installation and repeat the `sc.exe` checks; then uninstall. To get an uninstall log, run the uninstaller from an elevated PowerShell instead of Settings (the file name `unins000.exe` is the Inno Setup default and was not verified for this installer):

```powershell
Start-Process -Wait "$env:ProgramFiles\rs-termix\unins000.exe" -ArgumentList "/LOG=`"$env:TEMP\rst-uninstall.log`""
pnputil /enum-drivers > "$env:TEMP\drivers-after.txt"
Compare-Object (Get-Content "$env:TEMP\drivers-before.txt") (Get-Content "$env:TEMP\drivers-after.txt")
sc.exe query rs-termix-vpn
Test-Path "$env:ProgramFiles\rs-termix"
```

Expected after uninstall: `sc.exe query rs-termix-vpn` fails, `Test-Path` prints `False`, and `Compare-Object` shows none of the drivers the setup added (differences in unrelated drivers that Windows Update changed in between do not count). Capture: `rst-setup.log`, `rst-uninstall.log`, the three driver lists and anything left behind.

**W29b. VPN app behaviour (OpenVPN and OpenConnect). Same VM as W29, installed app, standard user, your own OpenVPN and OpenConnect test servers.** None of this has run on Windows.

1. **Import .ovpn**: import a synthetic profile with its certificate files, read the review, **Save & Connect**. `ipconfig`, `route print` and `Get-DnsClientServerAddress` show the tunnel, its routes and DNS.
2. **OpenConnect sign-in**: **Add VPN** with server, type, username and password; check the certificate question, **Remember on this device**, then off and on again without typing.
3. **Disconnect** restores routes and DNS: compare with the output from before connecting.
4. **Tray and close**: close the window with a VPN on (it stays in the tray; the tray menu lists the VPN and **Quit and disconnect VPN** works). Try each choice of **When I close the window**.
5. **Second launch**: start rs-termix again while it is hidden. The first window is raised and the new process exits. With `serve` running on the same database, the desktop refuses to start.
6. **Notifications**: restart the test server while the window is hidden. Note which notifications appear and under which name.
7. **Sleep**: connect, sleep the machine (or suspend the VM), wake. The row reconnects or says it needs sign-in; routes and DNS are sane.
8. **Crash**: end rs-termix in Task Manager while connected. The client stops, and routes and DNS return. Check the private temporary folder under `%LOCALAPPDATA%\rs-termix` for key files left behind.

Capture: exact row texts, the three command outputs before, during and after, and screenshots of the tray menu and notifications.

**W30. Hosted runners (optional, needs the branch pushed and the packaging merged).** Dispatch "Desktop packages and release" (`desktop.yml`) in `build-only` mode: it compiles the Windows release and runs `package.py` without creating a release or tag. Dispatch `vpn-platforms.yml` with `platform=windows` only after the placeholders are pinned; with `setup=true` it runs `check-setup.ps1` on the runner.

## 5. macOS checklist

Run on an Apple Silicon Mac and on an Intel Mac; fill one table per machine. Run from the repository root in zsh. Record the macOS version and architecture (`sw_vers`, `uname -m`).

For every failed step capture: the exact command, the full first error, and `~/.local/share/rs-termix/logs/` (or `<db dir>/logs/` when `--db` is used). Note every system prompt (Keychain, Local Network, Gatekeeper) verbatim.

### Build and automated checks

**M1. Directory modes. Do this first; it takes ten seconds.**

```sh
stat -f '%Su:%Sg %Lp %N' / /private /private/var /private/var/run /Library /Library/LaunchDaemons /opt /opt/local 2>&1
```

Expected for the code to work: every directory owned by root with no group or other write bit. If `/private/var/run` prints `root:daemon 775`, the installed VPN path is broken for everyone (risk 1 on macOS) and the `--check-vpn` run in M29 will fail with "VPN socket parent is not protected". Report the output either way.

**M2. Web build.**

```sh
npm --prefix apps/web ci
npm --prefix apps/web run format:check
npm --prefix apps/web run check
npm --prefix apps/web run build
```

Expected: all succeed.

**M3. Build.**

```sh
cargo fmt --all --check
cargo build --locked -p rs-termix
cargo check --locked -p rs-termix --no-default-features
file target/debug/rs-termix
codesign -dv target/debug/rs-termix
```

Expected: no errors; `file` reports the machine's architecture; on Apple Silicon the binary is at least ad-hoc signed. First contact with a macOS compiler, so errors are plausible, most likely in `crates/runtime/src/projects/process.rs`, `credentials.rs`, `identity.rs`, `network/vpn/macos.rs` and `network/vpn/macos/broker.rs`. Capture: every error with file and line. Stop and report if the build fails.

On Apple Silicon also check the Intel target compiles:

```sh
rustup target add x86_64-apple-darwin
cargo build --locked -p rs-termix --target x86_64-apple-darwin
file target/x86_64-apple-darwin/debug/rs-termix
```

Expected: `Mach-O 64-bit executable x86_64`.

**M4. Unit tests.**

```sh
cargo test --locked --workspace
```

Expected: pass. Not verified. Capture: failed test names and output.

**M5. Clippy.**

```sh
cargo clippy --locked --workspace --all-targets -- -D warnings
```

Expected: no warnings. Capture: every diagnostic with file and line.

**M6. Packaging unit tests.**

```sh
python3 -B -m unittest discover -s packaging -p 'test_*.py'
```

Expected: pass, with the Linux-only test skipped.

**M7. VPN unit tests.**

```sh
cargo test --locked -p rs-termix --bin rs-termix network::vpn::
```

Expected: pass, including `macos::tests::kernel_peer_matches_current_executable` (proves the peer-identity calls work on this OS version and architecture) and `stop_waits_for_owned_child_and_leaves_other_child_alive`.

**M8. Keychain roundtrip with a throwaway keychain. Disposable Mac or VM only, not verified.** The test is marked "Only on a disposable macOS runner with a throwaway default keychain" (`crates/runtime/src/credentials.rs:277`). It changes the user's default keychain and keychain search list while it runs. Never run the ignored tests against your login keychain. The recipe mirrors `.github/workflows/vpn-platforms.yml`, plus a restore of the search list, which the workflow skips because its runner is thrown away. Run it in one zsh session so the variables survive:

```sh
security list-keychains -d user                      # write this output down
PREV=$(security default-keychain -d user | cut -d'"' -f2)
PREVLIST=("${(@f)$(security list-keychains -d user | sed -e 's/^ *"//' -e 's/"$//')}")
security create-keychain -p test /tmp/rst.keychain-db
security unlock-keychain -p test /tmp/rst.keychain-db
security default-keychain -d user -s /tmp/rst.keychain-db
security list-keychains -d user -s /tmp/rst.keychain-db
rustc --edition 2024 scripts/test-vpn-client.rs -o "$TMPDIR/vpn-client"
RS_TERMIX_TEST_VPN_CLIENT="$TMPDIR/vpn-client" cargo test --locked -p rs-termix --bin rs-termix native_vpn_ -- --ignored --test-threads=1
security default-keychain -d user -s "$PREV"
security list-keychains -d user -s "${PREVLIST[@]}"
security delete-keychain /tmp/rst.keychain-db
security default-keychain -d user
security list-keychains -d user
```

Expected: tests pass, and the last two lines show the original default keychain and the original search list (compare with what you wrote down). If anything fails midway, run the last five lines by hand. If the search list does not match, restore it with `security list-keychains -d user -s <each original path>`.

**M9. Browser suites.**

```sh
export CHROME_PATH='/Applications/Google Chrome.app/Contents/MacOS/Google Chrome'
export RS_TERMIX_BINARY="$PWD/target/debug/rs-termix"
for t in smoke workspace identity terminal files scripts network docker projects account account-live ai; do npm --prefix apps/web run test:$t || echo "FAILED $t"; done
```

Expected: pass. Not verified. `test:identity` skips key import on macOS (Linux-gated). `test:terminal` needs `/usr/bin/ssh`. Capture: each `FAILED` line with the assertion text.

**M10. Built-in SSH engine against a container (optional).** Needs podman (`podman machine start`) or Docker Desktop running. Look in Keychain Access for `rs-termix` items before and after: key cases store the device key in the real keychain.

```sh
python3 -B scripts/test-ssh-engine.py target/debug/rs-termix; echo "exit $?"
```

Expected: exit 0; exit 77 means no container tool was found. Never run on macOS; forwarding cases may behave differently through the VM. Skip everything Linux- or Xvfb-only: `test-ai.py`, `test-vpn.py`, `test-vpn-lab.py`, `test-native-ssh.py`, `test-desktop.py`, `docs/benchmarks/installed.py`, `test-docker-engine.py`, `test-docker-volumes.py`, `test-docker-compose.py`, `packaging/check-vpn-linux.sh`. The POSIX fixtures (`test-loopback.py`, `test-network.py` and similar) might run in a virtualenv with `scripts/requirements-test.txt` but are not verified; if you try them, use `--ssh-engine system` first.

### Feature checks (manual)

UI labels describe the control's purpose; exact wording was not verified against the macOS build.

**M11. First start and window.**

```sh
./target/debug/rs-termix --db "$TMPDIR/rst/hosts.sqlite3"
lsof -nP -iTCP -sTCP:LISTEN | grep rs-termix
```

Expected: the window opens with crisp text on Retina and non-Retina displays; `lsof` prints nothing (the desktop starts no web server); Cmd+Q and the red close button exit cleanly. Then build the portable app (M27) and start it by double-click from Finder. A Finder launch passes no `--db` and uses the default profile location, so do the real profile pre-check from section 3 first. Expected: Gatekeeper interferes because nothing is notarised; on macOS 15 and later approval is in System Settings > Privacy & Security. Capture: every prompt verbatim.

**M12. Default paths and permissions.** Do the real profile pre-check from section 3 first. Start once with no `--db`, quit, then:

```sh
echo "$XDG_DATA_HOME"
stat -f '%Lp %N' ~/.local/share/rs-termix ~/.local/share/rs-termix/logs ~/.local/share/rs-termix/logs/* ~/.local/share/rs-termix/hosts.sqlite3*
ls ~/Library/Application\ Support | grep -i termix
```

Expected: the `echo` prints an empty line (the lookup order is the same as on Windows: if `XDG_DATA_HOME` is set, the data is under it instead and the `stat` paths must be changed to match); data is under `~/.local/share/rs-termix` (not Application Support; the `grep` prints nothing); `logs` is 700 and log files 600. Record the mode of the data directory and the SQLite file, and report if either is group- or other-readable.

**M13. Add a host and connect with a password (built-in engine).**

```
Hosts > add host > address, port and user of the synthetic host > password authentication > connect
```

Expected: unknown-host-key prompt with fingerprint, then a shell. Resize and run `stty size`; run `seq 1 200000` (no hang, no truncated tail); `exit` ends the pane within about a second. Reconnect: no prompt.

**M14. Terminal keys.** In a pane run `cat -v`, then:

```
Physical Control+C
Select text, Cmd+C, then Cmd+V at a shell prompt
Option+B and Option+F in bash; one accented character typed with a dead key
```

Expected: Control+C interrupts `cat` and copies nothing; Cmd+C and Cmd+V copy and paste. If Control+C copies instead, the modifier mapping at `crates/runtime/src/desktop/sessions.rs:831-838` is inverted. Record what Option and dead keys send.

**M15. Changed host key.** Regenerate the synthetic host's keys (commands in W15), then reconnect. Expected: refused with a changed-key message until you remove the old key deliberately.

**M16. Key authentication and keychain.**

```
Edit Host > paste test_ed25519 > save > connect > quit > relaunch > connect
Keychain Access > search "rs-termix"
```

Expected: works before and after restart; an item with service `rs-termix`, account `ssh-device-v1` exists. That item is shared by every rs-termix database for this macOS user: if it was on your list from section 3, do not delete it, now or at clean-up. Also import the key from a file through the native file dialog instead of pasting (see M25b). Then tick "remember password" on the password host, quit, relaunch, connect: one click, no prompt. Rebuild the binary (`touch crates/runtime/src/main.rs && cargo build --locked -p rs-termix`) and relaunch: record whether macOS asks "rs-termix wants to use your confidential information", and confirm that Deny gives a clear error and no crash.

**M17. SSH agent.**

```sh
ssh-add test_ed25519
ssh-add -l
```

Connect to the key-only account with each engine, once with the app started from Terminal and once from Finder or the Dock. Expected: both authenticate through Apple's agent. An agent configured only in shell start-up files (1Password, Secretive) is expected to work from Terminal only; record the error from a Finder launch.

**M18. System OpenSSH engine and the temporary key file.** Select the system engine (or start with `--ssh-engine system`), connect with the attached key, and while connected:

```sh
ls -la "$TMPDIR" | grep '\.tmp'
ps -ww -o args= -p $(pgrep -f '/usr/bin/ssh ' | head -1)
```

The key file is named `.tmpXXXXXX` (a dotfile, `crates/runtime/src/identity.rs:211-212`), so plain `ls -l` does not show it; use `ls -la` every time.

Expected: the `-i` path is a 0600 file under `$TMPDIR` owned by you; after disconnect the same `ls -la "$TMPDIR" | grep '\.tmp'` no longer lists it; `pgrep -lf /usr/bin/ssh` shows no leftover child. Then `kill -9` rs-termix while connected and run the `ls -la` line again. **Expected weakness:** the decrypted key file is probably left behind; record it and delete it.

**M19. Local Network permission (macOS 15 and 26).** From the Finder-launched app, connect to a host on the LAN (not localhost) with each engine and open a Files pane. Expected: at most one system prompt; after Allow, the connection works. With Don't Allow: an unreachable-style error, not a hang. Record what happens; the app's `Info.plist` has no `NSLocalNetworkUsageDescription`.

**M20. Files (SFTP).**

```
Upload and download a 100 MB file and a file whose name has spaces, quotes and non-ASCII characters
shasum -a 256 <local file>
```

Expected: hashes match; names round-trip with no duplicate or missing entries.

**M21. Tunnels.**

```
Network > new local forward > 127.0.0.1:18080 to the web port on the synthetic host > start
curl http://127.0.0.1:18080
Stop the tunnel
lsof -nP -iTCP:18080 -sTCP:LISTEN
```

Expected: a response; nothing listening after stop. Repeat with each engine.

**M22. Docker.** Launch from Finder with Docker Desktop running and open the local Docker view. Expected: containers listed; pulling a small public image works (credential helper found). With Docker Desktop stopped and Colima running: the failure mentions another engine's socket rather than a generic error. With no Docker: a "not installed" state.

**M23. Projects, tool discovery and process groups.**

```sh
cargo test --locked -p rs-termix --bin rs-termix projects::
```

The automated run does not test process-group teardown on macOS: the cancel and timeout tests are Linux-only (`crates/runtime/src/projects.rs:686-773`). Only the manual Stop check below covers risk 10.

Then run a long Terraform command from the app and press Stop. Expected: tests pass; `pgrep -lf terraform` shows no survivors within about 10 seconds and the UI reports stopped. From a Finder launch note which tools are detected. **Expected gap:** `codex` and `claude` are found only on the Finder PATH or in `~/.local/bin`, so a Homebrew or npm-global install shows as missing; `gh` is found only in `/opt/homebrew/bin` or `/usr/local/bin`.

**M24. VPN, portable. Disposable Mac or VM, MacPorts OpenConnect, your own test gateway.**

```sh
sudo mkdir -p /usr/local/bin
sudo cp target/debug/rs-termix /usr/local/bin/rs-termix-portable     # a portable VPN needs a root-owned folder
/usr/local/bin/rs-termix-portable --check-vpn
ifconfig | grep -A3 utun
scutil --dns
netstat -rn
pgrep openconnect
```

Then connect from that copy and check again with the four commands. Expected (from reading the code, not verified): with MacPorts OpenConnect and root-owned folders, `--check-vpn` prints "OpenConnect is installed. OpenVPN: VPN on this system needs the rs-termix installer, which is not released yet." Without MacPorts, or with Homebrew only (by design): that "needs the rs-termix installer" text as an error. Connect: one administrator prompt, "Connected", a `utun` address, VPN resolvers in `scutil --dns`. Disconnect: routes and DNS restored, no `openconnect` process. Remove `/usr/local/bin/rs-termix-portable` afterwards. Capture: status text and the four command outputs before, during and after.

**M25. Diagnostics bundle and crash handler.**

```sh
./target/debug/rs-termix --db "$TMPDIR/rst/hosts.sqlite3" diagnostics --output "$TMPDIR/rst/diagnostics.txt"
./target/debug/rs-termix --db /System/x/hosts.sqlite3
```

Expected: the first writes the file. **Known gaps:** the system line says only `macos aarch64` or `macos x86_64` with no OS version, and OpenConnect is reported missing for the bundled copy, and for a MacPorts copy unless `/opt/local/sbin` is on the PATH the process was started with (usual in Terminal with MacPorts set up, not in a Finder launch). The second prints an `Error: ...` line on stderr and exits non-zero (check with `echo $?`). A `fatal:` record goes to the log file only, and only when the log directory is writable; with this `/System/x` path it is not, so expect no `fatal:` line anywhere. Launched from Finder, a startup failure shows no dialog (known gap). Read the bundle for secrets before attaching.

**M25b. Browser links, native file dialogs and permissions of written files.** None of these macOS code paths has ever run.

```
(a) Account view > press each GitHub link or button
(b) Use the native file dialog for: importing a key from a file (Edit Host),
    choosing an upload source and a download destination (Files),
    choosing a backup or export destination (Manage, Docker)
    For each: open it and press Cancel once, then open it again and choose
(c) Docker tool > back up a volume into a new folder $TMPDIR/rst/backup
    Manage > back up or export the database into the same folder
```

```sh
stat -f '%Lp %N' "$TMPDIR/rst/backup" "$TMPDIR/rst/backup"/*
```

Expected: (a) the default browser opens the GitHub page (started through `/usr/bin/open`, `crates/runtime/src/desktop/account.rs:334-357`). (b) the macOS panel opens each time, also when the app was started from Finder; Cancel changes nothing and shows no error; the chosen file or folder is the one used. A dialog that fails to open looks the same as Cancel, so report it if nothing appears. Note any Files and Folders or Downloads permission prompt verbatim. (c) the files are mode 600; the folder the Docker backup wrote into is 700 (`docker/backup.rs:76-92`, `desktop/destinations.rs:111`, `crates/core/src/schema.rs:377`). Report any other mode.

**M26. Intel only.** Compare redraw smoothness with `yes | head -200000` in a pane (rendering is software-only). On a release build:

```sh
otool -l target/x86_64-apple-darwin/release/rs-termix | grep -A3 LC_BUILD_VERSION
```

Expected: `minos 12.0`.

### Packaging and installer

**M27. Portable package.** `target/packages` must be empty or absent. Use the triple and platform for the machine: `aarch64-apple-darwin` with `macos-arm64`, or `x86_64-apple-darwin` with `macos-x64`.

```sh
MACOSX_DEPLOYMENT_TARGET=12.0 cargo build --release --locked -p rs-termix --target aarch64-apple-darwin
python3 packaging/package.py --target aarch64-apple-darwin --platform macos-arm64
```

Expected: `rs-termix-0.3.1-macos-arm64`, the matching `.tar.gz` holding `rs-termix.app`, and `SHA256SUMS` in `target/packages`.

**M28. VPN pkg build.**

```sh
brew install openconnect openvpn
brew info --json=v2 --formula openvpn
python3 packaging/vpn_macos.py --binary target/aarch64-apple-darwin/release/rs-termix --version 0.3.1 --output target/setup.pkg
```

Expected: `target/setup.pkg`, `target/setup-sources.tar.gz` and one JSON line with `minimum_macos` and `architecture`; record both values (the minimum may be well above 12.0 because of Homebrew bottles). **Fails by design** with "Homebrew has OpenVPN X; this package pins 2.7.10" if Homebrew's stable version differs. Never run, so a dylib relocation failure ("Unresolved dependency", "External dependency after relocation") is plausible.

**M29. Installer check, upgrade and uninstall. Disposable Mac or VM only.** `packaging/macos/check-setup.sh` **cannot be used here**: it exits unless run on a GitHub-hosted macOS runner. Manual procedure:

```sh
sudo installer -pkg target/setup.pkg -target /
launchctl print system/io.github.rs-termix.vpn
stat -f '%Su %Lp' /var/run/io.github.rs-termix.vpn.sock
cd /Library/rs-termix/rs-termix.app/Contents/Resources/vpn
stat -f '%u:%Lp %N' openconnect openvpn vpnc-script dns-updown openssl.cnf
codesign --verify --deep --strict /Library/rs-termix/rs-termix.app
/Library/rs-termix/rs-termix.app/Contents/MacOS/rs-termix --check-vpn
```

Expected: the service is listed with socket `VPN`; the socket is `root 666`; the four executables are `0:755` and `openssl.cnf` is `0:644` and empty; the signature verifies; `--check-vpn` as the logged-in console user prints "Bundled OpenConnect and VPN service ready." The same command over an ssh login as another user fails with "VPN service rejected client" (by design).

**Likely to fail** (see M1): if `--check-vpn` fails for the console user with "VPN socket parent is not protected", that confirms the `/var/run` bug. Capture stderr.

With a test gateway, connect, then test each of: normal disconnect; `kill -9` of the rs-termix window process; `sudo launchctl kill SIGTERM system/io.github.rs-termix.vpn`; sleep and wake; fast user switching. Expected after each: `openconnect` exits within about 10 seconds and the default route and `scutil --dns` return to their earlier values.

Upgrade: install the same pkg again and repeat the checks. Uninstall with the commands from `packaging/macos/README.md`:

```sh
sudo launchctl bootout system/io.github.rs-termix.vpn
sudo rm -f /Library/LaunchDaemons/io.github.rs-termix.vpn.plist
sudo rm -f /var/run/io.github.rs-termix.vpn.sock
sudo rm -rf /Library/rs-termix/rs-termix.app
sudo rmdir /Library/rs-termix
if [ "$(readlink /Applications/rs-termix.app)" = /Library/rs-termix/rs-termix.app ]; then
    sudo unlink /Applications/rs-termix.app
fi
sudo pkgutil --forget io.github.rs-termix.vpn
```

Expected: `launchctl print system/io.github.rs-termix.vpn` now fails and `/Library/rs-termix` is gone.

**M29b. VPN app behaviour (OpenVPN and OpenConnect). Same disposable Mac or VM as M29, installed app, your own test servers.** None of this has run on macOS.

1. **Import .ovpn**: import a synthetic profile with its certificate files, read the review, **Save & Connect**. `ifconfig`, `netstat -rn` and `scutil --dns` show the tunnel, its routes and DNS.
2. **OpenConnect sign-in**: **Add VPN** with server, type, username and password; check the certificate question, **Remember on this device**, then off and on again without typing.
3. **Disconnect** restores routes and DNS: compare with the output from before connecting.
4. **Menu bar icon and close**: close the window with a VPN on (it stays in the menu bar; **Quit and disconnect VPN** works, and Cmd+Q asks first). Try each choice of **When I close the window**.
5. **Second launch**: open the app again while it is hidden, and run the binary from Terminal with the same database. The first window is raised. With `serve` running on the same database, the desktop refuses to start.
6. **Notifications**: restart the test server while the window is hidden. Note which notifications appear and any permission prompt.
7. **Sleep**: connect, sleep, wake. The row reconnects or says it needs sign-in; routes and DNS are sane.

Capture: exact row texts, the command outputs before, during and after, and screenshots of the menu and notifications.

**M30. Hosted runners (optional, needs the branch pushed and the packaging merged).** Dispatch `desktop.yml` in `build-only` mode for the `macos-arm64` and `macos-x64` artefacts (the Intel binary is cross-built there and never executed, so run it on the Intel Mac). Dispatch `vpn-platforms.yml` with `platform=macos` and `setup=true` to run the guarded `check-setup.sh` on `macos-26` and `macos-15-intel`.

## 6. Known risks

Ranked by how likely the code is wrong and how much breaks if it is. Paths are relative to `crates/runtime/src/` unless they start elsewhere. None of this has been executed.

### Both systems

1. **Compilation.** The Linux cross-check (section 1) type-checked only `rs-termix-sync`, for `x86_64-pc-windows-msvc`, `x86_64-pc-windows-gnu` and `aarch64-apple-darwin`. `rs-termix-core` and the runtime crate were not type-checked for any of them, and `x86_64-apple-darwin` was not attempted. Suspects on Windows: `network/vpn/windows.rs:57-66` and `198-201`, the glob imports in `network/vpn/windows/service.rs:3-13`, `credentials/windows_vpn.rs:41-48`, `diagnostics.rs:142`. On macOS: `projects/process.rs:148-159` and `185-198` (new file), the `cfg` matrix at `credentials.rs:230-233`, `identity.rs:109-134` and `202-218`, the libc symbols in `network/vpn/macos.rs` and the hand-declared `launch_activate_socket` at `network/vpn/macos/broker.rs:37-43`. Platform-only warnings fail `clippy -D warnings`.
2. **Tests touch the real credential store.** The SSH device key is `rs-termix` / `ssh-device-v1` in Credential Manager or Keychain (`identity.rs:109-134`); only Linux uses a file. Any automated or manual key import writes there. The entry name is fixed, so it is shared by every database of that OS user, whatever `--db` says: deleting it during a test breaks the saved keys of a real profile on the same account (section 3).

### Windows

1. **Installed VPN, SYSTEM token check** (`network/vpn/windows/service.rs`). The desktop opens the impersonated LocalSystem token with `OpenAsSelf=1`, so the access check runs as the medium-integrity user. If denied, every connect and `--check-vpn` on an installed build fails. `--check-vpn` passes the raw probe error through, expected here "Cannot inspect VPN service token."; a connect from the desktop shows its own error on the VPN row. "The VPN component is damaged. Repair the rs-termix installation." means the service registration or bundled file check failed.
2. **Portable VPN, cross-integrity token read** (`network/vpn/windows.rs:141-164`, `243`). The unelevated desktop calls `OpenProcessToken` on the elevated helper, which may be denied. The same-SID rule also means a standard user using another administrator's credentials always fails.
3. **VPN activation window** (`network/vpn/tunnel.rs:181-193`, `227-233`). Only 5 seconds between OpenConnect printing "Configured as" and the address being bindable; `vpnc-script-win.js` can be slower. Result: FAILED and a killed tunnel on a working gateway. It also depends on that line reaching a piped stdout.
4. **VPN console and stop** (`network/vpn/windows.rs:285-326`). A console window may stay visible under Windows Terminal. If Ctrl+C does not reach OpenConnect, the tunnel is killed after 15 seconds and routes or DNS may be left behind.
5. **Test harness strips the environment** (`apps/web/tests/harness.mjs:30-37`; `scripts/test-ssh-engine.py:166-177`, `259`). Isolated launches may not start or may read the real profile, `~/.ssh` and agent.
6. **Plaintext key on disk** (`identity.rs:202-218`). With the system engine, the decrypted key sits in `%LOCALAPPDATA%\.tmp*` and survives a kill. Not verified that ssh.exe accepts its inherited ACL or can open it while the app holds the handle.
7. **ssh.exe with a cleared environment and no `USERPROFILE`** (`terminal.rs:152-166`, `network/ssh.rs:23-39`, `docker/engine.rs:135-144`). If Win32-OpenSSH cannot find `known_hosts`, tunnels and Docker over SSH fail host-key verification for hosts already trusted in the terminal. The call sites pass different environments (`files/sftp.rs:569-620`).
8. **ConPTY** (`terminal.rs:34-40`, `764-783`). Escape sequences, resize, exit detection through a 200 ms poll, and leftover `conhost.exe` or `ssh.exe` after closing a tab were never observed.
9. **Keyring blob size** (`account.rs:323-333`). The Windows backend holds about 1,280 characters; the sync login is one unbounded JSON string. "Remember this device" may fail on Windows only.
10. **Keyring keys depend on the canonical database path** (`account.rs:313-321`, `ssh/secrets.rs:155-166`). The same file opened through another drive letter or UNC path loses its saved logins silently.
11. **Console attach for CLI use** (`main.rs:257-270`, `diagnostics/console.rs:35-88`). Output can land after the prompt; interactive prompts and stdio MCP from a terminal may misbehave; `package.py`'s smoke check depends on it.
12. **VPN service cannot be stopped** (`network/vpn/windows/service.rs:221-232`). If it hangs it stays RUNNING, every later connect reports busy, and only an administrator `taskkill` or a reboot clears it.
13. **No ACL is set anywhere** (`diagnostics.rs:200-216`, `core/src/schema.rs:377`). Data is private only because `%LOCALAPPDATA%` is; a `--db` on a shared folder is as readable as that folder.
14. **Hard-coded `C:\Windows`** (`terminal.rs:91-94`, `identity.rs:233-258`). Windows on another drive, or without the OpenSSH client feature, loses the fallback engine and validation of unusual key formats.
15. **Projects** (`projects/process.rs:1-5`, `211-215`, `254-257`; `projects/files.rs:395-415`, `487-490`). Cancel kills only the direct child and may wait the full grace period; `\\?\` working directories; `git clone` may flash a console.
16. **Smaller gaps.** No dialog for a desktop panic (`diagnostics.rs:314-358`); `gh` found only at one fixed path (`account/cli.rs:11-12`); AI runners need a native `.exe` (`ai/runners.rs:62-81`); log rotation by rename over open files (`diagnostics.rs:120-160`); no direct Docker named-pipe client (`docker/discovery.rs:47-60`).

### macOS

1. **Installed VPN socket check** (`network/vpn/macos/broker.rs:116-131`). Every ancestor of the socket must be root-owned with no group write. Stock `/private/var/run` is normally `root:daemon 775`, which would make the installed VPN and `--check-vpn` fail for every user. Step M1 settles it.
2. **Peer identity on a launchd socket** (`network/vpn/macos/broker.rs:28-33`, `83-97`; `network/vpn/macos.rs:173-212`). Assumes the peer PID semantics of a launchd-created listener and compares executable inodes; App Translocation, the `/Applications` symlink or Rosetta may make the service reject a legitimate user.
3. **Modifier mapping** (`desktop/sessions.rs:831-838`). Correct only if Slint reports Command as `control` and Control as `meta` on macOS. If wrong, Control+C copies instead of interrupting.
4. **Tunnel readiness** (`network/vpn/tunnel.rs:181-244`). Depends on OpenConnect printing "Configured as ..., with SSL" promptly to a pipe; otherwise a working tunnel is torn down after 90 seconds.
5. **Portable elevation** (`network/vpn/macos.rs:30-34`, `45-56`, `95-110`). `osascript` gives effective root but perhaps not real uid 0; the 86,400-second wrapper may end tunnels at 24 hours; a group-writable `/opt` or `/opt/local` silently disables portable VPN.
6. **Keychain with ad-hoc signatures** (`credentials.rs:230-273`, `identity.rs:109-134`). Each build has a new code identity, so macOS may re-prompt after every upgrade; a denial on `ssh-device-v1` makes every saved key unreadable (fails closed, generic message).
7. **Plaintext key in `$TMPDIR`** (`identity.rs:202-218`). Survives a hard kill; Linux uses a memfd and has no such state.
8. **Local Network privacy and Gatekeeper.** No `NSLocalNetworkUsageDescription` (`packaging/vpn_macos.py:214-218`); LAN connections may be blocked silently. Unsigned artefacts are quarantined.
9. **Route and DNS clean-up** after SIGINT, a crash, a launchd SIGTERM and sleep or wake (`network/vpn/macos.rs:214-233`, `network/vpn/macos/broker.rs:104-111`).
10. **Process-group teardown** (`projects/process.rs:185-198`). Darwin returns different errors for `kill(-pgid, 0)` on zombie-only groups; Stop could hang or report stopped while workers survive.
11. **PTY end of stream** (`terminal.rs:758-800`). Darwin PTYs can drop trailing output or signal EOF differently.
12. **Finder launches see a minimal environment.** Agents from shell start-up files are invisible (`ssh/agent.rs:62-71`); AI runners and `gh` are not found (`ai/runners.rs:30-36`, `account/cli.rs:13-14`); Docker credential helpers may be off PATH (`docker/engine.rs:209-216`).
13. **Data location and visibility.** `~/.local/share/rs-termix` rather than Application Support (`main.rs:190-199`); the data directory is created with the default umask (`main.rs:385`); no startup error dialog and no OS version in diagnostics (`diagnostics.rs:251-260`, `378-389`); `diagnostics/export.rs:145-165` looks for OpenConnect only in `/usr/bin`, `/usr/sbin` and the PATH directories, so it misses the bundled copy always and the MacPorts copy when `/opt/local/sbin` is not on the process PATH (Finder launches).
14. **Intel.** The x86_64 release binary is cross-built and never executed in CI; the 12.0 deployment target is asserted, never tested.

### Packaging

1. `vpn_windows.py` has never run end to end (the placeholder gate stops it), and the pinned artefacts carry layout assumptions that are documented only in code.
2. Both check scripts are gated to hosted runners and destructive; there is no scripted installer check for a personal machine.
3. The packaging bundles OpenVPN, `ovpn-dco` and `tap-windows6`, and the runtime now has OpenVPN code for Windows and macOS. That code has never run, so W29b and M29b are its first use.
4. `packaging/windows/NOTICES.md:51` still shows `--version 0.1.0`; the crate is at 0.3.1.

## 7. What to bring back

Fill one table per machine (Windows, Apple Silicon Mac, Intel Mac). Step numbers are the W and M numbers above.

Machine details:

```
OS and build (winver / sw_vers):
Architecture:
rustc / cargo / node / python versions:
Account type (standard or administrator):
Session (local console, RDP, VM console):
Windows only: is Windows Terminal the default terminal application?
Commit or patch the code came from:
Was the newer packaging included (yes/no):
```

Result is one of: **Pass**, **Fail**, **Fail as predicted** (a step marked EXPECTED TO FAIL, Likely to fail or Expected weakness that failed for the stated reason), **Skipped**. Give a reason for every Skipped (for example "no test gateway", "no disposable VM", "real device key present"). Notes hold exact error text, prompts, timings and windows that flashed.

Windows table:

| Step | Result | Reason if skipped | Notes | File |
| --- | --- | --- | --- | --- |
| W1 Web build | | | | |
| W2 Debug and release build | | | | |
| W3 Unit tests | | | | |
| W4 Clippy | | | | |
| W5 Packaging unit tests | | | | |
| W6 VPN unit tests | | | | |
| W7 Credential Manager roundtrip | | | | |
| W8 Browser suites | | | | |
| W9 (nothing to run) | | | | |
| W10 First start and window | | | | |
| W11 Console output, serve stop, token not in log | | | | |
| W12 Startup error dialog | | | | |
| W13 Default paths and permissions | | | | |
| W14 Password connect | | | | |
| W15 Changed host key | | | | |
| W16 Key authentication and device key | | | | |
| W17 Keyring remember | | | | |
| W18 SSH agent | | | | |
| W19 System OpenSSH and ConPTY | | | | |
| W20 System OpenSSH key file | | | | |
| W21 Files | | | | |
| W22 Tunnels | | | | |
| W23 Docker | | | | |
| W24 Projects and AI runners | | | | |
| W25 VPN portable | | | | |
| W26 Diagnostics and crash handler | | | | |
| W26b Links, dialogs, file permissions | | | | |
| W27 Portable package | | | | |
| W28 Installer build | | | | |
| W29 Installer check, upgrade, uninstall | | | | |
| W29b VPN app behaviour | | | | |
| W30 Hosted runners | | | | |

macOS table (fill it once for the Apple Silicon Mac and once for the Intel Mac):

| Step | Result | Reason if skipped | Notes | File |
| --- | --- | --- | --- | --- |
| M1 Directory modes | | | | |
| M2 Web build | | | | |
| M3 Build (and Intel target on Apple Silicon) | | | | |
| M4 Unit tests | | | | |
| M5 Clippy | | | | |
| M6 Packaging unit tests | | | | |
| M7 VPN unit tests | | | | |
| M8 Keychain roundtrip | | | | |
| M9 Browser suites | | | | |
| M10 Built-in SSH engine container test | | | | |
| M11 First start and window | | | | |
| M12 Default paths and permissions | | | | |
| M13 Password connect | | | | |
| M14 Terminal keys | | | | |
| M15 Changed host key | | | | |
| M16 Key authentication and keychain | | | | |
| M17 SSH agent | | | | |
| M18 System OpenSSH and key file | | | | |
| M19 Local Network permission | | | | |
| M20 Files | | | | |
| M21 Tunnels | | | | |
| M22 Docker | | | | |
| M23 Projects and process groups | | | | |
| M24 VPN portable | | | | |
| M25 Diagnostics and crash handler | | | | |
| M25b Links, dialogs, file permissions | | | | |
| M26 Intel only | | | | |
| M27 Portable package | | | | |
| M28 VPN pkg build | | | | |
| M29 Installer check, upgrade, uninstall | | | | |
| M29b VPN app behaviour | | | | |
| M30 Hosted runners | | | | |

Recorded values (the steps ask for these specifically):

```
Windows
W8   which suites failed, and whether the "listening at" line reached piped stderr:
W11  did output arrive before or after the prompt (cmd.exe / PowerShell):
W11  did Ctrl+C stop serve, or was taskkill needed:
W13  icacls entries on the data folder and database:
W16  was ssh-device-v1 present before testing (yes/no):
W19  message if ssh.exe could not find known_hosts:
W20  key file left behind after Task Manager kill (yes/no):
W23  docker.exe found when off PATH (yes/no):
W24  cancel time, leftover provider processes, \\?\ prefix shown (yes/no):
W25  exact VPN status texts and time to connected:
W26b icacls entries on the backup folder and files:
W29  exact --check-vpn text and exit code (console / RDP); connect text over RDP:
W29  oemNN.inf names added by setup; any left after uninstall:
W29b time to connected per VPN; did routes and DNS return; notification names:

macOS (per machine)
M1   full stat output:
M12  mode of the data directory and of hosts.sqlite3:
M14  what Control+C did; what Option+B, Option+F and a dead key sent:
M16  keychain prompt after rebuild (yes/no, text):
M17  error from a Finder launch with a shell-only agent:
M18  key file left behind after kill -9 (yes/no):
M19  Local Network prompt text and result of Don't Allow:
M23  tools detected from a Finder launch; survivors after Stop:
M25b modes of the backup folder and files:
M28  minimum_macos and architecture from the JSON line:
M29  exact --check-vpn text; time for openconnect to exit in each teardown case:
M29b time to connected per VPN; did routes and DNS return; prompts seen:
```

Attach:

- Full terminal output of every failed build, test and clippy run (not just the tail).
- The log folder: `%LOCALAPPDATA%\rs-termix\logs\` on Windows, `~/.local/share/rs-termix/logs/` on macOS, or `<db dir>/logs/` for runs with `--db`. Include any `rs-termix-crash-*.txt`.
- The diagnostics bundle from W26 or M25.
- For VPN steps: route and DNS output before, during and after; on Windows the System event log entry for `rs-termix-vpn`, the setup and uninstall logs (`rst-setup.log`, `rst-uninstall.log`; they exist only because W29 passes `/LOG=`) and the three `pnputil` driver lists.
- The `icacls` and `stat` outputs from W13, W20, W26b, M1, M12, M25b and M29.
- Any capture of the `serve` line from W11 with everything after `#token=` replaced by `REDACTED`.
- Screenshots of unexpected console windows, system prompts and error dialogs.

**Check everything for secrets before you send it.** The diagnostics command is written to remove secrets and the logs are meant to hold none, but none of that has been verified on these systems. Search the files for the test passwords and passphrases you used, for `PRIVATE KEY`, for tokens, and for real host names, user names and home-directory paths. Crop screenshots that show other applications. Do not attach any SQLite database, key file or the temporary key files from W20 and M18.

Before you finish, clean up: delete from Credential Manager or Keychain Access only the `rs-termix` entries that were not on the list you made in section 3 (never an `ssh-device-v1` entry that existed before testing: it belongs to the real profile and its saved keys cannot be read without it); delete the temporary databases, the backup folder from W26b or M25b, any leftover key file, and the synthetic host. Move the real profile folder back if you moved it aside, and on macOS confirm the default keychain and search list are the original ones if you ran M8.

## 8. What stays blocked without signing certificates

- **macOS.** The only signing is ad-hoc. There is no Developer ID Application signature, no `productsign` of the pkg and no notarisation anywhere in `packaging/` or the workflows. Gatekeeper will block or quarantine the pkg and the portable app on any Mac other than the one that built them until the user approves them in Privacy & Security. Needs an Apple Developer ID (Application and Installer) and notarisation steps, which do not exist yet. Until then the keychain re-prompt behaviour in risk 6 cannot be settled for real upgrades either.
- **Windows.** There is no `signtool` or Authenticode step for `rs-termix.exe` or `setup.exe`; SmartScreen may warn on first run. Needs a Windows code-signing certificate and a signing step, which do not exist yet. Only upstream components are signature-checked at build time (Wintun, and each driver against the publisher you pin).
- **Not a signing matter, but also blocking distribution.** The Windows installer must not be distributed: sources and notices for the OpenConnect runtime DLLs and OpenVPN's libraries are not yet collected (`packaging/windows/NOTICES.md`), `redistribution_approved` is `false` and no script enforces it, and the installer names itself "rs-termix (internal VPN test)". On macOS the Homebrew OpenSSL and GnuTLS configuration-folder item in `packaging/README.md` is open. The 20 placeholders block even a local Windows installer build.
- **What you can still do unsigned.** Everything in sections 4 and 5: build, test, run the portable builds, and install the VPN packages on disposable machines you control.
