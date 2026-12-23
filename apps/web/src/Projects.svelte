<script lang="ts">
  import { onMount, onDestroy, tick } from 'svelte';
  import {
    FolderGit2,
    FileCode2,
    GitCompareArrows,
    Play,
    Bot,
    ShieldCheck,
    Save,
    RefreshCw,
  } from '@lucide/svelte';
  type Field = {
    line: number;
    kind: string;
    label: string;
    value: string;
    prefix: string;
    suffix: string;
  };
  type Reply = {
    project?: string;
    source?: string;
    revision?: string;
    text?: string;
    detail?: string;
    ticket?: string;
    job?: string;
    prompt?: string;
    running?: boolean;
    files?: string[];
    recent?: string[];
    fields?: Field[];
    changes?: { name: string; action: string }[];
  };
  type Op = Record<string, string | boolean>;
  let {
    request,
    onprepare,
    onstate,
  }: {
    request: <T>(path: string, init?: RequestInit) => Promise<T>;
    onprepare: (text: string) => void;
    onstate: (blocked: boolean) => void;
  } = $props();
  let source = $state(''),
    branch = $state(''),
    project = $state(''),
    resolved = $state(''),
    files = $state<string[]>([]),
    recent = $state<string[]>([]),
    file = $state(''),
    revision = $state(''),
    text = $state(''),
    saved = $state(''),
    fields = $state<Field[]>([]),
    trusted = $state(false),
    busy = $state(false),
    running = $state(false),
    detail = $state(''),
    error = $state(''),
    inventory = $state(''),
    limit = $state('all'),
    tags = $state(''),
    job = $state(''),
    review = $state<{
      op: Op;
      detail: string;
      ticket: string;
      changes: { name: string; action: string }[];
    } | null>(null),
    view = $state('visual'),
    discard = $state<(() => void) | null>(null),
    changes = $state<{ name: string; action: string }[]>([]);
  const dirty = $derived(text !== saved);
  const terraform = $derived(/\.(tf|tfvars)$/.test(file));
  const executable = $derived(terraform || /\.ya?ml$/.test(file));
  let timer: ReturnType<typeof setTimeout> | undefined;
  let destroyed = false;
  let reviewPanel = $state<HTMLElement>();
  let pollFailures = 0;
  function clearResults() {
    detail = '';
    job = '';
    changes = [];
    review = null;
  }
  const api = (op: Op) =>
    request<Reply>('/api/projects', {
      method: 'POST',
      body: JSON.stringify(op),
    });
  $effect(() => {
    onstate(dirty || running || busy);
  });
  $effect(() => {
    text;
    source;
    branch;
    file;
    inventory;
    limit;
    tags;
    trusted;
    review = null;
  });
  onMount(() => {
    api({ action: 'recent' })
      .then((r) => (recent = r.recent || []))
      .catch((e) => (error = e.message));
  });
  onDestroy(() => {
    destroyed = true;
    clearTimeout(timer);
  });
  async function work(fn: () => Promise<void>) {
    if (busy || running) return;
    busy = true;
    error = '';
    try {
      await fn();
    } catch (e) {
      review = null;
      error = e instanceof Error ? e.message : 'Project request failed';
    } finally {
      busy = false;
    }
  }
  function guard(fn: () => void) {
    if (dirty) discard = fn;
    else fn();
  }
  async function connect() {
    await work(async () => {
      clearResults();
      inventory = '';
      limit = 'all';
      tags = '';
      const r = await api({ action: 'connect', source, branch });
      project = r.project || '';
      resolved = r.source || source;
      files = r.files || [];
      file = '';
      text = saved = '';
      fields = [];
      revision = '';
      trusted = false;
      review = null;
      changes = [];
      detail = r.detail || 'Project connected. Select a file to begin.';
    });
  }
  async function read(name: string) {
    await work(async () => {
      clearResults();
      const r = await api({ action: 'read', project, file: name });
      file = name;
      text = saved = r.text || '';
      revision = r.revision || '';
      fields = r.fields || [];
      review = null;
      changes = [];
    });
  }
  async function inspect() {
    await work(async () => {
      const r = await api({ action: 'inspect', project, file, text });
      fields = r.fields || [];
    });
  }
  function update(field: Field, value: string) {
    if (busy || running) return;
    const lines = text.split('\n');
    const old = lines[field.line - 1];
    const cr = old?.endsWith('\r') ? '\r' : '';
    if (old?.replace(/\r$/, '') !== field.prefix + field.value + field.suffix) {
      error =
        'Source changed. Refresh visual fields before editing this value.';
      return;
    }
    lines[field.line - 1] = field.prefix + value + field.suffix + cr;
    text = lines.join('\n');
    fields = fields.map((f) => (f === field ? { ...f, value } : f));
  }
  async function prepare(action: string) {
    await work(async () => {
      review = null;
      const op: Op = {
        action,
        project,
        file,
        revision,
        ...(action === 'save'
          ? { text }
          : { trusted, ...(terraform ? {} : { inventory, limit, tags }) }),
      };
      const r = await api(op);
      review = {
        op,
        detail: r.detail || '',
        ticket: r.ticket || '',
        changes: r.changes || [],
      };
      await tick();
      reviewPanel?.scrollIntoView({ behavior: 'smooth', block: 'center' });
      reviewPanel?.focus({ preventScroll: true });
    });
  }
  async function approve() {
    if (!review?.ticket) return;
    const op: Op = { ...review.op, ticket: review.ticket };
    await work(async () => {
      const r = await api(op);
      clearResults();
      detail = r.detail || '';
      if (op.action === 'save') {
        detail = '';
        text = saved = r.text ?? text;
        revision = r.revision || '';
        fields = r.fields || [];
      } else {
        pollFailures = 0;
        job = r.job || '';
        running = !!r.running;
        changes = r.changes || [];
        if (running) timer = setTimeout(poll, 500);
      }
    });
  }
  async function poll() {
    if (destroyed) return;
    try {
      const r = await api({ action: 'status', job });
      if (destroyed) return;
      pollFailures = 0;
      detail = r.detail || '';
      changes = r.changes || [];
      running = !!r.running;
      if (running) timer = setTimeout(poll, 500);
    } catch (e) {
      error = e instanceof Error ? e.message : 'Unable to read job status';
      review = null;
      const status = (e as { status?: number }).status;
      if ((status && status >= 400 && status < 500) || ++pollFailures >= 3) {
        running = false;
        job = '';
        detail =
          'Job status is unavailable. Execution may still be running on this runtime. Verify its state before starting another operation.';
      } else timer = setTimeout(poll, 2000);
    }
  }
  async function ai() {
    await work(async () => {
      const r = await api({
        action: 'ai',
        project,
        file,
        revision,
        ...(job ? { job } : {}),
      });
      onprepare(r.prompt || '');
    });
  }
</script>

{#snippet changeSummary(rows: { name: string; action: string }[])}
  {#if rows.length}
    <div
      class="plan-totals"
      aria-label={terraform ? 'Terraform plan totals' : 'Ansible recap'}
    >
      {#if !terraform}{#each rows as row}<span class={['total', row.name]}>
            <strong>{row.action}</strong>
            {row.name}
          </span>{/each}{:else}
        {#each [...new Set(rows.map((row) => row.action))] as action}
          <span class={['total', action]}>
            <strong>
              {rows.filter((row) => row.action === action).length}
            </strong>
            {action === 'create'
              ? 'to add'
              : action === 'update'
                ? 'to update'
                : action === 'delete'
                  ? 'to delete'
                  : action === 'replace'
                    ? 'to replace'
                    : action}
          </span>
        {/each}{/if}
    </div>
    {#if terraform}{#each rows as change}<div class={['change', change.action]}>
          <span>{change.action}</span><code>{change.name}</code>
        </div>{/each}{/if}
  {/if}
{/snippet}

<svelte:window
  onbeforeunload={(event) => {
    if (dirty || running) {
      event.preventDefault();
      event.returnValue = '';
    }
  }}
/>
<section class="projects">
  <header>
    <div class="heading">
      <FolderGit2 size={23} />
      <div>
        <h1>Infrastructure projects</h1>
        <p>Terraform & Ansible · This runtime</p>
      </div>
    </div>
    <span class="badge">Local workspace</span>
  </header>
  <form
    class="connect"
    onsubmit={(e) => {
      e.preventDefault();
      guard(() => void connect());
    }}
  >
    <label>
      Project location<input
        aria-label="Project location"
        placeholder="/srv/infrastructure or owner/repository"
        bind:value={source}
        disabled={busy || running}
      />
    </label>
    <label class="branch">
      Git branch <span>(optional)</span><input
        placeholder="Repository default"
        bind:value={branch}
        disabled={busy || running}
      />
    </label>
    <button class="primary" disabled={!source.trim() || busy || running}>
      <FolderGit2 size={16} /> Connect project
    </button>
  </form>
  {#if !project}<div class="welcome">
      <FolderGit2 size={40} />
      <h2>Your infrastructure, in one workspace</h2>
      <p>
        Connect a local folder or clone a GitHub repository. Edit source or
        individual fields, review your changes, then run the installed tools on
        this runtime.
      </p>
      <div class="steps">
        <span>01 · Connect</span><span>02 · Edit & review</span><span>
          03 · Plan & run
        </span>
      </div>
      <p>
        GitHub projects become editable local copies. Changes stay on this
        runtime until you publish them yourself.
      </p>
      {#if recent.length}<h3>Recent local projects</h3>
        {#each recent as path}<button
            class="recent"
            onclick={() => (source = path)}
          >
            {path}
          </button>{/each}{/if}
    </div>
  {:else}
    <div class="project-path" title={resolved}>
      <FolderGit2 size={15} />{resolved}
    </div>
    <div class="editor-layout">
      <aside aria-label="Project files">
        <h2>EXPLORER <span>{files.length}</span></h2>
        {#each files as name}<button
            class={{ selected: file === name }}
            disabled={busy || running}
            onclick={() => guard(() => void read(name))}
          >
            <FileCode2 size={15} /><span>
              {name}
            </span>{#if file === name && dirty}<b>●</b>{/if}
          </button>{/each}{#if !files.length}<p>
            No supported project files found.
          </p>{/if}
      </aside>
      <div class="editor">
        {#if file}<div class="filebar">
            <span>
              <FileCode2 size={16} />{file}{#if dirty}<small>
                  Unsaved
                </small>{/if}
            </span><button
              disabled={!dirty || busy || running}
              onclick={() =>
                guard(() => {
                  text = saved;
                  void inspect();
                })}
            >
              Discard draft
            </button>
            <button
              disabled={!dirty || busy || running}
              onclick={() => prepare('save')}
            >
              <Save size={15} /> Review save
            </button>
          </div>
          <div class="modes" role="group" aria-label="Editor view">
            {#each ['visual', 'source', 'diff'] as mode}<button
                class={{ selected: view === mode }}
                onclick={() => (view = mode)}
              >
                {#if mode === 'diff'}<GitCompareArrows
                    size={15}
                  />{/if}{mode === 'visual'
                  ? 'Visual editor'
                  : mode === 'source'
                    ? 'Source'
                    : 'Changes'}
              </button>{/each}<button
              class="refresh"
              disabled={busy || running}
              onclick={inspect}
            >
              <RefreshCw size={14} /> Refresh fields
            </button>
          </div>
          {#if view === 'source'}<textarea
              class="source"
              aria-label="Project source"
              bind:value={text}
              disabled={busy || running}
              spellcheck="false"></textarea>
          {:else if view === 'diff'}<div class="diff">
              <div>
                <h3>Saved source</h3>
                <pre>{saved}</pre>
              </div>
              <div>
                <h3>Working draft</h3>
                <pre>{text}</pre>
              </div>
            </div>
          {:else}<div class="visual">
              <div class="visual-note">
                Edit literal values below, including quotes for strings. Use
                Source for expressions and structural changes.
              </div>
              {#each fields as field}{#if field.kind === 'block'}<h3
                    class="block"
                  >
                    <span>◇</span>{field.label}<small>Line {field.line}</small>
                  </h3>{:else}<label class="field">
                    <span>
                      {field.label}<small>Line {field.line}</small>
                    </span><input
                      aria-label={field.label}
                      value={field.value}
                      disabled={busy ||
                        running ||
                        text.split('\n')[field.line - 1]?.replace(/\r$/, '') !==
                          field.prefix + field.value + field.suffix}
                      oninput={(e) => update(field, e.currentTarget.value)}
                    />
                  </label>{/if}{/each}{#if !fields.length}<p>
                  No editable fields found. Open Source to edit this file.
                </p>{/if}
            </div>{/if}
          <div class="runbar">
            <div class="run-heading">
              <Play size={17} /><strong>Review & execute</strong><span>
                Installed tools · This runtime
              </span>
            </div>
            <label class="trust">
              <input
                type="checkbox"
                bind:checked={trusted}
                disabled={running || busy}
              />I trust this project's providers, modules and tasks to run on
              this runtime.
            </label>{#if !terraform && executable}<div class="options">
                <label>
                  Inventory file<input
                    placeholder="inventory.ini"
                    list="project-inventories"
                    bind:value={inventory}
                    disabled={busy || running}
                  />
                </label><label>
                  Host limit<input
                    bind:value={limit}
                    disabled={busy || running}
                  />
                </label><label>
                  Tags (optional)<input
                    bind:value={tags}
                    disabled={busy || running}
                  />
                </label>
              </div>{/if}
            <div class="run-actions">
              {#if executable}{#each terraform ? ['init', 'validate', 'plan', 'apply'] : ['syntax', 'check', 'run'] as action}<button
                    disabled={busy ||
                      running ||
                      dirty ||
                      !trusted ||
                      (!terraform && (!inventory || !limit))}
                    onclick={() => prepare(action)}
                  >
                    {action === 'apply' || action === 'run'
                      ? 'Review '
                      : ''}{action}
                  </button>{/each}{/if}<button
                disabled={busy || running || dirty}
                onclick={ai}
              >
                <Bot size={16} /> Prepare AI context
              </button>
            </div>
            {#if dirty}<p>
                Save this draft before running tools or preparing AI context.
              </p>{/if}
          </div>
        {:else}<div class="welcome">
            <FileCode2 size={34} />
            <h2>Select a project file</h2>
            <p>
              Choose a Terraform configuration, variables file or Ansible
              playbook from Explorer.
            </p>
          </div>{/if}
      </div>
    </div>
  {/if}
  <datalist id="project-inventories">
    {#each files.filter((name) => name !== file) as name}<option value={name}
      ></option>{/each}
  </datalist>
  {#if busy}<p role="status">Preparing project request…</p>{/if}
  {#if error}<p class="error" role="alert">{error}</p>{/if}
  {#if review}<section
      class="review"
      aria-label="Review project action"
      tabindex="-1"
      bind:this={reviewPanel}
    >
      <h2><ShieldCheck size={19} /> Review {review.op.action}</h2>
      <pre>{review.detail}</pre>
      {@render changeSummary(review.changes)}
      {#if review.op.action === 'save'}<div class="diff">
          <div>
            <h3>Before</h3>
            <pre>{saved}</pre>
          </div>
          <div>
            <h3>After</h3>
            <pre>{text}</pre>
          </div>
        </div>{/if}<button
        class="primary"
        disabled={busy || !review.ticket}
        onclick={approve}
      >
        Approve {review.op.action}
      </button><button disabled={busy} onclick={() => (review = null)}>
        Cancel review
      </button>
    </section>{/if}
  {#if detail}<section class="result" aria-label="Project results">
      <h2>{running ? '● Running on this runtime' : 'Activity & results'}</h2>
      <pre role="status">{detail}</pre>
      {@render changeSummary(changes)}
    </section>{/if}
  {#if discard}<div
      class="discard"
      role="alertdialog"
      aria-label="Unsaved project draft"
    >
      <h2>Discard unsaved changes?</h2>
      <p>Your working draft has not been saved.</p>
      <button
        onclick={() => {
          const next = discard;
          discard = null;
          next?.();
        }}
      >
        Discard draft
      </button><button class="primary" onclick={() => (discard = null)}>
        Keep editing
      </button>
    </div>{/if}
</section>

<style>
  .plan-totals {
    display: flex;
    flex-wrap: wrap;
    gap: 8px;
    margin: 14px 0;
  }
  .total {
    padding: 8px 11px;
    border: 1px solid #ffffff20;
    border-radius: 5px;
    font-size: 12px;
    background: #ffffff07;
  }
  .total strong {
    font-size: 17px;
    margin-right: 4px;
  }
  .create {
    color: #86d9a1;
  }
  .update {
    color: #a1c7ff;
  }
  .replace {
    color: #ffd183;
    border-color: #d6943a65;
  }
  .failed,
  .unreachable {
    color: #ff9d9d;
    border-color: #e0707065;
  }
  .changed {
    color: #ffd183;
  }
  .ok {
    color: #86d9a1;
  }
  .delete {
    color: #ff9d9d;
    border-color: #e0707065;
  }
  .change.replace span,
  .change.delete span {
    color: inherit;
  }
  .review:focus {
    outline: 1px solid var(--accent);
    outline-offset: 3px;
  }
  .projects {
    padding: 24px;
    max-width: 1600px;
    margin: auto;
    color: var(--text, #eee);
  }
  header,
  .heading,
  .filebar,
  .filebar > span,
  .modes,
  .run-heading,
  .run-actions,
  .project-path {
    display: flex;
    align-items: center;
    gap: 10px;
  }
  header {
    justify-content: space-between;
    margin-bottom: 22px;
  }
  h1 {
    font-size: 21px;
    margin: 0;
  }
  h2 {
    font-size: 15px;
  }
  p {
    color: var(--muted, #999);
    font-size: 12px;
    line-height: 1.7;
  }
  header p {
    margin: 4px 0 0;
  }
  .badge,
  small {
    color: var(--muted, #999);
    font-size: 11px;
  }
  .badge {
    padding: 6px 10px;
    border: 1px solid #ffffff20;
    border-radius: 5px;
  }
  .connect {
    display: flex;
    align-items: end;
    gap: 12px;
    padding: 16px;
    background: #ffffff04;
    border: 1px solid #ffffff13;
    border-radius: 8px;
  }
  .connect label:first-child {
    flex: 1;
  }
  label {
    font-size: 12px;
    display: grid;
    gap: 7px;
  }
  .branch {
    width: 180px;
  }
  label span,
  .run-heading > span {
    color: #999;
  }
  input,
  textarea {
    background: #101114;
    border: 1px solid #ffffff20;
    color: inherit;
    border-radius: 5px;
    padding: 9px;
    width: 100%;
    box-sizing: border-box;
    font: inherit;
  }
  button {
    display: inline-flex;
    align-items: center;
    justify-content: center;
    gap: 7px;
    background: #ffffff07;
    border: 1px solid #ffffff18;
    border-radius: 5px;
    padding: 8px 11px;
    color: inherit;
    font-size: 12px;
    cursor: pointer;
  }
  button:hover {
    background: #ffffff12;
  }
  button:disabled {
    opacity: 0.4;
    cursor: default;
  }
  .primary {
    background: var(--accent);
    color: #17110b;
    border-color: var(--accent);
  }
  .welcome {
    text-align: center;
    padding: 55px 25px;
    max-width: 650px;
    margin: auto;
  }
  .welcome > :global(svg) {
    color: var(--accent);
  }
  .steps {
    display: flex;
    justify-content: center;
    gap: 24px;
    margin: 26px 0;
    font-size: 12px;
    color: var(--muted);
  }
  .recent {
    display: flex;
    margin: 8px auto;
  }
  .project-path {
    font-size: 12px;
    color: #aaa;
    margin: 18px 0;
    overflow-wrap: anywhere;
  }
  .editor-layout {
    display: grid;
    grid-template-columns: 220px minmax(0, 1fr);
    border: 1px solid #ffffff18;
    border-radius: 8px;
    overflow: hidden;
  }
  aside {
    background: #ffffff03;
    border-right: 1px solid #ffffff14;
    padding: 12px 8px;
  }
  aside h2 {
    font-size: 10px;
    letter-spacing: 1px;
    color: #aaa;
    display: flex;
    justify-content: space-between;
    padding: 0 8px;
  }
  aside button {
    width: 100%;
    justify-content: start;
    border: 0;
    background: none;
    text-align: left;
    margin: 2px 0;
  }
  aside button span {
    overflow-wrap: anywhere;
    min-width: 0;
  }
  aside :global(svg) {
    flex-shrink: 0;
  }
  .selected {
    background: #f5914518 !important;
    color: var(--accent) !important;
  }
  .filebar {
    justify-content: space-between;
    padding: 12px;
    border-bottom: 1px solid #ffffff14;
  }
  .filebar small {
    color: #d9ad62;
  }
  .modes {
    padding: 10px;
    border-bottom: 1px solid #ffffff12;
  }
  .refresh {
    margin-left: auto;
  }
  .visual {
    padding: 20px;
    min-height: 230px;
  }
  .visual-note {
    font-size: 11px;
    color: #999;
    margin-bottom: 22px;
  }
  .block {
    display: flex;
    align-items: center;
    gap: 9px;
    font-size: 13px;
    border-bottom: 1px solid #ffffff10;
    padding-bottom: 12px;
  }
  .block small {
    margin-left: auto;
  }
  .block > span {
    color: var(--accent);
  }
  .field {
    display: grid;
    grid-template-columns: minmax(110px, 1fr) minmax(130px, 2fr);
    align-items: center;
    margin: 12px 0;
    gap: 15px;
  }
  .field > span {
    color: #ddd;
    display: grid;
    gap: 5px;
  }
  .field input,
  .source,
  pre {
    font-family: 'JetBrains Mono Variable', monospace;
    font-size: 12px;
  }
  .source {
    display: block;
    width: 100%;
    min-height: 340px;
    resize: vertical;
    border: 0;
    border-radius: 0;
    line-height: 1.8;
    padding: 18px;
  }
  .diff {
    display: grid;
    grid-template-columns: 1fr 1fr;
    gap: 1px;
    background: #ffffff14;
  }
  .diff > div {
    min-width: 0;
    background: #17181c;
    padding: 12px;
  }
  .diff h3 {
    font-size: 11px;
    color: var(--accent);
  }
  .diff > div:last-child {
    background: #14201c;
  }
  .diff > div:first-child {
    background: #241a1c;
  }
  pre {
    white-space: pre-wrap;
    overflow-wrap: anywhere;
    line-height: 1.7;
    margin: 10px 0;
    max-height: 450px;
    overflow: auto;
  }
  .runbar {
    padding: 16px;
    border-top: 1px solid #ffffff14;
    background: #ffffff03;
  }
  .run-heading {
    font-size: 12px;
    margin-bottom: 14px;
  }
  .run-heading > span {
    font-size: 10px;
    margin-left: auto;
  }
  .trust {
    display: flex;
    align-items: center;
    color: #bbb;
    margin: 12px 0;
    line-height: 1.7;
  }
  .trust input {
    width: auto;
  }
  .run-actions {
    flex-wrap: wrap;
  }
  .options {
    display: flex;
    gap: 10px;
    margin: 12px 0;
  }
  .options label {
    flex: 1;
    min-width: 0;
  }
  .review,
  .result {
    border: 1px solid #ffffff20;
    border-radius: 7px;
    margin-top: 18px;
    padding: 16px;
  }
  .review {
    border-color: var(--accent);
  }
  .review h2 {
    display: flex;
    gap: 8px;
  }
  .review > button {
    margin: 14px 8px 0 0;
  }
  .error {
    color: #ffb2af;
    padding: 12px;
    background: #b4373720;
  }
  .change {
    display: flex;
    gap: 18px;
    padding: 7px;
    font-size: 12px;
    border-top: 1px solid #ffffff12;
  }
  .change span {
    color: var(--accent);
  }
  .discard {
    position: fixed;
    z-index: 100;
    top: 35%;
    left: 50%;
    transform: translateX(-50%);
    background: #232329;
    box-shadow: 0 0 0 100vmax #0009;
    padding: 28px;
    border: 1px solid #66528a;
    border-radius: 9px;
  }
  .discard button {
    margin-right: 8px;
  }
  @media (max-width: 800px) {
    .plan-totals {
      display: flex;
      flex-wrap: wrap;
      gap: 8px;
      margin: 14px 0;
    }
    .total {
      padding: 8px 11px;
      border: 1px solid #ffffff20;
      border-radius: 5px;
      font-size: 12px;
      background: #ffffff07;
    }
    .total strong {
      font-size: 17px;
      margin-right: 4px;
    }
    .create {
      color: #86d9a1;
    }
    .update {
      color: #a1c7ff;
    }
    .replace {
      color: #ffd183;
      border-color: #d6943a65;
    }
    .failed,
    .unreachable {
      color: #ff9d9d;
      border-color: #e0707065;
    }
    .changed {
      color: #ffd183;
    }
    .ok {
      color: #86d9a1;
    }
    .delete {
      color: #ff9d9d;
      border-color: #e0707065;
    }
    .change.replace span,
    .change.delete span {
      color: inherit;
    }
    .review:focus {
      outline: 1px solid var(--accent);
      outline-offset: 3px;
    }
    .projects {
      padding: 14px;
    }
    .connect {
      flex-wrap: wrap;
    }
    .connect label:first-child {
      flex-basis: 100%;
    }
    .branch {
      flex: 1;
    }
    .editor-layout {
      grid-template-columns: 1fr;
    }
    aside {
      max-height: 150px;
      overflow: auto;
      border-right: 0;
      border-bottom: 1px solid #ffffff14;
    }
    aside button {
      display: inline-flex;
      width: auto;
    }
    .badge {
      display: none;
    }
    .field {
      grid-template-columns: 1fr;
    }
    .modes {
      flex-wrap: wrap;
    }
    .refresh {
      margin-left: 0;
    }
    .options {
      flex-wrap: wrap;
    }
    .diff {
      grid-template-columns: 1fr;
    }
    .run-heading {
      flex-wrap: wrap;
    }
    .run-heading > span {
      margin-left: 0;
    }
    .steps {
      gap: 12px;
    }
    .filebar > span {
      overflow-wrap: anywhere;
      min-width: 0;
    }
  }
</style>
