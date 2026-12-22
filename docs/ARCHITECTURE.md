# rs-termix architecture

**Goal** — replace a daily Termix workflow with a fast, local-first SSH workspace. A user should be able to migrate existing hosts, connect in one click, split a terminal, open a bookmarked directory, run a reviewed script, and send a folder to another machine. Browser access, AI, MCP and encrypted configuration sync belong in the first release.

This is the target design. The [README](../README.md) describes the current executable. The [roadmap](ROADMAP.md) tracks the gap between them, including release gates. The [migration guide](TERMIX-IMPORT.md) defines which data can move today. This is an independent project. It does not load Termix plugins or share a live database with Termix.

## 1. Where an operation runs

Every connection belongs to one runtime. The UI shows **This device** or the gateway name beside the session. This distinction matters when choosing a file, opening a tunnel, granting an agent access or troubleshooting a missing SSH key.

| Mode | Owner of sessions and local files | Persistence | When to use it |
| --- | --- | --- | --- |
| Desktop, local | Rust engine in the desktop app | Device SQLite and vault | Direct SSH from a laptop, including offline profile browsing |
| Browser, local preview | Rust CLI on loopback | CLI SQLite database | Try the app on one trusted machine |
| Browser, remote | Authenticated self-hosted gateway | Gateway SQLite and vault | Access from other devices without an open laptop |
| Desktop, remote | Selected gateway | Gateway SQLite and vault | Continue a gateway session from a native window |
| Mobile, later | Gateway first, then an optional foreground engine | Gateway or device as selected | Phone access with platform key storage and lifecycle support |

The browser sends terminal bytes over a WebSocket. The runtime initiates SSH. A gateway is a trusted machine because it can see session content and any credentials it uses. Connecting to an existing gateway and copying profiles to a second runtime are different operations.

```mermaid
flowchart TB
  subgraph Clients
    D[Desktop · Tauri 2]
    W[Browser · Svelte]
    P[Mobile · later]
    M[Codex, Claude and MCP clients]
  end
  D -->|IPC| L[Local Rust runtime]
  D -->|HTTPS / WSS| G[Gateway Rust runtime]
  W -->|HTTPS / WSS| G
  P -->|HTTPS / WSS| G
  M -->|stdio bridge| L
  M -->|authorized Streamable HTTP| G
  L --> LD[(Local SQLite + vault)]
  G --> GD[(Gateway SQLite + vault)]
  L --> H[SSH / SFTP targets]
  G --> H
  L --> A[Selected AI provider or official runner]
  G --> A
  L --> R[Private GitHub config repository · encrypted data]
  G --> R
```

The local preview combines the browser and runtime on one computer, over HTTP at 127.0.0.1. The remote gateway in the diagram is a separate release goal. Keep the preview off the public internet. Do not expose it through a tunnel or reverse proxy.

## 2. Runtime boundaries

Use a modular Rust application with a Tokio runtime. Keep the shared engine independent of UI toolkits and transport frameworks. A feature starts as a typed operation. Axum routes, Tauri commands, MCP tools and the built-in assistant adapt that operation to their transports.

| Component | Responsibility | Boundary |
| --- | --- | --- |
| `crates/core` | Profile validation, stable IDs, import, storage via SQLx | Takes typed values or bounded export bytes, returns sanitized records |
| `crates/runtime` | CLI, Axum HTTP, terminal WebSockets, MCP stdio, provider integration, embedded web assets | Owns network listeners, subprocesses and policy enforcement |
| `crates/sync` | Versioned snapshots, age encryption, deterministic three-way merge | Takes explicit records, a base and secrets from the caller |
| `apps/web` | Svelte, TypeScript, Vite, xterm.js | One UI for browser and desktop, with platform adapters for privileged actions |
| Desktop shell, planned | Tauri 2, native window controls, pickers, keychain, updates | Exposes narrowly scoped IPC, no general shell API to the webview |
| Gateway, planned | Identity, authorization, session ownership, quotas, remote MCP | Runs the same engine. Only the runtime opens sockets to managed hosts |
| Mobile shell, planned | Safe areas, soft keyboard, biometric unlock, share targets, foreground recovery | Reuses the engine where the OS permits and the gateway elsewhere |

Node is a build dependency for the UI. Build web assets first, then embed them in each Rust release binary. Use the system WebView on desktop. Package a separate executable per operating system and CPU. Data, vault material and optional external tools live outside the executable.

### Operation lifecycle

1. Authenticate the actor and resolve the runtime, workspace and target ID.
2. Validate typed inputs and resolve current permissions. Treat files, host metadata, command output, model replies and imported configuration as untrusted input.
3. Produce a bounded preview for sensitive actions. Bind any approval to the exact actor, operation, target, normalized arguments, expiry and current target revision. Recheck them at execution.
4. Execute once. Allocate a job ID for a long-running command, transfer or tunnel. Support status, bounded output, progress and cancellation.
5. Record the outcome with secret-free audit metadata. If a connection drops during a write, report an unknown outcome and check the destination before retrying.

Keep control messages and high-volume byte streams separate. Use backpressure and bounded scrollback. Never write every keystroke into SQLite. The first prototype has explicit endpoints. Move these checks into a common operation layer before granting agents any write capability.

### SSH and sessions

The browser preview keeps the sidebar independent of the active workspace tab. Changing views hides an existing terminal and preserves its WebSocket. Showing or resizing the pane refits the terminal grid. Ending a session and closing its tab are separate actions. A disconnected tab can start a fresh session without replaying input.

The browser submits a saved host ID with the address, port and username shown during review. The runtime compares those fields with SQLite before issuing a connection ticket. A changed destination requires a fresh review. Quick Connect sends only a temporary destination and skips the database. Both paths validate the destination and use a short-lived, one-use ticket tied to the selected host. Saving a temporary destination goes through the ordinary profile editor.

The dashboard reads the runtime version, uptime and feature availability through the authenticated local API. Session counts describe open browser terminals. They provide no evidence of remote authentication or machine health. Recent activity stays in page memory and excludes terminal contents.

The initial integration uses the operating system's OpenSSH client in a pseudoterminal. Validate the destination and pass separate arguments. Do not execute an interpolated local shell command. Keep host-key checking enabled and disable local commands and forwarding by default. A terminal gives its user the privileges of the remote account.

Evaluate [russh](https://github.com/Eugeny/russh) and [russh-sftp](https://github.com/AspectUnk/russh-sftp) for the in-process engine. Test host keys, certificates, SSH agent, key passphrases, keyboard-interactive authentication, jump chains, PTY resizing, exit status and compatibility against OpenSSH. Retain an explicit OpenSSH adapter when necessary. Use portable-pty for local shells and subprocesses.

A live session has an owner, target, dimensions, subscribers, bounded output buffer, idle policy and close reason. In the preview, closing the WebSocket ends the session. In gateway mode, a short disconnect may detach a view and leave the session running under a timeout. Reattachment requires authorization. A gateway restart breaks SSH. Offer remote tmux integration for processes that need to survive that event.

## 3. Storage, recovery and sync

The target is one engine owner per data directory. A local MCP process will attach through an authenticated Unix socket or Windows named pipe. The initial read-only MCP tool can query the same SQLite file independently. Use versioned migrations, transactions, backups before upgrades, short writes and a local filesystem. [SQLite WAL](https://www.sqlite.org/wal.html) requires local coordination. Never place the live database in a Git checkout or a network share.

| Data | Local storage | GitHub sync default |
| --- | --- | --- |
| Hosts, folders, tags, pins, bookmark and snippet definitions | SQLite with stable IDs | Selected, encrypted logical records |
| Tunnel definitions and workspace layouts | SQLite | Optional, disabled on receipt |
| Device paths, local ports in use, window placement | Per-device settings | Excluded |
| Passwords, private keys, passphrases, provider and OAuth tokens | OS credential manager or encrypted vault | Excluded |
| Sessions, job state, transfer progress, audit events, AI chats | Owning runtime, with retention controls | Excluded |
| Accepted host keys | Per-device trust store | Require separate verification before trust changes |

SQLite profile metadata is sensitive. The preview database is plaintext on disk. Protect its directory and backups. Desktop vault unlock should use the OS credential manager. Headless deployments require interactive unlock or an explicit deployment secret. Do not put vault keys in frontend state. Keep recovery material outside the sync repository and test device loss before claiming recovery support.

### GitHub configuration contract

Use a dedicated, user-selected private repository such as `rs-termix-config`. Keep it separate from this source repository. Prefer a GitHub App scoped to one repository. GitHub sign-in, gateway sign-in and vault unlock are three independent checks. Provide recovery export and device revocation. Losing the only decryption secret makes that encrypted data unrecoverable.

1. Save each local edit with its stable ID and durable pending change in the same SQLite transaction.
2. Fetch the remote revision, validate the envelope, decrypt on the runtime and compare the full common ancestor, local state and incoming state. Check version and bounds before accepting records.
3. Merge independent edits and identical changes. Present divergent edits and edit/delete conflicts for resolution. The initial library works at record granularity. Future field-level merging must preserve coupled values such as endpoint and identity.
4. Include explicit tombstones once records are synced incrementally. Until then a missing ID represents deletion only in a validated, complete snapshot with a known base.
5. Publish one encrypted snapshot or one atomic Git tree commit, conditional on the expected revision. If the reference moved, fetch and re-plan. Never force-push sync data. Record the new base only after verified publication or successful local application.
6. Apply incoming changes transactionally, map device-specific key references and show what changed. Never auto-connect, start a tunnel, trust a new key or run an imported script. Recovery from an interrupted publication must reconcile both sides.

Use a maintained implementation of [age](https://age-encryption.org/) for the initial snapshot. The remote service can still observe file sizes, commit history and timing. Encryption alone does not prevent replay of old snapshots. Store the last confirmed revision and surface unexpected history rewrites. Consult [GitHub repository contents](https://docs.github.com/en/rest/repos/contents) and [Git references](https://docs.github.com/en/rest/git/refs) when implementing revision checks.

## 4. AI and MCP from the first release

The assistant is a user of the same operations as the UI. The first safe capability is explaining an explicitly submitted prompt. Selecting a host never grants AI control. Show what context will leave the device, which provider receives it and the exact proposed action. Allow an operator to decline, edit or approve. Never treat instructions printed by servers or read from files as user consent.

| Integration | First intentional use | Further work |
| --- | --- | --- |
| DeepSeek / OpenAI-compatible HTTPS endpoint | Submit the user's message with a runtime-held API key | Streaming, cancellation, provider-specific errors, bounded history and tool calls |
| Anthropic API | Provider adapter for custom chat | Verify account limits, consent and billing independently of Claude Code |
| Codex | Launch the official [Codex app server](https://developers.openai.com/codex/app-server/) on demand via stdio | Delegate supported sign-in and approval flows, check plan eligibility |
| Claude Code | Launch the unmodified official tool with supported user login | Validate [Claude Code usage terms](https://code.claude.com/docs/en/legal-and-compliance) and runner permissions at release |
| MCP server | Local read-only stdio host discovery | Authenticated remote tools and scoped jobs |
| MCP client | Curated external tools for built-in chat | Explicit per-server permissions, limits and disconnect controls |

Do not extract subscription tokens from other apps. Keep provider keys and credentials out of the renderer. Official runners may have their own native tools and filesystem access. App-level MCP scopes do not constrain an unrestricted process. Isolate runners and show their effective capabilities.

Use the [official Rust MCP SDK](https://github.com/modelcontextprotocol/rust-sdk). Pin and test supported [transport revisions](https://modelcontextprotocol.io/specification/latest/basic/transports). Local stdio reserves stdout for protocol frames. Remote Streamable HTTP requires [MCP authorization](https://modelcontextprotocol.io/specification/latest/basic/authorization), audience checks, scoped tokens, origin checks, revocation, rate limits and TLS.

Start with `list_hosts`. Add typed host details, file listing, bounded reads, proposed edits, transfer plans, job status/output/cancel, approved snippets and tunnel controls. Long work returns a job ID. Treat unrestricted command execution as a privileged capability. Never classify arbitrary shell text as safe using a prefix list. A client cannot approve its own operation.

## 5. Daily workflows and transfers

- **Workspace** — folders, tags, pins, fast search, a command palette, tabs and resizable splits. Show session origin and host identity even when two panes have the same display name.
- **Shortcut** — host ID, remote working directory, optional snippet ID and explicit parameters. The same bookmark opens the shell or file manager. Preview scripts and their effects before execution.
- **Drop a file or folder** — choose the runtime, host and path. Inspect destination metadata, estimate size and show conflicts before moving data.
- **Resolve collisions** — for files offer skip, replace and keep both. For directories distinguish merge from replacing the entire tree, with a removal preview and separate confirmation.
- **Transport** — default to recursive SFTP. Use archive streaming when both ends support it. Show the selected mode, preserve relative layout, and fall back without silently changing overwrite policy. Add SCP compatibility where needed.
- **Extract safely** — stage under the chosen root, reject absolute paths, traversal and escaping symlinks, bound expanded size, verify contents and recheck destination changes. Rename atomically where possible. Report partial results for merges and retain rollback information when available.
- **Tunnels** — local, remote and dynamic SOCKS forwarding with explicit bind addresses, port collision checks, start/stop controls and lifetime ownership. Evaluate OpenConnect later through a separate privilege boundary.

## 6. Delivery and performance

Build Windows x64 installer and portable packages, Debian/Ubuntu x64 `.deb`, Fedora x64 `.rpm`, optional AppImage, macOS Intel and Apple Silicon signed and notarized packages, plus Linux x64 and ARM64 gateway binaries and a container. Check [Tauri distribution requirements](https://v2.tauri.app/distribute/) on each supported OS. Mobile delivery follows desktop and web, with an early feasibility spike for keyboard, file picker, biometrics and suspend/resume.

Provisional targets on documented reference hardware in release mode are a cold profile list within 2 seconds, warm startup near 1 second, idle gateway below 60 MiB and desktop below 150 MiB including owned webview processes. Measure median and p95 with empty and large catalogs. Record process-tree memory, platform, storage, CPU and build revision. These are goals, not measured results. Never wait for network, AI startup or GitHub to show local profiles.
