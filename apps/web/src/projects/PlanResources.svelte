<script lang="ts">
  import {
    ArrowRightLeft,
    CircleHelp,
    Download,
    Eye,
    Pencil,
    Plus,
    RefreshCw,
    Trash2,
  } from '@lucide/svelte';
  import { plain } from '../lib/format';
  import VirtualList from '../lib/VirtualList.svelte';
  import { resourceName, sorted, type Resource } from './api';

  let { resources }: { resources: Resource[] } = $props();
  const marks = {
    create: [Plus, 'add'],
    update: [Pencil, 'change'],
    replace: [RefreshCw, 'replace'],
    delete: [Trash2, 'destroy'],
    read: [Eye, 'read'],
    import: [Download, 'import'],
    move: [ArrowRightLeft, 'move'],
  } as const;
  const mark = (action: string) =>
    marks[action as keyof typeof marks] ?? [CircleHelp, 'other'];
  const rows = $derived(
    sorted(resources).map((row, index) => {
      const [icon, word] = mark(row.action);
      return { ...row, index, icon, word };
    }),
  );
  const attributes = (row: Resource) =>
    row.attributes.map((name) => plain(name, 130)).join(', ');
</script>

{#snippet line(row: (typeof rows)[number])}
  <div class="resource" data-action={row.action}>
    <span class="mark">
      <row.icon size={14} aria-hidden="true" />{row.word}
    </span>
    <code>{resourceName(row)}</code>
    {#if row.attributes.length}<span class="attributes" title={attributes(row)}>
        {attributes(row)}
      </span>{/if}
  </div>
{/snippet}

{#if rows.length > 100}
  <div class="long">
    <VirtualList
      items={rows}
      key={(row) => String(row.index)}
      height={36}
      label="Plan resources"
      as="list"
    >
      {#snippet row(item)}{@render line(item)}{/snippet}
    </VirtualList>
  </div>
{:else if rows.length}
  <ul aria-label="Plan resources">
    {#each rows as row (row.index)}<li>{@render line(row)}</li>{/each}
  </ul>
{/if}

<style>
  ul {
    list-style: none;
    margin: var(--s-4) 0 0;
    padding: 0;
  }
  li {
    border-top: var(--border-width) solid var(--c-line);
    padding: var(--s-3) 0;
  }
  .long {
    height: 20rem;
    display: flex;
    flex-direction: column;
    margin-top: var(--s-4);
  }
  .long .resource {
    flex-wrap: nowrap;
    white-space: nowrap;
    overflow: hidden;
  }
  .resource {
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    gap: var(--s-2) var(--s-5);
    min-width: 0;
  }
  .mark {
    display: inline-flex;
    align-items: center;
    gap: var(--s-3);
    min-width: 6rem;
  }
  [data-action='create'] .mark {
    color: var(--c-ok);
  }
  [data-action='update'] .mark {
    color: var(--c-info);
  }
  [data-action='replace'] .mark {
    color: var(--c-warn);
  }
  [data-action='delete'] .mark {
    color: var(--c-bad);
  }
  code {
    min-width: 0;
    overflow-wrap: anywhere;
  }
  .attributes {
    min-width: 0;
    overflow: hidden;
    text-overflow: ellipsis;
    color: var(--c-text-2);
    font-size: var(--fs-caption);
  }
</style>
