<script lang="ts">
  import {
    Search,
    ArrowDownUp,
    ListFilter,
    Ellipsis,
    Plus,
    ChevronLeft,
    ChevronRight,
    ChevronDown,
    Folder,
    Pin,
    Terminal,
    Copy,
    Pencil,
    Trash2,
    RotateCcw,
    X,
    Download,
    Cable,
    Save,
    Server,
    Check,
  } from '@lucide/svelte';
  import type { Host, NewHost, Session, SidebarMode } from './types';
  let {
    mode,
    hosts,
    sessions,
    busy,
    preview,
    oncollapse,
    onreset,
    onadd,
    onedit,
    onfiles,
    onscripts,
    onpin,
    ondelete,
    onconnect,
    onquick,
    onimport,
    onselect,
    onclose,
  }: {
    mode: SidebarMode;
    hosts: Host[];
    sessions: Session[];
    busy: boolean;
    preview: boolean;
    oncollapse: () => void;
    onreset: () => void;
    onadd: (seed?: NewHost) => void;
    onedit: (h: Host) => void;
    onfiles: (h: Host) => void;
    onscripts: (h: Host) => void;
    onpin: (h: Host) => void;
    ondelete: (h: Host) => void;
    onconnect: (h: Host) => void;
    onquick: (h: NewHost) => void;
    onimport: () => void;
    onselect: (id: string) => void;
    onclose: (id: string) => void;
  } = $props();
  let query = $state(''),
    sort = $state(0),
    pinnedOnly = $state(false),
    tag = $state(''),
    filters = $state(false),
    more = $state(false),
    expanded = $state<string | null>(null),
    copied = $state<string | null>(null);
  let opened = $state(new Set<string>());
  let quickAddress = $state(''),
    quickUsername = $state(''),
    quickPort = $state(22);
  let copyError = $state(''),
    copyFallback = $state('');
  const title = $derived(
    mode === 'hosts'
      ? 'Hosts'
      : mode === 'quick'
        ? 'Quick Connect'
        : 'Connections',
  );
  const tags = $derived([...new Set(hosts.flatMap((h) => h.tags))].sort());
  const visible = $derived(
    hosts
      .filter(
        (h) =>
          (!pinnedOnly || h.pinned) &&
          (!tag || h.tags.includes(tag)) &&
          `${h.name} ${h.address} ${h.username} ${h.folder} ${h.tags.join(' ')}`
            .toLowerCase()
            .includes(query.toLowerCase()),
      )
      .sort((a, b) =>
        sort === 1
          ? b.name.localeCompare(a.name)
          : sort === 2
            ? Number(b.pinned) - Number(a.pinned) ||
              a.name.localeCompare(b.name)
            : a.name.localeCompare(b.name),
      ),
  );
  function folderOf(h: Host) {
    const parts = h.folder.split('/').filter(Boolean);
    // Bound rendering depth for imported paths while retaining every host.
    return parts.length > 12
      ? [...parts.slice(0, 11), parts.slice(11).join(' › ')].join('/')
      : parts.join('/');
  }
  type TreeNode = { folders: string[]; hosts: Host[] };
  const tree = $derived.by(() => {
    const nodes = new Map<string, TreeNode>([['', { folders: [], hosts: [] }]]);
    for (const host of visible) {
      const parts = folderOf(host).split('/').filter(Boolean);
      let parent = '';
      for (let i = 0; i < parts.length; i++) {
        const path = parts.slice(0, i + 1).join('/');
        if (!nodes.has(path)) {
          nodes.set(path, { folders: [], hosts: [] });
          nodes.get(parent)!.folders.push(path);
        }
        parent = path;
      }
      nodes.get(parent)!.hosts.push(host);
    }
    for (const node of nodes.values())
      node.folders.sort((a, b) => a.localeCompare(b));
    return nodes;
  });
  const folderCounts = $derived.by(() => {
    const counts = new Map<string, number>();
    for (const host of hosts) {
      const parts = folderOf(host).split('/').filter(Boolean);
      for (let i = 0; i < parts.length; i++) {
        const path = parts.slice(0, i + 1).join('/');
        counts.set(path, (counts.get(path) || 0) + 1);
      }
    }
    return counts;
  });
  function folderColor(path: string) {
    const index = tree.get('')?.folders.indexOf(path.split('/')[0]) ?? 0;
    return ['#e4a84d', '#7cb48a', '#6c9ee5', '#bc8ec8'][Math.max(index, 0) % 4];
  }
  function toggle(path: string) {
    const next = new Set(opened);
    next.has(path) ? next.delete(path) : next.add(path);
    opened = next;
  }
  function quickHost(): NewHost {
    return {
      name: quickAddress.trim(),
      address: quickAddress.trim(),
      username: quickUsername.trim(),
      port: Number(quickPort),
      folder: '',
      tags: [],
      pinned: false,
    };
  }
  function quote(s: string) {
    return `'${s.replaceAll("'", "'\\''")}'`;
  }
  async function copy(h: Host) {
    const command = `ssh -l ${quote(h.username)} -p ${h.port} -- ${quote(h.address)}`;
    try {
      await navigator.clipboard.writeText(command);
      copyFallback = '';
      copied = h.id;
      copyError = '';
      setTimeout(() => (copied = null), 1800);
    } catch {
      copyError = 'Clipboard unavailable. Select and copy the command below.';
      copyFallback = command;
    }
  }
</script>

<aside class="host-sidebar" aria-label={title}>
  <header class="sidebar-heading">
    <h2>{title}</h2>
    <div class="heading-actions">
      <button
        class="icon"
        aria-label="Reset sidebar width"
        title="Reset sidebar width"
        onclick={onreset}
      >
        <RotateCcw size={13} />
      </button><button
        class="icon"
        aria-label={preview ? 'Keep sidebar open' : 'Collapse sidebar'}
        title={preview ? 'Keep sidebar open' : 'Collapse sidebar'}
        onclick={oncollapse}
      >
        {#if preview}<ChevronRight size={16} />{:else}<ChevronLeft
            size={16}
          />{/if}
      </button>
    </div>
  </header>
  {#if mode === 'hosts'}
    <div class="tools">
      <div class="search">
        <Search size={13} /><input
          id="host-search"
          aria-label="Search hosts"
          placeholder="Search hosts…"
          bind:value={query}
        />{#if query}<button
            class="clear"
            aria-label="Clear search"
            onclick={() => (query = '')}
          >
            <X size={12} />
          </button>{/if}
      </div>
      <button
        class={['tool', { active: sort !== 0 }]}
        aria-label={`Sort hosts: ${['A to Z', 'Z to A', 'pinned first'][sort]}`}
        title={`Sort: ${['A to Z', 'Z to A', 'pinned first'][sort]}`}
        onclick={() => (sort = (sort + 1) % 3)}
      >
        <ArrowDownUp size={14} />
      </button><button
        class={['tool', { active: filters || pinnedOnly || !!tag }]}
        aria-label="Filter hosts"
        aria-expanded={filters}
        onclick={() => {
          filters = !filters;
          more = false;
        }}
      >
        <ListFilter size={14} />
      </button><button
        class="tool"
        aria-label="More host actions"
        aria-expanded={more}
        onclick={() => {
          more = !more;
          filters = false;
        }}
      >
        <Ellipsis size={15} />
      </button><button
        class="tool add"
        aria-label="Add host"
        title="Add Host"
        disabled={busy}
        onclick={() => onadd()}
      >
        <Plus size={16} />
      </button>
    </div>
    {#if more}<div class="toolbar-menu">
        <button
          onclick={() => {
            more = false;
            onimport();
          }}
          disabled={busy}
          aria-label="Import Termix"
        >
          <Download size={14} />Import Termix
        </button>
      </div>{/if}
    {#if filters}<div class="filter-panel">
        <label class="check">
          <input type="checkbox" bind:checked={pinnedOnly} /><Pin
            size={12}
          />Pinned hosts only
        </label><label class="tag-filter">
          Tag<select bind:value={tag} aria-label="Filter by tag">
            <option value="">All tags</option>{#each tags as t}<option
                value={t}
              >
                {t}
              </option>{/each}
          </select>
        </label>{#if pinnedOnly || tag}<button
            class="reset-filter"
            onclick={() => {
              pinnedOnly = false;
              tag = '';
            }}
          >
            Clear filters
          </button>{/if}
      </div>{/if}
    <div class="host-list">
      {#if !hosts.length}<div class="empty">
          <Server size={26} strokeWidth={1} />
          <h3>Your hosts, organized.</h3>
          <p>
            Add an SSH host to get started, or bring your hosts over from
            Termix.
          </p>
          <span class="sidebar-empty-tip">
            Use the <Plus size={12} /> button above to add a host.
          </span>
        </div>
      {:else if !visible.length}<div class="empty">
          <Search size={25} strokeWidth={1} />
          <h3>No matching hosts</h3>
          <p>Try another name, address, folder, or tag.</p>
          <button
            class="text-action"
            onclick={() => {
              query = '';
              tag = '';
              pinnedOnly = false;
            }}
          >
            Clear search and filters
          </button>
        </div>
      {:else}
        {@render folderTree('', 0)}
      {/if}
    </div>
    <span class="sr-only" role="status">
      {copied ? 'SSH command copied' : ''}
    </span>
    {#if copyError}<div class="copy-fallback">
        <p role="status">{copyError}</p>
        <label for="ssh-command">SSH command</label><input
          id="ssh-command"
          aria-label="SSH command"
          readonly
          value={copyFallback}
          onfocus={(e) => e.currentTarget.select()}
        /><button
          onclick={() => {
            copyError = '';
            copyFallback = '';
          }}
        >
          Dismiss
        </button>
      </div>{/if}
    <footer class="sidebar-footer">
      <span>{hosts.length} {hosts.length === 1 ? 'host' : 'hosts'}</span><span>
        SSH
      </span>
    </footer>
  {:else if mode === 'quick'}
    <form
      class="quick-form"
      onsubmit={(e) => {
        e.preventDefault();
        onquick(quickHost());
      }}
    >
      <div class="section-label">WHERE</div>
      <div class="quick-protocol">
        <label>
          PROTOCOL
          <div class="fixed-value">
            <Terminal size={14} />SSH
          </div>
        </label><label>
          PORT<input
            id="quick-port"
            aria-label="Quick connect port"
            type="number"
            min="1"
            max="65535"
            required
            bind:value={quickPort}
          />
        </label>
      </div>
      <label>
        HOST<input
          id="quick-address"
          autocomplete="off"
          placeholder="Hostname or IP address"
          required
          bind:value={quickAddress}
        />
      </label>
      <div class="quick-rule"></div>
      <div class="section-label">WHO</div>
      <label>
        USERNAME<input
          id="quick-username"
          autocomplete="off"
          placeholder="root"
          required
          bind:value={quickUsername}
        />
      </label>
      <p class="auth-hint">
        By default the built-in SSH engine tries your SSH agent and default
        keys. The terminal asks about an unknown host key, and for a password or
        passphrase if one is needed.
      </p>
      <button class="outline connect-quick" type="submit" disabled={busy}>
        <Terminal size={15} />Connect to Terminal
      </button><button
        class="save-quick"
        type="button"
        disabled={busy ||
          !quickAddress.trim() ||
          !quickUsername.trim() ||
          !quickPort ||
          quickPort < 1 ||
          quickPort > 65535}
        onclick={() => onadd(quickHost())}
      >
        <Save size={13} />Save as Host
      </button>
    </form>
  {:else}
    <div class="connections-list">
      {#if !sessions.length}<div class="empty">
          <Cable size={26} strokeWidth={1} />
          <h3>No active connections</h3>
          <p>Connect to a host to see your terminal sessions here.</p>
        </div>{:else}{#each sessions as session}<div class="connection-row">
            <span
              class={[
                'connection-dot',
                {
                  open: session.status === 'Terminal open',
                  failed:
                    session.status === 'Disconnected' ||
                    session.status === 'Connection lost' ||
                    session.status === 'Unavailable',
                },
              ]}
              title={session.status || 'Pending'}
            ></span><button
              class="connection-select"
              onclick={() => onselect(session.id)}
              aria-label={`Switch to ${session.host.name}`}
            >
              <strong>{session.host.name}</strong><span>
                {session.host.username}@{session.host.address}{session.host
                  .port !== 22
                  ? `:${session.host.port}`
                  : ''}
              </span><small
                class={[
                  'connection-status',
                  {
                    open: session.status === 'Terminal open',
                    failed:
                      session.status === 'Disconnected' ||
                      session.status === 'Connection lost' ||
                      session.status === 'Unavailable',
                  },
                ]}
              >
                {session.status || 'Pending'}{session.quick
                  ? ' · Quick connect'
                  : ''}
              </small>
            </button><button
              class="icon"
              aria-label={`Close connection ${session.host.name}`}
              title="Disconnect"
              onclick={() => onclose(session.id)}
            >
              <X size={14} />
            </button>
          </div>{/each}{/if}
    </div>
    <footer class="sidebar-footer">
      <span>
        {sessions.length}
        {sessions.length === 1 ? 'connection' : 'connections'}
      </span>
    </footer>
  {/if}
</aside>

{#snippet folderTree(parent: string, depth: number)}
  {#each tree.get(parent)?.folders ?? [] as path}
    <button
      class="folder-row"
      style:padding-left={`${12 + Math.min(depth, 5) * 12}px`}
      style:--folder-color={folderColor(path)}
      aria-label={`${opened.has(path) || !!query ? 'Collapse' : 'Expand'} folder ${path}`}
      aria-expanded={opened.has(path) || !!query}
      onclick={() => toggle(path)}
    >
      {#if opened.has(path) || !!query}<ChevronDown
          size={12}
        />{:else}<ChevronRight size={12} />{/if}<Folder size={15} /><strong>
        {path.split('/').at(-1)}
      </strong><span>
        {folderCounts.get(path) || 0}
      </span>
    </button>
    {#if opened.has(path) || !!query}{@render folderTree(path, depth + 1)}{/if}
  {/each}
  {#each tree.get(parent)?.hosts ?? [] as h (h.id)}
    <div
      class={['host-card', { expanded: expanded === h.id }]}
      style:margin-left={`${Math.min(depth, 5) * 10}px`}
    >
      <div class="host-top">
        <button
          class="host-main"
          aria-label={`Connect to ${h.name}`}
          onclick={() => onconnect(h)}
          oncontextmenu={(e) => {
            e.preventDefault();
            expanded = expanded === h.id ? null : h.id;
          }}
        >
          <strong>{h.name}</strong>
        </button>
        <div class="host-shortcuts">
          <button
            aria-label={`Open terminal for ${h.name}`}
            title="Connect to Terminal"
            disabled={busy}
            onclick={() => onconnect(h)}
          >
            <Terminal size={14} />
          </button><button
            aria-label={`Copy SSH command for ${h.name}`}
            title={copied === h.id ? 'Copied' : 'Copy SSH command'}
            onclick={() => copy(h)}
          >
            {#if copied === h.id}<Check size={13} />{:else}<Copy
                size={13}
              />{/if}
          </button>
        </div>
        {#if h.pinned}<Pin class="pin-icon" size={12} />{/if}<button
          class="expand-host"
          aria-label={`Actions for ${h.name}`}
          aria-expanded={expanded === h.id}
          onclick={() => (expanded = expanded === h.id ? null : h.id)}
        >
          {#if expanded === h.id}<ChevronDown size={13} />{:else}<ChevronRight
              size={13}
            />{/if}
        </button>
      </div>
      <div class="host-bottom">
        <div class="host-meta">
          <span
            class="destination"
            title={`${h.username}@${h.address}:${h.port}`}
          >
            {h.username}@{h.address}{h.port !== 22 ? `:${h.port}` : ''}
          </span>{#if h.tags.length}<div class="tags">
              {#each h.tags.slice(0, 3) as t}<span>
                  {t}
                </span>{/each}{#if h.tags.length > 3}<span>
                  +{h.tags.length - 3}
                </span>{/if}
            </div>{/if}
        </div>
      </div>
      {#if expanded === h.id}<div class="host-actions">
          <button
            onclick={() => onscripts(h)}
            aria-label={`Scripts for ${h.name}`}
          >
            <Terminal size={14} /> Scripts
          </button>
          <button onclick={() => onfiles(h)} aria-label={`Files for ${h.name}`}>
            <Folder size={14} /> Files
          </button>
          <button
            aria-label={`Edit ${h.name}`}
            onclick={() => onedit(h)}
            disabled={busy}
          >
            <Pencil size={12} />Edit
          </button><button
            aria-label={`${h.pinned ? 'Unpin' : 'Pin'} ${h.name}`}
            onclick={() => onpin(h)}
            disabled={busy}
          >
            <Pin size={12} />{h.pinned ? 'Unpin' : 'Pin'}
          </button><button
            class="danger"
            aria-label={`Delete ${h.name}`}
            onclick={() => ondelete(h)}
            disabled={busy}
          >
            <Trash2 size={12} />Delete
          </button>
        </div>{/if}
    </div>
  {/each}
{/snippet}

<style>
  .host-sidebar {
    height: 100%;
    min-height: 0;
    width: 100%;
    display: flex;
    flex-direction: column;
    background: var(--sidebar, #151614);
    color: var(--text, #fafafa);
    font-size: 12px;
    position: relative;
    overflow: hidden;
  }
  button,
  input,
  select {
    font: inherit;
  }
  button {
    color: inherit;
    background: none;
    border: 0;
    cursor: pointer;
    display: inline-flex;
    align-items: center;
    justify-content: center;
    gap: 7px;
    padding: 0;
    border-radius: 0;
  }
  button:disabled {
    opacity: 0.4;
    cursor: default;
  }
  button:hover:not(:disabled) {
    background: #ffffff09;
  }
  button:focus-visible,
  input:focus-visible,
  select:focus-visible {
    outline: 1px solid var(--accent, #f59145);
    outline-offset: 2px;
  }
  .sidebar-heading {
    height: 38px;
    min-height: 38px;
    padding: 0 12px 0 16px;
    border-bottom: 1px solid var(--line, #2b2c29);
    display: flex;
    align-items: center;
    justify-content: space-between;
  }
  .sidebar-heading h2 {
    font-size: 14px;
    font-weight: 700;
    margin: 0;
    letter-spacing: 0;
  }
  .heading-actions {
    display: flex;
    gap: 4px;
  }
  .icon {
    height: 28px;
    width: 28px;
    color: var(--muted, #a4a4a4);
  }
  .tools {
    height: 38px;
    min-height: 38px;
    display: flex;
    align-items: center;
    padding: 6px 7px;
    gap: 4px;
    border-bottom: 1px solid var(--line, #2b2c29);
  }
  .search {
    min-width: 40px;
    flex: 1;
    height: 26px;
    display: flex;
    align-items: center;
    gap: 5px;
    padding: 0 6px;
    background: var(--field, #1d1e1c);
    border: 1px solid var(--line, #2b2c29);
    color: #92938f;
  }
  .search input {
    width: 100%;
    min-width: 0;
    border: 0;
    padding: 0;
    color: var(--text);
    background: transparent;
    font-size: 11px;
    height: 24px;
    outline: none;
  }
  .clear {
    color: #aaa;
  }
  .tool {
    border: 1px solid var(--line, #2b2c29);
    height: 26px;
    width: 25px;
    flex-shrink: 0;
    color: #b4b4b0;
  }
  .tool.active {
    color: var(--accent);
    border-color: #795332;
  }
  .tool.add {
    color: var(--accent);
    border-color: #80522e;
    width: 27px;
  }
  .host-list,
  .connections-list {
    flex: 1;
    overflow: auto;
    min-height: 0;
    padding-bottom: 8px;
    scrollbar-width: thin;
    scrollbar-color: #3d3e39 transparent;
  }
  .folder-row {
    height: 31px;
    width: 100%;
    justify-content: flex-start;
    gap: 7px;
    padding-right: 12px;
    color: #d2d3ce;
  }
  .folder-row :global(svg:nth-child(2)) {
    color: var(--folder-color, #e4a84d);
  }
  .folder-row strong {
    font-size: 13px;
    letter-spacing: -0.325px;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }
  .folder-row span {
    margin-left: auto;
    font-size: 11px;
    color: #8f908a;
  }
  .host-card {
    position: relative;
    border-left: 3px solid var(--accent, #f59145);
    border-bottom: 1px solid #252622;
    background: var(--panel, #181917);
    padding: 6px 8px 6px 10px;
    min-height: 54px;
    box-sizing: border-box;
  }
  .host-card:hover {
    background: #1c1d1a;
  }
  .host-top {
    display: flex;
    align-items: center;
    gap: 5px;
    height: 28px;
  }
  .host-main {
    min-height: 28px;
    flex: 1;
    min-width: 0;
    justify-content: flex-start;
    text-align: left;
  }
  .host-main strong {
    font-size: 13px;
    letter-spacing: -0.325px;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }
  .host-top :global(.pin-icon) {
    color: #b8a889;
  }
  .expand-host {
    height: 28px;
    width: 28px;
    color: #b4b5ae;
  }
  .host-bottom {
    display: flex;
    gap: 4px;
    align-items: flex-start;
    margin-top: 0;
  }
  .host-meta {
    min-width: 0;
    flex: 1;
    display: flex;
    align-items: baseline;
    flex-wrap: wrap;
    gap: 3px 6px;
  }
  .destination {
    flex: 1 1 120px;
    min-width: 0;
    max-width: 100%;
    font-size: 11px;
    color: #a4a59e;
    display: block;
    text-overflow: ellipsis;
    overflow: hidden;
    white-space: nowrap;
  }
  .tags {
    display: flex;
    gap: 4px;
    margin: 0;
    flex-wrap: wrap;
  }
  .tags span {
    font-size: 11px;
    color: #b8b9b3;
    border: 1px solid #383932;
    padding: 0 3px;
    max-width: 100%;
    white-space: nowrap;
    overflow: hidden;
    text-overflow: ellipsis;
  }
  .host-shortcuts {
    display: flex;
    gap: 4px;
    padding-top: 0;
  }
  .host-shortcuts button {
    height: 28px;
    width: 26px;
    color: #a2a49a;
  }
  .host-shortcuts button:first-child {
    color: #d2b486;
  }
  .host-actions {
    display: flex;
    flex-wrap: wrap;
    justify-content: space-between;
    gap: 5px;
    border-top: 1px solid var(--line);
    margin-top: 9px;
    padding-top: 8px;
  }
  .host-actions button {
    min-height: 28px;
    font-size: 11px;
    padding: 3px;
    color: #bcbdb5;
  }
  .host-actions .danger {
    color: #df8b82;
  }
  .sidebar-footer {
    height: 27px;
    min-height: 27px;
    border-top: 1px solid var(--line);
    display: flex;
    align-items: center;
    justify-content: space-between;
    padding: 0 12px;
    font-size: 11px;
    color: #83857c;
    letter-spacing: 0.3px;
  }
  .empty {
    padding: 24px 16px;
    text-align: center;
    display: flex;
    align-items: center;
    flex-direction: column;
    color: #777a70;
  }
  .empty h3 {
    color: #d1d3cb;
    font-size: 12px;
    margin: 12px 0 6px;
    font-weight: 500;
  }
  .empty p {
    font-size: 11px;
    line-height: 1.7;
    margin: 0 0 14px;
    color: #898c82;
    max-width: 235px;
  }
  .outline {
    min-height: 32px;
    border: 1px solid #8f5b30;
    color: var(--accent);
    padding: 7px 13px;
    font-size: 11px;
  }
  .text-action {
    font-size: 11px;
    margin-top: 15px;
    color: #b1a18b;
  }
  .toolbar-menu {
    border: 1px solid var(--line);
    position: absolute;
    right: 7px;
    top: 80px;
    z-index: 10;
    box-shadow: 0 8px 20px #0008;
    background: #20211d;
    padding: 5px;
    min-width: 174px;
  }
  .toolbar-menu button {
    height: 31px;
    width: 100%;
    justify-content: flex-start;
    padding: 0 9px;
    font-size: 11px;
  }
  .filter-panel {
    padding: 12px;
    border-bottom: 1px solid var(--line);
    background: #1a1b18;
    display: grid;
    gap: 12px;
    font-size: 11px;
  }
  .check {
    display: flex;
    align-items: center;
    gap: 6px;
  }
  .check input {
    accent-color: var(--accent);
    margin: 0;
  }
  .tag-filter {
    display: flex;
    align-items: center;
    gap: 12px;
  }
  .tag-filter select {
    flex: 1;
    min-width: 0;
    background: var(--field);
    color: var(--text);
    border: 1px solid var(--line);
    padding: 5px;
  }
  .reset-filter {
    justify-self: start;
    color: var(--accent);
    font-size: 11px;
  }
  .copy-fallback {
    padding: 10px 12px;
    border-top: 1px solid var(--line);
    font-size: 11px;
    color: #c7b89d;
  }
  .copy-fallback p {
    line-height: 1.6;
    margin: 0 0 8px;
  }
  .copy-fallback input {
    width: 100%;
    box-sizing: border-box;
    background: var(--field);
    color: var(--text);
    border: 1px solid var(--line);
    padding: 6px;
    font-size: 11px;
  }
  .copy-fallback label {
    display: block;
    margin-bottom: 5px;
  }
  .copy-fallback button {
    padding: 6px 0;
    color: var(--accent);
  }
  .sr-only {
    position: absolute;
    width: 1px;
    height: 1px;
    padding: 0;
    overflow: hidden;
    clip: rect(0, 0, 0, 0);
    white-space: nowrap;
    border: 0;
  }

  .quick-form {
    padding: 16px 12px;
    overflow: auto;
    display: flex;
    flex-direction: column;
    gap: 12px;
  }
  .section-label {
    font-size: 11px;
    letter-spacing: 1.4px;
    font-weight: 600;
    color: #c1c2b9;
    margin-bottom: 1px;
  }
  .quick-form label {
    display: flex;
    flex-direction: column;
    gap: 8px;
    font-size: 11px;
    letter-spacing: 1px;
    color: #92958b;
  }
  .quick-form input,
  .fixed-value {
    height: 32px;
    border: 1px solid var(--line);
    background: var(--field);
    padding: 0 10px;
    color: var(--text);
    width: 100%;
    min-width: 0;
    font-size: 11px;
    letter-spacing: 0;
    border-radius: 0;
    box-sizing: border-box;
  }
  .quick-form input::placeholder {
    color: #73766a;
  }
  .quick-protocol {
    display: grid;
    grid-template-columns: 1fr 76px;
    gap: 10px;
  }
  .fixed-value {
    display: flex;
    align-items: center;
    gap: 8px;
  }
  .quick-rule {
    border-top: 1px solid var(--line);
    margin: 5px 0;
  }
  .auth-hint {
    color: #85887e;
    line-height: 1.6;
    font-size: 11px;
    margin: 0;
  }
  .connect-quick {
    width: 100%;
    min-height: 36px;
    margin-top: 7px;
  }
  .save-quick {
    color: #b2b4a9;
    font-size: 11px;
    height: 25px;
  }
  .connection-row {
    border-bottom: 1px solid var(--line);
    display: flex;
    gap: 9px;
    align-items: center;
    padding: 8px 10px 8px 12px;
    min-height: 60px;
  }
  .connection-dot {
    width: 5px;
    height: 5px;
    background: #a99b7f;
    flex-shrink: 0;
  }
  .connection-select {
    min-width: 0;
    flex: 1;
    display: flex;
    flex-direction: column;
    align-items: flex-start;
    gap: 5px;
    text-align: left;
  }
  .connection-select strong {
    font-size: 12px;
    font-weight: 600;
    max-width: 100%;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }
  .connection-select span {
    font-size: 11px;
    color: #91948a;
    max-width: 100%;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }
  .connection-select small {
    font-size: 11px;
    line-height: 1.5;
    color: #b8a88d;
  }
  .connection-select .connection-status.open {
    color: #c0ce9c;
  }
  .connection-select .connection-status.failed {
    color: #d49687;
  }
  .connection-dot.open {
    background: #a8c280;
  }
  .connection-dot.failed {
    background: #d49687;
  }
  .sidebar-empty-tip {
    font-size: 11px;
    line-height: 1.7;
    color: #a0a394;
    display: flex;
    align-items: center;
    gap: 5px;
  }
</style>
