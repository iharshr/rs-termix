<script lang="ts">
  import { onDestroy, tick } from 'svelte';
  import type { RuntimeInfo } from './types';
  let {
    runtime,
    request,
    prompt = $bindable(''),
  }: {
    runtime: RuntimeInfo | null;
    request: <T>(url: string, options?: RequestInit) => Promise<T>;
    prompt?: string;
  } = $props();
  const providers = $derived(
    runtime?.aiProviders?.length
      ? runtime.aiProviders
      : [
          {
            id: 'api',
            name: 'Compatible API',
            enabled: !!runtime?.aiConfigured,
            detail:
              'Runtime-configured endpoint and model · provider API billing',
          },
        ],
  );
  let selected = $state('');
  const provider = $derived(
    providers.find((p) => p.id === selected) ??
      providers.find((p) => p.enabled) ??
      providers[0],
  );
  let busy = $state(false),
    error = $state('');
  let messages = $state<{ role: string; text: string }[]>([]);
  let transcript: HTMLDivElement;
  async function showLatest(current: number) {
    await tick();
    if (current !== generation || !transcript) return;
    const last = transcript.lastElementChild;
    if (last instanceof HTMLElement) transcript.scrollTop = last.offsetTop;
  }
  let controller: AbortController | undefined;
  let generation = 0;
  function stop() {
    generation++;
    controller?.abort();
    busy = false;
  }
  onDestroy(stop);
  function clear() {
    stop();
    messages = [];
    error = '';
    prompt = '';
  }
  async function ask() {
    if (busy || !prompt.trim()) return;
    if (!provider.enabled) {
      error = provider.detail;
      return;
    }
    if (new TextEncoder().encode(prompt.trim()).length > 16000) {
      error = 'Shorten the prompt to 16,000 bytes or less.';
      return;
    }
    const text = prompt.trim(),
      destination = provider.name;
    prompt = '';
    error = '';
    busy = true;
    const current = ++generation;
    controller = new AbortController();
    messages = [...messages.slice(-18), { role: `You → ${destination}`, text }];
    void showLatest(current);
    try {
      const result = await request<{ reply: string }>('/api/ai', {
        method: 'POST',
        signal: controller.signal,
        body: JSON.stringify({
          message: text,
          ...(provider.id === 'api' ? {} : { provider: provider.id }),
        }),
      });
      if (current === generation) {
        messages = [
          ...messages.slice(-19),
          {
            role: `${destination} · reply`,
            text:
              result.reply.length > 32000
                ? result.reply.slice(0, 32000) + '\n[Reply shortened]'
                : result.reply,
          },
        ];
        void showLatest(current);
      }
    } catch (e) {
      if (current === generation) {
        if (!prompt) prompt = text;
        error = e instanceof Error ? e.message : 'Request failed';
      }
    } finally {
      if (current === generation) busy = false;
    }
  }
  let contextBusy = $state(false);
  async function preview() {
    contextBusy = true;
    error = '';
    const current = generation;
    try {
      const result = await request<{ text: string }>('/api/ai/context');
      if (current === generation)
        prompt = [prompt, result.text].filter(Boolean).join('\n\n');
    } catch (e) {
      if (current === generation)
        error = e instanceof Error ? e.message : 'Context unavailable';
    } finally {
      contextBusy = false;
    }
  }
  let mcpOpen = $state(false),
    client = $state('claude'),
    summaryOnly = $state(true);
  let config = $state(''),
    mcpError = $state(''),
    mcpBusy = $state(false),
    copied = $state(false);
  let configGeneration = 0;
  async function loadConfig() {
    const current = ++configGeneration;
    config = '';
    mcpError = '';
    copied = false;
    mcpBusy = true;
    try {
      const result = await request<{ config: string }>(
        `/api/ai/mcp?client=${client}&summaryOnly=${summaryOnly}`,
      );
      if (current === configGeneration) config = result.config;
    } catch (e) {
      if (current === configGeneration)
        mcpError = e instanceof Error ? e.message : 'Configuration unavailable';
    } finally {
      if (current === configGeneration) mcpBusy = false;
    }
  }
  async function copyConfig() {
    try {
      await navigator.clipboard.writeText(config);
      copied = true;
    } catch {
      mcpError =
        'Clipboard unavailable. Select and copy the configuration below.';
    }
  }
</script>

<div class="assistant">
  <p class="notice">
    Only your prompt is sent. Keep secrets out and review suggested commands.
  </p>
  <div class="providers" aria-label="Assistant providers">
    {#each providers as p}<button
        type="button"
        class={{ chosen: provider.id === p.id }}
        disabled={busy}
        aria-pressed={provider.id === p.id}
        onclick={() => {
          stop();
          selected = p.id;
          error = '';
        }}
      >
        <strong>{p.name}</strong><small>
          {p.enabled
            ? p.id === 'claude' || p.id === 'codex'
              ? 'CLI installed'
              : 'API configured'
            : 'Setup required'}
        </small>
      </button>{/each}
  </div>
  <div class="destination">
    <strong>Send to {provider.name}</strong>
    <p>{provider.detail}</p>
    {#if provider.enabled && (provider.id === 'claude' || provider.id === 'codex')}
      <small>Managed CLI settings can also apply.</small>
    {/if}
  </div>
  {#if runtime && !runtime.aiConfigured}<h2>
      Assistant is not configured
    </h2>{/if}
  <details class="setup">
    <summary>Provider setup</summary>
    <p>
      Sign in on the runtime machine using <code>claude auth login</code> or
      <code>codex login</code>, then start with
      <code>serve --enable-ai-runners</code> to allow local CLI runners. Usage follows
      your CLI account and plan.
    </p>
    <p>
      For DeepSeek, set <code>RS_TERMIX_DEEPSEEK_API_KEY</code> on the runtime.
      Compatible APIs use <code>RS_TERMIX_AI_API_KEY</code>. Restart the runtime
      after configuration. Credentials stay on the runtime. Never enter them
      here.
    </p>
  </details>
  <div
    class="history"
    bind:this={transcript}
    aria-label="Session messages"
    aria-live="polite"
  >
    {#each messages as m}<article>
        <strong>{m.role}</strong>
        <p>{m.text}</p>
      </article>{/each}
  </div>
  <p class="muted">
    Temporary replies · each prompt is independent · last 20 entries kept.
  </p>
  {#if busy}<p role="status">Waiting for the provider…</p>{/if}
  {#if error}<p class="error" role="alert">{error}</p>{/if}
  <form
    onsubmit={(e) => {
      e.preventDefault();
      ask();
    }}
  >
    <label for="ai-prompt">Your prompt</label>
    <textarea
      id="ai-prompt"
      aria-label="Your question for the assistant"
      bind:value={prompt}
      maxlength="8000"
      required
      placeholder="How do SSH aliases work?"></textarea>
    <div class="actions">
      <button class="primary" disabled={busy || !prompt.trim()}>
        Send prompt
      </button>{#if busy}<button type="button" onclick={stop}>
          Stop
        </button>{/if}<button
        type="button"
        disabled={contextBusy || busy}
        onclick={preview}
      >
        {contextBusy ? 'Loading counts…' : 'Preview workspace counts in prompt'}
      </button><button type="button" onclick={clear}>Clear</button>
    </div>
  </form>
  <section class="mcp" aria-label="MCP integration">
    <button
      type="button"
      aria-expanded={mcpOpen}
      onclick={() => {
        mcpOpen = !mcpOpen;
        if (mcpOpen) loadConfig();
      }}
    >
      MCP · connect your local assistant
    </button>
    {#if mcpOpen}<p>
        Local read-only tools let Claude Code or Codex inspect workspace
        information. Summary-only mode limits output to counts. Review the
        configuration before adding it to your client.
      </p>
      <div class="actions">
        <label>
          Client <select
            aria-label="Client"
            value={client}
            onchange={(event) => {
              client = event.currentTarget.value;
              loadConfig();
            }}
          >
            <option value="claude">Claude Code · JSON</option><option
              value="codex"
            >
              Codex · TOML
            </option>
          </select>
        </label><label>
          <input
            type="checkbox"
            checked={summaryOnly}
            onchange={(event) => {
              summaryOnly = event.currentTarget.checked;
              loadConfig();
            }}
          /> Summary only
        </label>
      </div>
      {#if mcpBusy}<p role="status">Loading configuration…</p>{/if}
      {#if config}<label for="mcp-config">
          {client === 'claude'
            ? 'Claude JSON configuration'
            : 'Codex TOML configuration'}
        </label><textarea id="mcp-config" readonly value={config} rows="8"
        ></textarea><button type="button" onclick={copyConfig}>
          {copied ? 'Copied' : 'Copy configuration'}
        </button>{/if}
      {#if mcpError}<p role="alert" class="error">{mcpError}</p>{/if}
    {/if}
  </section>
</div>

<style>
  .assistant {
    container-type: inline-size;
    width: 100%;
    padding: 20px;
    border: 1px solid var(--line);
    border-radius: 5px;
    box-sizing: border-box;
    background: var(--panel);
    color: var(--text);
    max-width: 1120px;
  }
  p {
    line-height: 1.55;
    overflow-wrap: anywhere;
    margin: 8px 0;
  }
  small,
  .muted {
    font-size: 11px;
    line-height: 1.55;
    color: var(--muted);
  }
  .notice {
    padding: 12px;
    background: #f591450a;
    border-left: 2px solid var(--accent);
    font-size: 12px;
  }
  .providers {
    gap: 8px;
    margin: 12px 0 8px;
    display: grid;
    grid-template-columns: repeat(4, minmax(0, 1fr));
  }
  .providers button {
    display: flex;
    flex-direction: column;
    align-items: flex-start;
    text-align: left;
    overflow-wrap: anywhere;
    gap: 4px;
    height: auto;
    border-color: var(--line);
    min-width: 0;
    padding: 8px 10px;
  }
  .providers button.chosen {
    border-color: var(--accent);
    background: #f5914512;
  }
  .destination {
    padding: 12px;
    border: 1px solid var(--line);
    border-radius: 5px;
    font-size: 12px;
  }
  .destination p {
    margin: 4px 0;
  }
  .setup,
  .mcp {
    margin-top: 10px;
    padding: 10px 0;
    border-top: 1px solid var(--line);
    font-size: 12px;
  }
  summary {
    cursor: pointer;
    color: var(--accent);
  }
  code {
    overflow-wrap: anywhere;
    color: #e7ba91;
  }
  .history {
    position: relative;
    max-height: 240px;
    overflow: auto;
  }
  article {
    padding: 10px 0;
    border-bottom: 1px solid var(--line);
    font-size: 12px;
  }
  article p {
    white-space: pre-wrap;
  }
  form {
    margin-top: 10px;
  }
  textarea {
    display: block;
    width: 100%;
    resize: vertical;
    margin: 8px 0;
    line-height: 1.6;
    box-sizing: border-box;
    min-height: 76px;
    max-height: 40vh;
  }
  .actions {
    display: flex;
    flex-wrap: wrap;
    gap: 10px;
    align-items: center;
    margin: 14px 0 4px;
  }
  .actions button {
    min-height: 36px;
  }
  .actions label {
    flex-basis: 100%;
  }
  .actions button:not(.primary),
  .mcp button {
    border-color: var(--line);
    padding: 5px 9px;
  }
  .actions label {
    display: flex;
    gap: 8px;
    align-items: center;
  }
  h2 {
    font-size: 15px;
    margin: 12px 0;
  }
  @media (max-width: 600px) {
    .assistant {
      padding: 12px;
    }
    .actions button {
      flex-grow: 1;
    }
  }
  @container (max-width: 560px) {
    .providers {
      grid-template-columns: repeat(2, minmax(0, 1fr));
    }
  }
</style>
