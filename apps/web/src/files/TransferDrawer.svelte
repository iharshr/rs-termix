<script lang="ts">
  import { X } from '@lucide/svelte';
  import Button from '../lib/Button.svelte';
  import VirtualList from '../lib/VirtualList.svelte';
  import { bytes, duration } from '../lib/format';
  import type { Api } from '../transport';
  import { shown, shownPath } from './api';
  import { finished, transfers, type TransferView } from './transfers.svelte';

  let { api, owner }: { api: Api; owner: string } = $props();

  // Rows whose skipped items are shown.
  let open = $state.raw(new Set<string>());
  function toggle(id: string) {
    const next = new Set(open);
    if (!next.delete(id)) next.add(id);
    open = next;
  }

  const KINDS = {
    upload: 'Upload',
    download: 'Download',
    delete: 'Delete',
    permissions: 'Permissions',
  };
  const STATES: Record<string, string> = {
    checking: 'Checking…',
    conflict: 'Waiting for your answer',
    review: 'Waiting for approval',
    queued: 'Queued',
    waiting: 'Waiting',
    done: 'Done',
    cancelled: 'Cancelled',
  };
  function line(row: TransferView) {
    const [done, total] = row.bytes;
    if (row.state === 'failed') return shownPath(row.error?.error ?? 'Failed');
    const removes = row.kind === 'delete' || row.kind === 'permissions';
    if (row.state === 'checking' && row.files[1])
      return `Checking… ${row.files[1].toLocaleString()} items`;
    if (row.state === 'done' && removes && row.skippedTotal)
      return `Done · ${row.skippedTotal.toLocaleString()} ${row.skippedTotal === 1 ? 'item was' : 'items were'} kept`;
    if (row.state !== 'running') return STATES[row.state] ?? row.state;
    if (removes)
      return `${row.files[0].toLocaleString()} of ${row.files[1].toLocaleString()} items`;
    return [
      total === null ? bytes(done) : `${bytes(done)} of ${bytes(total)}`,
      row.rate ? `${bytes(row.rate)}/s` : '',
      row.remaining != null ? `${duration(row.remaining * 1000)} left` : '',
    ]
      .filter(Boolean)
      .join(' · ');
  }
</script>

<div class="drawer" role="region" aria-label="Transfers">
  <header>
    <h2>Transfers</h2>
    <Button
      size="sm"
      variant="ghost"
      iconOnly
      icon={X}
      label="Close transfers"
      onclick={() => (transfers.open = false)}
    />
  </header>
  <VirtualList
    items={transfers.rows}
    key={(row: TransferView) => row.id}
    height={() => undefined}
    estimate={72}
    label="Transfer queue"
    as="list"
  >
    {#snippet empty()}<p>No transfers.</p>{/snippet}
    {#snippet row(entry: TransferView)}
      {let over = $derived(finished(entry))}
      {let total = $derived(entry.bytes[1])}
      <div class="transfer">
        <div class="top">
          <strong title={shownPath(entry.folder)}>
            {KINDS[entry.kind]} · {shown(entry.label)}
          </strong>
          <span class="actions">
            {#if entry.state === 'conflict' && transfers.ours(entry.id)}
              <Button
                size="sm"
                onclick={() => transfers.askers.set(entry.id, owner)}
              >
                Resolve…
              </Button>
            {/if}
            {#if !over}
              <Button
                size="sm"
                onclick={() => void transfers.cancel(api, entry.id)}
              >
                Cancel
              </Button>
            {/if}
            {#if over && transfers.ours(entry.id) && !transfers.running.has(entry.id) && (entry.state !== 'done' || entry.skippedTotal)}
              <Button
                size="sm"
                onclick={() => void transfers.retry(api, entry.id, owner)}
              >
                Retry
              </Button>
            {/if}
            {#if entry.skippedTotal}
              <Button
                size="sm"
                expanded={open.has(entry.id)}
                onclick={() => toggle(entry.id)}
              >
                Show skipped
              </Button>
            {/if}
            {#if over && entry.leftover.length}
              <Button
                size="sm"
                onclick={() => void transfers.cleanup(api, entry.id)}
              >
                Remove partial file
              </Button>
            {/if}
            {#if over}
              <Button
                size="sm"
                variant="ghost"
                onclick={() => void transfers.clear(api, entry.id)}
              >
                Clear
              </Button>
            {/if}
          </span>
        </div>
        {#if !over}
          <progress
            aria-label="Progress of {shown(entry.label)}"
            max={total || 1}
            value={total === null ? undefined : entry.bytes[0]}
          ></progress>
        {/if}
        <p class={{ bad: entry.state === 'failed' }}>{line(entry)}</p>
        {#if !over && entry.current}
          <p class="path">{shownPath(entry.current)}</p>
        {/if}
        {#if transfers.notes.has(entry.id)}
          <p class="bad" role="alert">{transfers.notes.get(entry.id)}</p>
        {/if}
        {#each entry.kept as path}
          <p class="path">
            The only good copy of a file is kept at {shownPath(path)}
          </p>
        {/each}
        {#if open.has(entry.id)}
          <ul aria-label="Skipped items">
            {#each entry.skipped.slice(0, 100) as item}
              <li class="path">
                {shownPath(item.path)}: {shownPath(item.reason)}
              </li>
            {/each}
            {#if entry.skippedTotal > Math.min(entry.skipped.length, 100)}
              <li>
                and {(
                  entry.skippedTotal - Math.min(entry.skipped.length, 100)
                ).toLocaleString()} more
              </li>
            {/if}
          </ul>
        {/if}
      </div>
    {/snippet}
  </VirtualList>
</div>

<style>
  .drawer {
    display: flex;
    flex-direction: column;
    flex: 0 1 16rem;
    min-height: 8rem;
    border: var(--border-width) solid var(--c-line);
    border-radius: var(--r-2);
    overflow: hidden;
  }
  .drawer :global(.ui-list) {
    flex: 1;
    min-height: 0;
  }
  header,
  .top,
  .actions {
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    gap: var(--s-3);
  }
  header {
    justify-content: space-between;
    padding: var(--s-2) var(--s-4);
    border-bottom: var(--border-width) solid var(--c-line);
  }
  h2 {
    margin: 0;
    font-size: var(--fs-caption);
  }
  .transfer {
    display: flex;
    flex-direction: column;
    gap: var(--s-2);
    box-sizing: border-box;
    width: 100%;
    min-width: 0;
    padding: var(--s-3) var(--s-4);
  }
  .top strong {
    flex: 1;
    min-width: 8rem;
    overflow-wrap: anywhere;
  }
  progress {
    width: 100%;
    accent-color: var(--c-accent);
  }
  p,
  ul {
    margin: 0;
    color: var(--c-text-2);
    font-size: var(--fs-caption);
  }
  ul {
    padding-left: var(--s-5);
  }
  .path {
    overflow-wrap: anywhere;
  }
  .bad {
    color: var(--c-bad);
  }
</style>
