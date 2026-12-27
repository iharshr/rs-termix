<script lang="ts">
  import {
    EllipsisVertical,
    Play,
    Square,
    ScrollText,
    SquareTerminal,
  } from '@lucide/svelte';
  import Badge from '../lib/Badge.svelte';
  import Button from '../lib/Button.svelte';
  import Checkbox from '../lib/Checkbox.svelte';
  import Dialog from '../lib/Dialog.svelte';
  import Field from '../lib/Field.svelte';
  import Menu from '../lib/Menu.svelte';
  import StatusDot from '../lib/StatusDot.svelte';
  import TextInput from '../lib/TextInput.svelte';
  import { bytes, plain } from '../lib/format';
  import type { MenuItem } from '../lib/menu-state.svelte';
  import { validName, type Container } from './api';
  import Chart from './Chart.svelte';
  import ObjectList from './ObjectList.svelte';
  import type { DockerPage } from './page.svelte';

  let { page }: { page: DockerPage } = $props();

  type Item =
    | { key: string; heading: string; container?: undefined }
    | { key: string; heading?: undefined; container: Container };
  const up = (c: Container) => ['running', 'restarting'].includes(c.state);
  const tones: Record<string, 'on' | 'busy' | 'warn' | 'bad' | 'off'> = {
    running: 'on',
    restarting: 'busy',
    removing: 'busy',
    paused: 'warn',
    dead: 'bad',
  };
  const all = $derived(page.data.containers?.containers ?? []);
  const found = $derived.by(() => {
    const text = (page.filters.containers ?? '').trim().toLowerCase();
    return all.filter((c) =>
      [c.name, c.image, c.project ?? ''].some((v) =>
        v.toLowerCase().includes(text),
      ),
    );
  });
  const shown = $derived(page.runningOnly ? found.filter(up) : found);
  // By Compose project, and in each and among them running first.
  const items = $derived.by(() => {
    const groups = new Map<string, Container[]>();
    for (const c of shown) {
      const list = groups.get(c.project ?? '');
      if (list) list.push(c);
      else groups.set(c.project ?? '', [c]);
    }
    const rank = (list: Container[]) => (list.some(up) ? 0 : 1);
    const sorted = [...groups].sort(
      ([a, x], [b, y]) => +!a - +!b || rank(x) - rank(y) || a.localeCompare(b),
    );
    return sorted.flatMap(([project, list]): Item[] => [
      ...(project || groups.size > 1
        ? [{ key: `p:${project}`, heading: project || 'Other containers' }]
        : []),
      ...list
        .sort((a, b) => +up(b) - +up(a) || a.name.localeCompare(b.name))
        .map((container) => ({ key: container.id, container })),
    ]);
  });
  const chosen = $derived(all.filter((c) => page.selected.has(c.id)));

  let renaming = $state.raw<Container>();
  let newName = $state('');
  function rename() {
    const c = renaming;
    if (!c || !validName(newName)) return;
    renaming = undefined;
    void page.act({ action: 'rename', id: c.id, name: newName }, [`c:${c.id}`]);
  }
  const one = (action: string, c: Container) =>
    void page.act({ action, id: c.id }, [`c:${c.id}`]);
  const bulk = (verb: string) =>
    void page.act(
      { action: 'bulk', verb, ids: chosen.map((c) => c.id) },
      chosen.map((c) => `c:${c.id}`),
    );
  const live = (c: Container) => up(c) || c.state === 'paused';
  function remove(list: Container[]) {
    const running = list.some(live);
    void page.ask(
      {
        action: 'remove',
        kind: 'container',
        ids: list.map((c) => c.id),
        force: running,
        volumes: false,
      },
      list.map((c) => `c:${c.id}`),
      plain(list[0].name, 128),
      running,
    );
  }
  function menu(c: Container): MenuItem[] {
    const blocked = page.busy(`c:${c.id}`);
    const stopped = up(c) ? undefined : 'The container is not running.';
    const item = (
      label: string,
      run: () => void,
      more: Partial<Exclude<MenuItem, 'separator'>> = {},
    ): MenuItem => ({
      label,
      run,
      disabled: blocked || undefined,
      ...more,
    });
    return [
      item('Restart', () => one('restart', c)),
      c.state === 'paused'
        ? item('Unpause', () => one('unpause', c))
        : item('Pause', () => one('pause', c), { reason: stopped }),
      item('Rename…', () => {
        newName = c.name;
        renaming = c;
      }),
      'separator',
      item(
        'Kill…',
        () =>
          void page.ask(
            { action: 'kill', id: c.id },
            [`c:${c.id}`],
            plain(c.name, 128),
          ),
        { danger: true, reason: live(c) ? undefined : stopped },
      ),
      item('Remove…', () => remove([c]), { danger: true }),
      'separator',
      item('Diagnose with AI', () => void page.diagnose(c.id)),
    ];
  }
</script>

<ObjectList
  {page}
  tab="containers"
  label="containers"
  {items}
  all={all.length}
  matched={shown.length}
  hidden={found.length - shown.length}
  key={(item: Item) => item.key}
  text={(item: Item) => item.heading ?? item.container.name}
  empty="No containers yet. Open a Compose file, or start one from a terminal."
  running
>
  {#snippet tools()}
    {#if chosen.length}
      <div class="bulk" role="group" aria-label="Selected containers">
        <span>{chosen.length} selected</span>
        <Button size="sm" onclick={() => bulk('start')}>Start</Button>
        <Button size="sm" onclick={() => bulk('stop')}>Stop</Button>
        <Button size="sm" onclick={() => bulk('restart')}>Restart</Button>
        <Button size="sm" onclick={() => remove(chosen)}>Remove…</Button>
      </div>
    {/if}
  {/snippet}
  {#snippet row(item: Item)}
    {#if item.heading !== undefined}
      <h2>{plain(item.heading, 128)}</h2>
    {:else}
      {const c = $derived(item.container)}
      {const name = $derived(plain(c.name, 128))}
      {const busy = $derived(page.busy(`c:${c.id}`))}
      {const samples = $derived(
        // Without the stream the last figures are old.
        c.state === 'running' && !page.stats.error ? page.stats.of(c.id) : [],
      )}
      {const now = $derived(samples.at(-1))}
      <article class="row">
        <Checkbox
          aria-label="Select {name}"
          label=""
          bind:checked={
            () => page.selected.has(c.id),
            (on) => (on ? page.selected.add(c.id) : page.selected.delete(c.id))
          }
        />
        <span class="state">
          <StatusDot state={tones[c.state] ?? 'off'} label={c.state} />
          {#if c.health}
            <Badge tone={c.health === 'unhealthy' ? 'bad' : 'neutral'}>
              {c.health}
            </Badge>
          {/if}
        </span>
        <span class="what">
          <button
            type="button"
            class="open"
            onclick={() => page.open(c.id, name)}
          >
            <strong>{name}</strong>
          </button>
          <small title={plain(c.status)}>
            {plain(c.image, 200)} · {plain(c.status, 120)}
          </small>
          {#if c.ports.length}
            <small class="ports">
              {c.ports
                .map((p) =>
                  plain(p.host ? `${p.host}→${p.container}` : p.container, 80),
                )
                .join(', ')}
            </small>
          {/if}
        </span>
        {#if now}
          <span class="load">
            <Chart small values={samples.map((s) => s.cpu)} max={100} />
            <small>{now.cpu.toFixed(1)}% · {bytes(now.memory[0])}</small>
          </span>
        {/if}
        <span class="actions">
          {#if c.state === 'paused'}
            <Button
              size="sm"
              icon={Play}
              {busy}
              onclick={() => one('unpause', c)}
            >
              Unpause
            </Button>
          {:else if up(c)}
            <Button
              size="sm"
              icon={Square}
              {busy}
              onclick={() => one('stop', c)}
            >
              Stop
            </Button>
          {:else}
            <Button
              size="sm"
              icon={Play}
              {busy}
              onclick={() => one('start', c)}
            >
              Start
            </Button>
          {/if}
          <Button
            size="sm"
            variant="ghost"
            icon={ScrollText}
            onclick={() => page.open(c.id, name)}
          >
            Logs
          </Button>
          {#if page.shells}
            <Button
              size="sm"
              variant="ghost"
              icon={SquareTerminal}
              busy={page.busy(`x:${c.id}`)}
              disabled={c.state !== 'running' || undefined}
              reason={c.state === 'running'
                ? undefined
                : 'The container is not running.'}
              onclick={() => void page.shell(c.id)}
            >
              Terminal
            </Button>
          {/if}
          <Menu label="Actions for {name}" items={() => menu(c)}>
            {#snippet trigger(props)}
              <Button
                size="sm"
                variant="ghost"
                iconOnly
                icon={EllipsisVertical}
                label="Actions for {name}"
                {...props}
              />
            {/snippet}
          </Menu>
        </span>
      </article>
    {/if}
  {/snippet}
</ObjectList>

<Dialog
  open={!!renaming}
  title="Rename {plain(renaming?.name ?? '', 128)}"
  onclose={() => (renaming = undefined)}
>
  <Field
    label="New name"
    error={newName && !validName(newName)
      ? 'Use letters, digits, ".", "_" and "-".'
      : undefined}
  >
    {#snippet children(control)}
      <TextInput {...control} bind:value={newName} onenter={rename} />
    {/snippet}
  </Field>
  {#snippet footer()}
    <Button onclick={() => (renaming = undefined)}>Cancel</Button>
    <Button
      variant="primary"
      disabled={!validName(newName) || undefined}
      onclick={rename}
    >
      Rename
    </Button>
  {/snippet}
</Dialog>

<style>
  h2 {
    margin: 0;
    padding: var(--s-4) var(--s-2) var(--s-2);
    color: var(--c-text-2);
    font: var(--fw-strong) var(--fs-strong) / var(--lh-strong) var(--font-mono);
    overflow-wrap: anywhere;
  }
  .row {
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    gap: var(--s-2) var(--s-4);
    padding: var(--s-3) var(--s-2);
    border-bottom: var(--border-width) solid var(--c-line);
  }
  .state {
    display: inline-flex;
    flex-wrap: wrap;
    gap: var(--s-2);
    min-width: 7rem;
  }
  .what {
    flex: 1 1 14rem;
    min-width: 0;
    overflow-wrap: anywhere;
  }
  strong,
  small {
    display: block;
  }
  .open {
    display: block;
    margin: 0;
    padding: 0;
    border: 0;
    background: none;
    color: inherit;
    font: inherit;
    text-align: start;
    cursor: pointer;
  }
  .open:hover strong {
    text-decoration: underline;
  }
  .load {
    display: inline-flex;
    align-items: center;
    gap: var(--s-2);
  }
  small {
    color: var(--c-text-2);
  }
  .actions,
  .bulk {
    display: inline-flex;
    flex-wrap: wrap;
    align-items: center;
    gap: var(--s-2);
  }
</style>
