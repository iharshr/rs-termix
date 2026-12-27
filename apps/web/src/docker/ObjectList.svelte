<script lang="ts" generics="T">
  // A list of one tab: its filter and the states of loading, empty and no match.
  import type { Snippet } from 'svelte';
  import Button from '../lib/Button.svelte';
  import Checkbox from '../lib/Checkbox.svelte';
  import EmptyState from '../lib/EmptyState.svelte';
  import Skeleton from '../lib/Skeleton.svelte';
  import TextInput from '../lib/TextInput.svelte';
  import VirtualList from '../lib/VirtualList.svelte';
  import { plain } from '../lib/format';
  import { slow } from '../lib/slow.svelte';
  import { count, type Tab } from './api';
  import type { DockerPage } from './page.svelte';

  let {
    page,
    tab,
    label,
    items,
    all,
    matched,
    hidden = 0,
    key,
    text,
    empty,
    running = false,
    row,
    tools,
  }: {
    page: DockerPage;
    tab: Tab;
    label: string;
    /** The rows to show, headings included. */
    items: T[];
    /** How many objects there are, and how many of them are shown. */
    all: number;
    matched: number;
    /** Left out by "Running only". */
    hidden?: number;
    key: (item: T) => string;
    text: (item: T) => string;
    empty: string;
    /** Whether "Running only" applies. */
    running?: boolean;
    row: Snippet<[item: T]>;
    tools?: Snippet;
  } = $props();

  const data = $derived(page.data[tab]);
  const failed = $derived(page.failed[tab]);
  const waiting = slow(() => !page.data[tab] && !!page.loading[tab]);
  const filter = $derived(page.filters[tab] ?? '');
</script>

<div class="object-list">
  <div class="filters">
    <div class="filter">
      <TextInput
        type="search"
        aria-label="Filter {label}"
        placeholder="Filter"
        size="sm"
        clearable
        bind:value={() => filter, (value) => (page.filters[tab] = value)}
      />
    </div>
    {#if running}
      <Checkbox label="Running only" bind:checked={page.runningOnly} />
    {/if}
    {@render tools?.()}
    {#if page.loading[tab] && data}<span class="note" role="status">
        Refreshing…
      </span>{/if}
  </div>
  {#if data?.total && data.total > all}
    <p class="note">
      Showing {all.toLocaleString()} of {data.total.toLocaleString()}
    </p>
  {/if}
  {#if data?.skipped}
    <p class="note">{count(data.skipped, 'line')} could not be read.</p>
  {/if}
  {#if !data}
    {#if waiting.current !== 'none'}
      <Skeleton rows={5} label="Loading {label}" />
      {#if waiting.current === 'message'}<p class="note" role="status">
          Still working…
        </p>{/if}
    {/if}
  {:else if matched}
    <div class={['rows', { stale: failed }]}>
      <VirtualList
        {items}
        {key}
        {text}
        {label}
        {row}
        as="grid"
        height={() => undefined}
        estimate={52}
      />
    </div>
    {#if hidden}
      <p class="note">
        {count(hidden, 'stopped container')}
        {hidden === 1 ? 'is' : 'are'} hidden
      </p>
    {/if}
  {:else if hidden}
    <EmptyState
      title="{count(hidden, 'stopped container')} {hidden === 1
        ? 'is'
        : 'are'} hidden"
      compact
    >
      {#snippet actions()}
        <Button onclick={() => (page.runningOnly = false)}>Show all</Button>
      {/snippet}
    </EmptyState>
  {:else if filter && all}
    <EmptyState title="No items match {plain(filter, 80)}" compact>
      {#snippet actions()}
        <Button onclick={() => (page.filters[tab] = '')}>Clear filter</Button>
      {/snippet}
    </EmptyState>
  {:else if !failed}
    <EmptyState title={empty} compact />
  {/if}
</div>

<style>
  .object-list {
    display: flex;
    flex-direction: column;
    flex: 1;
    min-height: 0;
    min-width: 0;
    gap: var(--s-3);
  }
  .filters {
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    gap: var(--s-4);
  }
  .filter {
    flex: 0 1 16rem;
  }
  .rows {
    flex: 1;
    min-height: 12rem;
  }
  .stale {
    opacity: 0.55;
  }
  .note {
    margin: 0;
    color: var(--c-text-2);
  }
</style>
