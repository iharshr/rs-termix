# rs-termix architecture

**Goal** — replace a daily Termix workflow with a fast, local-first SSH workspace. A user should be able to migrate existing hosts, connect in one click, split a terminal, open a bookmarked directory, run a reviewed script, and send a folder to another machine. Browser access, AI, MCP and encrypted configuration sync belong in the first release.

This is a map of version 0.4.0: what is where, and which rule each boundary protects. Parts that are not built are marked **planned**. The [README](../README.md) describes the executable. The [roadmap](ROADMAP.md) tracks what is left, including release gates. The [migration guide](TERMIX-IMPORT.md) defines which data can move today. This is an independent project. It does not load Termix plugins or share a live database with Termix.

## 1. Where an operation runs

Every connection belongs to one runtime.

| Mode | Owner of sessions and local files | Persistence | When to use it |
| --- | --- | --- | --- |
| Desktop, local | Rust engine in the desktop app | Device SQLite | Direct SSH from a laptop, including offline profile browsing |
| Browser, local preview | Rust CLI on loopback | CLI SQLite database | Try the app on one trusted machine |
| Browser, remote (**planned**) | Authenticated self-hosted gateway | Gateway SQLite and vault | Access from other devices without an open laptop |
| Desktop, remote (**planned**) | Selected gateway | Gateway SQLite and vault | Continue a gateway session from a native window |
| Mobile (**planned**) | Gateway first, then an optional foreground engine | Gateway or device | Phone access with platform key storage |

The runtime initiates SSH. The browser exchanges terminal bytes with it over a WebSocket. A gateway will be a trusted machine, because it can see session content and any credentials it uses.

```mermaid
flowchart TB
  D[Desktop · Slint] -->|In-process calls| R[Rust runtime]
  W[Browser · Svelte] -->|HTTP and WebSocket on 127.0.0.1| R
  M[MCP clients] -->|stdio| R
  R --> DB[(SQLite)]
  R --> K[OS keyring and device key]
  R --> H[SSH, SFTP, FTP and VPN targets]
  R --> A[Selected AI provider or official runner]
  R --> G[Private GitHub repository · encrypted data]
```

The local preview serves HTTP at 127.0.0.1 and checks the exact `Host`, `Origin` and a bearer token from the printed URL. Keep it off the public internet. Do not expose it through a tunnel or reverse proxy.

## 2. Runtime boundaries

One Rust application on a Tokio runtime. The shared services stay independent of UI toolkits: Slint callbacks and Axum routes call the same managers.

| Component | Responsibility | Boundary |
| --- | --- | --- |
| `crates/core` | Profile validation, stable IDs, import, SQLite storage and migrations | Takes typed values or bounded export bytes, returns sanitized records |
| `crates/runtime` | CLI, HTTP, SSH engine, files, Docker, stats, projects, network and VPN, scripts, AI, MCP, account, embedded web assets | Owns network listeners, subprocesses and policy |
| `crates/sync` | Versioned snapshots, age encryption, three-way merge | No network, file or keyring access. Callers supply bytes and the common ancestor |
| `crates/term` | Terminal emulation, limits, selection, search, links and drawing for the desktop | Knows neither Slint nor SSH. Types of its dependencies are not public |
| `crates/ui-kit-tests` | Gallery and display-free tests of the desktop component kit | The product does not depend on it |
| `apps/web` | Svelte 5, TypeScript, Vite, xterm.js | Browser rendering and authenticated requests |
| `crates/runtime/src/desktop` and `crates/runtime/ui` | Slint window, software rendering, native pickers | UI state stays on the main thread. Workers do storage and network work. No HTTP listener |
| Gateway, **planned** | Identity, authorization, session ownership, quotas, remote MCP | Runs the same engine |

The Svelte assets are built with Node, compressed and embedded in the executable. A request inflates only the asset it asks for. Node and a webview are not needed at runtime. Running the executable without arguments starts the desktop. The `--no-default-features` build omits the desktop dependencies. Each browser feature needs its own launch flag: `serve --enable-terminal` (terminals, files, stats, script runs and tunnels), `--enable-vpn`, `--enable-docker`, `--enable-projects`, `--enable-sync` and `--enable-ai-runners`.

The desktop loads the SQLite catalog before it opens the window. Neither network access nor AI setup is on the startup path.

### Look and shell

Both front ends share one set of design tokens (`design/tokens.json`), written by `scripts/tokens.py` into `apps/web/src/lib/tokens.css` and `crates/runtime/ui/tokens.slint`. Do not edit the generated files.

| Part | Web | Desktop |
| --- | --- | --- |
| Components | `apps/web/src/lib` | `crates/runtime/ui/kit` |
| Shell: rail, tab strip, panes, status bar, command palette | `apps/web/src/shell`, shared state in `apps/web/src/state` | `crates/runtime/ui/shell.slint`, `areas.slint`, `command_palette.slint` |
| Keyboard table | `apps/web/src/shell/keyboard.ts` | `crates/runtime/src/desktop/keys.rs` |

### Terminals

The browser uses xterm.js. The desktop terminal is `crates/runtime/src/desktop/term` around `crates/term`: a worker owns each terminal, and the window shows frames it draws. Everything a server sends is untrusted. The limits on memory, replies and effects are in `crates/term/src/guard.rs`. Titles, replies and terminal bytes are never logged. Both front ends connect through `terminal.rs`; the browser goes through `terminal_gateway.rs`.

### Streams

A browser cannot add the bearer token to a WebSocket or a download link. `streams.rs` serves output, statistics, jobs and transfers on `GET /api/stream/{id}`, and downloads on `GET /api/files/download/{ticket}`. Terminals use `GET /api/terminal/{id}`. All three take a ticket that an authorized request got first: single use, short lived and bound to one permission.

### Operation lifecycle

1. Resolve the target and check that the endpoint the user sees still equals the saved host.
2. Validate typed inputs. Treat files, host metadata, command output, model replies and imported configuration as untrusted.
3. For a destructive or remote-changing action, build a bounded review. Its single-use ticket binds the operation, target and exact objects, and expires.
4. Execute once. Long work is a job or transfer with progress, bounded output and cancellation.
5. If a connection drops during a write, report an unknown outcome. Never repeat a write automatically.

Keep control messages and byte streams separate, with bounded buffers and scrollback. Never write keystrokes to SQLite. A shared authorization and audit layer for agents is **planned** (M1.2); add it before granting an agent any write.

### Files

`crates/runtime/src/files` serves both front ends. The browser uses `POST /api/files/v2`, `/api/files/transfers` and `/api/files/stream`.

- **One operation set.** The `Remote` trait in `files/remote.rs` covers SFTP (over a channel of the built-in engine, or the pipes of a system OpenSSH process), FTP and explicit FTPS.
- **FTPS certificates.** `files/tls.rs` accepts the bundled Mozilla roots, then a pin the user accepted for this address and port. A changed certificate is refused. There is no fallback to plain FTP. Plain FTP needs its own acceptance.
- **Transfers.** `files/transfer.rs` queues them, plans uploads, asks about conflicts and streams. Nothing holds a whole file. A new or replaced file is written to a temporary name first where the server allows it. A web folder download is a streamed `.tar`.
- **Delete and recursive permissions** are planned first and run only as reviewed. Items that changed since the review are kept. SFTP and FTP leave a small race between the check and the change.
- **Editor.** `files/text.rs` opens UTF-8 text up to 1 MiB on the web and 256 KiB on the desktop. A save checks the revision that was opened. A draft is never stored or logged.
- **Untrusted names.** `files/tree.rs` holds the rules for names and paths from servers and pages, including what may be written on this computer.

### Server stats

`crates/runtime/src/stats` runs two fixed read-only scripts, needs the built-in engine and serves `POST /api/stats` and the desktop dashboard. Sampling never asks a question. A host is contacted only when another tool holds a connection, **Monitor** is on for it (off by default) or the user asks for its load. The process list reads names, never arguments or environments. Samples stay in memory and reach no log, sync, AI or MCP.

### Docker operations

Slint calls the Rust manager in `crates/runtime/src/docker` directly. The browser uses `POST /api/docker`, `/api/docker/download`, `/api/docker/streams` and `/api/docker/exec`. It covers engines, containers, images, volumes, networks, Compose projects, clean-up, archives, logs, statistics and container shells. Desktop startup launches no Docker process.

- **Engine.** Each target uses what `docker` would use in that account, or a stored choice of a listed context or socket. Endpoints that use SSH are refused, so the Docker CLI cannot bypass host-key review. Podman works for daily actions; archives and the reviewed service update stay Docker only.
- **Endpoint.** The manager checks the saved profile against the submitted endpoint. Arguments are fixed; validated values are quoted. Remote commands run over the pooled connection, or a noninteractive host-key-checked system client.
- **Reviews.** Kill, removal, clean-up, Compose up and down, and the update, rollback and archive actions need a ticket valid for 10 minutes. It binds target, engine and the reviewed objects. `docker system prune` is never used.
- **Jobs.** Changes run as jobs that lock the objects they touch and can be found again after a reload. Cancel and a lost connection stop the step on the server (`docker/guard.rs`), but cannot undo work an engine already accepted. Job state is in memory.
- **Streams.** Log lines are cleaned and bounded, and a slow page skips lines instead of blocking. One `stats` process per engine is shared. A container shell is a terminal session that never reconnects by itself.

The AI draft is built from validated container state fields. Log text, environment variables, identities and inspect output stay out of it. MCP exposes no Docker commands. Docker, Files and Projects turn recognized failures into fixed messages; any quoted child or server text is short and redacted.

### Compose updates and volume archives

The single-service update checks the Compose file path against the selected container, verifies the service hash and file fingerprint, resolves a registry digest and binds those to the review. It saves the running image and revalidates the service before replacing it. A recovery tag keeps the old image on the engine. Replacement uses a generated override on stdin; labels carry the tracked tag, base service hash and previous image ID. Recovery never reads a command from a label. Replacement and recovery defer cancellation. No background agent retries a deployment.

Image and volume archives stream through temporary files with unique names and hard links, so an existing backup is not replaced, and SHA-256 is compared. An isolated helper reads one named volume or extracts an archive into a new one. A volume backup is a file copy, with no database consistency guarantee. See the [Docker guide](DOCKER.md).

### Project sources and tool execution

The [Projects workspace](PROJECTS.md) uses one Rust manager. Slint calls it directly and the browser uses `POST /api/projects`. Git and the project CLIs start only on explicit requests. A GitHub source becomes a shallow local checkout with no automatic publication. SQLite keeps recent local paths, outside profile sync.

- **Editing** is a line projection over the original source, not a rewrite of the document. Saving checks the original revision and a single-use approval for the exact proposed bytes, then renames a synced temporary file. This cannot exclude another writer racing the last step.
- **Trust** is asked once per project path, stored on this device and can be revoked. No tool runs without it.
- **Plan** is one click on a trusted project: init when needed, plan, then show (`projects/preview.rs`). `projects/plan.rs` passes on addresses, actions and attribute names, never values.
- **Apply** and Ansible runs stay behind a review that binds the project, tool, options and a digest of the working tree and environment. A saved plan is usable for 30 minutes and its hash is rechecked. An Ansible run needs a matching check from the last 10 minutes.
- **Runs** are one at a time, with fixed arguments and a controlled environment. Output is redacted, bounded and kept in memory only. Stopping a tool signals its process group on Linux and macOS; elsewhere only the direct child is killed. See [stopping a tool](PROJECTS.md#stopping-a-tool).

The AI handoff only builds an editable draft from fixed terms, counts and status. Projects and files are not exposed to MCP. Remote runners and SSH project folders are **planned**.

### SSH and sessions

**M1.5f and M2.5d · Tabs and panes** — Tab IDs, their order and the set of visible panes (one to four) are independent. A terminal session owns its connection and buffer independently of its pane, so dragging, splitting and opening the assistant leave sessions running. Ending a session and closing its tab are separate actions. A disconnected tab can start a fresh session without replaying input.

**M2.5e and M4.2g · Saved layouts** — The `local_layouts` table holds named arrangements: ordered tabs, visible panes, divider ratios, orientation and assistant visibility. The browser uses `/api/layouts`. A host reference pins the ID, username, address and port; restore skips absent or changed endpoints and never connects. Layouts omit commands, keys, approvals, file queues and chat content. The optional startup copy (`layout_state` on desktop, origin storage in a browser) uses the same restricted shape and stays out of sync.

**M1.3d · Termix import** — The importer links credential records by alias and ID, rejects ambiguous links and accepts supported inline keys. A key is attached only with explicit key import. Preview reports counts; apply encrypts each key for this device inside the import transaction. See [Termix import](TERMIX-IMPORT.md).

**M1.3c · Per-host identities** — The host editor supplies the contents of one private key, a removal request or neither. A local path is never accepted through the host API. The runtime validates the key, then seals it with XChaCha20-Poly1305 and a fresh nonce, authenticated with the host ID, address, username and port. The API returns only `hasPrivateKey`.

`local_ssh_keys` sits outside all sync snapshots. A new destination cannot inherit a key. On Linux the device key is an owner-only file `rs-termix/device/ssh.key` under the XDG configuration directory; macOS and Windows use an OS credential entry. A missing device key requires reattachment. Anyone with both the database and the device key can read the attachments.

Terminals, scripts, files, forwarding and remote Docker resolve the saved destination again for each connection. An explicit `--identity-file` takes precedence. The built-in engine decrypts an attached key into memory only. With system OpenSSH an attached key selects that identity: Linux passes an anonymous file descriptor, macOS and Windows a temporary file, which abnormal termination can leave behind.

The browser submits a saved host ID with the endpoint it shows. The runtime compares it with SQLite when it issues the one-use terminal ticket and again when it consumes it. Quick Connect sends a temporary destination and skips the database. A saved starting directory is opened by a fixed remote command after authentication; no keystrokes are injected.

Saved scripts have their own path. `host_scripts` binds each revision to an ID and destination. A run needs the reviewed revision, destination, inputs and exact preview, which the runtime rebuilds and compares before it starts. Reconnects, splits and tab changes never run a script again.

#### SSH engine

The built-in engine in `crates/runtime/src/ssh` serves terminals, scripts, SFTP, tunnels, Docker and server stats, on desktop and web. russh types stay inside this module. It depends on neither Slint nor Axum, apart from its one HTTP handler. A saved host may instead use the system OpenSSH client, and `--ssh-engine` overrides every host. There is no automatic fallback, which would hide failures and get around a refused key.

- **Connections.** Consumers lease a connection from a pool keyed by saved host and destination, so several tools share one sign-in. A connection holds up to eight session channels, with up to three more connections opened as needed, and closes 60 seconds after its last use. Changed credentials or preferences stop reuse. Stats can borrow a connection that is already open without dialing or keeping it alive. Keepalives drop a silent server after about 45 seconds.
- **Authentication.** A `--identity-file`, else the attached key; a password held in memory or the keyring; the SSH agent; unencrypted default keys in `~/.ssh`; a password prompt; keyboard-interactive. The host's preference narrows the list. An identity file or attached key replaces the agent and default keys.
- **Host keys.** Trust is stored per address and port in `local_host_keys`. First use asks, then redials and accepts only the key shown. A different key, or a new algorithm for a known server, is refused and never offered as a prompt. `~/.ssh/known_hosts` is read only to say whether it agrees. `--known-hosts` replaces the store with that file and allows no prompts.
- **Prompts.** Host key, password, passphrase and keyboard-interactive questions go through one broker with single-use IDs and a two-minute limit. Slint shows them as a dialog. The browser polls `POST /api/ssh`. Server-provided text is stripped of control characters, bounded and rendered as plain text.
- **Secrets.** Remembering is opt-in. The keyring entry is bound to the database path, host, destination and a random device marker. SQLite holds only that reference. Schema version 2 adds the host-key, preference and reference tables, all outside sync snapshots.
- **Reconnect.** Only attempts the user did not start are automatic, and those never prompt. They stop at anything that needs a decision. A terminal gets a new shell and discards offline input. A tunnel keeps its local listener. Writes over SFTP and Docker operations are never repeated.

The system OpenSSH adapter passes separate arguments, keeps host-key checking enabled and disables SSH config files, local commands and forwarding by default. Its prompts appear inside the terminal and its background tools need a key or agent. A terminal gives its user the privileges of the remote account. Optional process-wide identity and known-host files can only be chosen at local launch. No browser profile can supply an executable path or SSH options.

#### Transport decision (M0.7)

**Decision, 2026-12-25.** Use [russh](https://github.com/Eugeny/russh) in process as the default engine and keep system OpenSSH as a per-host fallback. The goal is the same password or key sign-in on Linux, Windows and macOS, one connection shared by all tools, and prompts and errors the application can present, without depending on an installed client.

- **Choices.** russh 0.67.1 is pinned exactly and built with the `ring` backend, because its API changes between minor versions. SHA-1 `ssh-rsa` host keys are not accepted. SFTP uses the project's own v3 client. [russh-sftp](https://github.com/AspectUnk/russh-sftp) is used only by the test server.
- **Tested on Linux x86-64 when the decision was made.** Against Debian's OpenSSH server in a container: first-use trust, password, PAM keyboard-interactive, Ed25519, RSA PEM and passphrase keys, a changed host key, resize and exit status, SFTP, all three forwards, `MaxSessions 1` and recovery after a paused server. Against an embedded russh server: the SSH agent, disconnects, stalled servers and session limits. [Verification](VERIFICATION.md) records later runs.
- **Not tested.** Windows and macOS, including the Windows agent pipe, Pageant and both keyrings. Dropbear, network appliances and older servers. A real desktop keyring.
- **Unsupported.** Jump hosts and ProxyJump, `ssh_config`, FIDO and smart-card keys, OpenSSH certificates, agent and X11 forwarding, GSSAPI, SHA-1 `ssh-rsa` and other legacy algorithms, legacy PEM with AES-256 or encrypted SEC1 keys, PuTTY `.ppk` files, "trust once" and SOCKS4.
- **Costs.** russh adds to the size of the executable. The `rsa` crate has a timing side channel advisory (RUSTSEC-2023-0071) that affects RSA client keys. russh takes passwords as ordinary strings, so its copies are not wiped.

Jump chains and SSH certificates remain to be designed. Local shells and system subprocesses use portable-pty. In the preview, closing the terminal WebSocket ends the session. Detach and reattach belong to the **planned** gateway.

### Logs and diagnostics

The runtime writes a bounded, rotating log and crash reports to `logs/` in the data directory. Only its own records are accepted, and each passes a best-effort redaction filter. `rs-termix diagnostics` and `GET /api/diagnostics` assemble a text report without opening the catalog as a database. Nothing is transmitted.

## 3. Storage, recovery and sync

One `desktop` or `serve` runtime owns a database: `instance.rs` takes a file lock before the store opens. A second desktop only raises the first window. Exclusive ownership of a whole data directory, and a local MCP attaching to the owner, are **planned**. MCP reads the same SQLite file on its own.

The store applies numbered migrations and records the version in `PRAGMA user_version`. An existing database is copied and the copy checked before an upgrade, and pending steps commit together. A newer version is refused without changes. The database runs in WAL mode and read-only opens never migrate. Never place the live database in a Git checkout or a network share.

| Data | Local storage | GitHub sync default |
| --- | --- | --- |
| Hosts, folders, tags, pins and remote directory bookmarks | SQLite with stable host IDs | Encrypted logical records |
| Script definitions | Local SQLite with stable script IDs and local review revisions | Encrypted source and endpoint. Execution inputs remain transient |
| SSH tunnel, OpenVPN and OpenConnect definitions | SQLite | Encrypted definitions. Running jobs, credentials, certificates and device installation state are excluded |
| VPN keys and certificates | SQLite, sealed with the device key | Excluded |
| VPN options and reviews on this device | SQLite | Excluded |
| Remembered VPN password, passphrase and pins | OS keyring, with a device-only lookup reference in SQLite | Excluded, including certificate trust and the reference |
| Workspace preferences | SQLite | Pinned navigation, sidebar visibility and width, split orientation |
| Named layouts | SQLite | Tab order, pinned endpoints, visible panes, split ratios, orientation and assistant visibility |
| Last workspace and startup preference | SQLite on desktop, origin storage in a browser | Excluded |
| Device paths, local ports in use, window placement | Per-device settings | Excluded |
| Remembered SSH passwords and passphrases | OS keyring, with a device-only lookup reference in SQLite | Excluded |
| Attached private keys | SQLite, encrypted with a device key | Excluded |
| Provider and OAuth tokens | OS credential manager or encrypted vault | Excluded |
| SSH authentication and engine preferences | SQLite on this device | Excluded |
| Sessions, job state, transfer progress, AI chats | Memory of the owning runtime | Excluded |
| Accepted host keys | SQLite on this device for the built-in engine, `known_hosts` for system OpenSSH | Excluded. A second device verifies each server itself |
| FTP or FTPS choice per host, accepted plain FTP, certificate pins | SQLite on this device | Excluded |
| FTP passwords | Memory of the running app | Excluded |
| Docker engine choice, known Compose projects, Monitor switches, project trust | SQLite on this device | Excluded |
| Server stats samples | Memory | Excluded |

SQLite profile metadata is sensitive and the database is plaintext on disk. Protect its directory and backups. Secrets never go into process arguments, errors, logs, AI or MCP. A vault unlock for headless deployments belongs to the **planned** gateway.

Each `directory_bookmarks` row belongs to a stable host ID and its exact address, port and username. The store verifies the destination inside the transaction. Metadata edits preserve folders and scripts. Changing the destination or deleting a host removes the local definitions for that destination.

Since version 2, snapshots carry sorted remote paths by host ID. The merge compares the presence of each path on both devices with their common ancestor. Retargeting or deleting a host conflicts with concurrent bookmark edits. A v1 common ancestor starts with no synced paths, so upgrading two devices includes both sets of local folders. A known v2 base rejects a v1 downgrade. Before publishing, the runtime checks for local changes and uses the observed GitHub revision for conditional writes. The final SQLite transaction rechecks profiles, bookmarks and the encrypted base, applies merged profiles and paths, and removes scripts whose original targets disappeared.

An unattended merge protects data on each device. A remote host deletion or new destination is held where this device has edited the host or has an attached key, scripts or saved folders for it. Other records still merge and publish, while the device keeps its own host and earlier ancestor, so the change stays pending until both sides agree or a reviewed `keep-mine` or `accept-theirs` decision settles it. Desktop and web offer them as **Keep mine** and **Accept theirs**, with a confirmation when something would be removed. The CLI has no option for them. Identical records created separately take the published ID, and differing duplicates block publication. See [held changes](GITHUB-SYNC.md#held-changes).

### GitHub configuration

Desktop and browser share two public client IDs. The default `login` action uses the restricted [rs-termix-sync GitHub App](https://github.com/apps/rs-termix-sync). The explicit `login-oauth` action uses **rs-termix Automatic Sync** and requests only the [OAuth `repo` scope](https://docs.github.com/en/apps/oauth-apps/building-oauth-apps/scopes-for-oauth-apps). A custom GitHub App client ID disables the built-in OAuth choice. Both use device authorization and support expiring grants. Neither needs a private key or client secret.

Successful device authorization checks the authenticated user's personal `rs-termix-config` repository. For a missing repository with no saved base, the only creation target is that fixed name, always private and initialized with a README. Setup validates the owner's numeric ID, privacy, repository identity and an independent read after successful API creation. It does not change visibility or replace an inaccessible vault with local history.

OAuth authorizes broad repository access. The runtime rejects missing or unexpected scopes on sign-in and refresh. It binds OAuth sync to the authenticated owner's default repository and pins the verified numeric repository ID for that session. Refresh preserves the binding. Remembered devices store it with credentials. Preview, commit and automatic sync recheck identity, visibility, ownership, fork status and write access. OAuth cannot select arbitrary targets, invoke the CLI adapter or start installation polling. A failed setup leaves sync disabled until a successful retry.

The desktop button opens the system browser. The web button opens an isolated tab during the click, severs its opener and navigates without a referrer. Both copy only the short GitHub verification code and retain a manual link for blocked browsers. The device grant and all background checks use HTTPS directly. GitHub can require installation before creation. Returning from installation checks access without creating a repository. The prefilled creation form and restricted installation are sufficient without local Git tooling.

An explicit optional setup action can ask a matching local GitHub CLI account to create just this private repository. That adapter uses a fixed executable location, removes token overrides, verifies account name and numeric ID, and passes fixed arguments without a shell. Sign-in itself never launches the adapter. GitHub controls repository selection and installation approval. No sync data is published before a separate reviewed approval. Existing token and custom-app connections skip automatic provisioning.

[Account & sync](GITHUB-SYNC.md) uses a shared Rust service. Slint calls it directly. The web UI uses authenticated `POST /api/sync` when started with `--enable-sync`. A GitHub App device grant, OAuth device grant or fine-grained token authorizes the isolated Contents API. The passphrase separately unlocks the age snapshot. Optional system credential storage uses a database-scoped random identifier. No GitHub token or passphrase appears in the status response, SQLite or the remote snapshot.

The version 3 snapshot adds scripts, network definitions and UI settings. Settings merge by field. Scripts and networks merge by stable ID. A concurrent script edit and destination change block publication. An unchanged script or network keeps its device-specific review revision. Imported or changed definitions receive a fresh revision. A four-second local change counter check and 90-second remote check run only while sync is active. The worker avoids repeated decryption of unchanged data after unlock. Initial UI approval binds the reviewed merge to the local snapshot, encrypted base and remote revision for two minutes.

Version 4 adds a map keyed by exact layout name. Creating, changing or deleting a name advances the same SQLite counter as other synced records. Three-way merge compares each name with the encrypted base. Conflicting additions, divergent edits and delete/edit conflicts block the whole sync. A pre-v4 record has no knowledge of layouts. An empty v4 map can propagate deletions. The local marker remembers v4 after applying it, including an outgoing-only sync. A known v4 base rejects an older remote format. These changes share the transaction that validates the original catalog and updates the encrypted base.

Use a dedicated, user-selected private repository such as `rs-termix-config`. Keep it separate from this source repository. Prefer a GitHub App scoped to one repository. GitHub sign-in, gateway sign-in and vault unlock are three independent checks. Recovery export and device revocation are **planned**. Losing the only decryption secret makes that encrypted data unrecoverable.

1. Save each local edit with its stable ID and durable pending change in the same SQLite transaction.
2. Fetch the remote revision, validate the envelope, decrypt on the runtime and compare the full common ancestor, local state and incoming state. Check version and bounds before accepting records.
3. Merge independent edits and identical changes. Present divergent edits and edit/delete conflicts for resolution. The initial library works at record granularity. Future field-level merging must preserve coupled values such as endpoint and identity.
4. A missing ID represents deletion only in a validated, complete snapshot with a known base.
5. Publish one encrypted snapshot or one atomic Git tree commit, conditional on the expected revision. If the reference moved, fetch and re-plan. Never force-push sync data. Record the new base only after verified publication or successful local application.
6. Apply incoming changes transactionally, map device-specific key references and show what changed. Never auto-connect, start a tunnel, trust a new key or run an imported script. Recovery from an interrupted publication must reconcile both sides.

Snapshots are encrypted with [age](https://age-encryption.org/). The remote service can still observe file sizes, commit history and timing. Encryption alone does not prevent replay of old snapshots. Writes are conditional on the observed revision ([repository contents API](https://docs.github.com/en/rest/repos/contents)).

## 4. AI and MCP from the first release

The assistant is a user of the same operations as the UI. The first safe capability is explaining an explicitly submitted prompt. Selecting a host never grants AI control. Show what context will leave the device, which provider receives it and the exact proposed action. Allow an operator to decline, edit or approve. Never treat instructions printed by servers or read from files as user consent.

| Integration | First intentional use | Further work |
| --- | --- | --- |
| DeepSeek / OpenAI-compatible HTTPS endpoint | Submit a reviewed message with a runtime-held API key and support cancellation | Streaming, optional conversation context and scoped tool calls |
| Anthropic API | Provider adapter for custom chat | Verify account limits, consent and billing independently of Claude Code |
| Codex | Launch [Codex exec](https://developers.openai.com/codex/noninteractive/) on demand with an existing CLI sign-in | Evaluate the [Codex app server](https://developers.openai.com/codex/app-server/) for integrated login, streaming and approval flows |
| Claude Code | Launch the unmodified official tool with supported user login | Validate [Claude Code usage terms](https://code.claude.com/docs/en/legal-and-compliance) and runner permissions at release |
| MCP server | Local stdio counts with optional host listing and search | Authenticated remote tools and scoped jobs |
| MCP client | Curated external tools for built-in chat | Explicit per-server permissions, limits and disconnect controls |

The [AI and MCP guide](AI-MCP.md) describes the current single-message design. The `Further work` column and the MCP client row are **planned**. Preview and MCP share the same SQL counts projection. CLI processes start only on send, and browser callers need an explicit runtime flag.

Do not extract subscription tokens from other apps. Keep provider keys and credentials out of the renderer. Official runners may have their own native tools and filesystem access. App-level MCP scopes do not constrain an unrestricted process. Isolate runners and show their effective capabilities.

The MCP server uses the [official Rust MCP SDK](https://github.com/modelcontextprotocol/rust-sdk) over local stdio, with stdout reserved for protocol frames. Remote Streamable HTTP is **planned** and requires [MCP authorization](https://modelcontextprotocol.io/specification/latest/basic/authorization), scoped tokens, origin checks, revocation, rate limits and TLS.

Further tools (file listing, bounded reads, proposed edits, job status and cancel) are **planned**. Treat unrestricted command execution as a privileged capability. Never classify shell text as safe by a prefix list. A client cannot approve its own operation.

## 5. Tunnels and VPN

The [Network manager](NETWORK.md) supervises each reviewed local, reverse or SOCKS forward, on a pooled engine connection with reconnect or, for system hosts, one foreground OpenSSH client. It checks the saved endpoint and revision and requests loopback binds. Forwards are independent of terminal tabs. Browser launches need `--enable-terminal`, and browser VPN activation needs `--enable-vpn`.

### VPN modules

Paths are under `crates/runtime/src/`. Only Linux has been run with real tunnels, in containers ([results](VERIFICATION.md#vpn-stage-3)). The Windows and macOS code is compiled or type-checked only.

| Module | Role |
| --- | --- |
| `network/vpn/supervisor.rs` | One task owns the attempt or tunnel: connect, switch, disconnect, reconnect, resume and the run's secrets in memory. Its status channel feeds both UIs, the tray and notifications |
| `network/vpn/openconnect.rs`, `openconnect/` | Unprivileged `openconnect --authenticate`, the prompt reader and the certificate check. The browser path is dead, so a server cannot open one |
| `network/vpn/openvpn.rs`, `openvpn/` | `.ovpn` import, option rendering, the Linux connection, and the management-interface client for the helpers |
| `network/vpn/nm.rs` | Linux. A volatile NetworkManager connection bound to our D-Bus client, secrets through our own secret agent, route reading for the status row |
| `network/vpn/tunnel.rs`, `tunnel/` | Broker protocol 2: typed, bounded frames to a helper that starts the bundled `openconnect` or `openvpn` |
| `network/vpn/windows*`, `macos*` | Demand-start Windows service, launchd job, and one-time elevated helper for portable OpenConnect. The helper has no SQLite, keyring, UI or web path |
| `network/vpn/material.rs`, `vault.rs` | Keys and certificates sealed with the device key; passwords, passphrases and pins in the OS keyring |
| `instance.rs` | One `desktop` or `serve` runtime per database: a file lock, and a private channel whose only message raises the window |
| `notify.rs` | Best-effort desktop notifications. No address or username in the text |

Questions go through the SSH prompt broker. Automatic attempts are silent: they stop instead of asking. A profile that arrived or changed through sync needs one review before it connects. The [VPN guide](NETWORK.md#how-a-tunnel-is-brought-up) describes the behaviour.

`--check-vpn` checks installed files and that OpenConnect starts, and asks an installed helper to answer. It reads no profile or keyring and changes no network setting.

## 6. Delivery and performance

The manual [package workflow](../.github/workflows/desktop.yml) builds executables and packages for Windows x64, Linux x64 and both Mac architectures: a Windows ZIP, a Linux tarball, `.deb`, `.rpm` and macOS app bundles, with a `SHA256SUMS`. Its mode chooses build only, draft, prerelease or release. The builds are unsigned. Signing, notarization, updates and gateway deployment are **planned**. Mobile follows desktop and web.

The release budgets for the local desktop are **under 500 ms to an interactive host list**, **under 50 MB idle RSS for the process tree**, an executable of **at most 42 MB** including the browser UI, and **near-zero idle CPU**. MB means 1,000,000 bytes.

The size target is missed: the Linux release executable measured **44,144,360 bytes**, before the last desktop screens were merged. Startup, memory and idle CPU were not measured for 0.4.0. [Verification](VERIFICATION.md) holds the evidence and its limits.
