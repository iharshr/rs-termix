# rs-termix

A local-first SSH workspace in Rust and SQLite. The goal is to move daily Termix workflows to a fast desktop and browser app while keeping control of profiles, credentials and server access.

**Desktop and web preview** · Launch the Slint desktop with no arguments, or run `rs-termix serve --enable-terminal` for the embedded browser workspace. Both use the same SQLite profiles and OpenSSH client. Keep your current Termix installation for scripts, tunnels, account management and plugins.

[Architecture](docs/ARCHITECTURE.md) · [Roadmap and Codex tasks](docs/ROADMAP.md) · [Termix migration](docs/TERMIX-IMPORT.md) · [GitHub sync](docs/GITHUB-SYNC.md) · [Contributor checks](AGENTS.md)

![The browser workspace with a synthetic host tree, dashboard, host actions and recent activity](docs/images/workspace.png)

## What works today

| Capability | Current scope |
| --- | --- |
| Workspace | Switch between Dashboard and Homepage. Keep the host tree, Quick Connect or Connections beside the current tab. Search hosts and actions from the command palette |
| Profiles | Create, edit, delete, search, pin and organize SSH destinations in SQLite. Filter by tag, expand nested folders and copy a shell-quoted SSH command |
| Termix migration | Preview a host JSON export or plaintext user export. Apply valid profiles in a transaction. Skip duplicates and unsupported routes. Leave credentials out |
| Native workspace | Slint software rendering, profile editing and search, Quick Connect, OpenSSH tabs, adjustable horizontal and vertical splits, scrollback, clipboard, AI chat and MCP setup |
| File manager | List folders, create directories, download files and stage file or folder uploads on desktop and web. Choose SFTP or explicitly select unencrypted FTP. Transfers currently allow up to 8 MiB per file |
| Browser terminals | Opt in to system OpenSSH through xterm.js and a PTY. Launch a saved host or a temporary Quick Connect destination, split two terminal tabs and disconnect individually |
| MCP | Run a local stdio server exposing a single read-only `list_hosts` tool |
| AI | Send a typed question to a configured HTTPS chat-completions provider. No automatic profile, terminal or file context |
| GitHub sync | Manually preview or apply encrypted profile sync against a dedicated private repository. Conflicting edits stop the operation |

Unsigned [desktop packages](packaging/README.md) are built by GitHub Actions for Windows, Linux and macOS. A remotely accessible gateway, archive transfers, script shortcuts, port forwarding, subscription-backed AI runners, mobile apps and optional VPN integration are tracked in the [milestones](docs/ROADMAP.md). It has no multi-user or internet-facing deployment mode.

## Run the local preview

Use a recent stable Rust toolchain with the 2024 edition, a C compiler for bundled SQLite, Node.js LTS and npm. Install the system OpenSSH client on the machine running the app for interactive terminals. The example commands use a Unix shell.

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

Open the **complete URL printed by the process**, including its temporary token fragment. The UI removes the fragment from the address bar and retains the token in the tab's session storage. Treat the startup link as a secret. Restarting the process changes it. Omit `--enable-terminal` for catalog-only use. Add `--port 0` to choose a free local port.

The release executable embeds the web assets at compile time. It can run outside the checkout without Node or a separate web server. A Rust-only development build without `apps/web/dist` shows a minimal fallback page. Rebuild the web assets and then the Rust binary after UI changes.

The HTTP server binds to `127.0.0.1`. Use the exact printed address. Never forward or publicly expose this preview. Terminal access can use the privileges and default identity files of the account running rs-termix. The SSH adapter bypasses SSH config files, disables agent forwarding and local commands, and keeps host-key checking enabled. Verify fingerprints independently. Closing the socket ends that session. See [OpenSSH client options](https://man.openbsd.org/ssh).

The CLI stores the database at `$XDG_DATA_HOME/rs-termix/hosts.sqlite3`, then under `%LOCALAPPDATA%` if defined, otherwise under `~/.local/share/rs-termix/`. Use `--db PATH` before the subcommand to select a different database. Protect this file and its backups. Profile metadata is plaintext locally.

## Use the workspace

The browser workspace follows the [Termix Classic layout](https://demo.termix.site/). The navigation rail changes the sidebar independently of the active tab. JetBrains Mono and Lucide icons ship with the app. See the [web dependency notices](apps/web/public/THIRD-PARTY-NOTICES.txt).

| To do this | In the workspace |
| --- | --- |
| Find a saved host | Press `/` to search by name, address, username, folder or tag. A search reveals matching hosts inside folders |
| Add or change a host | Choose **+** in Hosts or expand the actions beside a host and choose **Edit**. Use a folder path like `Lab/Build` for nested groups |
| Start a one-off session | Choose **Quick Connect**, enter the destination and username, then review the connection. **Save as Host** opens an editor if you want to keep the profile |
| Switch tasks | Open another tab. Return to a terminal using its tab or **Connections**. Switching tabs keeps the session running |
| Compare two sessions | Open two terminals and choose the split control in the tab bar. Drag the divider or focus it and press an arrow key. Switch between rows and columns on desktop. Narrow screens stack the panes |
| Reach a command from the keyboard | Press `Ctrl+K` or tap `Shift` twice outside a terminal. Press `Esc` to dismiss the palette |

Dashboard activity lasts for the current page. Saved profiles and open tabs describe local state. The dashboard does not connect to hosts to test reachability. Closing a terminal tab ends that session. Reloading the page ends all the page's terminal sessions. If a saved destination changes, reopen the updated profile and review it before reconnecting.

## Migrate from Termix

Prefer a credential-free host export. In the web app, click **Import**, drop the JSON file, review eligible and skipped rows and confirm. The CLI previews by default.

```sh
./target/release/rs-termix import /path/to/termix-hosts.json
./target/release/rs-termix import /path/to/termix-hosts.json --apply
./target/release/rs-termix hosts
```

The [migration guide](docs/TERMIX-IMPORT.md) has a synthetic example, field mapping, skip rules and an isolated rehearsal. Do not import a live database or commit an export.

## Connect an MCP client

Configure a trusted local client to launch the absolute binary path over stdio. Use the same database path as the UI. A conventional MCP configuration looks like this.

```json
{
  "mcpServers": {
    "rs-termix": {
      "command": "/absolute/path/to/rs-termix",
      "args": ["--db", "/absolute/path/to/hosts.sqlite3", "mcp"]
    }
  }
}
```

The client can read **all profile metadata** in the selected database. Point it at an isolated catalog if you need a smaller scope. It cannot open a shell, change profiles or read stored SSH credentials through this tool. This is a local stdio server. Remote MCP, richer tools and per-host grants are planned.

## Configure AI

Supply these environment variables to the desktop or `serve` process through your local secret manager. Without a key, chat is disabled and the rest of the app works offline.

| Setting | Meaning |
| --- | --- |
| `RS_TERMIX_AI_API_KEY` | Provider API key, held by the Rust process |
| `RS_TERMIX_AI_BASE_URL` | HTTPS base URL, default `https://api.deepseek.com`. The app appends `/chat/completions` |
| `RS_TERMIX_AI_MODEL` | Model ID, default `deepseek-flash`. Select a model compatible with your provider |

Each submitted message is independent. Confirm the provider URL before entering a key. Prompts leave your machine and may incur usage charges. Never paste secrets into chat. The assistant cannot run commands. This preview uses API credentials. See the [DeepSeek API guide](https://api-docs.deepseek.com/) for the default provider.

## Sync profiles

Use an existing **separate private configuration repository**. The preview uses `RS_TERMIX_GITHUB_TOKEN` and `RS_TERMIX_SYNC_PASSPHRASE`. Read the [sync guide](docs/GITHUB-SYNC.md) before applying, especially if either device already has profiles.

```sh
./target/release/rs-termix sync OWNER/rs-termix-config
./target/release/rs-termix sync OWNER/rs-termix-config --apply
```

## Verification scope

The local development target is Linux x86-64. The test suite uses synthetic profiles, temporary SQLite databases, mock GitHub and AI responses, an MCP subprocess and browser-driven loopback checks. The terminal check exercises OpenSSH client identification and socket teardown. It stops before authentication. The adapter currently expects `/usr/bin/ssh` on Unix and `C:\Windows\System32\OpenSSH\ssh.exe` on Windows. Windows and macOS execution, platform packages, real-account integrations and production deployment require separate verification. See [AGENTS.md](AGENTS.md) for commands and the [preview measurements](docs/VERIFICATION.md) for the first Linux results.
