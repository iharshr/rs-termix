<script lang="ts">
  import {
    Activity as ActivityIcon,
    ArrowRight,
    CircleHelp,
    FileTerminal,
    Folder,
    Gauge,
    Pencil,
    Plus,
    Server,
    SquareTerminal,
    Star,
    Upload,
    Zap,
  } from '@lucide/svelte';
  import { onMount, untrack } from 'svelte';
  import HostStats, { type HostStat } from './HostStats.svelte';
  import {
    Button,
    ConfirmDialog,
    EmptyState,
    openMenu,
    Select,
    Skeleton,
    StatusDot,
    TextInput,
    tip,
    VirtualList,
  } from './lib';
  import { dateTime, duration, plain, relativeTime } from './lib/format';
  import { label } from './lib/keys';
  import { slow } from './lib/slow.svelte';
  import type { Api } from './transport';
  import type {
    Activity,
    DashboardCallbacks,
    Host,
    RuntimeInfo,
    Session,
    StreamTicket,
  } from './types';

  let {
    hosts,
    sessions,
    activity,
    runtime,
    api,
    onadd,
    onimport,
    onquick,
    onconnect,
    onfiles,
    onscripts,
    ondocker,
    onedit,
    onclear,
    onhelp,
    loading: arriving = true,
    onretry,
  }: {
    hosts: Host[];
    sessions: Session[];
    activity: Activity[];
    runtime: RuntimeInfo | null;
    api: Api;
    onadd: () => void;
    onimport: () => void;
    onquick: () => void;
    onconnect: (h: Host) => void;
    onfiles: (h: Host) => void;
    onscripts: (h: Host) => void;
    ondocker: DashboardCallbacks['ondocker'];
    onedit: (h: Host) => void;
    onclear: () => void;
    onhelp: () => void;
    /** The first load is on its way. */
    loading?: boolean;
    onretry?: () => void;
  } = $props();

  let view = $state<'dashboard' | 'homepage'>('dashboard');
  let sort = $state('default');
  let query = $state('');
  let folder = $state<string | null>(null);
  let width = $state(0);
  // Icons without text, and below that two lines for each host.
  const compact = $derived(width > 0 && width < 640);
  const narrow = $derived(width > 0 && width < 480);
  const rowHeight = $derived(narrow ? 56 : 44);
  // The hosts arrive together with `runtime`.
  const unloaded = $derived(!runtime && !hosts.length);
  const pending = $derived(unloaded && arriving);
  const failed = $derived(unloaded && !arriving);
  const waiting = slow(() => pending);

  const terminalsEnabled = $derived(runtime?.terminalEnabled === true);
  const off = $derived(
    terminalsEnabled ? undefined : 'Terminal access is unavailable',
  );

  // --- In sight --------------------------------------------------------------

  // Neither the stream nor the clock runs while nobody can see the page.
  let inView = $state(false);
  let pageHidden = $state(document.hidden);
  const active = $derived(inView && !pageHidden);
  function sight(node: HTMLElement) {
    const observer = new IntersectionObserver((entries) => {
      inView = entries.at(-1)?.isIntersecting ?? false;
    });
    observer.observe(node);
    return () => observer.disconnect();
  }
  let now = $state(Date.now());
  $effect(() => {
    if (!active) return;
    now = Date.now();
    const timer = setInterval(() => (now = Date.now()), 1000);
    return () => clearInterval(timer);
  });
  const minute = $derived(Math.floor(now / 60000));
  let runtimeReceived = Date.now();
  $effect.pre(() => {
    if (runtime) runtimeReceived = Date.now();
  });
  const about = $derived.by(() => {
    if (!runtime) return 'Connecting to rs-termix…';
    const seconds =
      runtime.uptimeSeconds +
      Math.max(0, minute * 60000 - runtimeReceived) / 1000;
    const up = seconds < 60 ? 'under 1 min' : duration(seconds * 1000);
    return `Version ${plain(runtime.version, 40)}, running for ${up.replace(/ \d+ s$/, '')}`;
  });

  // --- Server load -------------------------------------------------------------

  // Every item replaces the earlier one of that host; `version` tells of it.
  const stats = new Map<string, HostStat>();
  let version = $state(0);
  let connected = $state(false);
  let stopped = $state('');
  let attempt = $state(0);
  // How far this browser's clock is ahead of the runtime's, which stamps the
  // samples.
  let skew = $state(0);
  const statOf = (id: string) => (void version, stats.get(id));

  /** Hosts the user asked for: they keep their card. */
  let asked = $state.raw(new Set<string>());
  let loading = $state.raw(new Set<string>());
  let switching = $state.raw(new Set<string>());
  let errors = $state.raw(new Map<string, string>());
  let detail = $state('');
  let asking = $state<Host>();
  let askError = $state('');

  const post = <T,>(body: object) =>
    api.request<T>('/api/stats', {
      method: 'POST',
      body: JSON.stringify(body),
    });
  const target = (host: Host) => ({
    id: host.id,
    address: host.address,
    port: host.port,
    username: host.username,
  });
  const without = <T,>(set: Set<T>, value: T) => {
    const next = new Set(set);
    next.delete(value);
    return next;
  };
  function fail(id: string, message: string) {
    const next = new Map(errors);
    if (message) next.set(id, message);
    else next.delete(id);
    errors = next;
  }

  $effect(() => {
    void attempt;
    if (!active || !terminalsEnabled) return;
    const stream = untrack(() => {
      stopped = '';
      // The sample times this connection has shown. One that moves on was
      // taken just now; the first of a host may be old.
      const seen = new Map<string, number>();
      return api.stream(() => post<StreamTicket>({ action: 'watch' }), {
        frame: (frame) => {
          if (frame.type !== 'hosts') return;
          let fresh = 0;
          for (const item of (frame.items ?? []) as HostStat[]) {
            const at = item.sample?.at;
            if (at !== undefined) {
              const before = seen.get(item.hostId);
              if (item.state === 'live' && before !== undefined && at > before)
                fresh = Math.max(fresh, at);
              seen.set(item.hostId, at);
            }
            stats.set(item.hostId, item);
            if (item.state === 'live' && errors.has(item.hostId))
              fail(item.hostId, '');
          }
          if (fresh) skew = Date.now() - fresh * 1000;
          version++;
        },
        live: (value) => {
          connected = value;
          if (!value) seen.clear();
        },
        end: (end) => {
          connected = false;
          stopped = plain(end.message, 300) || 'Server load stopped.';
        },
      });
    });
    return () => {
      stream.close();
      connected = false;
    };
  });

  async function load(host: Host) {
    if (off || loading.has(host.id)) return;
    asked = new Set(asked).add(host.id);
    loading = new Set(loading).add(host.id);
    fail(host.id, '');
    try {
      await post({ action: 'connect', target: target(host) });
    } catch (error) {
      fail(host.id, plain((error as Error).message, 300));
    } finally {
      loading = without(loading, host.id);
    }
  }

  // Monitor keeps a connection, so the first time for a server it asks.
  const CONSENT = 'termix-monitor-asked';
  function consented(): string[] {
    try {
      const list = JSON.parse(localStorage.getItem(CONSENT) || '[]');
      return Array.isArray(list) ? list : [];
    } catch {
      return [];
    }
  }
  async function setMonitor(host: Host, on: boolean) {
    switching = new Set(switching).add(host.id);
    fail(host.id, '');
    try {
      await post({ action: 'monitor', target: target(host), on });
      // The stream says it too; the switch should not wait for it.
      const item = stats.get(host.id);
      if (item) stats.set(host.id, { ...item, monitor: on });
      else {
        asked = new Set(asked).add(host.id);
      }
      version++;
      return '';
    } catch (error) {
      // The card says why, also when the question came from a row's menu.
      asked = new Set(asked).add(host.id);
      return plain((error as Error).message, 300);
    } finally {
      switching = without(switching, host.id);
    }
  }
  async function monitor(host: Host, on: boolean) {
    if (on && !consented().includes(host.id)) {
      askError = '';
      asking = host;
      return;
    }
    fail(host.id, await setMonitor(host, on));
  }
  async function confirmMonitor() {
    const host = asking;
    if (!host) return;
    askError = await setMonitor(host, true);
    if (askError) return;
    try {
      localStorage.setItem(
        CONSENT,
        JSON.stringify([...consented(), host.id].slice(-200)),
      );
    } catch {}
    asked = new Set(asked).add(host.id);
    asking = undefined;
  }

  // --- Hosts -------------------------------------------------------------------

  const openHostIds = $derived(
    new Set(
      sessions
        .filter((session) => session.status === 'Terminal open')
        .map((session) => session.host.id),
    ),
  );
  const HELD = new Set([
    'connecting',
    'live',
    'waiting',
    'signIn',
    'unavailable',
  ]);
  const names = new Intl.Collator();
  const cards = $derived.by(() => {
    void version;
    return hosts
      .filter((host) => {
        const item = stats.get(host.id);
        return (
          asked.has(host.id) ||
          item?.monitor ||
          (item && HELD.has(item.state)) ||
          (item?.state === 'engine' && openHostIds.has(host.id))
        );
      })
      .sort(
        (a, b) =>
          Number(b.pinned) - Number(a.pinned) || names.compare(a.name, b.name),
      );
  });
  const hasConnection = (id: string) =>
    openHostIds.has(id) || (connected && statOf(id)?.state === 'live');

  const sorted = $derived.by(() => {
    if (sort === 'name')
      return [...hosts].sort((a, b) => names.compare(a.name, b.name));
    if (sort === 'open')
      return [...hosts].sort(
        (a, b) => Number(openHostIds.has(b.id)) - Number(openHostIds.has(a.id)),
      );
    return hosts;
  });
  const searchable = $derived(
    sorted.map((host) => ({
      host,
      text: `${host.name}\n${host.username}@${host.address}:${host.port}\n${host.folder}\n${host.tags?.join('\n') ?? ''}`.toLowerCase(),
    })),
  );
  const found = $derived.by(() => {
    const terms = query.toLowerCase().split(/\s+/).filter(Boolean);
    if (!terms.length) return sorted;
    return searchable
      .filter((entry) => terms.every((term) => entry.text.includes(term)))
      .map((entry) => entry.host);
  });
  const total = $derived(
    `${hosts.length.toLocaleString()} ${hosts.length === 1 ? 'host' : 'hosts'}`,
  );

  function rowMenu(host: Host, at: { x: number; y: number }) {
    const on = stats.get(host.id)?.monitor ?? false;
    openMenu(
      at,
      [
        {
          label: 'Show load',
          icon: Gauge,
          reason: off,
          disabled: off ? true : undefined,
          run: () => void load(host),
        },
        {
          label: on ? 'Stop monitoring' : 'Monitor',
          icon: ActivityIcon,
          reason: off,
          disabled: off ? true : undefined,
          run: () => void monitor(host, !on),
        },
      ],
      `Actions for ${plain(host.name, 200)}`,
    );
  }

  // --- Homepage and activity ---------------------------------------------------

  const folderCounts = $derived.by(() => {
    const counts = new Map<string, number>();
    for (const host of hosts) {
      const key = host.folder || 'Unfiled';
      counts.set(key, (counts.get(key) || 0) + 1);
    }
    return counts;
  });
  const folders = $derived([...folderCounts.keys()].sort(names.compare));
  const launchHosts = $derived(
    folder === null
      ? hosts.filter((host) => host.pinned)
      : hosts.filter((host) => (host.folder || 'Unfiled') === folder),
  );
  const recent = $derived(
    [...activity]
      .sort((a, b) => b.at - a.at)
      .map((item, index) => ({ ...item, key: String(index) })),
  );
  const dateLabel = $derived(
    new Date(minute * 60000).toLocaleDateString(undefined, {
      weekday: 'long',
      month: 'long',
      day: 'numeric',
    }),
  );
  onMount(() => {
    now = Date.now();
  });
  const rows = (count: number, most: number) =>
    `calc(${Math.min(count, most)} * var(--row-two))`;
</script>

<svelte:document onvisibilitychange={() => (pageHidden = document.hidden)} />

{#snippet notLoaded()}
  <p class="empty-line" role="alert">
    The hosts could not be loaded.
    <Button size="sm" onclick={() => onretry?.()}>Retry</Button>
  </p>
{/snippet}

<div class="dashboard" {@attach sight}>
  <header class="dashboard-header">
    <Button variant="ghost" size="sm" {@attach tip(about)}>rs-termix</Button>
    <div class="view-switch" role="group" aria-label="Dashboard view">
      <Button
        size="sm"
        pressed={view === 'dashboard'}
        onclick={() => (view = 'dashboard')}
      >
        Dashboard
      </Button>
      <Button
        size="sm"
        pressed={view === 'homepage'}
        onclick={() => (view = 'homepage')}
      >
        Homepage
      </Button>
    </div>
    <span class="date">{dateLabel}</span>
    <span class="help">
      <Button
        iconOnly
        variant="ghost"
        size="sm"
        icon={CircleHelp}
        label="Help and documentation"
        onclick={onhelp}
      />
    </span>
  </header>

  {#if !runtime}
    {#if !failed}<p class="notice" role="status">
        Waiting for runtime information…
      </p>{/if}
  {:else if !terminalsEnabled}
    <p class="notice">
      Terminal access is disabled. Start with <code>--enable-terminal</code> to connect.
    </p>
  {/if}

  <div class="columns">
    <div class="main-column">
      {#if view === 'dashboard'}
        {#if hosts.length}
          <section class="servers" aria-label="Servers">
            <h2>Servers</h2>
            {#if stopped}
              <p class="notice" role="alert">
                {stopped}
                <Button size="sm" onclick={() => attempt++}>Retry</Button>
              </p>
            {/if}
            {#if cards.length}
              <div class="cards">
                {#each cards as host (host.id)}
                  <HostStats
                    {host}
                    stat={statOf(host.id)}
                    {api}
                    now={now - skew}
                    {connected}
                    {active}
                    {off}
                    open={detail === host.id}
                    busy={loading.has(host.id)}
                    switching={switching.has(host.id)}
                    error={errors.get(host.id) ?? ''}
                    onopen={() => (detail = detail === host.id ? '' : host.id)}
                    onload={() => void load(host)}
                    onmonitor={(on) => void monitor(host, on)}
                    onconnect={() => onconnect(host)}
                    onfiles={() => onfiles(host)}
                    ondocker={() => ondocker(host)}
                  />
                {/each}
              </div>
            {:else}
              <p class="empty-line">
                Choose Show load on a host below, or turn on Monitor for it.
              </p>
            {/if}
          </section>
        {/if}
        <section class="host-panel" aria-label="Hosts" bind:clientWidth={width}>
          <div class="host-toolbar">
            <h2>Hosts</h2>
            {#if !unloaded}
              <span class="count">
                {query.trim()
                  ? `${found.length.toLocaleString()} of ${total}`
                  : total}
              </span>
            {/if}
            {#if hosts.length}
              <div class="filter">
                <TextInput
                  size="sm"
                  type="search"
                  clearable
                  aria-label="Filter dashboard hosts"
                  placeholder="Filter"
                  bind:value={query}
                />
              </div>
              <div class="sort">
                <Select
                  size="sm"
                  aria-label="Host sort order"
                  options={[
                    { value: 'default', label: 'Default Order' },
                    { value: 'name', label: 'Name A–Z' },
                    { value: 'open', label: 'Open first' },
                  ]}
                  bind:value={sort}
                />
              </div>
            {/if}
            <div
              class="quick-actions"
              role="group"
              aria-label="Workspace quick actions"
            >
              <Button size="sm" icon={Zap} onclick={onquick}>
                Quick Connect
              </Button>
              <Button size="sm" icon={Upload} onclick={onimport}>
                Import Termix
              </Button>
              <Button size="sm" variant="primary" icon={Plus} onclick={onadd}>
                Add Host
              </Button>
            </div>
          </div>
          {#if failed}
            {@render notLoaded()}
          {:else if pending}
            {#if waiting.current === 'message'}
              <p class="empty-line" role="status">Still working…</p>
            {/if}
            <Skeleton rows={4} height={rowHeight} label="Loading hosts" />
          {:else if !hosts.length}
            <EmptyState icon={Server} title="No hosts yet">
              <p>Add a host or import your Termix profiles to get started.</p>
              <p>
                <kbd>/</kbd> Search hosts ·
                <kbd>{label('palette', 'page')}</kbd> Commands
              </p>
            </EmptyState>
          {:else if !found.length}
            <EmptyState compact title={`No items match ${plain(query, 80)}`}>
              {#snippet actions()}
                <Button size="sm" onclick={() => (query = '')}>
                  Clear filter
                </Button>
              {/snippet}
            </EmptyState>
          {:else}
            <div
              class="host-list"
              style:height={`min(${(Math.min(found.length, 12) * rowHeight) / 16}rem, 55vh)`}
            >
              <VirtualList
                as="grid"
                label="Hosts"
                items={found}
                key={(host) => host.id}
                text={(host) => host.name}
                height={rowHeight}
                overscan={4}
                oncontext={rowMenu}
              >
                {#snippet row(host)}
                  {const name = $derived(plain(host.name, 200))}
                  {const address = $derived(
                    plain(`${host.username}@${host.address}`, 300),
                  )}
                  <div class={['host-row', { narrow }]}>
                    <span class="dot">
                      {#if hasConnection(host.id)}
                        <StatusDot state="on" label="Connected" hideLabel />
                      {/if}
                    </span>
                    <span class="host-name" title={name}>{name}</span>
                    <span
                      class="host-address"
                      title={`${address}:${host.port}`}
                    >
                      {address}{#if host.port !== 22}:{host.port}{/if}
                    </span>
                    {#if !narrow}
                      <span class="host-folder">
                        {plain(host.folder, 100) || '—'}
                      </span>
                    {/if}
                    <span class="row-actions">
                      {#if compact}
                        <Button
                          iconOnly
                          variant="ghost"
                          size="sm"
                          icon={SquareTerminal}
                          label={`Connect to ${name}`}
                          disabled={off ? true : undefined}
                          reason={off}
                          onclick={() => onconnect(host)}
                        />
                        <Button
                          iconOnly
                          variant="ghost"
                          size="sm"
                          icon={Gauge}
                          label={`Show load on ${name}`}
                          busy={loading.has(host.id)}
                          disabled={off ? true : undefined}
                          reason={off}
                          onclick={() => void load(host)}
                        />
                      {:else}
                        <Button
                          variant="ghost"
                          size="sm"
                          icon={SquareTerminal}
                          aria-label={`Connect to ${name}`}
                          disabled={off ? true : undefined}
                          reason={off}
                          onclick={() => onconnect(host)}
                        >
                          Connect
                        </Button>
                        <Button
                          variant="ghost"
                          size="sm"
                          icon={Gauge}
                          aria-label={`Show load on ${name}`}
                          busy={loading.has(host.id)}
                          disabled={off ? true : undefined}
                          reason={off}
                          onclick={() => void load(host)}
                        >
                          Show load
                        </Button>
                      {/if}
                      <Button
                        iconOnly
                        variant="ghost"
                        size="sm"
                        icon={Folder}
                        label={`Browse files on ${name}`}
                        onclick={() => onfiles(host)}
                      />
                      <Button
                        iconOnly
                        variant="ghost"
                        size="sm"
                        icon={FileTerminal}
                        label={`View scripts on ${name}`}
                        onclick={() => onscripts(host)}
                      />
                      <Button
                        iconOnly
                        variant="ghost"
                        size="sm"
                        icon={Pencil}
                        label={`Edit ${name}`}
                        onclick={() => onedit(host)}
                      />
                    </span>
                  </div>
                {/snippet}
              </VirtualList>
            </div>
          {/if}
        </section>
      {:else}
        <section class="launch-panel">
          <div class="heading">
            <h2>Quick launch</h2>
            <Button size="sm" variant="ghost" icon={Plus} onclick={onadd}>
              Add Host
            </Button>
          </div>
          <div class="launch-actions">
            <Button icon={SquareTerminal} onclick={onquick}>
              Quick Connect
            </Button>
            <Button icon={Upload} onclick={onimport}>Import Termix</Button>
          </div>
          <div class="heading">
            <h2>
              <Star size={14} />{folder === null
                ? 'Pinned hosts'
                : plain(folder, 100)}
            </h2>
            {#if folder !== null}
              <Button size="sm" variant="ghost" onclick={() => (folder = null)}>
                Show pinned
              </Button>
            {/if}
          </div>
          {#if failed}
            {@render notLoaded()}
          {:else if pending}
            <Skeleton rows={2} height={52} label="Loading hosts" />
          {:else if launchHosts.length}
            <div style:height={rows(launchHosts.length, 6)}>
              <VirtualList
                as="list"
                label="Launch hosts"
                items={launchHosts}
                key={(host) => host.id}
                height={52}
              >
                {#snippet row(host)}
                  {const name = $derived(plain(host.name, 200))}
                  <div class="launch-host">
                    <span>
                      <strong>{name}</strong>
                      <small>
                        {plain(
                          `${host.username}@${host.address}`,
                          300,
                        )}:{host.port}
                      </small>
                    </span>
                    <Button
                      iconOnly
                      variant="ghost"
                      size="sm"
                      icon={SquareTerminal}
                      label={`Connect to ${name}`}
                      disabled={off ? true : undefined}
                      reason={off}
                      onclick={() => onconnect(host)}
                    />
                    <Button
                      iconOnly
                      variant="ghost"
                      size="sm"
                      icon={Pencil}
                      label={`Edit ${name}`}
                      onclick={() => onedit(host)}
                    />
                  </div>
                {/snippet}
              </VirtualList>
            </div>
          {:else}
            <p class="empty-line">
              {folder === null
                ? 'Pin hosts in the host editor for quick access here.'
                : 'No hosts in this folder.'}
            </p>
          {/if}
          <div class="heading">
            <h2>Folders</h2>
            <span class="count">{folders.length}</span>
          </div>
          {#if unloaded}
            <!-- Said once, above. -->
          {:else if folders.length}
            <div style:height={`${Math.min(folders.length, 6) * 2.5}rem`}>
              <VirtualList
                as="list"
                label="Folders"
                items={folders}
                key={(name) => name}
                height={40}
              >
                {#snippet row(name)}
                  <Button
                    variant="ghost"
                    icon={Folder}
                    pressed={folder === name}
                    onclick={() => (folder = folder === name ? null : name)}
                  >
                    {plain(name, 100)} ({folderCounts.get(name)})
                  </Button>
                {/snippet}
              </VirtualList>
            </div>
          {:else}
            <p class="empty-line">
              Folders appear here as you organize your hosts.
            </p>
          {/if}
          <Button size="sm" variant="ghost" icon={ArrowRight} onclick={onhelp}>
            Workspace help
          </Button>
        </section>
      {/if}
    </div>
    <section class="activity-panel">
      <div class="heading">
        <h2>Recent activity</h2>
        {#if recent.length}
          <Button size="sm" variant="ghost" onclick={onclear}>Clear</Button>
        {/if}
      </div>
      {#if recent.length}
        <div
          aria-label="Recent workspace activity"
          role="group"
          style:height={rows(recent.length, 8)}
        >
          <VirtualList
            as="list"
            label="Activity"
            items={recent}
            key={(item) => item.key}
            height={52}
          >
            {#snippet row(item)}
              <div class="activity-row">
                <strong title={plain(item.name, 200)}>
                  {plain(item.name, 200)}
                </strong>
                <span>{plain(item.action, 200)}</span>
                <time
                  datetime={new Date(item.at).toISOString()}
                  title={dateTime(item.at)}
                >
                  {relativeTime(item.at, minute * 60000 + 59999)}
                </time>
              </div>
            {/snippet}
          </VirtualList>
        </div>
      {:else}
        <p class="empty-line">Recent activity will appear here.</p>
      {/if}
      <p class="footnote">This browser session</p>
    </section>
  </div>
</div>

<ConfirmDialog
  open={!!asking}
  title={`Monitor ${plain(asking?.name ?? '', 200)}?`}
  body="rs-termix stays signed in to this server while it is open and reads its load once a minute. It never asks for a password and stops if sign-in fails."
  verb="Monitor"
  tone="default"
  busy={!!asking && switching.has(asking.id)}
  error={askError}
  onconfirm={() => void confirmMonitor()}
  oncancel={() => (asking = undefined)}
/>

<style>
  .dashboard {
    display: flex;
    flex-direction: column;
    gap: var(--s-5);
    height: 100%;
    min-width: 0;
    min-height: 0;
    padding: var(--inset);
    overflow: auto;
    color: var(--c-text);
    background: var(--c-bg);
    font: var(--fw-body) var(--fs-body) / var(--lh-body) var(--font-mono);
    container: dashboard / inline-size;
  }
  .dashboard-header,
  .heading,
  .host-toolbar {
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    gap: var(--s-4);
    min-width: 0;
  }
  .view-switch {
    display: flex;
    gap: var(--s-2);
  }
  .date,
  .count,
  .footnote,
  .empty-line,
  .host-address,
  .host-folder,
  time,
  small {
    color: var(--c-text-2);
    font: var(--fw-caption) var(--fs-caption) / var(--lh-caption)
      var(--font-mono);
  }
  .help,
  .heading > :global(.ui-btn:last-child) {
    margin-left: auto;
  }
  .notice {
    margin: 0;
    color: var(--c-warn);
    overflow-wrap: anywhere;
  }
  .columns {
    display: grid;
    grid-template-columns: minmax(0, 1fr) minmax(13rem, 18rem);
    align-items: start;
    gap: var(--s-6);
  }
  .main-column,
  .servers,
  .host-panel,
  .launch-panel,
  .activity-panel {
    display: flex;
    flex-direction: column;
    gap: var(--s-4);
    min-width: 0;
  }
  .main-column {
    gap: var(--s-6);
  }
  h2 {
    display: flex;
    align-items: center;
    gap: var(--s-3);
    margin: 0;
    font: var(--fw-strong) var(--fs-strong) / var(--lh-strong) var(--font-mono);
  }
  .cards {
    display: grid;
    grid-template-columns: repeat(auto-fill, minmax(min(100%, 18rem), 1fr));
    align-items: start;
    gap: var(--s-4);
  }
  .empty-line,
  .footnote {
    margin: 0;
  }
  .filter {
    flex: 1 1 8rem;
    min-width: 0;
  }
  .quick-actions {
    display: flex;
    flex-wrap: wrap;
    gap: var(--s-3);
  }
  .host-list {
    min-height: var(--row-two);
  }
  .host-row {
    display: grid;
    grid-template-columns:
      0.75rem minmax(0, 1fr) minmax(0, 1.3fr) minmax(0, 0.6fr)
      auto;
    align-items: center;
    gap: var(--s-3);
    height: 100%;
    min-width: 0;
    padding: 0 var(--s-3);
    border-bottom: var(--border-width) solid var(--c-line);
  }
  .host-name,
  .host-address,
  .host-folder,
  .activity-row strong,
  .activity-row span,
  .launch-host strong,
  .launch-host small {
    min-width: 0;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }
  .host-name {
    font-weight: var(--fw-strong);
  }
  .dot {
    display: inline-flex;
  }
  .row-actions {
    display: flex;
    gap: var(--s-1);
  }
  .host-row.narrow {
    grid-template-columns: 0.75rem minmax(0, 1fr) auto;
    grid-template-rows: 1fr 1fr;
    gap: 0 var(--s-2);
    padding: var(--s-2) 0;
  }
  .host-row.narrow .dot {
    grid-area: 1 / 1 / 3 / 2;
  }
  .host-row.narrow .host-name {
    grid-area: 1 / 2;
    align-self: end;
  }
  .host-row.narrow .host-address {
    grid-area: 2 / 2;
    align-self: start;
  }
  .host-row.narrow .row-actions {
    grid-area: 1 / 3 / 3 / 4;
    gap: 0;
  }
  .launch-actions {
    display: flex;
    flex-wrap: wrap;
    gap: var(--s-4);
  }
  .launch-host {
    display: flex;
    align-items: center;
    gap: var(--s-3);
    height: 100%;
    border-bottom: var(--border-width) solid var(--c-line);
  }
  .launch-host > span {
    display: flex;
    flex: 1;
    flex-direction: column;
    min-width: 0;
  }
  .activity-row {
    display: grid;
    grid-template-columns: minmax(0, 1fr) auto;
    align-content: center;
    height: 100%;
    border-bottom: var(--border-width) solid var(--c-line);
  }
  .activity-row strong {
    grid-column: 1 / -1;
  }
  kbd {
    padding: 0 var(--s-2);
    border: var(--border-width) solid var(--c-line-strong);
    border-radius: var(--r-1);
    font: inherit;
  }
  @container dashboard (max-width: 1040px) {
    .columns {
      grid-template-columns: minmax(0, 1fr);
    }
    .date {
      display: none;
    }
  }
</style>
