<script lang="ts">
  // Where to move to: the folders below the one on screen, and breadcrumbs.
  import { untrack } from 'svelte';
  import { Folder as FolderIcon, Link } from '@lucide/svelte';
  import Banner from '../lib/Banner.svelte';
  import Button from '../lib/Button.svelte';
  import Dialog from '../lib/Dialog.svelte';
  import Skeleton from '../lib/Skeleton.svelte';
  import VirtualList from '../lib/VirtualList.svelte';
  import { slow } from '../lib/slow.svelte';
  import type { Api } from '../transport';
  import type { Host } from '../types';
  import { call, failure, join, shown, type Entry, type Listing } from './api';
  import PathBar from './PathBar.svelte';

  let {
    open,
    api,
    host,
    from,
    paths,
    onmove,
    onclose,
  }: {
    open: boolean;
    api: Api;
    host: Host;
    /** The folder the items are in: where it starts. */
    from: string;
    paths: string[];
    onmove: (into: string) => void;
    onclose: () => void;
  } = $props();

  let at = $state(''),
    folders = $state.raw<Entry[]>([]),
    loading = $state(false),
    error = $state('');
  let generation = 0;
  const waiting = slow(() => loading);
  async function go(to: string) {
    const g = ++generation;
    loading = true;
    error = '';
    try {
      const found: Entry[] = [];
      let cursor: string | null | undefined, path: string;
      do {
        const reply: Listing = await call<Listing>(api, host, {
          action: 'list',
          path: to,
          ...(cursor ? { cursor } : {}),
        });
        if (g !== generation) return;
        path = reply.path;
        cursor = reply.cursor;
        for (const entry of reply.entries)
          if (
            entry.usable &&
            (entry.kind === 'folder' ||
              (entry.kind === 'link' && entry.linkFolder))
          )
            found.push(entry);
      } while (cursor);
      at = path;
      folders = found;
    } catch (e) {
      if (g === generation) error = failure(e).message;
    } finally {
      if (g === generation) loading = false;
    }
  }
  $effect(() => {
    if (open)
      untrack(() => {
        at = from;
        folders = [];
        void go(from);
      });
    else generation++;
  });
  // Nothing goes where it already is, or into itself.
  const blocked = $derived(
    at === from
      ? 'They are in this folder already.'
      : paths.some((path) => at === path || at.startsWith(`${path}/`))
        ? 'A folder cannot be moved into itself.'
        : undefined,
  );
</script>

<Dialog
  {open}
  size="md"
  title="Move {paths.length} {paths.length === 1 ? 'item' : 'items'}"
  onclose={() => onclose()}
>
  <div class="picker">
    <PathBar path={at} ongo={(to) => void go(to)} />
    {#if error}<Banner tone="bad">{error}</Banner>{/if}
    {#if loading && waiting.current === 'message'}
      <p role="status">Still working… waiting for {host.address}</p>
    {/if}
    <div class="folders">
      {#if loading}
        <Skeleton rows={4} label="Loading folders" />
      {:else}
        <VirtualList
          items={folders}
          key={(entry: Entry) => entry.name}
          text={(entry: Entry) => shown(entry.name)}
          height={32}
          label="Folders"
          as="listbox"
          activateOn="click"
          onactivate={(entry: Entry) => void go(join(at, entry.name))}
        >
          {#snippet empty()}<p>No folders in here.</p>{/snippet}
          {#snippet row(entry: Entry)}
            <span class="row">
              {#if entry.kind === 'link'}<Link aria-hidden="true" />
              {:else}<FolderIcon aria-hidden="true" />{/if}
              <span>{shown(entry.name)}</span>
            </span>
          {/snippet}
        </VirtualList>
      {/if}
    </div>
  </div>
  {#snippet footer()}
    <Button onclick={onclose}>Cancel</Button>
    <Button
      variant="primary"
      disabled={loading || undefined}
      reason={blocked}
      onclick={() => onmove(at)}
    >
      Move here
    </Button>
  {/snippet}
</Dialog>

<style>
  .picker {
    display: flex;
    flex-direction: column;
    gap: var(--s-4);
  }
  .folders {
    height: 16rem;
    border: var(--border-width) solid var(--c-line);
    border-radius: var(--r-2);
    overflow: hidden;
  }
  .folders :global(.ui-list) {
    height: 100%;
  }
  .row {
    display: flex;
    align-items: center;
    gap: var(--s-3);
    padding: 0 var(--s-4);
  }
  .row :global(svg) {
    width: var(--icon-sm);
    height: var(--icon-sm);
  }
  p {
    margin: 0;
    padding: var(--s-4);
    color: var(--c-text-2);
  }
</style>
