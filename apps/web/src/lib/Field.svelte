<script lang="ts">
  import type { Snippet } from 'svelte';
  import type { HTMLAttributes } from 'svelte/elements';
  import { ids } from './types';
  let {
    label,
    hint,
    error,
    required = false,
    optional = false,
    hideLabel = false,
    id,
    children,
    class: className,
    ...rest
  }: {
    label: string;
    hint?: string;
    error?: string;
    required?: boolean;
    optional?: boolean;
    hideLabel?: boolean;
    /** The id of the control, not of this element. */
    id?: string;
    children: Snippet<
      [
        {
          id: string;
          describedby?: string;
          invalid: boolean;
          required: boolean;
        },
      ]
    >;
  } & Omit<HTMLAttributes<HTMLDivElement>, 'children' | 'id'> = $props();

  const uid = $props.id();
  const control = $derived(id ?? uid);
  // An alert when it appears. Changes while the user types are not announced.
  let first = $state<string>();
  $effect.pre(() => {
    if (!error) first = undefined;
    else first ??= error;
  });
</script>

<div {...rest} class={['ui-field', className]}>
  <label for={control} data-hidden={hideLabel || undefined}>
    {label}{#if optional}<span class="optional">{' '}(optional)</span>{/if}
  </label>
  {@render children({
    id: control,
    describedby: ids(hint && `${uid}-hint`, error && `${uid}-error`),
    invalid: !!error,
    required,
  })}
  {#if error}
    <p
      id="{uid}-error"
      class="problem"
      role={error === (first ?? error) ? 'alert' : undefined}
    >
      {error}
    </p>
  {/if}
  {#if hint}<p id="{uid}-hint" class="hint">{hint}</p>{/if}
</div>

<style>
  .ui-field.ui-field {
    display: flex;
    flex-direction: column;
    gap: var(--s-2);
    min-width: 0;
  }
  .ui-field.ui-field > label {
    display: block;
    margin: 0;
    color: var(--c-text-2);
    font: var(--fw-body) var(--fs-body) / var(--lh-body) var(--font-mono);
  }
  .ui-field.ui-field > label[data-hidden] {
    position: absolute;
    width: 1px;
    height: 1px;
    overflow: hidden;
    clip-path: inset(50%);
    white-space: nowrap;
  }
  .ui-field.ui-field .optional {
    color: var(--c-text-3);
  }
  .ui-field.ui-field > p {
    margin: 0;
    font: var(--fw-caption) var(--fs-caption) / var(--lh-caption)
      var(--font-prose);
    overflow-wrap: anywhere;
  }
  .ui-field.ui-field > .hint {
    color: var(--c-text-2);
  }
  .ui-field.ui-field > .problem {
    color: var(--c-bad);
  }
</style>
