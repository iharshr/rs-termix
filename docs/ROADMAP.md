# Roadmap and Codex task list

The product target is an independent replacement for a personal Termix deployment. Keep Termix available during migration. Ship the first alpha only when the complete desktop and browser journey below passes. A local development preview is useful earlier.

Use the task IDs in branches, commits and handoffs. Check an item only after its acceptance check passes. For cross-platform work, record the OS and architecture actually tested.

| Mark | Meaning |
| --- | --- |
| `[x]` | Done and checked on Linux x86-64 with synthetic hosts, lab servers or mock transports. Not a claim about Windows, macOS or real services |
| `[ ]` **Built.** | The code is in 0.4.0. It was not verified on real servers, on Windows and macOS, or both |
| `[ ]` | Not done, or only the part named is done | The release gates are cumulative. An implementation in a later milestone can land early without advancing the release label.

The [2026-12-24 audit](AUDIT-2026-12-24.md) of commit `90c27c7` is the reference backlog. Its findings describe that commit, and some have since been addressed.

| Milestone | Outcome | Depends on |
| --- | --- | --- |
| M0 | Reproducible development preview and platform decisions | None |
| M1 | One end-to-end workflow across local desktop and gateway | M0 contracts |
| M2 | Daily SSH and a reversible Termix migration | M1 session and storage contracts |
| M3 | Safe file transfers and port forwarding | M1 engine and approval model |
| M4 | Integrated alpha with AI, MCP and encrypted sync | M1 through M3 |
| M5 | Installable desktop and self-hosted web beta | M4 release gate |
| M6 | iOS, iPadOS and Android | M5 gateway API and M0 mobile spike |
| M7 | Optional server tools and VPN integration | M5 security boundary |

## Left to do after 0.4.0

- **Real engines and servers.** The new Files, Docker, server load and one-click plan code has not met a real Docker or Podman engine, FTP or FTPS server, Terraform, Ansible or VPN gateway.
- **Windows and macOS.** Their code was linted from Linux at most, never run. See the [handoff checklists](HANDOFF-WINDOWS-MACOS.md).
- **Real use.** The new screens have had no run on a real display, screen reader or touch device. The desktop Files, Docker, dashboard and Projects screens are the newest code and had no review round. Tests do not drive their editor, permissions dialog, Compose or Backups views, server cards or plan view. Windows and macOS code for them was linted only.
- **Release size.** The first budget was 30 MB; the 0.4.0 work aimed for at most 42 MB with the built-in SSH engine and the terminal core. A Linux release build measured 44.1 MB, before the last screens were added, so both are missed. The finished tree was not measured.
- **Audit.** Findings not named in the status note of the [audit](AUDIT-2026-12-24.md) are open.

## M0 · Foundation and feasibility

- [x] **M0.1 · Workspace** — create separate Rust core, runtime and sync crates. Lock Rust and web dependencies. Build the Svelte UI before embedding it in the runtime.
- [x] **M0.2 · Profiles** — add SQLite create, list, edit and delete operations. Reject malformed targets, preserve IDs on edit and verify persistence after reopening the database.
- [x] **M0.3 · Migration spike** — inspect a pinned Termix revision, add synthetic host and plaintext user export tests, keep preview read-only, skip duplicates and reject encrypted input.
- [x] **M0.4 · Session spike** — connect xterm.js to an opt-in loopback WebSocket and a bounded PTY. Check subprocess arguments and teardown without user machines.
- [x] **M0.5 · Integrations** — include a read-only MCP server, prompt-only AI route and age-encrypted snapshot merge tests from the start.
- [x] **M0.6a · Native foundation** — open a Slint window on Fedora with an isolated X11 display. Keep the browser app embedded and build a separate headless variant.
- [ ] **M0.6b · Platform checks** — exercise native windows on Windows, Debian, Fedora Wayland and both Mac architectures. On an iOS simulator and Android emulator, measure keyboard, paste, text selection, file picker, background suspension and WebSocket recovery. Document failures by platform.
- [x] **M0.7a · Transport decision** — russh by default with a system OpenSSH fallback. Tested key, password, passphrase, keyboard-interactive, changed host key and resize against a disposable OpenSSH server on Linux x86-64, and agent and disconnect against an embedded server. The [decision record](ARCHITECTURE.md#transport-decision-m07) lists unsupported cases.
- [x] **M0.7b.1 · Shared loopback cases** — run the identity, gateway, forwarding, Docker, Compose and volume scripts through both engines on Linux x86-64. [Checks](VERIFICATION.md#built-in-ssh-engine)
- [ ] **M0.7b.2 · Transport qualification** — test the agent and a dropped connection against a real server, add Dropbear and an older server, and repeat on Windows and macOS, including Pageant and the Windows agent pipe.
- [x] **M0.8a · Linux baseline** — measure an optimized build with 1,000 hosts through actual host selection. Record CPU, RSS, child count, executable size, outliers and test conditions in [verification](VERIFICATION.md).
- [ ] **M0.8b · Full baseline** — repeat after reboot on all platforms with 0, 100 and 1,000 hosts. Record p50/p95, maximum, active-session memory, CPU and disk. Investigate every startup over 500 ms.

**Exit check** — a clean clone builds with the documented commands. CI runs formatting, type checking, unit tests, lint and the embedded UI build. The platform and SSH decisions have reproducible evidence.

## M1 · First working path through every integration

- [x] **M1.1a · Schema lifecycle** — apply numbered migrations tracked by `PRAGMA user_version`, back up before an upgrade and refuse a newer schema. Tests on Linux restore a backup and upgrade synthetic preview schemas without losing IDs. Windows and macOS are unverified. [Checks](VERIFICATION.md#storage-diagnostics-sync-holds-and-errors)
- [ ] **M1.1b · Data directory ownership** — give one running process exclusive ownership of each data directory and define how other processes attach or read. Done so far: `desktop` and `serve` lock their database, and a second desktop launch raises the first window. Other commands do not take the lock.
- [ ] **M1.2 · Shared operations** — model actor, runtime, host, typed action, scope, decision, result and audit event. Route desktop calls, web, MCP and AI through the same policy. Test denial, expiry, replay and a target that changes after approval.
- [x] **M1.3a · Desktop** — use in-process Rust services from Slint, without a web server. Show SQLite profiles offline, preview a Termix import, open authenticated terminals and display AI and MCP setup.
- [x] **M1.3b.1 · Remembered SSH secrets** — opt in per host to keep a password or key passphrase, bound to the destination and excluded from sync. Cancel a prompt, forget, retarget and delete. Verified on Linux with a test keyring. [Checks](VERIFICATION.md#built-in-ssh-engine)
- [ ] **M1.3b.2 · OS credential stores** — verify SSH secrets against a real Secret Service, Windows Credential Manager and macOS Keychain, including a locked store, expired access and removal.
- [x] **M1.3c · Local SSH keys** — add private key paste and file selection to Add Host and Edit Host. Validate and encrypt attachments, bind them to the reviewed destination, exclude them from sync, and verify save, restart, replacement, removal and wrong-key rejection on Linux.
- [x] **M1.3d · Import SSH identities** — preview and explicitly attach supported keys on import or repair matching profiles. Preserve existing attachments and retry after editing a rejected identity.
- [ ] **M1.4 · Gateway** — implement self-hosted HTTPS/WSS, login, session expiry, logout and per-user ownership. Reject cross-origin requests and cross-user host IDs. Test reconnect after a browser refresh and distinguish a restarted gateway.
- [x] **M1.5a · Browser workspace** — navigation rail, resizable Hosts sidebar, Dashboard and Homepage, Manage editor and command palette. Terminal tabs stay mounted while switching views.
- [ ] **M1.5b · Desktop and web parity** — desktop and web share the names and wording of their screens and have a command palette and a folder tree. Open: switch between runtimes from the desktop, and compare the two screen by screen on a real desktop.
- [x] **M1.5c–g · Workspace controls** — rail labels on hover with pinning, a collapsible host panel, closable tool tabs beside running terminals, AI and GitHub shortcuts in the header and an assistant docked at the right on desktop and web.
- [ ] **M1.5h · One design kit and app shell** — **Built.** Both front ends have a shared component kit and shell, new hosts panel and host editor, in-app Termix import preview, account, scripts and assistant screens, and questions before closing a session, discarding changes or quitting during work.
- [x] **M1.6 · MCP discovery** — ship local stdio `list_hosts` over the official Rust SDK. Additional read-only discovery is tracked in M4.6a.
- [ ] **M1.7 · Assistant** — send one explicitly selected piece of context to a configured provider, propose a read-only operation, approve it and show the result. Prove the denied path sends no extra context and runs no tool.
- [x] **M1.8a · Manual sync** — implement a preview-first CLI against a private repository. Verify conditional writes, stale local state, conflict rejection and a two-device round trip with a mock transport.
- [ ] **M1.8b · GitHub verification** — sync one encrypted profile between two fresh installations through a dedicated private test repository. Verify metadata stays opaque and no keys, local paths or database files enter Git history. Exercise stale revision and offline retry.
- [x] **M1.8c · Saved folder sync** — include remote bookmarks in encrypted version 2 snapshots. Merge path additions and deletions, preserve local folders while upgrading, reject stale state and block conflicts with changed destinations. Check two synthetic databases with a mock GitHub transport.
- [x] **M1.9 · Interoperability** — ran the same synthetic host search with Codex and Claude Code using local mock model responses. [Recorded negotiated revisions](VERIFICATION.md#assistant-and-mcp) and checked invalid requests.

**Exit check** — save a host on desktop, reopen it offline, sync it, unlock it on a gateway, connect from a browser, request an explanation and discover that host through MCP. Demonstrate a denied operation with no side effect.

## M2 · Daily SSH and migration

- [x] **M2.1 · Catalog** — create, edit, filter, pin, search and delete profiles. Support folders, tags and copying a quoted SSH command.
- [x] **M2.2a · Migration report** — document the [compatibility matrix](TERMIX-IMPORT.md) and show bounded row-specific reasons. Prove importing the same fixture twice creates no duplicates.
- [ ] **M2.2b · Conflict choices** — done: an in-app import preview on desktop and web. Add rename and update choices, a dry-run diff and undo by import batch. Recheck the original catalog revision before overwriting anything.
- [ ] **M2.3 · Linked data** — resolve Termix credential aliases, parent links and jump chains after translating IDs. Flag cycles and missing links. Add opt-in vault migration from supported, unlocked exports only after the vault is tested. Preserve unsupported rows in a local report without raw secrets.
- [x] **M2.4a · Saved folders** — save up to 64 local SFTP paths per host, reopen in Files or SSH, and preserve the starting folder across a browser reconnect. Verify persistence, endpoint changes, spaces, quotes and Unicode.
- [x] **M2.4b · One-click scripts** — save local multiline scripts per SSH destination. Preview the exact command, optional directory, up to four inputs and a warning about remote changes. Run once in an independent SSH tab. Test missing inputs, cancellation, changed revisions and reconnect without replay. Termix scripts stay outside the importer.
- [ ] **M2.4c · Script migration** — review sanitized Termix script export examples, import supported definitions as disabled drafts and require a new review before enabling them.
- [x] **M2.5a · Local terminal tabs** — open saved and temporary SSH destinations with review, keep both terminals alive while switching tabs, resize side-by-side or stacked panes and disconnect individually. Reject a reconnect when the saved destination has changed. Verify Quick Connect leaves the saved catalog intact.
- [ ] **M2.5b · Advanced workspace** — add arbitrary pane groups, pane search and per-host themes. Test 20 simultaneous sessions, focus after closing a pane and reconnect without replaying past input against an authenticated test server.
- [x] **M2.5c · Split selected tabs** — select an existing terminal or tool with Shift-click for a native pair or two to four browser panes. Support touch selection in the browser and verify orientation, resizing and live session retention. [Workspace and SSH key checks](VERIFICATION.md#workspace-tabs-and-ssh-keys)
- [x] **M2.5d · Four-pane workspace** — support four native panes, independent Files and Scripts tabs per host, tab drag, keyboard reorder and named local layouts. Verify four authenticated terminals and offline restore. [Checks](VERIFICATION.md#four-pane-workspace-and-termix-key-repair)
- [x] **M2.5e · Restore on startup** — opt in separately on desktop and web. Reopen panes offline, preserve assistant visibility and clear the local copy on opt-out. Check that drafts, commands and temporary destinations stay out.
- [ ] **M2.5f · New terminals** — **Built.** A desktop terminal on its own terminal core ([crates/term](../crates/term/src/lib.rs)) and a web terminal with GPU drawing, both with find, links that ask before opening and 10,000 lines of history on the web. Not run on a real display, clipboard or input method.
- [x] **M2.6a · Agent and server prompts** — sign in with an SSH agent or answer keyboard-interactive (MFA) questions on desktop and web. Verified on Linux: the agent with an embedded server, PAM prompts with OpenSSH.
- [ ] **M2.6b · Connection options** — add vault identities, jump hosts, per-host keepalive and local shells. Parse a documented subset of OpenSSH config with an explicit report for unsupported directives. Never execute import-time shell directives.
- [x] **M2.8 · Save & Connect** — enter a password or PEM key and open terminal, files, tunnels and Docker through the built-in engine on desktop and web. Saved hosts connect in one click, replacing the review in M2.5a except for a changed destination and Quick Connect. First use asks, a changed key is refused and lost connections reconnect without replaying input or scripts. Verified on Linux x86-64 only. [Checks](VERIFICATION.md#built-in-ssh-engine)
- [ ] **M2.7 · Migration drill** — compare a representative sanitized Termix export with the imported inventory, review all skipped records and reconnect to test hosts. Confirm restoring the previous catalog and continuing with Termix still works.

**Exit check** — migrate a test catalog and use only rs-termix for a day of shell, shortcut and split-pane work. Verify the old installation is untouched and every missing feature is recorded.

## M3 · File manager, transfers and tunnels
- [x] **M3.1a · File manager** — browse, create folders and files, upload and download from desktop and web. SFTP is the default; FTP is a separate choice that asks before sending a password unencrypted. Test Unicode paths, byte preservation, changed profiles and exclusive creation.
- [ ] **M3.1a.1 · FTPS and the new file manager** — **Built.** FTPS with certificate checks and pins, a transfer queue, reviews for delete and recursive permissions, and a text editor. No real FTP or FTPS server has been used.
- [x] **M3.1b · Browser folder navigation** — clickable path segments, a filter and a list that draws only the visible rows.
- [ ] **M3.1c · File operations** — done on the web: rename, move, permissions and delete with a review. Open: copy on the server, the same checks on a real desktop, and permission errors and broken links against real servers.
- [x] **M3.2a · Drop upload** — drop files or folders into a folder. The transfer is planned first and conflicts are asked before anything is overwritten.
- [x] **M3.3a · Conflict actions** — support skip, explicit replacement and cancellation of remaining work. FTP has no exclusive create.
- [x] **M3.3b · Keep both** — choose a numbered sibling for SFTP file conflicts on desktop and web. Skip occupied names and symlinks, require exclusive creation and lock the destination of a paused batch.
- [ ] **M3.3c · Full preview** — check available space on the server and preflight the entire tree. Add merge choices. Show a separate deletion list for full directory replacement. Reject stale destinations.
- [ ] **M3.4 · Transfer engine** — done: recursive SFTP transfers and folder download as a tar file. Open: unpack on the server where supported, probe remote capability, verify results and test a host with no archive tools.
- [ ] **M3.5 · Jobs** — done: a queue with progress, cancellation and bounded concurrency. Open: resume of partial transfers, reporting of unknown outcomes after a restart and SCP compatibility.
- [x] **M3.6a · SSH tunnels** — save local, remote and dynamic SOCKS profiles, show the listening machine, require review, detect conflicts and release listeners on normal exit. The built-in engine is the default and system OpenSSH a choice. Verify all three modes against an authenticated loopback echo fixture. See the [Network plan](NETWORK.md).
- [x] **M3.6b.1 · Built-in forwarding on Linux** — all three kinds forward through OpenSSH. A changed key is refused, and a denied forward and reconnect are covered with an embedded server. [Checks](VERIFICATION.md#built-in-ssh-engine)
- [ ] **M3.6b.2 · Platform coverage** — verify client readiness messages, changed keys, denied forwarding and server bind policy on Windows, macOS and Linux with both engines. Test abnormal process termination and handle orphaned workers.
- [x] **M3.7a · Terminal at destination** — open an interactive SSH session from the SFTP destination or a saved path. Fail closed if changing to the requested directory fails.
- [x] **M3.7b · SFTP finish actions** — refresh the destination listing after upload. Open Scripts from Files and use the current folder for new scripts. Require a separate Run action and preserve existing script directories.

**Exit check** — drop a nested folder on desktop and in a browser, compare the remote tree after each conflict option, interrupt one transfer, safely recover it and close a tunnel without leaving an orphan listener.

## M4 · Integrated alpha

- [ ] **M4.1 · Vault and recovery** — implement device unlock, headless unlock, backup, restore, rotation, revocation and recovery prompts. Test missing keychains, a lost device and the wrong passphrase. Inspect logs, database and crash reports for secrets.
- [x] **M4.2a · Account & sync** — GitHub App device sign-in, fine-grained token fallback, existing private repository selection, separate passphrase preview, two-device guidance, status, pause, sign-out and optional OS credentials. See the [setup guide](GITHUB-SYNC.md).
- [x] **M4.2b · Automatic workspace sync** — encrypted v3 settings, profiles, script definitions, remote bookmarks, SSH tunnels and VPN definitions. Watch local changes, fetch periodically, withhold publication on conflicts and preserve reviewed execution boundaries.
- [x] **M4.2c · Managed sign-in** — register the public GitHub App, bundle its device-flow client ID and set up or reuse the personal private repository. Verify CLI-assisted creation, one-repository installation and an unpublished preview on GitHub. See [Account & sync](GITHUB-SYNC.md).
- [x] **M4.2d · Sign in without GitHub CLI** — open GitHub and copy the device code from one button on desktop and web. Detect the approved installation without another create request. Verify encrypted publication and automatic return sync through GitHub with [two independent Linux processes](VERIFICATION.md#live-encrypted-sync-without-github-cli).
- [ ] **M4.2e · Additional onboarding checks** — repeat on separate physical computers. Provide an installation repository list, selective categories and cross-platform credential-store recovery tests.
- [x] **M4.2f · Optional OAuth setup** — register rs-termix Automatic Sync, explain the broader grant and retain the restricted default. [Verify live private repository creation](VERIFICATION.md#automatic-repository-setup-with-oauth), reject unexpected scopes, bind the repository identity and exercise encrypted sync between login methods.
- [x] **M4.2g · Encrypted layout sync** — share named layouts through SQLite and GitHub, migrate old browser saves, merge by name, block conflicts and keep the last deletion across restarts. [Verification](VERIFICATION.md#layout-sync-and-startup-restore)
- [ ] **M4.3 · Sync durability** — persist an outbox, base and revision. Add field-level review, tombstones, atomic commits, race recovery and history-rewrite detection. Test two offline editors, delete versus edit, interruption after publication and rotation of the vault key.
- [x] **M4.4a · Provider choice** — desktop and web offer dedicated DeepSeek and compatible API destinations, reviewable count previews, Stop and independent prompts. See the [AI and MCP plan](AI-MCP.md).
- [ ] **M4.4 · AI adapters** — support DeepSeek, OpenAI and Anthropic with streaming, cancellation, explicit context, error states and local retention settings. Run a provider matrix with mocks and separately authorized live accounts.
- [x] **M4.5a · Local clients** — use installed Codex and Claude Code with their existing sign-ins, restricted options and clean working directories. Browser access needs `--enable-ai-runners`. Exercise both CLIs with a mock service and test child cleanup.
- [ ] **M4.5 · Subscription runners** — launch official Codex app-server and Claude Code on demand. Exercise supported sign-in, sign-out, plan restrictions and unavailable binaries. Show effective tool permissions before launch.
- [x] **M4.6a · Inventory scope** — copy Claude JSON or Codex TOML, expose `workspace_summary` in summary-only mode, support bounded `search_hosts` and `list_hosts` when allowed, and reject out-of-scope calls.
- [ ] **M4.6 · MCP server** — bridge stdio to the owning runtime and add authenticated Streamable HTTP. Add scoped host, file, job, snippet and tunnel tools. Test token audience, expiry, revocation, restricted paths, truncated responses and cancellation.
- [ ] **M4.7 · MCP client** — allow the assistant to use explicitly selected external MCP servers. Separate tool descriptions from instructions. Require independent user approval for side effects and block escalation through tool output.
- [ ] **M4.8 · Adversarial acceptance tests** — include malicious terminal output, prompt injection in a file, a changed target after approval, a denied command and a second user's job ID. Confirm all denials leave the target unchanged.

**Alpha gate** — import a Termix test catalog, connect to a bookmarked path, split the view, approve an assistant diagnostic, inspect the same host through MCP, transfer a folder with a conflict and see the synced inventory in a browser on another device. Record exact builds and results.

## M5 · Desktop and web beta

- [x] **M5.0 · Package pipeline** — configure the [desktop matrix](../.github/workflows/desktop.yml) for Windows x64, Linux x64 and both Mac architectures. Test archive permissions, contents, checksums and isolated CLI startup on compatible runners.
- [x] **M5.0a · Manual release workflow** — add build-only, draft, prerelease and publish choices. Verify six packages, combine checksums and reject duplicate release tags. See the [release guide](../packaging/README.md).
- [x] **M5.0b · Direct downloads** — publish standalone Windows, Linux and Mac executables alongside the six packages. Test each binary against its archived copy, link it in the release notes and include it in the combined checksum file.
- [ ] **M5.1 · Windows** — build an x64 installer. Test portable launch, key storage, PTY resize, install, upgrade and uninstall on a clean VM.
- [ ] **M5.2 · Linux** — install the Debian/Ubuntu x64 `.deb` and Fedora x64 `.rpm` on clean systems. Check secret service availability, Wayland, X11, file pickers and drag-and-drop. Evaluate an AppImage.
- [ ] **M5.3 · macOS** — build and test Intel and Apple Silicon targets. Validate entitlements, keychain prompts, signing, notarization and updates on each architecture.
- [ ] **M5.4 · Gateway** — publish Linux x64 and ARM64 binaries with embedded UI and a container. Verify TLS, proxy headers, WebSocket upgrades, backup and restore, session limits and deployment without Node.
- [ ] **M5.5 · Web** — validate current Chrome, Firefox, Edge and Safari, including touch layouts, slow networks, paste, large downloads and fresh login after expiry. Keep credentials and session output out of service-worker caches.
- [ ] **M5.6 · Releases** — generate checksums, dependency notices, an SBOM, signed updates and rollback instructions. Measure performance and size against the [budgets](ARCHITECTURE.md#6-delivery-and-performance). Document any misses.

**Beta gate** — publish a tested platform matrix. A clean machine on each supported target must install, migrate, connect, transfer, update and restore successfully.

## M6 · iOS, iPadOS and Android

- [ ] **M6.1 · Gateway client** — ship mobile navigation, touch selection, terminal modifier keys, safe areas, hardware keyboards, file pickers and reattach on resume. Test a phone and tablet on each OS.
- [ ] **M6.2 · Device security** — integrate platform secure storage and biometric unlock. Redact app-switcher previews, clear cached data on logout and test device revocation.
- [ ] **M6.3 · Sharing and transfer** — add OS share targets, document-provider access, progress, interruption recovery and clear background limits.
- [ ] **M6.4 · Direct SSH** — evaluate foreground Rust connections with native key access on both platforms. Test sleep, network changes, forced termination and reconnect. Offer gateway persistence where background operation is unavailable.
- [ ] **M6.5 · Distribution** — test internal iOS and Android builds on physical devices. Review permissions, accessibility and privacy disclosures before store submission.

**Exit check** — move between Wi-Fi and cellular during a gateway session, recover it on resume and send a file from another app without losing the original.

## M7 · Optional extensions
- [ ] **M7.1 · Monitoring** — **Built.** The dashboard shows a server's load on request, or keeps watching it after you turn **Monitor** on. Not tested against a real server; idle CPU and traffic are not measured.
- [ ] **M7.2 · Containers and automation** — follow the [Docker and infrastructure plan](INFRASTRUCTURE.md) for local and SSH engines, backup, recovery and reviewed service updates. Treat access to the container socket as privileged.
  - [x] **M7.2a.1 · Docker inspection** — use the selected machine's default engine on desktop and web, list containers and images, read bounded logs and prepare an editable AI diagnosis. See the [operator guide](DOCKER.md).
  - [x] **M7.2b.1 · Image archives** — stream workstation, SSH server or dual copies with SHA-256 checks, review image loads, support cancellation and allow browser downloads on supported clients.
  - [x] **M7.2c.1 · Reviewed actions** — start, stop and restart by container ID, pull a reference or save a single tagged image before pulling. Reject changed targets, failed backups and moved tags during the combined action.
  - [ ] **M7.2a.2 / b.3 · Recovery qualification** — done: a free-space warning before a backup. Open: quota checks, interruption and low disk space with disposable engines, different operating systems and a durable history without secrets.
  - [x] **M7.2b.2 · Named volume archives** — stream verified Docker volume copies to one or both destinations, require explicit consent for live writers and restore only to new volumes.
  - [x] **M7.2c.2 · Service updates** — discover single-file Compose services, resolve the tracked tag, pin the reviewed digest, save the running image, replace the selected service and verify health. Support automatic recovery and reviewed manual rollback.
  - [ ] **M7.2c.3 · Broader recovery** — replicated services and multi-file projects are shown with the reason they cannot be updated. Open: qualify them, manage retained images, validate application-specific backups and test recovery when an engine goes offline during replacement.
  - [ ] **M7.2d · Docker manager** — **Built.** Engine choice, containers, images, volumes, networks, Compose projects, clean-up, backups, logs, stats and container shells ([guide](DOCKER.md)). No real Docker or Podman engine has run the new code.
- [x] **M7.3a · OpenConnect profiles and Linux adapter** — edit metadata on desktop and web. Delegate Linux activation to NetworkManager using a temporary per-user connection. Verify argument construction offline and exercise success, failure, cancel and cleanup using a simulated helper.
- [ ] **M7.3b · Live VPN qualification** — done on Linux: real tunnels to ocserv and OpenVPN servers in Debian 12 and 13 containers, apart from two unsteady bookworm cases ([results](VERIFICATION.md#vpn-stage-3)). Open: authentication agents, vendor gateways, a real desktop session, DNS and route restoration with systemd-resolved, IPv6, SELinux enforcing, crash recovery and OS permission denials.
- [x] **M7.3b.1 · One-click connect** — OpenVPN and OpenConnect profiles, added as a server or an imported `.ovpn` file, connect with one switch on desktop and web. Linux containers only.
- [x] **M7.3c.1 · Windows and macOS VPN preview** — use a per-session helper for the tunnel, native credential stores, verified peer fingerprints, reconnect and forget in desktop and web. Keep credentials and trust device-local. See [setup](NETWORK.md#connect-a-system-vpn). The stage 3 changes for these systems, including OpenVPN, are built but not verified: nothing there has been run.
- [ ] **M7.3c.2 · Signed helper qualification** — sign and verify the Windows and macOS helpers, exercise real UAC and administrator approval and test live VPN routing, DNS and crash recovery on Windows and both Mac architectures.
- [x] **M7.3c.3 · VPN setup preview** — [build installers](../packaging/README.md#vpn-setup-preview) with OpenConnect, register Windows and macOS on-demand services at install, and install Linux NetworkManager dependencies in the same package transaction. Probe setup without contacting a gateway. Preserve portable builds. The stage 3 OpenVPN bundling on Windows and macOS is built but not verified.
- [ ] **M7.3c.4 · Distribution review** — verify source and notice coverage for every bundled component, including the Windows runtime DLLs. Test a signed installer upgrade and removal on each supported desktop before enabling distribution.
- [x] **M7.3d · Simple Linux VPN sign-in** — GlobalProtect with username and password entry, explicit certificate decisions and disconnect on desktop and web. Verified with real OpenConnect against a loopback portal. Live routing qualification stays in M7.3b.
- [x] **M7.3e · Remembered VPN login** — opt in to saving the password and verified fingerprints independently in the Linux OS keyring. Reconnect or forget on desktop and web. Test restart, certificate replacement, failed login and keyring availability with a private Secret Service. Keep credentials and trust out of sync.
- [ ] **M7.4 · Parity review** — compare the current Termix core and selected plugins against the user's actual workflows. Track gaps, demand and operating cost independently before accepting each extension.
- [ ] **M7.5 · Infrastructure projects** — follow the [Projects guide](PROJECTS.md) and [workflow plan](INFRASTRUCTURE.md#3--a-visual-workflow-across-tools).
  - [x] **M7.5a.1 · Folder and GitHub sources** — local checkouts, SQLite recent paths, inert discovery, visual fields and source, before/after review, guarded saves and AI drafts on desktop and web.
  - [x] **M7.5b.1 · Local Terraform** — review init and validation, inspect redacted plan actions, recheck inputs and saved plan bytes before a separately approved apply. Checked with stand-in tools.
  - [ ] **M7.5b.3 · One-click plan** — **Built.** After you trust a project once, one click runs init when needed and plans; apply still needs its own approval. Not run with a real Terraform.
  - [x] **M7.5c.1 · Local Ansible controller** — review syntax and check runs with inventory, limit and tags, show numeric recap, require a matching check before a live run.
  - [x] **M7.5a.3 · Run output and control** — show redacted tool output, cancel a run and report installed tools on desktop and web. Verified on Linux with stand-in tools.
  - [ ] **M7.5a.4 · Cancellation on other platforms** — verify stopping a tool on Windows and macOS.
  - [ ] **M7.5a.2 · Project lifecycle** — attach SSH folders and remote runners, support commit selection, review pulls and publish changes to an explicit branch or PR.
  - [ ] **M7.5b.2 · Terraform scope** — verify account and workspace identity, show a resource dependency graph and sensitive-aware attribute changes.
  - [ ] **M7.5c.2 · Ansible targeting** — show resolved host and task lists, structured events, staged approvals and interrupted-run recovery.
  - [ ] **M7.5d · Workflows** — add ordered Docker and project steps, durable redacted run history and scoped MCP proposals.

**Exit check** — disabled extensions add no listeners, active sessions, privileged helpers or recurring polling to the base application.
