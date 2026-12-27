<script lang="ts">
  import { TriangleAlert } from '@lucide/svelte';
  import type { ComponentProps, Snippet } from 'svelte';
  import Banner from './Banner.svelte';
  import Button from './Button.svelte';
  import Checkbox from './Checkbox.svelte';
  import Dialog from './Dialog.svelte';
  import Field from './Field.svelte';
  import TextInput from './TextInput.svelte';
  let {
    open,
    title,
    body,
    verb,
    cancel = 'Cancel',
    tone = 'danger',
    items,
    checkbox = $bindable(),
    typeToConfirm,
    busy = false,
    guard = false,
    subject,
    error,
    onconfirm,
    oncancel,
    ...rest
  }: {
    open: boolean;
    /** Verb and object as a question: "Delete notes.txt?" */
    title: string;
    /** The consequence, and whether it can be undone. */
    body: string | Snippet;
    /** The final button: "Delete file". */
    verb: string;
    /** The safe button, where "Cancel" would not say what stays. */
    cancel?: string;
    tone?: 'danger' | 'default';
    items?: string[];
    /** Bind it to read the answer. Set `checked` again before each question. */
    checkbox?: { label: string; checked: boolean; disabled?: boolean };
    /** A name that has to be typed first. */
    typeToConfirm?: string;
    busy?: boolean;
    error?: string;
    /**
     * For a question that the program asks: the final button waits as well, and
     * ignores a key that came too soon after another one.
     */
    guard?: boolean;
    /** See Dialog. A new value also empties the field for the name. */
    subject?: string;
    onconfirm: () => void;
    oncancel: () => void;
  } & Omit<
    ComponentProps<typeof Dialog>,
    'children' | 'footer' | 'onclose' | 'tone' | 'icon' | 'closeButton'
  > = $props();

  const uid = $props.id();
  let typed = $state('');
  $effect.pre(() => {
    void subject;
    if (open) typed = '';
  });
  const matches = $derived(!typeToConfirm || typed === typeToConfirm);
  function confirm() {
    if (matches && !busy) onconfirm();
  }
</script>

<Dialog
  {...rest}
  {open}
  {title}
  {tone}
  {busy}
  {guard}
  {subject}
  icon={tone === 'danger' ? TriangleAlert : undefined}
  describedby="{uid}-body"
  onclose={() => oncancel()}
>
  <div class="ui-confirm">
    <div id="{uid}-body">
      {#if typeof body === 'string'}{body}{:else}{@render body()}{/if}
    </div>
    {#if items?.length}
      <!-- svelte-ignore a11y_no_noninteractive_tabindex -->
      <ul tabindex={items.length > 6 ? 0 : undefined} aria-label="Affected">
        {#each items as item, index (index)}<li>{item}</li>{/each}
      </ul>
    {/if}
    {#if checkbox}
      <Checkbox
        label={checkbox.label}
        disabled={busy || checkbox.disabled}
        bind:checked={
          () => checkbox!.checked,
          (checked) => (checkbox = { ...checkbox!, checked })
        }
      />
    {/if}
    {#if typeToConfirm}
      <!-- Enter in this field does nothing: it never confirms a destructive
        question. -->
      <Field label="Type {typeToConfirm} to confirm">
        {#snippet children(control)}
          <TextInput {...control} bind:value={typed} readonly={busy} />
        {/snippet}
      </Field>
    {/if}
    {#if error}<Banner tone="bad">{error}</Banner>{/if}
  </div>
  {#snippet footer({ armed, deliberate })}
    <Button data-autofocus="" disabled={busy} onclick={() => oncancel()}>
      {cancel}
    </Button>
    <Button
      variant={tone === 'danger' ? 'danger' : 'primary'}
      {busy}
      disabled={(guard && !armed) || undefined}
      reason={matches ? undefined : `Type ${typeToConfirm} first.`}
      onclick={(event) => {
        if (!guard || deliberate(event)) confirm();
      }}
    >
      {verb}
    </Button>
  {/snippet}
</Dialog>

<style>
  .ui-confirm.ui-confirm {
    display: flex;
    flex-direction: column;
    gap: var(--s-5);
  }
  .ui-confirm.ui-confirm > ul {
    max-height: calc(6 * var(--row-dense));
    margin: 0;
    padding: var(--s-2) var(--s-5);
    border: var(--border-width) solid var(--c-line);
    border-radius: var(--r-2);
    background: var(--c-raised);
    overflow: auto;
    list-style: none;
    font-family: var(--font-mono);
  }
  .ui-confirm.ui-confirm > ul:focus-visible {
    outline: var(--ring-width) solid var(--c-ring);
    outline-offset: var(--ring-inset);
  }
  li {
    padding: var(--s-1) 0;
  }
</style>
