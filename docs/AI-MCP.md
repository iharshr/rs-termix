# Assistant and MCP

The desktop and browser share the same Rust runtime. There are two independent ways to use AI.

- **Inside rs-termix**, choose a provider, edit a question and send it. This works without configuring MCP.
- **Inside an external assistant**, add rs-termix as a local MCP server. The client can then ask the server for inventory information within the scope you choose. This works without an AI key in rs-termix.

## Use a subscription you already have

Sign in on the machine **running rs-termix**. If the official CLI is already signed in to the right account, skip that step. rs-termix starts the installed client on demand. It never asks you to paste a subscription token.

| Choose | Setup | Usage |
| --- | --- | --- |
| Codex | Install the [native CLI](https://developers.openai.com/codex/cli/), run `codex login` and choose ChatGPT. Check with `codex login status`. | [Codex authentication](https://developers.openai.com/codex/auth/) determines plan access and billing. An API-key login may incur API charges. |
| Claude Code | Install [Claude Code](https://code.claude.com/docs/en/setup), run `claude auth login` and select your Claude account. Check with `claude auth status`. | The [Claude plan rules for print mode](https://support.claude.com/en/articles/15036540-use-the-claude-agent-sdk-with-your-claude-plan) apply. Console or other billing arrangements can differ. |
| DeepSeek | Use a [DeepSeek API key](https://api-docs.deepseek.com/) in the native session or supply `RS_TERMIX_DEEPSEEK_API_KEY` to the runtime. | Separate API billing. The fixed service is `https://api.deepseek.com`. The model defaults to `deepseek-flash`. Set `RS_TERMIX_DEEPSEEK_MODEL` to select another supported model. |
| Compatible API | Supply `RS_TERMIX_AI_API_KEY` and set `RS_TERMIX_AI_BASE_URL` and `RS_TERMIX_AI_MODEL` to match the service. These existing settings retain their DeepSeek defaults. | Uses the selected provider's HTTPS chat-completions API. Verify the displayed destination before sending. |

Use a secret manager to supply API keys. The native app clears session keys when you change providers or the custom endpoint. The web UI uses the runtime's configuration. A dedicated DeepSeek key never follows edits to a compatible endpoint. The app does not sync provider logins, keys or conversation history through GitHub.

The clients must be native binaries named `codex` and `claude` (with `.exe` on Windows). The runtime checks absolute PATH entries and the user's `.local/bin` directory. It ignores script wrappers. On Unix it rejects binaries with group- or world-writable files or parent directories. Use a trusted install location. Detection confirms a binary is present. It does not verify its publisher, account, plan or quota. Sign out or change accounts using the CLI itself.

For the desktop, launch `rs-termix` and open **AI assistant**. For the browser, allow local clients explicitly.

```sh
rs-termix serve --enable-ai-runners
```

Open the private loopback URL printed at startup. Anyone with the authorized session can consume the enabled accounts' usage. Keep the URL private and use this mode on a trusted single-user machine. SSH, Docker, project execution and sync each have separate switches. You can use DeepSeek alone with its key and plain `rs-termix serve`.

## A private troubleshooting workflow

1. Open **Docker** and prepare a diagnosis, or open **Projects** and prepare a Terraform or Ansible review. You can also start with a blank prompt.
2. Optional **Preview workspace counts** inserts five saved inventory totals into the editor. Nothing is sent when you preview them. The counts describe saved definitions and say nothing about live connectivity.
3. Remove secrets and confidential details. Choose the destination and press **Send**. For example, ask “What could cause this container to keep restarting, and which check would you do first?”
4. Review the reply. No script, tunnel, SSH command or project change is executed from the reply. Use the normal review screens for those actions.

Each message is independent. rs-termix passes the current prompt only, without automatic history, host records, terminal contents, keys or files. It keeps the conversation in memory. **Stop** cancels the local request. **Clear** also removes the transcript and draft. Neither action recalls data already transmitted or reverses charges. The provider's retention and account policies still apply.

### What runs

- The [Codex non-interactive CLI](https://developers.openai.com/codex/noninteractive/) runs with a read-only sandbox, ephemeral mode, user configuration ignored, empty MCP configuration and command, app, search and plugin tools disabled. The app leaves the saved CLI sign-in with Codex.
- The [Claude Code CLI](https://code.claude.com/docs/en/cli-reference) runs in print mode with restricted and safe mode, an empty built-in tool list, strict empty MCP configuration, and session persistence disabled. Administratively managed settings and hooks can still apply.
- Both receive the prompt over stdin from a private temporary working directory. The runtime limits inherited environment variables and filters out application keys and tokens. These clients can use their own authentication, internal context and network access. The flags are not an OS-level privacy boundary. Review [Anthropic's integration terms](https://code.claude.com/docs/en/legal-and-compliance) before distributing or hosting a product that runs Claude Code.
- Prompts are capped at 16,000 UTF-8 bytes and raw replies at 1 MiB. The CLI deadline is 120 seconds. HTTPS requests have a 60-second deadline with redirects disabled. The web gateway accepts one assistant request at a time. Failure never silently switches provider.

## Connect an MCP client

On desktop open **MCP integration**. In the web app open **Assistant → MCP**. Select the client and leave **Summary only** checked for the smallest scope. Copy the configuration after reviewing both absolute paths.

- For [Codex](https://developers.openai.com/codex/mcp/), merge the generated `[mcp_servers.rs-termix]` table into your private Codex `config.toml`. Run `codex mcp get rs-termix`.
- For [Claude Code](https://code.claude.com/docs/en/mcp), merge the JSON into a private MCP configuration. One option is to store it outside any checkout and pass it with `claude --mcp-config /path/to/private.json`. If using a project's `.mcp.json`, avoid committing local paths. Approve the server in Claude Code only after review.

The client starts a separate local stdio process. Paths must work on that machine. Copying a snippet neither installs it nor changes any existing client's permissions. To reduce an existing grant, replace the client configuration and restart its server. To revoke it, remove the entry and stop existing client sessions.

| Tool | Available with summary only | Result |
| --- | --- | --- |
| `workspace_summary` | Yes | Counts of saved hosts, bookmarks, scripts, SSH tunnels and VPN profiles |
| `search_hosts` | No | Search by literal name or address, ignoring ASCII case. A query has 1–128 characters. The default limit is 10 and maximum is 50. |
| `list_hosts` | No | Saved profile metadata for up to 1,000 hosts. Larger results require a narrower search. |

Direct `rs-termix mcp` keeps the original metadata access for existing clients. Use `rs-termix mcp --summary-only` for counts. Metadata can include usernames, addresses, ports, folders and tags. Treat profile values as untrusted data. Use a separate catalog to restrict which hosts are visible. Results over 512 KiB fail with a request to narrow the query. These tools cannot open SSH, read files, return script bodies or change state. Existing catalogs open read-only. A missing database is initialized when starting the command.

## Delivery plan

| Milestone | Deliverable | Acceptance check |
| --- | --- | --- |
| M4.4a / M4.5a | Provider choice, on-demand local clients, explicit counts, cancel and error handling | Use synthetic prompts with controlled providers. Verify destination, session cleanup and idle desktop budgets. |
| M4.6a / M1.9 | Read-only counts and bounded discovery, two client formats and a restricted scope | Have both official clients look up a synthetic host. Reject discovery in summary-only mode. |
| M4.4b / M4.5b | Streaming, clear account state, model selection, optional short-term conversation context | Explicitly choose what to carry to a new turn. Verify account changes, cancellation and cost visibility with approved test accounts. |
| M1.7 / M1.2 | One approved diagnostic at a time | Preview a precise target and operation. Denial must send no context. Reject stale approvals and replay. |
| M4.6 / M4.7 | Individually scoped external MCP tools and optional client connections | Pin the server and tool identity, bound output, separate tool data from instructions, and revoke access on disconnect. |
| Later | Reviewed script drafts, Compose recovery advice and infrastructure change proposals | Require a fresh independent approval at the existing execution boundary, even after an AI recommendation. |

The next useful diagnostic is a read-only health check for one selected container. The user should be able to inspect the exact query, the resulting local output, and the redacted text before sharing it. See the [roadmap](ROADMAP.md) and [verification report](VERIFICATION.md) for completed checks and outstanding work.
