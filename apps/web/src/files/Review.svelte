<script lang="ts">
  // A delete or a recursive permission change: counted, shown, then approved.
  import { onDestroy, onMount, untrack } from 'svelte';
  import { TriangleAlert } from '@lucide/svelte';
  import Banner from '../lib/Banner.svelte';
  import Button from '../lib/Button.svelte';
  import Dialog from '../lib/Dialog.svelte';
  import { bytes } from '../lib/format';
  import type { Api } from '../transport';
  import type { Host } from '../types';
  import {
    failure,
    shown,
    shownPath,
    target,
    type Failure,
    type Review,
    type Row,
  } from './api';
  import { transfers } from './transfers.svelte';
  import type { ReviewRequest } from './review';

  let {
    request,
    api,
    host,
    onrefused,
    onclose,
  }: {
    request: ReviewRequest;
    api: Api;
    host: Host;
    /** No plan could be made. */
    onrefused: (error: Failure) => void;
    onclose: () => void;
  } = $props();

  const abort = new AbortController();
  let id = $state<string>();
  /** What the user reads. A renewed review replaces it only if it differs. */
  let review = $state.raw<Review>();
  /** The list that was read before this one, if it differs. */
  let before = $state.raw<Review>();
  let busy = $state(false),
    sending = $state(false),
    error = $state('');
  /** The row that `review` and its ticket belong to. */
  let reviewedRow: string | undefined;
  let approved = false;
  const row = $derived(transfers.rows.find((r) => r.id === id));

  async function plan() {
    const { kind, paths, modes } = untrack(() => request);
    const made = await transfers.plan(api, {
      target: target(host),
      kind,
      paths,
      ...modes,
    });
    if (abort.signal.aborted) return void drop(made.id);
    id = made.id;
    return transfers.reviewed(made.id, abort.signal);
  }
  /** The counts, or why there are none. */
  function read(next: Awaited<ReturnType<typeof plan>>) {
    if (abort.signal.aborted) return;
    if (next?.review) return next.review;
    error = shownPath(next?.error?.error ?? 'This was cancelled.');
  }
  onMount(async () => {
    try {
      review = read(await plan());
      reviewedRow = id;
    } catch (e) {
      if (!abort.signal.aborted) onrefused(failure(e));
    }
  });

  async function drop(gone: string) {
    await transfers.cancel(api, gone);
    await transfers.clear(api, gone);
  }
  function cancel() {
    abort.abort();
    onclose();
  }
  onDestroy(() => {
    abort.abort();
    if (!approved && id) void drop(id);
  });

  const expired = () => row?.error?.code === 'review-expired';
  async function send() {
    approved = true;
    sending = true;
    try {
      await transfers.approve(api, id!, review!.ticket);
    } catch (e) {
      approved = false;
      throw e;
    } finally {
      sending = false;
    }
    transfers.open = true;
    // A dialog that is gone must not close the one that came after it.
    if (!abort.signal.aborted) onclose();
  }
  async function confirm() {
    if (busy || !review || !id) return;
    busy = true;
    error = '';
    try {
      // A renewal that failed leaves a row without a list: count again.
      if (reviewedRow === id && !expired()) {
        try {
          return await send();
        } catch (e) {
          if (failure(e).code !== 'review-expired') throw e;
        }
      }
      // Too old: counted again. The same list needs no second click.
      reviewedRow = undefined;
      await transfers.clear(api, id);
      const next = read(await plan());
      if (!next) return;
      const same = next.digest === review.digest;
      if (!same) before = review;
      review = next;
      reviewedRow = id;
      if (same) await send();
    } catch (e) {
      if (!abort.signal.aborted) error = failure(e).message;
    } finally {
      busy = false;
    }
  }

  const count = (n: number, one: string) =>
    `${n.toLocaleString()} ${one}${n === 1 ? '' : 's'}`;
  /** A count, with what it was in the list read before. */
  function counted(key: 'files' | 'folders' | 'links', one: string) {
    const now = count(review![key], one);
    return before && before[key] !== review![key]
      ? `${before[key].toLocaleString()} → ${now}`
      : now;
  }
  const size = $derived(
    before && before.bytes !== review?.bytes
      ? `${bytes(before.bytes)} → ${bytes(review?.bytes ?? 0)}`
      : bytes(review?.bytes ?? 0),
  );
  const names = $derived(request.items.map((item) => shown(item.name)));
  const inside = $derived(
    request.items
      .filter((item) => item.kind === 'folder')
      .map((item) => shown(item.name)),
  );
  const within = $derived(
    !inside.length
      ? ''
      : inside.length <= 3
        ? inside.join(' and ')
        : `${inside.slice(0, 2).join(', ')} and ${inside.length - 2} more folders`,
  );
  const total = $derived(
    review ? review.files + review.folders + review.links : 0,
  );
  const single = $derived(request.items.length === 1 && total <= 1);
  const what = $derived(
    request.items[0].kind === 'folder'
      ? 'folder'
      : request.items[0].kind === 'link'
        ? 'link'
        : 'file',
  );
  const selection = $derived.by(() => {
    if (names.length === 1) return names[0];
    const plain = request.items.filter((item) => item.kind !== 'folder');
    const noun = plain.every((item) => item.kind === 'file') ? 'file' : 'item';
    return [
      inside.length ? count(inside.length, 'folder') : '',
      plain.length ? count(plain.length, noun) : '',
    ]
      .filter(Boolean)
      .join(' and ');
  });
  const title = $derived.by(() => {
    if (request.kind === 'delete') return `Delete ${selection}?`;
    const { files = 0, folders = 0 } = request.modes ?? {};
    return `Change permissions of ${count(review?.files ?? 0, 'file')} to ${files.toString(8)} and ${count(review?.folders ?? 0, 'folder')} to ${folders.toString(8)}?`;
  });
  const verb = $derived(
    request.kind === 'permissions'
      ? 'Change permissions'
      : single
        ? `Delete ${what}`
        : `Delete ${count(total, 'item')}`,
  );
  const body = $derived.by(() => {
    if (request.kind === 'permissions')
      return `${within ? `This includes everything inside ${within}. ` : ''}Links are not changed.`;
    if (single)
      return `This permanently deletes the ${what} from ${host.name}. It cannot be undone.`;
    return `This permanently deletes ${count(total, 'item')} (${bytes(review?.bytes ?? 0)}) from ${host.name}${within ? `, including everything in ${within}` : ''}. Links are removed, not what they point to. It cannot be undone.`;
  });
</script>

{#if review}
  <!-- A list that differs is a new question, with a new guard. -->
  {#key review.digest}
    <Dialog
      open
      {title}
      tone="danger"
      icon={TriangleAlert}
      size="md"
      backdrop={false}
      guard
      busy={sending}
      onclose={cancel}
    >
      {#if before}
        <Banner tone="warn">The list changed since you opened it.</Banner>
      {/if}
      <p>{body}</p>
      <p class="counts">
        {counted('files', 'file')} · {counted('folders', 'folder')} ·
        {counted('links', 'link')} · {size}
      </p>
      <!-- svelte-ignore a11y_no_noninteractive_tabindex -->
      <ul tabindex="0" aria-label="Affected">
        {#each review.sample as path}
          <li>
            {shownPath(path)}
            {#if before && !before.sample.includes(path)}<strong>
                (new)
              </strong>{/if}
          </li>
        {/each}
        {#if total > review.sample.length}
          <li>and {(total - review.sample.length).toLocaleString()} more</li>
        {/if}
      </ul>
      {#if error}<Banner tone="bad">{error}</Banner>{/if}
      {#snippet footer({ armed, deliberate })}
        <Button
          data-autofocus=""
          disabled={sending || undefined}
          onclick={cancel}
        >
          Cancel
        </Button>
        <Button
          variant="danger"
          {busy}
          disabled={!armed || undefined}
          onclick={(event) => deliberate(event) && void confirm()}
        >
          {verb}
        </Button>
      {/snippet}
    </Dialog>
  {/key}
{:else}
  <Dialog
    open
    title={request.kind === 'delete'
      ? 'Checking what to delete'
      : 'Checking what to change'}
    backdrop={false}
    onclose={cancel}
  >
    {#if error}
      <Banner tone="bad">{error}</Banner>
    {:else}
      <p role="status">
        Checking… {(row?.files[1] ?? 0).toLocaleString()} items found
      </p>
      {#if row?.current}<p class="counts">{shownPath(row.current)}</p>{/if}
    {/if}
    {#snippet footer()}
      <Button data-autofocus="" onclick={cancel}>Cancel</Button>
    {/snippet}
  </Dialog>
{/if}

<style>
  p {
    margin: 0 0 var(--s-4);
  }
  .counts {
    color: var(--c-text-2);
    font-size: var(--fs-caption);
  }
  ul {
    max-height: 30vh;
    margin: 0 0 var(--s-4);
    padding: var(--s-2) var(--s-5);
    border: var(--border-width) solid var(--c-line);
    border-radius: var(--r-2);
    overflow: auto;
    list-style: none;
    font-family: var(--font-mono);
    overflow-wrap: anywhere;
  }
</style>
