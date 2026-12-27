<script lang="ts">
  import type { Api } from './transport';
  import { untrack } from 'svelte';
  import { Terminal, Plus, Play, Code, Ellipsis, Trash2 } from '@lucide/svelte';
  import {
    Banner,
    Button,
    ConfirmDialog,
    EmptyState,
    Field,
    Menu,
    TextArea,
    TextInput,
  } from './lib';
  import type { Host, SavedScript, ScriptRun } from './types';
  let {
    host,
    hosts,
    refresh = 0,
    api,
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
    api: Api;
    onrun: (host: Host, script: ScriptRun) => void;
  } = $props();
  function request<T>(url: string, options?: RequestInit) {
    return api.request<T>(url, options);
  }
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
  let removing = $state(false),
    removeError = $state('');
  // In a narrow pane the saved text starts closed. The text that is about to
  // run is always shown.
  let width = $state(0);
  const narrow = $derived(width > 0 && width < 600);
  const off = 'Terminal access is disabled.';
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
  const invalid = $derived(
    !name.trim() ||
      bytes(name) > 100 ||
      !command.trim() ||
      bytes(command) > 8192 ||
      detected.length > 4 ||
      detected.some((p) => p.length > 32),
  );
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
  async function call<T>(action: string, extra = {}) {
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
      scripts = (await call<{ scripts: SavedScript[] }>('list')).scripts;
    } catch (e) {
      error = e instanceof Error ? e.message : 'Could not load scripts.';
    } finally {
      busy = false;
    }
  }
  async function mutate(remove = false) {
    busy = true;
    error = '';
    removeError = '';
    preview = '';
    generation++;
    try {
      const result = await call<{ scripts: SavedScript[] }>(
        remove ? 'remove' : 'save',
        {
          ...(selected ? { id: selected.id, revision: selected.revision } : {}),
          ...(remove ? {} : { name, command, directory }),
        },
      );
      scripts = result.scripts;
      reset(null);
    } catch (e) {
      const text = e instanceof Error ? e.message : 'Could not save scripts.';
      if (remove) removeError = text;
      else error = text;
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
      const result = await call<{ preview: string }>('preview', {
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
  function askRemove() {
    generation++;
    preview = '';
    removeError = '';
    removing = true;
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

<section class="scripts-view" bind:clientWidth={width}>
  <header>
    <span class="lead"><Terminal aria-hidden="true" /></span>
    <div class="heading">
      <h1>Scripts</h1>
      <p>Saved shell commands for {host.name}</p>
    </div>
    <Button
      variant={scripts.length || selected || editing ? 'secondary' : 'primary'}
      icon={Plus}
      disabled={busy || !current || undefined}
      onclick={() => reset(null, true)}
    >
      New script
    </Button>
  </header>
  <p class="destination">
    {host.username}@{host.address}:{host.port} · /bin/sh
  </p>
  {#if !current}<Banner tone="warn" role="alert">
      Host changed. Reopen Scripts from the updated profile.
    </Banner>{/if}
  {#if !enabled}<Banner tone="info">
      Terminal access is disabled. You can manage scripts. Enable terminal
      access to run them.
    </Banner>{/if}
  {#if error}<Banner tone="bad">{error}</Banner>{/if}
  <div class={['layout', { 'no-scripts': !scripts.length }]}>
    {#if scripts.length}<aside class="list" aria-label="Saved scripts">
        {#each scripts as script (script.id)}<button
            type="button"
            class={{ chosen: selected?.id === script.id }}
            aria-current={selected?.id === script.id || undefined}
            disabled={busy}
            onclick={() => {
              reset(script);
              if (!script.parameters.length && enabled) review();
            }}
          >
            <Code aria-hidden="true" /><span>
              <strong>{script.name}</strong><small>
                {script.parameters.length}
                {script.parameters.length === 1 ? 'parameter' : 'parameters'} · {script.directory ||
                  'Home directory'}
              </small>
            </span>
          </button>{/each}
      </aside>{/if}
    <div class="detail">
      {#if editing}
        <h2>{selected ? 'Edit script' : 'New script'}</h2>
        <form
          onsubmit={(e) => {
            e.preventDefault();
            mutate();
          }}
        >
          <Field label="Name">
            {#snippet children(control)}
              <TextInput
                {...control}
                bind:value={name}
                required
                maxlength={100}
              />
            {/snippet}
          </Field>
          <Field label="Working directory">
            {#snippet children(control)}
              <TextInput
                {...control}
                bind:value={directory}
                list={`${uid}-script-folders`}
                placeholder="Home directory (default)"
              />
            {/snippet}
          </Field>
          <datalist id={`${uid}-script-folders`}>
            {#each bookmarks as path}<option value={path}></option>{/each}
          </datalist>
          <Field
            label="Shell script"
            hint={`Use "$RS_name" or "\${RS_name}" for up to four inputs. Detected inputs · ${detected.join(', ') || 'none'}. Do not save secrets.`}
          >
            {#snippet children(control)}
              <TextArea
                {...control}
                bind:value={command}
                required
                rows={10}
                spellcheck={false}
                placeholder={'echo "$RS_name"'}
              />
            {/snippet}
          </Field>
          <div class="actions">
            <Button
              disabled={busy || undefined}
              onclick={() => reset(selected)}
            >
              Cancel
            </Button>
            <Button
              type="submit"
              variant="primary"
              disabled={busy || !current || invalid || undefined}
            >
              Save script
            </Button>
          </div>
        </form>
      {:else if selected}
        <div class="title">
          <h2>{selected.name}</h2>
          <Button
            disabled={busy || !current || undefined}
            onclick={() => reset(selected, true)}
          >
            Edit script
          </Button>
          <Menu
            label="Script actions"
            placement="bottom-end"
            items={() => [
              {
                label: 'Delete script…',
                icon: Trash2,
                danger: true,
                disabled: busy || !current,
                run: askRemove,
              },
            ]}
          >
            {#snippet trigger(props)}
              <Button
                {...props}
                variant="ghost"
                iconOnly
                icon={Ellipsis}
                label="Script actions"
              />
            {/snippet}
          </Menu>
        </div>
        <p class="muted">
          Working directory · {selected.directory || 'Home directory'}
        </p>
        {#if !preview}{#key `${selected.id} ${narrow}`}<details open={!narrow}>
              <summary>Script text</summary>
              <pre>{selected.command}</pre>
            </details>{/key}{/if}
        <form
          onsubmit={(e) => {
            e.preventDefault();
            review();
          }}
        >
          {#each selected.parameters as parameter, i}<Field label={parameter}>
              {#snippet children(control)}
                <TextInput
                  {...control}
                  bind:value={values[i]}
                  required
                  maxlength={512}
                  oninput={() => {
                    generation++;
                    preview = '';
                  }}
                />
              {/snippet}
            </Field>{/each}
          {#if !preview}<Button
              type="submit"
              variant="primary"
              class="start"
              disabled={busy ||
                !current ||
                values.some((v) => !v.trim() || bytes(v) > 512) ||
                undefined}
              reason={enabled ? undefined : off}
            >
              Preview script
            </Button>{/if}
        </form>
        {#if preview}<section class="review" aria-label="Script preview">
            <h3>Review exact remote command</h3>
            <p>{host.username}@{host.address}:{host.port}</p>
            <pre>{preview}</pre>
            <Banner tone="warn">
              Runs once with your remote user permissions and may change or
              delete data. Do not enter secrets. A separate SSH terminal opens.
            </Banner>
            <div class="actions">
              <Button
                onclick={() => {
                  generation++;
                  preview = '';
                }}
              >
                Cancel preview
              </Button>
              <Button
                variant="primary"
                icon={Play}
                disabled={busy || !current || undefined}
                reason={enabled ? undefined : off}
                onclick={run}
              >
                Run script
              </Button>
            </div>
          </section>{/if}
      {:else if scripts.length}<EmptyState
          icon={Terminal}
          title="Choose a script"
        >
          Review the destination and exact command before every run.
        </EmptyState>{:else}<EmptyState
          icon={Code}
          title="Your commands, ready to run"
        >
          Choose New script to save a command for this host. Review the
          destination and command before each run.
        </EmptyState>{/if}
    </div>
  </div>
</section>

<ConfirmDialog
  open={removing && visible && !!selected}
  title={`Delete ${selected?.name ?? 'script'}?`}
  body={`This removes the saved script from ${host.name}. It cannot be undone. Nothing changes on the remote host.`}
  verb="Delete script"
  {busy}
  error={removeError || undefined}
  onconfirm={() => mutate(true)}
  oncancel={() => (removing = false)}
/>

<style>
  .scripts-view {
    container: scripts / inline-size;
    display: flex;
    flex-direction: column;
    gap: var(--s-4);
    height: 100%;
    padding: var(--inset);
    overflow: auto;
    font: var(--fw-body) var(--fs-body) / var(--lh-body) var(--font-mono);
    overflow-wrap: anywhere;
  }
  header,
  .title,
  .actions {
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    gap: var(--s-4);
  }
  .actions {
    justify-content: flex-end;
  }
  .lead {
    display: inline-flex;
    color: var(--c-text-2);
  }
  .heading,
  .title h2 {
    flex: 1;
    min-width: 8rem;
  }
  h1,
  h2,
  h3,
  p {
    margin: 0;
  }
  h1 {
    font: var(--fw-title) var(--fs-title) / var(--lh-title) var(--font-mono);
  }
  h2,
  h3 {
    font: var(--fw-strong) var(--fs-strong) / var(--lh-strong) var(--font-mono);
  }
  .heading p,
  .destination,
  .muted {
    color: var(--c-text-2);
  }
  .layout {
    display: grid;
    grid-template-columns: minmax(12rem, 15rem) minmax(0, 1fr);
    gap: var(--s-5);
    align-items: start;
  }
  .layout.no-scripts {
    grid-template-columns: minmax(0, 1fr);
  }
  .list {
    display: flex;
    flex-direction: column;
    gap: var(--s-2);
    max-height: max(13rem, calc(100dvh - 16rem));
    padding: var(--s-1);
    overflow-y: auto;
  }
  .list button {
    display: flex;
    flex-shrink: 0;
    align-items: center;
    gap: var(--s-4);
    min-height: var(--row-two);
    padding: var(--s-3) var(--s-4);
    border: var(--border-width) solid var(--c-line);
    border-left: 2px solid transparent;
    border-radius: var(--r-2);
    background: var(--c-panel);
    color: var(--c-text);
    text-align: left;
  }
  .list button.chosen {
    border-left-color: var(--c-accent);
    background: var(--c-selected);
  }
  .list span {
    min-width: 0;
  }
  .list small {
    display: block;
    color: var(--c-text-2);
    font: var(--fw-caption) var(--fs-caption) / var(--lh-caption)
      var(--font-mono);
  }
  .list :global(svg) {
    width: var(--icon-md);
    height: var(--icon-md);
  }
  .detail,
  form,
  .review,
  details {
    display: flex;
    flex-direction: column;
    gap: var(--s-4);
    min-width: 0;
  }
  details {
    display: block;
  }
  .detail {
    padding: var(--inset-narrow);
    border: var(--border-width) solid var(--c-line);
    border-radius: var(--r-2);
    background: var(--c-panel);
  }
  summary {
    min-height: var(--hit);
    cursor: pointer;
    color: var(--c-text-2);
  }
  pre {
    margin: 0;
    max-height: 32vh;
    padding: var(--s-5);
    overflow-y: auto;
    border: var(--border-width) solid var(--c-line);
    border-radius: var(--r-2);
    background: var(--c-bg);
    color: var(--c-text);
    white-space: pre-wrap;
    overflow-wrap: anywhere;
  }
  .detail :global(.start) {
    align-self: flex-start;
  }
  @container scripts (max-width: 700px) {
    .layout {
      grid-template-columns: minmax(0, 1fr);
    }
    .list {
      max-height: 23vh;
    }
  }
</style>
