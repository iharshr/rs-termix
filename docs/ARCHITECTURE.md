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
    D[Desktop · Slint]
    W[Browser · Svelte]
    P[Mobile · later]
    M[Codex, Claude and MCP clients]
  end
  D -->|In-process calls| L[Local Rust runtime]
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

Use a modular Rust application with a Tokio runtime. Keep the shared engine independent of UI toolkits and transport frameworks. Slint callbacks and Axum routes call the same storage, SSH, file and chat services. The MCP server has read-only host discovery. Future tools with side effects must pass the approval checks below.

| Component | Responsibility | Boundary |
| --- | --- | --- |
| `crates/core` | Profile validation, stable IDs, import, storage via SQLx | Takes typed values or bounded export bytes, returns sanitized records |
| `crates/runtime` | CLI, Axum HTTP, terminal WebSockets, MCP stdio, provider integration, embedded web assets | Owns network listeners, subprocesses and policy enforcement |
| `crates/sync` | Versioned snapshots, age encryption, deterministic three-way merge | Takes explicit records, a base and secrets from the caller |
| `apps/web` | Svelte, TypeScript, Vite, xterm.js | Browser rendering, authenticated HTTP requests, terminal bytes via WebSocket |
| `crates/runtime/src/desktop` and `crates/runtime/ui` | Slint, winit, software rendering, VT100 screens, native pickers | UI state stays on the main thread. Workers perform storage and network operations. No HTTP listener on desktop |
| Gateway, planned | Identity, authorization, session ownership, quotas, remote MCP | Runs the same engine. Only the runtime opens sockets to managed hosts |
| Mobile shell, planned | Safe areas, soft keyboard, biometric unlock, share targets, foreground recovery | Reuses the engine where the OS permits and the gateway elsewhere |

Build the Svelte assets with Node first, then embed them in each Rust release. Each OS and CPU has a separate executable. Running it without arguments starts the native Slint workspace. The same binary can serve the browser app explicitly or act as an MCP subprocess. The `--no-default-features` build omits the desktop dependencies. Node and a webview are unnecessary at runtime. The SSH engine is part of the executable. Profiles, credentials and the optional system OpenSSH client live outside it.

The native view loads the local SQLite catalog before opening a window. It groups matching hosts on pages of 32. Each SSH tab owns a session and VT screen. Only visible terminal panes need a raster image, up to four at a time. PTY input and output queues are bounded, and resize and paint follow window events. An idle workspace updates its uptime once a minute. Linux uses advisory read-ahead on the running executable. Neither network access nor AI initialization is on the startup path.

### Operation lifecycle

1. Authenticate the actor and resolve the runtime, workspace and target ID.
2. Validate typed inputs and resolve current permissions. Treat files, host metadata, command output, model replies and imported configuration as untrusted input.
3. Produce a bounded preview for sensitive actions. Bind any approval to the exact actor, operation, target, normalized arguments, expiry and current target revision. Recheck them at execution.
4. Execute once. Allocate a job ID for a long-running command, transfer or tunnel. Support status, bounded output, progress and cancellation.
5. Record the outcome with secret-free audit metadata. If a connection drops during a write, report an unknown outcome and check the destination before retrying.

Keep control messages and high-volume byte streams separate. Use backpressure and bounded scrollback. Never write every keystroke into SQLite. The first prototype has explicit endpoints. Move these checks into a common operation layer before granting agents any write capability.

### Docker operations

Slint calls the Rust Docker manager directly. The browser loads its Docker view on demand and uses authenticated POST requests to `/api/docker` and `/api/docker/download`. Browser Docker access requires its own `--enable-docker` flag. The executable stores compressed browser assets and inflates only the requested asset up to its build-time length. Desktop startup launches no Docker process and loads no browser assets.

The manager checks the SQLite profile against the submitted SSH endpoint. Typed operations select fixed CLI arguments on the default context, locally or on the saved host. The built-in engine runs the remote CLI over an exec channel on the pooled connection. A host set to system OpenSSH uses a noninteractive, host-key-checked client process. Both run the same reviewed commands. The manager issues a single-use 90-second review for a specific endpoint and action, including all destination choices. Up to four modifications can run in one runtime, one per selected endpoint. Job state is bounded and in memory. Cancellation and timeouts cannot undo work already accepted by an engine.

Image transfers use streams separate from the interactive file manager. Temporary files, unique names and hard links avoid replacing an existing backup. Metadata and SHA-256 travel in the archive name. A dual backup copies the same archive from the server and compares checksums. The combined action checks the tag before saving and again before pulling. Independent Docker clients can still race the final pull. [Recovery and trust limits](DOCKER.md) apply.

The AI draft is constructed from validated container state fields. Log text, environment variables, user and host identities, and arbitrary inspection JSON stay outside the draft. The user can edit the message before sending it. MCP exposes no Docker commands.

Docker, Files and Projects turn recognized failures into fixed messages. Any quoted child or server text is short and redacted.

### Compose updates and volume archives

The Compose tab reads a bounded set of container fields and project labels on demand. Preparing a deployment checks the trusted file path against the selected container, verifies the service hash and file fingerprint, resolves a registry digest, and binds those values to the pending review. Confirmation checks them again. The manager saves the running image before pulling the selected digest and revalidates the service after the transfer. A separate recovery tag keeps the old image available on the selected engine.

Replacement uses a generated Compose override on stdin and a single named service. Labels carry the tracked tag, base service hash and previous image ID across restarts. Recovery never reads an arbitrary command from a label. Docker health and a second state observation distinguish a healthy service from one with no application check. During replacement and recovery the manager defers cancellation to avoid abandoning a known failed update. A lost runtime or connection can still leave an unknown outcome. No background agent retries a deployment.

Volume backups reuse the streaming archive paths and checksum verification. Their filenames have a separate type prefix. An isolated Linux helper reads one named volume or extracts a verified archive into a new one. A creation label guards against an existing volume being returned. External Docker operations can still race these checks. A backup is a file copy, with no guarantee of database transaction consistency. See the [operator guide](DOCKER.md) for prerequisites and recovery procedures.

### Project sources and tool execution

The [Projects workspace](PROJECTS.md) uses one Rust manager. Slint calls it directly. The browser imports the editor on demand and submits authenticated JSON to `POST /api/projects` with a separate `--enable-projects` launch permission. Git and the project CLIs start only on explicit requests. A GitHub source becomes a shallow local checkout with no automatic publication. SQLite keeps a bounded list of recent local paths, excluded from the profile sync schema.

The file list belongs to a runtime-issued project ID. Reading a source returns a revision and a line-based projection. Each form control carries the original prefix, literal, suffix and line number. Both editors modify the draft only while that line still matches. Saving requires the original revision and a two-minute, single-use approval for the exact proposed bytes. A temporary sibling file is synced and renamed after another revision check. This is optimistic concurrency control. It cannot exclude an independent writer racing the last filesystem operation.

The manager serializes operations and permits one active tool execution across views. Review binds the project, source, tool, selected options and a digest of the working tree and allowed environment. The selected machine's installed command runs with fixed arguments and a controlled environment after trust and approval. A run keeps a redacted result and a bounded, redacted copy of the tool output in memory for the local user. Neither is logged, persisted or passed to the assistant. The last successful Terraform plan or Ansible check is eligible for a separately reviewed apply or run for up to ten minutes. Terraform reads a private saved plan. Its hash is checked around inspection and again during both stages of apply. The engine can cancel a run and check which tools are installed. On Linux and macOS stopping a tool interrupts its process group before using stronger signals, with a much longer first wait during an apply. Elsewhere only the direct child is killed. See [stopping a tool](PROJECTS.md#stopping-a-tool). Both UIs show the output, offer cancel and report the installed tools. Remote runners, credential file identity, external dynamic inventories and durable recovery remain outside this first implementation.

The AI handoff only constructs an editable chat draft from fixed terms, line references, counts and status. It cannot access tool approval tickets. No project execution or file operation is exposed to MCP.

### Logs and diagnostics

The runtime writes a bounded, rotating log and crash reports to `logs/` in the data directory. A lock file keeps rotation safe when several processes share it. Only rs-termix's own records are accepted, so dependency logs cannot add request bodies or SQL, and each record passes a best-effort redaction filter. `rs-termix diagnostics` and the authenticated `GET /api/diagnostics` assemble a text report without opening the catalog as a database. Nothing is transmitted. Release desktop builds on Windows use the GUI subsystem and attach to the invoking terminal for commands.

### SSH and sessions

**M1.5f and M2.5d · Tabs, panes and layouts** — Tab IDs, their order and the ordered set of visible panes are independent. Desktop Shift-click extends a selection immediately. The browser also supports a pending touch selection before creating the split. A third pane shares the secondary side and the fourth fills a 2 × 2 grid. A terminal’s session owns its PTY and buffer independently of its pane. Dragging, changing orientation and opening the assistant leave sessions running.

Native Files and Scripts tabs are keyed by tool and saved host ID. Each has its own form, transfer or review state. Async completions route to the originating tab through `desktop/tools.rs`. A desktop file drop stages data in the identified Files pane. If the pointer is unavailable and several Files panes are visible, the destination picker opens. Svelte keeps separate keyed components mounted as users switch tabs. The expandable assistant lives outside the pane list in each UI. An assistant draft stays in memory until changed or the client exits.

**M2.5e and M4.2g · Saved layouts** — The shared SQLite `local_layouts` table holds named arrangements. Desktop uses the store directly. Authenticated web clients list or change records through `GET /api/layouts` and `POST /api/layouts`. A save replaces one name. Import from the former browser storage is create-only and preserves a local backup. Desktop and web share a typed representation for ordered tabs, one to four visible indices, two divider ratios, orientation and assistant visibility. Each saved host reference pins the ID, username, address and port. Restore skips absent or changed endpoints and unsupported tabs. It preserves other open tabs and reuses matching sessions. New terminal placeholders are offline. A later Connect action rechecks the endpoint before SSH. Layouts omit commands, keys, approvals, file queues and chat content.

The optional startup copy uses the same restricted representation. Desktop reads it after the host catalog loads and records it at normal shutdown. The SQLite `layout_state` row stores the preference, copy and a separate schema marker. The browser stores its preference and current copy at the local origin. Disabling restore clears that copy. The preference and copy are outside the sync snapshot and change counter. Missing or unreadable startup data leaves Dashboard available.

**M1.3d · Termix import** — The importer indexes the export’s credential records by alias and ID, rejects ambiguous links and accepts supported inline keys. A profile-only import never attaches a key. With explicit key import enabled, it can also repair an existing username, address and port lacking an attachment. Preview validates and reports counts. Apply encrypts each eligible attachment for the local device inside the import transaction. Existing attachments survive reimport. See [Termix import](TERMIX-IMPORT.md).

**M1.3c · Per-host identities** — The profile editor supplies the contents of one private key, an explicit removal request or neither. The browser accepts file contents and pasted text. A local path is never accepted through the host API. The runtime validates a bounded UTF-8 PEM or OpenSSH envelope, itself for formats the built-in engine reads and with the system `ssh-keygen` for others, then seals it using XChaCha20-Poly1305 and a fresh 24-byte nonce. The authenticated data includes the final host ID, address, username and port. The SQLite transaction saves the profile and its encrypted attachment together. The API returns only `hasPrivateKey` alongside the ordinary host fields.

`local_ssh_keys` sits outside all sync snapshots. A host update, deletion or sync reconciles attachments against the final catalog inside the transaction. Metadata edits keep the ciphertext. A new destination cannot inherit it. The Linux runtime stores the 32-byte device key in an owner-only `rs-termix/device/ssh.key` under the absolute XDG configuration directory or `~/.config`. macOS and Windows use an OS credential entry. A missing device key requires reattachment. Anyone with both the database and access to that device key can read the attachments.

Each saved-host connection resolves the exact destination again. Terminals, saved scripts, SFTP, forwarding and remote Docker share this lookup. An explicit launch-time `--identity-file` takes precedence. The built-in engine decrypts an attached key into memory only and tries it in the order described under [SSH engine](#ssh-engine). With system OpenSSH an attached key selects that identity and disables agent fallback: Linux uses an anonymous file descriptor through `/proc`, macOS a temporary file with mode 0600 and Windows a temporary file in the user's local app data directory. The runtime holds the handle for the operation and cleans up on normal close. Abnormal termination may leave a temporary file on macOS or Windows.

Both UIs keep the sidebar independent of the active tab. Hover reveals an overlay that preserves the workspace dimensions. Docking the host panel or pinning navigation labels changes the available width and refits the terminal grid. The drawer on narrow browser screens remains tap-driven. In the browser, changing views hides an existing terminal and preserves its WebSocket. Ending a session and closing its tab are separate actions. A disconnected tab can start a fresh session without replaying input.

The dashboard puts host actions beside the destination. Native windows combine navigation and session tabs on one row. The compact browser layout stacks the name above the destination and keeps the actions beside both. The editor, host list and terminal headers adapt to their available width so a docked sidebar or a split pane can use the same narrow layout. Dashboard shortcuts reuse the existing Files and Scripts flows, including their target validation and review steps.

The browser submits a saved host ID with the address, port and username it is showing. The runtime compares those fields with SQLite before issuing a connection ticket and again when consuming it. A changed destination is refused, and each UI asks the user to confirm a destination that differs from the one last used on that device. Quick Connect sends only a temporary destination and skips the database. Both paths validate the destination and use a short-lived, one-use ticket tied to the selected host. Saving a temporary destination goes through the ordinary profile editor.

Saved-host tickets can include a starting directory when the caller supplies the reviewed endpoint. Desktop sessions pass the same optional directory to either engine. For directory launches the engine requests a PTY and sends a fixed remote command after authentication. The path is encoded as octal UTF-8 bytes and decoded by POSIX `printf` inside `/bin/sh`. A successful physical directory change starts the interactive shell. The client never injects keystrokes at a login prompt. The SSH shell must be able to see the SFTP path.

Saved scripts use the same engines with a separate execution path. The local `host_scripts` table binds each revision to an ID and SSH destination. The authenticated `/api/scripts` route manages definitions and generates previews. Desktop uses the same Rust operations directly. The app detects up to four named inputs and emits quoted POSIX assignments plus an optional guarded working directory change before the saved body. The app never types a script into an authentication prompt.

Execution requires the reviewed revision, destination, inputs and exact preview. The runtime rebuilds the body from SQLite and checks for an exact match at ticket issue and consumption. A one-use ticket expires after 30 seconds. The desktop performs the same check immediately before starting the session. A separate shell reports the exit status. Reconnects, split actions, file transfers and tab changes carry no execution request. Opening Scripts from Files supplies a default directory for new scripts only.

The dashboard reads the runtime version, uptime and feature availability through the authenticated local API. Session counts describe open browser terminals. They provide no evidence of remote authentication or machine health. Recent activity stays in page memory and excludes terminal contents.

#### SSH engine

The built-in engine in `crates/runtime/src/ssh` serves terminals, scripts, SFTP, tunnels and Docker, on desktop and web. It depends on neither Slint nor Axum, apart from its one HTTP handler. A saved host may instead use the system OpenSSH client, and `--ssh-engine` overrides every host. There is no automatic fallback, which would hide failures and get around a refused key.

- **Connections.** Consumers lease a connection from a pool keyed by saved host and destination, so several tools share one sign-in. A connection holds up to eight session channels, with up to three more connections opened as needed, and closes 60 seconds after its last use. Changed credentials or preferences stop reuse. Keepalives drop a silent server after about 45 seconds.
- **Authentication.** A `--identity-file`, else the attached key; a password held in memory or the keyring; the SSH agent; unencrypted default keys in `~/.ssh`; a password prompt; keyboard-interactive. The host's preference narrows the list. An identity file or attached key replaces the agent and default keys.
- **Host keys.** Trust is stored per address and port in `local_host_keys`. First use asks, then redials and accepts only the key shown. A different key, or a new algorithm for a known server, is refused and never offered as a prompt. `~/.ssh/known_hosts` is read only to say whether it agrees. `--known-hosts` replaces the store with that file and allows no prompts.
- **Prompts.** Host key, password, passphrase and keyboard-interactive questions go through one broker with single-use IDs and a two-minute limit. Slint shows them as a dialog. The browser polls `POST /api/ssh`. Server-provided text is stripped of control characters, bounded and rendered as plain text.
- **Secrets.** Remembering is opt-in. The keyring entry is bound to the database path, host, destination and a random device marker. SQLite holds only that reference. Schema version 2 adds the host-key, preference and reference tables, all outside sync snapshots.
- **Reconnect.** Only attempts the user did not start are automatic, and those never prompt. They stop at anything that needs a decision. A terminal gets a new shell and discards offline input. A tunnel keeps its local listener. Writes over SFTP and Docker operations are never repeated.

The system OpenSSH adapter passes separate arguments, keeps host-key checking enabled and disables SSH config files, local commands and forwarding by default. Its prompts appear inside the terminal and its background tools need a key or agent. A terminal gives its user the privileges of the remote account. Optional process-wide identity and known-host files can only be chosen at local launch. No browser profile can supply an executable path or SSH options.

#### Transport decision (M0.7)

**Decision, 2026-12-25.** Use [russh](https://github.com/Eugeny/russh) in process as the default engine and keep system OpenSSH as a per-host fallback. The goal is the same password or key sign-in on Linux, Windows and macOS, one connection shared by all tools, and prompts and errors the application can present, without depending on an installed client.

- **Choices.** russh 0.67.1 is pinned exactly and built with the `ring` backend, because its API changes between minor versions. SHA-1 `ssh-rsa` host keys are not accepted. The existing SFTP v3 client runs over a russh channel. [russh-sftp](https://github.com/AspectUnk/russh-sftp) is used only by the test server, since replacing reviewed transfer behavior would gain nothing.
- **Tested on Linux x86-64.** Against Debian's OpenSSH server in a container: first-use trust, password, PAM keyboard-interactive, Ed25519, RSA PEM and passphrase keys, a changed host key, resize and exit status, SFTP and all three forwards. Against the same OpenSSH server: `MaxSessions 1` and recovery after a paused server. Against an embedded russh server: the SSH agent, disconnects, stalled servers and session limits. The identity, gateway, forwarding, Docker, Compose and volume loopback scripts pass with both engines.
- **Not tested.** Windows and macOS, including the Windows agent pipe, Pageant and both keyrings. Dropbear, network appliances and older servers. A real desktop keyring.
- **Unsupported.** Jump hosts and ProxyJump, `ssh_config`, FIDO and smart-card keys, OpenSSH certificates, agent and X11 forwarding, GSSAPI, SHA-1 `ssh-rsa` and other legacy algorithms, legacy PEM with AES-256 or encrypted SEC1 keys, PuTTY `.ppk` files, "trust once" and SOCKS4.
- **Costs.** russh adds about 2 MB to the release executable, which was already over the 30 MB budget. The `rsa` crate has a timing side channel advisory (RUSTSEC-2023-0071) that affects RSA client keys. russh takes passwords as ordinary strings, so its copies are not wiped.

Both UIs use SFTP v3 over the engine's connection, or over an OpenSSH subsystem with a previously trusted host key and noninteractive authentication for system hosts. The alternate FTP adapter supports passive data connections to the control peer. FTP sends content and credentials in plaintext and needs explicit permission on every write. Both adapters bound each file to 8 MiB. The preview stages a folder as individual entries, preserving the relative paths. Interrupted transfers can leave partial files on the remote host.

The first upload confirmation fixes the destination for the batch. SFTP Keep both checks numbered sibling names from 2 through 101 with LSTAT and opens the first missing candidate with exclusive creation. An ambiguous status, creation race or write failure stops that operation. The reply includes the chosen path. Browser paging and search operate on a single directory listing fetched by the runtime.

Jump chains and SSH certificates remain to be designed. Use portable-pty for local shells and subprocesses.

A live session has an owner, target, dimensions, subscribers, bounded output buffer, idle policy and close reason. In the preview, closing the WebSocket ends the session. In gateway mode, a short disconnect may detach a view and leave the session running under a timeout. Reattachment requires authorization. A gateway restart breaks SSH. Offer remote tmux integration for processes that need to survive that event.

## 3. Storage, recovery and sync

The target is one engine owner per data directory. A local MCP process will attach through an authenticated Unix socket or Windows named pipe. The read-only MCP tools can query the same SQLite file independently. Use versioned migrations, transactions, backups before upgrades, short writes and a local filesystem. [SQLite WAL](https://www.sqlite.org/wal.html) requires local coordination. Never place the live database in a Git checkout or a network share.

The current store applies append-only numbered migrations and records the version in `PRAGMA user_version`. An existing database is copied and the copy checked before an upgrade, and pending steps commit together. A newer version is refused without changes. The database runs in WAL mode, writers take the lock up front and wait up to five seconds, and storage failures are typed. Read-only opens never migrate. Exclusive ownership of a data directory is not implemented.

| Data | Local storage | GitHub sync default |
| --- | --- | --- |
| Hosts, folders, tags, pins and remote directory bookmarks | SQLite with stable host IDs | Encrypted logical records |
| Script definitions | Local SQLite with stable script IDs and local review revisions | Encrypted source and endpoint. Execution inputs remain transient |
| SSH tunnel and OpenConnect definitions | SQLite | Encrypted definitions. Running jobs, credentials, certificates and device installation state are excluded |
| Remembered VPN login | OS keyring, with a device-only lookup reference in SQLite | Excluded, including certificate trust and the reference |
| Workspace preferences | SQLite | Pinned navigation, sidebar visibility and width, split orientation |
| Named layouts | SQLite | Tab order, pinned endpoints, visible panes, split ratios, orientation and assistant visibility |
| Last workspace and startup preference | SQLite on desktop, origin storage in a browser | Excluded |
| Device paths, local ports in use, window placement | Per-device settings | Excluded |
| Remembered SSH passwords and passphrases | OS keyring, with a device-only lookup reference in SQLite | Excluded |
| Attached private keys | SQLite, encrypted with a device key | Excluded |
| Provider and OAuth tokens | OS credential manager or encrypted vault | Excluded |
| SSH authentication and engine preferences | SQLite on this device | Excluded |
| Sessions, job state, transfer progress, audit events, AI chats | Owning runtime, with retention controls | Excluded |
| Accepted host keys | SQLite on this device for the built-in engine, `known_hosts` for system OpenSSH | Excluded. A second device verifies each server itself |

SQLite profile metadata is sensitive. The preview database is plaintext on disk. Protect its directory and backups. Desktop vault unlock should use the OS credential manager. Headless deployments require interactive unlock or an explicit deployment secret. Do not put vault keys in frontend state. Keep recovery material outside the sync repository and test device loss before claiming recovery support.

Each `directory_bookmarks` row belongs to a stable host ID and its exact address, port and username. The store verifies the destination inside the transaction. Metadata edits preserve folders and scripts. Changing the destination or deleting a host removes the local definitions for that destination.

Version 2 snapshots carry sorted remote paths by host ID. The merge compares the presence of each path on both devices with their common ancestor. Retargeting or deleting a host conflicts with concurrent bookmark edits. A v1 common ancestor starts with no synced paths, so upgrading two devices includes both sets of local folders. A known v2 base rejects a v1 downgrade. Before publishing, the runtime checks for local changes and uses the observed GitHub revision for conditional writes. The final SQLite transaction rechecks profiles, bookmarks and the encrypted base, applies merged profiles and paths, and removes scripts whose original targets disappeared.

An unattended merge protects data on each device. A remote host deletion or new destination is held where this device has edited the host or has an attached key, scripts or saved folders for it. Other records still merge and publish, while the device keeps its own host and earlier ancestor, so the change stays pending until both sides agree or a reviewed `keep-mine` or `accept-theirs` decision settles it. Desktop and web offer them as **Keep mine** and **Accept theirs**, with a confirmation when something would be removed. The CLI has no option for them. Identical records created separately take the published ID, and differing duplicates block publication. See [held changes](GITHUB-SYNC.md#held-changes).

### GitHub configuration contract

Desktop and browser share two public client IDs. The default `login` action uses the restricted [rs-termix-sync GitHub App](https://github.com/apps/rs-termix-sync). The explicit `login-oauth` action uses **rs-termix Automatic Sync** and requests only the [OAuth `repo` scope](https://docs.github.com/en/apps/oauth-apps/building-oauth-apps/scopes-for-oauth-apps). A custom GitHub App client ID disables the built-in OAuth choice. Both use device authorization and support expiring grants. Neither needs a private key or client secret.

Successful device authorization checks the authenticated user's personal `rs-termix-config` repository. For a missing repository with no saved base, the only creation target is that fixed name, always private and initialized with a README. Setup validates the owner's numeric ID, privacy, repository identity and an independent read after successful API creation. It does not change visibility or replace an inaccessible vault with local history.

OAuth authorizes broad repository access. The runtime rejects missing or unexpected scopes on sign-in and refresh. It binds OAuth sync to the authenticated owner's default repository and pins the verified numeric repository ID for that session. Refresh preserves the binding. Remembered devices store it with credentials. Preview, commit and automatic sync recheck identity, visibility, ownership, fork status and write access. OAuth cannot select arbitrary targets, invoke the CLI adapter or start installation polling. A failed setup leaves sync disabled until a successful retry.

The desktop button opens the system browser. The web button opens an isolated tab during the click, severs its opener and navigates without a referrer. Both copy only the short GitHub verification code and retain a manual link for blocked browsers. The device grant and all background checks use HTTPS directly. GitHub can require installation before creation. Returning from installation checks access without creating a repository. The prefilled creation form and restricted installation are sufficient without local Git tooling.

An explicit optional setup action can ask a matching local GitHub CLI account to create just this private repository. That adapter uses a fixed executable location, removes token overrides, verifies account name and numeric ID, and passes fixed arguments without a shell. Sign-in itself never launches the adapter. GitHub controls repository selection and installation approval. No sync data is published before a separate reviewed approval. Existing token and custom-app connections skip automatic provisioning.

[Account & sync](GITHUB-SYNC.md) uses a shared Rust service. Slint calls it directly. The web UI uses authenticated `POST /api/sync` when started with `--enable-sync`. A GitHub App device grant, OAuth device grant or fine-grained token authorizes the isolated Contents API. The passphrase separately unlocks the age snapshot. Optional system credential storage uses a database-scoped random identifier. No GitHub token or passphrase appears in the status response, SQLite or the remote snapshot.

The version 3 snapshot adds scripts, network definitions and UI settings. Settings merge by field. Scripts and networks merge by stable ID. A concurrent script edit and destination change block publication. An unchanged script or network keeps its device-specific review revision. Imported or changed definitions receive a fresh revision. A four-second local change counter check and 90-second remote check run only while sync is active. The worker avoids repeated decryption of unchanged data after unlock. Initial UI approval binds the reviewed merge to the local snapshot, encrypted base and remote revision for two minutes.

Version 4 adds a map keyed by exact layout name. Creating, changing or deleting a name advances the same SQLite counter as other synced records. Three-way merge compares each name with the encrypted base. Conflicting additions, divergent edits and delete/edit conflicts block the whole sync. A pre-v4 record has no knowledge of layouts. An empty v4 map can propagate deletions. The local marker remembers v4 after applying it, including an outgoing-only sync. A known v4 base rejects an older remote format. These changes share the transaction that validates the original catalog and updates the encrypted base.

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
| DeepSeek / OpenAI-compatible HTTPS endpoint | Submit a reviewed message with a runtime-held API key and support cancellation | Streaming, optional conversation context and scoped tool calls |
| Anthropic API | Provider adapter for custom chat | Verify account limits, consent and billing independently of Claude Code |
| Codex | Launch [Codex exec](https://developers.openai.com/codex/noninteractive/) on demand with an existing CLI sign-in | Evaluate the [Codex app server](https://developers.openai.com/codex/app-server/) for integrated login, streaming and approval flows |
| Claude Code | Launch the unmodified official tool with supported user login | Validate [Claude Code usage terms](https://code.claude.com/docs/en/legal-and-compliance) and runner permissions at release |
| MCP server | Local stdio counts with optional host listing and search | Authenticated remote tools and scoped jobs |
| MCP client | Curated external tools for built-in chat | Explicit per-server permissions, limits and disconnect controls |

The [provider plan](AI-MCP.md) describes the current single-message design. Preview and MCP share the same SQL counts projection. CLI processes start only on send, and browser callers need an explicit runtime flag.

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
- **Tunnels** — the [Network manager](NETWORK.md) supervises each reviewed local, reverse or SOCKS forward, on a pooled engine connection with reconnect or, for system hosts, one foreground OpenSSH client. It checks the saved endpoint and revision, requests loopback binds, handles conflicts and reaps children on stop. API launches require terminal opt-in. Connections belong to the runtime independently of SSH terminal tabs.
- **OpenConnect** — the password flow runs unprivileged OpenConnect authentication with a private stdin pipe. On Linux, NetworkManager receives the session on the system bus, manages routes and DNS, and binds a temporary connection to the worker's D-Bus lifetime. The worker monitors and disconnects only its own active path. OS sign-in remains available through a separate nmcli workflow. Browser access to VPN activation always requires an explicit runtime opt-in.
- **Windows and macOS system VPN** — a dedicated helper runs for one authenticated session after OS consent. The runtime and helper check their local peers before exchanging the cookie on a named pipe or Unix socket. The helper has no SQLite, keyring, UI or web startup path. It validates the final destination and fingerprint again, uses fixed installation paths and passes the session to OpenConnect through stdin. It monitors activation and teardown, including loss of the parent connection. Windows uses local-only [Credential Manager storage](https://learn.microsoft.com/en-us/windows/win32/api/wincred/ns-wincred-credentiala). macOS uses Keychain.
- **Installed VPN services** — Windows uses a [demand-start service](https://learn.microsoft.com/en-us/windows/win32/services/service-security-and-access-rights) with start and status access for interactive users. The service checks the pipe owner, local console session, token and installed program. The client checks the service PID, image and identity. On macOS, [launchd socket activation](https://developer.apple.com/library/archive/documentation/MacOSX/Conceptual/BPSystemStartup/Chapters/CreatingLaunchdJobs.html) starts the helper. It accepts the protected installed executable running as the active console user. An idle Mac helper exits after 30 seconds. The service entry point runs before catalog or UI initialization. The installed clients fail closed if the broker is unavailable. Portable copies retain per-session elevation. Linux continues to use the existing NetworkManager system service. No package changes global authorization policy.
- **Setup probe** — `--check-vpn` verifies local OpenConnect startup and installed service communication where applicable. A reserved, empty diagnostic request returns before any tunnel command, cookie exchange, profile access, keyring operation or network change. The probe is available locally and does not add a web, AI or MCP capability.
- **VPN keyring** — the runtime can remember a password and per-server certificate fingerprints independently after activation. A reconnect accepts only a profile ID and revision. It verifies the database, local marker, destination, protocol and username before using the entry. A fresh host, port or changed fingerprint cannot reuse a trust exception. Sync cannot read or write the keyring. Replaced or removed profiles lose access immediately. Cleanup of detached entries runs during later explicit VPN keyring use. See [device storage](NETWORK.md#what-stays-on-the-device).

## 6. Delivery and performance

The manual [package workflow](../.github/workflows/desktop.yml) publishes standalone executables for Windows x64, Linux x64 and both Mac architectures. The same executables ship in a Windows ZIP, Linux tarball, Debian/Ubuntu `.deb`, Fedora `.rpm` and macOS app bundles. A single `SHA256SUMS` covers all ten downloads. Preview builds are unsigned. The beta still needs installers, signing, notarization, updates, and gateway deployment. Mobile follows desktop and web, with a feasibility spike for keyboard input, file pickers, biometrics and suspend/resume.

The release budgets for the local desktop are **under 500 ms to an interactive host list**, **under 50 MB idle RSS for the process tree**, **under 30 MB for the stripped executable including the browser UI**, and **near-zero idle CPU**. MB here means 1,000,000 bytes. Measure the launch through a host action and its visible response. Report median, p95, tail misses, catalog size, host OS, hardware, runtime duration and build revision. Record remote sessions and browser costs separately. See [verification](VERIFICATION.md) for the evidence and test limitations.
