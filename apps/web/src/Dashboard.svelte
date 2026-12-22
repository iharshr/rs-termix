<script lang="ts">
  import { onMount } from 'svelte';
  import {
    Activity as ActivityIcon,
    ArrowDownAZ,
    ArrowRight,
    Check,
    CircleHelp,
    Clock3,
    Folder,
    HeartPulse,
    LayoutDashboard,
    Monitor,
    Pencil,
    Plus,
    Server,
    ShieldCheck,
    SquareTerminal,
    Star,
    Upload,
    Zap,
  } from '@lucide/svelte';
  import type { Host, Session, RuntimeInfo, Activity } from './types';

  let {
    hosts,
    sessions,
    activity,
    runtime,
    onadd,
    onimport,
    onquick,
    onconnect,
    onedit,
    onclear,
    onhelp,
  }: {
    hosts: Host[];
    sessions: Session[];
    activity: Activity[];
    runtime: RuntimeInfo | null;
    onadd: () => void;
    onimport: () => void;
    onquick: () => void;
    onconnect: (h: Host) => void;
    onedit: (h: Host) => void;
    onclear: () => void;
    onhelp: () => void;
  } = $props();

  let view = $state<'dashboard' | 'homepage'>('dashboard');
  let sort = $state('default');
  let folder = $state<string | null>(null);
  let now = $state(Date.now());
  let runtimeReceived = $state(Date.now());
  let minute = $state(Math.floor(Date.now() / 60000));
  $effect(() => {
    if (runtime) runtimeReceived = Date.now();
  });
  onMount(() => {
    const timer = setInterval(() => {
      now = Date.now();
      minute = Math.floor(now / 60000);
    }, 1000);
    return () => clearInterval(timer);
  });
  const terminalsEnabled = $derived(runtime?.terminalEnabled === true);
  const openSessions = $derived(
    sessions.filter((session) => session.status === 'Terminal open'),
  );
  const openHostIds = $derived(
    new Set(openSessions.map((session) => session.host.id)),
  );
  const pinnedCount = $derived(hosts.filter((host) => host.pinned).length);
  const dateLabel = $derived(
    new Date(now).toLocaleDateString('en-US', {
      weekday: 'long',
      month: 'long',
      day: 'numeric',
    }),
  );
  const folderCounts = $derived.by(() => {
    const counts = new Map<string, number>();
    for (const host of hosts) {
      const key = host.folder || 'Unfiled';
      counts.set(key, (counts.get(key) || 0) + 1);
    }
    return counts;
  });
  const orderedHosts = $derived.by(() => {
    if (sort === 'name')
      return [...hosts].sort((a, b) => a.name.localeCompare(b.name));
    if (sort === 'open')
      return [...hosts].sort(
        (a, b) => Number(openHostIds.has(b.id)) - Number(openHostIds.has(a.id)),
      );
    return hosts;
  });
  const recent = $derived([...activity].sort((a, b) => b.at - a.at));
  const folders = $derived(
    [...new Set(hosts.map((host) => host.folder || 'Unfiled'))].sort(),
  );
  const launchHosts = $derived(
    folder === null
      ? hosts.filter((host) => host.pinned)
      : hosts.filter((host) => (host.folder || 'Unfiled') === folder),
  );
  const uptime = $derived(
    runtime
      ? Math.max(
          0,
          Math.floor(runtime.uptimeSeconds + (now - runtimeReceived) / 1000),
        )
      : null,
  );
  function duration(seconds: number) {
    if (seconds >= 86400)
      return `${Math.floor(seconds / 86400)}d ${Math.floor((seconds % 86400) / 3600)}h`;
    if (seconds >= 3600)
      return `${Math.floor(seconds / 3600)}h ${Math.floor((seconds % 3600) / 60)}m`;
    return `${Math.floor(seconds / 60)}m ${seconds % 60}s`;
  }
  function relative(at: number) {
    const seconds = Math.max(0, Math.floor((minute * 60000 - at) / 1000));
    if (seconds < 60) return 'just now';
    if (seconds < 3600) return `${Math.floor(seconds / 60)}m ago`;
    if (seconds < 86400) return `${Math.floor(seconds / 3600)}h ago`;
    return `${Math.floor(seconds / 86400)}d ago`;
  }
</script>

<div class="dashboard">
  <header class="dashboard-header">
    <LayoutDashboard size={16} class="accent" />
    <div class="view-switch" aria-label="Dashboard view">
      <button
        class={{ active: view === 'dashboard' }}
        aria-pressed={view === 'dashboard'}
        onclick={() => (view = 'dashboard')}
      >
        Dashboard
      </button>
      <button
        class={{ active: view === 'homepage' }}
        aria-pressed={view === 'homepage'}
        onclick={() => (view = 'homepage')}
      >
        Homepage
      </button>
    </div>
    <span class="date">
      {dateLabel}
    </span>
    <button
      class="icon-button help"
      aria-label="Help and documentation"
      title="Help and documentation"
      onclick={onhelp}
    >
      <CircleHelp size={15} />
    </button>
  </header>

  <div class="metrics" aria-label="Workspace overview">
    <div class="metric">
      <span class="metric-label"><Monitor size={13} />Version</span><strong
        class="version"
      >
        {runtime ? `v${runtime.version}` : '—'}
      </strong><span class="metric-note">This device</span>
    </div>
    <div class="metric">
      <span class="metric-label"><Clock3 size={13} />Uptime</span><strong>
        {uptime === null ? '—' : duration(uptime)}
      </strong><span class="metric-note">
        {runtime ? 'Since launch' : 'Connecting…'}
      </span>
    </div>
    <div class="metric">
      <span class="metric-label">
        <Server size={13} />Saved hosts
      </span><strong class="saved-count">{hosts.length}</strong><span
        class="metric-note"
      >
        {pinnedCount} pinned
      </span>
    </div>
    <div class="metric">
      <span class="metric-label">
        <SquareTerminal size={13} />Open terminals
      </span><strong>{openSessions.length}</strong><span class="metric-note">
        {runtime
          ? terminalsEnabled
            ? 'Access enabled'
            : 'Access disabled'
          : 'Connecting…'}
      </span>
    </div>
  </div>

  <div class="workspace">
    <div class="main-column">
      {#if view === 'dashboard'}
        <section class="attention">
          <div class="panel-heading">
            <h2><ShieldCheck size={14} />Needs attention</h2>
          </div>
          <div class="attention-body">
            {#if !runtime}
              <div class="status-message">
                <Clock3 size={20} />
                <div>
                  <h3>Waiting for runtime information</h3>
                  <p>Your saved hosts are ready to browse.</p>
                </div>
              </div>
            {:else if !terminalsEnabled}
              <div class="status-message warning">
                <SquareTerminal size={20} />
                <div>
                  <h3>Terminal access is disabled</h3>
                  <p>
                    Start the runtime with <code>--enable-terminal</code> to connect.
                  </p>
                </div>
              </div>
            {:else}
              <div class="status-message healthy">
                <Check size={21} />
                <div>
                  <h3>Nothing needs a look right now</h3>
                  <p>
                    {hosts.length
                      ? 'Your workspace is ready. Choose a host to get started.'
                      : 'Add a host or import a Termix export. Then connect from your host list.'}
                  </p>
                </div>
              </div>
            {/if}
            <div class="quick-actions" aria-label="Workspace quick actions">
              <button class="primary" onclick={onadd}>
                <Plus size={13} />Add Host
              </button>
              <button onclick={onimport}>
                <Upload size={13} />Import Termix
              </button>
              <button onclick={onquick}><Zap size={13} />Quick Connect</button>
            </div>
            {#if !hosts.length}<p class="first-steps">
                Save a destination, connect, and keep terminals in tabs. <span>
                  <kbd>/</kbd> Search hosts <span class="tip-divider">·</span>
                  <kbd>Ctrl / ⌘ K</kbd> Commands
                </span>
              </p>{/if}
          </div>
        </section>
        <section class="host-panel">
          <div class="panel-heading">
            <h2>
              <HeartPulse size={14} />Host status
              <span class="count">{hosts.length}</span>
            </h2>
            <label class="sort">
              <ArrowDownAZ size={12} /><select
                aria-label="Host sort order"
                bind:value={sort}
              >
                <option value="default">Default Order</option><option
                  value="name"
                >
                  Name A–Z
                </option><option value="open">Open first</option>
              </select>
            </label>
          </div>
          <div class="host-list">
            {#each orderedHosts as host (host.id)}
              <div class="host-row">
                <span
                  class={['status-dot', { opened: openHostIds.has(host.id) }]}
                  title={openHostIds.has(host.id)
                    ? 'Terminal open. Host health is not monitored.'
                    : 'Saved profile. Host health is not monitored.'}
                ></span>
                <span class="host-name" title={host.name}>{host.name}</span>
                <span
                  class="host-address"
                  title={`${host.username}@${host.address}:${host.port}`}
                >
                  {host.username}@{host.address}{#if host.port !== 22}<span
                      class="port"
                    >
                      :{host.port}
                    </span>{/if}
                </span>
                <span class={['badge', { open: openHostIds.has(host.id) }]}>
                  {openHostIds.has(host.id) ? 'Open' : 'Saved'}
                </span>
                <button
                  class="icon-button connect"
                  disabled={!terminalsEnabled}
                  aria-label={`Connect to ${host.name}`}
                  title={terminalsEnabled
                    ? `Connect to ${host.name}`
                    : 'Terminal access is unavailable'}
                  onclick={() => onconnect(host)}
                >
                  <SquareTerminal size={14} />
                </button>
                <button
                  class="icon-button"
                  aria-label={`Edit ${host.name}`}
                  title={`Edit ${host.name}`}
                  onclick={() => onedit(host)}
                >
                  <Pencil size={13} />
                </button>
              </div>
            {:else}
              <div class="empty-state">
                <Server size={25} strokeWidth={1.25} />
                <h3>No hosts yet</h3>
                <p>
                  Your saved destinations and terminal shortcuts appear here.
                </p>
              </div>
            {/each}
          </div>
          <div class="panel-footer">
            <span class="small-dot"></span>Profile and terminal state · no host
            monitoring
          </div>
        </section>
      {:else}
        <section class="launch-panel">
          <div class="panel-heading">
            <h2><Zap size={14} />Quick launch</h2>
            <button class="text-button" onclick={onadd}>
              <Plus size={12} />Add Host
            </button>
          </div>
          <div class="launch-actions">
            <button onclick={onquick}>
              <SquareTerminal size={17} /><span>
                Quick Connect<small>Connect to an SSH destination</small>
              </span><ArrowRight size={14} />
            </button><button onclick={onimport}>
              <Upload size={17} /><span>
                Import Termix<small>Review and import saved hosts</small>
              </span><ArrowRight size={14} />
            </button>
          </div>
          <div class="panel-heading">
            <h2>
              <Star size={14} />{folder === null ? 'Pinned hosts' : folder}
            </h2>
            {#if folder !== null}<button
                class="text-button"
                onclick={() => (folder = null)}
              >
                Show pinned
              </button>{/if}
          </div>
          <div class="launch-hosts">
            {#each launchHosts as host (host.id)}
              <div class="launch-host">
                <Server size={15} />
                <div>
                  <strong>{host.name}</strong><small>
                    {host.username}@{host.address}:{host.port}
                  </small>
                </div>
                <button
                  class="icon-button connect"
                  disabled={!terminalsEnabled}
                  title={terminalsEnabled
                    ? `Connect to ${host.name}`
                    : 'Terminal access is unavailable'}
                  aria-label={`Connect to ${host.name}`}
                  onclick={() => onconnect(host)}
                >
                  <SquareTerminal size={15} />
                </button><button
                  class="icon-button"
                  title={`Edit ${host.name}`}
                  aria-label={`Edit ${host.name}`}
                  onclick={() => onedit(host)}
                >
                  <Pencil size={13} />
                </button>
              </div>
            {:else}
              <div class="compact-empty">
                <Star size={20} strokeWidth={1.25} />
                <p>
                  {folder === null
                    ? 'Pin hosts in the host editor for quick access here.'
                    : 'No hosts in this folder.'}
                </p>
              </div>
            {/each}
          </div>
          <div class="panel-heading">
            <h2><Folder size={14} />Folders</h2>
            <span class="count">{folders.length}</span>
          </div>
          <div class="folders">
            {#each folders as name}<button
                class={{ selected: folder === name }}
                onclick={() => (folder = folder === name ? null : name)}
              >
                <Folder size={14} /><span>{name}</span><span class="count">
                  {folderCounts.get(name) || 0}
                </span><ArrowRight size={12} />
              </button>{:else}<p class="folder-empty">
                Folders appear here as you organize your hosts.
              </p>{/each}
          </div>
          <div class="panel-footer">
            <button class="text-button" onclick={onhelp}>
              <CircleHelp size={12} />Workspace help
            </button>
          </div>
        </section>
      {/if}
    </div>
    <section class="activity-panel">
      <div class="panel-heading">
        <h2><ActivityIcon size={14} />Recent activity</h2>
        <button
          class="text-button clear"
          onclick={onclear}
          disabled={activity.length === 0}
        >
          Clear
        </button>
      </div>
      <div class="activity-list" aria-label="Recent workspace activity">
        {#each recent as item}
          <div class="activity-row">
            <span class="activity-dot"></span>
            <div class="activity-content">
              <strong title={item.name}>{item.name}</strong>
              <div class="activity-detail">
                {#if /connect|terminal|session/i.test(item.action)}<SquareTerminal
                    size={12}
                  />{:else if /import/i.test(item.action)}<Upload
                    size={12}
                  />{:else if /edit|updat/i.test(item.action)}<Pencil
                    size={12}
                  />{:else}<ActivityIcon size={12} />{/if}<span
                  title={item.action}
                >
                  {item.action}
                </span>
              </div>
            </div>
            <time
              datetime={new Date(item.at).toISOString()}
              title={new Date(item.at).toLocaleString()}
            >
              {relative(item.at)}
            </time>
          </div>
        {:else}
          <div class="empty-state activity-empty">
            <ActivityIcon size={25} strokeWidth={1.25} />
            <h3>All quiet here</h3>
            <p>
              Your workspace activity will appear as you add hosts and open
              terminals.
            </p>
          </div>
        {/each}
      </div>
      <div class="panel-footer"><Clock3 size={11} />This browser session</div>
    </section>
  </div>
</div>

<style>
  .dashboard {
    display: flex;
    flex-direction: column;
    height: 100%;
    min-height: 0;
    min-width: 0;
    overflow: auto;
    color: var(--text, #fafafa);
    background: var(--bg, #0c0d0b);
    font-family: 'JetBrains Mono Variable', 'JetBrains Mono', monospace;
    font-size: 11px;
  }
  button,
  select {
    font: inherit;
  }
  button {
    display: inline-flex;
    align-items: center;
    justify-content: center;
    gap: 6px;
    border: 1px solid var(--line, #2b2c29);
    border-radius: 0;
    color: var(--text, #fafafa);
    background: var(--field, #1d1e1c);
    cursor: pointer;
  }
  button:hover:not(:disabled) {
    background: #292a26;
    color: var(--accent, #f59145);
  }
  button:disabled {
    opacity: 0.4;
    cursor: not-allowed;
  }
  button:focus-visible,
  select:focus-visible {
    outline: 1px solid var(--accent, #f59145);
    outline-offset: -1px;
  }
  :global(.dashboard svg) {
    flex-shrink: 0;
    stroke-width: 1.5;
  }
  :global(.dashboard .accent) {
    color: var(--accent, #f59145);
  }
  .dashboard-header {
    display: flex;
    flex-shrink: 0;
    align-items: center;
    gap: 12px;
    height: 44px;
    padding: 0 15px;
    border-bottom: 1px solid var(--line, #2b2c29);
    background: var(--sidebar, #151614);
  }
  .view-switch {
    display: flex;
    padding: 0;
    border: 1px solid var(--line, #2b2c29);
    background: var(--bg, #0c0d0b);
  }
  .view-switch button {
    height: 29px;
    padding: 0 10px;
    border-color: transparent;
    background: transparent;
    color: var(--muted, #a4a4a4);
    font-size: 11px;
  }
  .view-switch button.active {
    color: var(--accent, #f59145);
    background: #f591451a;
    border-color: transparent;
  }
  .date {
    text-transform: uppercase;
    padding-left: 14px;
    border-left: 1px solid var(--line, #2b2c29);
    color: var(--muted, #a4a4a4);
    font-size: 11px;
    letter-spacing: 1px;
  }
  .icon-button {
    width: 26px;
    height: 26px;
    padding: 0;
    flex-shrink: 0;
    border-color: transparent;
    background: transparent;
    color: var(--muted, #a4a4a4);
  }
  .help {
    margin-left: auto;
  }
  .metrics {
    display: grid;
    grid-template-columns: repeat(4, minmax(0, 1fr));
    flex-shrink: 0;
    border-bottom: 1px solid var(--line, #2b2c29);
    background: var(--panel, #181917);
  }
  .metric {
    display: flex;
    flex-direction: column;
    justify-content: center;
    gap: 5px;
    min-width: 0;
    min-height: 79px;
    padding: 9px 16px;
    border-right: 1px solid var(--line, #2b2c29);
  }
  .metric:last-child {
    border-right: 0;
  }
  .metric-label {
    display: flex;
    align-items: center;
    gap: 6px;
    color: var(--muted, #a4a4a4);
    font-size: 11px;
  }
  .metric strong {
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
    font-size: 22px;
    font-weight: 700;
    line-height: 1.2;
  }
  .metric .version {
    font-size: 22px;
  }
  .metric-note {
    color: #a1a39a;
    font-size: 11px;
    white-space: nowrap;
    overflow: hidden;
    text-overflow: ellipsis;
  }
  .workspace {
    display: grid;
    grid-template-columns: minmax(0, 1.95fr) minmax(220px, 1fr);
    flex: 1;
    min-height: 0;
  }
  .main-column {
    min-width: 0;
    min-height: 0;
    display: flex;
    flex-direction: column;
    border-right: 1px solid var(--line, #2b2c29);
  }
  section {
    min-width: 0;
  }
  .panel-heading {
    height: 38px;
    min-height: 38px;
    padding: 0 15px;
    display: flex;
    align-items: center;
    justify-content: space-between;
    gap: 8px;
    border-bottom: 1px solid var(--line, #2b2c29);
    background: var(--sidebar, #151614);
  }
  h2 {
    display: flex;
    align-items: center;
    gap: 8px;
    margin: 0;
    color: #c0c1bb;
    font-size: 11px;
    font-weight: 500;
    text-transform: uppercase;
    letter-spacing: 1px;
  }
  h2 :global(svg) {
    color: #92968a;
  }
  .count {
    color: #a1a39a;
    font-size: 11px;
    letter-spacing: 0;
  }
  .attention {
    flex-shrink: 0;
    border-bottom: 1px solid var(--line, #2b2c29);
  }
  .attention-body {
    display: flex;
    flex-direction: column;
    justify-content: center;
    gap: 20px;
    min-height: 130px;
    padding: 17px 20px;
  }
  .status-message {
    display: flex;
    align-items: center;
    gap: 12px;
    color: var(--muted, #a4a4a4);
  }
  .healthy > :global(svg) {
    color: #89b879;
  }
  .warning > :global(svg) {
    color: var(--accent, #f59145);
  }
  h3 {
    margin: 0 0 6px;
    color: #dedfd9;
    font-size: 12px;
    font-weight: 600;
  }
  p {
    margin: 0;
    color: #a4a79c;
    font-size: 11px;
    line-height: 1.7;
  }
  code {
    font-size: 11px;
    color: #c3c6bb;
  }
  .quick-actions {
    display: flex;
    gap: 7px;
    flex-wrap: wrap;
  }
  .quick-actions button {
    height: 30px;
    padding: 0 9px;
    font-size: 11px;
  }
  .quick-actions .primary {
    color: var(--accent, #f59145);
    border-color: #f591454d;
    background: #f5914510;
  }
  .host-panel,
  .activity-panel {
    display: flex;
    flex-direction: column;
    flex: 1;
    min-height: 0;
  }
  .sort {
    display: flex;
    align-items: center;
    gap: 4px;
    color: #a4a79c;
  }
  .sort select {
    max-width: 130px;
    padding: 3px 0;
    border: 0;
    color: #a4a79d;
    background: var(--sidebar, #151614);
    font-size: 11px;
    cursor: pointer;
  }
  .host-list,
  .activity-list {
    flex: 1;
    min-height: 0;
    overflow: auto;
    scrollbar-width: thin;
    scrollbar-color: #3c3e36 transparent;
  }
  .host-row {
    display: flex;
    align-items: center;
    gap: 8px;
    min-height: 37px;
    padding: 2px 10px 2px 15px;
    border-bottom: 1px solid #23251f;
  }
  .host-row:hover {
    background: #181a15;
  }
  .status-dot,
  .small-dot {
    width: 5px;
    height: 5px;
    border-radius: 50%;
    background: var(--accent, #f59145);
    flex-shrink: 0;
  }
  .status-dot.opened {
    background: #c1d68a;
  }
  .host-name {
    flex: 0.85;
    font-weight: 600;
    min-width: 45px;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
    font-size: 11px;
  }
  .host-address {
    flex: 1;
    min-width: 0;
    color: #a4a79e;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
    font-size: 11px;
  }
  .port {
    color: #92978a;
  }
  .badge {
    border: 1px solid #33362c;
    padding: 2px 5px;
    color: #e9aa74;
    background: #f591450b;
    border-color: #f5914538;
    font-size: 10px;
    line-height: 1.1;
  }
  .badge.open {
    color: var(--accent, #f59145);
    border-color: #f5914566;
    background: #f5914519;
  }
  .connect {
    color: var(--accent, #f59145);
  }
  .empty-state {
    display: flex;
    flex-direction: column;
    align-items: center;
    justify-content: center;
    min-height: 190px;
    height: 100%;
    padding: 24px;
    text-align: center;
    color: #565b4d;
  }
  .empty-state h3 {
    margin-top: 13px;
    color: #a6aa9e;
  }
  .empty-state p {
    max-width: 260px;
  }
  .text-button {
    height: 24px;
    padding: 0;
    border: 0;
    background: transparent;
    color: #a0a498;
    font-size: 11px;
  }
  .text-button:hover:not(:disabled) {
    background: transparent;
  }
  .panel-footer {
    display: flex;
    align-items: center;
    gap: 6px;
    flex-shrink: 0;
    min-height: 30px;
    padding: 0 14px;
    border-top: 1px solid var(--line, #2b2c29);
    color: #94998b;
    font-size: 11px;
  }
  .activity-row {
    display: flex;
    align-items: center;
    gap: 8px;
    min-height: 40px;
    padding: 8px 14px;
    border-bottom: 1px solid #23251f;
  }
  .activity-dot {
    height: 5px;
    width: 5px;
    flex-shrink: 0;
    margin-top: 0;
    border-radius: 50%;
    background: var(--accent, #f59145);
  }
  .activity-content {
    flex: 1;
    min-width: 0;
    display: flex;
    align-items: center;
    gap: 8px;
  }
  .activity-content strong {
    flex: 0 1 auto;
    max-width: 46%;
    display: block;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
    font-size: 11px;
    font-weight: 500;
    color: #c3c7ba;
  }
  .activity-detail {
    flex: 1;
    min-width: 0;
    display: flex;
    align-items: center;
    gap: 5px;
    margin-top: 0;
    color: #a0a596;
    font-size: 11px;
    line-height: 1.5;
    overflow-wrap: anywhere;
  }
  .activity-detail span {
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }
  .activity-detail :global(svg) {
    margin-top: 0;
  }
  time {
    flex-shrink: 0;
    color: #9da393;
    font-size: 11px;
    line-height: 15px;
  }
  .activity-empty {
    justify-content: flex-start;
    padding-top: 62px;
  }
  .launch-panel {
    flex: 1;
    min-height: 0;
    overflow: auto;
    scrollbar-width: thin;
  }
  .launch-actions {
    display: grid;
    grid-template-columns: 1fr 1fr;
  }
  .launch-actions button {
    justify-content: flex-start;
    gap: 10px;
    padding: 18px 15px;
    border: 0;
    border-bottom: 1px solid var(--line, #2b2c29);
    background: transparent;
    text-align: left;
  }
  .launch-actions button:first-child {
    border-right: 1px solid var(--line, #2b2c29);
  }
  .launch-actions button > :global(svg:first-child) {
    color: var(--accent, #f59145);
  }
  .launch-actions button > :global(svg:last-child) {
    margin-left: auto;
    color: #94998b;
  }
  .launch-actions span {
    font-size: 11px;
  }
  small {
    display: block;
    color: #a0a596;
    font-size: 11px;
    line-height: 1.6;
  }
  .launch-actions small {
    margin-top: 5px;
  }
  .launch-host {
    display: flex;
    align-items: center;
    gap: 10px;
    padding: 10px 15px;
    border-bottom: 1px solid #23251f;
    color: #a0a596;
  }
  .launch-host > div {
    flex: 1;
    min-width: 0;
  }
  .launch-host strong,
  .launch-host small {
    display: block;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }
  .launch-host strong {
    color: #c3c7ba;
    font-size: 11px;
    font-weight: 500;
  }
  .compact-empty {
    display: flex;
    flex-direction: column;
    align-items: center;
    gap: 8px;
    padding: 28px 20px;
    color: #565b4d;
    text-align: center;
  }
  .folders button {
    display: flex;
    width: 100%;
    justify-content: flex-start;
    gap: 10px;
    min-height: 37px;
    padding: 8px 15px;
    border: 0;
    border-bottom: 1px solid #23251f;
    background: transparent;
    color: #a0a498;
    font-size: 11px;
  }
  .folders button .count {
    margin-left: auto;
  }
  .folders button.selected {
    color: var(--accent, #f59145);
    background: #f591450c;
  }
  .folder-empty {
    padding: 20px 15px;
  }
  .dashboard {
    container-type: inline-size;
    container-name: dashboard;
  }
  .view-switch button {
    font-size: 12px;
    padding: 0 12px;
  }
  .view-switch button + button {
    border-left: 1px solid var(--line);
  }
  .metric strong.saved-count {
    color: var(--accent);
  }
  .host-name {
    font-size: 12px;
  }
  .host-address {
    flex: 1.25;
  }
  .activity-content strong,
  .launch-host strong {
    font-size: 12px;
    color: #e2e4dc;
  }
  .metric-label {
    color: #c1c4b8;
  }
  .first-steps {
    font-size: 11px;
    color: #b3b7aa;
    line-height: 1.8;
  }
  .first-steps > span {
    display: block;
    margin-top: 6px;
    color: #969e87;
  }
  kbd {
    font: inherit;
    font-size: 10px;
    border: 1px solid #363a2e;
    padding: 1px 4px;
    color: #c4ccb7;
  }
  .tip-divider {
    margin: 0 7px;
  }
  .empty-state h3 {
    color: #d8ddcf;
    font-size: 13px;
  }
  .panel-footer {
    font-size: 10px;
  }
  @container dashboard (max-width:760px) {
    .workspace {
      display: flex;
      flex-direction: column;
      flex: 1 0 auto;
      min-height: 500px;
    }
    .main-column {
      border-right: 0;
      min-height: 380px;
      flex: 1 0 auto;
    }
    .host-list {
      max-height: 400px;
    }
    .activity-panel {
      border-top: 1px solid var(--line);
      min-height: 230px;
      flex-shrink: 0;
    }
    .activity-list {
      max-height: 300px;
    }
    .activity-empty {
      min-height: 170px;
      padding-top: 30px;
    }
    .metrics {
      grid-template-columns: repeat(2, minmax(0, 1fr));
    }
    .metric:nth-child(2) {
      border-right: 0;
    }
    .metric:nth-child(-n + 2) {
      border-bottom: 1px solid var(--line);
    }
    .date {
      display: none;
    }
  }
  @media (max-width: 850px) {
    .date {
      font-size: 11px;
      letter-spacing: 1px;
    }
    .metric {
      padding-left: 12px;
      padding-right: 8px;
    }
    .metric-note {
      font-size: 11px;
    }
    .host-row {
      gap: 5px;
    }
    .workspace {
      grid-template-columns: minmax(0, 1.8fr) minmax(200px, 1fr);
    }
    .launch-actions {
      grid-template-columns: 1fr;
    }
    .launch-actions button:first-child {
      border-right: 0;
    }
  }
  @media (max-width: 600px) {
    .date {
      display: none;
    }
    .dashboard-header {
      padding: 0 12px;
    }
    .metrics {
      grid-template-columns: repeat(2, minmax(0, 1fr));
    }
    .metric {
      min-height: 79px;
      padding: 10px 15px;
    }
    .metric:nth-child(2) {
      border-right: 0;
    }
    .metric:nth-child(-n + 2) {
      border-bottom: 1px solid var(--line, #2b2c29);
    }
    .workspace {
      display: flex;
      flex-direction: column;
      flex: 1 0 auto;
      min-height: 480px;
    }
    .main-column {
      border-right: 0;
      min-height: 360px;
      flex: 1 0 auto;
    }
    .host-panel {
      min-height: 220px;
    }
    .host-list {
      max-height: 330px;
    }
    .activity-panel {
      border-top: 1px solid var(--line, #2b2c29);
      min-height: 220px;
      flex-shrink: 0;
    }
    .activity-list {
      max-height: 320px;
    }
    .attention-body {
      padding: 18px 15px;
    }
    .status-message {
      align-items: flex-start;
    }
    .activity-empty {
      min-height: 150px;
      padding-top: 28px;
    }
    .launch-panel {
      overflow: visible;
    }
  }
  @media (max-height: 600px) and (min-width: 851px) {
    .workspace {
      flex: 1 0 400px;
      min-height: 400px;
    }
    .host-panel {
      min-height: 170px;
    }
    .host-list {
      min-height: 100px;
    }
  }
  @media (prefers-reduced-motion: no-preference) {
    button {
      transition:
        color 100ms,
        background-color 100ms;
    }
  }
</style>
