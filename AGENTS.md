# Codex guide for rs-termix

## Start with a user workflow

Read [README.md](README.md), [the architecture](docs/ARCHITECTURE.md) and [the task list](docs/ROADMAP.md). Use the smallest unfinished task that advances the requested workflow. Refer to the milestone ID in the handoff. The checklist tracks implementation and verified behavior, not aspirations.

For the initial four-worker rollout, Astra coordinates contracts, integration, review and release. Sol 6.1 Medium workers own the following areas when parallel work is requested.

| Area | Files | Deliverable |
| --- | --- | --- |
| Profiles and migration | `crates/core` | Validated storage, migrations, synthetic Termix fixtures and import reports |
| Runtime and transports | `crates/runtime` | CLI, embedded assets, HTTP, terminal sessions, MCP, AI and transport tests |
| Workspace UI | `apps/web` | Accessible desktop and touch interactions, responsive splits and browser tests |
| Synchronization | `crates/sync` | Logical records, encryption, merge behavior and recovery cases |

Agree on shared types and endpoints before parallel edits. Assign one owner for workspace manifests, lockfiles and CI. Keep each worker's edits inside its agreed area. Coordinate any ownership transfer before editing a shared file. The integrator reviews the diff, reconciles docs and runs the full checks below.

## Engineering boundaries

- Keep the engine usable independently of Slint, browser APIs and credentials. Keep network listeners in the runtime. The default desktop entry point starts no web server.
- Use synthetic hosts and throwaway SQLite files for tests. Do not read real SSH keys, import a personal Termix database or target a real host in CI.
- Treat exports and remote content as untrusted. Use explicit allowed fields, strict validation and bounded input. Never echo unrecognized JSON, authorization headers, keys or terminal input into errors.
- Preserve host-key verification. An unknown key needs an explicit user decision. A changed key is refused until the user removes the old one deliberately. Never trust a key or switch SSH engines automatically.
- The built-in engine (`crates/runtime/src/ssh`) is the default for terminal, files, tunnels and Docker, with system OpenSSH as a selectable fallback. Keep russh types inside that module. Test changes to both engines.
- Remember SSH passwords and passphrases only on opt-in, in the OS keyring. Secrets, host keys and engine preferences stay device-local and out of sync, AI, MCP, errors and logs.
- Saved hosts connect in one click. Keep review for first use, a changed endpoint, a changed host key and destructive actions. Automatic reconnects never prompt.
- One `desktop` or `serve` runtime owns a database (`crates/runtime/src/instance.rs`). Take the lock before opening the store.
- VPN questions use the SSH prompt broker. Silent attempts and reconnects never ask or raise a system dialog. Never pass `--no-external-auth` to OpenConnect, and always give it a dead `--external-browser`.
- VPN pins stay on the device, and VPN keys and certificates are sealed with the device key. Neither syncs. Secrets never go into process arguments or inline into a NetworkManager connection.
- Tests never touch a real NetworkManager, keyring, route or DNS setting. Use fakes, a private D-Bus or the lab's containers.
- Keep the preview on loopback and terminal access opt-in. An agent tool that adds a side effect needs a scoped operation and independent approval.
- Keep actual configuration in its own private repository. A sync change must demonstrate no lost updates, no publication on conflict and no writes during preview.
- Test against temporary directories and mock providers by default. Keep generated assets, databases, recordings, screenshots containing user data and private exports out of Git.

## Verification from the repository root

Build web assets first. The Rust build embeds the contents of `apps/web/dist`.

```sh
npm --prefix apps/web ci
npm --prefix apps/web run format:check
npm --prefix apps/web run check
npm --prefix apps/web run build
python3 -B scripts/tokens.py --check
npm --prefix apps/web run check:bundle
cargo fmt --all --check
cargo test --locked --workspace
cargo clippy --locked --workspace --all-targets -- -D warnings
cargo build --locked -p rs-termix
python3 -B scripts/test-ssh-engine.py target/debug/rs-termix
CHROME_PATH=/usr/bin/google-chrome npm --prefix apps/web run test:kit
CHROME_PATH=/usr/bin/google-chrome npm --prefix apps/web run test:smoke
CHROME_PATH=/usr/bin/google-chrome npm --prefix apps/web run test:hosts
CHROME_PATH=/usr/bin/google-chrome npm --prefix apps/web run test:import
CHROME_PATH=/usr/bin/google-chrome npm --prefix apps/web run test:dashboard
CHROME_PATH=/usr/bin/google-chrome npm --prefix apps/web run test:workspace
CHROME_PATH=/usr/bin/google-chrome npm --prefix apps/web run test:identity
CHROME_PATH=/usr/bin/google-chrome npm --prefix apps/web run test:terminal
CHROME_PATH=/usr/bin/google-chrome npm --prefix apps/web run test:ssh
CHROME_PATH=/usr/bin/google-chrome npm --prefix apps/web run test:files
CHROME_PATH=/usr/bin/google-chrome npm --prefix apps/web run test:scripts
CHROME_PATH=/usr/bin/google-chrome npm --prefix apps/web run test:network
CHROME_PATH=/usr/bin/google-chrome npm --prefix apps/web run test:vpn
CHROME_PATH=/usr/bin/google-chrome npm --prefix apps/web run test:docker
CHROME_PATH=/usr/bin/google-chrome npm --prefix apps/web run test:projects
CHROME_PATH=/usr/bin/google-chrome npm --prefix apps/web run test:account
CHROME_PATH=/usr/bin/google-chrome npm --prefix apps/web run test:account-live
CHROME_PATH=/usr/bin/google-chrome npm --prefix apps/web run test:ai
python3 -B -m unittest discover -s packaging -p 'test_*.py'
```

Set `CHROME_PATH` to a local Chromium-compatible browser. The terminal smoke test checks system OpenSSH against a loopback fixture that disconnects before authentication, then checks the built-in engine's routes and runs `tests/ssh.mjs` (also `test:ssh`), which uses a mock API for prompts, Save & Connect and changed keys. Set `RS_TERMIX_BINARY` to a standalone copy of the release executable for the catalog and terminal tests. The file, script and Docker browser suites use mock transports, the dashboard suite mocks `/api/stats`, and `test:kit` and `test:ssh` serve the UI through Vite and need no binary. For the embedded script UI with authenticated OpenSSH, use `scripts/test-loopback.py BINARY --browser` with the isolated test environment described in verification.

The Rust tests read these variables:

- `RS_TERMIX_SFTP_SERVER`: path of OpenSSH's `sftp-server` for the SFTP tests against the real server. Unset, they look in `/usr/lib/openssh/sftp-server` (Debian, Ubuntu), `/usr/libexec/openssh/sftp-server` (Fedora) and `/usr/lib/ssh/sftp-server`. With none found they print `skipped: no sftp-server is installed` and pass. A set path that cannot be started fails them.
- `RS_TERMIX_TEST_SHOTS`: a folder for images painted by the desktop window and UI kit tests. Unset, no images are written.
- `RS_TERMIX_TEST_SHELLS`: more shells, as paths separated by colons, for the tests of the Docker job guard script. Unset, they use `/bin/sh`, bash and dash where installed.
- `UPDATE_GOLDEN` rewrites the golden files of `crates/term`, and `PIXELS_OUT` names a folder for its pixel images. `TERM_SPEED_FACTOR` relaxes the limits of the ignored speed and memory tests, and `TERM_EXTRAS_ONLY` picks cases of one memory test.
- Ignored tests need their own setting and fail without it: `RS_TERMIX_TEST_OPENSSH` (`PORT USER PASSWORD KEYFILE` of a disposable OpenSSH server), `RS_TERMIX_TEST_VPN_CLIENT` (`scripts/test-vpn-client.rs` built as a program) and `RS_TERMIX_LIVE_TEST_REPO` (see [verification](docs/VERIFICATION.md#live-encrypted-sync-without-github-cli)).

Some other tests also skip with a message when `dbus-daemon` or `openssl` is missing or they do not run as root.

`scripts/verify-env/run.sh BINARY -- COMMAND` runs a test in a disposable Debian bookworm container with the checkout read-only and no network beyond loopback; build BINARY for bookworm. It needs podman or docker and exits 77 without either. The loopback scripts (`test-loopback.py`, `test-identity.py`, `test-network.py`, `test-docker.py`, `test-compose-ssh.py`, `test-volume-ssh.py`) and `test-ai.py` take `--ssh-engine builtin|system`; run both for SSH changes. [Verification](docs/VERIFICATION.md#reproduce-the-checked-in-linux-tests) has the commands.

For VPN changes, run `python3 -B scripts/test-vpn.py target/debug/rs-termix` (simulated NetworkManager on a private bus) and `python3 -B scripts/test-vpn-lab.py target/debug/rs-termix --client bookworm` and `--client trixie` (real tunnels in rootless podman, needs `/dev/net/tun`; `--case NAME` runs one). Also lint platform code with `cargo clippy --locked -p rs-termix --target x86_64-pc-windows-gnu --all-targets -- -D warnings` and the same for `aarch64-apple-darwin`, which needs stand-in C tools on Linux and links nothing.

`scripts/test-ssh-engine.py` drives the built-in engine against a real OpenSSH server in a container. It needs podman or docker (`RS_TERMIX_CONTAINER` chooses), builds and removes its own image, and exits 77 when neither is installed. It uses generated accounts and keys and a temporary home and database. It does not cover the SSH agent; the Rust engine tests in `crates/runtime/src/ssh/tests.rs` cover it against an embedded server.

Use `python -B scripts/test-identity.py BINARY` on Linux for synthetic per-host Ed25519 and RSA PEM checks. Run `scripts/test-native-ssh.py BINARY OUTPUT --paste-key` with tkinter on a private Xvfb display to add a host, paste a synthetic key and reopen the saved profile. Use a separate output directory for `--repair` (import a rejected test identity, replace it and retry). `--workspace` is not updated for the 0.4.0 window and exits 77 (skipped). The default mode verifies the launch-time identity override.

For Projects, run `python -B scripts/test-projects.py BINARY` in the isolated Linux test environment with Terraform and ansible-playbook on PATH. Run `npm --prefix apps/web run test:projects-live` with the same tool PATH, Chrome and `RS_TERMIX_BINARY` set to a build that embeds the current UI. Keep the real CLI fixtures limited to built-in local Terraform resources and a temporary localhost Ansible inventory. Never execute downloaded projects in CI.

Follow [verification](docs/VERIFICATION.md) for authenticated SSH, native panes, SFTP and the other loopback checks. In the same isolated environment run `python -B scripts/test-network.py BINARY --browser` for SSH forwarding and `python -B scripts/test-docker.py BINARY` for a synthetic local and SSH Docker CLI. Also run `python -B scripts/test-compose-ssh.py BINARY` and `python -B scripts/test-volume-ssh.py BINARY` for updates, health checks and recovery. The real engine fixtures in `scripts/test-docker-engine.py`, `scripts/test-docker-volumes.py` and `scripts/test-docker-compose.py` use disposable GitHub-hosted runners. Use only a fresh, private Xvfb display for the native UI tests. Run `cargo check --locked -p rs-termix --no-default-features` after changes to shared services. Record platform, failures and unverified integrations. Update README and task status together with user-facing behavior.
