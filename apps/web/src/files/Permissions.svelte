<script lang="ts">
  import { untrack } from 'svelte';
  import Button from '../lib/Button.svelte';
  import Checkbox from '../lib/Checkbox.svelte';
  import Dialog from '../lib/Dialog.svelte';
  import Field from '../lib/Field.svelte';
  import TextInput from '../lib/TextInput.svelte';
  import { shown, type Row } from './api';
  import { apply, bitsOf, common, octal, parseOctal } from './modes';

  let {
    items,
    onchmod,
    onrecursive,
    onclose,
  }: {
    /** The selected rows. Links are not changed. */
    items: Row[];
    /** Only the selected items, grouped by the mode each one gets. */
    onchmod: (groups: Map<number, Row[]>) => void;
    onrecursive: (modes: { files: number; folders: number }) => void;
    onclose: () => void;
  } = $props();

  const changed = $derived(items.filter((item) => item.kind !== 'link'));
  const links = $derived(items.length - changed.length);
  const folders = $derived(changed.some((item) => item.kind === 'folder'));

  let bits = $state(untrack(() => common(changed.map((item) => item.mode))));
  let typed = $state(untrack(() => octal(bits)));
  let inside = $state(false),
    forFiles = $state('644'),
    forFolders = $state('755');

  function set(at: number, value: boolean) {
    bits[at] = value;
    typed = octal(bits);
  }
  function type() {
    const mode = parseOctal(typed);
    if (mode !== undefined) bits = bitsOf(mode);
  }
  const wrong = (text: string) => parseOctal(text) === undefined;
  const HINT = 'Enter three or four octal digits.';
  // An item without a known mode needs every bit.
  const unknown = $derived(
    bits.includes(undefined) && changed.some((item) => item.mode == null),
  );
  const reason = $derived(
    inside
      ? wrong(forFiles) || wrong(forFolders)
        ? HINT
        : undefined
      : typed && wrong(typed)
        ? HINT
        : unknown
          ? 'Set every box first.'
          : undefined,
  );
  function submit() {
    if (reason) return;
    if (inside)
      return onrecursive({
        files: parseOctal(forFiles)!,
        folders: parseOctal(forFolders)!,
      });
    const groups = new Map<number, Row[]>();
    for (const item of changed) {
      const mode = apply(bits, item.mode ?? 0);
      groups.set(mode, [...(groups.get(mode) ?? []), item]);
    }
    onchmod(groups);
  }

  const WHO = ['Owner', 'Group', 'Others'];
  const MAY = ['Read', 'Write', 'Execute'];
  const SPECIAL = ['Set user ID', 'Set group ID', 'Sticky'];
</script>

{#snippet box(at: number, label: string, name: string)}
  <Checkbox
    {label}
    aria-label={name}
    bind:checked={() => bits[at] === true, (value) => set(at, value)}
    bind:indeterminate={() => bits[at] === undefined, () => {}}
  />
{/snippet}

<Dialog
  open
  title="Permissions for {changed.length === 1
    ? shown(changed[0].name)
    : `${changed.length.toLocaleString()} items`}"
  {onclose}
>
  {#if links}<p>Links are not changed.</p>{/if}
  {#if !inside}
    <div class="grid">
      {#each WHO as who, row}
        <fieldset>
          <legend>{who}</legend>
          {#each MAY as may, column}
            {@render box(
              3 + row * 3 + column,
              may,
              `${who} ${may.toLowerCase()}`,
            )}
          {/each}
        </fieldset>
      {/each}
      <fieldset>
        <legend>Special</legend>
        {#each SPECIAL as name, at}
          {@render box(at, name, name)}
        {/each}
      </fieldset>
    </div>
    <Field label="Octal" error={typed && wrong(typed) ? HINT : ''}>
      {#snippet children(control)}
        <TextInput
          {...control}
          bind:value={typed}
          inputmode="numeric"
          maxlength={4}
          placeholder="Mixed"
          oninput={type}
          onenter={submit}
        />
      {/snippet}
    </Field>
  {/if}
  {#if folders}
    <Checkbox label="Apply to everything inside" bind:checked={inside} />
  {/if}
  {#if inside}
    <Field label="Files" error={wrong(forFiles) ? HINT : ''}>
      {#snippet children(control)}
        <TextInput
          {...control}
          bind:value={forFiles}
          maxlength={4}
          onenter={submit}
        />
      {/snippet}
    </Field>
    <Field label="Folders" error={wrong(forFolders) ? HINT : ''}>
      {#snippet children(control)}
        <TextInput
          {...control}
          bind:value={forFolders}
          maxlength={4}
          onenter={submit}
        />
      {/snippet}
    </Field>
  {/if}
  {#snippet footer()}
    <Button onclick={onclose}>Cancel</Button>
    <Button variant="primary" {reason} onclick={submit}>
      {inside ? 'Review changes…' : 'Change permissions'}
    </Button>
  {/snippet}
</Dialog>

<style>
  p {
    margin: 0 0 var(--s-4);
  }
  .grid {
    display: grid;
    grid-template-columns: repeat(auto-fit, minmax(7rem, 1fr));
    gap: var(--s-4);
    margin-bottom: var(--s-4);
  }
  fieldset {
    min-width: 0;
    margin: 0;
    padding: 0;
    border: 0;
  }
  legend {
    padding: 0;
    color: var(--c-text-2);
    font-size: var(--fs-caption);
  }
</style>
