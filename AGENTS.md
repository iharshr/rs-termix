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
- Preserve host-key verification. Keep the preview on loopback and terminal access opt-in. An agent tool that adds a side effect needs a scoped operation and independent approval.
- Keep actual configuration in its own private repository. A sync change must demonstrate no lost updates, no publication on conflict and no writes during preview.
- Test against temporary directories and mock providers by default. Keep generated assets, databases, recordings, screenshots containing user data and private exports out of Git.

## Verification from the repository root

Build web assets first. The Rust build embeds the contents of `apps/web/dist`.

```sh
npm --prefix apps/web ci
npm --prefix apps/web run format:check
npm --prefix apps/web run check
npm --prefix apps/web run build
cargo fmt --all --check
cargo test --locked --workspace
cargo clippy --locked --workspace --all-targets -- -D warnings
cargo build --locked -p rs-termix
CHROME_PATH=/usr/bin/google-chrome npm --prefix apps/web run test:smoke
CHROME_PATH=/usr/bin/google-chrome npm --prefix apps/web run test:workspace
CHROME_PATH=/usr/bin/google-chrome npm --prefix apps/web run test:identity
CHROME_PATH=/usr/bin/google-chrome npm --prefix apps/web run test:terminal
CHROME_PATH=/usr/bin/google-chrome npm --prefix apps/web run test:files
CHROME_PATH=/usr/bin/google-chrome npm --prefix apps/web run test:scripts
CHROME_PATH=/usr/bin/google-chrome npm --prefix apps/web run test:network
CHROME_PATH=/usr/bin/google-chrome npm --prefix apps/web run test:docker
CHROME_PATH=/usr/bin/google-chrome npm --prefix apps/web run test:projects
CHROME_PATH=/usr/bin/google-chrome npm --prefix apps/web run test:account
CHROME_PATH=/usr/bin/google-chrome npm --prefix apps/web run test:account-live
CHROME_PATH=/usr/bin/google-chrome npm --prefix apps/web run test:ai
python3 -B -m unittest discover -s packaging -p 'test_*.py'
```

Set `CHROME_PATH` to a local Chromium-compatible browser. The terminal smoke test uses a system OpenSSH client and a loopback fixture that disconnects before authentication. Set `RS_TERMIX_BINARY` to a standalone copy of the release executable for the catalog and terminal tests. The file and script browser suites use mock transports. For the embedded script UI with authenticated OpenSSH, use `scripts/test-loopback.py BINARY --browser` with the isolated test environment described in verification.

Use `python -B scripts/test-identity.py BINARY` on Linux for synthetic per-host Ed25519 and RSA PEM checks. Run `scripts/test-native-ssh.py BINARY OUTPUT --paste-key` with tkinter on a private Xvfb display to add a host, paste a synthetic key and reopen the saved profile. Use separate output directories for `--workspace` (four authenticated PTYs, tab drag, startup opt-in and opt-out, offline restore, one explicit reconnect and two-host drafts) and `--repair` (import a rejected test identity, replace it and retry). The default mode verifies the launch-time identity override.

For Projects, run `python -B scripts/test-projects.py BINARY` in the isolated Linux test environment with Terraform and ansible-playbook on PATH. Run `npm --prefix apps/web run test:projects-live` with the same tool PATH, Chrome and `RS_TERMIX_BINARY` set to a build that embeds the current UI. Keep the real CLI fixtures limited to built-in local Terraform resources and a temporary localhost Ansible inventory. Never execute downloaded projects in CI.

Follow [verification](docs/VERIFICATION.md) for authenticated SSH, native panes, SFTP and performance probes. In the same isolated environment run `python -B scripts/test-network.py BINARY --browser` for SSH forwarding and `python -B scripts/test-docker.py BINARY` for a synthetic local and SSH Docker CLI. Also run `python -B scripts/test-compose-ssh.py BINARY` and `python -B scripts/test-volume-ssh.py BINARY` for updates, health checks and recovery. The real engine fixtures in `scripts/test-docker-engine.py`, `scripts/test-docker-volumes.py` and `scripts/test-docker-compose.py` use disposable GitHub-hosted runners. Use only a fresh, private Xvfb display for the native UI tests. Run `cargo check --locked -p rs-termix --no-default-features` after changes to shared services. Record platform, failures and unverified integrations. Update README and task status together with user-facing behavior.
