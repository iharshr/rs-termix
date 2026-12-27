<script lang="ts">
  import type { Api } from './transport';
  import { onMount, onDestroy } from 'svelte';
  import {
    ArrowLeft,
    Bot,
    ChevronDown,
    FileCode2,
    FolderGit2,
    GitCompareArrows,
    RefreshCw,
    Save,
  } from '@lucide/svelte';
  import Banner from './lib/Banner.svelte';
  import Badge from './lib/Badge.svelte';
  import Button from './lib/Button.svelte';
  import ConfirmDialog from './lib/ConfirmDialog.svelte';
  import Field from './lib/Field.svelte';
  import Menu from './lib/Menu.svelte';
  import Select from './lib/Select.svelte';
  import TextArea from './lib/TextArea.svelte';
  import TextInput from './lib/TextInput.svelte';
  import VirtualList from './lib/VirtualList.svelte';
  import { plain } from './lib/format';
  import { slow } from './lib/slow.svelte';
  import ProjectOutput from './ProjectOutput.svelte';
  import Review from './projects/Review.svelte';
  import RunView from './projects/RunView.svelte';
  import {
    clean,
    inventories,
    toolNames,
    type Field as Value,
    type Op,
    type Question,
    type Reply,
    type Run,
    type Tool,
  } from './projects/api';

  let {
    api,
    onprepare,
    onstate,
    enabled = true,
  }: {
    api: Api;
    onprepare: (text: string) => void;
    onstate: (blocked: boolean) => void;
    /** False: project access is off, and a draft cannot be saved. */
    enabled?: boolean;
  } = $props();
  const OFF = 'Projects access is off.';
  async function copyDraft() {
    try {
      await navigator.clipboard.writeText(text);
      note = 'Draft copied.';
    } catch {
      error = 'Could not copy. Select the text and copy it.';
    }
  }

  /** The names of the files, so that a reloaded page can list them again. */
  const REMEMBERED = 'rs-termix.project';
  /** A review ticket is good for 10 minutes; do not send one that is nearly old. */
  const TICKET = 590_000;
  const BUSY_RUNTIME = 'Wait for the running project job to finish';
  const UNTRUSTED = 'Trust this project before planning.';
  /** The same refusal, as the reviewed actions word it. */
  const UNCONFIRMED = 'Confirm project trust before running any tool';

  let source = $state(''),
    branch = $state(''),
    project = $state(''),
    resolved = $state(''),
    files = $state.raw<string[]>([]),
    recent = $state.raw<string[]>([]),
    file = $state(''),
    revision = $state(''),
    text = $state(''),
    saved = $state(''),
    fields = $state.raw<Value[]>([]),
    trusted = $state(false),
    busy = $state(false),
    note = $state(''),
    error = $state(''),
    pollError = $state(''),
    inventory = $state(''),
    limit = $state('all'),
    tags = $state(''),
    question = $state<Question | null>(null),
    trust = $state<{ action: string; busy: boolean } | null>(null),
    view = $state('visual'),
    discard = $state<(() => void) | null>(null),
    tools = $state<Tool[]>([]),
    checkingTools = $state(true),
    cancelling = $state(false),
    run = $state.raw<Run | null>(null),
    showRun = $state(false),
    /** On a narrow pane: the file list instead of the file. */
    listing = $state(false),
    clone = $state<{ id: number; output: string } | null>(null),
    now = $state(Date.now());

  const running = $derived(!!run?.running);
  // Unknown is not missing: the engine reports a missing tool itself.
  const missing = (name: string) =>
    tools.some((tool) => tool.name === name && !tool.found);
  const localPath = $derived(/^(\/|[a-z]:[\\/]|\\\\)/i.test(source.trim()));
  const needsGit = $derived(!!source.trim() && !localPath && missing('git'));
  const dirty = $derived(text !== saved);
  const lines = $derived(text.split('\n'));
  const terraform = $derived(/\.(tf|tfvars)$/.test(file));
  const executable = $derived(terraform || /\.ya?ml$/.test(file));
  const runner = $derived(terraform ? 'terraform' : 'ansible-playbook');
  const candidates = $derived(inventories(files, file));
  const reason = $derived(
    missing(runner)
      ? `${toolNames[runner]} is not installed on the computer running rs-termix. Install it, then check again. If you changed PATH, restart rs-termix first.`
      : dirty
        ? 'Save this draft before running tools.'
        : running
          ? 'Wait for the running job to finish.'
          : terraform
            ? undefined
            : !candidates.length
              ? 'This project has no inventory file (hosts, inventory or .ini).'
              : !inventory
                ? 'Choose an inventory file.'
                : !limit.trim()
                  ? 'Enter a host limit.'
                  : undefined,
  );
  const editable = (field: Value) =>
    lines[field.line - 1]?.replace(/\r$/, '') ===
    field.prefix + field.value + field.suffix;
  const waiting = slow(() => busy);

  let timer: ReturnType<typeof setTimeout> | undefined,
    following: { close(): void } | undefined,
    destroyed = false,
    polling = false,
    pollFailures = 0;

  const call = (op: Op | (Record<string, unknown> & { action: string })) =>
    api.request<Reply>('/api/projects', {
      method: 'POST',
      body: JSON.stringify(op),
    });
  const message = (e: unknown, fallback = 'Project request failed') =>
    plain(e instanceof Error ? e.message : fallback, 600);

  $effect(() => {
    onstate(dirty || running || busy);
  });
  // A review that is open when access goes cannot be approved.
  $effect(() => {
    if (!enabled) question = null;
  });
  // The remaining time of a saved plan, while it can still be applied.
  $effect(() => {
    const until = run?.validUntil ?? 0;
    now = Date.now();
    if (until <= now) return;
    const clock = setInterval(() => {
      now = Date.now();
      if (now >= until) clearInterval(clock);
    }, 1000);
    return () => clearInterval(clock);
  });

  async function checkTools() {
    checkingTools = true;
    try {
      tools = (await call({ action: 'tools' })).tools || [];
    } catch {
      tools = [];
    } finally {
      checkingTools = false;
    }
  }
  onMount(() => {
    void checkTools();
    call({ action: 'recent' })
      .then((r) => (recent = r.recent || []))
      .catch((e) => (error = message(e)));
    void attach();
  });
  onDestroy(() => {
    destroyed = true;
    stopFollowing();
  });

  function remember() {
    try {
      sessionStorage.setItem(REMEMBERED, JSON.stringify({ project, files }));
    } catch {}
  }
  function remembered(id: string): string[] | undefined {
    try {
      const kept = JSON.parse(sessionStorage.getItem(REMEMBERED) || 'null');
      if (kept?.project === id && Array.isArray(kept.files)) return kept.files;
    } catch {}
  }

  /** Finds the run of a page that was loaded again: running, or to be applied. */
  async function attach() {
    let r: Reply;
    try {
      r = await call({ action: 'status', job: '' });
    } catch {
      // Nothing to find. The next action says what is wrong.
      return;
    }
    if (destroyed || !r.job || busy) return;
    // Every connect gives a new project ID, so the folder tells them apart.
    if (project && r.source !== resolved) {
      if (r.running)
        error = `A job is running in ${plain(r.source ?? '', 600)}. Connect that folder to watch or cancel it.`;
      return;
    }
    if (!project) {
      project = r.project || '';
      resolved = r.source || '';
      source = resolved;
      files = remembered(project) ?? (r.file ? [r.file] : []);
      try {
        const current = await call({ action: 'read', project, file: r.file! });
        show(r.file!, current);
      } catch {}
    }
    startRun(r);
    // An old result waits behind "Show the last run"; what may have changed
    // real infrastructure is shown.
    if (!r.running && !r.validFor && !['apply', 'run'].includes(r.action ?? ''))
      showRun = false;
  }

  function stopFollowing() {
    clearTimeout(timer);
    following?.close();
    following = undefined;
  }
  function startRun(r: Reply, action = r.action || '') {
    stopFollowing();
    pollFailures = 0;
    pollError = '';
    cancelling = false;
    const job = r.job || '';
    run = {
      job,
      action,
      file: r.file || file,
      project: r.project || project,
      revision: r.revision || revision,
      running: !!r.running,
      detail: r.detail || '',
      phase: r.phase || '',
      elapsed: r.elapsed || 0,
      changes: r.changes || [],
      plan: r.plan,
      output: clean(r.output || ''),
      streamed: false,
      validUntil: r.validFor ? Date.now() + r.validFor * 1000 : 0,
    };
    showRun = true;
    listing = false;
    if (r.running) {
      follow(job);
      schedule(500);
    }
  }
  function follow(job: string) {
    if (!job) return;
    let next = 0;
    following = api.stream(
      async (from) => {
        const reply = await call({
          action: 'stream',
          job,
          ...(from === undefined ? {} : { from }),
        });
        return reply as unknown as { id: string; ticket: string };
      },
      {
        frame(frame) {
          if (run?.job !== job || !run.running || frame.type !== 'output')
            return;
          const first = frame.first ?? next;
          const seen = Math.max(0, next - first);
          const added = (frame.lines as string[]).slice(seen);
          const gap = frame.skipped || first > next;
          next = Math.max(next, first + (frame.lines?.length ?? 0));
          if (!added.length && !gap) return;
          run = {
            ...run,
            streamed: true,
            output:
              (run.streamed ? run.output : '') +
              (gap ? '[... some output omitted ...]\n' : '') +
              added.map((line) => clean(line) + '\n').join(''),
          };
        },
      },
    );
  }
  function schedule(ms: number) {
    clearTimeout(timer);
    timer = setTimeout(poll, document.hidden ? Math.max(ms, 10_000) : ms);
  }
  function visible() {
    if (!document.hidden && run?.running) schedule(0);
  }
  async function poll() {
    const job = run?.job;
    if (destroyed || !job) return;
    // One at a time; a new run waits for the old request.
    if (polling) return schedule(500);
    polling = true;
    try {
      const r = await call({ action: 'status', job });
      if (destroyed || run?.job !== job) return;
      pollFailures = 0;
      pollError = '';
      const done = !r.running;
      run = {
        ...run,
        running: !done,
        detail: r.detail || '',
        phase: r.phase || '',
        elapsed: r.elapsed || 0,
        changes: r.changes || [],
        plan: r.plan,
        output:
          r.output && (done || !run.streamed) ? clean(r.output) : run.output,
        validUntil: r.validFor ? Date.now() + r.validFor * 1000 : 0,
      };
      if (done) {
        // The job is over, so a failed cancel request no longer matters.
        cancelling = false;
        following?.close();
        following = undefined;
      } else schedule(1000);
    } catch (e) {
      if (destroyed || run?.job !== job) return;
      pollError = message(e, 'Unable to read job status');
      const status = (e as { status?: number }).status;
      // Only a refusal ends polling. A lost connection keeps the run
      // cancellable until the runtime answers again.
      if (status && status < 500 && ![401, 408, 429].includes(status)) {
        stopFollowing();
        run = {
          ...run,
          running: false,
          unknown: true,
          validUntil: 0,
          plan: undefined,
          detail:
            'Job status is unavailable. Execution may still be running on the computer running rs-termix. Verify its state before starting another operation.',
        };
      } else if (++pollFailures >= 3) {
        run = {
          ...run,
          detail:
            'Job status is unavailable. The run may still be active on the computer running rs-termix. Retrying…',
        };
        schedule(5000);
      } else schedule(2000);
    } finally {
      polling = false;
    }
  }
  async function cancel() {
    if (cancelling || !run) return;
    const job = run.job;
    cancelling = true;
    error = '';
    try {
      const r = await call({ action: 'cancel', job });
      // The next status poll reports the end of the job.
      if (run?.job === job && run.running && r.running)
        run = { ...run, detail: r.detail || run.detail };
    } catch (e) {
      cancelling = false;
      error = message(e, 'Unable to cancel the run');
    }
  }

  async function work(fn: () => Promise<void>) {
    if (busy) return;
    busy = true;
    error = '';
    note = '';
    try {
      await fn();
    } catch (e) {
      question = null;
      error = message(e);
      const raw = (e as Error).message;
      if (raw === UNTRUSTED || raw === UNCONFIRMED) trusted = false;
      // Another page started a run: show it.
      if (raw === BUSY_RUNTIME && !running) void attach();
    } finally {
      busy = false;
    }
  }
  function guard(fn: () => void) {
    if (dirty) discard = fn;
    else fn();
  }
  async function connect() {
    if (needsGit || !source.trim() || running) return;
    await work(async () => {
      let r: Reply;
      clone = null;
      try {
        r = await call({ action: 'connect', source, branch });
      } catch (e) {
        const { output } = e as { output?: string };
        if (output) clone = { id: Date.now(), output: clean(output) };
        throw e;
      }
      stopFollowing();
      run = null;
      showRun = false;
      project = r.project || '';
      clone = r.output ? { id: Date.now(), output: clean(r.output) } : null;
      resolved = r.source || source;
      files = r.files || [];
      file = '';
      text = saved = '';
      fields = [];
      revision = '';
      inventory = '';
      limit = 'all';
      tags = '';
      trusted = !!r.trusted;
      note = r.detail || 'Project connected. Select a file to begin.';
      remember();
    });
  }
  function show(name: string, r: Reply) {
    file = name;
    text = saved = r.text || '';
    revision = r.revision || '';
    fields = r.fields || [];
    trusted = !!r.trusted;
    const found = inventories(files, name);
    if (!found.includes(inventory))
      inventory = found.length === 1 ? found[0] : '';
  }
  async function read(name: string) {
    await work(async () => {
      show(name, await call({ action: 'read', project, file: name }));
      showRun = false;
      listing = false;
    });
  }
  async function inspect() {
    // The draft stays in the page while access is off.
    if (!enabled) return;
    await work(async () => {
      const r = await call({ action: 'inspect', project, file, text });
      fields = r.fields || [];
    });
  }
  function update(field: Value, value: string) {
    if (busy || running) return;
    if (!editable(field)) {
      error =
        'Source changed. Refresh visual fields before editing this value.';
      return;
    }
    const next = [...lines];
    const cr = next[field.line - 1]?.endsWith('\r') ? '\r' : '';
    next[field.line - 1] = field.prefix + value + field.suffix + cr;
    text = next.join('\n');
    fields = fields.map((f) => (f === field ? { ...f, value } : f));
  }

  /** The buttons that run a tool. Trust is asked first, once per project. */
  function start(action: string) {
    if (reason || busy) return;
    if (!trusted) trust = { action, busy: false };
    else void go(action, false);
  }
  async function go(action: string, again: boolean) {
    if (action !== 'preview') return ask(action, again);
    await work(async () => {
      startRun(
        await call({ action: 'preview', project, file, revision }),
        'preview',
      );
    });
  }
  async function confirmTrust() {
    const asked = trust;
    if (!asked || asked.busy) return;
    trust = { ...asked, busy: true };
    try {
      await call({ action: 'trust', project, on: true });
      trusted = true;
      trust = null;
      await go(asked.action, true);
    } catch (e) {
      trust = null;
      error = message(e);
    }
  }
  async function revoke() {
    error = '';
    try {
      await call({ action: 'trust', project, on: false });
      trusted = false;
    } catch (e) {
      error = message(e);
    }
  }

  function operation(action: string): Op {
    if (action === 'apply' && run)
      return {
        action,
        project: run.project,
        file: run.file,
        revision: run.revision,
      };
    return {
      action,
      project,
      file,
      revision,
      ...(action === 'save'
        ? { text }
        : terraform
          ? {}
          : { inventory, limit, tags }),
    };
  }
  /** Asks the runtime for a review and its ticket, then asks the user. */
  async function ask(action: string, again: boolean, note = '', op?: Op) {
    await work(async () => {
      const sent = op ?? operation(action);
      const r = await call(sent);
      question = {
        op: sent,
        detail: r.detail || '',
        ticket: r.ticket || '',
        changes: r.changes || [],
        plan: r.plan,
        made: Date.now(),
        again,
        note,
        busy: false,
      };
    });
  }
  async function approve() {
    const asked = question;
    if (!asked?.ticket || asked.busy) return;
    const action = String(asked.op.action);
    const renew = () =>
      ask(
        action,
        true,
        'The review expired. Read it again before you approve.',
        asked.op,
      );
    if (action === 'apply' && !(run && run.validUntil > Date.now())) {
      question = null;
      error = 'This plan expired. Plan again to apply.';
      return;
    }
    // Busy also while an old review is made again: Cancel must not be undone.
    question = { ...asked, busy: true };
    if (Date.now() - asked.made > TICKET) return renew();
    let expired = false;
    await work(async () => {
      let r: Reply;
      try {
        r = await call({ ...asked.op, ticket: asked.ticket });
      } catch (e) {
        if ((e as { code?: string }).code !== 'review-expired') throw e;
        expired = true;
        return;
      }
      question = null;
      if (action === 'save') {
        text = saved = r.text ?? text;
        revision = r.revision || '';
        fields = r.fields || [];
        note = r.detail || '';
        // A saved file ends the validity of a plan.
        if (run) run = { ...run, validUntil: 0 };
      } else startRun(r, action);
    });
    if (expired) await renew();
  }
  async function ai() {
    await work(async () => {
      const r = await call({
        action: 'ai',
        project,
        file,
        revision,
        ...(run && !run.unknown ? { job: run.job } : {}),
      });
      onprepare(r.prompt || '');
    });
  }

  const advanced = () =>
    (terraform
      ? [
          ['init', 'Init…'],
          ['validate', 'Validate…'],
          ['plan', 'Plan only…'],
        ]
      : [
          ['syntax', 'Syntax check…'],
          ['run', 'Run playbook…'],
        ]
    ).map(([action, label]) => ({
      label,
      reason,
      run: () => start(action),
    }));
  const trustVerb = $derived(
    !trust
      ? ''
      : trust.action === 'preview' || trust.action === 'plan'
        ? 'Trust and plan'
        : trust.action === 'check' || trust.action === 'syntax'
          ? 'Trust and check'
          : trust.action === 'run'
            ? 'Trust and run'
            : `Trust and ${trust.action}`,
  );
</script>

<svelte:window
  onbeforeunload={(event) => {
    // A run goes on in the runtime, and the page finds it again.
    if (dirty) {
      event.preventDefault();
      event.returnValue = '';
    }
  }}
/>
<svelte:document onvisibilitychange={visible} />

{#snippet entry(name: string)}
  <button
    class={['entry', { selected: file === name }]}
    aria-current={file === name || undefined}
    disabled={busy}
    onclick={() =>
      file === name && dirty
        ? ((showRun = false), (listing = false))
        : guard(() => void read(name))}
  >
    <FileCode2 size={15} aria-hidden="true" /><span>
      {plain(name, 300)}
    </span>{#if file === name && dirty}<b aria-hidden="true">●</b>{/if}
  </button>
{/snippet}

<section class="projects">
  <header>
    <FolderGit2 size={22} aria-hidden="true" />
    <div>
      <h1>Infrastructure projects</h1>
      <p>Terraform & Ansible on the computer running rs-termix</p>
    </div>
  </header>
  <form
    class="connect"
    onsubmit={(e) => {
      e.preventDefault();
      guard(() => void connect());
    }}
  >
    <div class="location">
      <Field label="Project location">
        {#snippet children(control)}
          <TextInput
            {...control}
            placeholder="/srv/infrastructure or owner/repository"
            bind:value={source}
            disabled={busy || running}
          />
        {/snippet}
      </Field>
    </div>
    <div class="branch">
      <Field label="Git branch" optional>
        {#snippet children(control)}
          <TextInput
            {...control}
            placeholder="Repository default"
            bind:value={branch}
            disabled={busy || running}
          />
        {/snippet}
      </Field>
    </div>
    <Button
      type="submit"
      variant={project ? 'secondary' : 'primary'}
      icon={FolderGit2}
      disabled={!source.trim() || busy || undefined}
      reason={needsGit
        ? 'Git is needed to clone from GitHub.'
        : running
          ? 'Wait for the running job to finish.'
          : undefined}
    >
      Connect project
    </Button>
  </form>
  <div class="tools" role="group" aria-label="Installed tools">
    {#if checkingTools && !tools.length}<span>Checking installed tools…</span>
    {:else if !tools.length}<span>Could not check installed tools.</span>
    {:else}{#each tools as tool (tool.name)}<span
          title={tool.found
            ? clean(`${tool.path}\n${tool.version}`)
            : undefined}
        >
          <Badge tone={tool.found ? 'neutral' : 'warn'}>
            {toolNames[tool.name] || plain(tool.name, 40)}
            {tool.found
              ? tool.version.match(/\d+(\.\d+)+/)?.[0] || 'found'
              : 'not found'}
          </Badge>
        </span>{/each}{/if}
    <Button
      size="sm"
      variant="ghost"
      icon={RefreshCw}
      disabled={checkingTools}
      onclick={checkTools}
    >
      Check again
    </Button>
    {#if needsGit}<p class="warning">
        Git is needed to clone from GitHub. Git is not installed on the computer
        running rs-termix. Install it, then check again. If you changed PATH,
        restart rs-termix first. You can also open a local folder.
      </p>{/if}
  </div>
  {#if !enabled}
    <Banner tone="warn">
      {OFF} Nothing can be saved or run until rs-termix is started with --enable-projects.
      Your draft stays here.
      {#snippet actions()}
        <Button size="sm" onclick={() => void copyDraft()}>Copy draft</Button>
      {/snippet}
    </Banner>
  {/if}
  {#if error}<Banner tone="bad">{error}</Banner>{/if}
  {#if note}<p class="note" role="status">{plain(note, 1000)}</p>{/if}
  {#if waiting.current !== 'none' && busy}<p class="note" role="status">
      {waiting.current === 'message'
        ? 'Still working…'
        : 'Preparing project request…'}
    </p>{/if}
  {#if !project}<div class="welcome">
      <h2>Your infrastructure, in one workspace</h2>
      <p>
        Connect a local folder or clone a GitHub repository. Edit source or
        single values, then plan or check with the tools installed on the
        computer running rs-termix. GitHub projects become editable local
        copies; nothing is published for you.
      </p>
      {#if recent.length}<h3>Recent projects</h3>
        <ul>
          {#each recent as path (path)}<li>
              <Button
                variant="ghost"
                icon={FolderGit2}
                disabled={busy}
                onclick={() => {
                  source = path;
                  branch = '';
                  void connect();
                }}
              >
                {plain(path, 600)}
              </Button>
            </li>{/each}
        </ul>{/if}
    </div>
  {:else}
    <div class="project-path">
      <FolderGit2 size={15} aria-hidden="true" />
      <span>{plain(resolved, 600)}</span>
      {#if trusted}<Badge tone="ok">Trusted</Badge>
        <Button size="sm" variant="ghost" onclick={revoke}>Revoke</Button>{/if}
      {#if run && !showRun}<Button size="sm" onclick={() => (showRun = true)}>
          {running ? 'Show the running job' : 'Show the last run'}
        </Button>{/if}
    </div>
    <div class={['editor-layout', { listing: listing || (!file && !showRun) }]}>
      <aside aria-label="Project files">
        <h2>Files <span>{files.length}</span></h2>
        {#if files.length > 100}
          <div class="long">
            <VirtualList
              items={files}
              key={(name) => name}
              height={32}
              label="Files"
              as="list"
            >
              {#snippet row(name)}{@render entry(name)}{/snippet}
            </VirtualList>
          </div>
        {:else}{#each files as name (name)}{@render entry(name)}{/each}{/if}
        {#if !files.length}<p>No supported project files found.</p>{/if}
      </aside>
      <div class="editor">
        <div class="back">
          <Button
            size="sm"
            variant="ghost"
            icon={ArrowLeft}
            onclick={() => (listing = true)}
          >
            Files
          </Button>
        </div>
        {#if run && showRun}
          <RunView
            {run}
            {now}
            {busy}
            {cancelling}
            error={pollError}
            onback={() => (showRun = false)}
            oncancel={cancel}
            onapply={() =>
              trusted
                ? void ask('apply', false)
                : (trust = { action: 'apply', busy: false })}
          />
        {:else if file}
          <div class="filebar">
            <span class="name">
              <FileCode2 size={16} aria-hidden="true" />{plain(file, 300)}
              {#if dirty}<Badge tone="warn">Unsaved</Badge>{/if}
            </span>
            <Button
              size="sm"
              variant="ghost"
              disabled={!dirty || busy || running}
              onclick={() =>
                guard(() => {
                  text = saved;
                  void inspect();
                })}
            >
              Discard draft
            </Button>
            <Button
              size="sm"
              icon={Save}
              disabled={!dirty || busy || running || !enabled || undefined}
              reason={enabled ? undefined : OFF}
              onclick={() => void ask('save', false)}
            >
              Review save
            </Button>
          </div>
          <div class="modes" role="group" aria-label="Editor view">
            {#each [['visual', 'Visual editor'], ['source', 'Source'], ['diff', 'Changes']] as [mode, label] (mode)}
              <Button
                size="sm"
                variant="ghost"
                icon={mode === 'diff' ? GitCompareArrows : undefined}
                pressed={view === mode}
                onclick={() => (view = mode)}
              >
                {label}
              </Button>
            {/each}
            <span class="refresh">
              <Button
                size="sm"
                variant="ghost"
                icon={RefreshCw}
                disabled={busy || running || undefined}
                reason={enabled ? undefined : OFF}
                onclick={inspect}
              >
                Refresh fields
              </Button>
            </span>
          </div>
          {#if view === 'source'}
            <div class="source">
              <TextArea
                aria-label="Project source"
                rows={14}
                bind:value={text}
                disabled={busy || running}
              />
            </div>
          {:else if view === 'diff'}<div class="diff">
              <div>
                <h3>Saved source</h3>
                <pre>{clean(saved)}</pre>
              </div>
              <div>
                <h3>Working draft</h3>
                <pre>{clean(text)}</pre>
              </div>
            </div>
          {:else}<div class="visual">
              <p>
                Edit literal values below, including quotes for strings. Use
                Source for expressions and structural changes.
              </p>
              {#each fields as field (field.line)}{#if field.kind === 'block'}<h3>
                    {plain(field.label, 300)}<small>Line {field.line}</small>
                  </h3>{:else}<div class="value">
                    <span aria-hidden="true">
                      {plain(field.label, 300)}<small>Line {field.line}</small>
                    </span>
                    <TextInput
                      aria-label={plain(field.label, 300)}
                      value={field.value}
                      disabled={busy || running || !editable(field)}
                      oninput={(e) => update(field, e.currentTarget.value)}
                    />
                  </div>{/if}{/each}{#if !fields.length}<p>
                  No editable fields found. Open Source to edit this file.
                </p>{/if}
            </div>{/if}
          <div class="runbar">
            {#if executable && !terraform}
              <div class="options">
                <Field label="Inventory file">
                  {#snippet children(control)}
                    <Select
                      {...control}
                      bind:value={inventory}
                      placeholder="Choose an inventory"
                      options={candidates.map((name) => ({
                        value: name,
                        label: plain(name, 300),
                      }))}
                      disabled={busy || running}
                    />
                  {/snippet}
                </Field>
                <Field label="Host limit">
                  {#snippet children(control)}
                    <TextInput
                      {...control}
                      bind:value={limit}
                      disabled={busy || running}
                    />
                  {/snippet}
                </Field>
                <Field label="Tags" optional>
                  {#snippet children(control)}
                    <TextInput
                      {...control}
                      bind:value={tags}
                      disabled={busy || running}
                    />
                  {/snippet}
                </Field>
              </div>
            {/if}
            <div class="actions">
              {#if executable}
                <Button
                  variant="primary"
                  {busy}
                  {reason}
                  onclick={() => start(terraform ? 'preview' : 'check')}
                >
                  {terraform ? 'Plan' : 'Check…'}
                </Button>
                <Menu label="Advanced" items={advanced}>
                  {#snippet trigger(props)}
                    <Button {...props} icon={ChevronDown}>Advanced</Button>
                  {/snippet}
                </Menu>
              {/if}
              <Button
                variant="ghost"
                icon={Bot}
                disabled={busy || undefined}
                reason={running
                  ? 'Wait for the running job to finish.'
                  : dirty
                    ? 'Save this draft before preparing AI context.'
                    : undefined}
                onclick={ai}
              >
                Prepare AI context
              </Button>
            </div>
            {#if executable && reason}<p class="reason" aria-hidden="true">
                {reason}
              </p>{/if}
          </div>
        {:else}<div class="welcome">
            <h2>Select a project file</h2>
            <p>
              Choose a Terraform configuration, variables file or Ansible
              playbook from the file list.
            </p>
          </div>{/if}
      </div>
    </div>
  {/if}
  {#if clone}{#key clone.id}<ProjectOutput
        title="Clone output"
        output={clone.output}
      />{/key}{/if}
</section>

<Review
  {question}
  root={resolved}
  {saved}
  {text}
  onconfirm={approve}
  oncancel={() => (question = null)}
/>
<ConfirmDialog
  open={!!trust}
  title="Trust this project?"
  verb={trustVerb}
  tone="default"
  busy={trust?.busy}
  backdrop={false}
  onconfirm={confirmTrust}
  oncancel={() => (trust = null)}
>
  {#snippet body()}
    <p>
      {terraform
        ? 'Planning runs code from this folder on the computer running rs-termix with your permissions: Terraform providers, modules and data sources.'
        : 'This runs code from this folder on the computer running rs-termix with your permissions: playbooks, inventory scripts and plugins.'}
      rs-termix does not sandbox it. Only continue if you know where the project came
      from.
    </p>
    <p class="path">{plain(resolved, 600)}</p>
  {/snippet}
</ConfirmDialog>
<ConfirmDialog
  open={!!discard}
  title="Discard unsaved changes?"
  body="Your working draft has not been saved."
  verb="Discard draft"
  cancel="Keep editing"
  onconfirm={() => {
    const next = discard;
    discard = null;
    next?.();
  }}
  oncancel={() => (discard = null)}
/>

<style>
  .projects {
    container: projects / inline-size;
    box-sizing: border-box;
    max-width: 100rem;
    min-width: 0;
    margin: auto;
    padding: var(--inset);
    color: var(--c-text);
  }
  header {
    display: flex;
    align-items: center;
    gap: var(--s-5);
    margin-bottom: var(--s-5);
  }
  h1 {
    margin: 0;
    font: var(--fw-title) var(--fs-title) / var(--lh-title) var(--font-mono);
  }
  h2,
  h3 {
    margin: 0 0 var(--s-4);
    font: var(--fw-title) var(--fs-body) / var(--lh-body) var(--font-mono);
    overflow-wrap: anywhere;
  }
  p {
    color: var(--c-text-2);
    font: var(--fw-body) var(--fs-caption) / var(--lh-body) var(--font-prose);
    overflow-wrap: anywhere;
  }
  header p {
    margin: 0;
  }
  .connect {
    display: flex;
    flex-wrap: wrap;
    align-items: flex-end;
    gap: var(--s-5);
  }
  .location {
    flex: 3 1 16rem;
  }
  .branch {
    flex: 1 1 10rem;
  }
  .tools {
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    gap: var(--s-4);
    margin: var(--s-4) 0;
    color: var(--c-text-2);
    font-size: var(--fs-caption);
  }
  .tools p {
    flex-basis: 100%;
    margin: 0;
  }
  p.warning,
  p.reason {
    color: var(--c-warn);
  }
  .welcome {
    max-width: 40rem;
    margin: auto;
    padding: var(--s-6);
    text-align: center;
  }
  .welcome ul {
    list-style: none;
    margin: 0;
    padding: 0;
  }
  .project-path {
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    gap: var(--s-4);
    margin: var(--s-5) 0;
    font-size: var(--fs-caption);
  }
  .project-path > span:first-of-type {
    min-width: 0;
    margin-right: auto;
    overflow-wrap: anywhere;
  }
  .editor-layout {
    display: grid;
    grid-template-columns: 14rem minmax(0, 1fr);
    border: var(--border-width) solid var(--c-line);
    border-radius: var(--r-2);
    overflow: hidden;
  }
  aside {
    min-width: 0;
    padding: var(--s-5) var(--s-4);
    background: var(--c-panel);
    border-right: var(--border-width) solid var(--c-line);
  }
  aside h2 {
    display: flex;
    justify-content: space-between;
    padding: 0 var(--s-4);
    color: var(--c-text-2);
  }
  .long {
    display: flex;
    flex-direction: column;
    height: 24rem;
  }
  .entry {
    display: flex;
    align-items: center;
    gap: var(--s-4);
    width: 100%;
    min-height: max(var(--h-md), var(--hit));
    padding: var(--s-2) var(--s-4);
    border: 0;
    border-radius: var(--r-2);
    background: none;
    color: inherit;
    font: inherit;
    text-align: left;
    cursor: pointer;
  }
  .entry span {
    min-width: 0;
    overflow-wrap: anywhere;
  }
  .entry :global(svg) {
    flex: none;
  }
  .entry:hover {
    background: var(--c-hover);
  }
  .entry:focus-visible {
    outline: var(--ring-width) solid var(--c-ring);
    outline-offset: var(--ring-inset);
  }
  .entry.selected {
    background: var(--c-selected);
    color: var(--c-accent-text);
  }
  .editor {
    min-width: 0;
  }
  .back {
    display: none;
  }
  .filebar,
  .modes,
  .actions {
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    gap: var(--s-4);
  }
  .filebar,
  .modes {
    padding: var(--s-4) var(--s-5);
    border-bottom: var(--border-width) solid var(--c-line);
  }
  .name {
    display: flex;
    align-items: center;
    gap: var(--s-4);
    min-width: 0;
    margin-right: auto;
    overflow-wrap: anywhere;
  }
  .refresh {
    margin-left: auto;
  }
  .source,
  .visual,
  .runbar {
    padding: var(--s-5);
  }
  .source :global(textarea) {
    width: 100%;
    box-sizing: border-box;
    max-height: 60vh;
  }
  .visual h3 {
    display: flex;
    justify-content: space-between;
    gap: var(--s-5);
    padding-bottom: var(--s-4);
    border-bottom: var(--border-width) solid var(--c-line);
  }
  small {
    color: var(--c-text-3);
    font-size: var(--fs-caption);
  }
  .value {
    display: grid;
    grid-template-columns: minmax(7rem, 1fr) minmax(8rem, 2fr);
    align-items: center;
    gap: var(--s-5);
    margin: var(--s-4) 0;
  }
  .value > span {
    display: grid;
    min-width: 0;
    overflow-wrap: anywhere;
  }
  .diff {
    display: grid;
    grid-template-columns: 1fr 1fr;
    gap: var(--border-width);
    background: var(--c-line);
  }
  .diff > div {
    min-width: 0;
    padding: var(--s-5);
    background: var(--c-panel);
  }
  .diff pre {
    max-height: 28rem;
    overflow: auto;
    white-space: pre-wrap;
    overflow-wrap: anywhere;
    font-size: var(--fs-caption);
  }
  .runbar {
    border-top: var(--border-width) solid var(--c-line);
    background: var(--c-panel);
  }
  .options {
    display: grid;
    grid-template-columns: repeat(auto-fit, minmax(10rem, 1fr));
    gap: var(--s-5);
    margin-bottom: var(--s-5);
  }
  .reason {
    margin: var(--s-4) 0 0;
  }
  .path {
    font-family: var(--font-mono);
  }
  /* Below wide: one column, and a way back to the files. */
  @container projects (width < 47.5rem) {
    .editor-layout {
      grid-template-columns: minmax(0, 1fr);
    }
    aside {
      display: none;
      border-right: 0;
    }
    .back {
      display: block;
      padding: var(--s-2) var(--s-4);
    }
    .listing aside {
      display: block;
    }
    .listing .editor {
      display: none;
    }
    .value,
    .diff {
      grid-template-columns: minmax(0, 1fr);
    }
  }
</style>
