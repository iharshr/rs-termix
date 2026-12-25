<script lang="ts">
  import { onDestroy, untrack } from 'svelte';
  import {
    ArrowUp,
    Bookmark,
    BookmarkCheck,
    ChevronRight,
    Code,
    CloudUpload,
    CopyPlus,
    Download,
    File as FileIcon,
    Folder,
    FolderOpen,
    FolderPlus,
    RefreshCw,
    Search,
    Terminal,
    Unplug,
    X,
  } from '@lucide/svelte';
  import type { Host } from './types';
  import { sshCause, type SshCause } from './ssh';
  import SshActions from './SshActions.svelte';
  let {
    host,
    hosts,
    refresh = 0,
    enabled,
    request,
    onterminal,
    onscripts,
    startingFolder,
  }: {
    host: Host;
    hosts: Host[];
    refresh?: number;
    enabled: boolean;
    onterminal: (host: Host, directory: string) => void;
    onscripts: (host: Host, directory: string) => void;
    startingFolder?: string;
    request: <T>(url: string, options?: RequestInit) => Promise<T>;
  } = $props();
  type Entry = { name: string; directory: boolean; size: number };
  type Item = { path: string; file?: File };
  // What can be done about the message in `error`.
  let cause = $state<
    (SshCause & { message: string; again?: () => void }) | null
  >(null);
  let protocol = $state<'sftp' | 'ftp'>('sftp'),
    password = $state(''),
    reviewed = $state(false),
    path = $state('.'),
    location = $state(untrack(() => startingFolder ?? '.')),
    folder = $state(''),
    busy = $state(false),
    error = $state(''),
    progress = $state(''),
    entries = $state<Entry[]>([]),
    queue = $state<Item[]>([]),
    collision = $state(false),
    bookmarks = $state<string[]>([]),
    bookmarkBusy = $state(false),
    browsed = $state(false),
    savedCopies = $state<string[]>([]),
    uploadTarget = $state<string | null>(null),
    filter = $state(''),
    page = $state(0);
  // Staged files can follow navigation until the user approves a destination.
  // A conflict or error must never redirect part of an active batch.
  const locked = $derived(busy || uploadTarget !== null);
  const pageSize = 50;
  const filtered = $derived(
    filter
      ? entries.filter((e) =>
          e.name.toLowerCase().includes(filter.toLowerCase()),
        )
      : entries,
  );
  const visible = $derived(
    filtered.slice(page * pageSize, (page + 1) * pageSize),
  );
  const breadcrumbs = $derived.by(() => {
    const parts = path.startsWith('/') ? [{ label: '/', target: '/' }] : [];
    for (const match of path.matchAll(/[^/]+/g)) {
      parts.push({
        label: match[0] === '.' && match.index === 0 ? 'Home' : match[0],
        target: path.slice(0, match.index + match[0].length),
      });
    }
    return parts;
  });
  function clearQueue() {
    uploadTarget = null;
    queue = [];
    collision = false;
    progress = '';
  }
  function skip() {
    if (busy || !collision) return;
    queue = queue.slice(1);
    collision = false;
    if (queue.length) void upload();
    else {
      clearQueue();
      progress = 'File skipped';
      void browse(path);
    }
  }
  $effect(() => {
    refresh;
    if (valid && enabled) untrack(() => void bookmark('list'));
  });
  async function bookmark(action: 'list' | 'save' | 'remove', target?: string) {
    if (!valid || !enabled || bookmarkBusy) return;
    const g = generation;
    bookmarkBusy = true;
    try {
      const result = await request<{ paths: string[] }>('/api/bookmarks', {
        method: 'POST',
        body: JSON.stringify({
          host_id: host.id,
          address: host.address,
          port: host.port,
          username: host.username,
          action,
          ...(target === undefined ? {} : { path: target }),
        }),
      });
      if (live(g)) bookmarks = result.paths;
    } catch (e) {
      if (live(g)) fail(e);
    } finally {
      bookmarkBusy = false;
    }
  }
  let generation = 0,
    dead = false;
  const valid = $derived(
    hosts.some(
      (h) =>
        h.id === host.id &&
        h.address === host.address &&
        h.port === host.port &&
        h.username === host.username,
    ),
  );
  $effect(() => {
    if (!valid) reset();
  });
  onDestroy(() => {
    dead = true;
    reset();
  });
  function reset() {
    generation++;
    password = '';
    reviewed = false;
    path = '.';
    location = '.';
    folder = '';
    error = '';
    filter = '';
    page = 0;
    browsed = false;
    savedCopies = [];
    clearQueue();
    entries = [];
    busy = false;
  }
  function live(g: number) {
    return !dead && valid && g === generation;
  }
  function safe(s: string) {
    return !!s && s !== '.' && s !== '..' && !/[\/\\\x00-\x1f]/.test(s);
  }
  function join(a: string, b: string) {
    return a.replace(/\/$/, '') + '/' + b;
  }
  // `again` must only read: a change may already have reached the server.
  function fail(e: unknown, again?: () => void) {
    error = e instanceof Error ? e.message : 'File operation failed';
    cause = { ...sshCause(e), message: error, again };
  }
  function status(e: unknown) {
    return (e as { status?: number }).status;
  }
  async function call<T>(
    action: string,
    target: string,
    extra: Record<string, unknown> = {},
  ) {
    if (!valid || !enabled || !reviewed || dead)
      throw new Error('Review the current saved target first.');
    return request<T>('/api/files', {
      method: 'POST',
      body: JSON.stringify({
        host_id: host.id,
        address: host.address,
        port: host.port,
        username: host.username,
        protocol,
        ...(protocol === 'ftp' ? { password } : {}),
        action,
        path: target,
        ...extra,
      }),
    });
  }
  async function browse(target: string) {
    if (locked) return;
    const g = generation;
    busy = true;
    error = '';
    try {
      const r = await call<{ entries: Entry[] }>('list', target);
      if (live(g)) {
        entries = r.entries
          .filter((e) => safe(e.name))
          .sort(
            (a, b) =>
              Number(b.directory) - Number(a.directory) ||
              a.name.localeCompare(b.name),
          );
        if (target !== path) {
          savedCopies = [];
          progress = '';
          filter = '';
          folder = '';
        }
        page = 0;
        browsed = true;
        path = target;
        location = target;
        collision = false;
      }
    } catch (e) {
      if (live(g)) {
        if (browsed) location = path;
        fail(e, () => void browse(target));
      }
    } finally {
      if (live(g)) busy = false;
    }
  }
  function stage(files: File[]) {
    if (locked || !files.length) return;
    error = '';
    try {
      if (files.length > 10000)
        throw new Error('Select at most 10,000 entries');
      queue = files.map((file) => {
        const relative = file.webkitRelativePath || file.name;
        if (relative.split('/').some((s) => !safe(s)))
          throw new Error('Invalid relative path');
        if (file.size > 8388608)
          throw new Error(`${file.name}: exceeds 8 MiB limit`);
        return { path: relative, file };
      });
      collision = false;
      savedCopies = [];
      progress = '';
    } catch (e) {
      queue = [];
      fail(e);
    }
  }
  async function drop(e: DragEvent) {
    e.preventDefault();
    if (locked) return;
    const g = generation;
    const roots = Array.from(e.dataTransfer?.items || [])
      .map((i) => i.webkitGetAsEntry?.())
      .filter(Boolean);
    if (!roots.length) {
      stage(Array.from(e.dataTransfer?.files || []));
      return;
    }
    busy = true;
    error = '';
    const next: Item[] = [];
    async function walk(entry: any, prefix = ''): Promise<void> {
      if (!safe(entry.name)) throw new Error('Invalid dropped path');
      const relative = prefix + entry.name;
      if (entry.isFile) {
        const file: File = await new Promise((resolve, reject) =>
          entry.file(resolve, reject),
        );
        if (file.size > 8388608)
          throw new Error(`${file.name}: exceeds 8 MiB limit`);
        next.push({ path: relative, file });
      } else {
        next.push({ path: relative });
        const reader = entry.createReader();
        for (;;) {
          const batch: any[] = await new Promise((resolve, reject) =>
            reader.readEntries(resolve, reject),
          );
          if (!batch.length) break;
          for (const child of batch) await walk(child, relative + '/');
        }
      }
      if (next.length > 10000) throw new Error('Select at most 10,000 entries');
    }
    try {
      for (const root of roots) await walk(root);
      if (live(g)) {
        queue = next;
        collision = false;
        savedCopies = [];
        progress = '';
      }
    } catch (e) {
      if (live(g)) fail(e);
    } finally {
      if (live(g)) busy = false;
    }
  }
  async function mkdir() {
    if (locked || !browsed) return;
    if (!safe(folder)) {
      error = 'Enter a single folder name';
      return;
    }
    const g = generation;
    busy = true;
    error = '';
    try {
      await call('mkdir', join(path, folder));
      if (live(g)) folder = '';
    } catch (e) {
      if (live(g)) fail(e);
    } finally {
      if (live(g)) busy = false;
    }
    if (live(g) && !error) await browse(path);
  }
  async function upload(choice: 'create' | 'replace' | 'copy' = 'create') {
    if (busy || !queue.length || !browsed) return;
    if (choice !== 'create' && !collision) return;
    if (choice === 'copy' && protocol !== 'sftp') return;
    uploadTarget ??= path;
    const destination = uploadTarget;
    const g = generation;
    busy = true;
    error = '';
    collision = false;
    const dirs = new Set<string>();
    try {
      while (queue.length && live(g)) {
        const item = queue[0];
        progress = `Uploading ${item.path} · ${queue.length} remaining`;
        let parent = destination;
        const parts = item.path.split('/');
        parts.pop();
        for (const part of parts) {
          parent = join(parent, part);
          if (!dirs.has(parent)) {
            try {
              await call('mkdir', parent);
            } catch (e) {
              if (status(e) !== 409) throw e;
            }
            dirs.add(parent);
          }
          if (!live(g)) return;
        }
        try {
          if (item.file) {
            const bytes = new Uint8Array(await item.file.arrayBuffer());
            if (!live(g)) return;
            let raw = '';
            for (let i = 0; i < bytes.length; i += 32768)
              raw += String.fromCharCode(...bytes.subarray(i, i + 32768));
            const result = await call<{ saved_path?: string }>(
              choice === 'copy' ? 'upload_copy' : 'upload',
              join(destination, item.path),
              {
                data: btoa(raw),
                replace: choice === 'replace',
              },
            );
            if (live(g) && result.saved_path)
              savedCopies = [...savedCopies, result.saved_path];
          } else {
            try {
              await call('mkdir', join(destination, item.path));
            } catch (e) {
              if (status(e) !== 409) throw e;
            }
          }
        } catch (e) {
          if (live(g) && status(e) === 409) {
            collision = true;
            progress = '';
            return;
          }
          throw e;
        }
        if (!live(g)) return;
        queue = queue.slice(1);
        choice = 'create';
      }
      if (live(g)) {
        uploadTarget = null;
        progress = 'Refreshing folder…';
      }
    } catch (e) {
      if (live(g)) {
        progress =
          'Upload paused. Check the destination for partial files before retrying.';
        fail(e);
      }
    } finally {
      if (live(g)) busy = false;
    }
    if (live(g) && !queue.length) {
      await browse(destination);
      if (live(g)) progress = 'Upload complete';
    }
  }
  async function download(entry: Entry) {
    const g = generation;
    busy = true;
    error = '';
    try {
      const r = await call<{ data: string }>(
        'download',
        join(path, entry.name),
      );
      if (!live(g)) return;
      const bytes = Uint8Array.from(atob(r.data), (c) => c.charCodeAt(0));
      const url = URL.createObjectURL(new Blob([bytes]));
      const a = document.createElement('a');
      a.href = url;
      a.download = entry.name;
      a.click();
      setTimeout(() => URL.revokeObjectURL(url), 1000);
    } catch (e) {
      if (live(g)) fail(e, () => void download(entry));
    } finally {
      if (live(g)) busy = false;
    }
  }
</script>

<section class="file-manager" aria-label={`Files for ${host.name}`}>
  <header class="heading">
    <FolderOpen />
    <div class="identity">
      <h1>Files · {host.name}</h1>
      <p>{host.username}@{host.address}:{host.port}</p>
    </div>
    {#if reviewed && valid}
      <strong class="protocol">{protocol.toUpperCase()}</strong>
      <button disabled={locked} onclick={reset}><Unplug />Disconnect</button>
    {/if}
  </header>
  {#if valid && enabled && protocol === 'sftp'}
    <details class="bookmarks" open>
      <summary>Saved folders <span>{bookmarks.length}</span></summary>
      {#if !bookmarks.length}
        <p class="muted">
          Save a folder while browsing to open it here next time.
        </p>
      {/if}
      {#each bookmarks as saved (saved)}
        <div class="bookmark-row">
          <code title={saved}><Bookmark />{saved}</code>
          <button
            disabled={locked}
            title={`Browse ${saved}`}
            onclick={() => {
              location = saved;
              if (reviewed) void browse(saved);
            }}
          >
            <Folder />Files
          </button>
          <button
            disabled={busy}
            title={`Start SSH in ${saved}`}
            onclick={() => onterminal(host, saved)}
          >
            <Terminal />Terminal
          </button>
          <button
            class="icon"
            title="Remove bookmark"
            aria-label={`Remove saved folder ${saved}`}
            disabled={bookmarkBusy}
            onclick={() => bookmark('remove', saved)}
          >
            <X />
          </button>
        </div>
      {/each}
    </details>
  {/if}
  {#if !valid}
    <p role="alert">
      This profile changed or was removed. Reopen Files from the current saved
      profile.
    </p>
  {:else if !enabled}
    <p role="alert">Restart with --enable-terminal to use files.</p>
  {:else if !reviewed}
    <form
      class="connection"
      onsubmit={(e) => {
        e.preventDefault();
        reviewed = true;
        void browse(protocol === 'sftp' ? location : '.');
      }}
    >
      <h2>Review file connection</h2>
      {#if protocol === 'sftp'}
        <p class="muted">
          SFTP signs in like the terminal, with this host’s saved sign-in, and
          shows an unknown server key for you to decide. A host set to system
          OpenSSH needs a trusted key and a sign-in without a prompt.
        </p>
      {:else}
        <p role="alert">
          FTP sends passwords and files in plaintext. The password stays in
          memory for this connection.
        </p>
      {/if}
      <div class="form-row">
        <label>
          Protocol
          <select
            bind:value={protocol}
            onchange={() => {
              password = '';
              location = '.';
              error = '';
            }}
          >
            <option value="sftp">SFTP (SSH)</option>
            <option value="ftp">FTP (plaintext)</option>
          </select>
        </label>
        {#if protocol === 'sftp'}
          <label class="grow">
            Starting folder <input required bind:value={location} />
          </label>
        {:else}
          <label class="grow">
            FTP password <input
              type="password"
              autocomplete="off"
              bind:value={password}
            />
          </label>
        {/if}
        <button class="primary"><FolderOpen />Connect and browse</button>
      </div>
    </form>
  {:else}
    <form
      class="form-row location"
      onsubmit={(e) => {
        e.preventDefault();
        void browse(location);
      }}
    >
      <button
        type="button"
        title="Parent folder"
        disabled={locked || !browsed}
        onclick={() => browse(join(path, '..'))}
      >
        <ArrowUp />Up
      </button>
      <input
        class="grow"
        required
        aria-label="Remote folder"
        placeholder="Remote folder"
        bind:value={location}
        disabled={locked}
      />
      <button class="primary" disabled={locked}>Go</button>
      <button
        type="button"
        title="Refresh"
        aria-label="Refresh"
        class="icon"
        disabled={locked}
        onclick={() => browse(browsed ? path : location)}
      >
        <RefreshCw />
      </button>
    </form>
    <div class="file-toolbar">
      {#if browsed}
        <nav
          class="breadcrumbs"
          aria-label="Remote folder breadcrumbs"
          title={`Current folder: ${path}`}
        >
          {#each breadcrumbs as part, i}
            {#if i}<ChevronRight />{/if}
            <button
              disabled={locked}
              aria-current={i === breadcrumbs.length - 1
                ? 'location'
                : undefined}
              title={part.target}
              onclick={() => browse(part.target)}
            >
              {part.label}
            </button>
          {/each}
        </nav>
      {:else}
        <span class="muted grow">
          {busy ? 'Opening folder…' : 'Browse a folder to get started.'}
        </span>
      {/if}
      {#if protocol === 'sftp'}
        <button
          disabled={busy ||
            !browsed ||
            bookmarkBusy ||
            bookmarks.includes(path)}
          onclick={() => bookmark('save', path)}
        >
          {#if bookmarks.includes(path)}<BookmarkCheck />Folder saved{:else}<Bookmark
            />Save folder{/if}
        </button>
        <button
          disabled={busy || !browsed}
          onclick={() => onterminal(host, path)}
        >
          <Terminal />Open terminal here
        </button>
        <button
          disabled={locked || !browsed}
          title="Open saved scripts for this host. New scripts start in this folder."
          onclick={() => onscripts(host, path)}
        >
          <Code />Open scripts
        </button>
      {/if}
    </div>
    {#if error}<p role="alert">{error}</p>{/if}
    {#if error && cause?.message === error}
      <!-- Signing in by listing is safe; a paused upload keeps its own button. -->
      <SshActions
        code={cause.code}
        hostKey={cause.hostKey}
        disabled={busy}
        onsignin={uploadTarget === null
          ? (cause.again ?? (() => void browse(browsed ? path : location)))
          : undefined}
        onretry={cause.again}
      />
    {/if}
    <div
      class="file-drop"
      role="region"
      aria-label="Upload files and folders"
      ondragover={(e) => e.preventDefault()}
      ondrop={drop}
    >
      <CloudUpload />
      <div class="grow">
        <h2>Drop files or folders</h2>
        <p class="muted">Review before uploading · 8 MiB per file</p>
      </div>
      <label class="picker">
        Choose files<input
          type="file"
          multiple
          disabled={locked}
          onchange={(e) => {
            stage(Array.from(e.currentTarget.files || []));
            e.currentTarget.value = '';
          }}
        />
      </label>
      <label class="picker">
        Choose folder<input
          type="file"
          multiple
          webkitdirectory
          disabled={locked}
          onchange={(e) => {
            stage(Array.from(e.currentTarget.files || []));
            e.currentTarget.value = '';
          }}
        />
      </label>
    </div>
    {#if queue.length}
      <div class="review">
        <h2>Review upload to {uploadTarget ?? path}</h2>
        <p class="muted">
          {protocol.toUpperCase()} · {host.username}@{host.address}:{host.port}
        </p>
        <ul>
          {#each queue.slice(0, 100) as item}<li>
              {item.path}
              {item.file ? `(${item.file.size} bytes)` : '(folder)'}
            </li>{/each}
        </ul>
        {#if queue.length > 100}<p>Showing the first 100 entries.</p>{/if}
        {#if collision}
          <p role="alert">
            {protocol === 'ftp'
              ? `FTP requires permission to create or replace ${queue[0].path}.`
              : `${queue[0].path} already exists.`}
          </p>
        {/if}
        <div class="actions">
          {#if collision}
            {#if protocol === 'sftp' && queue[0].file}
              <button
                class="primary"
                disabled={busy}
                onclick={() => upload('copy')}
              >
                <CopyPlus />Keep both
              </button>
            {/if}
            <button disabled={busy} onclick={skip}>Skip file</button>
            <button
              class="replace"
              disabled={busy}
              onclick={() => upload('replace')}
            >
              {protocol === 'ftp' ? 'Create or replace file' : 'Replace file'}
            </button>
          {:else}
            <button
              class="primary"
              disabled={busy || !browsed}
              onclick={() => upload()}
            >
              Upload {queue.length}
              {queue.length === 1 ? 'entry' : 'entries'}
            </button>
          {/if}
          <button disabled={busy} onclick={clearQueue}>Cancel queue</button>
        </div>
      </div>
    {/if}
    {#if busy || progress}<p role="status">{progress || 'Working…'}</p>{/if}
    {#each savedCopies as saved}<p role="status">Saved copy: {saved}</p>{/each}
    {#if browsed}
      <div class="listing-tools">
        <label class="search grow">
          <Search /><input
            type="search"
            placeholder="Filter this folder"
            aria-label="Filter this folder"
            bind:value={filter}
            oninput={() => (page = 0)}
          />
        </label>
        <form
          class="form-row"
          onsubmit={(e) => {
            e.preventDefault();
            void mkdir();
          }}
        >
          <input
            class="grow"
            aria-label="New folder"
            placeholder="New folder"
            bind:value={folder}
            disabled={locked}
          />
          <button disabled={locked || !folder}>
            <FolderPlus />Create folder
          </button>
        </form>
      </div>
      {#if filtered.length > pageSize}
        <nav aria-label="Folder pages" class="pages">
          <button disabled={!page} onclick={() => page--}>Previous</button>
          <span>
            {page * pageSize + 1}–{page * pageSize + visible.length} of {filtered.length}
          </span>
          <button
            disabled={(page + 1) * pageSize >= filtered.length}
            onclick={() => page++}
          >
            Next
          </button>
        </nav>
      {/if}
      <table>
        <thead><tr><th>Name</th><th>Size</th><th>Action</th></tr></thead>
        <tbody>
          {#each visible as entry}
            <tr>
              <td>
                {#if entry.directory}
                  <button
                    class="folder"
                    disabled={locked}
                    onclick={() => browse(join(path, entry.name))}
                  >
                    <Folder />{entry.name}
                  </button>
                {:else}<span class="filename">
                    <FileIcon />{entry.name}
                  </span>{/if}
              </td>
              <td>{entry.directory ? 'Folder' : `${entry.size} B`}</td>
              <td>
                {#if !entry.directory}
                  <button
                    class="download"
                    title={`Download ${entry.name}`}
                    aria-label={`Download ${entry.name}`}
                    disabled={busy}
                    onclick={() => download(entry)}
                  >
                    <Download /><span>Download</span>
                  </button>
                {/if}
              </td>
            </tr>
          {/each}
        </tbody>
      </table>
      {#if !visible.length && !busy}
        <p class="empty">
          {filter ? 'No matching items.' : 'This directory is empty.'}
        </p>
      {/if}
    {/if}
  {/if}
  {#if error && !reviewed}<p role="alert">{error}</p>{/if}
</section>

<style>
  .file-manager {
    --faint: #a6a8a1;
    padding: 16px;
    font-size: 12px;
    box-sizing: border-box;
    height: 100%;
    min-width: 0;
    overflow: auto;
    overflow-wrap: anywhere;
    container-type: inline-size;
  }
  .file-manager :global(svg) {
    width: 14px;
    height: 14px;
  }
  .heading,
  .file-toolbar,
  .bookmark-row,
  .form-row,
  .file-drop,
  .listing-tools,
  .pages,
  .actions {
    display: flex;
    gap: 8px;
    align-items: center;
    flex-wrap: wrap;
  }
  .heading {
    padding-bottom: 12px;
    gap: 12px;
    border-bottom: 1px solid var(--line);
  }
  .heading :global(svg:first-child),
  .file-drop > :global(svg) {
    color: var(--accent);
  }
  .heading > :global(svg),
  .file-drop > :global(svg) {
    width: 22px;
    height: 22px;
  }
  .identity {
    flex: 1 1 180px;
    min-width: 0;
  }
  .identity p,
  .file-drop p,
  .connection p,
  .bookmarks p {
    color: var(--faint);
    margin-top: 3px;
  }
  .identity h1 {
    font-size: 16px;
    margin: 0;
  }
  .protocol {
    font-size: 11px;
    letter-spacing: 0.06em;
    color: var(--accent);
  }
  .form-row {
    align-items: flex-end;
  }
  .grow {
    flex: 1 1 160px;
    min-width: 0;
  }
  .connection,
  .review,
  .bookmarks {
    margin: 12px 0;
    padding: 12px;
    background: var(--panel);
    border: 1px solid var(--line);
  }
  .connection {
    padding: 12px;
  }
  .connection .form-row {
    margin-top: 12px;
  }
  .connection label {
    display: grid;
    gap: 7px;
    color: var(--faint);
  }
  input,
  select {
    height: 32px;
    max-width: 100%;
    color: var(--text);
  }
  button,
  .picker {
    min-height: 32px;
    padding: 6px 10px;
    display: inline-flex;
    gap: 7px;
    align-items: center;
    justify-content: center;
  }
  button:not(.primary),
  .picker {
    background: var(--field);
    border: 1px solid #353631;
    color: #d7d8d3;
  }
  button:not(.primary):enabled:hover,
  .picker:hover {
    background: #2b2c29;
    border-color: #51534b;
  }
  .picker {
    position: relative;
  }
  .picker:focus-within {
    outline: 1px solid var(--accent);
  }
  .picker:has(input:disabled) {
    opacity: 0.4;
  }
  .picker input {
    position: absolute;
    inset: 0;
    opacity: 0;
    width: 100%;
    height: 100%;
    cursor: pointer;
  }
  .icon {
    width: 32px;
    padding: 0;
  }
  .bookmarks {
    max-height: 202px;
    overflow: auto;
    padding: 10px 14px;
    background: var(--sidebar);
  }
  summary {
    font-weight: 600;
    cursor: pointer;
    line-height: 20px;
  }
  summary span {
    margin-left: 6px;
    color: var(--accent);
  }
  .bookmark-row {
    gap: 6px;
    border-top: 1px solid var(--line);
    padding-top: 6px;
    margin-top: 6px;
  }
  .bookmark-row code,
  .filename {
    display: flex;
    align-items: center;
    gap: 8px;
    min-width: 0;
    flex: 1 1 150px;
    white-space: pre-wrap;
    font: inherit;
  }
  .bookmark-row code :global(svg),
  .folder :global(svg) {
    color: var(--accent);
  }
  .bookmark-row button,
  .download {
    min-height: 27px;
    font-size: 11px;
    padding: 4px 8px;
  }
  .location {
    flex-wrap: nowrap;
    align-items: center;
    margin: 12px 0;
  }
  .file-toolbar {
    margin: 10px 0;
  }
  .breadcrumbs {
    display: flex;
    align-items: center;
    flex: 1 1 160px;
    gap: 2px;
    min-width: 0;
    overflow: auto;
  }
  .breadcrumbs button,
  .folder,
  .download {
    background: none !important;
    border-color: transparent !important;
  }
  .breadcrumbs button {
    padding: 0 5px;
    flex-shrink: 0;
    font-size: 11px;
    color: var(--muted);
    white-space: pre;
  }
  .breadcrumbs :global(svg) {
    color: #6e7068;
  }
  .breadcrumbs button[aria-current],
  .breadcrumbs button:hover,
  .folder:hover,
  .download:hover {
    color: var(--accent);
  }
  .file-drop {
    gap: 10px;
    border: 1px dashed #494b42;
    background: #131411;
    margin: 12px 0;
    padding: 12px;
  }
  .file-drop h2 {
    font-size: 11px;
  }
  .file-drop p {
    font-size: 11px;
  }
  .review {
    border-left: 2px solid var(--accent);
  }
  .review ul {
    list-style: none;
    padding: 0;
    margin: 10px 0;
    max-height: 128px;
    overflow: auto;
    color: #e5e6e1;
    white-space: pre-wrap;
  }
  .review li {
    padding: 3px 0;
  }
  .review .replace {
    color: #ffa9a0;
  }
  [role='alert'] {
    color: #ffb185;
    margin: 10px 0;
  }
  [role='status'] {
    color: #c3d9ae;
    margin: 5px 0;
  }
  .listing-tools {
    justify-content: space-between;
    margin: 14px 0 10px;
  }
  .search {
    position: relative;
    flex: 1 1 120px;
    max-width: 350px;
  }
  .search :global(svg) {
    position: absolute;
    left: 10px;
    top: 9px;
    color: var(--muted);
  }
  .search input {
    padding-left: 31px;
    width: 100%;
  }
  .pages {
    justify-content: flex-end;
    margin: 10px 0;
  }
  .pages span {
    font-size: 11px;
    color: var(--muted);
  }
  table {
    width: 100%;
    text-align: left;
    border-collapse: collapse;
    table-layout: fixed;
  }
  td,
  th {
    padding: 6px 10px;
    border-bottom: 1px solid var(--line);
    height: 34px;
  }
  th {
    background: var(--sidebar);
    color: var(--muted);
    font-size: 11px;
  }
  th:nth-child(2) {
    width: 116px;
  }
  th:last-child {
    width: 126px;
  }
  td:last-child,
  th:last-child {
    text-align: right;
  }
  td:nth-child(2),
  .filename :global(svg) {
    color: var(--faint);
  }
  tbody tr:hover {
    background: #ffffff06;
  }
  .folder {
    padding: 0;
    min-height: 26px;
    max-width: 100%;
    white-space: pre-wrap;
    text-align: left;
  }
  .empty {
    text-align: center;
    color: var(--muted);
    padding: 25px 10px;
  }
  @media (max-width: 700px) {
    .file-manager {
      padding: 12px;
    }
  }
  @container (max-width:590px) {
    .heading {
      gap: 8px;
    }
    .identity {
      flex-basis: calc(100% - 32px);
    }
    .heading button {
      margin-left: auto;
    }
    .bookmarks,
    .file-drop,
    .connection,
    .review {
      padding: 10px;
    }
    .bookmark-row code,
    .breadcrumbs,
    .search,
    .listing-tools form {
      flex-basis: 100%;
      max-width: 100%;
    }
    .connection label {
      width: 100%;
    }
    .file-drop .grow {
      flex-basis: calc(100% - 34px);
    }
    .form-row,
    .file-toolbar,
    .actions {
      gap: 5px;
    }
    .file-toolbar > button,
    .picker {
      flex-grow: 1;
      font-size: 11px;
    }
    .listing-tools .grow {
      flex-basis: 70px;
    }
    .listing-tools .search {
      flex-basis: 100%;
    }
    th:nth-child(2) {
      width: 62px;
    }
    th:last-child {
      width: 52px;
    }
    td,
    th {
      padding: 5px;
    }
    .download span {
      display: none;
    }
    button,
    .picker {
      padding: 6px 7px;
      min-height: 34px;
      gap: 5px;
    }
    .location button:first-child :global(svg) {
      display: none;
    }
  }
</style>
