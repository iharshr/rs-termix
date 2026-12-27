<script lang="ts">
  // "Clean up…": what the engine found, then exactly what its review lists.
  import { onMount, untrack } from 'svelte';
  import Banner from '../lib/Banner.svelte';
  import Button from '../lib/Button.svelte';
  import Checkbox from '../lib/Checkbox.svelte';
  import Dialog from '../lib/Dialog.svelte';
  import Spinner from '../lib/Spinner.svelte';
  import { bytes, plain } from '../lib/format';
  import { count, joined, type Group } from './api';
  import { failure, type DockerPage } from './page.svelte';

  let {
    page,
    server,
    onclose,
  }: { page: DockerPage; server: string; onclose: () => void } = $props();

  const names: Record<string, string> = {
    'stopped-containers': 'Stopped containers',
    'dangling-images': 'Images without a tag',
    'unused-images': 'Unused images',
    'unused-networks': 'Unused networks',
    'build-cache': 'Build cache',
    'unused-volumes': 'Unused volumes and their data',
  };
  let groups = $state.raw<Group[]>(),
    error = $state(''),
    agreed = $state(false);
  let chosen = $state<Record<string, boolean>>({});
  const picked = $derived(
    (groups ?? []).filter((g) => chosen[g.kind] && g.count),
  );

  onMount(() => {
    page.notice = undefined;
    void untrack(() => page.call({ action: 'reclaimable' })).then(
      (reply) => {
        groups = reply.groups ?? [];
        chosen = Object.fromEntries(groups.map((g) => [g.kind, g.selected]));
      },
      (e) => (error = failure(e, 'Could not look for unused data.').message),
    );
  });
  function close() {
    if (page.review?.op.action === 'prune') page.review = undefined;
    onclose();
  }

  const review = $derived(
    page.review?.op.action === 'prune' ? page.review : undefined,
  );
  // The items that the ticket removes, and nothing else.
  const listed = $derived(
    (review?.review.lines ?? [])
      .filter((line) =>
        /^(Container |Image |Network |Volume |Build cache$)/.test(line),
      )
      .map((line) => plain(line, 400)),
  );
  const amount = (kind: string) =>
    listed.filter((line) => line.startsWith(`${kind} `)).length;
  const volumes = $derived(amount('Volume'));
  const title = $derived.by(() => {
    if (!review) return 'Clean up';
    const parts = ['Container', 'Image', 'Network', 'Volume']
      .filter((kind) => amount(kind))
      .map((kind) => count(amount(kind), kind.toLowerCase()));
    return parts.length
      ? `Remove ${joined(parts)}?`
      : 'Remove the build cache?';
  });
  const freed = $derived.by(() => {
    const found = review?.review.lines
      .map((line) => /Frees about (\d+) MB\./.exec(line))
      .find(Boolean);
    return found ? `Frees about ${bytes(+found[1] * 1e6)} on ${server}. ` : '';
  });
  $effect(() => {
    void review?.ticket;
    agreed = false;
  });
  // The page took the review away: the job runs, or it failed.
  let asked = false;
  $effect(() => {
    if (review) asked = true;
    else if ((asked && !page.review) || (page.notice && !page.asking))
      untrack(onclose);
  });

  function look() {
    // The review takes the place of this question: it gets the guard.
    const groups = picked.map((g) => g.kind);
    void page.ask({ action: 'prune', groups }, [], '', false, true);
  }
  const size = (group: Group) =>
    group.size === undefined ? '' : `, ${bytes(group.size)}`;
</script>

<Dialog
  open
  {title}
  size="md"
  tone={review ? 'danger' : 'default'}
  busy={review?.busy}
  guard={!!review?.again}
  subject={review?.ticket}
  onclose={close}
>
  {#if review}
    <p>{freed}Only the items listed here are removed.</p>
    <!-- svelte-ignore a11y_no_noninteractive_tabindex -->
    <ul class="items" tabindex="0" aria-label="Affected">
      {#each listed as line, index (index)}<li>{line}</li>{/each}
    </ul>
    {#each review.review.warnings as warning, index (index)}
      {#if !warning.includes('volumes with their data')}
        <p>{plain(warning, 2000)}</p>
      {/if}
    {/each}
    {#if volumes}
      <p>
        <strong>
          {count(volumes, 'volume')} with their data {volumes === 1
            ? 'is'
            : 'are'} permanently deleted.
        </strong>
      </p>
      <Checkbox
        label="Delete the volumes and their data"
        disabled={review.busy}
        bind:checked={agreed}
      />
    {/if}
    {#if review.error}<Banner tone="bad">{review.error}</Banner>{/if}
  {:else if error}
    <Banner tone="bad">{error}</Banner>
  {:else if !groups}
    <p role="status"><Spinner /> Looking for unused data…</p>
  {:else}
    {#each groups as group (group.kind)}
      <section>
        <Checkbox
          label="{names[group.kind] ?? group.kind} ({group.count}{size(group)})"
          disabled={!group.count}
          bind:checked={
            () => !!chosen[group.kind] && !!group.count,
            (on) => (chosen[group.kind] = on)
          }
        />
        {#if group.items.length}
          <!-- svelte-ignore a11y_no_noninteractive_tabindex -->
          <ul class="items" tabindex="0" aria-label={names[group.kind]}>
            {#each group.items as item, index (index)}
              <li>
                {plain(item.name, 300)}
                {#if item.note}<span class="note">
                    {plain(item.note, 80)}
                  </span>{/if}
              </li>
            {/each}
          </ul>
        {/if}
      </section>
    {/each}
  {/if}
  {#snippet footer({ armed, deliberate })}
    <Button data-autofocus="" disabled={review?.busy} onclick={close}>
      Cancel
    </Button>
    {#if review}
      <Button
        variant="danger"
        busy={review.busy}
        disabled={(review.again && !armed) || undefined}
        reason={volumes && !agreed
          ? 'Agree to delete the volumes first.'
          : undefined}
        onclick={(event) => {
          if (!review.again || deliberate(event))
            void page.approve(volumes ? { confirm: true } : {});
        }}
      >
        Remove {count(listed.length, 'item')}
      </Button>
    {:else}
      <Button
        variant="primary"
        busy={page.asking}
        disabled={!picked.length || undefined}
        onclick={look}
      >
        Review…
      </Button>
    {/if}
  {/snippet}
</Dialog>

<style>
  p {
    margin: 0 0 var(--s-4);
  }
  section {
    margin-bottom: var(--s-4);
  }
  .items {
    max-height: 10rem;
    margin: var(--s-2) 0 var(--s-4);
    padding: var(--s-2) var(--s-5);
    border: var(--border-width) solid var(--c-line);
    border-radius: var(--r-2);
    background: var(--c-raised);
    overflow: auto;
    list-style: none;
    font-family: var(--font-mono);
    overflow-wrap: anywhere;
  }
  .note {
    color: var(--c-text-2);
  }
</style>
