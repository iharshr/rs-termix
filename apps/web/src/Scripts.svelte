<script lang="ts">
  import { untrack } from 'svelte';
  import { Terminal, Plus, Play, Code, ShieldCheck } from '@lucide/svelte';
  import type { Host, SavedScript, ScriptRun } from './types';
  let {
    host,
    hosts,
    refresh = 0,
    request,
    enabled,
    visible,
    startingFolder,
    onrun,
  }: {
    host: Host;
    hosts: Host[];
    refresh?: number;
    enabled: boolean;
    visible: boolean;
    startingFolder?: string;
    request: <T>(url: string, options?: RequestInit) => Promise<T>;
    onrun: (host: Host, script: ScriptRun) => void;
  } = $props();
  let scripts = $state<SavedScript[]>([]),
    bookmarks = $state<string[]>([]);
  let selected = $state<SavedScript | null>(null),
    editing = $state(false);
  let name = $state(''),
    command = $state(''),
    directory = $state('');
  let values = $state<string[]>([]),
    preview = $state(''),
    error = $state(''),
    busy = $state(false);
  let generation = 0;
  const uid = $props.id();
  let removing = $state(false);
  const expected = $derived({
    address: host.address,
    username: host.username,
    port: host.port,
  });
  const current = $derived(
    hosts.some(
      (h) =>
        h.id === host.id &&
        h.address === host.address &&
        h.username === host.username &&
        h.port === host.port,
    ),
  );
  const bytes = (s: string) => new TextEncoder().encode(s).length;
  const detected = $derived([
    ...new Set(
      [...command.matchAll(/\$\{?RS_([a-zA-Z0-9_]+)/g)].map((m) => m[1]),
    ),
  ]);
  $effect(() => {
    if (!visible || !current) {
      generation++;
      preview = '';
    }
  });
  function reset(script: SavedScript | null, edit = false) {
    generation++;
    removing = false;
    selected = script;
    editing = edit;
    preview = '';
    error = '';
    name = script?.name || '';
    command = script?.command || '';
    directory = script?.directory ?? startingFolder ?? '';
    values = script?.parameters.map(() => '') || [];
  }
  async function api<T>(action: string, extra = {}) {
    if (!current)
      throw new Error('Host changed. Reopen Scripts from the updated profile.');
    return request<T>('/api/scripts', {
      method: 'POST',
      body: JSON.stringify({ hostId: host.id, expected, action, ...extra }),
    });
  }
  async function load() {
    busy = true;
    try {
      scripts = (await api<{ scripts: SavedScript[] }>('list')).scripts;
    } catch (e) {
      error = e instanceof Error ? e.message : 'Could not load scripts.';
    } finally {
      busy = false;
    }
  }
  async function mutate(remove = false) {
    busy = true;
    error = '';
    preview = '';
    generation++;
    try {
      const result = await api<{ scripts: SavedScript[] }>(
        remove ? 'remove' : 'save',
        {
          ...(selected ? { id: selected.id, revision: selected.revision } : {}),
          ...(remove ? {} : { name, command, directory }),
        },
      );
      scripts = result.scripts;
      reset(null);
    } catch (e) {
      error = e instanceof Error ? e.message : 'Could not save scripts.';
    } finally {
      busy = false;
    }
  }
  async function review() {
    if (!selected || busy || !enabled) return;
    const g = ++generation;
    busy = true;
    error = '';
    preview = '';
    try {
      const result = await api<{ preview: string }>('preview', {
        id: selected.id,
        revision: selected.revision,
        values: [...values],
      });
      if (g === generation && visible && current) preview = result.preview;
    } catch (e) {
      if (g === generation)
        error = e instanceof Error ? e.message : 'Could not preview script.';
    } finally {
      busy = false;
    }
  }
  function run() {
    if (!selected || !preview || busy || !enabled || !current) return;
    const script = {
      id: selected.id,
      revision: selected.revision,
      values: [...values],
      preview,
    };
    preview = '';
    values = values.map(() => '');
    generation++;
    onrun(host, script);
  }
  $effect(() => {
    refresh;
    untrack(() => void load());
  });
  $effect(() => {
    refresh;
    if (!visible || !current) return;
    let active = true;
    request<{ paths: string[] }>('/api/bookmarks', {
      method: 'POST',
      body: JSON.stringify({ host_id: host.id, ...expected, action: 'list' }),
    })
      .then((r) => {
        if (active) bookmarks = r.paths;
      })
      .catch(() => {});
    return () => {
      active = false;
    };
  });
</script>

<section class="scripts-view">
  <header class="flow-heading">
    <Terminal />
    <div>
      <h1>Scripts</h1>
      <p>Saved shell commands for {host.name}</p>
    </div>
    <button
      class="primary"
      disabled={busy || !current}
      onclick={() => reset(null, true)}
    >
      <Plus size={16} /> New script
    </button>
  </header>
  <p class="destination-line">
    {host.username}@{host.address}:{host.port} · /bin/sh
  </p>
  {#if !current}<p class="warning" role="alert">
      Host changed. Reopen Scripts from the updated profile.
    </p>{/if}
  {#if !enabled}<p class="warning">
      Terminal access is disabled. You can manage scripts. Enable terminal
      access to run them.
    </p>{/if}
  {#if error}<p class="error" role="alert">{error}</p>{/if}
  <div class={['scripts-layout', { 'no-scripts': !scripts.length }]}>
    {#if scripts.length}<aside class="script-list" aria-label="Saved scripts">
        {#each scripts as script (script.id)}<button
            class={{ chosen: selected?.id === script.id }}
            disabled={busy}
            onclick={() => {
              reset(script);
              if (!script.parameters.length && enabled) review();
            }}
          >
            <Code size={18} /><span>
              <strong>{script.name}</strong><small>
                {script.parameters.length}
                {script.parameters.length === 1 ? 'parameter' : 'parameters'} · {script.directory ||
                  'Home directory'}
              </small>
            </span>
          </button>{/each}
      </aside>{/if}
    <div class="flow-card script-detail">
      {#if editing}
        <h2>{selected ? 'Edit script' : 'New script'}</h2>
        <form
          onsubmit={(e) => {
            e.preventDefault();
            mutate();
          }}
        >
          <label for={`${uid}-script-name`}>Name</label><input
            id={`${uid}-script-name`}
            bind:value={name}
            required
            maxlength="100"
          />
          <label for={`${uid}-script-directory`}>Working directory</label><input
            id={`${uid}-script-directory`}
            bind:value={directory}
            list={`${uid}-script-folders`}
            placeholder="Home directory (default)"
          /><datalist id={`${uid}-script-folders`}>
            {#each bookmarks as path}<option value={path}></option>{/each}
          </datalist>
          <label for={`${uid}-script-command`}>Shell script</label><textarea
            id={`${uid}-script-command`}
            bind:value={command}
            required
            rows="10"
            spellcheck="false"
            placeholder={'echo "$RS_name"'}></textarea>
          <p class="muted">
            Use "$RS_name" or "${'{RS_name}'}" for up to four inputs. Detected
            inputs ·
            {detected.join(', ') || 'none'}. Do not save secrets.
          </p>
          <div class="dialog-actions">
            <button
              type="button"
              class="secondary"
              disabled={busy}
              onclick={() => reset(selected)}
            >
              Cancel
            </button><button
              class="primary"
              disabled={busy ||
                !current ||
                !name.trim() ||
                bytes(name) > 100 ||
                !command.trim() ||
                bytes(command) > 8192 ||
                detected.length > 4 ||
                detected.some((p) => p.length > 32)}
            >
              Save script
            </button>
          </div>
        </form>
      {:else if selected}
        <h2>{selected.name}</h2>
        <p class="muted">
          Working directory · {selected.directory || 'Home directory'}
        </p>
        {#if !preview}<pre>{selected.command}</pre>{/if}
        <div class="dialog-actions">
          <button
            class="secondary"
            disabled={busy || !current}
            onclick={() => reset(selected, true)}
          >
            Edit script
          </button><button
            class="secondary"
            disabled={busy || !current}
            onclick={() => {
              removing = true;
              preview = '';
              generation++;
            }}
          >
            Remove script
          </button>
        </div>
        {#if removing}<div
            class="warning"
            role="group"
            aria-label="Confirm removal"
          >
            <p>
              Remove “{selected.name}” from this host? The remote host is
              unaffected.
            </p>
            <button
              class="secondary"
              disabled={busy}
              onclick={() => (removing = false)}
            >
              Cancel removal
            </button><button
              class="danger"
              disabled={busy || !current}
              onclick={() => mutate(true)}
            >
              Confirm remove script
            </button>
          </div>{:else}
          <form
            onsubmit={(e) => {
              e.preventDefault();
              review();
            }}
          >
            {#each selected.parameters as parameter, i}<label
                for={`${uid}-script-value-${i}`}
              >
                {parameter}
              </label><input
                id={`${uid}-script-value-${i}`}
                bind:value={values[i]}
                required
                maxlength="512"
                autocomplete="off"
                oninput={() => {
                  generation++;
                  preview = '';
                }}
              />{/each}
            {#if !preview}<button
                class="primary"
                disabled={busy ||
                  !enabled ||
                  !current ||
                  values.some((v) => !v.trim() || bytes(v) > 512)}
              >
                Preview script
              </button>{/if}
          </form>
          {#if preview}<section
              class="script-preview"
              aria-label="Script preview"
            >
              <h3>Review exact remote command</h3>
              <p>{host.username}@{host.address}:{host.port}</p>
              <pre>{preview}</pre>
              <p class="warning">
                <ShieldCheck size={18} /> Runs once with your remote user permissions
                and may change or delete data. Do not enter secrets. A separate SSH
                terminal opens.
              </p>
              <div class="dialog-actions">
                <button
                  class="secondary"
                  onclick={() => {
                    generation++;
                    preview = '';
                  }}
                >
                  Cancel preview
                </button><button
                  class="primary"
                  disabled={busy || !enabled || !current}
                  onclick={run}
                >
                  <Play size={16} /> Run script
                </button>
              </div>
            </section>{/if}
        {/if}
      {:else if scripts.length}<div class="empty-inline">
          <Terminal />
          <h2>Choose a script</h2>
          <p>Review the destination and exact command before every run.</p>
        </div>{:else}<div class="empty-inline">
          <Code />
          <h2>Your commands, ready to run</h2>
          <p>
            Choose New script to save a command for this host. Review the
            destination and command before each run.
          </p>
        </div>{/if}
    </div>
  </div>
</section>

<style>
  .scripts-view {
    padding: 16px;
    overflow: auto;
    height: 100%;
    box-sizing: border-box;
    font-size: 12px;
  }
  header {
    display: flex;
    gap: 10px;
    align-items: center;
  }
  header div {
    flex: 1;
  }
  .destination-line {
    font-family: inherit;
    color: var(--muted);
    margin-bottom: 12px;
  }
  .scripts-layout {
    display: grid;
    grid-template-columns: minmax(190px, 230px) minmax(0, 1fr);
    gap: 12px;
  }
  .scripts-layout.no-scripts {
    grid-template-columns: minmax(0, 1fr);
  }
  .script-detail .empty-inline {
    border: 0;
    padding: 12px;
  }
  .script-list {
    max-height: max(210px, calc(100dvh - 245px));
    overflow-y: auto;
    padding: 2px;
    display: flex;
    flex-direction: column;
    gap: 8px;
  }
  .script-list button {
    display: flex;
    align-items: center;
    gap: 12px;
    text-align: left;
    padding: 10px;
    flex-shrink: 0;
    border: 1px solid var(--line);
    border-radius: 4px;
    background: var(--panel);
  }
  .scripts-view,
  .script-list span,
  .script-list strong {
    overflow-wrap: anywhere;
    min-width: 0;
  }
  .script-list small {
    display: block;
    margin-top: 4px;
    overflow-wrap: anywhere;
    font-size: 11px;
    line-height: 1.5;
    opacity: 1;
    color: var(--muted);
  }
  .chosen {
    outline: 1px solid #f59145;
  }
  form {
    display: grid;
    grid-template-columns: 140px minmax(0, 1fr);
    gap: 10px 12px;
    align-items: center;
  }
  pre {
    padding: 16px;
    background: #0c0d0b;
    border: 1px solid #30312f;
    border-radius: 4px;
    white-space: pre-wrap;
    overflow-wrap: anywhere;
    color: #fafafa;
  }
  textarea {
    font-family: inherit;
    min-height: 140px;
    width: 100%;
    box-sizing: border-box;
    resize: vertical;
    line-height: 1.55;
  }
  .script-detail {
    min-width: 0;
    padding: 12px;
  }
  .script-preview {
    margin-top: 10px;
    border-top: 1px solid var(--line);
    padding-top: 8px;
  }
  .script-preview pre,
  .script-detail > pre {
    max-height: 32vh;
    overflow-y: auto;
  }
  h1 {
    font-size: 18px;
    margin: 0 0 4px;
  }
  h2 {
    font-size: 15px;
    margin: 0 0 8px;
  }
  h3 {
    font-size: 13px;
  }
  p {
    line-height: 1.55;
    margin: 8px 0;
  }
  form > label {
    line-height: 1.5;
  }
  form > p,
  form > .dialog-actions,
  form > button {
    grid-column: 1 / -1;
  }
  form > button {
    justify-self: start;
  }
  form > input {
    min-width: 0;
    width: 100%;
  }
  .warning {
    line-height: 1.55;
  }
  @media (max-width: 870px) {
    .script-list {
      max-height: 23vh;
    }
    .scripts-layout {
      grid-template-columns: 1fr;
    }
    header {
      flex-wrap: wrap;
    }
  }
  @media (max-width: 600px) {
    .scripts-view {
      padding: 12px;
    }
    form {
      grid-template-columns: 1fr;
      gap: 6px;
    }
    form > label {
      margin-top: 6px;
    }
    .script-detail {
      padding: 10px;
    }
  }
</style>
