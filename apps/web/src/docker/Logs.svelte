<script lang="ts">
  import { untrack } from 'svelte';
  import Button from '../lib/Button.svelte';
  import Checkbox from '../lib/Checkbox.svelte';
  import Select from '../lib/Select.svelte';
  import TextInput from '../lib/TextInput.svelte';
  import { toast } from '../lib/toast.svelte';
  import SshActions from '../SshActions.svelte';
  import { KEPT, LogView, TAILS, type Line } from './log-view.svelte';
  import type { DockerPage } from './page.svelte';

  let { page, ids, name }: { page: DockerPage; ids: string[]; name: string } =
    $props();

  // One view for its containers: the parent gives others a new component.
  const view = untrack(() => new LogView(page, ids));
  // A hidden page holds no stream. It reads again when it is shown.
  $effect(() => {
    if (!page.watching) return;
    untrack(() => view.restart());
    return () => view.stop();
  });

  let search = $state(''),
    matchCase = $state(false),
    source = $state('all'),
    times = $state(false);
  /** The lines as they were when the view was paused. */
  let paused = $state.raw<{ lines: Line[]; total: number }>();
  // Another tail or a new stream: the paused lines are not of this one.
  view.oncleared = () => {
    paused = undefined;
    atEnd = true;
  };

  const lines = $derived.by(() => {
    void view.version;
    const all = paused?.lines ?? view.lines;
    const text = matchCase ? search : search.toLowerCase();
    if (!text && source === 'all') return all.slice();
    return all.filter(
      (line) =>
        (source === 'all' || line.err === (source === 'e')) &&
        (!text ||
          (matchCase ? line.text : line.text.toLowerCase()).includes(text)),
    );
  });
  const counts = $derived.by(() => {
    void view.version;
    return {
      fresh: paused ? view.total - paused.total : 0,
      skipped: view.skipped,
      dropped: view.dropped,
    };
  });

  // Only the lines in sight are in the page.
  let box = $state<HTMLDivElement>();
  let probe = $state(0),
    height = $state(0),
    top = $state(0);
  /** Stays at the newest line until the user scrolls away from it. */
  let atEnd = true;
  const size = $derived(probe || 20);
  const start = $derived(Math.max(0, Math.floor(top / size) - 10));
  const shown = $derived(
    lines.slice(start, start + Math.ceil(height / size) + 20),
  );
  function scrolled() {
    if (!box) return;
    top = box.scrollTop;
    atEnd = box.scrollHeight - box.scrollTop - box.clientHeight < size * 2;
  }
  $effect(() => {
    void lines;
    void size;
    if (box && atEnd) {
      box.scrollTop = box.scrollHeight;
      top = box.scrollTop;
    }
  });

  const written = (line: Line) =>
    `${times && line.time ? `${line.time} ` : ''}${line.name ? `${line.name} | ` : ''}${line.text}`;
  const text = () => lines.map((line) => `${written(line)}\n`).join('');
  async function copy() {
    try {
      await navigator.clipboard.writeText(text());
      toast({ text: 'Logs copied', tone: 'ok' });
    } catch {
      toast({ text: 'Could not copy. Clipboard unavailable.', tone: 'bad' });
    }
  }
  function save() {
    const url = URL.createObjectURL(new Blob([text()], { type: 'text/plain' }));
    const link = document.createElement('a');
    link.href = url;
    link.download = `${name.replace(/[^A-Za-z0-9_.-]+/g, '-') || 'container'}.log`;
    link.click();
    setTimeout(() => URL.revokeObjectURL(url), 1000);
  }
</script>

<div class="logs">
  <div class="tools">
    <Checkbox
      label="Follow"
      bind:checked={
        () => view.following,
        (on) => {
          view.following = on;
          view.restart();
        }
      }
    />
    <Button
      size="sm"
      pressed={!!paused}
      onclick={() => {
        paused = paused
          ? undefined
          : { lines: view.lines.slice(), total: view.total };
        atEnd = true;
      }}
    >
      Pause
    </Button>
    <Checkbox label="Timestamps" bind:checked={times} />
    <Select
      aria-label="Tail size"
      size="sm"
      options={TAILS.map((n) => ({
        value: String(n),
        label: `Last ${n.toLocaleString()} lines`,
      }))}
      bind:value={
        () => String(view.tail),
        (value) => {
          view.tail = Number(value);
          view.restart();
        }
      }
    />
    <Select
      aria-label="Stream"
      size="sm"
      options={[
        { value: 'all', label: 'All output' },
        { value: 'o', label: 'Standard output' },
        { value: 'e', label: 'Errors' },
      ]}
      bind:value={source}
    />
    <Button size="sm" onclick={copy}>Copy</Button>
    <Button size="sm" onclick={save}>Save…</Button>
  </div>
  <div class="tools">
    <div class="search">
      <TextInput
        type="search"
        size="sm"
        aria-label="Search logs"
        placeholder="Search"
        clearable
        bind:value={search}
      />
    </div>
    <Checkbox label="Match case" bind:checked={matchCase} />
    {#if search}<span role="status">
        {lines.length.toLocaleString()} matching lines
      </span>{/if}
    {#if counts.fresh}<span class="note">
        Paused · {counts.fresh.toLocaleString()} new lines
      </span>{/if}
  </div>
  {#if counts.skipped}
    <p class="note">{counts.skipped.toLocaleString()} lines skipped</p>
  {/if}
  {#if counts.dropped}
    <p class="note">
      Only the last {KEPT.toLocaleString()} lines are kept.
    </p>
  {/if}
  <!-- svelte-ignore a11y_no_noninteractive_tabindex -->
  <div
    class="output"
    role="log"
    aria-live="off"
    aria-label="Log output"
    tabindex="0"
    bind:this={box}
    bind:clientHeight={height}
    onscroll={scrolled}
  >
    <div class="probe" bind:clientHeight={probe} aria-hidden="true">M</div>
    <div
      style:padding-top="{start * size}px"
      style:padding-bottom="{Math.max(0, lines.length - start - shown.length) *
        size}px"
    >
      {#each shown as line (line.n)}
        <div class={['line', { err: line.err }]}>{written(line)}</div>
      {/each}
    </div>
  </div>
  {#if view.ended}
    <p class="note" role="status">{view.ended.text}</p>
    {#if view.ended.failed}
      <SshActions
        code={view.ended.failed.code}
        hostKey={view.ended.failed.hostKey}
        onsignin={() => view.restart()}
        onretry={() => view.restart()}
      />
      <Button size="sm" onclick={() => view.restart()}>Retry</Button>
    {/if}
  {/if}
</div>

<style>
  .logs {
    display: flex;
    flex-direction: column;
    flex: 1;
    gap: var(--s-3);
    min-height: 0;
  }
  .tools {
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    gap: var(--s-3);
  }
  .search {
    flex: 0 1 14rem;
  }
  .output {
    position: relative;
    flex: 1;
    min-height: 12rem;
    overflow: auto;
    border: var(--border-width) solid var(--c-line);
    font-family: var(--font-mono);
    line-height: 1.5;
  }
  .probe {
    position: absolute;
    visibility: hidden;
  }
  .line {
    width: max-content;
    padding: 0 var(--s-2);
    white-space: pre;
  }
  .err {
    color: var(--c-bad, var(--c-text));
  }
  .note {
    margin: 0;
    color: var(--c-text-2);
  }
</style>
