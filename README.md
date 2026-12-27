# rs-termix

A local-first SSH workspace in Rust and SQLite. It runs as a native desktop app (Slint) or as a browser workspace served on your own machine. The goal is to move daily Termix workflows while keeping control of profiles, credentials and server access.

[Architecture](docs/ARCHITECTURE.md) · [Roadmap and Codex tasks](docs/ROADMAP.md) · [Termix migration](docs/TERMIX-IMPORT.md) · [GitHub sync](docs/GITHUB-SYNC.md) · [Contributor checks](AGENTS.md)

## Status

Version 0.4.0, a preview.

- Tested on Linux (Fedora, x86-64) only, with synthetic hosts, built-in test servers and mock transports.
- The release workflow produces Windows and macOS builds. The new screens were never run there; that code was only linted.
- The new screens have not been used with a real Docker or Podman engine, FTP server, Terraform or Ansible installation, VPN gateway, display, screen reader or touch device.
- There is no multi-user or internet-facing deployment mode. Keep your current Termix installation for account management, plugins and anything you have not migrated.

## What works today

| Capability | Current scope |
| --- | --- |
| [Hosts](#connect-to-a-server) | Save, search, pin, tag and group SSH destinations in nested folders. **Save & Connect**, Quick Connect and Termix import |
| [Terminals](#terminals-tabs-and-splits) | Tabs, splits of up to four panes, find, copy and paste, named layouts and automatic reconnect |
| [Files](#files) | SFTP, FTP and FTPS with a transfer queue, a text editor, saved folders and reviewed delete and permission changes |
| [Docker](#docker) | Engines, containers, images, volumes, networks, Compose projects, clean-up, backups, logs, stats and container shells |
| [Server load](#server-load) | CPU, memory, disk, load, network, uptime and top processes on the dashboard |
| [Projects](#terraform-and-ansible) | Terraform and Ansible folders or GitHub checkouts, with one-click plan after you trust a project |
| [VPN and tunnels](#tunnels-and-vpns) | OpenVPN and OpenConnect, and local, remote and SOCKS forwarding |
| [Scripts](#saved-scripts) | Saved commands per host, reviewed and run in a separate SSH tab |
| [Account & sync](#sign-in-and-sync-across-devices) | Encrypted workspace sync through your own private GitHub repository |
| [Assistant and MCP](#assistant-and-mcp) | Codex, Claude Code, DeepSeek or a compatible API, and a read-only MCP server |

## Security rules

- An unknown host key needs your decision. A changed key is refused until you remove the old one.
- Passwords and key passphrases are saved only if you ask, in the OS keyring. They are never synced.
- Attached private keys are encrypted on the device and never synced.
- The browser workspace listens on `127.0.0.1` only and needs the private URL printed at startup. Do not forward or expose it.
- Terminals, VPN, Docker, Projects, sync and local AI runners are off in the browser until you enable each one.
- Destructive actions are reviewed first. Automatic reconnects never prompt.

## Run the local preview

Download a standalone executable from [Releases](https://github.com/iharshr/rs-termix/releases). Run the Windows x64 `.exe` directly. On Linux x64 and Mac (Intel or Apple Silicon), give the file execute permission with `chmod +x` first. See the [package guide](packaging/README.md) for packages, app bundles and the release workflow.

To build from source you need a recent stable Rust toolchain with the 2024 edition, a C compiler for bundled SQLite, Node.js LTS and npm. The built-in SSH engine needs no SSH client. Hosts set to system OpenSSH need it on the machine running the app.

```sh
npm --prefix apps/web ci
npm --prefix apps/web run build
cargo build --locked --release -p rs-termix
./target/release/rs-termix desktop
```

Running the binary without a subcommand also opens the desktop window. The desktop starts no HTTP listener. For a headless build add `--no-default-features` to the Cargo command.

### Browser workspace

```sh
./target/release/rs-termix serve --enable-terminal
```

Open the **complete URL printed by the process**, including its token fragment. The page removes the fragment from the address bar and keeps the token in the tab's session storage. Treat the link as a secret. Restarting the process changes it. The port is 4317 unless you give `--port`; `--port 0` picks a free one. Plain `serve` manages saved profiles with everything below turned off.

| Switch of `serve` | Allows |
| --- | --- |
| `--enable-terminal` | SSH terminals, files and reviewed SSH tunnels on the runtime machine |
| `--enable-vpn` | System VPN connections on this computer |
| `--enable-docker` | Docker on this machine and saved SSH targets. This can control the host |
| `--enable-projects` | Infrastructure files, GitHub checkouts and reviewed Terraform and Ansible runs |
| `--enable-sync` | GitHub sign-in and encrypted workspace sync |
| `--enable-ai-runners` | The signed-in Codex and Claude Code CLIs. This may use plan usage |

The web assets are embedded in the executable at compile time. Rebuild them and then the Rust binary after UI changes.

### Command line

Options before the subcommand: `--db PATH` selects another database, `--identity-file PATH` uses only that key, `--known-hosts PATH` trusts only that file, and `--ssh-engine builtin|system` overrides every host. Other subcommands are `hosts`, `import`, `sync`, `mcp` and `diagnostics`.

The database is `$XDG_DATA_HOME/rs-termix/hosts.sqlite3`, else under `%LOCALAPPDATA%` if defined, else under `~/.local/share/rs-termix/`. Protect it and its backups. Profile metadata is plaintext.

On Windows the release desktop build opens no console window. Commands started from a terminal write to it, but the shell may not wait for them. Use `start /wait` in `cmd` or `Start-Process -Wait` in PowerShell. This has not been verified on Windows.

## Connect to a server

1. Choose **Add host**. Enter the address, username and port. The name is optional.
2. Under **Authentication** choose one:
   - **Private key** — paste a key or choose a file, with its passphrase if it has one.
   - **Password** — type it now, or leave it empty to be asked when connecting.
   - **Ask every time / agent** — your SSH agent and default keys are tried, then you are asked for what the server needs, including one-time codes.
3. Choose **Save & Connect**. It saves the host and opens a terminal.
4. On first contact rs-termix shows the server's key type and fingerprint. Compare it with one from a source you trust, then choose to trust it or cancel. The prompt says when your `~/.ssh/known_hosts` has the same key, and warns when it has a different one.

**Test connection** signs in without opening a terminal. In the browser it saves pending changes first.

**One click.** After that, **Connect** on a saved host opens it directly. rs-termix still stops to ask for an unknown host key, a changed key, a saved destination that differs from the one last used on this device (for example after sync), a browser Quick Connect, and before destructive actions.

Each row in the hosts panel has **Connect** and an actions menu with **Copy SSH command**, **Scripts**, **Files**, **Edit**, **Pin** and **Delete…**. **Quick Connect** opens a session without saving anything; **Save as Host** keeps it.

**Remembered passwords.** Tick **Remember on this device** to store a password or key passphrase in the OS keyring: Secret Service through `secret-tool` on Linux, Credential Manager on Windows, Keychain on macOS. It is saved only after a successful sign-in, stays on this machine and is never synced. Without it, or without a keyring, the secret is held in memory until rs-termix stops. Remove it with **Forget saved password** or **Forget saved passphrase** in the host editor. Changing the server, port or username, or deleting the host, detaches it.

**Host keys.** Accepted keys are kept in the rs-termix database on this device, shared by saved hosts with the same address and port, and never synced. `~/.ssh/known_hosts` is only read. A changed key is refused. If the server's administrator confirms the change, choose **Forget old key…**, check both fingerprints and confirm. The next connection asks again. With `--known-hosts FILE`, only that file is trusted: unknown and changed keys are refused without a prompt.

**Reconnect.** When a connection drops, a terminal retries after 1, 2, 5, 10, 20 and 30 seconds, then waits for Enter. The new shell starts in the same starting folder, below the old output. Nothing typed while disconnected is sent. A shell that exits normally stays ended, and saved scripts are never run again. Tunnels retry until you stop them. Files retry a listing, or one file of a transfer, once where that is safe. Delete, rename and permission changes are not repeated. Docker does not retry. A reconnect never asks a question by itself, so a server that needs a one-time code waits for you.

**Engine.** Each host uses the built-in engine unless **SSH engine** is set to system OpenSSH. `--ssh-engine builtin` or `system` before the subcommand overrides every host. rs-termix never switches engines on its own. With system OpenSSH, questions appear inside the terminal, saved passwords are not used, files, tunnels and Docker need a key or agent, trust lives in `~/.ssh/known_hosts`, and there is no automatic reconnect.

**Not supported yet:** jump hosts and ProxyJump, SSH config files, FIDO and smart-card keys, OpenSSH user and host certificates, agent and X11 forwarding, GSSAPI, SHA-1 `ssh-rsa` and other legacy algorithms, PEM keys encrypted with AES-256, encrypted `EC PRIVATE KEY` files and PuTTY `.ppk` files. System OpenSSH can still use some older key encryption formats. It does not add jump hosts or SSH config. RSA client keys rely on a library with a known timing advisory (RUSTSEC-2023-0071), so prefer Ed25519. The [transport decision](docs/ARCHITECTURE.md#transport-decision-m07) records what has been tested.

### Private keys

In the host editor, paste a private key or choose a file under **Private key**, add its passphrase if it has one, and save. Use one UTF-8 PEM or OpenSSH key up to 64 KiB. The key is encrypted and stored only on the machine running rs-termix. The browser sends it to that local runtime when you save. Clear your clipboard after pasting. Each device needs its own attachment. A key the built-in engine cannot read is checked with the system `ssh-keygen`.

Renaming, pinning and moving a host keep the key. Changing the username, address or port removes it unless you attach a new one in the same edit. **Remove key** and save to stop using it. `--identity-file` overrides saved keys for that process. With system OpenSSH, background operations need a key in your agent.

### Migrate from Termix

Use a host JSON export or a plaintext user export up to 16 MiB. In the app, choose **Import from Termix**, pick the file, review the eligible and skipped rows and confirm. Passwords and unsupported routes are not imported. The CLI previews unless you add `--apply`.

```sh
./target/release/rs-termix import /path/to/termix-hosts.json
./target/release/rs-termix import /path/to/termix-hosts.json --apply
./target/release/rs-termix hosts
```

Private keys are imported only if you ask: **Include SSH keys** on desktop, **Include supported SSH private keys from this export** in the browser, or `--include-keys` on the CLI. Importing again can attach keys to existing hosts that match the address, port and username, without duplicates and without replacing keys. Keep an export with credentials outside your repositories. The [migration guide](docs/TERMIX-IMPORT.md) has the field mapping and skip rules.

## Terminals, tabs and splits

- **Split.** A tab's menu has **Split right** and **Split down**. You can also Shift-click other tabs to show up to four panes. In the browser, then choose **Split selected tabs**; on a touch screen choose **Select multiple tabs** first. Drag a divider to resize.
- **Tabs.** The tab menu also has **Duplicate**, **Move left**, **Move right** and the close actions. Closing a terminal tab ends its session. In the browser, reloading the page ends all of its sessions.
- **Layouts.** Save the current arrangement under a name from **All tabs**. Restored terminals wait for you to connect. **Restore last workspace on startup** reopens the last arrangement; that setting stays on this device. Desktop and browser share named layouts through the database, and sync carries them. You can keep 32 names. Layouts hold host identifiers and connection details, never keys, terminal contents or drafts.
- **Keys.** **Find in terminal** is on Ctrl+Shift+F, and the command palette on Ctrl+Shift+K. macOS uses other modifiers; Help lists the shortcuts. In a terminal most keys go to the program.

## Files

Open **Files** from a host's actions. SFTP is the default and uses the same port, sign-in, host keys and prompts as the terminal. **Connection…** switches a host to FTPS (explicit, on an FTP port) or FTP without encryption. FTP sends passwords and files readable over the network. An unknown or changed FTPS certificate needs your decision.

- Browse with breadcrumbs, **Filter this folder** and sortable columns. Create folders and files, rename, move, cut and paste, and change permissions.
- Upload files or folders, or drop them on the list. Download one item or a selection. Dropping files on the desktop window was not tried under Wayland; if a drop does nothing, use **Upload**.
- The **Transfers** queue shows progress and offers cancel and retry. For names that are taken, choose **Skip**, **Keep both** or **Replace**. There is no resume.
- **Delete…** and permission changes on folder contents are reviewed first and run only as reviewed.
- The editor opens UTF-8 text files up to 1 MiB in the browser and 256 KiB on desktop. It asks before overwriting a file that changed on the server.
- Under **Saved folders**, **Add this folder** keeps a shortcut (up to 64 per host). **Open terminal here** starts a shell in the folder; it needs `/bin/sh` and the same paths in SSH and SFTP.

A host on system OpenSSH needs an already trusted key and a noninteractive identity for files. An interrupted transfer or replace can leave a partial file, so check the destination before you retry.

## Saved scripts

Open **Scripts** from a host's actions and choose **New script**. Give it a name, a command and optionally a working directory. **Run script** starts a separate SSH tab. A script with inputs shows the exact command for review first.

The app recognizes up to four distinct `$RS_name` or `${RS_name}` references, including those in comments and quoted text. Names are 1 to 32 ASCII letters, digits or underscores after `RS_`. Values are single lines of up to 512 bytes, supplied through quoted assignments. Double-quote the variable in the script. Each host holds 64 scripts of up to 8,192 bytes.

**Only save commands you trust.** Scripts run under the remote account with `/bin/sh`. Reconnecting never runs a script again. Script text is readable in the local database and included in sync; inputs are not stored. Values can appear in process arguments, so keep credentials out of them. Running needs `--enable-terminal` in the browser.

## Docker

Open **Docker** and choose this device or a saved SSH host. The chosen machine needs the Docker CLI and access to an engine. Docker access can control the host.

- Containers: start, stop, restart and remove, with logs, stats, inspect and a shell.
- Images, volumes and networks. **Clean up…** lists exactly what it will remove before it does.
- Compose projects: start, stop, restart, pull, logs and down. **Back up & update** replaces one service after a review and checks it; a failed check tries to restore the previous image.
- Backups of images and named volumes, on this computer, the SSH server or both. A volume restores into a new volume.

See the [Docker guide](docs/DOCKER.md).

## Server load

The dashboard shows CPU, memory, disk, load, network and uptime for a host, and its top processes. Choose **Show load** to read a host, or **Monitor** to keep reading it. Monitor asks before it first keeps a connection and never prompts for a sign-in. On desktop the **Monitor** switch is on the server's card, so choose **Show load** first. Scripts exist for Linux, macOS and BSD; only Linux has been run.

## Terraform and Ansible

Open **Projects**. Enter an absolute folder on the runtime machine or a GitHub `owner/repo` with an optional branch. Browsing runs no code. Edit fields or source and review the difference before saving.

The first run asks you to trust the project, and the trust is stored until you revoke it. After that, **Plan** is one click. **Apply this plan…** is reviewed and applies the saved plan. An Ansible run needs a successful check with the same inventory, limit and tags. Even a check can execute code, so only trust projects you know. The [Projects guide](docs/PROJECTS.md) has prerequisites and limits.

## Tunnels and VPNs

**Tunnels.** Open **Network**, choose **Add tunnel**, pick a saved host, the type and the ports, then use its switch. Local and SOCKS forwarding listen on `127.0.0.1` on this device; remote forwarding listens on the SSH server. A tunnel on system OpenSSH needs a trusted key and a noninteractive key or agent.

**VPN.** Choose **Add VPN**, or **Import .ovpn** and check the review. **Save & Connect**, then one switch turns it on and off. A lost VPN reconnects without asking anything. One VPN runs at a time. rs-termix never takes an administrator password, has no kill switch, no browser (SAML) sign-in and no WireGuard or IKEv2.

| Tested with real tunnels in containers | Simulated sign-in only | Not tested |
| --- | --- | --- |
| OpenVPN, AnyConnect (against ocserv) | GlobalProtect, Fortinet, F5, NC | Pulse, Array, and any vendor gateway |

| System | State |
| --- | --- |
| Linux | Needs NetworkManager and its plugins. Tested in Debian 12 and 13 containers, not on a real desktop session |
| Windows | Compiled only, never run. Not available to end users until the installer is signed and reviewed |
| macOS | Type-checked only, never built or run. Not available to end users until the package is signed and reviewed |

`rs-termix --check-vpn` checks the installed VPN files without connecting. The browser needs `serve --enable-vpn`. Closing the browser tab leaves connections active. The [VPN and tunnel guide](docs/NETWORK.md) has the details.

## Sign in and sync across devices

Open **Account & sync** on desktop, or start the browser workspace with `serve --enable-sync`. GitHub CLI is not needed.

| Sign-in option | First use | GitHub permissions |
| --- | --- | --- |
| **Restricted · GitHub App** (default) | Install [rs-termix-sync](https://github.com/apps/rs-termix-sync) on just `rs-termix-config` | Administration and Contents read/write on selected repos |
| **Automatic setup · OAuth** | Authorize **rs-termix Automatic Sync**. It creates or reuses your private `rs-termix-config` repository | GitHub's [`repo` scope](https://docs.github.com/en/apps/oauth-apps/building-oauth-apps/scopes-for-oauth-apps), which grants broad read/write access to your repositories |

A fine-grained access token also works. Enter your sync passphrase, preview, then approve. Sync carries settings, named layouts, SSH profiles, saved folders, scripts, tunnels and VPN definitions, encrypted. It never starts a connection or runs a command. If another device deletes or retargets a host that has local data here, sync holds that change until you choose **Keep mine** or **Accept theirs**.

The CLI command `sync OWNER/REPO --workspace` previews, and `--apply` commits. The [sync guide](docs/GITHUB-SYNC.md) covers setup, encryption and recovery.

## Assistant and MCP

Sign in on the runtime machine with `codex login` or `claude auth login`, or set `RS_TERMIX_DEEPSEEK_API_KEY`, or `RS_TERMIX_AI_API_KEY` for a compatible endpoint. Open the assistant and choose a provider. The browser needs `serve --enable-ai-runners` to use the local CLIs. Only what you type is sent.

For MCP, copy the configuration for Codex or Claude Code from the desktop's **MCP setup** or from the assistant in the browser. **Summary only** gives workspace counts. Allowing host metadata adds listing and search, which can reveal usernames, addresses, tags and folders. See [setup and privacy](docs/AI-MCP.md).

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

## Build and check

Run from the repository root. Build the web assets first.

```sh
npm --prefix apps/web ci
npm --prefix apps/web run format:check
npm --prefix apps/web run check
npm --prefix apps/web run build
cargo fmt --all --check
cargo test --locked --workspace
cargo clippy --locked --workspace --all-targets -- -D warnings
cargo build --locked -p rs-termix
```

[AGENTS.md](AGENTS.md) lists the browser suites and the SSH, VPN, Docker and Projects checks. The [verification report](docs/VERIFICATION.md) records what has been run.

## Licence

rs-termix is licensed under the [GNU General Public License version 3 only](LICENSE) (SPDX `GPL-3.0-only`). The native desktop uses [Slint](https://slint.dev/) under its GPL-3.0-only option.

Bundled third-party components keep their own licences. See [THIRD-PARTY-NOTICES](apps/web/public/THIRD-PARTY-NOTICES.txt) for the web packages and fonts, and [the font licence](crates/runtime/fonts/OFL.txt) for the font in the native desktop. These files do not yet list the Rust dependencies.
