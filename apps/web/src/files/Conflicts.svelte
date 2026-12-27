<script lang="ts">
  // What to do with names that are taken: one answer for all, or one each.
  import Button from '../lib/Button.svelte';
  import Checkbox from '../lib/Checkbox.svelte';
  import Dialog from '../lib/Dialog.svelte';
  import Select from '../lib/Select.svelte';
  import { shownPath } from './api';
  import type { Choice } from './transfers.svelte';

  export type Taken = { path: string; replaceable: boolean };

  let {
    open,
    title,
    items,
    total,
    cancel,
    subject,
    onanswer,
    oncancel,
  }: {
    open: boolean;
    title: string;
    /** The ones that are listed; `total` counts all. */
    items: Taken[];
    total: number;
    /** What the safe button says. */
    cancel: string;
    /** A new value is a new question. */
    subject: string;
    onanswer: (all?: Choice, each?: Record<string, Choice>) => void;
    oncancel: () => void;
  } = $props();

  let separate = $state(false);
  let chosen = $state<Record<string, Choice>>({});
  $effect.pre(() => {
    void subject;
    separate = false;
    chosen = {};
  });

  // Not every one can be asked for when there are more than are listed.
  const listed = $derived(total <= items.length);
  const fixed = $derived(items.filter((item) => !item.replaceable).length);
  function apply() {
    onanswer(
      undefined,
      Object.fromEntries(
        items.map((item) => [item.path, chosen[item.path] ?? 'skip']),
      ),
    );
  }
</script>

<Dialog
  {open}
  {title}
  {subject}
  size="md"
  guard
  backdrop={false}
  onclose={() => oncancel()}
>
  <p>Replace them, skip them, or keep both?</p>
  {#if fixed}
    <p>{fixed.toLocaleString()} cannot be replaced; Replace skips those.</p>
  {/if}
  {#if listed && items.length > 1}
    <Checkbox label="Decide for each one" bind:checked={separate} />
  {/if}
  {#if separate}
    <ul aria-label="Names that are taken">
      {#each items as item (item.path)}
        <li>
          <span>{shownPath(item.path)}</span>
          <Select
            size="sm"
            aria-label="Choice for {shownPath(item.path)}"
            options={[
              { value: 'skip', label: 'Skip' },
              { value: 'keepBoth', label: 'Keep both' },
              ...(item.replaceable
                ? [{ value: 'replace', label: 'Replace' }]
                : []),
            ]}
            bind:value={
              () => chosen[item.path] ?? 'skip',
              (value) => (chosen[item.path] = value as Choice)
            }
          />
        </li>
      {/each}
    </ul>
  {/if}
  {#snippet footer({ armed, deliberate })}
    <Button data-autofocus="" onclick={oncancel}>{cancel}</Button>
    {#if separate}
      <Button
        variant="primary"
        disabled={!armed || undefined}
        onclick={(event) => deliberate(event) && apply()}
      >
        Apply choices
      </Button>
    {:else}
      <Button
        disabled={!armed || undefined}
        onclick={(event) => deliberate(event) && onanswer('skip')}
      >
        Skip
      </Button>
      <Button
        disabled={!armed || undefined}
        onclick={(event) => deliberate(event) && onanswer('keepBoth')}
      >
        Keep both
      </Button>
      {#if fixed < total}
        <Button
          variant="danger"
          disabled={!armed || undefined}
          onclick={(event) => deliberate(event) && onanswer('replace')}
        >
          Replace
        </Button>
      {/if}
    {/if}
  {/snippet}
</Dialog>

<style>
  p {
    margin: 0 0 var(--s-4);
  }
  ul {
    max-height: 40vh;
    margin: var(--s-4) 0 0;
    padding: 0;
    overflow: auto;
    list-style: none;
  }
  li {
    display: flex;
    align-items: center;
    gap: var(--s-4);
    padding: var(--s-2) 0;
  }
  li span {
    flex: 1;
    min-width: 0;
    overflow-wrap: anywhere;
  }
</style>
