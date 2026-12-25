# rs-termix

A local-first SSH workspace in Rust and SQLite. The goal is to move daily Termix workflows to a fast desktop and browser app while keeping control of profiles, credentials and server access.

**Desktop and web preview** · Launch the Slint desktop with no arguments, or run `rs-termix serve --enable-terminal` for the embedded browser workspace. Both use the same SQLite profiles and a built-in SSH engine, with system OpenSSH as a per-host fallback. The engine is in source builds and not yet in the v0.3.1 downloads. Keep your current Termix installation for account management, plugins and scripts you have yet to migrate.

[Architecture](docs/ARCHITECTURE.md) · [Roadmap and Codex tasks](docs/ROADMAP.md) · [Termix migration](docs/TERMIX-IMPORT.md) · [GitHub sync](docs/GITHUB-SYNC.md) · [Contributor checks](AGENTS.md)

![Slint desktop dashboard showing grouped synthetic SQLite profiles and host actions](docs/images/desktop.png)

[Browser workspace](docs/images/workspace.png) · [Phone layout](docs/images/workspace-mobile.png) · [Split SSH terminals](docs/images/desktop-split.png) · [File manager](docs/images/desktop-files.png) · [Docker guide](docs/DOCKER.md) · [Linux measurements](docs/VERIFICATION.md)

## What works today

| Capability | Current scope |
| --- | --- |
| Dashboard | Connect, browse files, open saved scripts or edit a profile from its row. On narrow desktop windows, select a host in the sidebar to reach Scripts. Opening Scripts leaves commands waiting for review |
| [Workspace tabs](#switch-and-split-tabs) | Arrange up to four panes, drag tabs, sync named layouts and optionally reopen your last workspace. Keep AI open while switching tools |
| [SSH connections](#connect-to-a-server) | Enter an address, user and password or private key, then **Save & Connect**. Terminals, files, tunnels and Docker share the built-in engine, with first-use host key trust and automatic reconnect |
| [SSH private keys](#attach-an-ssh-key-to-a-host) | Paste a private key or select a PEM or OpenSSH file when adding or editing a host. Attachments are encrypted on the runtime machine and excluded from GitHub sync |
| Browser workspace | Switch between Dashboard and Homepage. Keep the host tree, Quick Connect or Connections beside the current tab. Search hosts and actions from the command palette |
| Sidebar | Hover over the left icons to reveal labels. Collapse the host list for more terminal space and preview it by hovering. Pin the navigation labels on wide windows |
| Profiles | Create, edit, delete, search, pin and organize SSH destinations in SQLite. Filter by tag, expand nested folders and copy a shell-quoted SSH command |
| Termix migration | Preview a host JSON export or plaintext user export. Optionally attach SSH keys to new hosts and repair matching profiles without duplicates. Skip passwords and unsupported routes |
| Native workspace | Slint software rendering, profile editing and search, Quick Connect, SSH tabs, adjustable horizontal and vertical splits, scrollback, clipboard, AI chat and MCP setup |
| Folder shortcuts | Save SFTP directories per host in SQLite. Reopen them in Files or start a terminal there on desktop and web |
| One-click scripts | Review a saved command, optionally fill in inputs and run once in a separate SSH tab. Start a new script from an SFTP folder |
| SSH tunnels | Save, review, start and stop local, reverse and dynamic SOCKS forwarding in Network. The listening address requested is always 127.0.0.1 |
| [VPN](#manage-tunnels-and-vpns) | OpenVPN and OpenConnect in source builds: add a server or import a `.ovpn` file, then one switch. Real tunnels tested on Linux in containers only. Windows and macOS compiled only |
| [Docker](docs/DOCKER.md) | Manage containers, deploy one Compose service with health checks and image rollback, and back up images or named volumes locally, on an SSH server or both |
| [Projects](docs/PROJECTS.md) | Browse a folder or GitHub checkout, edit Terraform and Ansible in forms or source, review changes and execute installed tools on the runtime machine |
| File manager | Browse folders, create directories, download files and stage uploads. Keep both copies of an SFTP file when names collide. Filter and page through large listings in the browser. Transfers allow up to 8 MiB per file |
| Browser terminals | Opt in to SSH through xterm.js. Open a saved host in one click or a temporary Quick Connect destination, split up to four tabs and disconnect individually |
| [MCP on main](docs/AI-MCP.md#connect-an-mcp-client) | Copy a local Codex or Claude Code configuration for workspace counts, with optional read-only host listing and search |
| [AI on main](docs/AI-MCP.md) | Choose Codex, Claude Code, DeepSeek or a compatible API. Review an editable Docker or infrastructure draft, preview workspace counts or stop a request. |
| [Account & sync](docs/GITHUB-SYNC.md) | Restricted GitHub App or automatic OAuth setup, encrypted workspace sync and optional OS credential storage on desktop and web |

Download a standalone executable from [Releases](https://github.com/iharshr/rs-termix/releases). Run the Windows x64 `.exe` directly. On Linux x64 and Mac (Intel or Apple Silicon), give the downloaded file execute permission with `chmod +x` before launching it. The same release offers Fedora and Debian packages, portable archives and Mac `.app` bundles. See the [package guide](packaging/README.md) for launch instructions and the [manual release workflow](https://github.com/iharshr/rs-termix/actions/workflows/desktop.yml).

A remotely accessible gateway, archive transfers, integrated provider sign-in, mobile apps and signing the Windows and macOS VPN helpers are tracked in the [milestones](docs/ROADMAP.md). This preview has no multi-user or internet-facing deployment mode.

## Run the local preview

Use a recent stable Rust toolchain with the 2024 edition, a C compiler for bundled SQLite, Node.js LTS and npm. The built-in engine needs no SSH client. Hosts set to system OpenSSH need it on the machine running the app. The example commands use a Unix shell.

```sh
npm --prefix apps/web ci
npm --prefix apps/web run build
cargo build --locked --release -p rs-termix
./target/release/rs-termix desktop
```

Launching the binary without a subcommand opens the same native window. Local desktop mode starts no HTTP listener. The optional browser mode uses the embedded Svelte and xterm.js bundle. For a headless build add `--no-default-features` to the Cargo command.

```sh
./target/release/rs-termix serve --enable-terminal
```

Open the **complete URL printed by the process**, including its temporary token fragment. The UI removes the fragment from the address bar and retains the token in the tab's session storage. Treat the startup link as a secret. Restarting the process changes it. Use plain `serve` to keep terminals, VPN activation, Projects, sync and Docker disabled. Add `--port 0` to choose a free local port.

The release executable embeds the web assets at compile time. It can run outside the checkout without Node or a separate web server. A Rust-only development build without `apps/web/dist` shows a minimal fallback page. Rebuild the web assets and then the Rust binary after UI changes.

The HTTP server binds to `127.0.0.1`. Use the exact printed address. Never forward or publicly expose this preview. Terminal access can use the SSH agent and default identity files of the account running rs-termix. Neither engine reads SSH config files or forwards your agent, and both check host keys. Verify fingerprints independently. Closing the socket ends that session.

The CLI stores the database at `$XDG_DATA_HOME/rs-termix/hosts.sqlite3`, then under `%LOCALAPPDATA%` if defined, otherwise under `~/.local/share/rs-termix/`. Use `--db PATH` before the subcommand to select a different database. Protect this file and its backups. Profile metadata is plaintext locally.

On Windows the release desktop build opens no console window. Commands started from a terminal write to that terminal, but the shell may not wait for them. Use `start /wait` in `cmd` or `Start-Process -Wait` in PowerShell when the order matters. This behavior has not been verified on Windows.

## Connect to a server

1. Choose **+** in Hosts, or **Add Host** on desktop. Enter the address, username and port. The name is optional.
2. Under **Authentication** choose one:
   - **Private key** — paste a key or choose a file, with its passphrase if it has one.
   - **Password** — type it now, or leave it empty to be asked when connecting.
   - **Ask every time / agent** — your SSH agent and default keys are tried, then you are asked for what the server needs, including one-time codes.
3. Choose **Save & Connect**. It saves the host and opens a terminal.
4. On first contact rs-termix shows the server's key type and fingerprint. Compare it with one from a source you trust, then choose to trust it or cancel. The prompt says when your `~/.ssh/known_hosts` has the same key, and warns when it has a different one.

**Test connection** signs in without opening a terminal. In the browser it saves pending changes first.

**One click.** After that, **Connect** on a saved host opens it directly. rs-termix still stops to ask for an unknown host key, a changed key, a saved destination that differs from the one last used on this device (for example after sync), a browser Quick Connect, and before destructive actions.

**Remembered passwords.** Tick **Remember on this device** to store a password or key passphrase in the OS keyring: Secret Service through `secret-tool` on Linux, Credential Manager on Windows, Keychain on macOS. It is saved only after a successful sign-in, stays on this machine and is never synced. Without it, or without a keyring, the secret is held in memory until rs-termix stops. Remove it with **Forget saved password** or **Forget saved passphrase** in the host editor. Changing the server, port or username, or deleting the host, detaches it.

**Host keys.** Accepted keys are kept in the rs-termix database on this device, shared by saved hosts with the same address and port, and never synced. `~/.ssh/known_hosts` is only read. A changed key is refused. If the server's administrator confirms the change, choose **Forget old key…**, check both fingerprints and confirm. The next connection asks again. With `--known-hosts FILE`, only that file is trusted: unknown and changed keys are refused without a prompt.

**Reconnect.** When a connection drops, a terminal retries after 1, 2, 5, 10, 20 and 30 seconds, then waits for Enter. The new shell starts in the same starting folder, below the old output. Nothing typed while disconnected is sent. A shell that exits normally stays ended, and saved scripts are never run again. Tunnels retry until you stop them. Files retry a listing or download once and never repeat a change that may have started. Docker does not retry. A reconnect never asks a question by itself, so a server that needs a one-time code waits for you.

**Engine.** Each host uses the built-in engine unless **SSH engine** is set to system OpenSSH. `--ssh-engine builtin` or `system` before the subcommand overrides every host. rs-termix never switches engines on its own. With system OpenSSH, questions appear inside the terminal, saved passwords are not used, files, tunnels and Docker need a key or agent, trust lives in `~/.ssh/known_hosts`, and there is no automatic reconnect.

**Not supported yet:** jump hosts and ProxyJump, SSH config files, FIDO and smart-card keys, OpenSSH user and host certificates, agent and X11 forwarding, GSSAPI, SHA-1 `ssh-rsa` and other legacy algorithms, PEM keys encrypted with AES-256, encrypted `EC PRIVATE KEY` files and PuTTY `.ppk` files. System OpenSSH can still use some older key encryption formats. It does not add jump hosts or SSH config. RSA client keys rely on a library with a known timing advisory (RUSTSEC-2023-0071), so prefer Ed25519. The [transport decision](docs/ARCHITECTURE.md#transport-decision-m07) records what has been tested.

## Upgrades and database backups

The database records its schema version. Before a newer rs-termix upgrades an existing database, it saves a verified copy beside it, named like `hosts.sqlite3.v0-<UTC time>.bak`. After a successful upgrade it keeps the newest copy for each older schema version and up to three copies in total, or more if there are more versions. These copies exist only for upgrades and are no substitute for your own backups. They contain the whole database in plaintext apart from the encrypted key attachments. An older database from a preview release is upgraded in place with its host IDs.

A database written by a newer schema is refused and left unchanged. Update rs-termix to open it. Errors distinguish a busy database, a damaged file, missing permissions and a full disk. A damaged-database message names the latest automatic backup if there is one. Nothing is restored automatically. To restore, stop every rs-termix process, move the database and any `-wal` and `-shm` files with the same name aside, then copy the backup to the original database name. Changes made after the backup are lost.

The database uses SQLite's write-ahead log, so keep it on a local disk. Close rs-termix before copying the file yourself. Only one `desktop` or `serve` process can use a database at a time. Other commands, such as `mcp`, are not blocked.

## Logs and diagnostics

rs-termix writes a log to `logs/` beside the database, rotating at 1 MiB with two older files. Processes that share a data directory coordinate rotation through a lock file, so one does not overwrite another's history. A crash saves a report there and the five newest are kept. Records pass through a filter that removes private key blocks, passwords, tokens and URL credentials. The filter is best-effort. Set `RS_TERMIX_LOG` to `error`, `warn`, `info`, `debug`, `trace` or `off`, or add `--verbose`.

```sh
./target/release/rs-termix diagnostics
./target/release/rs-termix diagnostics --output report.txt
```

**Account & sync** offers **Export diagnostics** on desktop and **Download diagnostics** in the browser. An authenticated browser runtime returns the same text from `GET /api/diagnostics`.

`diagnostics` collects the version, system, installed tool versions, database size and header details, the latest crash report and the end of the log. It works when the database is locked or damaged and writes only to a new file. Nothing is sent anywhere. The report can include local paths, your account name and host details from error messages, so read it before sharing.

## Attach an SSH key to a host

Use [v0.3.1](https://github.com/iharshr/rs-termix/releases/tag/v0.3.1) or later for per-host keys and saved workspaces.

1. Open **Hosts → +** or **Edit**. Enter the hostname or IP, username and SSH port. Leave the display name blank to use the address.
2. Under **Private key** on desktop, copy the whole private key including both delimiter lines and click **Paste key**, or use **Choose key file…**. In the browser, paste into **Paste private key** or choose a file. A status message confirms the selection without displaying the key.
3. For an encrypted key, enter the passphrase now or when asked. Choose **Save & Connect**.

Use one UTF-8 PEM or OpenSSH private key up to 64 KiB. Attaching a key the built-in engine can read needs no OpenSSH tools. Other formats are checked with the system `ssh-keygen`. Keep the original in a safe place. Each device needs its own attachment. Only the machine running rs-termix stores it. The browser sends pasted or chosen key material to that local runtime when you save. Clear your clipboard after pasting.

Renaming, pinning and moving a host preserve the attachment. Editing the username, address or port clears it unless you attach a new key in the same edit. To stop using it, choose **Remove** and save. An explicit launch option `--identity-file` overrides per-host keys for that process. Terminals, files, tunnels and Docker use the same key. With the built-in engine a passphrase can be typed once or remembered. With system OpenSSH, background operations need a key in your agent.

## Switch and split tabs

Open **AI** in the header to dock the assistant on the right. Expand it for more working space or close it and reopen it to resume a draft. The panel stays available across tools without using a tab or split pane. **Sign in** opens Account & sync. Start the browser runtime with `serve --enable-terminal --enable-sync` for SSH and GitHub login.

- **Desktop** — Select a tab, then Shift-click up to three other tabs. Each selection immediately adds a pane. Shift-click a selected tab to remove it from the split. Click any tab normally to show it alone. Drag the dividers to resize.
- **Browser** — Select a tab, Shift-click one to three others and choose **Split selected tabs**. On a touchscreen choose **Select multiple tabs** first. Drag either divider or focus it and press the arrow keys. Choose **Exit split view** to return to one pane.
- **Files and Scripts** — Open these tools from each host’s dashboard row. Each host has separate tabs, with independent paths, upload selections and script drafts. Click inside a terminal to send input to that session.
- **Reorder and close** — Drag a tab by its title or focus it and use Alt+Left or Alt+Right. Reordering leaves active panes in place. Desktop keeps Dashboard pinned. Closing a terminal with its × ends that connection.
- **Layouts** — Open **Layouts** in the header, enter a name and save. On a narrow browser window, use the **All tabs** chevron. Reuse the name to update the arrangement. Restoring a layout preserves other open tabs and brings back tab order, visible panes, split settings and assistant visibility. Missing or changed hosts are skipped. Restored terminals wait for **Connect** unless the session is already open.

- **Reopen on startup** — In **Layouts**, enable **Restore last workspace on startup**. Desktop remembers your arrangement when you close the window. Web remembers it in this browser at the same URL and port. Turn the switch off to clear that copy and start with Dashboard. This setting and the unnamed workspace stay on this device.

Desktop and web share named layouts through SQLite. With [encrypted GitHub sync](docs/GITHUB-SYNC.md#saved-layouts) enabled, a save, update or deletion also travels to your other devices. **Update all clients before syncing your first named layout.** Older builds cannot open a vault containing layouts. You can keep 32 names with up to 100 tab definitions each.

Layouts include saved host identifiers and connection metadata. They exclude private keys, terminal contents, script text, drafts, queued files and Quick Connect destinations. Saved scripts sync separately. [See the layout picker](docs/images/layouts.png).

![Native four-pane workspace with independent Files and Scripts for two synthetic hosts](docs/images/workspace-four.png)

[See the expandable assistant beside two connected terminals](docs/images/workspace-tabs.png)

## Expand or collapse the sidebar

On desktop and web, hover over the left icon strip to see the action names. Click the **‹** chevron beside Hosts or Quick Connect to give that space to the workspace. Hover over the icon strip again to preview the collapsed sidebar. Move into the preview to use it, or move away to dismiss it. The preview leaves the terminal size unchanged.

To keep the panel open, use the **›** chevron inside the preview or the sidebar button beside the tabs. In windows at least 1,100 pixels wide, the pin near the bottom of the strip keeps navigation labels visible. Select it again to return to compact icons. These choices last for the current window. On phones, tap a navigation icon to open the drawer.

## Use the native workspace

Click **+ Add Host**, **Import Termix** or **Quick Connect**. Search by host, user, address, folder or tag. Click the terminal icon on a dashboard row to start SSH. Click the host name in the sidebar for edit and pin actions. A temporary Quick Connect destination is saved only if you choose **Save as Host**.

With a terminal active, the split button in the top right reuses another open terminal, or opens a second SSH connection when there is only one terminal. Use Shift-click to pair specific tabs without connecting again. Click a pane to focus it. Use `Ctrl+Shift+C` for the visible screen and `Ctrl+Shift+V` to paste. A lost connection shows a banner and reconnects as described above. A disconnected session leaves a readable tab. The native preview supports twelve terminal tabs and four visible panes.

Use **AI assistant** for a typed message and **MCP integration** to copy the stdio client configuration for this executable and database.

## Work with Terraform and Ansible

Choose **Projects** on desktop or start the browser workspace with `rs-termix serve --enable-projects`. Enter an absolute folder on the runtime machine or a GitHub `owner/repo` and optional branch. A GitHub connection creates a local copy. Browse files without running code. Edit individual fields or switch to source, then compare the before and after versions before approving the save.

Both views show redacted tool output, can cancel a run and report which tools are installed.

Only run projects you trust. Terraform applies the reviewed saved plan. Ansible runs require a successful check with the selected inventory, limit and tags. Even a check may execute code. The AI button prepares an editable summary for chat. See the [Projects guide](docs/PROJECTS.md) for prerequisites, credentials, examples and limits.

## Manage Docker

Build from `main` for this preview. Open **Docker** in the native sidebar or start the browser with `rs-termix serve --enable-docker`. Choose this device or a saved SSH profile. The selected machine needs access to the Docker CLI and its default engine. Docker access is privileged. Keep the browser URL private.

In **Compose**, choose a trusted service and select **Back up & update**. Review the pinned digest and destinations. Approval starts backup, replacement and verification. A failed health check triggers an attempt to restore the previous image. Use **Volumes** for a separate data backup. Restore into a new volume, then check the result before reconnecting an application.

**Images → Back up & pull** leaves running containers alone. In **Containers**, review the AI diagnosis draft before sharing it. See the [Docker guide and screenshots](docs/DOCKER.md) and the [infrastructure roadmap](docs/INFRASTRUCTURE.md).

## Manage tunnels and VPNs

**Tunnels.** Open **Network → Add tunnel**, select a saved host, choose the direction and fill in the ports. Local and dynamic (SOCKS) forwarding listen on this device. Remote forwarding listens on the SSH server. Review it once, then use the switch. With the built-in engine you can accept a new host key and sign in when it starts, and a lost tunnel reconnects. A tunnel on system OpenSSH needs a trusted key and a noninteractive key or agent.

**VPN.** This is in source builds, not in a published release.

1. Choose **Add VPN**. Enter the server, the type, your username and password. Or choose **Import .ovpn** and check the review.
2. Tick **Remember on this device** to store the password in the OS keyring.
3. Choose **Save & Connect**. After that, one switch per VPN turns it on and off.

A lost VPN reconnects without asking anything. **Connect when rs-termix starts** can be set for one VPN. One VPN runs at a time, with a one-click switch to another. A status chip shows the state. On desktop, closing the window keeps rs-termix in the tray while a VPN or tunnel is active (this can be changed).

rs-termix never takes an administrator password, has no kill switch (traffic can leave outside the VPN while it reconnects), no browser (SAML) sign-in and no WireGuard or IKEv2.

| Tested with real tunnels in containers | Simulated sign-in only | Not tested |
| --- | --- | --- |
| OpenVPN, AnyConnect (against ocserv) | GlobalProtect, Fortinet, F5, NC | Pulse, Array, and any vendor gateway |

| System | State |
| --- | --- |
| Linux | Needs NetworkManager and its plugins. Tested in Debian 12 and 13 containers, not yet on a real desktop session |
| Windows | Compiled only, never run. Not available to end users until the installer is signed and reviewed |
| macOS | Type-checked only, never built or run. Not available to end users until the package is signed and reviewed |

The browser needs `rs-termix serve --enable-vpn`. The VPN affects the computer running rs-termix, including other programs on it. `rs-termix --check-vpn` checks the installed VPN files without connecting. Closing a browser tab leaves connections active.

Workspace sync carries the definitions. Passwords, keys, certificates and saved trust stay on the device. The [VPN and tunnel guide](docs/NETWORK.md) has the details.

## Save a working directory

Open **Files** for a saved SSH host, browse over SFTP and choose **Save folder**. Each host can have up to 64 folders. In **Saved folders**, choose **Files** to browse or **Terminal** to start SSH in that folder. The **×** beside a bookmark removes the shortcut and leaves the remote directory intact.

Use **Terminal here** on desktop or **Open terminal here** in the browser to work in a folder without saving it. In a browser terminal, the folder icon returns to the host's Files tab. If you closed that tab, the starting directory is prefilled for review. The path describes where the session started. The app does not track subsequent shell commands.

Folder shortcuts need a remote POSIX shell with `/bin/sh` and the same paths in SSH and SFTP. If changing directories fails, the shell exits. A server with SFTP-only access or a separate SFTP root may have different paths. Regular SSH sessions and Quick Connect still open normally.

Desktop and browser share bookmarks when they use the same SQLite database. [Encrypted GitHub sync](docs/GITHUB-SYNC.md) carries saved remote folders between databases. Renaming a host preserves its bookmarks and local scripts. Deleting it or changing its address, port or username clears them.

[Desktop folder shortcuts](docs/images/desktop-folders.png) · [Browser file manager](docs/images/web-folders.png)

## Run a saved script

1. Expand a saved host, choose **Scripts** and click **New script**. In Files, **Scripts** or **Open scripts** uses the displayed SFTP directory as the default for new scripts. Existing scripts keep their saved directory.
2. Name the script and enter a command such as `df -h`. Leave the working directory empty to start in the remote login directory. You can also choose a saved folder. Click **Save script**.
3. Select the script to see the destination and exact command. For a script without inputs, one click on **Run script** starts a separate SSH tab. For a parameterized script, enter all values and check the preview first. In the browser choose **Preview script** after entering values.

For example, save this two-line script with the name **Project status**. It asks for a label before each run.

```sh
printf '%s\n' "$RS_label"
pwd
```

The app recognizes up to four distinct `$RS_name` or `${RS_name}` references in first-use order, including references in comments and quoted text. Use 1–32 ASCII letters, digits or underscores after `RS_`. The app supplies each value through a quoted assignment. Double-quote the variable when using it in the script. Values are single lines of up to 512 bytes. Each host supports 64 scripts, each with up to 8,192 bytes of shell source.

**Only save commands you trust.** Scripts run under the remote account using `/bin/sh` and may change or delete files. A failed directory change stops the script. Output and the exit status appear in the tab. If the connection drops, check the remote outcome before running again. Reconnecting opens a plain SSH shell. Uploads, imports, AI and MCP never launch these scripts.

Saved scripts are readable in local SQLite and included in encrypted workspace sync. Script inputs are used for that run and excluded from the database and sync. Commands and values can appear in process arguments, so keep credentials out of both. You can manage scripts in catalog-only browser mode, but running requires `--enable-terminal`.

[Desktop script preview](docs/images/desktop-scripts.png) · [Browser script preview](docs/images/web-scripts.png)

## Transfer files

On desktop, drop files or a folder into the workspace and choose the target. To browse first, use the folder icon beside a saved host. In the browser, expand a host and choose **Files**, then drop into the transfer area. Choose the remote folder and use **Go** or **Refresh** to check it. The browser shows up to 50 entries at a time. Its filter searches the whole listing.

You can switch folders while staging files. Once you confirm an upload, the destination stays fixed for the batch. On an SFTP file conflict, choose **Keep both** to create a numbered sibling such as `notes (2).txt`, **Replace** to overwrite that file, **Skip file** to move on, or cancel the remaining queue. Completed entries stay on the server. Keep both tries up to 100 names and stops if it cannot create the new file exclusively. It applies to individual files within a folder.

- **SFTP** uses the saved host port and the same sign-in, host keys and prompts as terminals. A host on system OpenSSH needs a previously trusted key and a noninteractive identity; encrypted keys then need a loaded agent. To set an isolated identity and trust file, put `--identity-file PATH --known-hosts PATH` before `desktop` or `serve`. These options apply to all sessions in that process.
- **FTP** uses the port of the selected profile. Create a separate profile for an FTP service on a different port. FTP is unencrypted, requires passive mode and uses MLSD for listings. Every FTP upload needs permission to create or replace a file. Use SFTP for sensitive data.
- Each file is limited to **8 MiB**. The native queue permits 512 entries and 64 MiB total. A folder is sent entry by entry. Archive streaming, resume and automatic extraction remain on the roadmap.
- Errors name the cause where it is known, such as an untrusted or changed host key, failed authentication, a refused connection, denied permission or a full disk. A server that stays silent for 60 seconds times out, and any one operation stops after 15 minutes.
- **Replace** over SFTP writes a temporary `.rs-termix-*.part` file beside the target and renames it into place when the server supports that. It writes in place when the server cannot rename that way, or refuses a step needed for the replacement, such as keeping the original's owner or permissions. A replacement made by rename is a new file: it keeps the owner and mode, but not hard links, ACLs, extended attributes or single-file bind mounts. FTP writes in place. An interrupted SFTP replace gets one attempt to remove its temporary file. An interruption can still leave a partial file, so check the destination before retrying.

## Use the browser workspace

The browser workspace follows the [Termix Classic layout](https://demo.termix.site/). The navigation rail changes the sidebar independently of the active tab. JetBrains Mono and Lucide icons ship with the app. See the [web dependency notices](apps/web/public/THIRD-PARTY-NOTICES.txt).

| To do this | In the workspace |
| --- | --- |
| Find a saved host | Press `/` to search by name, address, username, folder or tag. A search reveals matching hosts inside folders |
| Add or change a host | Choose **+** in Hosts or expand the actions beside a host and choose **Edit**. Use a folder path like `Lab/Build` for nested groups |
| Start a one-off session | Choose **Quick Connect**, enter the destination and username, then confirm the connection. **Save as Host** opens an editor if you want to keep the profile |
| Switch tasks | Open another tab. Return to a terminal using its tab or **Connections**. Switching tabs keeps the session running |
| Compare two sessions | Open two terminals and choose the split control in the tab bar. Drag the divider or focus it and press an arrow key. Switch between rows and columns on desktop. Narrow screens stack the panes |
| Reach a command from the keyboard | Press `Ctrl+K` or tap `Shift` twice outside a terminal. Press `Esc` to dismiss the palette |

Dashboard activity lasts for the current page. Saved profiles and open tabs describe local state. The dashboard does not connect to hosts to test reachability. Closing a terminal tab ends that session. Reloading the page ends all the page's terminal sessions. If a saved destination changes, reopen the updated profile. rs-termix asks you to confirm the new destination.

## Migrate from Termix

For profile-only migration use a credential-free host export. On desktop, **Import Termix** opens a JSON picker and shows counts before applying. In the web app, click **Import**, drop the JSON file, review eligible and skipped rows and confirm. The CLI previews by default.

```sh
./target/release/rs-termix import /path/to/termix-hosts.json
./target/release/rs-termix import /path/to/termix-hosts.json --apply
./target/release/rs-termix hosts
```

If an imported host fails to sign in (`The server rejected the sign-in` or `Permission denied (publickey)`) and your working SSH command uses `-i`, attach that same private key in **Edit Host**. On the desktop, the disconnected pane offers **Edit SSH key** and **Retry**. Save first, then retry.

To repair several profiles, reimport the original Termix JSON with key attachment enabled. On desktop, answer **Yes** to **Import private SSH keys?** In the browser, check **Include supported SSH private keys** before choosing the file. From the CLI, add `--include-keys` to both preview and apply. Check the counts before confirming. The importer can attach keys to existing hosts that match the address, port and username. It preserves existing keys and skips duplicate profiles. An export without private keys requires a separate key attachment. Store any credential-bearing export securely, outside your repositories.

The [migration guide](docs/TERMIX-IMPORT.md) has a synthetic example, field mapping, skip rules and an isolated rehearsal. Do not import a live database or commit an export.

## Connect an MCP client

Open **MCP integration** on desktop or **Assistant → MCP** in the browser and copy the configuration for Codex or Claude Code. The generated snippet starts in **Summary only** mode. The local server offers `workspace_summary` for counts. Allow host metadata to add `search_hosts` and `list_hosts`. The unrestricted catalog can contain usernames, addresses, tags and folders. See [MCP setup and permissions](docs/AI-MCP.md#connect-an-mcp-client).

## Configure AI

On the runtime machine, sign in with the native Codex CLI using `codex login` or Claude Code using `claude auth login`. Existing logins work through the official clients. Account limits and billing apply. For DeepSeek, supply `RS_TERMIX_DEEPSEEK_API_KEY` or a session key in the native app.

Choose a provider in **AI assistant**. To allow the same local clients in the browser, run

```sh
./target/release/rs-termix serve --enable-ai-runners
```

Review the destination and edit your prompt before sending. Earlier messages, terminal content and credentials are never added by rs-termix. Provider login and external MCP setup are independent. See the [setup guide, privacy boundaries and next milestones](docs/AI-MCP.md).

## Sign in and sync across devices

Open **Account & sync** in the desktop app. For browser access, launch the runtime with the following switch.

```sh
./target/release/rs-termix serve --enable-sync
```

Choose how to sign in on desktop or web. **Neither option requires GitHub CLI.**

| Sign-in option | First use | GitHub permissions |
| --- | --- | --- |
| **Restricted · GitHub App** (default) | Install [rs-termix-sync](https://github.com/apps/rs-termix-sync) on just `rs-termix-config`. GitHub may ask you to create the repo first. | Administration and Contents read/write on selected repos |
| **Automatic setup · OAuth** | Choose **Sign in with GitHub OAuth** and authorize **rs-termix Automatic Sync**. It creates or reuses your private `rs-termix-config` repository automatically. | GitHub’s [`repo` scope](https://docs.github.com/en/apps/oauth-apps/building-oauth-apps/scopes-for-oauth-apps) grants broad read/write access to accessible public and private repos. The sync client limits itself to your personal sync repo. |

The app copies a one-time code and opens GitHub. Paste that code and approve the selected app. You can switch methods by signing out and back in. Both use the same encrypted file in the default repository.

Enter your sync passphrase, preview and approve. Automatic sync includes navigation and split settings, named layouts, SSH profiles, bookmarks, saved script text, tunnels and VPN definitions. It never starts a connection or runs a command. **Remember on this device** uses the runtime machine's credential store.

If another device deletes or retargets a host that has edits, a private key, scripts or saved folders here, sync [holds that host change](docs/GITHUB-SYNC.md#held-changes) on this device and reports it. Choose **Keep mine** or **Accept theirs** on desktop or web.

Back up your local data and update all devices before migrating. The manual CLI remains available. Use `sync OWNER/rs-termix-config --workspace` for a full preview. Add `--apply` to commit it. The [sync guide](docs/GITHUB-SYNC.md) covers GitHub setup, second devices, legacy CLI behavior, encryption and recovery.

## Verification scope

The Linux checks use synthetic profiles, temporary SQLite databases, mock GitHub and AI responses, an MCP subprocess, headless Chrome and temporary SSH/SFTP servers. The built-in engine is tested against an embedded server and a disposable OpenSSH container. Native tests type into both panes and read the rendered output through the clipboard on a private X display. The system OpenSSH adapter expects `/usr/bin/ssh` on Unix and `C:\Windows\System32\OpenSSH\ssh.exe` on Windows. Two independently authorized processes on one Linux computer also exchanged encrypted test records through real GitHub. VPN tunnels were tested against real ocserv and OpenVPN servers in containers only, never on a real desktop session or a vendor gateway. Separate physical machines, interactive Windows and macOS checks and production deployment require further verification. The built-in SSH engine, its keyring storage, database upgrades, logging and crash reports, the Windows console behavior, held sync changes and the newer error handling have not been verified on Windows or macOS. See [AGENTS.md](AGENTS.md) and the [verification report](docs/VERIFICATION.md).

## Licence

rs-termix is licensed under the [GNU General Public License version 3 only](LICENSE) (SPDX `GPL-3.0-only`). The native desktop uses [Slint](https://slint.dev/) under its GPL-3.0-only option.

Bundled third-party components keep their own licences. See [THIRD-PARTY-NOTICES](apps/web/public/THIRD-PARTY-NOTICES.txt) for the web packages and fonts, and [the font licence](crates/runtime/fonts/OFL.txt) for the font in the native desktop. These files do not yet list the Rust dependencies.
