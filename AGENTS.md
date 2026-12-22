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

- Keep the engine usable independently of Tauri, browser APIs and credentials. Keep network listeners in the runtime.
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
CHROME_PATH=/usr/bin/google-chrome npm --prefix apps/web run test:terminal
```

Set `CHROME_PATH` to a local Chromium-compatible browser as needed. The terminal check also needs an installed OpenSSH client. It listens on an ephemeral loopback port, checks the SSH identification string and disconnects before authentication. For a release candidate, copy the release executable outside the checkout and set `RS_TERMIX_BINARY` to its absolute path when running both browser checks. Record platform, checks run, failures and any unverified integrations. Update the README and task status together with user-facing behavior.
