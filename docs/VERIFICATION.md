# Desktop and browser verification

## Built-in SSH engine

Run on 2026-12-25 on Linux x86-64 (Fedora host, debug builds from the working tree on `m1-foundation-hardening`), with synthetic accounts, keys and databases.

| Command | Result |
| --- | --- |
| `cargo test --locked --workspace` in a build container | 454 passed, 0 failed, 4 ignored |
| `python3 -B scripts/test-ssh-engine.py BINARY` on the host (podman, Debian bookworm OpenSSH) | 18 of 18 cases passed |
| `npm --prefix apps/web run test:SUITE` for `smoke`, `workspace`, `identity`, `terminal`, `files`, `scripts`, `network`, `docker`, `projects`, `account`, `account-live` and `ai`, on the host in Google Chrome | All 12 passed |
| `test-identity.py`, `test-loopback.py --browser`, `test-network.py --browser`, `test-docker.py`, `test-compose-ssh.py` and `test-volume-ssh.py` in the [verification container](#reproduce-the-checked-in-linux-tests), each with `--ssh-engine builtin` and `system` | All passed with both engines |
| `test-ai.py` in the container with `--ssh-engine builtin` and `system` | Passed from a private `--work` directory. The first attempts used a world-writable one, where the app refuses CLI executables |
| `test-native-ssh.py` in the container (default, `--paste-key`, `--workspace` and `--repair`) on a private Xvfb display | All 4 passed |
| `test-desktop.py --smoke` in the container, one launch with two hosts | Passed as a smoke check, not a benchmark |

- **Engine.** [Tests](../crates/runtime/src/ssh/tests.rs) run the engine against an embedded russh server: password, key, agent and keyboard-interactive sign-in, the accepted key formats, cancelled and timed-out prompts, first-use and changed host keys, `--known-hosts`, connection sharing and limits, channels, keepalive, forwarding and remembered secrets in an in-memory keyring. Terminal, Files, tunnel and Docker consumers have their own tests.
- **Interop.** [The script](../scripts/test-ssh-engine.py) signs in to OpenSSH with a password, PAM keyboard-interactive, Ed25519, RSA PEM and passphrase keys, then checks a remote command, terminal echo, resize and exit status, SFTP replace, local, dynamic and remote forwarding, sharing under `MaxSessions 1`, terminal and tunnel recovery after the server is paused, refusal of a changed host key and that no secret reaches output or logs.
- **Interfaces.** [The browser dialog suite](../apps/web/tests/ssh.mjs) runs as part of `test:terminal` with a mock API. [Desktop tests](../crates/runtime/src/desktop/ssh_tests.rs) answer the prompts.

Two minor defects seen during the container run are not fixed:

- The Docker status line adds containers and images together, so one listed container can read as `2 entries` ([engine.rs](../crates/runtime/src/docker/engine.rs)).
- An AI runner refused because its directory is writable by other users is probably shown as not installed. The message comes from reading [ai.rs](../crates/runtime/src/ai.rs), not from the running app.

Not verified: Windows and macOS in any form, a real Secret Service or OS keyring for SSH secrets, Dropbear, appliances and older servers, the SSH agent against a real server, a manual pass of the native window on a real desktop, and `test-projects.py`, `test-vpn.py` and the startup and idle benchmarks against this build.

**Size.** The 30,000,000-byte budget is exceeded. A release build in the build container measured 30,690,256 bytes before russh and 32,778,608 bytes with a russh client linked in. The finished tree was not measured, and neither were startup time, idle memory or CPU with SSH sessions.

## VPN stage 3

Run on 2026-12-25 on Fedora 45 x86-64, from the working tree on `m1-foundation-hardening`, with generated accounts, certificates and keys. The tunnels existed only inside rootless podman containers. The host's NetworkManager, routes, DNS and keyring were not changed.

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

### Other checks

Run on the same day and host:

- The runtime crate's tests: 632 passed, 5 ignored.
- Clippy with `-D warnings` for Linux.
- A compile-and-lint of the Windows code (GNU target). Nothing was linked or run.
- A type-check and lint of the macOS code with stand-in C tools. Nothing was linked or run.
- The browser suites `smoke`, `network`, `vpn`, `terminal` and `files`.

### The scripts

`scripts/test-vpn-lab.py BINARY [--client bookworm|trixie|fedora]` builds its images and starts, on a network without a way out, a server with ocserv, OpenVPN and OpenConnect's simulated gateways, and a client container with a real NetworkManager. The product runs there as an ordinary user with `serve --enable-vpn` and is driven through its HTTP API. It needs rootless podman and `/dev/net/tun`. `--case NAME` runs one case. It exits 77 without a container tool. Docker was not tried. The `fedora` client was not run.

`scripts/test-vpn.py BINARY` needs no container. It runs the installed OpenConnect client against a loopback GlobalProtect portal, and replaces the system bus of the child process with a private D-Bus daemon and a simulated NetworkManager that asks the product's secret agent for the session. It drives the HTTP API and covers certificate questions, redirect to a gateway, refusal, a tunnel request and stop. `--keyring` adds a disposable Secret Service and tests restart, a rotated certificate and forgetting. Its requirements are those [below](#globalprotect-password-login). It was rewritten for this stage and **was not run**.

`rs-termix --check-vpn` is a check of installed files. It looks for the NetworkManager plugins on Linux and starts `openconnect --version`. On an installed Windows or macOS copy it also asks the local helper. It contacts no gateway. The command itself was not run in this stage.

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

[`scripts/verify-env/run.sh`](../scripts/verify-env/run.sh) runs a command in a fresh container built from the [Containerfile](../scripts/verify-env/Containerfile): Debian bookworm with OpenSSH, Xvfb, Chromium, Node 22 and the Python test packages. It needs podman or docker (`RS_TERMIX_CONTAINER` chooses), builds the image on first use and exits 77 when neither is installed. The checkout is mounted read-only. There is no network beyond loopback unless `--net` is given, and `--out DIR` adds one writable directory at `/out`. Your home directory, SSH agent, display and D-Bus stay outside.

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

The native tests need a private X display. Run `test-native-ssh.py` once without a mode and once each with `--paste-key`, `--workspace` and `--repair`.

```sh
private() {
    scripts/verify-env/run.sh "$bin" -- xvfb-run -a -s '-screen 0 1280x800x24 -dpi 96 -noreset' \
        sh -c "export RS_TERMIX_TEST_DISPLAY=\"\$DISPLAY\"; $1"
}
private 'python -B scripts/test-native-ssh.py "$BINARY" /work/o'
private 'python -B scripts/test-desktop.py "$BINARY" /work/o --runs 1 --hosts 2 --idle 1 --smoke --smoke-plan scripts/desktop-smoke.json'
```

`screenshot FILE.png` inside `xvfb-run` saves the whole display. The interop script starts its own OpenSSH container, so run it on the host: `python3 -B scripts/test-ssh-engine.py "$bin"`.

### Startup and idle measurements on the host

Measure an optimized build outside the container. These commands need Python 3.11+, Xvfb, Xauth, libX11 and libXtst. The helper guard accepts only an explicitly designated private display numbered at least 90. The extra Qt and FTP drag tests described further down were separate local exercises.

```sh
work="$(mktemp -d)"
python3 -m venv "$work/venv"
. "$work/venv/bin/activate"
python -m pip install -r scripts/requirements-test.txt
export BINARY="$PWD/target/release/rs-termix"
export WINIT_X11_SCALE_FACTOR=1 SLINT_SCALE_FACTOR=1
run_on_private_display() {
    xvfb-run -a -s '-screen 0 1280x800x24 -dpi 96 -noreset' \
        sh -c 'export RS_TERMIX_TEST_DISPLAY="$DISPLAY"; exec python -B "$@"' sh "$@"
}
run_on_private_display docs/benchmarks/installed.py "$BINARY" "$work/installed" \
    --cold-exe --interact --runs 60 --idle .25 --settle .3
run_on_private_display scripts/test-desktop.py "$BINARY" "$work/cold" \
    --cold-exe --interact --runs 60 --idle .25 --settle .3
run_on_private_display scripts/test-desktop.py "$BINARY" "$work/warm" \
    --interact --runs 10 --idle .25 --settle .35
run_on_private_display scripts/test-desktop.py "$BINARY" "$work/idle" \
    --cold-exe --interact --runs 1 --idle 65
```

## Storage, diagnostics, sync holds and errors

These changes are covered by Rust tests with temporary directories, synthetic databases, mock GitHub, SFTP and FTP servers and stand-in tool processes, on Linux x86-64 only. Run `cargo test --locked --workspace`.

- **Storage.** [Schema tests](../crates/core/src/schema.rs) adopt the first release's tables and the unversioned preview schema with the same host IDs, restore a pre-upgrade backup, refuse a newer schema without writing, roll back a failed upgrade, report damaged files and share a database between two handles. Exclusive ownership of a data directory is not implemented.
- **Diagnostics.** [Tests](../crates/runtime/src/diagnostics.rs) cover redaction, rotation (including a lock held elsewhere and concurrent writers within one test process), crash reports and the report on missing or damaged data. A [runtime test](../crates/runtime/src/main.rs) checks that `GET /api/diagnostics` requires authentication and returns redacted text.
- **Sync holds.** [Merge](../crates/sync/src/reconcile.rs) and [runtime](../crates/runtime/src/github_sync.rs) tests use two databases and a mock remote. No live GitHub vault was used.
- **Errors and Projects.** Docker, Files and Projects failures, output masking and cancellation use stand-in processes. No real Docker engine or Terraform run was repeated for these changes.

Windows and macOS behavior is unverified, including the console handling of the Windows GUI-subsystem executable, the startup error dialog and process cancellation. Desktop and web controls for held changes, Projects output and diagnostics were added afterwards and are covered by the Rust desktop tests and browser suites listed above. Startup time, idle memory and executable size were not measured again.

## VPN installer preview

M7.3c.3 adds an installer exercise to the manual [Native VPN checks](../.github/workflows/vpn-platforms.yml). On disposable Windows and Mac runners the workflow builds setup from the native debug binary, tests the installed files and service registration, then exercises an upgrade and removal. On Linux it builds and tests package transactions in isolated distro containers. The containers run their own package manager as root and do not simulate a graphical polkit prompt. None of these jobs publishes software or initiates a VPN connection.

On Fedora the installed OpenConnect client, a temporary keyring, private D-Bus and a simulated NetworkManager exercised the saved-login and certificate rotation paths. Both Slint and the browser reconnected after a restart. The first browser fixture invocation exited abnormally during Python cleanup after its browser checks. An isolated repeat passed with exit code zero. The setup probe has its own test for acknowledging the request without starting a tunnel.

The local Fedora 45 build used temporary rpm-build tools and signed Fedora packages. Native signature verification caught a difference between RPM 4 and RPM 6 output. Tests now require a valid signature line and reject a passing digest alone. A dry run also exposed an incorrect Wayland package name. After correction, the solver selected one app package, zero removals and zero additional downloads on a machine with current VPN packages. Both upstream signatures, the three package hashes and the exact optimized binary inside the app RPM were checked. No software was installed on the development system.

### M7.3c.3 Linux measurements

The [source revision](https://github.com/iharshr/rs-termix/commit/a18aa9a28af85331dfdc22a715d595b9d572ccf3) produced a **29,832,264-byte** Linux executable with the embedded browser. This is 3,072 bytes above the previous VPN build. Package payloads are separate. The [41 samples](benchmarks/fedora-a18aa9a.csv) used Fedora 45 x86-64, a Ryzen 5 3600, Slint software rendering, a private 1280 × 800 Xvfb display and 1,000 synthetic hosts. No tunnel was active. Cold copies request eviction of executable pages and leave other system caches alone.

| Launch | Median first frame | Median interactive | Interactive p95 | Maximum | Under 500 ms |
| --- | ---: | ---: | ---: | ---: | ---: |
| Cold copy | 283 ms | 316 ms | 400 ms | 768 ms | 29/30 |
| Warm | 126 ms | 154 ms | 175 ms | 175 ms | 10/10 |

Trial 27 missed 500 ms. Its first frame arrived at 738 ms, was byte-identical to trial 1 and preceded usable host actions by 30 ms. First-frame CPU was 150 ms against a median of 160 ms. I/O pressure overlapped 195 ms against a median of 28 ms. These observations do not establish a cause. M0.8b remains open.

The separate 65-second idle run recorded 41,263,104 bytes RSS, 0.0154% of one logical CPU and no children. Maximum sampled idle RSS was 42,115,072 bytes.

## Windows and macOS VPN preview

The [manual native checks](../.github/workflows/vpn-platforms.yml) exercise M7.3c.1 on Windows and on both Mac architectures. Use **Actions → Native VPN checks → Run workflow** and choose all platforms, Windows or both Mac architectures. The workflow builds the embedded UI, runs VPN tests, builds the desktop runtime and checks the desktop-free gateway. It has read-only repository access and publishes no packages.

The fixtures use a random test credential on a disposable Windows runner or a temporary Mac keychain. A [synthetic client](../scripts/test-vpn-client.rs) receives a test cookie through stdin. Tests cover failed activation, explicit disconnect, cancellation and loss of the controlling channel. The workflow never launches a privileged tunnel or changes DNS or routes. Live elevation, signed helpers, routing and recovery remain M7.3c.2. See the [platform requirements](NETWORK.md#connect-a-system-vpn).

On Fedora, both Slint and the embedded browser reconnected after a runtime restart using a private Secret Service, the installed OpenConnect client, a loopback GlobalProtect portal and simulated NetworkManager. The browser also checked that a runtime without `--enable-vpn` can save a profile, explains the restriction and offers no connection action. All 163 active Rust tests including doctests, the separate synthetic child test, 12 browser suites, desktop smoke tests, isolated SSH/SFTP, Docker and AI checks, 15 packaging tests, formatting, Svelte checks, strict Clippy and headless compilation passed.

### M7.3c.1 Linux build measurements

The [cross-platform VPN build](https://github.com/iharshr/rs-termix/commit/09c0343f7545dc4e643feb3822344e897df46622) measured **29,829,192 bytes** including the embedded browser. The [41 samples](benchmarks/fedora-09c0343.csv) used Fedora 45 x86-64, a Ryzen 5 3600, Slint software rendering, a private 1280 × 800 Xvfb display and 1,000 synthetic hosts. No VPN was active. Cold copies request eviction of executable pages between runs. Other system caches can remain warm.

| Launch | Median first frame | Median interactive | Interactive p95 | Maximum | Under 500 ms |
| --- | ---: | ---: | ---: | ---: | ---: |
| Cold copy | 275 ms | 307 ms | 676 ms | 1,084 ms | 28/30 |
| Warm | 125 ms | 153 ms | 167 ms | 167 ms | 10/10 |

Cold trials 9 and 10 missed 500 ms. Their first frames matched trial 1 pixel for pixel. Host actions appeared 32 and 29 ms later. First-frame CPU was 170 ms in each trial against a 155 ms median. System I/O pressure overlapped for 544 and 196 ms respectively, above the 24 ms median. The cause remains unconfirmed. M0.8b stays open.

The separate 65-second idle run recorded 41,172,992 bytes RSS, 0.0462% of one logical CPU and zero children. Maximum sampled idle RSS was 42,033,152 bytes.

## Remembered VPN login

This section and the GlobalProtect one below record the earlier VPN code. For what `test-vpn.py` does now, see [VPN stage 3](#the-scripts).

M7.3e uses the [GlobalProtect fixture](../scripts/test-vpn.py) with an extra private session bus, a temporary home directory and a throwaway GNOME Keyring. On a Linux machine with the prerequisites below plus `secret-tool` and `gnome-keyring-daemon`, run `python3 -B scripts/test-vpn.py target/debug/rs-termix --keyring`. No personal keyring or production VPN is needed.

- The Fedora fixture saved a password and two peer fingerprints, restarted the runtime and reconnected without a new prompt. It also tested password-only and fingerprint-only storage. A missing keyring failed before reaching the portal. An invalid password and a rejected NetworkManager activation each left the keyring empty. The test checks that no password, session cookie or saved fingerprint reaches the SQLite files.
- A different TLS key at the same endpoint stopped the connection before any HTTP request. Cancelling preserved the old login. One-time approval still prompted on the next attempt. Explicit replacement enabled another one-click login. Forgetting removed the item and a manually deleted item could also be forgotten.
- The Slint app on Xvfb and the embedded app in Chrome both saved credentials, approved the portal and gateway separately, disconnected, reconnected and removed the item on an isolated Secret Service. NetworkManager was simulated. The Rust tests cover credential scoping, replacement, stale references and workspace sync. The browser test checks the reconnect request contains only the action and profile reference.

### M7.3e build measurements

The [Linux build with remembered logins](https://github.com/iharshr/rs-termix/commit/c9f888e576f53806ea3d20aa3eed98ecbbb243a5) measured **29,818,696 bytes** including the embedded browser. The [41 samples](benchmarks/fedora-c9f888e.csv) used Fedora 45 x86-64, a Ryzen 5 3600, Slint software rendering, a private 1280 × 800 Xvfb display and 1,000 synthetic hosts. No VPN was active. Cold copies request eviction of executable pages between runs. Other system caches can remain warm.

| Launch | Median first frame | Median interactive | Interactive p95 | Maximum | Under 500 ms |
| --- | ---: | ---: | ---: | ---: | ---: |
| Cold copy | 271 ms | 301 ms | 566 ms | 1,307 ms | 27/30 |
| Warm | 126 ms | 154 ms | 174 ms | 174 ms | 10/10 |

Cold trials 19, 20 and 26 missed 500 ms. Their first frames matched trial 1 pixel for pixel. Host actions appeared 25–30 ms later. First-frame process CPU was 150–160 ms against a 150 ms median. System I/O pressure overlapped for 144, 549 and 98 ms respectively, above the 31 ms median. These observations do not establish the cause of the delay. M0.8b remains open.

The separate 65-second idle run recorded 41,373,696 bytes RSS, 0.0308% of one logical CPU and zero children. Maximum sampled idle RSS was 42,078,208 bytes.

All 160 active Rust tests including doctests, 12 browser suites, the native desktop smoke and SSH suites, isolated SSH/SFTP, Docker and AI fixtures, 15 packaging tests, formatting, Svelte checks, strict Clippy and headless compilation passed. The live GitHub device test remained opt-in.

## GlobalProtect password login

M7.3d was tested on Fedora 45 x86-64 with OpenConnect 9.21, libnm 1.58, a local HTTPS portal and a private D-Bus daemon. The [VPN fixture](../scripts/test-vpn.py) runs the installed OpenConnect client in authentication-only mode. A simulated NetworkManager receives requests and passes the VPN settings to the installed libnm for offline profile and secret validation.

Run `python3 -B scripts/test-vpn.py target/debug/rs-termix` on Linux with OpenConnect, NetworkManager, its OpenConnect plugin, OpenSSL, dbus-daemon, dbus-python, PyGObject and the NM 1.0 introspection bindings. Use the system Python with these packages. The fixture generates a temporary certificate, credentials and database and only contacts loopback.

- **Authentication.** The fixture checks the expected public-key fingerprint, cancels before sending credentials, rejects a stale approval and signs in again. The portal selects a single gateway at a different hostname. The second certificate requires its own approval. Wrong credentials fail without requesting a tunnel.
- **OS handoff.** The fixture checks the final gateway URL, DNS override, session cookie, certificate pin, local-user permissions and activation lifetime. It reports activating, then activated, and records the exact active path used for disconnect. Password and cookie checks cover the API, SQLite files and captured runtime output.
- **Interface.** The native app under Xvfb and the embedded browser in Chrome both completed login, certificate decisions, activation and disconnect against the local fixtures. The [browser suite](../apps/web/tests/network.mjs) also covers save without connecting, password-only reconnect, cancellation, password clearing, OS sign-in and a phone-sized viewport.

The tests used no personal account or production gateway. They did not create a real interface, change routes or DNS, or test a live OS authorization dialog. These checks remain in M7.3b.

### VPN build measurements

The optimized [82ca61e build](https://github.com/iharshr/rs-termix/commit/82ca61eb68819728297d573db5f9ea4416b08902) included the embedded web app. I tested with 1,000 synthetic hosts, the Slint software renderer and a 1280 × 800 Xvfb display on a Ryzen 5 3600. The interactive measurement includes selecting a host and waiting for its actions. Cold copies request eviction of executable pages. System libraries and fonts may still be cached.

| Launch | Median first frame | Median interactive | Interactive p95 | Maximum | Under 500 ms |
| --- | ---: | ---: | ---: | ---: | ---: |
| Cold copy | 278 ms | 305 ms | 454 ms | 715 ms | 29/30 |
| Warm | 127 ms | 159 ms | 168 ms | 168 ms | 10/10 |

Cold trial 15 reached its first frame in 684 ms and showed host actions 31 ms later. The saved frames showed the expected list and actions. Before the first frame the process used 150 ms of CPU, close to the 155 ms median. System I/O pressure overlapped for 228 ms versus the 28 ms median. The measurements cannot establish the cause of the delay. M0.8b remains open.

The executable measured **29,640,392 bytes**. The [41 samples](benchmarks/fedora-82ca61e.csv) include a separate 65-second idle run with 41,406,464 bytes RSS, 0.0154% of one logical CPU and zero children. Peak sampled idle RSS was 41,881,600 bytes. The first idle measurement was interrupted before recording results, so the 65-second run was repeated on its own. No VPN was active during the performance trials.

All 158 active Rust tests including doctests, 12 browser suites, the native smoke and SSH fixtures, 15 packaging tests, formatting, Svelte checks, strict Clippy and headless compilation passed. The separate live GitHub sync test remained opt-in.

## Layout sync and startup restore

M1.5g, M2.5e and M4.2g were exercised on Fedora 45 x86-64 with temporary databases, generated keys, Chrome and a private Xvfb display.

- **Two devices.** The [account fixture](../crates/runtime/src/account/tests.rs) used two SQLite databases and a local GitHub API simulator. The first device published an encrypted four-pane layout with two tools, a saved terminal and Network. Preview on the second device left its database unchanged. Approval restored the layout without copying the startup option. Deleting the last named layout on the second device triggered an automatic push and pull. The first device kept its separate startup copy.
- **Recovery.** [Merge tests](../crates/sync/src/layouts.rs) exercise independent names, competing additions and edit/delete conflicts. [Runtime tests](../crates/runtime/src/github_sync.rs) upgrade a v3 snapshot, verify that divergent edits leave the encrypted file and local state unchanged, and reject an older remote format once v4 is known. The [store tests](../crates/core/src/layouts.rs) cover stale reviews, create-only import and opt-out with multiple open handles.
- **Desktop.** [The workspace test](../scripts/test-native-ssh.py) opened four SSH shells on loopback, reordered them, saved their layout and enabled startup restore. A change to assistant visibility made after opting in survived exit. The restored grid opened zero new shells. Clicking one Connect button opened exactly one more. Disabling restore cleared the copy and reopened Dashboard. Two hosts’ Files and Scripts tabs also reopened without drafts or SFTP requests. [Native layout picker](images/layouts.png) · [Restored tools](images/workspace-four.png)
- **Browser.** [Workspace tests](../apps/web/tests/workspace.mjs) cover legacy migration, a name collision, deletion confirmation, a changed host and the startup switch. Three- and four-pane grids in both orientations preserved both divider ratios through restore and resave. A second reload kept a divider movement made after the first reload. [Embedded terminal tests](../apps/web/tests/terminal-smoke.mjs) used the authenticated layout API, reused open terminals and waited for explicit consent before opening a restored connection. [Browser layout picker](images/layouts-web.png)

The v4 tests used a simulated GitHub service. They did not use personal credentials or a live sync vault. Native Windows and macOS behavior still needs platform verification.

### Startup and idle measurements

The optimized [a9cdd6b build](https://github.com/iharshr/rs-termix/commit/a9cdd6b396eeb71ab20bcfa701ed9d3d61866550) ran with the default startup setting, 1,000 synthetic hosts and the Slint software renderer on a Ryzen 5 3600 under Xvfb at 1280 × 800. The probe waits for the first host’s actions to appear after selection. Cold trials use separate executable copies with a cache eviction hint. Shared libraries and fonts can remain cached. [All 41 trials](benchmarks/fedora-a9cdd6b.csv) include an additional 65-second idle measurement.

| Launch | Median first frame | Median interactive | Interactive p95 | Maximum | Under 500 ms |
| --- | ---: | ---: | ---: | ---: | ---: |
| Cold copy | 270 ms | 298 ms | 1,774 ms | 2,076 ms | 27/30 |
| Warm | 125 ms | 153 ms | 157 ms | 157 ms | 10/10 |

Cold trials 3, 11 and 24 exceeded 500 ms. They took 2,076, 1,774 and 1,019 ms respectively. The delays occurred before the first frame. Those launches used 140–160 ms of process CPU before that frame while system I/O pressure overlapped for 515–1,152 ms, compared with a median of 27 ms. This measurement cannot isolate the cause. M0.8b remains open.

The stripped Linux executable with web assets measured **29,915,848 bytes**. Peak sampled idle RSS was **42,045,440 bytes**. The long idle run measured **41,431,040 bytes**, **0.0308%** of one core and zero child processes. These measurements exclude the browser process and connected sessions.

Local verification passed 155 Rust tests including doctests, all 12 web suites and 15 packaging tests. The live two-device GitHub test remained opt-in. Formatting, Svelte checks, Clippy, headless compilation, SSH/SFTP, forwarding, the synthetic Docker, Compose and volume fixtures, and AI provider routing passed.

## Four-pane workspace and Termix key repair

[6d3e1f4](https://github.com/iharshr/rs-termix/commit/6d3e1f425717e3c91ba03096f2f1e1b19573902d) covers M2.5d, M1.5f and M1.3d. These checks used temporary SQLite catalogs, generated keys, disposable loopback servers and a private Xvfb display on Fedora 45 x86-64.

- **Native workspace** — [The native test](../scripts/test-native-ssh.py) with `--workspace` opened four authenticated PTYs, sent distinct input to each, dragged a tab, saved a named layout with the assistant open and restarted. All four panes came back offline without sending a new connection request. A separate two-host layout retained independent script drafts in memory. The layout rows excluded the drafts. [Four-pane screenshot](images/workspace-four.png)
- **Key repair** — [Two synthetic servers](../scripts/test-identity.py) accepted Ed25519 and RSA identities. Importing just the profiles left both keys absent. A second, explicit key import attached the inline OpenSSH key and the linked RSA PEM to the existing profiles. SSH and SFTP succeeded on both. A third import kept the existing attachments. The native `--repair` case started with an unauthorized test key imported from JSON. OpenSSH rejected it. Editing the key in the disconnected pane and saving did not connect until Retry. The `--paste-key` case also checked the saved profile after a restart.
- **Browser** — [The workspace suite](../apps/web/tests/workspace.mjs) drove pointer and keyboard reorder, a four-pane grid, assistant expansion and draft retention, two-host Files and Scripts, and layout restoration after reload. Changing one host address excluded both of its saved tabs. Restoration made no file or terminal requests. Mocked transfers and prompts are separate from the authenticated loopback fixtures.
- **Reconnect** — [The embedded terminal suite](../apps/web/tests/terminal-smoke.mjs) saved a split with two live OpenSSH clients. Restoring it reused both connections. A reload after an endpoint change restored only the unchanged terminal. It waited for confirmation, reused the original tab and released the socket on close.
- **Regression checks** — 148 Rust tests including doctests, 12 browser suites, 15 packaging tests, formatting, strict Clippy, Svelte checks and the headless build passed. The desktop smoke plan, authenticated SFTP and forwarding fixtures, mock AI providers and local and SSH Docker CLI fixtures passed. Browser checks used Google Chrome on Linux. The manual live GitHub device grant test was left disabled.

These tests did not use personal exports, keys, accounts or servers. Native Windows and macOS interactions, physical OS file drops and the real file picker still need platform checks. No private keys appear in the screenshots.

### Four-pane desktop measurements

The test used a Ryzen 5 3600, Slint software rendering, 1,000 synthetic hosts and a private 1280 × 800 display. A cold trial launches a private copy of the executable after a cache eviction hint. Libraries and fonts may remain cached. The interactive time includes clicking a host and seeing its actions. The idle test has no open sessions or running browser.

| [Final build](benchmarks/fedora-6d3e1f4.csv) | Median first frame | Median interactive | Interactive p95 | Maximum | Under 500 ms |
| --- | ---: | ---: | ---: | ---: | ---: |
| Cold copy | 256 ms | 282 ms | 545 ms | 1,486 ms | 28/30 |
| Warm | 120 ms | 147 ms | 155 ms | 155 ms | 10/10 |

The stripped Linux executable with the embedded browser UI measured **29,676,360 bytes**. The largest idle RSS across the 41 trials was **41,627,648 bytes**. In a separate 65-second sample the app used **41,332,736 bytes**, **0.0308%** of one CPU core and zero child processes.

The cold startup target remains open under M0.8b. Cold trials 9 and 10 took 1,486 and 545 ms. Each used 170 ms of process CPU before the first frame. System I/O pressure overlapped for 405 and 161 ms, compared with a 35 ms median. All 40 host selections produced a visible response in less than 30 ms after the first frame.

Before shortening the tool labels and fitting both upload bars into the grid, [two cold runs](benchmarks/fedora-6d3e1f4-before-tab-polish.csv) took 298 ms and 302 ms at the median. Five of 60 launches exceeded 500 ms. These five trials recorded 122–637 ms of system-wide I/O pressure before the first frame and 130–160 ms of process CPU. The host action after that frame took under 38 ms in all 60 trials. System-wide pressure indicates concurrent storage contention and cannot establish which process caused the delay. The provisional executable measured 29,653,704 bytes.

## Workspace tabs and SSH keys

The [workspace and key changes](https://github.com/iharshr/rs-termix/commit/26a640135d45f029fa5f4ee361a2b74fa112d7c4) cover M1.5e, M2.5c and M1.3c. All SSH servers, keys, profiles, directories and command responses in these checks were disposable fixtures.

- **Native workspace** — On a private Xvfb display, [the authenticated test](../scripts/test-native-ssh.py) used `--paste-key` to create a host with a generated Ed25519 private key, no display name and a non-default port. After restarting without a CLI identity, it opened Scripts, AI and Account, paired and stacked tools, then opened two authenticated PTYs. Moving [an existing PTY beside AI](images/workspace-tabs.png) preserved the earlier output and routed input to the intended session. SFTP, directory shortcuts, a reviewed script and local forwarding used the saved profile. This ran in both debug and optimized builds. A 760 × 520 manual check showed that Account and Scripts stack and scroll independently.
- **Browser** — The [host editor test](../apps/web/tests/identity.mjs) checks paste, file selection, a pending read, oversize rejection, retry after failure and removal on a phone-sized viewport. It also uploads a generated RSA PEM through the embedded app in a temporary Linux home, reloads and removes it. [Workspace selection](../apps/web/tests/workspace.mjs) covers both header labels, a three-tool split, reorientation, closing, exiting the split and touch selection. [Terminal checks](../apps/web/tests/terminal-smoke.mjs) count the two loopback sockets while switching and pairing a terminal with Assistant.
- **Credentials** — [The two-server test](../scripts/test-identity.py) runs SSH and SFTP against separate Ed25519 and RSA destinations. It checks malformed input, a wrong identity, rename, replacement, removal and a username change. It checks API, CLI and SQLite files for cleartext key material. Core tests cover a failed write, deletion and a catalog rebuild through sync. The manual two-device GitHub test remained disabled.
- **Regression checks** — 144 Rust tests including doctests, 12 browser suites and 15 packaging tests passed. Formatting, Svelte checks, Clippy and the headless build check passed. Other isolated tests exercised SSH, SFTP, forwarding, simulated Docker, Compose and volume operations, and assistant routing. No real provider subscriptions, user servers or GitHub grants were needed.

Runtime checks used Fedora 45 x86-64, Slint on X11 and Chrome. Windows and macOS credential storage and file permissions, the native system file chooser, physical phones and live passphrase prompts still need interactive verification.

### Workspace measurements

The optimized [26a6401 build](benchmarks/fedora-26a6401.csv) ran on a Ryzen 5 3600 with 1,000 synthetic hosts and the software renderer on a private 1280 × 800 X display. The probe starts at launch and finishes when the first host's actions appear after a click. Cold-copy trials used a new copy of the executable with a cache eviction hint. Executable residency was unverified, and fonts and libraries may have remained cached. These trials do not measure a fresh reboot. The p95 uses nearest rank.

| Case | Median first frame | Median interactive | Interactive p95 | Maximum | Under 500 ms |
| --- | ---: | ---: | ---: | ---: | ---: |
| Cold copy | 246 ms | 270 ms | 417 ms | 488 ms | 30/30 |
| Warm | 110 ms | 136 ms | 157 ms | 157 ms | 10/10 |

The stripped executable with the embedded browser workspace was **29,650,504 bytes**. The largest idle RSS sample across all 41 trials was **41,828,352 bytes**. In the separate 65-second idle trial the desktop used **41,611,264 bytes**, **0.0308%** of one CPU core and zero child processes. All four desktop targets were met in this sample. Active SSH sessions and a running browser are outside the idle measurements.

## Compact workspace

M1.5d covered the [workspace changes](https://github.com/iharshr/rs-termix/commit/571789db7629944c37fa3129ad1d2ac9dc3e53a5) and the [desktop test update](https://github.com/iharshr/rs-termix/commit/5fca6f7454303c60ba76cf385a5dd59c6799aff9). With 22 synthetic profiles and no recent activity, the [desktop](images/desktop.png) and [browser](images/workspace.png) dashboards each showed 16 complete rows at 1280 × 800. The previous desktop layout showed nine.

- **Layout** — Inspected the native dashboard at 760 × 520 and 1280 × 800. Checked browser layouts from 320 to 1440 pixels wide with long host names. [Phone checks](../apps/web/tests/smoke.mjs) cover name and address alignment, direct Files and Scripts shortcuts, tab visibility, switching back to Dashboard and avoiding unintended terminal connections.
- **Desktop** — Ran the [smoke plan](../scripts/desktop-smoke.json) and [authenticated SSH test](../scripts/test-native-ssh.py) on a private X display. Exercised sidebar hover, collapse and pinning, two independent terminals, SFTP, bookmarks, script review and cancellation, forwarding and saving an inactive VPN. The frame probes now check the first two rows in both lists. Each interactive test starts with the pointer away from the hover rail.
- **Regression checks** — All ten browser suites, 138 Rust tests including doctests, 15 packaging tests, Clippy, formatting, Svelte checks and the headless Rust build check passed. The loopback checks covered SSH and SFTP, forwarding, simulated Docker and Compose operations, local Terraform and Ansible, and mock assistant routing. The manual two-device GitHub test stayed disabled.

Runtime checks used Fedora 45 x86-64 and Chrome. Phone widths used browser emulation. Native Windows, macOS, physical phones and real provider accounts were outside this run.

A follow-up check at 760 × 520 caught clipped hints in Files and Projects and a Scripts hint that remained visible after switching pages. The [navigation fix](https://github.com/iharshr/rs-termix/commit/336b3e00996214a5129af4631de52c06fd3fd90e) shortens narrow prompts and clears the previous page's message. A new test compares the footer before and after opening Scripts and switching to Assistant. It failed on the earlier build and passed on the debug and optimized builds with the fix.

### Compact workspace measurements

On a Ryzen 5 3600, each run used 1,000 synthetic SQLite hosts, Slint's software renderer and a private 1280 × 800 X display. Timing ends when a click on the first host reveals its actions. Cold trials used a private copy of the binary with a Linux cache eviction hint. Executable page residency was unverified. Libraries and fonts may have stayed cached. The p95 uses nearest rank.

| Build and case | Median first frame | Median interactive | Interactive p95 | Maximum | Under 500 ms |
| --- | ---: | ---: | ---: | ---: | ---: |
| [336b3e0](benchmarks/fedora-336b3e0.csv) cold copy | 251 ms | 277 ms | 910 ms | 1,187 ms | 27/30 |
| 336b3e0 warm | 103 ms | 128 ms | 143 ms | 143 ms | 10/10 |
| [5fca6f7](benchmarks/fedora-5fca6f7.csv) cold copy | 256 ms | 281 ms | 379 ms | 543 ms | 29/30 |
| 5fca6f7 warm | 107 ms | 133 ms | 144 ms | 144 ms | 10/10 |

The final optimized Linux executable including the browser UI measured 29,919,048 bytes. The highest idle RSS across its 41 samples was 42,131,456 bytes. The separate 65-second idle check used 0.0154% of one core. No idle child processes were present. Active terminal and provider memory are outside these figures.

The 500 ms target remains open under M0.8b. Final cold trials 22, 24 and 27 took 886, 1,160 and 576 ms to show the first frame. Each used 120–140 ms of process CPU during that period. System-wide I/O pressure overlapped for 558, 446 and 307 ms respectively, versus a 34 ms median. Host selection took at most 30 ms after the first frame in every final trial. The earlier build also had one slow cold trial, with a 518 ms first frame, 120 ms of process CPU and 112 ms of system I/O pressure. These readings locate the delay before the first frame without establishing its cause.

## Assistant and MCP

Tested [ad2e380](https://github.com/iharshr/rs-termix/commit/ad2e38064ad1cf7770b64a91c50e270ccfd212d9) with disposable home directories, synthetic SSH profiles and local model responses. See the [provider and MCP guide](AI-MCP.md) for the permission model.

| Check | Result |
| --- | --- |
| M4.5a local clients | Codex CLI 0.170.0 and Claude Code 2.1.354 each returned text from a loopback model fixture using the assistant's restricted options and test-only provider overrides. In those requests Claude exposed no tools and Codex exposed only `request_user_input`. |
| M1.9 MCP clients | Both clients parsed their generated configuration and found the same synthetic host through `search_hosts` in separate MCP sessions with a mock model. A second run recorded the negotiated revisions through a test-only stdio relay. Codex negotiated 2025-06-18 and Claude Code 2025-11-25. |
| M4.6a scopes | The real [stdio test](../crates/runtime/tests/mcp_stdio.rs) exercised listing, literal search, limits, count privacy, invalid arguments and unknown tools. Summary-only mode rejected host queries even when called directly. |
| M4.4a gateway | [Mock executables](../scripts/test-ai.py) verified stdin, environment filtering, sanitized errors, one concurrent request, stopping and child reaping before reuse. DeepSeek tests checked request construction, endpoint binding and response parsing. |
| Interfaces | Ten browser suites passed, including provider switching, cancellation, the editing step before sharing counts, MCP configuration changes and Docker and Projects drafts. Native checks used a private X display to inspect both MCP formats, change scope and preview counts. The authenticated SSH/SFTP, forwarding, Compose, volume, Terraform and Ansible fixtures passed. |

Live paid provider requests, account refresh, managed policies and native Windows and Mac execution remain unverified. No real provider credentials were supplied to the fixtures. For a local regression run after building, use `python3 -B scripts/test-ai.py target/debug/rs-termix`, `npm --prefix apps/web run test:ai` and `cargo test --locked -p rs-termix --test mcp_stdio`.

### Assistant build measurements

Fedora 45 x86-64, Ryzen 5 3600, 1,000 synthetic SQLite profiles, Slint software renderer and private 1280 × 800 X display. Timing includes clicking a host and seeing its actions. Cold runs used a private executable copy and the Linux eviction hint in [test-desktop.py](../scripts/test-desktop.py). Exact page residency was not measured. Shared libraries and fonts may have been cached.

| Case | Median first frame | Median interactive | Interactive p95 | Maximum | Under 500 ms |
| --- | ---: | ---: | ---: | ---: | ---: |
| Cold copy | 237 ms | 255 ms | 343 ms | 1,536 ms | 29/30 |
| Warm | 99 ms | 116 ms | 122 ms | 122 ms | 10/10 |

The stripped binary with web assets measured 29,916,328 bytes. Maximum idle RSS was 42,799,104 bytes. The separate 65-second idle run used 0.0154% of one core. No child processes were present at idle. Active CLI memory and provider latency are outside these measurements. [All 41 samples](benchmarks/fedora-ad2e380.csv) include one cold launch over budget. Its first frame took 1,522 ms with 120 ms of process CPU time and 959 ms of overlapping system I/O pressure. This observation does not establish cause. M0.8b remains open.

## Automatic repository setup with OAuth

M4.2f added a second registration, **rs-termix Automatic Sync**. GitHub device flow and expiring access tokens were enabled during registration. Wildcard redirects remained disabled.

- **Live provisioning** used a fresh Linux workspace with an empty SQLite database, no GitHub CLI on the process search path and no saved login. A temporary test build changed only the fixed repository name to a unique disposable name, protecting the existing sync repository. The real GitHub consent page requested access to public and private repositories. After authorization the runtime automatically created the private personal repository and verified its identity. The encrypted-sync preview reported no changes written. An independent check found a non-fork private repository containing only the initial README on `main`.
- **Cleanup** signed out without remembering credentials, revoked the test account's OAuth authorization and deleted the disposable test repository. The OAuth registration and the restricted GitHub App remain separate.
- **Encrypted interoperability** used the [loopback GitHub fixture](../crates/runtime/src/account/tests.rs). An OAuth device created a repository, refreshed its login, uploaded an age-encrypted fixture and restored its remembered credentials. A restricted device then found the same repository and pulled the records. Tests also covered refusal, unexpected scopes, simultaneous creation, retry, blocked CLI use and a changed repository between preview and approval. Live OAuth testing stopped at preview. The earlier live encrypted round trip used the restricted app.
- **Interfaces** passed [browser checks](../apps/web/tests/account.mjs) for restricted defaults, explicit OAuth selection, disclosure before authorization, the fixed target, retry and sign-out. The [embedded app test](../apps/web/tests/account-live.mjs) rejected a custom OAuth target before device sign-in. On a private X display, selecting OAuth and clicking sign-in in the optimized native app copied a GitHub code and opened the exact device URL once through a test browser. No further access was granted.

### OAuth build measurements

[8562819](https://github.com/iharshr/rs-termix/commit/8562819338af1bf0afbb684a395c434b34ff8158) ran signed out with 1,000 synthetic SQLite profiles on Fedora 45 x86-64, a Ryzen 5 3600 and a private 1280 × 800 X display using the Slint software renderer. Each cold trial started with zero executable pages resident. System libraries could remain cached. Interactive time includes clicking a host and observing its actions.

| Condition | Median first frame | Median interactive | Interactive p95 | Maximum | Under 500 ms |
| --- | ---: | ---: | ---: | ---: | ---: |
| Cold | 230 ms | 249 ms | 374 ms | 1,917 ms | 29/30 |
| Cold repeat | 228 ms | 246 ms | 322 ms | 649 ms | 29/30 |
| Warm | 99 ms | 115 ms | 129 ms | 129 ms | 10/10 |

Across both cold runs the median was 248 ms and the nearest-rank p95 was 332 ms. **Two cold launches exceeded the budget.** Those trials spent 1,901 and 634 ms reaching the first frame, with 120 and 160 ms of process CPU time. System I/O pressure overlapped those intervals by 633 and 175 ms. These observations do not establish the cause. See the [71 raw samples](benchmarks/fedora-8562819.csv).

The stripped executable with embedded web assets measured 29,679,528 bytes. Maximum idle RSS was 42,733,568 bytes with zero children. The 65-second idle run used 0.0154% of one CPU core. These figures exclude network sign-in and active encryption.

## Live encrypted sync without GitHub CLI

For M4.2d, [the opt-in live test](../crates/runtime/src/account/tests/live.rs) ran two separate rs-termix account service processes on the same Linux machine. Both used independent GitHub device authorizations, new SQLite files and session-only credentials. The GitHub App had already been installed on one personal private repository containing only a README. GitHub CLI and shell utilities were absent from the test process search path. Neither process requested the optional CLI action.

1. A created a random test branch and approved an encrypted snapshot of synthetic settings, one SSH profile, one script, one bookmark, one SSH tunnel and one OpenConnect definition.
2. B read 1,235 bytes of age ciphertext from GitHub. The wrong passphrase failed. A correct preview left the database empty and the ciphertext unchanged. Approval restored all six categories. Neither the passphrase nor the checked fixture strings appeared in the ciphertext.
3. Saving a new bookmark on B triggered publication of a distinct 1,257-byte ciphertext. A received the edit on the normal background poll. Neither worker needed **Sync now**. Both sessions signed out.
4. The test checked that only the expected encrypted file changed, removed its temporary branch, verified the branch was gone and confirmed the original `main` revision. The script never connects to a profile, runs a script, starts a VPN or touches the system credential store.

This exercised the real GitHub API and the shared account service on one computer. UI tests use synthetic GitHub responses. Fresh account installation, separate physical machines and cross-platform keychains are separate checks. The test uses a disposable branch only available in test builds. As with any Git hosting service, removing a branch does not guarantee immediate erasure of unreferenced objects.

To repeat this manual test, use a **test account** with the app installed on its own private `rs-termix-config` repository. Its default branch must be `main` with only a README. Run the following from a private terminal, replacing `YOUR-LOGIN` with the account login. Enter the two codes on GitHub when prompted. Do not send the output to CI. If interrupted, check for the exact temporary branch printed by the test.

```sh
RS_TERMIX_LIVE_TEST_REPO=YOUR-LOGIN/rs-termix-config \
  cargo test --locked -p rs-termix --no-default-features account::tests::live::two_devices -- --ignored --nocapture
```

## Managed GitHub App onboarding

M4.2c added the built-in [rs-termix-sync registration](https://github.com/apps/rs-termix-sync). The [first-install guide](GITHUB-SYNC.md) describes the GitHub permission prompts.

- A live device grant from an empty Linux test database authenticated the expected GitHub account. Before installation GitHub denied direct repository creation. Its selected-repository installer required at least one existing repository.
- A separate probe of the production [CLI adapter](../crates/runtime/src/account/cli.rs) verified the signed-in identity and created the dedicated repository. GitHub confirmed private visibility, personal ownership, a non-fork repository and an initialized default branch. The user-facing installation was limited to this single repository.
- Retrying setup in the original session found the private repository. An empty preview succeeded and the runtime signed out. An independent contents check found only the initial README. This test did not publish a vault, save a device login or access personal SSH data.
- The [loopback service](../crates/runtime/src/account/tests.rs) checks API creation, reuse, ownership mismatch, denied access, missing installations, concurrent creation, changed repository IDs, unsafe repositories and lost access to a known vault. The CLI fixture rejects the wrong account. The [browser suite](../apps/web/tests/account.mjs) checks the bundled login, the installation link, retry at 390 pixels and the existing custom sign-in path.
- The later M4.2d test above verified live encrypted publication. Other GitHub accounts, Windows and macOS remain unverified. CI uses disposable local fixtures.

## GitHub login and encrypted workspace sync

The [Account & sync guide](GITHUB-SYNC.md) covers setup and recovery for M4.2a and M4.2b. These checks used [94706b5](https://github.com/iharshr/rs-termix/commit/94706b5) with synthetic records.

### Workflow checks

- The [Rust test service](../crates/runtime/src/account/tests.rs) simulated GitHub on loopback. The runtime handled device authorization, polling delays, cancellation and token refresh. Two independent SQLite databases exchanged age-encrypted settings, SSH profiles, bookmarks, scripts, SSH tunnels and OpenConnect definitions. Editing a bookmark triggered automatic publication and a scheduled pull. The test also exercised pause, remembered startup and sign-out.
- Tests covered a public repository, a wrong passphrase, a changed local database, a changed remote revision, concurrent edits and a missing or downgraded snapshot. The published fixture contained age ciphertext. The SQLite files contained no test access token or sync passphrase. Local profile and script records remain readable.
- The [browser test](../apps/web/tests/account.mjs) checked simulated sign-in, preview, approval, conflicts, pause, sign-out and narrow screens. The [embedded browser test](../apps/web/tests/account-live.mjs) exercised the real permission switch, settings validation and reload. A separate native walkthrough on a private X display opened **Account & sync**, increased the sidebar from 290 to 300 pixels and verified both SQLite and the rendered width after a restart.
- The two-device test used an in-memory credential store. A separate Linux probe compiled the production [credential adapter](../crates/runtime/src/credentials.rs) and exercised storage, lookup, replacement and deletion of synthetic values through `secret-tool` in a disposable GNOME Keyring with a private D-Bus session and temporary home. See M4.2c above for subsequent live GitHub checks.

### Startup and idle measurements

The optimized desktop ran signed out on Fedora 45 x86-64 with a Ryzen 5 3600, Slint software rendering, a private 1280 × 800 Xvfb display and 1,000 synthetic SQLite hosts. Interactive time includes clicking a host and seeing its actions. Each cold launch verified zero resident pages for a private executable copy. Shared libraries and fonts could stay cached. The p95 uses nearest rank. This measures the cost of having the feature available. Network transfers and passphrase work are outside the idle sample.

| Build and condition | Launches | Median first frame | Median interactive | Interactive p95 | Maximum | Under 500 ms |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| 94706b5, cold | 30 | 235 ms | 251 ms | 538 ms | 1,898 ms | 28/30 |
| 94706b5, warm | 10 | 98 ms | 116 ms | 128 ms | 128 ms | 10/10 |
| Alternating, 08c0215 before Account | 10 | 214 ms | 229 ms | 256 ms | 256 ms | 10/10 |
| Alternating, 94706b5 | 10 | 214 ms | 232 ms | 419 ms | 419 ms | 10/10 |
| 94706b5, cold repeat | 30 | 225 ms | 242 ms | 797 ms | 1,995 ms | 27/30 |

The stripped binary including the browser UI grew from 27,870,888 to **29,433,384 bytes**. Over 65 seconds idle, the desktop used **42,422,272 bytes RSS**, **0.0462% of one logical CPU** and zero children.

The [91 raw samples](benchmarks/fedora-94706b5.csv) include two slow initial cold launches. First frames took 519 and 1,874 ms. The click and visible response added 19 and 24 ms respectively. The alternating and repeat probes also measured process CPU time and system-wide Linux I/O pressure during startup. Empty cells indicate unavailable measurements. System pressure alone cannot establish which process was waiting.

**Cold launch remains over budget in the tail.** Across both standalone cold runs, 55 of 60 launches took less than 500 ms. The median was 245 ms and p95 was 571 ms. The three slow repeat launches used 140–160 ms of process CPU to first frame and overlapped 129–430 ms of system I/O pressure. Faster repeat launches had medians of 130 ms CPU and 21 ms pressure. The delay again preceded the first frame. M0.8b remains open.

## Terraform and Ansible projects

The [Projects guide](PROJECTS.md) describes the M7.5 workflow, its trust boundary and prerequisites.

### Workflow checks

- The [runtime fixture](../scripts/test-projects.py) used Terraform 1.14.5 with built-in `terraform_data` resources and ansible-core 2.22.1 on localhost. It exercised source conflicts, stale inventories and options, a modified plan, single-use approvals, a saved-plan apply, a zero-host check and a real playbook run in a temporary directory. Sensitive test values stayed out of the results.
- [Chrome with the embedded app](../apps/web/tests/projects-live.mjs) checked the actual saved bytes and inline comment, Terraform plan, Ansible check, both review screens and the AI draft. Preparing the draft sent no provider request. The [browser fixture](../apps/web/tests/projects.mjs) also covered a 390-pixel viewport and verified that sending an edited prompt submitted only that text to a mock assistant and invoked no project actions. A separate native Slint walkthrough edited a Terraform literal, saved it, planned one create and opened the AI draft.
- GitHub discovery read an existing Terraform file from a fresh public checkout without running that project. A simulated Git client checked the selected branch, isolated checkout paths and use of dummy credentials only for the configured repository. Live private repository access, live AI providers, production inventories, cloud accounts, Windows and macOS remain unverified for this milestone.

### Startup and idle measurements

Fedora 45 x86-64, Ryzen 5 3600, Slint software rendering, private 1280 × 800 Xvfb and 1,000 synthetic SQLite hosts. Projects stayed closed. Interactive time includes a click that renders host actions. The cold probe verified zero resident pages for the private executable copy before each launch. System libraries and fonts may remain cached. Percentiles use nearest rank.

| Build and condition | Launches | Median first frame | Median interactive | Interactive p95 | Maximum | Under 500 ms |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| 0bcf6dc, cold | 30 | 517 ms | 535 ms | 2,084 ms | 2,381 ms | 13/30 |
| 0bcf6dc, warm | 10 | 110 ms | 128 ms | 168 ms | 168 ms | 10/10 |
| Alternating, f055921 before Projects | 10 | 300 ms | 318 ms | 686 ms | 686 ms | 9/10 |
| Alternating, 0bcf6dc | 10 | 391 ms | 407 ms | 2,164 ms | 2,164 ms | 6/10 |
| 9be79bd, cold | 30 | 218 ms | 234 ms | 254 ms | 288 ms | 30/30 |
| 9be79bd, warm | 10 | 97 ms | 113 ms | 117 ms | 117 ms | 10/10 |
| Second alternating run, f055921 | 10 | 247 ms | 265 ms | 1,229 ms | 1,229 ms | 9/10 |
| Second alternating run, 9be79bd | 10 | 258 ms | 275 ms | 1,534 ms | 1,534 ms | 9/10 |

Both Projects builds measured 27,870,888 bytes stripped, down from 29,881,000 with size optimization applied to the runtime crate. The 65-second idle samples used 41,189,376 and 41,234,432 bytes RSS respectively. Both measured 0.0154% of one logical CPU and zero children.

The [first 61 samples](benchmarks/fedora-0bcf6dc.csv) included some cold launches overlapping a waiting browser test. The [second 61 samples](benchmarks/fedora-9be79bd.csv) ran after the browser and CLI tests finished. All 30 standalone cold launches met the 500 ms goal on the repeat. In the alternating comparison both builds still had a launch over one second, with most of the wait before the first frame. The change between the two Projects builds was browser feedback and tests. These measurements do not establish a startup speedup. M0.8b remains open.

## Docker Compose deployment and volume recovery

The tests for M7.2b.2 and M7.2c.2 use throwaway projects, temporary keys and isolated storage. The [operator guide](DOCKER.md) describes the review, recovery options and limits.

### Workflow checks

- [Compose over SSH](../scripts/test-compose-ssh.py) uses a real OpenSSH client with a test SSH server that accepts a fixed command vocabulary. It covers deployment, manual rollback, unhealthy replacement, automatic recovery and failure of a selected backup. Changing the service ID, file checksum, effective configuration or registry digest after review blocks replacement.
- [Volume transfers over SSH](../scripts/test-volume-ssh.py) cover workstation, server and dual destinations. They verify byte equality, refusal of running writers by default, explicit live consent, restoration of either copy to a new volume, refusal of existing names and checksum failure before extraction. These SSH tests simulate the remote Docker engine and execute no remote shell commands.
- [Chrome tests](../apps/web/tests/docker.mjs) cover on-demand loading, trusted-file selection, both deployment paths, changing options during review, volume restore and destination changes. The native app on a private display showed the Compose review and completed a synthetic volume backup. The [native SSH regression](../scripts/test-native-ssh.py) checked both terminal panes, file browsing, scripts and forwarding.
- The [real volume test](../scripts/test-docker-volumes.py) runs on disposable GitHub-hosted Linux. It mounts random bytes in an isolated named volume, checks the writer guard, restores to a new volume, compares both copies byte-for-byte and refuses a second restore to the same name.
- The [real Compose test](../scripts/test-docker-compose.py) uses an ephemeral registry bound to loopback. A second service acts as a sentinel. The first [hosted attempt](https://github.com/iharshr/rs-termix/actions/runs/51318194387) stopped at an image export failure before recreation. The runtime now retains the exact running image before export, and the fixture keeps its own versioned publisher references when moving a tag. The [next run](https://github.com/iharshr/rs-termix/actions/runs/51319409737) passed a healthy deployment, manual rollback, automated recovery after a deliberately broken health check and refusal of a changed file. The unselected container kept its original ID and image.
- The [hosted OpenSSH fixture](../scripts/hosted_docker.py) repeats both real-engine tests through a saved SSH profile. It starts an unprivileged loopback-only OpenSSH server with temporary host and client keys, a separate home and forwarding disabled. The SSH workflow requests both copies and checks byte equality. The workstation and SSH server share one disposable runner and engine. This does not simulate WAN latency or outages.

### Startup and idle measurements

Fedora 45 x86-64, Ryzen 5 3600, Slint software rendering, private 1280 × 800 Xvfb, 1,000 synthetic SQLite hosts per launch. Time includes the first rendered frame and a click that displays host actions. Cold runs verify zero resident executable pages on a private copy. OS libraries and fonts may remain cached. The application opens with Docker inactive. The 95th percentile uses nearest rank.

| Build and condition | Launches | Median first frame | Median interactive | Interactive p95 | Maximum | Under 500 ms |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| 314b7c0, cold | 30 | 533 ms | 570 ms | 1,186 ms | 2,882 ms | 9/30 |
| 314b7c0, warm | 10 | 190 ms | 231 ms | 290 ms | 290 ms | 10/10 |
| Alternating, b890994 before Compose | 10 | 229 ms | 248 ms | 423 ms | 423 ms | 10/10 |
| Alternating, 314b7c0 | 10 | 223 ms | 240 ms | 317 ms | 317 ms | 10/10 |
| 3b0994d, cold | 30 | 244 ms | 262 ms | 1,216 ms | 1,701 ms | 22/30 |
| 3b0994d, warm | 10 | 95 ms | 113 ms | 126 ms | 126 ms | 10/10 |
| Second alternating run, b890994 | 10 | 213 ms | 231 ms | 1,315 ms | 1,315 ms | 7/10 |
| Second alternating run, 3b0994d | 10 | 221 ms | 240 ms | 1,553 ms | 1,553 ms | 8/10 |

The [first series and paired comparison](benchmarks/fedora-314b7c0.csv) include a 65-second idle measurement of 42.15 MB RSS with no child process and 0.0308% of one logical CPU. A separate 128 MiB synthetic image transfer increased the server's recorded lifetime peak RSS by 20 KiB. The transfer probe excludes the fixture, browser and Docker processes.

The [repeat series](benchmarks/fedora-3b0994d.csv) measured 42.19 MB RSS, 0.0308% of one logical CPU and zero children after 65 seconds idle. The optimized executable including the web UI was 29,881,000 bytes, up 348,416 bytes from the 29,532,584-byte pre-Compose build.

**Cold startup remains an open performance issue.** The worst first-series launch spent 2,834 ms before its first frame. The slowest repeat took 1,682 ms to first frame and 19 ms more to host actions. System CPU and storage pressure varied across the runs. Both builds missed the target in the second alternating run. These small comparisons cannot establish a cause. See M0.8b for further measurements. Windows, macOS and real remote production servers were not exercised.

## Docker inspection, image backups and AI

Tested the optimized Linux build of [69307da](https://github.com/iharshr/rs-termix/commit/69307da) on Fedora 45 x86-64 with a Ryzen 5 3600. See the [Docker guide](DOCKER.md) for setup and recovery limits. The tested scope is M7.2a.1, M7.2b.1 and M7.2c.1.

### Startup and idle measurements

The stripped executable including the embedded web UI weighs **29,532,584 bytes**, 293,760 bytes above the local pre-Docker copy. Over **65 seconds** the desktop used **42.35 MB RSS**, **0.0308% of one logical core** and no child processes. Docker was unopened. No server or Docker CLI runs in this idle measurement.

The [102 raw samples](benchmarks/fedora-69307da.csv) include an earlier working build labeled `pre-final`, the final build, two long idle samples and a paired comparison. All runs used a fresh 1,000-host SQLite catalog and a private 1280 × 800 Xvfb display. Each cold launch evicted only the installed test copy and verified zero resident executable pages. Other OS caches could stay warm. Interactive time measures process launch through a click on the first host and visible actions. The 95th percentile uses nearest rank.

| Condition | Launches | Median first frame | Median interactive | Interactive p95 | Maximum | Under 500 ms |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| Earlier working build, cold | 30 | 209 ms | 225 ms | 266 ms | 776 ms | 29/30 |
| Earlier working build, warm | 10 | 99 ms | 116 ms | 139 ms | 139 ms | 10/10 |
| 69307da, cold | 30 | 221 ms | 238 ms | 409 ms | 763 ms | 29/30 |
| 69307da, warm | 10 | 98 ms | 116 ms | 136 ms | 136 ms | 10/10 |
| Alternating, previous local executable | 10 | 238 ms | 255 ms | 701 ms | 701 ms | 9/10 |
| Alternating, 69307da | 10 | 235 ms | 251 ms | 295 ms | 295 ms | 10/10 |

**The 500 ms target is still missed occasionally.** On final cold trial 15 the first frame took 744 ms and the host actions took another 18 ms. The earlier working build missed on trial 30, and the previous local executable missed on trial 20 of the alternating series. In both cases almost all the delay occurred before the first frame. The [paired comparison](benchmarks/paired.py) reverses order on the same filesystem. These samples do not isolate the cause. M0.8b remains open for storage and cross-platform testing.

### Workflow checks

- The [GitHub-hosted engine test](https://github.com/iharshr/rs-termix/actions/runs/51309836157) used the real Docker CLI and daemon. It imported a new disposable image containing 9 MiB of random data, saved it through the rs-termix API, removed its unique tag, confirmed the image was absent, restored from the archive and confirmed the original image ID. The [test](../scripts/test-docker-engine.py) starts no containers and contacts no registry.
- The [loopback Docker fixture](../scripts/test-docker.py) ran the optimized binary with a synthetic CLI, temporary database and real OpenSSH authentication to an isolated SSH test server. It tested inventory, logs, diagnostic fields, start, stop, restart, pull, local and remote image saves, both destinations together, restore from either copy, and a streamed browser download. The SSH peer accepted only the expected command formats.
- The test rejected an edited endpoint, a reused approval, a competing operation, a corrupted download or restore, and unsafe filenames. Cancelling after the first bytes reached disk left no temporary file. A failed second copy and a moved tag prevented the combined pull. The verified first copy survived a second-copy failure.
- The optional Linux stream probe saved **134,217,728 bytes**. The Rust server's lifetime peak RSS went from 15,622,144 to 15,659,008 bytes across that save. This single run excludes the separate fixture, SSH client, browser and Docker daemon. Reproduce in the [isolated test environment](#reproduce-the-checked-in-linux-tests) with `python -B scripts/test-docker.py "$BINARY" --stream-probe`.
- [Browser tests](../apps/web/tests/docker.mjs) covered runtime choice, editing and cancelling reviews, job completion, both backup checkboxes, restore, logs, an unsent AI draft, lazy loading and a phone viewport. The embedded browser showed Docker as disabled without its opt-in flag. On a private display the native app saved an image, pulled its tag, loaded the archive and prepared a diagnostic message with a synthetic CLI.
- Rust formatting, 90 Rust tests including doctests, strict Clippy, the headless build, 15 packaging checks, Svelte checks, all six browser suites, authenticated native and browser SSH/SFTP and forwarding tests passed locally. No personal Docker daemon, registry, server or external AI account was used. Windows, macOS and real remote production engines remain unverified.

## SSH forwarding and OpenConnect profiles

Tested [2de3d5c](https://github.com/iharshr/rs-termix/commit/2de3d5c) on Fedora 45 x86-64 with a Ryzen 5 3600. See the [Network plan](NETWORK.md) for setup, operating system support and limitations.

### Workflow checks

- **M3.6a** passed [authenticated OpenSSH tests](../scripts/test-network.py) with transient keys, a loopback SSH server and a local echo service. Local, reverse and SOCKS5 connections carried bytes, stopped, restarted and released their ports. A changed SSH key, local and server port collisions, duplicate starts, edits while active and stale stop requests were rejected. Terminating only the gateway released all three simultaneous listeners.
- **M7.3a** passed profile validation and database tests. The temporary OpenConnect connection settings were checked with `nmcli --offline`. A simulated NetworkManager covered activation, ownership, cancellation during sign-in, rejection and cleanup errors. Live VPN sign-in, route and DNS changes, crash recovery and other operating systems remain unverified.
- The [Slint fixture](../scripts/test-native-ssh.py) saved, reviewed, canceled, started and stopped a forward. The [embedded browser fixture](../apps/web/tests/network-live.mjs) created a forward in Chrome and sent bytes through it. Both saved an inactive VPN profile. [Browser mocks](../apps/web/tests/network.mjs) also covered all connection types, active and hidden states, stale responses, profile removal and a phone-sized viewport.
- Rust workspace tests, strict Clippy, formatting, the headless build, Svelte checks, browser regressions and offline packaging tests passed locally. No personal VPN, SSH profile or private key was used.

### Startup and idle measurements

The optimized build uses thin link-time optimization and includes the embedded browser UI. At **29,214,120 bytes** it is 739,448 bytes smaller than the previous build. The 65-second idle sample measured **40.54 MB RSS** and **0.0154% of one logical CPU**, with no child processes. The first idle probe was interrupted when its private display closed. The completed sample used a fresh display.

All launches used 1,000 synthetic profiles on a private 1280 × 800 Xvfb display. Interactive time includes selecting a host and waiting for its actions. Installed-copy tests evicted the private executable before each launch and verified zero resident executable pages. Libraries, fonts and other OS caches could stay warm. See [all 91 samples](benchmarks/fedora-2de3d5c.csv).

| Condition | Launches | Median first frame | Median interactive | Interactive p95 | Maximum | Under 500 ms |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| Installed, first series | 30 | 512 ms | 530 ms | 1,557 ms | 2,498 ms | 12/30 |
| Warm | 10 | 96 ms | 113 ms | 118 ms | 118 ms | 10/10 |
| Alternating, previous build 6a68b6c | 10 | 232 ms | 249 ms | 458 ms | 458 ms | 10/10 |
| Alternating, current build 2de3d5c | 10 | 201 ms | 219 ms | 242 ms | 242 ms | 10/10 |
| Installed, repeat series | 30 | 225 ms | 243 ms | 1,108 ms | 1,580 ms | 28/30 |

**Cold launch still misses the target.** The slowest first-series trial spent 2,481 ms reaching the first frame, then 17 ms showing host actions. The repeat had two misses at trials 22 and 24. Linux system-wide I/O pressure was high during the initial series and lower during the comparison. These observations cannot isolate the cause. The [paired probe](benchmarks/paired.py) placed both builds on the same filesystem and reversed their order every two launches. Its small sample supports further profiling under controlled storage loads.

To reproduce the alternating series, use the private display helper below and set `PREVIOUS` to the previous verified binary.

```sh
run_on_private_display docs/benchmarks/paired.py "$PREVIOUS" "$BINARY" "$work/paired" \
    --cold-exe --interact --runs 20 --idle .25 --settle .3
```

## One-click scripts and saved folder sync

Tested [6a68b6c](https://github.com/iharshr/rs-termix/commit/6a68b6c) on Fedora 45 x86-64 with a Ryzen 5 3600. The optimized Slint executable includes the browser app. The private Xvfb test creates a fresh synthetic SQLite catalog with 1,000 hosts per launch. Interactive time includes clicking a host and observing its actions. See [all 41 measurements](benchmarks/fedora-6a68b6c.csv).

| Condition | Launches | Median first frame | Median interactive | Interactive p95 | Maximum | Under 500 ms |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| Installed executable with pages evicted | 30 | 242 ms | 260 ms | 306 ms | 527 ms | 29/30 |
| Warm executable | 10 | 108 ms | 125 ms | 132 ms | 132 ms | 10/10 |

All 30 installed-copy trials started with zero executable pages resident. Libraries, fonts and filesystem caches remained available. Trial 17 missed the 500 ms target. The delay occurred before the first meaningful frame at 509 ms. Host selection took a further 18 ms. The desktop log contained no error and the measurements do not isolate the cause. Compared with the previous installed-copy series, median interactive time rose by 31 ms and p95 fell by 54 ms.

The binary was 29,953,568 bytes, just 46,432 bytes below the 30 MB budget. The separate 65-second idle run measured 41.07 MB RSS and 0.0308% of one logical CPU, with no child processes. Maximum sampled RSS across the 40 startup trials was 41.47 MB. Short CPU samples during startup use a quarter-second window and are sensitive to individual scheduler ticks.

### Workflow checks

- **M2.4b** passed local storage and validation tests, the [native fixture](../scripts/test-native-ssh.py), [mocked browser tests](../apps/web/tests/scripts.mjs) and the [embedded Chrome workflow](../apps/web/tests/scripts-live.mjs). The authenticated SSH fixture recorded the exact remote command and never executed it. A separate test ran the generated command in an isolated POSIX shell, verifying literal inputs, a directory containing quotes and Unicode, exit status 7 and failure before execution on a missing folder. Canceled previews, changed revisions, reused tickets and reconnects launched no duplicate script.
- **M3.7b** passed a desktop folder drop from a separate Qt process, including the Keep both dialog, preserved bytes and refreshed listings. Native and browser tests opened Scripts from Files and verified the directory supplied for a new script. The transfer itself opened no extra shell.
- **M1.8c** passed two-device tests with temporary databases, real age encryption and a mock GitHub transport. Tests covered legacy upgrade, independent additions, deletion, downgrade refusal, stale local state, and no publication on conflict. Local script definitions stayed out of the snapshot.
- All 71 Rust checks, 14 offline packaging tests and four browser suites passed. Formatting, Svelte checks, strict Clippy, the headless check and both development and optimized builds also passed.

Windows and macOS runtime behavior, a physical desktop compositor, startup after reboot and a live private GitHub sync repository remain unverified in this pass.

## Saved folders and SFTP conflicts

[0b573b2](https://github.com/iharshr/rs-termix/commit/0b573b2) was tested on Fedora 45 x86-64, Ryzen 5 3600, with 1,000 synthetic hosts and an optimized desktop executable containing the web UI. The private Xvfb, SQLite and timing setup matches the earlier desktop baseline below. [All 41 measurements](benchmarks/fedora-0b573b2.csv) include the slowest launch and a separate 65-second idle run.

| Condition | Launches | Median first frame | Median interactive | Interactive p95 | Maximum | Under 500 ms |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| Installed copy with executable pages evicted | 30 | 210 ms | 229 ms | 360 ms | 504 ms | 29/30 |
| Warm executable | 10 | 104 ms | 123 ms | 135 ms | 135 ms | 10/10 |

The 25th cold launch crossed the target. Its first frame took 489 ms, with a further 15 ms to show the selected host's actions. All 30 cold launches started with zero executable pages resident. System libraries, fonts and filesystem caches remained available. These tests do not measure startup after a reboot.

The binary measured 29,038,016 bytes. After 65 seconds at idle the process used 40.38 MB RSS and 0.0154% of one logical CPU, with no children. The maximum idle RSS in the two startup series was 40.85 MB.

### Functional checks for M2.4a, M3.1b, M3.3b and M3.7a

- All 60 Rust checks and 14 packaging tests passed, along with strict Clippy, headless compilation, formatting, Svelte checks and a locked production build. The packaging tests mock release creation.
- The [native fixture](../scripts/test-native-ssh.py) verified two authenticated split terminals, then browsed, saved and reopened a folder with an apostrophe and accented text. Both the current and bookmarked folder actions opened additional authenticated terminals. Removing the bookmark left the remote file intact.
- The [gateway fixture](../scripts/test-loopback.py) verified the directory received by SSH, rejected a ticket after an endpoint edit and exercised Keep both with a pre-existing file and a symlink occupying consecutive names. The echo server never executes commands. A separate Rust test ran the fixed directory change in a clean local POSIX shell and checked its physical working directory and failure behavior.
- The [browser test](../apps/web/tests/files.mjs) covered a paused batch, cancellation, reconnect, returning to Files, 55 entries across two pages, filtering and a 390-pixel viewport. A separate Chrome run used the standalone embedded app against authenticated loopback SFTP to verify drop, byte-for-byte download, replace, keep both, bookmark navigation and terminal startup. A local X11 drop from a separate Qt process verified the native Keep both dialog, nested folders and preserved bytes.

Mac and Windows runtime checks, live servers, and a remote account with a non-POSIX shell remain unverified for these changes.

## Slint desktop and embedded browser

Tested [67dbf0a](https://github.com/iharshr/rs-termix/commit/67dbf0a) on Fedora 45 x86-64 with a Ryzen 5 3600, a WDC WDS480G2G0B SSD, Rust 1.100.1 and system OpenSSH 10.6. The local release includes the native Slint software renderer and the Svelte browser bundle. Native UI tests used a private 1280 × 800 Xvfb display at 96 DPI. All hosts, credentials, files and databases were synthetic.

### Startup and idle measurements

The interactive time starts immediately before spawning the executable and ends after a real click on the first saved host reveals its actions. Every trial opened a fresh SQLite catalog with 1,000 hosts. The first frame needs text in both the sidebar and dashboard. The interactive probe then looks for the selected row's amber indicator. Times include polling overhead. The p95 uses nearest rank.

| Linux release trial | Launches | First frame median | Interactive median | Interactive p95 | Slowest | Under 500 ms |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| One installed copy, executable pages evicted | 60 | 227 ms | 245 ms | 331 ms | 1,884 ms | 58/60 |
| New copy on disk before each trial, eviction requested | 60 | 226 ms | 245 ms | 536 ms | 1,894 ms | 55/60 |
| Warm executable | 10 | 115 ms | 138 ms | 147 ms | 147 ms | 10/10 |

The installed-copy test verified zero resident executable pages before every launch with `mincore`. The fresh-copy test wrote and synced a new private executable before each run. Copy and sync time were outside both timers. Neither test evicted system libraries, fonts or the filesystem cache globally. The database was freshly seeded in a temporary directory. These tests approximate cold starts on this system. Reboot-level and real desktop compositor timings remain unverified.

**The 500 ms target still has tail misses.** Two installed-copy launches took 792 and 1,884 ms. The fresh-copy p95 also exceeded the budget. An earlier first launch during compilation took about 1.4 seconds. The results do not isolate a single cause. Retain the slow samples in comparisons. See [all 131 measurements](benchmarks/fedora-67dbf0a.csv), including the separate idle sample.

| Budget | Measurement |
| --- | --- |
| Stripped binary under 30 MB | 28,686,784 bytes locally. The Linux Actions binary was 28,738,352 bytes |
| Idle process tree under 50 MB RSS | 40.28 MB at 65 seconds. No child processes. Largest idle sample in the two cold series was 40.91 MB |
| Near-zero idle CPU | 0.0308% of one logical CPU over 65 seconds |
| No background service by default | The Slint entry point calls local services. The HTTP listener starts only with `serve` |

Memory uses decimal MB and excludes the external X server. Open SSH sessions, active transfers and browser memory are separate from this idle target.

### Functional checks

| Area | Observed coverage |
| --- | --- |
| Build | Locked web install, Prettier, Svelte checks, Vite build, Rust format, 55 Rust checks including MCP stdio, strict Clippy, headless Cargo check and six packaging tests passed. [Linux CI](https://github.com/iharshr/rs-termix/actions/runs/51032036249) also passed |
| Native profiles | Added a pinned profile in Slint, inspected SQLite after shutting down, reopened it and checked filtering by tag. The dashboard [example](images/desktop.png) uses synthetic data |
| [Native split](images/desktop-split.png) | Two independent system OpenSSH clients authenticated to a temporary AsyncSSH server. Each pane sent printable characters, Return, application cursor Up, Ctrl+L and Alt+X. The test read each rendered VT screen through its own copy shortcut and checked the banner and echo |
| Browser | Headless Chrome checked the embedded catalog, import, responsive layout, session splits, temporary destinations, reconnect guards and cleanup. The file review UI used a mock service. A separate authenticated gateway test verified terminal echo, actual resize delivery, host-bound one-use tickets and request guards |
| [File manager](images/desktop-files.png) | Native SFTP listing, binary transfer over authenticated SSH, Unicode paths, exclusive creation, explicit replacement and stale-host rejection. Additional Linux checks dragged a folder from a separate Qt process to Slint over X11. Both SFTP and passive FTP preserved an empty subfolder and binary content. The FTP service used an isolated pyftpdlib server. A second SFTP drop preserved the original until the overwrite dialog was approved |
| Packaging | [Desktop workflow](https://github.com/iharshr/rs-termix/actions/runs/51032036224). Verified SHA-256 manifests. The DEB, RPM and portable Linux payloads matched byte for byte. The Linux Actions binary passed the native authenticated and browser checks again on Fedora. macOS archives contained executable app bundles for Intel and Apple Silicon |

The SSH fixture echoes bytes without executing commands. Tests used no personal SSH keys, live infrastructure, paid AI provider or GitHub configuration repository. Checks against AI and GitHub sync use controlled responses. Interactive Windows and macOS usage, actual package installation, Wayland drag-and-drop, signed distribution and off-device gateway access remain unverified.

## Historical browser checks

### Classic workspace update

The updated [workspace](images/workspace.png) was checked on Linux x86-64 using an optimized executable copied outside the checkout. The browser loaded its assets from the executable. The locked web install, formatting, type checking and production build passed. The browser tests used temporary SQLite catalogs and blocked off-device requests. All 44 Rust checks and strict Clippy passed. Three memory-intensive sync tests now run one at a time after one of them failed during concurrent runs.

| Workflow | Coverage |
| --- | --- |
| Catalog | Add, edit, pin, copy SSH command, search folders, preview or cancel an import, apply an import and delete with confirmation |
| Navigation | Command palette with keyboard selection, retained sidebar state, host editor and the Quick Connect save path |
| Terminal | Two loopback OpenSSH clients, tab switching, keyboard resizing, stacked and side-by-side layouts, mobile grid fitting, independent socket cleanup and refusal to reconnect after a target change |
| Temporary host | Cancel before connecting, connect through Quick Connect, then verify the saved host count stayed unchanged |
| Additional visual checks | Reviewed empty, populated, editing, confirmation, import, assistant and phone views. A separate check loaded 1,000 synthetic hosts, searched nested folders and opened an editor. Checked page width at 320 through 1,920 pixels |

The terminal tests stop at the SSH identification exchange. Authentication, remote command execution and access to a real host remain outside this check. The mobile views were tested in a desktop browser using smaller viewports.

## Original preview baseline

The first preview was exercised at revision [b776e18](https://github.com/iharshr/rs-termix/commit/b776e18ea388cc8fc0865f3aefe182a562d3edd9) on Linux x86-64 with Rust 1.100.1, Node 26, OpenSSH 10.6 and headless Chrome 159. A separate [Linux CI run](https://github.com/iharshr/rs-termix/actions/runs/51007371696) built the project on a clean runner.

### Functional checks

| Test | Observed result |
| --- | --- |
| Rust workspace | 41 checks passed, including an MCP subprocess and a documentation example. Strict Clippy and formatting passed |
| Svelte | Formatting and production build passed. Type checking reported no errors or warnings |
| Browser catalog | Created, edited and deleted synthetic hosts, filtered the catalog and imported JSON. Checked token removal, missing authorization, disabled integrations, phone layout and no external asset requests |
| Terminal | Two system OpenSSH clients sent their SSH identification strings to a temporary loopback listener. Resized the split view to 390 pixels and back, verified the rendered grids fitted both widths, then disconnected and checked that both sockets closed |
| Termix migration | Ran the [documented sample](TERMIX-IMPORT.md#try-it-without-real-hosts) through the standalone CLI. Preview left zero hosts, apply persisted one and the next preview flagged a duplicate |
| Encrypted sync | Simulated two devices with separate SQLite databases and a mock remote. Tested encryption, deletion, conflicting edits, stale state, a changed remote revision and refusing a public repository |
| AI | Checked the outgoing request and response parsing with synthetic inputs. Verified that the request body included only the explicit message and model options |

The release binary ran from outside the checkout with embedded web assets. It measured 15,470,736 bytes. The operating system's SSH client and the browser are separate programs.

### Preliminary performance measurements

| Synthetic hosts | Rust process start to full host-list response | Rust process RSS after response | Warm browser navigation to rendered list |
| ---: | ---: | ---: | ---: |
| 0 | 5.0 ms | 9.7 MiB | Unmeasured |
| 100 | 5.6 ms | 10.0 MiB | 79 ms |
| 1,000 | 10.1 ms | 11.5 MiB | 230 ms |

The Rust measurements are medians of five warm process launches after one warm-up per size. Each run opened an existing SQLite file in a temporary memory-backed directory and returned the full authenticated host list on loopback. RSS was read from the process status about 120 ms after that response. The browser measurements are medians of three navigations after a warm-up in a running headless Chrome process at 1440 × 900. Measurement ended one animation frame after all expected rows appeared. A unique host search was checked at each size.

These earlier samples exclude browser startup and memory, authentication to a real SSH host, active terminal traffic, AI inference and network sync. The [M0 baseline task](ROADMAP.md#m0--foundation-and-feasibility) tracks the remaining platform measurements.
