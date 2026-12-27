<script lang="ts">
  // The entries of one folder. Its keys work only while the focus is inside.
  import { tick, type Snippet } from 'svelte';
  import {
    ArrowDown,
    ArrowUp,
    File as FileIcon,
    FileQuestion,
    Folder as FolderIcon,
    Link,
  } from '@lucide/svelte';
  import VirtualList from '../lib/VirtualList.svelte';
  import { bytes, dateTime } from '../lib/format';
  import { contextTarget, type Point } from '../lib/menu-state.svelte';
  import { permissions, shown, type Row } from './api';
  import type { Column, Folder } from './folder.svelte';

  let {
    folder,
    cut,
    opening,
    over,
    renaming = $bindable(),
    empty,
    onopen,
    onmenu,
    onfoldermenu,
    onrename,
    onkey,
    ondrag,
  }: {
    folder: Folder;
    /** Keys of the rows that were cut. */
    cut: Set<string>;
    /** The key of the folder being opened. */
    opening?: string;
    /** The key of the folder that a drag is over. */
    over?: string;
    renaming?: { key: string; draft: string; busy: boolean };
    /** Why there are no rows. */
    empty: Snippet;
    onopen: (row: Row) => void;
    onmenu: (row: Row, at: Point) => void;
    onfoldermenu: (at: Point) => void;
    /** Enter in the rename field. */
    onrename: () => void;
    /** A key that the list itself does not use. */
    onkey: (event: KeyboardEvent) => void;
    /** A row is being dragged. */
    ondrag: (row: Row, data: DataTransfer) => void;
  } = $props();

  let list = $state<{
    focus: () => void;
    scrollToKey: (key: string) => void;
  }>();
  export function focus(key?: string) {
    if (key) folder.active = key;
    void tick().then(() => list?.focus());
  }

  const columns: [Column, string][] = [
    ['name', 'Name'],
    ['size', 'Size'],
    ['modified', 'Modified'],
    ['mode', 'Permissions'],
  ];
  function order(by: Column) {
    const { sort } = folder;
    folder.sort = { by, up: sort.by === by ? !sort.up : true };
  }

  // The name without its extension is what is usually typed over.
  function stem(input: HTMLInputElement) {
    const dot = input.value.lastIndexOf('.');
    input.focus();
    input.setSelectionRange(0, dot > 0 ? dot : input.value.length);
  }
  function renameKey(event: KeyboardEvent) {
    if (event.isComposing) return;
    if (event.key === 'Escape') {
      event.preventDefault();
      event.stopPropagation();
      const key = renaming?.key;
      renaming = undefined;
      focus(key);
    } else if (event.key === 'Enter') {
      event.preventDefault();
      if (!event.repeat) onrename();
    }
  }
  function keydown(event: KeyboardEvent) {
    const from = event.target as Element;
    if (event.defaultPrevented || from.closest('input, .head')) return;
    onkey(event);
  }
  // Below the rows, and in an empty folder.
  const background = contextTarget((at, target) => {
    if (!target.closest('.ui-row, .head')) onfoldermenu(at);
  });
  // A plain click means this row, not what was selected before.
  function click(event: MouseEvent) {
    if (event.ctrlKey || event.metaKey || event.shiftKey) return;
    if ((event.target as Element).closest('.ui-row') && folder.selected.size)
      folder.selected = new Set();
  }
</script>

<!-- svelte-ignore a11y_no_static_element_interactions -->
<!-- svelte-ignore a11y_click_events_have_key_events -->
<div
  class="file-list"
  data-keys
  onkeydown={keydown}
  onclick={click}
  {@attach background}
>
  <div class="head columns">
    {#each columns as [by, label]}
      <button
        type="button"
        class="col-{by}"
        aria-label="Sort by {label.toLowerCase()}"
        aria-pressed={folder.sort.by === by}
        onclick={() => order(by)}
      >
        {label}
        {#if folder.sort.by === by}
          {#if folder.sort.up}<ArrowUp aria-hidden="true" />{:else}<ArrowDown
              aria-hidden="true"
            />{/if}
        {/if}
      </button>
    {/each}
  </div>
  <div class="rows">
    <VirtualList
      bind:this={list}
      bind:active={folder.active}
      items={folder.visible}
      key={(row: Row) => row.key}
      text={(row: Row) => shown(row.name)}
      height={36}
      label="Files in this folder"
      {empty}
      as="grid"
      selected={folder.selected}
      busy={(row: Row) => row.key === opening}
      onselect={(keys) => (folder.selected = keys)}
      onactivate={onopen}
      oncontext={onmenu}
    >
      {#snippet row(entry: Row)}
        <div
          class={[
            'columns file-row',
            {
              cut: cut.has(entry.key),
              unusable: !entry.usable,
              over: over === entry.key,
            },
          ]}
          data-row={entry.key}
          draggable={entry.usable && renaming?.key !== entry.key}
          ondragstart={(event) =>
            event.dataTransfer && ondrag(entry, event.dataTransfer)}
        >
          <span class="col-name">
            {#if entry.kind === 'folder'}
              <FolderIcon aria-hidden="true" />
            {:else if entry.kind === 'link'}
              <Link aria-hidden="true" />
            {:else if entry.kind === 'file'}
              <FileIcon aria-hidden="true" />
            {:else}
              <FileQuestion aria-hidden="true" />
            {/if}
            {#if renaming?.key === entry.key}
              <input
                aria-label="New name"
                autocomplete="off"
                spellcheck="false"
                readonly={renaming.busy}
                bind:value={renaming.draft}
                onkeydown={renameKey}
                {@attach stem}
              />
            {:else}
              <span class="name" title={shown(entry.name)}>
                {shown(entry.name)}
              </span>
            {/if}
            {#if entry.kind === 'link'}
              <span class="note">
                {entry.linkFolder ? 'link to folder' : 'link'}
              </span>
            {/if}
            {#if !entry.usable}
              <span class="note">name cannot be used</span>
            {/if}
          </span>
          <span class="col-size">
            {entry.kind === 'file' ? bytes(entry.size) : ''}
          </span>
          <span class="col-modified">
            {entry.modified ? dateTime(entry.modified * 1000) : ''}
          </span>
          <span class="col-mode">{permissions(entry.mode)}</span>
        </div>
      {/snippet}
    </VirtualList>
  </div>
</div>

<style>
  .file-list {
    display: flex;
    flex-direction: column;
    flex: 1;
    min-height: 0;
    min-width: 0;
    container-type: inline-size;
  }
  .rows {
    flex: 1;
    min-height: 0;
  }
  .rows :global(.ui-list) {
    scrollbar-gutter: stable;
  }
  .columns {
    display: grid;
    grid-template-columns: minmax(0, 1fr) 6rem 11rem 7.5rem;
    align-items: center;
    gap: var(--s-4);
    min-width: 0;
    padding: 0 var(--s-4);
  }
  .head {
    overflow: hidden;
    scrollbar-gutter: stable;
    border-bottom: var(--border-width) solid var(--c-line);
  }
  .head button {
    display: flex;
    align-items: center;
    gap: var(--s-2);
    min-width: 0;
    min-height: var(--hit);
    padding: var(--s-2) 0;
    border: 0;
    background: none;
    color: var(--c-text-2);
    font: var(--fw-caption) var(--fs-caption) / var(--lh-caption)
      var(--font-mono);
    text-align: start;
  }
  .head button :global(svg),
  .file-row :global(svg) {
    flex: none;
    width: var(--icon-sm);
    height: var(--icon-sm);
  }
  .file-row {
    height: 100%;
  }
  .file-row > span {
    overflow: hidden;
    white-space: nowrap;
    text-overflow: ellipsis;
  }
  .file-row > .col-name {
    display: flex;
    align-items: center;
    gap: var(--s-3);
  }
  .name {
    min-width: 0;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: pre;
  }
  .file-row input {
    flex: 1;
    min-width: 0;
    margin: 0;
    padding: var(--s-1) var(--s-3);
    border: var(--border-width) solid var(--c-control);
    border-radius: var(--r-2);
    background: var(--c-raised);
    color: var(--c-text);
    font: inherit;
  }
  .note,
  .col-size,
  .col-modified,
  .col-mode {
    color: var(--c-text-2);
    font-size: var(--fs-caption);
  }
  .note {
    flex: none;
  }
  .over {
    outline: var(--ring-width) solid var(--c-accent);
    outline-offset: var(--ring-inset);
  }
  .cut,
  .unusable {
    color: var(--c-text-3);
  }
  @container (width < 40rem) {
    .columns {
      grid-template-columns: minmax(0, 1fr) 5rem;
    }
    .columns > .col-modified,
    .columns > .col-mode {
      display: none;
    }
  }
</style>
