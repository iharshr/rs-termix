<script lang="ts">
  import { onDestroy, tick } from 'svelte';
  import type { RuntimeInfo } from './types';
  import type { Api } from './transport';
  import { Banner, Button, Checkbox, Field, Select, TextArea } from './lib';
  import AccessCard from './shell/AccessCard.svelte';
  let {
    runtime,
    api,
    prompt = $bindable(''),
  }: {
    runtime: RuntimeInfo | null;
    api: Api;
    prompt?: string;
  } = $props();
  function request<T>(url: string, options?: RequestInit) {
    return api.request<T>(url, options);
  }
  const providers = $derived(
    runtime?.aiProviders?.length
      ? runtime.aiProviders
      : [
          {
            id: 'api',
            name: 'Compatible API',
            enabled: !!runtime?.aiConfigured,
            detail:
              'Endpoint and model set on the computer running rs-termix · provider API billing',
          },
        ],
  );
  // Only the runtime knows: its detail then names the flag.
  const runnersOff = $derived(
    providers.some((p) => p.detail.includes('--enable-ai-runners')),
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
  // What takes the place of the conversation, behind its button.
  let panel = $state<'' | 'setup' | 'mcp'>('');
  let client = $state('claude'),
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
  function show(next: 'setup' | 'mcp') {
    panel = panel === next ? '' : next;
    if (panel === 'mcp') loadConfig();
  }
  // A hidden transcript cannot scroll, so a reply that came meanwhile is shown
  // when the panel closes.
  $effect(() => {
    if (!panel) void showLatest(generation);
  });
  // Enter sends, Shift+Enter starts a new line.
  function composer(event: KeyboardEvent) {
    if (event.key !== 'Enter' || event.shiftKey || event.isComposing) return;
    event.preventDefault();
    if (event.repeat) return;
    panel = '';
    ask();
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
  <div class="providers" role="group" aria-label="Assistant providers">
    {#each providers as p}<Button
        size="sm"
        pressed={provider.id === p.id}
        disabled={busy || undefined}
        onclick={() => {
          stop();
          selected = p.id;
          error = '';
        }}
      >
        <span class="provider">
          <strong>{p.name}</strong>
          <small>
            {p.enabled
              ? p.id === 'claude' || p.id === 'codex'
                ? 'CLI installed'
                : 'API configured'
              : 'Setup required'}
          </small>
        </span>
      </Button>{/each}
  </div>
  <p class="destination">
    <strong>Send to {provider.name}</strong> · {provider.detail}
    {#if provider.enabled && (provider.id === 'claude' || provider.id === 'codex')}
      Managed CLI settings can also apply.
    {/if}
  </p>
  <div class="tools">
    <Button
      variant="ghost"
      size="sm"
      expanded={panel === 'setup'}
      onclick={() => show('setup')}
    >
      Provider setup
    </Button>
    <Button
      variant="ghost"
      size="sm"
      expanded={panel === 'mcp'}
      onclick={() => show('mcp')}
    >
      MCP · connect your local assistant
    </Button>
  </div>
  {#if runtime && !runtime.aiConfigured}<h2>
      Assistant is not configured
    </h2>{/if}
  {#if panel === 'setup'}
    <section class="panel" aria-label="Provider setup">
      <p>
        Sign in on the computer running rs-termix using
        <code>claude auth login</code>
        or <code>codex login</code>. Usage follows your CLI account and plan.
      </p>
      {#if runnersOff}<AccessCard
          title="Local CLI runners are off"
          reason="Claude Code and Codex run on the computer running rs-termix."
          flag="--enable-ai-runners"
        />{/if}
      <p>
        For DeepSeek, set <code>RS_TERMIX_DEEPSEEK_API_KEY</code> for rs-termix.
        Compatible APIs use <code>RS_TERMIX_AI_API_KEY</code>. Restart rs-termix
        after configuration. Credentials stay on that computer. Never enter them
        here.
      </p>
    </section>
  {:else if panel === 'mcp'}
    <section class="panel" aria-label="MCP integration">
      <p>
        Local read-only tools let Claude Code or Codex inspect workspace
        information. Summary-only mode limits output to counts. Review the
        configuration before adding it to your client.
      </p>
      <Field label="Client">
        {#snippet children(control)}
          <Select
            {...control}
            bind:value={client}
            onchange={() => loadConfig()}
            options={[
              { value: 'claude', label: 'Claude Code · JSON' },
              { value: 'codex', label: 'Codex · TOML' },
            ]}
          />
        {/snippet}
      </Field>
      <Checkbox
        label="Summary only"
        bind:checked={summaryOnly}
        onchange={() => loadConfig()}
      />
      {#if mcpBusy}<p role="status">Loading configuration…</p>{/if}
      {#if config}<Field
          label={client === 'claude'
            ? 'Claude JSON configuration'
            : 'Codex TOML configuration'}
          id="mcp-config"
        >
          {#snippet children(control)}
            <TextArea {...control} readonly value={config} rows={8} />
          {/snippet}
        </Field>
        <Button class="start" onclick={copyConfig}>
          {copied ? 'Copied' : 'Copy configuration'}
        </Button>{/if}
      {#if mcpError}<Banner tone="bad">{mcpError}</Banner>{/if}
    </section>
  {/if}
  <div
    class={['history', { hidden: panel }]}
    bind:this={transcript}
    role="log"
    aria-label="Session messages"
  >
    {#each messages as m}<article>
        <strong>{m.role}</strong>
        <p>{m.text}</p>
      </article>{/each}
  </div>
  {#if busy}<p role="status">Waiting for the provider…</p>{/if}
  {#if error}<Banner tone="bad">{error}</Banner>{/if}
  <form
    onsubmit={(e) => {
      e.preventDefault();
      panel = '';
      ask();
    }}
  >
    <p class="note">
      Only your prompt is sent. Keep secrets out and review suggested commands.
      Each prompt is independent; the last 20 entries are kept.
    </p>
    <Field label="Your prompt" id="ai-prompt" hideLabel>
      {#snippet children(control)}
        <TextArea
          {...control}
          aria-label="Your question for the assistant"
          bind:value={prompt}
          maxlength={8000}
          required
          rows={3}
          spellcheck={true}
          onkeydown={composer}
          placeholder="How do SSH aliases work? Enter sends, Shift+Enter adds a line."
        />
      {/snippet}
    </Field>
    <div class="actions">
      <Button
        type="submit"
        variant="primary"
        disabled={busy || !prompt.trim() || undefined}
      >
        Send prompt
      </Button>
      {#if busy}<Button onclick={stop}>Stop</Button>{/if}
      <Button disabled={contextBusy || busy || undefined} onclick={preview}>
        {contextBusy ? 'Loading counts…' : 'Preview workspace counts in prompt'}
      </Button>
      <Button variant="ghost" onclick={clear}>Clear</Button>
    </div>
  </form>
</div>

<style>
  .assistant {
    display: flex;
    flex: 1 0 0;
    flex-direction: column;
    gap: var(--s-4);
    min-width: 0;
    min-height: 26rem;
    color: var(--c-text);
    font: var(--fw-body) var(--fs-body) / var(--lh-body) var(--font-prose);
  }
  p,
  h2 {
    margin: 0;
    overflow-wrap: anywhere;
  }
  h2 {
    font: var(--fw-strong) var(--fs-strong) / var(--lh-strong) var(--font-mono);
  }
  .providers {
    display: grid;
    grid-template-columns: repeat(auto-fit, minmax(min(9rem, 100%), 1fr));
    gap: var(--s-4);
  }
  .provider {
    display: flex;
    flex-direction: column;
    align-items: flex-start;
    text-align: left;
  }
  .provider small,
  .destination,
  .note {
    color: var(--c-text-2);
    font-size: var(--fs-caption);
    line-height: var(--lh-caption);
  }
  .destination strong {
    color: var(--c-text);
  }
  .tools,
  .actions {
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    gap: var(--s-4);
  }
  code {
    font-family: var(--font-mono);
    overflow-wrap: anywhere;
  }
  .history,
  .panel {
    position: relative;
    flex: 1 1 0;
    min-height: 6rem;
    overflow: auto;
  }
  .panel {
    display: flex;
    flex-direction: column;
    gap: var(--s-4);
  }
  .panel > :global(*) {
    flex-shrink: 0;
  }
  .panel :global(.start) {
    align-self: flex-start;
  }
  article {
    padding: var(--s-4) 0;
    border-bottom: var(--border-width) solid var(--c-line);
  }
  article p {
    white-space: pre-wrap;
  }
  form {
    display: flex;
    flex-direction: column;
    gap: var(--s-4);
  }
</style>
