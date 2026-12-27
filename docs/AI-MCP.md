# Assistant and MCP

The desktop and browser share the same Rust runtime. There are two independent ways to use AI.

- **Inside rs-termix**, open the assistant, choose a provider, edit a question and send it. This works without MCP.
- **Inside an external assistant**, add rs-termix as a local MCP server. The client can then ask for inventory information within the scope you choose. This works without an AI key in rs-termix.

## Set up a provider

The assistant is a drawer beside your work. **Provider setup** in it shows what each choice needs. Sign in on the machine **running rs-termix**. rs-termix starts an installed client only on request and never asks for a subscription token.

| Choose | Setup | Usage |
| --- | --- | --- |
| Codex | Install the [native CLI](https://developers.openai.com/codex/cli/), run `codex login` and choose ChatGPT. Check with `codex login status`. | [Codex authentication](https://developers.openai.com/codex/auth/) sets plan access and billing. An API-key login may incur API charges. |
| Claude Code | Install [Claude Code](https://code.claude.com/docs/en/setup), run `claude auth login` and select your account. Check with `claude auth status`. | The [plan rules for print mode](https://support.claude.com/en/articles/15036540-use-the-claude-agent-sdk-with-your-claude-plan) apply. Other billing arrangements can differ. |
| DeepSeek | Supply `RS_TERMIX_DEEPSEEK_API_KEY` to the runtime, or enter a session key in the desktop setup. | Separate API billing. The fixed service is `https://api.deepseek.com`. The model defaults to `deepseek-flash`; set `RS_TERMIX_DEEPSEEK_MODEL` for another. |
| Compatible API | Supply `RS_TERMIX_AI_API_KEY`, `RS_TERMIX_AI_BASE_URL` and `RS_TERMIX_AI_MODEL`, or set them in the desktop setup. The URL and model default to DeepSeek. | The provider's HTTPS chat-completions API. Check the destination before sending. |

Use a secret manager for API keys. A dedicated DeepSeek key is never sent to a compatible endpoint. Provider logins, keys and conversations are not synced.

The clients must be native binaries named `codex` and `claude` (with `.exe` on Windows). The runtime searches absolute `PATH` entries and the user's `.local/bin`, ignores script wrappers, and on Unix rejects a binary that other users can write to. Finding a binary does not verify its publisher, account or quota.

For the browser, local clients need their own switch.

```sh
rs-termix serve --enable-ai-runners
```

Open the private loopback URL printed at startup. Anyone with that session can use the signed-in accounts, so use it only on a trusted single-user machine. DeepSeek and compatible APIs need no switch.

## Ask a question

1. Choose a provider. The drawer shows **Send to** and the destination.
2. Type a question, or start from **Diagnose with AI** on a [container](DOCKER.md) or **Prepare AI context** (**AI draft →** on desktop) on a [project](PROJECTS.md). **Preview workspace counts in prompt** adds saved inventory counts.
3. Remove anything confidential, then **Send prompt**. Enter sends and Shift+Enter adds a line.
4. Review the reply. Nothing in a reply is executed. Use the normal screens to act.

Each prompt is independent: rs-termix passes only the current prompt, not history, host records, terminal contents, keys or files. The browser keeps the last 20 entries in memory. **Stop** cancels the request and **Clear** removes the transcript and draft. Neither recalls data already sent or reverses charges. The provider's retention and account policies apply.

A prompt is limited to 16,000 bytes (the browser box takes 8,000 characters), a reply to 1 MiB, and a local client to 120 seconds. The browser gateway takes one request at a time and never switches provider by itself.

### What runs

- The [Codex non-interactive CLI](https://developers.openai.com/codex/noninteractive/) runs with a read-only sandbox, ephemeral mode, user configuration ignored, empty MCP configuration and its command, app, search and plugin tools disabled.
- The [Claude Code CLI](https://code.claude.com/docs/en/cli-reference) runs in print mode with restricted and safe mode, no built-in tools, a strict empty MCP configuration and no session persistence. Managed settings and hooks can still apply.
- Both receive the prompt on stdin from a private temporary folder with a limited environment. They use their own authentication and network access. These flags are not an OS-level privacy boundary. Read [Anthropic's integration terms](https://code.claude.com/docs/en/legal-and-compliance) before you distribute or host a product that runs Claude Code.

## Connect an MCP client

Open **MCP · connect your local assistant** in the assistant. The desktop also has **MCP setup** in the sidebar. Choose the client, keep **Summary only** ticked for the smallest scope, check both absolute paths and use **Copy configuration**.

- For [Codex](https://developers.openai.com/codex/mcp/), merge the `[mcp_servers.rs-termix]` table into your private Codex `config.toml`. Run `codex mcp get rs-termix`.
- For [Claude Code](https://code.claude.com/docs/en/mcp), merge the JSON into a private MCP configuration, for example a file outside any checkout passed with `claude --mcp-config`. Do not commit a `.mcp.json` with local paths.

The client starts its own local process. Copying neither installs anything nor changes an existing grant. To reduce a grant, replace the configuration and restart the server. To revoke it, remove the entry and stop the client's sessions.

| Tool | With summary only | Result |
| --- | --- | --- |
| `workspace_summary` | Yes | Counts of saved hosts, bookmarks, scripts, SSH tunnels and VPN profiles |
| `search_hosts` | No | Search by name or address, ignoring ASCII case. A query has 1 to 128 characters. The default limit is 10, the maximum 50. |
| `list_hosts` | No | Saved profile metadata for up to 1,000 hosts |

`rs-termix mcp` without a flag keeps host metadata access for existing clients. `rs-termix mcp --summary-only` gives counts only. Metadata can include usernames, addresses, ports, folders and tags. Treat those values as untrusted data. Results over 512 KiB fail and ask for a narrower search. All three tools are read only: they cannot open SSH, read files, return script bodies or change anything. A tool that could change something needs its own scoped operation and separate approval.

## Milestones

| Milestone | Deliverable | Acceptance check |
| --- | --- | --- |
| M4.4a / M4.5a | Provider choice, on-demand local clients, explicit counts, cancel and error handling | Synthetic prompts with controlled providers |
| M4.6a / M1.9 | Read-only counts and bounded discovery, two client formats and a restricted scope | Both official clients look up a synthetic host; summary only refuses discovery |
| M4.4b / M4.5b | Streaming, clear account state, model selection, optional short conversation context | Explicit choice of what carries over; checks with approved test accounts |
| M1.7 / M1.2 | One approved diagnostic at a time | Preview a precise target; denial sends nothing; stale approvals are refused |
| M4.6 / M4.7 | Individually scoped external MCP tools and optional client connections | Pin server and tool identity, bound output and revoke on disconnect |

See the [roadmap](ROADMAP.md) and [verification report](VERIFICATION.md) for completed checks and open work.
