# Desktop and browser verification

This file records what was checked and how to repeat the checks. Older measurements and results for screens that no longer exist are in the history of this file.

## What 0.4.0 was checked with

The Rust tests and the browser suites ran on Linux (Fedora, x86-64) with synthetic hosts, embedded lab servers and mock transports. The browser suite `projects-live` is not part of this. Windows and macOS code was only linted, never run.

The desktop Files, Docker, dashboard and Projects screens were built last and had no review round. No test drives the desktop file editor, permissions dialog, Compose or Backups views, server cards or plan view. None of these screens has been tried against a real Docker, Podman, Compose, FTP server, Terraform or Ansible.

The loopback, native window, VPN and SSH engine scripts below are not part of this statement. Where a section gives their results, it also gives the date of that run.

### Not verified

- A real Docker or Podman engine, and Docker Compose.
- A real FTP or FTPS server.
- Real Terraform and Ansible.
- A real VPN gateway.
- Windows and macOS beyond lint.
- A real display, keyboard, clipboard, screen reader, GPU or touch device with the new screens.
- The browser suite `projects-live`.
- Startup time, idle memory, idle CPU and executable size. They were not measured. The budgets are in [the architecture](ARCHITECTURE.md).

## Built-in SSH engine

The loopback and native window scripts were last recorded with both SSH engines on 2026-12-25, on Linux x86-64, before the 0.4.0 screens. All of them passed then. The interop script was last recorded on 2026-12-26, with 18 of 18 cases passed, on a tree before the last 0.4.0 changes.

- **Engine.** [Tests](../crates/runtime/src/ssh/tests.rs) run the engine against an embedded russh server: password, key, agent and keyboard-interactive sign-in, the accepted key formats, cancelled and timed-out prompts, first-use and changed host keys, `--known-hosts`, connection sharing and limits, channels, keepalive, forwarding and remembered secrets in an in-memory keyring. Terminal, Files, tunnel and Docker consumers have their own tests.
- **Interop.** [The script](../scripts/test-ssh-engine.py) signs in to OpenSSH with a password, PAM keyboard-interactive, Ed25519, RSA PEM and passphrase keys, then checks a remote command, terminal echo, resize and exit status, SFTP replace, local, dynamic and remote forwarding, sharing under `MaxSessions 1`, terminal and tunnel recovery after the server is paused, refusal of a changed host key and that no secret reaches output or logs.
- **Interfaces.** [The browser dialog suite](../apps/web/tests/ssh.mjs) uses a mock API. It runs as `test:ssh` and as part of `test:terminal`. [Desktop tests](../crates/runtime/src/desktop/ssh_tests.rs) answer the prompts.

Not verified: a real Secret Service or OS keyring for SSH secrets, Dropbear, appliances and older servers, and the SSH agent against a real server.

## VPN stage 3

Run on 2026-12-25, before 0.4.0, on Fedora 45 x86-64, from the working tree on `m1-foundation-hardening`, with generated accounts, certificates and keys. The tunnels existed only inside rootless podman containers. The host's NetworkManager, routes, DNS and keyring were not changed.

### Real tunnels in the lab

`BINARY` is a debug build from `cargo build --locked -p rs-termix`.

| Command | Result |
| --- | --- |
| `RS_TERMIX_CONTAINER=podman python3 -B scripts/test-vpn-lab.py BINARY --client bookworm` | 73 of 76 passed (28 lab self-checks, 48 product cases). Failed: `ocserv-server-paused`, `no-secrets-left`, `lab-secrets-in-memory` |
| The same with `--client trixie` | 75 of 76 passed. Failed: `lab-secrets-in-memory` |
| bookworm with `--case ocserv-server-paused --case no-secrets-left` | 2 of 2 passed |
| Each client with `--case openvpn-password --case openvpn-app-killed --case lab-secrets-in-memory`, after the lab fix | 3 of 3 passed on each |

The `lab-secrets-in-memory` failure was a fault in the lab. After `kill -9`, `openvpn-app-killed` leaves a key file in the user's runtime folder, and the lab's client container kept that folder on disk. It is now a tmpfs, as on a desktop. The whole lab was not run again after that one-line change.

Passed with real tunnels on both clients:

- **OpenConnect against ocserv:** password, wrong password, one-time code, group, unknown group, certificate, certificate and password, full tunnel, banner, non-ASCII password.
- **OpenVPN:** certificate, encrypted key, password, wrong password, `tls-crypt`, `tls-crypt-v2`, static challenge, dynamic challenge (bookworm: the expected `challenge-unsupported`; trixie: a tunnel), UDP, TCP, full tunnel, split routing with all traffic and with VPN networks only.
- **Both:** HTTP, status, restored routes and DNS, the app killed, the client killed, the server restarted, the session kicked, switching between the two, permission denied. `ocserv-server-paused` and `no-secrets-left` passed on trixie in the full run and on bookworm only when run again. OpenVPN's paused server case passed on both.
- **Sign-in only:** GlobalProtect, Fortinet, F5 and NC against OpenConnect's simulated servers, with no tunnel. Refusal of browser sign-in.

Two results on bookworm are unsteady. Each was run again once and passed. Their cause is not established.

- `ocserv-server-paused`: with the server paused for 35 s, the status stayed "connected" for the whole silence. "Reconnecting" appeared only after the server was resumed, then "connected".
- `no-secrets-left`: the fifth connection, an OpenVPN password sign-in, ended with the code `permission`, although the polkit rule was in place and the same process had made four tunnels before. NetworkManager's log was not kept.

### The scripts

`scripts/test-vpn-lab.py BINARY [--client bookworm|trixie|fedora]` builds its images and starts, on a network without a way out, a server with ocserv, OpenVPN and OpenConnect's simulated gateways, and a client container with a real NetworkManager. The client finds the other two containers through `/etc/hosts` entries, so it does not depend on the container tool's DNS. The product runs there as an ordinary user with `serve --enable-vpn` and is driven through its HTTP API. It needs rootless podman and `/dev/net/tun`. `--case NAME` runs one case. It exits 77 without a container tool. Docker was not tried. The `fedora` client was not run.

`scripts/test-vpn.py BINARY` needs no container. It runs the installed OpenConnect client against a loopback GlobalProtect portal, and replaces the system bus of the child process with a private D-Bus daemon and a simulated NetworkManager that asks the product's secret agent for the session. It drives the HTTP API and covers certificate questions, redirect to a gateway, refusal, a tunnel request and stop. It needs OpenConnect, NetworkManager with its OpenConnect plugin, OpenSSL, dbus-daemon, dbus-python, PyGObject and the NM 1.0 introspection bindings, with the system Python. `--keyring` adds a disposable Secret Service (`secret-tool` and `gnome-keyring-daemon`) and tests restart, a rotated certificate and forgetting. It runs in the CI job `vpn`. On 2026-12-27 it passed in the verification container on Debian bookworm (OpenConnect 9.01) and on trixie (OpenConnect 9.12).

`rs-termix --check-vpn` is a check of installed files. It looks for the NetworkManager plugins on Linux and starts `openconnect --version`. On an installed Windows or macOS copy it also asks the local helper. It contacts no gateway. No run of the command is recorded here.

### Not verified

- Windows and macOS VPN backends. Nothing here runs them. This includes routes and DNS, driver installation, resume from sleep, Remote Desktop, tray and notifications, and signed or notarized installation.
- Real vendor gateways (Cisco, GlobalProtect, Fortinet, F5, Juniper or Pulse) and OpenVPN Access Server. Pulse and Array are not tested at all.
- Browser or SAML sign-in. Only its refusal is shown.
- IPv6 inside or outside the tunnel.
- SELinux enforcing. The containers run with `label=disable`.
- systemd-resolved and other DNS managers. The client containers use NetworkManager writing `resolv.conf`.
- A real desktop session: the polkit approval dialog, a locked keyring, suspend and resume, switching between Wi-Fi and wired networks.
- Desktop (Slint) and web UI behaviour against a real tunnel. The lab drives the HTTP API only.
- That the next start removes the key files a `kill -9` left behind. No lab case restarts on the same database.
- Fedora and other distributions than Debian bookworm and trixie, and CPU architectures other than x86-64.
- The CI job `vpn` on an Ubuntu runner.

## Reproduce the checked-in Linux tests

[`scripts/verify-env/run.sh`](../scripts/verify-env/run.sh) runs a command in a fresh container built from the [Containerfile](../scripts/verify-env/Containerfile): Debian bookworm with OpenSSH, Xvfb, Chromium, Node 22 and the Python test packages. It needs podman or docker (`RS_TERMIX_CONTAINER` chooses), builds the image on first use and exits 77 when neither is installed. `RS_TERMIX_VERIFY_DEBIAN=trixie` uses a separate Debian trixie image instead, for its OpenConnect 9.12; a binary built for bookworm runs there. The checkout is mounted read-only. There is no network beyond loopback unless `--net` is given, and `--out DIR` adds one writable directory at `/out`. Your home directory, SSH agent, display and D-Bus stay outside.

Build the web assets and then the binary as in the [README](../README.md), against Debian bookworm's C library or an older one so that it starts in the container. The image holds no Rust toolchain.

```sh
npm --prefix apps/web ci
npm --prefix apps/web run build
# In a bookworm build environment:
cargo build --locked -p rs-termix
bin=target/debug/rs-termix

for engine in builtin system; do
    for script in test-identity "test-loopback --browser" "test-network --browser" \
        test-docker test-compose-ssh test-volume-ssh; do
        set -- $script
        name=$1; shift
        scripts/verify-env/run.sh "$bin" -- sh -c \
            "python -B scripts/$name.py $* --ssh-engine $engine \"\$BINARY\""
    done
done
```

`test-ai.py` needs a small native stub. Build it where `rustc` is available, again for bookworm, and give the test a private work directory. The container's home is world-writable, where the app refuses executables, so the example uses one under `/out`. Add `--ssh-engine system` for the second run.

```sh
stub="$(mktemp -d)"
python3 -B scripts/test-ai.py --print-stub | rustc --edition=2024 -o "$stub/stub" -
scripts/verify-env/run.sh "$bin" --out "$stub" -- sh -c \
    'mkdir -m 700 /out/w && python -B scripts/test-ai.py "$BINARY" --stub /out/stub --work /out/w'
```

The native window tests need a private X display. Run `test-native-ssh.py` once without a mode and once each with `--paste-key` and `--repair`. Only these three are updated for the 0.4.0 window; `--workspace` exits 77 (skipped) for now. The script clicks at fixed positions in a 1280 x 800 window.

```sh
private() {
    scripts/verify-env/run.sh "$bin" -- xvfb-run -a -s '-screen 0 1280x800x24 -dpi 96 -noreset' \
        sh -c "export RS_TERMIX_TEST_DISPLAY=\"\$DISPLAY\"; $1"
}
private 'python -B scripts/test-native-ssh.py "$BINARY" /work/o'
```

`screenshot FILE.png` inside `xvfb-run` saves the whole display. The interop script starts its own OpenSSH container, so run it on the host: `python3 -B scripts/test-ssh-engine.py "$bin"`.

### Other checks

- **Fake Docker engine.** `scripts/test-docker.py`, `scripts/test-compose-ssh.py` and `scripts/test-volume-ssh.py` share [`scripts/docker_fixture.py`](../scripts/docker_fixture.py), a fake engine that answers the runtime's engine-resolution and job commands.
- **Docker stream probe.** `python -B scripts/test-docker.py "$BINARY" --stream-probe` records the runtime's peak memory across a 128 MiB image save, in the same container.
- **Real Docker engine.** `scripts/test-docker-engine.py`, `scripts/test-docker-volumes.py` and `scripts/test-docker-compose.py` refuse to run anywhere but a disposable GitHub-hosted runner. See [CI](../.github/workflows/ci.yml).
- **Projects.** `python -B scripts/test-projects.py BINARY` needs Terraform and ansible-playbook on `PATH`. `npm --prefix apps/web run test:projects-live` needs the same tools, Chrome and `RS_TERMIX_BINARY`.
- **MCP and assistant.** `cargo test --locked -p rs-termix --test mcp_stdio` and `npm --prefix apps/web run test:ai`.
- **Windows and macOS VPN.** The manual [Native VPN checks](../.github/workflows/vpn-platforms.yml) run from **Actions -> Native VPN checks -> Run workflow**. They publish nothing and start no tunnel. No run of them is recorded for 0.4.0.

### Startup and idle measurements

[`scripts/test-desktop.py`](../scripts/test-desktop.py) measures startup on a private X display. Its `--interact` click and its [smoke plan](../scripts/desktop-smoke.json) still use the positions of the screens before 0.4.0, so do not use either until they are updated. No measurement of 0.4.0 is recorded. M0.8b and the other measurement work stay in the [roadmap](ROADMAP.md).

## Storage, diagnostics, sync holds and errors

These changes are covered by Rust tests with temporary directories, synthetic databases, mock GitHub, SFTP and FTP servers and stand-in tool processes, on Linux x86-64 only. Run `cargo test --locked --workspace`.

- **Storage.** [Schema tests](../crates/core/src/schema.rs) adopt the first release's tables and the unversioned preview schema with the same host IDs, restore a pre-upgrade backup, refuse a newer schema without writing, roll back a failed upgrade, report damaged files and share a database between two handles. One `desktop` or `serve` runtime owns a database ([instance.rs](../crates/runtime/src/instance.rs)).
- **Diagnostics.** [Tests](../crates/runtime/src/diagnostics.rs) cover redaction, rotation (including a lock held elsewhere and concurrent writers within one test process), crash reports and the report on missing or damaged data. A [runtime test](../crates/runtime/src/main.rs) checks that `GET /api/diagnostics` requires authentication and returns redacted text.
- **Sync holds.** [Merge](../crates/sync/src/reconcile.rs) and [runtime](../crates/runtime/src/github_sync.rs) tests use two databases and a mock remote. No live GitHub vault was used.
- **Errors and Projects.** Docker, Files and Projects failures, output masking and cancellation use stand-in processes. No real Docker engine or Terraform run was repeated for these changes.

Windows and macOS behavior is unverified, including the console handling of the Windows GUI-subsystem executable, the startup error dialog and process cancellation.

## Compact workspace

The 0.4.0 shell replaced the workspace this section checked (M1.5d). Its results and measurements are in the history of this file. The current pages are covered by the [shell suite](../apps/web/tests/smoke.mjs), the [hosts suite](../apps/web/tests/hosts.mjs) and the [dashboard suite](../apps/web/tests/dashboard.mjs).

## Workspace tabs and SSH keys

M1.5e, M2.5c and M1.3c.

- [Host editor test](../apps/web/tests/identity.mjs): pasting and choosing a key, size and failure cases and removal.
- [Workspace test](../apps/web/tests/workspace.mjs): split selection, reorientation and closing.
- [Two-server test](../scripts/test-identity.py): SSH and SFTP with separate Ed25519 and RSA identities, rename, replacement and removal, and no cleartext key in API, CLI or SQLite files.

Windows and macOS credential storage and file permissions and the native file chooser are not verified.

## Four-pane workspace and Termix key repair

M2.5d, M1.5f and M1.3d.

- [Native window test](../scripts/test-native-ssh.py): `--repair` replaces a rejected imported key. `--workspace`, which covered four PTYs and offline restore, is not updated for the 0.4.0 window and is skipped.
- [Two-server test](../scripts/test-identity.py): profile import, then an explicit key import.
- [Workspace suite](../apps/web/tests/workspace.mjs) and [terminal suite](../apps/web/tests/terminal-smoke.mjs): reorder, four panes, restore without new connections and reconnect.

## Layout sync and startup restore

M1.5g, M2.5e and M4.2g. All sync checks use a simulated GitHub service.

- [Account tests](../crates/runtime/src/account/tests.rs): two databases exchange an encrypted layout, and a preview writes nothing.
- [Merge tests](../crates/sync/src/layouts.rs), [runtime tests](../crates/runtime/src/github_sync.rs) and [store tests](../crates/core/src/layouts.rs): competing changes, older remote formats, stale reviews and startup opt-out.
- [Workspace suite](../apps/web/tests/workspace.mjs): migration, deletion confirmation, a changed host and the startup switch.

## Assistant and MCP

[Provider and MCP guide](AI-MCP.md).

| Check | Result |
| --- | --- |
| M1.9 MCP clients, recorded before 0.4.0 | Codex CLI 0.170.0 and Claude Code 2.1.354 parsed their generated configuration and found the same synthetic host through `search_hosts` with a mock model. Codex negotiated 2025-06-18 and Claude Code 2025-11-25 |
| M4.6a scopes | The [stdio test](../crates/runtime/tests/mcp_stdio.rs) exercises listing, literal search, limits, count privacy, invalid arguments and unknown tools |
| M4.4a gateway | [Mock executables](../scripts/test-ai.py) check stdin, environment filtering, sanitized errors, one request at a time, stopping and reaping |

Live paid provider requests, account refresh and managed policies are not verified.

## Automatic repository setup with OAuth

M4.2f. Before 0.4.0, a live run on Linux created a private repository through OAuth device sign-in, previewed encrypted sync without writing, then revoked the authorization and deleted the test repository. The [account tests](../crates/runtime/src/account/tests.rs) cover refusal, unexpected scopes, simultaneous creation, retry and a changed repository between preview and approval. The [browser suite](../apps/web/tests/account.mjs) and the [embedded app test](../apps/web/tests/account-live.mjs) cover the sign-in choices.

## Live encrypted sync without GitHub CLI

M4.2d. Before 0.4.0, [the opt-in live test](../crates/runtime/src/account/tests/live.rs) ran two account service processes on one Linux computer against real GitHub. They exchanged age-encrypted synthetic records through a temporary branch of a private repository, and the branch was removed. Separate machines, fresh account installation and cross-platform keychains are not verified.

To repeat it, use a **test account** with the [rs-termix-sync app](https://github.com/apps/rs-termix-sync) installed on its own private `rs-termix-config` repository, whose default branch is `main` with only a README. Run this from a private terminal, replacing `YOUR-LOGIN`, and enter the two codes on GitHub when asked. Do not send the output to CI. If it is interrupted, look for the temporary branch it printed.

```sh
RS_TERMIX_LIVE_TEST_REPO=YOUR-LOGIN/rs-termix-config \
  cargo test --locked -p rs-termix --no-default-features account::tests::live::two_devices -- --ignored --nocapture
```
