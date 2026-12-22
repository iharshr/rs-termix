<script lang="ts">
  import { onMount } from 'svelte';
  import Terminal from './Terminal.svelte';
  let token = $state('');
  let sessions = $state<{ id: string; name: string; key: number }[]>([]),
    activeSession = $state(0),
    editing = $state<string | null>(null);
  let counter = 0;
  let split = $state(false);
  let importGeneration = 0;
  function clearImport() {
    importGeneration++;
    importBody = '';
    preview = null;
    importError = '';
  }
  let visibleSessions = $derived(
    split
      ? sessions.filter(
          (s) =>
            s.key === activeSession ||
            s.key === sessions.find((x) => x.key !== activeSession)?.key,
        )
      : sessions.filter((s) => s.key === activeSession),
  );
  if (typeof window !== 'undefined') {
    const fragment = new URLSearchParams(location.hash.slice(1));
    const incoming = fragment.get('token');
    if (incoming) {
      token = incoming;
      history.replaceState(null, '', location.pathname + location.search);
      try {
        sessionStorage.setItem('termix-token', incoming);
      } catch {}
    } else {
      try {
        token = sessionStorage.getItem('termix-token') || '';
      } catch {}
    }
  }
  function edit(h: Host) {
    editing = h.id;
    name = h.name;
    address = h.address;
    username = h.username;
    port = h.port;
    newFolder = h.folder;
    tags = h.tags.join(', ');
    pinned = h.pinned;
    selected = null;
    showForm = true;
  }
  async function remove(h: Host) {
    if (
      !confirm(
        `Delete profile “${h.name}”? This does not affect the remote host.`,
      )
    )
      return;
    try {
      const r = await fetch(`/api/hosts/${encodeURIComponent(h.id)}`, {
        method: 'DELETE',
        headers: {
          'X-Rs-Termix-Request': '1',
          ...(token ? { Authorization: `Bearer ${token}` } : {}),
        },
      });
      if (!r.ok) {
        const d = await r.json();
        throw new Error(d.error || 'Delete failed');
      }
      hosts = hosts.filter((x) => x.id !== h.id);
      selected = null;
      notice = 'Profile deleted';
    } catch (e) {
      error = e instanceof Error ? e.message : 'Delete failed';
      notice = error;
    }
  }
  function connect(h: Host) {
    if (
      !confirm(
        `Connect to ${h.username}@${h.address}:${h.port} using the server’s system OpenSSH?`,
      )
    )
      return;
    const key = ++counter;
    sessions = [...sessions, { id: h.id, name: h.name, key }];
    activeSession = key;
    selected = null;
  }
  function closeSession(key: number) {
    sessions = sessions.filter((s) => s.key !== key);
    if (activeSession === key) activeSession = sessions.at(-1)?.key || 0;
  }
  function focusDialog(node: HTMLElement) {
    const previous = document.activeElement as HTMLElement | null;
    queueMicrotask(() =>
      node.querySelector<HTMLElement>('input,button,textarea')?.focus(),
    );
    const onkey = (e: KeyboardEvent) => {
      if (e.key === 'Escape' && (!busy || importing)) {
        selected = null;
        showForm = false;
        importing = false;
        clearImport();
      }
      if (e.key === 'Tab') {
        const items = [
          ...node.querySelectorAll<HTMLElement>(
            'button:not(:disabled),input,textarea,[tabindex="0"]',
          ),
        ];
        const first = items[0],
          last = items.at(-1);
        if (e.shiftKey && document.activeElement === first) {
          e.preventDefault();
          last?.focus();
        } else if (!e.shiftKey && document.activeElement === last) {
          e.preventDefault();
          first?.focus();
        }
      }
    };
    node.addEventListener('keydown', onkey);
    return () => {
      node.removeEventListener('keydown', onkey);
      previous?.focus();
    };
  }
  type Host = {
    id: string;
    name: string;
    address: string;
    port: number;
    username: string;
    folder: string;
    tags: string[];
    pinned: boolean;
  };
  type NewHost = Omit<Host, 'id'>;
  type Preview = {
    hosts: NewHost[];
    skipped: number;
    warnings: string[];
    applied: boolean;
  };
  let hosts = $state<Host[]>([]),
    loading = $state(true),
    error = $state(''),
    search = $state(''),
    folder = $state('All hosts'),
    selected = $state<Host | null>(null);
  let showForm = $state(false),
    importing = $state(false),
    busy = $state(false),
    preview = $state<Preview | null>(null),
    importBody = '',
    importError = $state(''),
    notice = $state('');
  let aiOpen = $state(false),
    prompt = $state(''),
    aiBusy = $state(false),
    aiError = $state(''),
    messages = $state<{ role: string; text: string }[]>([]);
  let name = $state(''),
    address = $state(''),
    username = $state(''),
    port = $state(22),
    newFolder = $state(''),
    tags = $state(''),
    pinned = $state(false);
  let folders = $derived(
    [...new Set(hosts.map((h) => h.folder).filter(Boolean))].sort(),
  );
  let filtered = $derived(
    hosts
      .filter(
        (h) =>
          (folder === 'All hosts' ||
            (folder === 'Pinned' && h.pinned) ||
            h.folder === folder) &&
          [h.name, h.address, h.username, h.folder, ...h.tags]
            .join(' ')
            .toLowerCase()
            .includes(search.toLowerCase()),
      )
      .sort(
        (a, b) =>
          Number(b.pinned) - Number(a.pinned) || a.name.localeCompare(b.name),
      ),
  );
  async function request<T>(url: string, options?: RequestInit): Promise<T> {
    const r = await fetch(url, {
      ...options,
      headers: {
        ...options?.headers,
        ...(token ? { Authorization: `Bearer ${token}` } : {}),
      },
    });
    const data = await r.json();
    if (!r.ok)
      throw new Error(data.error || 'The request could not be completed.');
    return data;
  }
  async function load() {
    loading = true;
    error = '';
    try {
      hosts = await request<Host[]>('/api/hosts');
    } catch (e) {
      error = e instanceof Error ? e.message : 'Could not load profiles';
    } finally {
      loading = false;
    }
  }
  onMount(load);
  const quote = (s: string) => "'" + s.replace(/'/g, "'\\''") + "'";
  const command = (h: Host) =>
    `ssh -p ${h.port} -l ${quote(h.username)} -- ${quote(h.address)}`;
  async function copy(h: Host) {
    try {
      await navigator.clipboard.writeText(command(h));
      notice = 'SSH command copied';
    } catch {
      notice = 'Clipboard unavailable. Select and copy the command below.';
    }
  }
  async function save() {
    busy = true;
    error = '';
    try {
      const h = await request<Host>(
        editing ? `/api/hosts/${encodeURIComponent(editing)}` : '/api/hosts',
        {
          method: editing ? 'PUT' : 'POST',
          headers: { 'Content-Type': 'application/json' },
          body: JSON.stringify({
            name,
            address,
            username,
            port,
            folder: newFolder,
            tags: tags
              .split(',')
              .map((t) => t.trim())
              .filter(Boolean),
            pinned,
          }),
        },
      );
      hosts = editing
        ? hosts.map((x) => (x.id === editing ? h : x))
        : [...hosts, h];
      editing = null;
      selected = h;
      showForm = false;
      name = '';
      address = '';
      username = '';
      port = 22;
      newFolder = '';
      tags = '';
      pinned = false;
      notice = 'Profile saved';
    } catch (e) {
      error = e instanceof Error ? e.message : 'Could not create profile';
    } finally {
      busy = false;
    }
  }
  async function readImport(file?: File) {
    if (busy) return;
    clearImport();
    if (!file) return;
    const generation = importGeneration;
    if (file.size > 16 * 1024 * 1024) {
      importError = 'Choose a JSON export no larger than 16 MiB.';
      return;
    }
    busy = true;
    try {
      const body = await file.text();
      const result = await request<Preview>('/api/import/termix?apply=false', {
        method: 'POST',
        headers: { 'Content-Type': 'application/json' },
        body,
      });
      if (generation === importGeneration) {
        importBody = body;
        preview = result;
      }
    } catch (e) {
      if (generation === importGeneration) {
        importError =
          e instanceof Error ? e.message : 'Could not read this export';
        importBody = '';
      }
    } finally {
      busy = false;
    }
  }
  async function applyImport() {
    const body = importBody;
    importBody = '';
    preview = null;
    busy = true;
    importError = '';
    try {
      const result = await request<Preview>('/api/import/termix?apply=true', {
        method: 'POST',
        headers: { 'Content-Type': 'application/json' },
        body,
      });
      if (!result.applied)
        throw new Error(
          'The import was not applied. Please review the export and try again.',
        );
      importing = false;
      clearImport();
      await load();
      notice = 'Import complete';
    } catch (e) {
      importError = e instanceof Error ? e.message : 'Import failed';
    } finally {
      busy = false;
    }
  }
  async function ask() {
    if (!prompt.trim() || aiBusy) return;
    const message = prompt.trim();
    messages = [...messages, { role: 'You', text: message }];
    prompt = '';
    aiBusy = true;
    aiError = '';
    try {
      const r = await request<{ reply: string }>('/api/ai', {
        method: 'POST',
        headers: { 'Content-Type': 'application/json' },
        body: JSON.stringify({ message }),
      });
      messages = [...messages, { role: 'Assistant', text: r.reply }];
    } catch (e) {
      aiError = e instanceof Error ? e.message : 'Assistant unavailable';
    } finally {
      aiBusy = false;
    }
  }
</script>

<svelte:head>
  <meta
    name="description"
    content="A considered workspace for your SSH connection profiles."
  />
</svelte:head>
<div class="workspace">
  <aside class="sidebar">
    <div class="brand" aria-label="rs-termix">
      <span class="brand-mark" aria-hidden="true">&gt;_</span>rs-termix
    </div>
    <div class="workspace-label">PERSONAL WORKSPACE</div>
    <nav aria-label="Host filters">
      <button
        class={{ active: folder === 'All hosts' }}
        onclick={() => (folder = 'All hosts')}
      >
        <span>▦</span> All hosts <small>{hosts.length}</small>
      </button>
      <button
        class={{ active: folder === 'Pinned' }}
        onclick={() => (folder = 'Pinned')}
      >
        <span>☆</span> Pinned
        <small>{hosts.filter((h) => h.pinned).length}</small>
      </button>
      <div class="nav-label">FOLDERS</div>
      {#each folders as f}<button
          class={{ active: folder === f }}
          onclick={() => (folder = f)}
        >
          <span>▱</span>{f}<small>
            {hosts.filter((h) => h.folder === f).length}
          </small>
        </button>{/each}
      {#if !folders.length}<p class="quiet folders-empty">
          Folders appear when you add a profile.
        </p>{/if}
    </nav>
    <div class="sidebar-bottom">
      <span class="local-dot"></span>
      <div>Local workspace<small>Your connections, organized.</small></div>
    </div>
  </aside>
  <main>
    <header>
      <span class="breadcrumb">
        Workspace <span>/</span> <strong>Connections</strong>
      </span><button
        class="assistant-toggle"
        onclick={() => (aiOpen = !aiOpen)}
        aria-expanded={aiOpen}
      >
        ✧ <span>Ask assistant</span>
      </button>
    </header>
    <section class="page-heading">
      <div class="eyebrow">CONNECTION PROFILES</div>
      <div class="title-row">
        <div>
          <h1>{folder}</h1>
          <p>Manage SSH profiles and open terminal sessions.</p>
        </div>
        <div class="actions">
          <button
            class="secondary"
            onclick={() => {
              clearImport();
              importing = true;
            }}
          >
            ↓ Import
          </button><button
            class="primary"
            onclick={() => {
              editing = null;
              name = '';
              address = '';
              username = '';
              port = 22;
              newFolder = '';
              tags = '';
              pinned = false;
              showForm = true;
              error = '';
            }}
          >
            + New host
          </button>
        </div>
      </div>
    </section>
    <div class="toolbar">
      <label class="search">
        <span>⌕</span><input
          aria-label="Search hosts, addresses, folders or tags"
          bind:value={search}
          placeholder="Search hosts, addresses, tags…"
        />
      </label><span class="result-count">
        {filtered.length}
        {filtered.length === 1 ? 'connection' : 'connections'}
      </span>
    </div>
    {#if notice}<div class="notice" role="status">
        {notice}<button
          aria-label="Dismiss notification"
          onclick={() => (notice = '')}
        >
          ×
        </button>
      </div>{/if}
    {#if error && !showForm}<div class="error" role="alert">
        {error} <button onclick={load}>Try again</button>
      </div>{/if}
    {#if loading}<div class="empty">
        <span class="empty-symbol">◌</span>
        <h2>Loading your workspace</h2>
        <p>Retrieving connection profiles…</p>
      </div>
    {:else if !filtered.length}<div class="empty">
        <div class="empty-art"><span>⌘</span><i></i><b>_</b></div>
        <div class="eyebrow">GET STARTED</div>
        <h2>
          {search
            ? 'No matching connections'
            : folder === 'All hosts'
              ? 'Your next connection starts here'
              : 'Nothing here yet'}
        </h2>
        <p>
          {search
            ? 'Try a hostname, address, folder or tag.'
            : 'Create a host profile or bring your connections over from Termix.'}
        </p>
        {#if search}<button class="secondary" onclick={() => (search = '')}>
            Clear search
          </button>{:else}<button
            class="primary"
            onclick={() => {
              editing = null;
              name = '';
              address = '';
              username = '';
              port = 22;
              newFolder = '';
              tags = '';
              pinned = false;
              showForm = true;
            }}
          >
            + Create a host
          </button>{/if}
      </div>
    {:else}<div class="host-list">
        <div class="list-heading">
          <span>HOST / ADDRESS</span><span>ORGANIZATION</span><span>
            CONNECTION
          </span><span></span>
        </div>
        {#each filtered as host}<button
            class="host-row"
            onclick={() => (selected = host)}
          >
            <div class="host-identity">
              <span class="host-icon">⌘</span>
              <div>
                <strong>
                  {host.name}
                  {#if host.pinned}<span class="pin" aria-label="Pinned">
                      ✦
                    </span>{/if}
                </strong><small>{host.address}</small>
              </div>
            </div>
            <div class="host-organization">
              <span>{host.folder || 'Unfiled'}</span>
              <div class="tags">
                {#each host.tags as tag}<span>{tag}</span>{/each}
              </div>
            </div>
            <div class="host-connection">
              <span>{host.username}</span><small>Port {host.port}</small>
            </div>
            <span class="row-arrow">↗</span>
          </button>{/each}
      </div>{/if}
    {#if sessions.length}<section
        class="terminal-workspace"
        aria-label="SSH sessions"
      >
        <button
          class="secondary"
          disabled={sessions.length < 2}
          onclick={() => (split = !split)}
        >
          {split ? 'Single pane' : 'Split two sessions'}
        </button>
        <div class="session-tabs">
          {#each sessions as s}<div
              class={{ current: activeSession === s.key }}
            >
              <button onclick={() => (activeSession = s.key)}>
                {s.name}
              </button><button
                aria-label={`Close ${s.name} session`}
                onclick={() => closeSession(s.key)}
              >
                ×
              </button>
            </div>{/each}
        </div>
        <div class={['terminal-panes', { split }]}>
          {#each sessions as s (s.key)}<div
              class={{
                hidden: !visibleSessions.some((v) => v.key === s.key),
                'terminal-pane': true,
              }}
            >
              <Terminal
                hostId={s.id}
                {token}
                visible={visibleSessions.some((v) => v.key === s.key)}
              />
            </div>{/each}
        </div>
      </section>{/if}
    <footer>
      <span>Profiles stored locally</span><span>
        SSH profile workspace <b>↗</b>
      </span>
    </footer>
  </main>
</div>

{#if selected}<div
    class="overlay"
    role="presentation"
    onclick={(e) => {
      if (e.target === e.currentTarget) selected = null;
    }}
  >
    <div
      {@attach focusDialog}
      class="dialog"
      role="dialog"
      aria-modal="true"
      aria-labelledby="details-title"
      tabindex="-1"
    >
      <button
        class="close"
        onclick={() => (selected = null)}
        aria-label="Close host details"
      >
        ×
      </button>
      <div class="eyebrow">CONNECTION PROFILE</div>
      <h2 id="details-title">{selected.name}</h2>
      <p class="dialog-subtitle">
        Ready when you are. Copy the command into your terminal.
      </p>
      <dl>
        <div>
          <dt>Address</dt>
          <dd>{selected.address}</dd>
        </div>
        <div>
          <dt>Username</dt>
          <dd>{selected.username}</dd>
        </div>
        <div>
          <dt>Port</dt>
          <dd>{selected.port}</dd>
        </div>
        <div>
          <dt>Folder</dt>
          <dd>{selected.folder || 'Unfiled'}</dd>
        </div>
      </dl>
      <div class="tags">
        {#each selected.tags as tag}<span>{tag}</span>{/each}
      </div>
      <div class="detail-actions">
        <button class="primary" onclick={() => selected && connect(selected)}>
          Connect ↗
        </button><button
          class="secondary"
          onclick={() => selected && edit(selected)}
        >
          Edit
        </button><button
          class="secondary"
          onclick={() => selected && remove(selected)}
        >
          Delete
        </button>
      </div>
      <label class="command-label" for="ssh-command">
        SSH COMMAND
      </label><textarea
        id="ssh-command"
        class="command"
        readonly
        value={command(selected)}></textarea><button
        class="primary full"
        onclick={() => selected && copy(selected)}
      >
        Copy SSH command ↗
      </button>
      <p class="quiet">
        Copy to your terminal, or connect using the server’s opt-in SSH service.
        Credentials are not included in copied commands.
      </p>
      {#if notice}<p role="status">{notice}</p>{/if}
    </div>
  </div>{/if}
{#if showForm}<div class="overlay">
    <div
      {@attach focusDialog}
      class="dialog"
      role="dialog"
      aria-modal="true"
      aria-labelledby="new-title"
      tabindex="-1"
    >
      <button
        class="close"
        onclick={() => (showForm = false)}
        aria-label="Close new host"
      >
        ×
      </button>
      <div class="eyebrow">CONNECTION DETAILS</div>
      <h2 id="new-title">{editing ? 'Edit host' : 'New host'}</h2>
      <p class="dialog-subtitle">The essentials for your next SSH session.</p>
      <form
        onsubmit={(e) => {
          e.preventDefault();
          save();
        }}
      >
        <label>
          Profile name<input
            bind:value={name}
            required
            maxlength="160"
            placeholder="Production server"
          />
        </label>
        <div class="form-grid">
          <label>
            Address<input
              bind:value={address}
              required
              placeholder="server.example.com"
            />
          </label><label>
            Port<input
              type="number"
              bind:value={port}
              required
              min="1"
              max="65535"
            />
          </label>
        </div>
        <label>
          Username<input bind:value={username} required placeholder="deploy" />
        </label><label>
          Folder <span class="optional">optional</span><input
            bind:value={newFolder}
            placeholder="Production"
            list="folders"
          />
        </label><datalist id="folders">
          {#each folders as f}<option value={f}></option>{/each}
        </datalist><label>
          Tags <span class="optional">comma separated</span><input
            bind:value={tags}
            placeholder="web, europe"
          />
        </label><label class="checkbox">
          <input type="checkbox" bind:checked={pinned} /> Pin this connection
        </label>{#if error}<p class="error" role="alert">{error}</p>{/if}<button
          class="primary full"
          disabled={busy}
        >
          {busy ? 'Saving…' : editing ? 'Save changes ↗' : 'Create host ↗'}
        </button>
      </form>
    </div>
  </div>{/if}
{#if importing}<div class="overlay">
    <div
      {@attach focusDialog}
      class="dialog import-dialog"
      role="dialog"
      aria-modal="true"
      aria-labelledby="import-title"
      tabindex="-1"
    >
      <button
        class="close"
        disabled={busy}
        onclick={() => {
          importing = false;
          clearImport();
        }}
        aria-label="Close import"
      >
        ×
      </button>
      <div class="eyebrow">TERMIX EXPORT</div>
      <h2 id="import-title">Import from Termix</h2>
      <p class="dialog-subtitle">
        Review host profiles before adding them to your workspace. Credentials
        are never shown.
      </p>
      <label
        class="drop-zone"
        ondragover={(e) => e.preventDefault()}
        ondrop={(e) => {
          e.preventDefault();
          readImport(e.dataTransfer?.files[0]);
        }}
      >
        <span>↓</span><strong>Drop a Termix JSON export here</strong><small>
          or choose a file · up to 16 MiB
        </small><input
          aria-label="Choose Termix JSON export"
          type="file"
          accept=".json,application/json"
          disabled={busy}
          onchange={(e) => readImport(e.currentTarget.files?.[0])}
        />
      </label>{#if busy}<p role="status">
          Processing import…
        </p>{/if}{#if importError}<p class="error" role="alert">
          {importError}
        </p>{/if}{#if preview}<div class="preview-summary">
          <strong>
            {preview.hosts.length}
            {preview.hosts.length === 1 ? 'profile' : 'profiles'} ready
          </strong><span>
            {preview.skipped} skipped
          </span>
        </div>
        {#each preview.warnings as warning}<p class="warning">
            {warning}
          </p>{/each}
        <div class="preview-list">
          {#each preview.hosts as h}<div>
              <strong>{h.name}</strong><small>
                {h.username}@{h.address}:{h.port}
              </small>
            </div>{/each}
        </div>
        <button
          class="primary full"
          disabled={busy || !preview.hosts.length}
          onclick={applyImport}
        >
          Import {preview.hosts.length}
          {preview.hosts.length === 1 ? 'profile' : 'profiles'} ↗
        </button>{/if}
    </div>
  </div>{/if}
{#if aiOpen}<aside class="ai-panel" aria-label="AI assistant">
    <div class="ai-header">
      <span>✧ &nbsp; Workspace assistant</span><button
        class="close"
        onclick={() => (aiOpen = false)}
        aria-label="Close assistant"
      >
        ×
      </button>
    </div>
    <div class="ai-content">
      <div class="eyebrow">SSH HELP</div>
      <h2>SSH assistant</h2>
      <p class="quiet">
        Ask about SSH commands or connection setup. Only the prompt you type is
        sent. The assistant cannot see your profiles, access hosts, or run
        commands.
      </p>
      <p class="warning">
        Avoid sharing passwords, private keys, or other secrets. Check
        suggestions before running them.
      </p>
      {#each messages as m}<div class="message">
          <small>{m.role}</small>
          <p>{m.text}</p>
        </div>{/each}{#if aiBusy}<p role="status">
          Thinking…
        </p>{/if}{#if aiError}<div class="error" role="alert">
          {aiError}
        </div>{/if}
    </div>
    <form
      class="ai-compose"
      onsubmit={(e) => {
        e.preventDefault();
        ask();
      }}
    >
      <textarea
        aria-label="Your question for the assistant"
        bind:value={prompt}
        placeholder="How do SSH aliases work?"
        required
        maxlength="8000"></textarea><button
        class="primary"
        disabled={aiBusy || !prompt.trim()}
      >
        Send prompt ↗
      </button>
    </form>
  </aside>{/if}
