<svelte:options runes />

<script lang="ts">
  import {
    ChevronDown,
    ChevronRight,
    Ellipsis,
    Folder,
    Pin,
  } from '@lucide/svelte';
  import Button from '../lib/Button.svelte';
  import StatusDot from '../lib/StatusDot.svelte';
  import VirtualList from '../lib/VirtualList.svelte';
  import type { Host } from '../types';
  import type { Row } from './model';

  type State = { dot: 'on' | 'busy' | 'bad' | 'off'; label: string };
  let {
    rows,
    isOpen,
    states,
    busy,
    menuFor,
    ontoggle,
    onconnect,
    onmenu,
  }: {
    rows: Row[];
    isOpen: (path: string) => boolean;
    /** Only hosts with a session have one. */
    states: Map<string, State>;
    busy: boolean;
    /** The host whose menu is open. */
    menuFor?: string;
    ontoggle: (path: string, open: boolean) => void;
    onconnect: (host: Host) => void;
    /** At a button, which toggles it, or at a point. */
    onmenu: (host: Host, at: HTMLElement | { x: number; y: number }) => void;
  } = $props();

  let active = $state<string>();
  const key = (row: Row) =>
    row.type === 'folder' ? `f:${row.path}` : `h:${row.entry.host.id}`;
  const folderName = (path: string) => path.slice(path.lastIndexOf('/') + 1);
  const indent = (depth: number) => `${Math.min(depth, 5) * 12 + 8}px`;
  const destination = (h: Host) =>
    `${h.username}@${h.address}${h.port !== 22 ? `:${h.port}` : ''}`;
  function activate(row: Row) {
    if (row.type === 'folder') ontoggle(row.path, !isOpen(row.path));
    else if (!busy) onconnect(row.entry.host);
  }
</script>

<VirtualList
  as="tree"
  label="Saved hosts"
  items={rows}
  {key}
  bind:active
  height={(row: Row) => (row.type === 'host' ? 52 : 32)}
  level={(row: Row) => row.depth + 1}
  expanded={(row: Row) =>
    row.type === 'folder' ? isOpen(row.path) : undefined}
  text={(row: Row) =>
    row.type === 'folder' ? folderName(row.path) : row.entry.name}
  activateOn="click"
  ontoggle={(row: Row, open: boolean) =>
    row.type === 'folder' && ontoggle(row.path, open)}
  onactivate={activate}
  oncontext={(row: Row, at: { x: number; y: number }) =>
    row.type === 'host' && onmenu(row.entry.host, at)}
>
  {#snippet row(item: Row)}
    {#if item.type === 'folder'}
      <button
        type="button"
        class="folder-row"
        style:padding-left={indent(item.depth)}
        aria-label={`${isOpen(item.path) ? 'Collapse' : 'Expand'} folder ${item.path}`}
        aria-expanded={isOpen(item.path)}
        onclick={() => ontoggle(item.path, !isOpen(item.path))}
      >
        {#if isOpen(item.path)}<ChevronDown size={14} />{:else}<ChevronRight
            size={14}
          />{/if}<Folder size={16} />
        <span class="name">{folderName(item.path)}</span>
        <span class="count">{item.count}</span>
      </button>
    {:else}
      <div class="host-card" style:padding-left={indent(item.depth)}>
        <button
          type="button"
          class="host-main"
          aria-label={`Connect to ${item.entry.name}`}
          title={destination(item.entry.host)}
          disabled={busy}
          onclick={() => onconnect(item.entry.host)}
        >
          <span class="line">
            {#if states.has(item.entry.host.id)}<StatusDot
                state={states.get(item.entry.host.id)!.dot}
                label={states.get(item.entry.host.id)!.label}
                hideLabel
              />{/if}
            <span class="name">{item.entry.name}</span>
            {#if item.entry.pinned}<Pin size={12} aria-label="Pinned" />{/if}
          </span>
          <span class="line second">
            <span class="address">{destination(item.entry.host)}</span>
            {#if item.entry.tags.length}<span class="tags">
                {item.entry.tags.join(', ')}
              </span>{/if}
          </span>
        </button>
        <Button
          iconOnly
          variant="ghost"
          size="sm"
          icon={Ellipsis}
          label={`Actions for ${item.entry.name}`}
          aria-haspopup="menu"
          expanded={menuFor === item.entry.host.id}
          onclick={(event) =>
            onmenu(item.entry.host, event.currentTarget as HTMLButtonElement)}
        />
      </div>
    {/if}
  {/snippet}
</VirtualList>

<style>
  .folder-row,
  .host-main {
    min-width: 0;
    margin: 0;
    border: 0;
    border-radius: 0;
    background: none;
    color: var(--c-text);
    font: var(--fw-body) var(--fs-body) / var(--lh-body) var(--font-mono);
    text-align: start;
  }
  /* The row shows hover. */
  .folder-row:not(:disabled):hover,
  .host-main:not(:disabled):hover {
    background: none;
  }
  .folder-row {
    display: flex;
    align-items: center;
    gap: var(--s-3);
    width: 100%;
    height: 100%;
    padding: 0 var(--s-5) 0 0;
    color: var(--c-text-2);
  }
  .host-card {
    display: flex;
    align-items: center;
    gap: var(--s-2);
    height: 100%;
    padding-right: var(--s-3);
  }
  .host-main {
    display: flex;
    flex: 1;
    flex-direction: column;
    justify-content: center;
    align-self: stretch;
    padding: 0;
  }
  .line {
    display: flex;
    align-items: center;
    gap: var(--s-3);
    max-width: 100%;
    min-width: 0;
  }
  .name {
    overflow: hidden;
    color: var(--c-text);
    font-weight: var(--fw-strong);
    text-overflow: ellipsis;
    white-space: nowrap;
  }
  .second {
    justify-content: space-between;
    width: 100%;
    color: var(--c-text-2);
    font: var(--fw-caption) var(--fs-caption) / var(--lh-caption)
      var(--font-mono);
  }
  .address,
  .tags {
    min-width: 0;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }
  .address {
    flex: 0 1 auto;
  }
  .tags {
    flex: 0 10 auto;
    color: var(--c-text-3);
  }
  .count {
    margin-left: auto;
    color: var(--c-text-3);
    font: var(--fw-caption) var(--fs-caption) / var(--lh-caption)
      var(--font-mono);
  }
</style>
