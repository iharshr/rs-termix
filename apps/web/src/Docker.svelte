<script lang="ts">
  import { untrack, tick } from 'svelte';
  import type { Host } from './types';
  import { sshCause, type SshCause } from './ssh';
  import SshActions from './SshActions.svelte';
  type Row = {
    kind: string;
    id: string;
    name: string;
    image: string;
    status: string;
    file?: string;
    recovery?: boolean;
  };
  type Reply = {
    rows: Row[];
    detail: string;
    ticket: string | null;
    job: string | null;
    running: boolean;
  };
  type Op = {
    action: string;
    id?: string;
    image?: string;
    local?: boolean;
    remote?: boolean;
    file?: string;
    job?: string;
    name?: string;
    live?: boolean;
  };
  let {
    hosts,
    request,
    visible,
    onprepare,
    ondownload,
  }: {
    hosts: Host[];
    request: <T>(url: string, options?: RequestInit) => Promise<T>;
    visible: boolean;
    onprepare: (draft: string) => void;
    ondownload?: (file: string) => Promise<void>;
  } = $props();
  // What can be done about the message in `error`.
  let cause = $state<
    (SshCause & { message: string; again?: () => void }) | null
  >(null);
  // `again` must only read: a change may already have reached the server.
  function fail(e: unknown, fallback: string, again?: () => void) {
    error = e instanceof Error ? e.message : fallback;
    cause = { ...sshCause(e), message: error, again };
  }
  function reload() {
    error = '';
    void load();
  }
  let hostId = $state(''),
    rows = $state<Row[]>([]),
    backups = $state<Row[]>([]),
    error = $state(''),
    detail = $state(''),
    busy = $state(false),
    image = $state(''),
    local = $state(true),
    remote = $state(false),
    serviceRows = $state<Row[]>([]),
    volumeRows = $state<Row[]>([]),
    trusted = $state<Record<string, boolean>>({}),
    restoreNames = $state<Record<string, string>>({}),
    live = $state(false);
  let review = $state<{ op: Op; ticket: string; detail: string } | null>(null),
    job = $state<string | null>(null);
  let generation = 0,
    loadGeneration = 0;
  let loading = $state(false),
    loaded = $state(false),
    section = $state('containers');
  let reviewElement = $state<HTMLElement>(),
    resultElement = $state<HTMLElement>();
  function cancelReview() {
    review = null;
    detail = '';
  }
  function tagged(name: string) {
    return (
      !name.includes(',') &&
      !name.includes('<none>') &&
      /^[a-zA-Z0-9][a-zA-Z0-9._:/-]*:[a-zA-Z0-9_][a-zA-Z0-9_.-]{0,127}$/.test(
        name,
      ) &&
      !name.includes('@') &&
      name.lastIndexOf(':') > name.lastIndexOf('/')
    );
  }
  const host = $derived(hosts.find((h) => h.id === hostId));
  const uid = $props.id();
  function api(op: Op, ticket?: string) {
    if (hostId && !host)
      throw new Error(
        'Selected host was removed. Select another Docker runtime.',
      );
    return request<Reply>('/api/docker', {
      method: 'POST',
      body: JSON.stringify({
        host: host
          ? {
              id: host.id,
              address: host.address,
              port: host.port,
              username: host.username,
            }
          : null,
        op,
        ...(ticket ? { ticket } : {}),
      }),
    });
  }
  async function load() {
    if (loading) return;
    trusted = {};
    serviceRows = [];
    volumeRows = [];
    live = false;
    loading = true;
    const current = generation,
      sequence = ++loadGeneration;
    try {
      const result = await api({ action: 'list' });
      if (current !== generation || sequence !== loadGeneration) return;
      rows = result.rows;
      loaded = true;
      backups = [];
      const saved = await api({ action: 'backups' });
      if (current !== generation || sequence !== loadGeneration) return;
      backups = saved.rows;
      if (section === 'compose' || section === 'volumes') {
        const extra = await api({ action: section });
        if (current !== generation || sequence !== loadGeneration) return;
        if (section === 'compose') {
          serviceRows = extra.rows;
          trusted = {};
        } else volumeRows = extra.rows;
      }
    } catch (e) {
      if (current === generation && sequence === loadGeneration)
        fail(e, 'Could not load Docker.', reload);
    } finally {
      if (current === generation && sequence === loadGeneration)
        loading = false;
    }
  }
  async function act(op: Op, ticket?: string) {
    if (busy || (job && op.action !== 'cancel')) return;
    busy = true;
    loadGeneration++;
    loading = false;
    error = '';
    review = null;
    detail = '';
    const current = generation;
    try {
      const result = await api(op, ticket);
      if (current !== generation) return;
      if (op.action === 'diagnose') {
        onprepare(result.detail);
        return;
      }
      detail = result.detail;
      if (result.ticket) {
        review = { op, ticket: result.ticket, detail: result.detail };
        await tick();
        reviewElement?.scrollIntoView({ block: 'nearest' });
      } else {
        await tick();
        resultElement?.scrollIntoView({ block: 'nearest' });
      }
      if (!result.ticket && result.job && result.running) job = result.job;
      else if (!result.ticket && (ticket || op.action === 'cancel')) {
        job = null;
        await load();
      }
    } catch (e) {
      if (current === generation)
        fail(
          e,
          'Docker operation failed.',
          op.action === 'logs' || op.action === 'diagnose'
            ? () => void act(op)
            : undefined,
        );
    } finally {
      if (current === generation) busy = false;
    }
  }
  async function download(file: string) {
    busy = true;
    error = '';
    try {
      await ondownload?.(file);
    } catch (e) {
      if (!(e instanceof DOMException && e.name === 'AbortError'))
        error = e instanceof Error ? e.message : 'Download failed.';
    } finally {
      busy = false;
    }
  }
  async function poll() {
    if (!job || busy) return;
    busy = true;
    const current = generation;
    try {
      const result = await api({ action: 'status', job });
      if (current !== generation) return;
      detail = result.detail;
      if (!result.running) {
        job = null;
        await load();
      }
    } catch (e) {
      if (current === generation) {
        fail(e, 'Could not check operation.', reload);
        job = null;
      }
    } finally {
      if (current === generation) busy = false;
    }
  }
  let pageVisible = $state(true);
  $effect(() => {
    const update = () => {
      pageVisible = !document.hidden;
    };
    document.addEventListener('visibilitychange', update);
    return () => document.removeEventListener('visibilitychange', update);
  });
  $effect(() => {
    hostId;
    host?.address;
    host?.port;
    host?.username;
    untrack(() => {
      generation++;
      loadGeneration++;
      loading = false;
      loaded = false;
      rows = [];
      backups = [];
      review = null;
      detail = '';
      error = '';
      job = null;
      busy = false;
      remote = false;
      serviceRows = [];
      volumeRows = [];
      trusted = {};
      restoreNames = {};
      live = false;
    });
  });
  $effect(() => {
    hostId;
    host?.address;
    host?.port;
    host?.username;
    if (!visible || !pageVisible) return;
    untrack(() => {
      if (!loaded) void load();
    });
  });
  $effect(() => {
    if (!visible || !pageVisible || !job) return;
    const timer = setInterval(() => void poll(), 1500);
    return () => clearInterval(timer);
  });
</script>

<section class="docker-view">
  <header>
    <div>
      <h1>Docker</h1>
      <p>Containers, images, Compose services and backups</p>
    </div>
    <button
      class="secondary"
      disabled={busy || loading || !!job}
      onclick={() => {
        error = '';
        cancelReview();
        void load();
      }}
    >
      Refresh
    </button>
  </header>
  <label for={`${uid}-host`}>Docker runtime</label>
  <select
    id={`${uid}-host`}
    bind:value={hostId}
    disabled={busy || loading || !!job}
  >
    <option value="">Local runtime machine</option>{#each hosts as h}<option
        value={h.id}
      >
        {h.name} · {h.username}@{h.address}
      </option>{/each}
  </select>
  <p class="muted">
    {host
      ? `Docker runs over SSH on ${host.address}.`
      : 'Docker runs on the machine hosting rs-termix, which may differ from this browser.'}
  </p>
  {#if error}<p class="error" role="alert">{error}</p>{/if}
  {#if error && cause?.message === error}
    <SshActions
      code={cause.code}
      hostKey={cause.hostKey}
      disabled={busy || loading || !!job}
      onsignin={reload}
      onretry={cause.again}
    />
  {/if}
  <nav class="sections" aria-label="Docker sections">
    {#each ['containers', 'images', 'compose', 'volumes', 'backups'] as name}<button
        class={{ chosen: section === name }}
        disabled={busy || loading || !!job}
        aria-pressed={section === name}
        onclick={() => {
          if (review) cancelReview();
          section = name;
          if (name === 'compose' || name === 'volumes') void load();
        }}
      >
        {name === 'containers'
          ? 'Containers'
          : name === 'images'
            ? 'Images'
            : name === 'compose'
              ? 'Compose'
              : name === 'volumes'
                ? 'Volumes'
                : 'Backups'}<span>
          {name === 'backups'
            ? backups.length
            : name === 'compose'
              ? serviceRows.length
              : name === 'volumes'
                ? volumeRows.length
                : rows.filter(
                    (r) =>
                      r.kind === (name === 'images' ? 'image' : 'container'),
                  ).length}
        </span>
      </button>{/each}
  </nav>
  {#if loading}<p role="status">Refreshing Docker…</p>{/if}
  {#if ['images', 'compose', 'volumes'].includes(section)}
    <fieldset disabled={busy || loading || !!job}>
      <legend>Save backups to</legend><label>
        <input type="checkbox" bind:checked={local} onchange={cancelReview} /> Runtime
        machine
      </label>{#if host}<label>
          <input
            type="checkbox"
            bind:checked={remote}
            onchange={cancelReview}
          /> Selected SSH server
        </label>{/if}
    </fieldset>
  {/if}
  <div class={['section-card', { hidden: section !== 'images' }]}>
    <div class="pull">
      <label for={`${uid}-image`}>Image reference</label><input
        id={`${uid}-image`}
        bind:value={image}
        oninput={() => {
          if (review) cancelReview();
        }}
        disabled={busy || loading || !!job}
        placeholder="nginx:stable"
      /><button
        class="primary"
        disabled={busy || loading || !!job || !image.trim()}
        onclick={() => act({ action: 'pull', image: image.trim() })}
      >
        Pull image
      </button>
    </div>
    <p class="muted">
      Pull downloads an image. It does not deploy or create a container.
    </p>
  </div>
  <div class={['section-card', { hidden: section !== 'containers' }]}>
    <h2>Containers</h2>
    {#each rows.filter((r) => r.kind === 'container') as row (row.id)}<article>
        <div>
          <strong>{row.name || row.id}</strong><small>
            {row.image} · {row.status}
          </small>
        </div>
        <div class="actions">
          {#each ['start', 'stop', 'restart'] as action}<button
              class="secondary"
              disabled={busy || loading || !!job}
              onclick={() => act({ action, id: row.id })}
            >
              {action}
            </button>{/each}<button
            class="secondary"
            disabled={busy || loading || !!job}
            onclick={() => act({ action: 'logs', id: row.id })}
          >
            Logs
          </button><button
            class="secondary"
            disabled={busy || loading || !!job}
            onclick={() => act({ action: 'diagnose', id: row.id })}
          >
            Prepare AI diagnosis
          </button>
        </div>
      </article>{:else}<p class="muted">No containers listed.</p>{/each}
    <p class="muted">
      Prepare AI diagnosis copies a redacted health, restart and exit status
      summary into the editable Assistant prompt. Review the text and click Send
      to share it.
    </p>
  </div>
  <div class={['section-card', { hidden: section !== 'images' }]}>
    <h2>Images</h2>
    <p class="muted">
      Back up &amp; pull saves the exact current image first, then pulls its
      tag. It never deploys a container.
    </p>

    <p class="muted">
      Image archives contain image layers only. Container writable files,
      volumes and application data need separate backups.
    </p>
    {#each rows.filter((r) => r.kind === 'image') as row (row.id)}<article>
        <div>
          <strong>{row.name || row.id}</strong><small>{row.status}</small>
        </div>
        <button
          class="secondary"
          disabled={busy || loading || !!job || (!local && !remote)}
          onclick={() => act({ action: 'backup', id: row.id, local, remote })}
        >
          Back up image
        </button>{#if tagged(row.name)}<button
            class="primary"
            disabled={busy || loading || !!job || (!local && !remote)}
            onclick={() =>
              act({
                action: 'update',
                id: row.id,
                image: row.name,
                local,
                remote,
              })}
          >
            Back up &amp; pull
          </button>{/if}
      </article>{:else}<p class="muted">No images listed.</p>{/each}
  </div>
  <div class={['section-card', { hidden: section !== 'compose' }]}>
    <h2>Compose services</h2>
    <p class="muted">
      Back up &amp; update pulls the reviewed digest, recreates this service and
      checks Docker health. If verification fails, rs-termix attempts to restore
      the previous image. Volume data stays separate. Without a health check,
      only running state is checked.
    </p>
    <p class="muted">
      Review only Compose files you trust. They can run code and mount host
      files.
    </p>
    {#each serviceRows as row (row.id)}
      <article>
        <div>
          <strong>{row.name}</strong><small>{row.image} · {row.status}</small>
        </div>
        <p>
          Compose file: <strong>
            {row.file || 'No single Compose file reported'}
          </strong>
        </p>
        <label>
          <input
            type="checkbox"
            bind:checked={trusted[row.id]}
            onchange={cancelReview}
            disabled={busy || loading || !!job}
          />
          I trust this exact Compose file for {row.name}
        </label>
        <button
          class="primary"
          disabled={busy ||
            loading ||
            !!job ||
            !trusted[row.id] ||
            !row.file ||
            (!local && !remote)}
          onclick={() =>
            act({
              action: 'deploy',
              id: row.id,
              file: row.file,
              local,
              remote,
            })}
        >
          Back up &amp; update
        </button>
        {#if row.recovery}<button
            class="secondary"
            disabled={busy || loading || !!job || !trusted[row.id] || !row.file}
            onclick={() =>
              act({ action: 'rollback', id: row.id, file: row.file })}
          >
            Roll back
          </button>{/if}
      </article>
    {:else}<p class="muted">No Compose services listed.</p>{/each}
  </div>
  <div class={['section-card', { hidden: section !== 'volumes' }]}>
    <h2>Named volumes</h2>
    <p class="muted">
      Stop writers before backup for consistency. Live archives may be
      inconsistent; databases need application-aware backups. Restore creates a
      new named volume and does not attach it to a container.
    </p>
    <label>
      <input
        type="checkbox"
        bind:checked={live}
        onchange={cancelReview}
        disabled={busy || loading || !!job}
      /> Allow live volume backup
    </label>
    {#each volumeRows as row (row.id)}<article>
        <div>
          <strong>{row.name}</strong><small>{row.image} · {row.status}</small>
        </div>
        <button
          class="primary"
          disabled={busy || loading || !!job || (!local && !remote)}
          onclick={() =>
            act({
              action: 'volumebackup',
              name: row.name,
              local,
              remote,
              live,
            })}
        >
          Back up volume
        </button>
      </article>{:else}<p class="muted">No named volumes listed.</p>{/each}
  </div>
  <div class={['section-card', { hidden: section !== 'backups' }]}>
    <h2>Image and volume backups</h2>
    {#each backups as row (`${row.kind}-${row.id}`)}<article>
        <div>
          <strong>{row.name || row.id}</strong><small>
            {row.kind === 'remote' || row.kind === 'vol_remote'
              ? 'Selected SSH server'
              : 'Runtime machine'} ·
            {row.status} · {row.id}
          </small>
        </div>
        {#if (row.kind === 'local' || row.kind === 'vol_local') && ondownload}<button
            class="secondary"
            disabled={busy || loading || !!job}
            onclick={() => download(row.id)}
          >
            Download archive
          </button>{/if}
        {#if row.kind === 'vol_local' || row.kind === 'vol_remote'}
          <label>
            New volume name for {row.id}<input
              bind:value={restoreNames[`${row.kind}-${row.id}`]}
              oninput={cancelReview}
              disabled={busy || loading || !!job}
              placeholder="New volume name"
            />
          </label>
          <button
            class="secondary"
            disabled={busy ||
              loading ||
              !!job ||
              !restoreNames[`${row.kind}-${row.id}`]?.trim()}
            onclick={() =>
              act({
                action: 'volumerestore',
                file: row.id,
                remote: row.kind === 'vol_remote',
                name: restoreNames[`${row.kind}-${row.id}`].trim(),
              })}
          >
            Restore to new volume
          </button>
        {:else}
          <button
            class="secondary"
            disabled={busy || loading || !!job}
            onclick={() =>
              act({
                action: 'restore',
                file: row.id,
                remote: row.kind === 'remote',
              })}
          >
            Restore image
          </button>
        {/if}
      </article>{:else}<p class="muted">No saved archives.</p>{/each}
    <p class="muted">
      Restore image loads an image into the selected Docker runtime without
      recreating containers. Volume restore extracts into a new named volume; it
      never overwrites an existing volume. Load only trusted archives.
    </p>
  </div>
  {#if review}<section
      bind:this={reviewElement}
      class="review"
      aria-label="Review Docker operation"
    >
      <h2>Review Docker operation</h2>
      <pre>{review.detail}</pre>
      <button
        class="primary"
        disabled={busy}
        onclick={() => {
          if (review) void act(review.op, review.ticket);
        }}
      >
        Confirm operation
      </button><button class="secondary" onclick={cancelReview}>
        Cancel review
      </button>
    </section>{:else if detail}<pre
      bind:this={resultElement}
      role="status">{detail}</pre>{/if}
  {#if job}<p role="status">
      Docker operation running… Refresh after cancelling to check the outcome.
    </p>
    <button
      class="secondary"
      disabled={busy}
      onclick={() => act({ action: 'cancel', job: job ?? undefined })}
    >
      Cancel operation
    </button>{/if}
</section>

<style>
  .hidden {
    display: none;
  }
  .sections {
    display: flex;
    gap: 8px;
    margin: 12px 0;
    border-bottom: 1px solid var(--line);
    padding-bottom: 8px;
    flex-wrap: wrap;
  }
  .sections button {
    display: flex;
    gap: 8px;
    align-items: center;
    background: transparent;
    text-transform: capitalize;
  }
  .sections button.chosen {
    background: var(--accent-dim, #293023);
    border-color: var(--accent, #b1c59b);
    color: var(--text);
  }
  .sections span {
    font-size: 11px;
    border-radius: 5px;
    padding: 2px 7px;
    background: #ffffff0c;
  }
  .section-card {
    border: 1px solid var(--line);
    border-radius: 5px;
    padding: 12px;
    margin-bottom: 12px;
    background: var(--panel, #171916);
  }
  .section-card h2 {
    margin-top: 0;
  }
  .primary {
    background: var(--accent, #b1c59b);
    color: #11150e;
    border-color: transparent;
    font-weight: 600;
  }
  .docker-view {
    padding: 16px;
    height: 100%;
    overflow: auto;
    min-width: 0;
    box-sizing: border-box;
    font-size: 12px;
  }
  header,
  article,
  .actions {
    display: flex;
    align-items: center;
    justify-content: space-between;
    gap: 8px;
    flex-wrap: wrap;
  }
  header p,
  .muted,
  small {
    color: var(--muted);
  }
  h1 {
    margin: 0;
    font-size: 18px;
  }
  h2 {
    font-size: 14px;
    margin-top: 16px;
    margin-bottom: 8px;
  }
  article {
    padding: 10px;
    border: 1px solid var(--line);
    margin: 8px 0;
    border-radius: 5px;
  }
  article div {
    min-width: 0;
  }
  strong,
  small {
    display: block;
    overflow-wrap: anywhere;
  }
  select {
    width: 100%;
    max-width: 520px;
  }
  label {
    display: block;
    margin: 8px 0;
  }
  fieldset {
    border: 1px solid var(--line);
    border-radius: 5px;
    display: flex;
    flex-wrap: wrap;
    gap: 8px 20px;
    padding: 6px 12px;
    margin: 0 0 12px;
  }
  fieldset label {
    display: flex;
    gap: 8px;
    align-items: center;
    margin: 4px 0;
  }
  .pull {
    display: flex;
    gap: 8px;
    align-items: center;
    flex-wrap: wrap;
  }
  input {
    min-width: 0;
  }
  input[type='checkbox'] {
    width: auto;
  }
  pre {
    white-space: pre-wrap;
    overflow-wrap: anywhere;
    padding: 16px;
    border: 1px solid var(--line);
    background: #0c0d0b;
    max-height: 42vh;
    overflow: auto;
    line-height: 1.55;
  }
  .review {
    border-top: 1px solid var(--line);
    margin-top: 12px;
    padding-top: 8px;
  }
  .review button {
    margin-right: 8px;
  }
  p {
    line-height: 1.55;
    margin: 8px 0;
  }
  small {
    font-size: 11px;
    margin-top: 4px;
  }
  article > div:first-child {
    flex: 1 1 220px;
  }
  .actions {
    justify-content: flex-start;
  }
  .pull input {
    flex: 1 1 180px;
  }
  @media (max-width: 600px) {
    .sections {
      gap: 6px;
    }
    .sections button {
      padding: 5px 8px;
    }
    .docker-view {
      padding: 12px;
    }
    article .actions {
      width: 100%;
    }
    .pull label {
      flex-basis: 100%;
      margin: 0;
    }
  }
</style>
