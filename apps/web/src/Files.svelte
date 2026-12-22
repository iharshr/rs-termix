<script lang="ts">
  import { onDestroy } from 'svelte';
  import type { Host } from './types';
  let {
    host,
    hosts,
    enabled,
    request,
  }: {
    host: Host;
    hosts: Host[];
    enabled: boolean;
    request: <T>(url: string, options?: RequestInit) => Promise<T>;
  } = $props();
  type Entry = { name: string; directory: boolean; size: number };
  type Item = { path: string; file?: File };
  let protocol = $state<'sftp' | 'ftp'>('sftp'),
    password = $state(''),
    reviewed = $state(false),
    path = $state('.'),
    location = $state('.'),
    folder = $state(''),
    busy = $state(false),
    error = $state(''),
    progress = $state(''),
    entries = $state<Entry[]>([]),
    queue = $state<Item[]>([]),
    collision = $state(false);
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
    queue = [];
    entries = [];
    collision = false;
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
  function fail(e: unknown) {
    error = e instanceof Error ? e.message : 'File operation failed';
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
    if (busy) return;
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
        path = target;
        location = target;
        queue = [];
        collision = false;
      }
    } catch (e) {
      if (live(g)) fail(e);
    } finally {
      if (live(g)) busy = false;
    }
  }
  function stage(files: File[]) {
    if (busy) return;
    error = '';
    try {
      queue = files.map((file) => {
        const relative = file.webkitRelativePath || file.name;
        if (relative.split('/').some((s) => !safe(s)))
          throw new Error('Invalid relative path');
        if (file.size > 8388608)
          throw new Error(`${file.name}: exceeds 8 MiB limit`);
        return { path: relative, file };
      });
      collision = false;
    } catch (e) {
      queue = [];
      fail(e);
    }
  }
  async function drop(e: DragEvent) {
    e.preventDefault();
    if (busy) return;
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
      }
    } catch (e) {
      if (live(g)) fail(e);
    } finally {
      if (live(g)) busy = false;
    }
  }
  async function mkdir() {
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
  async function upload(replace = false) {
    if (busy || !queue.length) return;
    const g = generation;
    busy = true;
    error = '';
    collision = false;
    const dirs = new Set<string>();
    try {
      while (queue.length && live(g)) {
        const item = queue[0];
        progress = `Uploading ${item.path} · ${queue.length} remaining`;
        let parent = path;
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
            await call('upload', join(path, item.path), {
              data: btoa(raw),
              replace,
            });
          } else {
            try {
              await call('mkdir', join(path, item.path));
            } catch (e) {
              if (status(e) !== 409) throw e;
            }
          }
        } catch (e) {
          if (live(g) && status(e) === 409) {
            collision = true;
            return;
          }
          throw e;
        }
        if (!live(g)) return;
        queue = queue.slice(1);
        replace = false;
      }
      if (live(g)) progress = 'Upload complete';
    } catch (e) {
      if (live(g)) fail(e);
    } finally {
      if (live(g)) busy = false;
    }
    if (live(g) && !queue.length) await browse(path);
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
      if (live(g)) fail(e);
    } finally {
      if (live(g)) busy = false;
    }
  }
</script>

<section class="file-manager flow-panel" aria-label={`Files for ${host.name}`}>
  <h1>Files · {host.name}</h1>
  <p>{host.username}@{host.address}:{host.port}</p>
  {#if !valid}<p role="alert">
      This profile changed or was removed. Close this tab and reopen Files from
      the current saved profile.
    </p>{:else if !enabled}<p role="alert">
      Restart with --enable-terminal to use files.
    </p>{:else if !reviewed}
    <form
      class="flow-card"
      onsubmit={(e) => {
        e.preventDefault();
        reviewed = true;
        browse('.');
      }}
    >
      <h2>Review file connection</h2>
      <p>
        SFTP uses pretrusted host keys and system identities for {host.username}@{host.address}:{host.port}.
      </p>
      <label>
        Protocol <select bind:value={protocol} onchange={() => (password = '')}>
          <option value="sftp">SFTP (SSH)</option><option value="ftp">
            FTP (plaintext)
          </option>
        </select>
      </label>{#if protocol === 'ftp'}<p role="alert">
          FTP sends passwords and files in plaintext. Password stays in memory
          for this connection and is never saved.
        </p>
        <label>
          FTP password <input
            type="password"
            autocomplete="off"
            bind:value={password}
          />
        </label>{/if}<button class="primary">Connect and browse</button>
    </form>
  {:else}
    <div class="file-toolbar">
      <strong>{protocol.toUpperCase()}</strong><button
        disabled={busy}
        onclick={reset}
      >
        Disconnect
      </button>
    </div>
    <form
      class="file-toolbar"
      onsubmit={(e) => {
        e.preventDefault();
        browse(location);
      }}
    >
      <label>
        Remote folder <input bind:value={location} disabled={busy} />
      </label><button disabled={busy}>Go</button><button
        type="button"
        disabled={busy}
        onclick={() => browse(join(path, '..'))}
      >
        Up
      </button><button
        type="button"
        disabled={busy}
        onclick={() => browse(path)}
      >
        Refresh
      </button>
    </form>
    <form
      class="file-toolbar"
      onsubmit={(e) => {
        e.preventDefault();
        mkdir();
      }}
    >
      <label>
        New folder <input bind:value={folder} disabled={busy} />
      </label><button disabled={busy || !folder}>Create folder</button>
    </form>
    <div
      class="file-drop"
      role="region"
      aria-label="Upload files and folders"
      ondragover={(e) => e.preventDefault()}
      ondrop={drop}
    >
      <p>
        Drop files or folders, then review before uploading. Limit: 8 MiB per
        file.
      </p>
      <label>
        Choose files <input
          type="file"
          multiple
          disabled={busy}
          onchange={(e) => {
            stage(Array.from(e.currentTarget.files || []));
            e.currentTarget.value = '';
          }}
        />
      </label><label>
        Choose folder <input
          type="file"
          multiple
          webkitdirectory
          disabled={busy}
          onchange={(e) => {
            stage(Array.from(e.currentTarget.files || []));
            e.currentTarget.value = '';
          }}
        />
      </label>
    </div>
    {#if queue.length}<div class="flow-card">
        <h2>Review upload to {path}</h2>
        <p>
          {queue.length} entries · {protocol.toUpperCase()} · {host.username}@{host.address}:{host.port}
        </p>
        <ul>
          {#each queue.slice(0, 100) as item}<li>
              {item.path}
              {item.file ? `(${item.file.size} bytes)` : '(folder)'}
            </li>{/each}
        </ul>
        {#if queue.length > 100}<p>
            Showing first 100 entries.
          </p>{/if}{#if collision}<p role="alert">
            {protocol === 'ftp'
              ? `FTP requires permission to create or replace ${queue[0].path}.`
              : `${queue[0].path} already exists.`}
          </p>
          <button disabled={busy} onclick={() => upload(true)}>
            {protocol === 'ftp' ? 'Create or replace file' : 'Replace file'}
          </button><button
            disabled={busy}
            onclick={() => {
              queue = queue.slice(1);
              collision = false;
              if (queue.length) upload();
            }}
          >
            Skip file
          </button>{:else}<button
            class="primary"
            disabled={busy}
            onclick={() => upload()}
          >
            Upload {queue.length} entries
          </button>{/if}<button
          disabled={busy}
          onclick={() => {
            queue = [];
            collision = false;
          }}
        >
          Cancel queue
        </button>
      </div>{/if}
    <table>
      <thead><tr><th>Name</th><th>Size</th><th>Action</th></tr></thead><tbody>
        {#each entries as entry}<tr>
            <td>
              {#if entry.directory}<button
                  disabled={busy}
                  onclick={() => browse(join(path, entry.name))}
                >
                  📁 {entry.name}
                </button>{:else}{entry.name}{/if}
            </td><td>{entry.directory ? 'Folder' : `${entry.size} B`}</td><td>
              {#if !entry.directory}<button
                  disabled={busy}
                  onclick={() => download(entry)}
                >
                  Download {entry.name}
                </button>{/if}
            </td>
          </tr>{/each}
      </tbody>
    </table>
    {#if !entries.length && !busy}<p>This directory is empty.</p>{/if}
  {/if}
  {#if busy}<p role="status">Working… {progress}</p>{:else if progress}<p
      role="status"
    >
      {progress}
    </p>{/if}{#if error}<p role="alert">{error}</p>{/if}
</section>

<style>
  .file-manager {
    overflow: auto;
    height: 100%;
    padding: 24px;
  }
  .file-toolbar {
    display: flex;
    gap: 10px;
    align-items: end;
    flex-wrap: wrap;
    margin: 14px 0;
  }
  label {
    display: grid;
    gap: 6px;
    margin: 8px 0;
  }
  .file-drop {
    border: 1px dashed #555;
    border-radius: 8px;
    padding: 16px;
    margin: 16px 0;
  }
  table {
    width: 100%;
    text-align: left;
    border-collapse: collapse;
  }
  td,
  th {
    padding: 10px;
    border-bottom: 1px solid #444;
  }
  ul {
    max-height: 200px;
    overflow: auto;
  }
  button {
    margin: 3px;
  }
  input,
  select {
    max-width: 100%;
  }
</style>
