<svelte:options runes />

<script lang="ts">
  import {
    ArrowDownUp,
    Download,
    Ellipsis,
    FoldVertical,
    ListFilter,
    Plus,
    RotateCcw,
    Search,
    Server,
    UnfoldVertical,
  } from '@lucide/svelte';
  import Button from '../lib/Button.svelte';
  import Checkbox from '../lib/Checkbox.svelte';
  import EmptyState from '../lib/EmptyState.svelte';
  import Menu from '../lib/Menu.svelte';
  import Select from '../lib/Select.svelte';
  import Skeleton from '../lib/Skeleton.svelte';
  import TextInput from '../lib/TextInput.svelte';
  import type { Host, Session } from '../types';
  import HostTree from './HostTree.svelte';
  import {
    folderCounts,
    indexHosts,
    SORTS,
    sortHosts,
    treeRows,
    type Sort,
  } from './model';
  import { prefs, savePrefs, setFolder } from './prefs.svelte';

  let {
    query = $bindable(),
    hosts,
    sessions,
    busy,
    loading,
    loaded,
    menuFor,
    onadd,
    onimport,
    onconnect,
    onmenu,
    onreset,
  }: {
    query: string;
    hosts: Host[];
    sessions: Session[];
    busy: boolean;
    loading: boolean;
    loaded: boolean;
    menuFor?: string;
    onadd: () => void;
    onimport: () => void;
    onconnect: (host: Host) => void;
    onmenu: (host: Host, at: HTMLElement | { x: number; y: number }) => void;
    onreset: () => void;
  } = $props();

  let filters = $state(false);

  // Each step only when what it reads changes, so typing only filters.
  const entries = $derived(indexHosts(hosts));
  const sorted = $derived(sortHosts(entries, prefs.sort));
  const counts = $derived(folderCounts(entries));
  const tags = $derived([...new Set(entries.flatMap((e) => e.tags))].sort());
  // A remembered tag that no host has any more filters nothing.
  const tag = $derived(tags.includes(prefs.tag) ? prefs.tag : '');
  const needle = $derived(query.toLowerCase());
  const visible = $derived(
    sorted.filter(
      (e) =>
        (!prefs.pinnedOnly || e.pinned) &&
        (!tag || e.tags.includes(tag)) &&
        e.text.includes(needle),
    ),
  );
  // A search shows what it found, also in closed folders.
  const isOpen = (path: string) => !!needle || prefs.open.has(path);
  const rows = $derived(treeRows(visible, counts, isOpen));

  const states = $derived.by(() => {
    const rank = { off: 0, bad: 1, busy: 2, on: 3 };
    const map = new Map<
      string,
      { dot: 'on' | 'busy' | 'bad' | 'off'; label: string }
    >();
    for (const { host, quick, status } of sessions) {
      if (quick) continue;
      const next =
        status === 'Terminal open'
          ? ({ dot: 'on', label: 'Connected' } as const)
          : status === 'Connection lost' || status === 'Unavailable'
            ? ({ dot: 'bad', label: 'Connection lost' } as const)
            : status === 'Disconnected'
              ? ({ dot: 'off', label: 'Disconnected' } as const)
              : ({ dot: 'busy', label: 'Connecting' } as const);
      const before = map.get(host.id);
      if (!before || rank[next.dot] > rank[before.dot]) map.set(host.id, next);
    }
    return map;
  });

  function filterChange(change: () => void) {
    change();
    savePrefs();
  }
  function clearFilters() {
    filterChange(() => {
      prefs.pinnedOnly = false;
      prefs.tag = '';
    });
  }
  function foldAll(open: boolean) {
    prefs.open.clear();
    if (open) for (const path of counts.keys()) prefs.open.add(path);
    savePrefs();
  }
</script>

<div class="tools">
  <TextInput
    id="host-search"
    class="search"
    size="sm"
    prefix={Search}
    clearable
    aria-label="Search hosts"
    placeholder="Search hosts…"
    bind:value={query}
  />
  <Button
    iconOnly
    size="sm"
    variant="ghost"
    icon={ArrowDownUp}
    label={`Sort hosts: ${SORTS[prefs.sort]}`}
    onclick={() =>
      filterChange(() => (prefs.sort = ((prefs.sort + 1) % 3) as Sort))}
  />
  <Button
    iconOnly
    size="sm"
    variant={prefs.pinnedOnly || tag ? 'secondary' : 'ghost'}
    icon={ListFilter}
    label="Filter hosts"
    expanded={filters}
    onclick={() => (filters = !filters)}
  />
  <Menu
    label="More host actions"
    placement="bottom-end"
    items={() => [
      { label: 'Import Termix', icon: Download, disabled: busy, run: onimport },
      {
        label: 'Expand all folders',
        icon: UnfoldVertical,
        run: () => foldAll(true),
      },
      {
        label: 'Collapse all folders',
        icon: FoldVertical,
        run: () => foldAll(false),
      },
      { label: 'Reset sidebar width', icon: RotateCcw, run: onreset },
    ]}
  >
    {#snippet trigger(props)}
      <Button
        {...props}
        iconOnly
        size="sm"
        variant="ghost"
        icon={Ellipsis}
        label="More host actions"
      />
    {/snippet}
  </Menu>
  <Button
    iconOnly
    size="sm"
    icon={Plus}
    label="Add host"
    disabled={busy}
    onclick={onadd}
  />
</div>
{#if filters}<div class="filter-panel">
    <Checkbox
      label="Pinned hosts only"
      checked={prefs.pinnedOnly}
      onchange={(checked) => filterChange(() => (prefs.pinnedOnly = checked))}
    />
    <Select
      size="sm"
      aria-label="Filter by tag"
      bind:value={() => tag, (value) => filterChange(() => (prefs.tag = value))}
      options={[
        { value: '', label: 'All tags' },
        ...tags.map((t) => ({ value: t, label: t })),
      ]}
    />
    {#if prefs.pinnedOnly || tag}<Button
        size="sm"
        variant="ghost"
        onclick={clearFilters}
      >
        Clear filters
      </Button>{/if}
  </div>{/if}
<div class="host-list">
  {#if !loaded && !hosts.length}
    <!-- Never the empty state before the hosts are here. -->
    {#if loading}<Skeleton label="Loading hosts…" />{:else}<EmptyState
        title="Hosts are not loaded."
      />{/if}
  {:else if !hosts.length}
    <EmptyState icon={Server} title="Your hosts, organized.">
      Add an SSH host with the Add host button above, or bring your hosts over
      from Termix.
    </EmptyState>
  {:else if !visible.length}
    <EmptyState icon={Search} title="No matching hosts">
      Try another name, address, folder or tag.
      {#snippet actions()}
        <Button
          size="sm"
          onclick={() => {
            query = '';
            clearFilters();
          }}
        >
          Clear search and filters
        </Button>
      {/snippet}
    </EmptyState>
  {:else}
    <HostTree
      {rows}
      {isOpen}
      {states}
      {busy}
      {menuFor}
      ontoggle={(path, open) => !needle && setFolder(path, open)}
      {onconnect}
      {onmenu}
    />
  {/if}
</div>
<footer class="sidebar-footer">
  {loaded ? `${hosts.length} ${hosts.length === 1 ? 'host' : 'hosts'}` : ''}
</footer>

<style>
  .tools {
    display: flex;
    align-items: center;
    gap: var(--s-2);
    padding: var(--s-3) var(--s-3);
    border-bottom: var(--border-width) solid var(--c-line);
  }
  .tools :global(.search) {
    flex: 1;
    min-width: 2.5rem;
  }
  .filter-panel {
    display: flex;
    flex-direction: column;
    gap: var(--s-4);
    padding: var(--s-5);
    border-bottom: var(--border-width) solid var(--c-line);
    background: var(--c-panel);
  }
  .host-list {
    flex: 1;
    min-height: 0;
    overflow: auto;
  }
  .sidebar-footer {
    display: flex;
    align-items: center;
    min-height: 1.75rem;
    padding: 0 var(--s-5);
    border-top: var(--border-width) solid var(--c-line);
    color: var(--c-text-3);
    font: var(--fw-caption) var(--fs-caption) / var(--lh-caption)
      var(--font-mono);
  }
</style>
