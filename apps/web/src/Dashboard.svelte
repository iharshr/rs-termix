<script lang="ts">
  import { onMount } from 'svelte';
  import {
    Activity as ActivityIcon,
    ArrowDownAZ,
    ArrowRight,
    CircleHelp,
    Clock3,
    FileTerminal,
    Folder,
    HeartPulse,
    LayoutDashboard,
    Monitor,
    Pencil,
    Plus,
    Server,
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
    onfiles,
    onscripts,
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
    onfiles: (h: Host) => void;
    onscripts: (h: Host) => void;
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

  <div class={['workspace', { quiet: !recent.length }]}>
    <div class="main-column">
      {#if view === 'dashboard'}
        <section class="host-panel">
          {#if !runtime}
            <p class="access-notice" role="status">
              <Clock3 size={13} />Waiting for runtime information…
            </p>
          {:else if !terminalsEnabled}
            <p class="access-notice disabled">
              <SquareTerminal size={13} /><span>
                Terminal access is disabled. Start with <code>
                  --enable-terminal
                </code> to connect.
              </span>
            </p>
          {/if}
          <div class="panel-heading host-toolbar">
            <h2>
              <HeartPulse size={14} />Host status
              <span class="count">{hosts.length}</span>
            </h2>
            {#if hosts.length}<label class="sort">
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
              </label>{/if}
            <div
              class="quick-actions"
              role="group"
              aria-label="Workspace quick actions"
            >
              <button onclick={onquick} aria-label="Quick Connect">
                <Zap size={13} />Quick<span>Connect</span>
              </button>
              <button onclick={onimport} aria-label="Import Termix">
                <Upload size={13} />Import<span>Termix</span>
              </button>
              <button class="primary" onclick={onadd}>
                <Plus size={13} />Add Host
              </button>
            </div>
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
                {#if host.folder}<span class="host-folder" title={host.folder}>
                    {host.folder}
                  </span>{:else}<span class="host-folder">—</span>{/if}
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
                  <SquareTerminal size={14} /><span>Connect</span>
                </button>
                <button
                  class="icon-button"
                  aria-label={`Browse files on ${host.name}`}
                  title="Open files"
                  onclick={() => onfiles(host)}
                >
                  <Folder size={14} />
                </button>
                <button
                  class="icon-button"
                  aria-label={`View scripts on ${host.name}`}
                  title="Review scripts"
                  onclick={() => onscripts(host)}
                >
                  <FileTerminal size={14} />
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
                <p>Add a host or import your Termix profiles to get started.</p>
                <div class="first-steps">
                  <kbd>/</kbd> Search hosts <span class="tip-divider">·</span>
                  <kbd>Ctrl / ⌘ K</kbd> Commands
                </div>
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
      {#if recent.length}<div class="panel-heading">
          <h2><ActivityIcon size={14} />Recent activity</h2>
          <button
            class="text-button clear"
            onclick={onclear}
            disabled={activity.length === 0}
          >
            Clear
          </button>
        </div>{/if}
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
          <div class="activity-empty">
            <ActivityIcon size={14} /><span>
              Recent activity will appear here.
            </span>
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
    border-radius: 3px;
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
    min-height: 44px;
    padding: 6px 16px;
    flex-wrap: wrap;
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
    width: 28px;
    height: 28px;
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
    display: grid;
    grid-template-columns: auto minmax(0, 1fr);
    align-content: center;
    align-items: baseline;
    gap: 4px 10px;
    min-width: 0;
    min-height: 66px;
    padding: 8px 16px;
    border-right: 1px solid var(--line, #2b2c29);
  }
  .metric:last-child {
    border-right: 0;
  }
  .metric-label {
    grid-column: 1 / -1;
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
    font-size: 20px;
    font-weight: 700;
    line-height: 1.2;
  }
  .metric .version {
    font-size: 20px;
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
  .access-notice {
    padding: 7px 14px;
    background: #f5914509;
    border-bottom: 1px solid var(--line);
    display: flex;
    align-items: center;
    gap: 7px;
    line-height: 1.5;
  }
  .access-notice :global(svg) {
    flex-shrink: 0;
  }
  .access-notice.disabled {
    color: var(--accent);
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
    gap: 6px;
    margin-left: auto;
  }
  .quick-actions button {
    height: 30px;
    padding: 0 9px;
    font-size: 11px;
    gap: 0;
    white-space: nowrap;
  }
  .quick-actions button span {
    margin-inline-start: 1ch;
  }
  .quick-actions button :global(svg) {
    margin-right: 5px;
  }
  .quick-actions .primary {
    background: var(--accent);
    color: #19130e;
    border-color: var(--accent);
  }
  .quick-actions .primary:not(:disabled):hover {
    background: #ffac6d;
    color: #19130e;
  }
  .host-panel {
    container-type: inline-size;
    container-name: hosts;
  }
  .host-toolbar {
    height: auto;
    padding-block: 6px;
    flex-shrink: 0;
    flex-wrap: wrap;
  }
  .host-folder {
    flex: 0.65;
    min-width: 0;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
    color: var(--muted);
  }
  .host-row .connect {
    width: auto;
    padding-inline: 5px;
  }
  .host-row .connect span {
    font-size: 11px;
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
    min-height: 34px;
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
    min-height: 124px;
    height: 100%;
    padding: 20px 16px;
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
    display: flex;
    align-items: center;
    gap: 8px;
    padding: 7px 16px;
    color: var(--muted);
    line-height: 1.5;
  }
  .workspace.quiet {
    display: flex;
    flex-direction: column;
  }
  .quiet .main-column {
    flex: 1;
    border-right: 0;
  }
  .quiet .activity-panel {
    flex: 0 0 auto;
    min-height: 0;
    border-top: 1px solid var(--line);
  }
  .quiet .activity-list {
    flex: 0 0 auto;
  }
  .quiet .activity-panel .panel-footer {
    display: none;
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
    padding: 12px 16px;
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
    padding: 8px 12px;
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
    padding: 18px 16px;
    color: #565b4d;
    text-align: center;
  }
  .folders button {
    display: flex;
    width: 100%;
    justify-content: flex-start;
    gap: 10px;
    min-height: 34px;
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
    margin-top: 12px;
    font-size: 11px;
    color: #b3b7aa;
    line-height: 1.8;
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
      min-height: 0;
    }
    .main-column {
      border-right: 0;
      min-height: 0;
      flex: 1 0 auto;
    }
    .host-list {
      max-height: max(290px, calc(100dvh - 275px));
    }
    .activity-panel {
      border-top: 1px solid var(--line);
      min-height: 150px;
      flex-shrink: 0;
    }
    .activity-list {
      max-height: 300px;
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
  @container dashboard (max-width: 600px) {
    .dashboard-header {
      padding: 0 12px;
    }
    .metric-note {
      font-size: 10px;
    }
    .metric strong,
    .metric .version {
      font-size: 16px;
    }
    .metric {
      gap: 4px 6px;
      padding: 6px 9px;
      min-height: 52px;
    }
    .launch-actions {
      grid-template-columns: 1fr;
    }
    .launch-actions button:first-child {
      border-right: 0;
    }
    .launch-panel {
      overflow: visible;
    }
  }
  @container dashboard (max-width: 325px) {
    .metric-note {
      display: none;
    }
    .dashboard-header {
      gap: 6px;
      padding-inline: 6px;
    }
    .view-switch button {
      padding-inline: 8px;
    }
  }
  @container dashboard (max-width:760px) {
    .workspace.quiet {
      flex: 1 1 auto;
      min-height: 315px;
    }
    .quiet .host-list {
      max-height: none;
    }
  }
  @container hosts (max-width:740px) {
    .host-folder,
    .host-row .connect span {
      display: none;
    }
  }
  @container hosts (max-width:625px) {
    .sort {
      margin-left: auto;
    }
    .quick-actions {
      flex-basis: 100%;
      margin-left: 0;
    }
    .quick-actions button {
      flex: 1;
    }
    .badge {
      display: none;
    }
    .host-row {
      gap: 3px;
      padding-inline: 8px;
    }
  }
  @container hosts (max-width:430px) {
    .host-toolbar {
      padding-inline: 9px;
      gap: 4px;
    }
    .quick-actions button span {
      display: none;
    }
    .quick-actions button {
      padding-inline: 4px;
      min-height: 34px;
    }
    .host-row {
      min-height: 44px;
      display: grid;
      grid-template-columns: 6px minmax(0, 1fr) repeat(4, 30px);
      gap: 0 4px;
    }
    .host-row .status-dot,
    .host-row .icon-button {
      grid-row: 1 / span 2;
    }
    .host-row .host-name {
      min-width: 0;
      grid-column: 2;
      grid-row: 1;
      align-self: end;
    }
    .host-row .host-address {
      grid-column: 2;
      grid-row: 2;
      align-self: start;
    }
    .host-row .icon-button {
      height: 34px;
      width: 30px;
    }
  }
  @media (max-height: 600px) and (min-width: 851px) {
    .workspace {
      flex: 1 0 280px;
      min-height: 280px;
    }
    .host-panel {
      min-height: 124px;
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
