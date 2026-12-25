<script lang="ts">
  import type { Snippet } from 'svelte';
  import type { HTMLInputAttributes } from 'svelte/elements';
  import { ids, type Control } from './types';
  let {
    checked = $bindable(false),
    indeterminate = $bindable(false),
    label,
    hint,
    onchange,
    id,
    disabled = false,
    readonly = false,
    required = false,
    invalid = false,
    describedby,
    class: className,
    'aria-describedby': described,
    ...rest
  }: {
    checked: boolean;
    indeterminate?: boolean;
    label: string | Snippet;
    hint?: string;
    onchange?: (checked: boolean) => void;
  } & Control &
    Omit<
      HTMLInputAttributes,
      'checked' | 'type' | 'onchange' | 'indeterminate' | keyof Control
    > = $props();
  const uid = $props.id();
</script>

<span class={['ui-check', className]} data-invalid={invalid || undefined}>
  <label data-disabled={disabled || readonly || undefined}>
    <input
      {...rest}
      type="checkbox"
      {id}
      bind:checked
      bind:indeterminate
      disabled={disabled || readonly}
      {required}
      aria-invalid={invalid || undefined}
      aria-describedby={ids(describedby, described, hint && `${uid}-hint`)}
      onchange={(event) => onchange?.(event.currentTarget.checked)}
    />
    <span class="text">
      {#if typeof label === 'string'}{label}{:else}{@render label()}{/if}
    </span>
  </label>
  {#if hint}<span id="{uid}-hint" class="hint">{hint}</span>{/if}
</span>

<style>
  .ui-check.ui-check {
    display: flex;
    flex-direction: column;
    min-width: 0;
    color: var(--c-text);
    font: var(--fw-body) var(--fs-body) / var(--lh-body) var(--font-mono);
  }
  .ui-check.ui-check > label {
    display: flex;
    align-items: center;
    gap: var(--s-4);
    min-height: var(--hit);
    margin: 0;
    color: inherit;
    font: inherit;
    cursor: pointer;
  }
  .ui-check.ui-check > label[data-disabled] {
    cursor: default;
  }
  .ui-check.ui-check > label[data-disabled] > * {
    opacity: 0.45;
  }
  .ui-check.ui-check input {
    position: relative;
    flex: none;
    width: var(--icon-md);
    height: var(--icon-md);
    min-height: 0;
    margin: 0;
    padding: 0;
    border: var(--border-width) solid var(--ui-control, var(--c-control));
    border-radius: var(--r-1);
    background: var(--c-raised);
    appearance: none;
    cursor: inherit;
    transition: background-color var(--t-fast) var(--ease);
  }
  .ui-check.ui-check > label:not([data-disabled]):hover input {
    background: var(--c-hover);
  }
  .ui-check.ui-check > label:not([data-disabled]):active input {
    background: var(--c-bar);
  }
  .ui-check.ui-check input:is(:checked, :indeterminate) {
    border-color: var(--c-accent);
    background: var(--c-accent);
  }
  .ui-check.ui-check
    > label:not([data-disabled]):hover
    input:is(:checked, :indeterminate) {
    border-color: var(--c-accent-hover);
    background: var(--c-accent-hover);
  }
  .ui-check.ui-check
    > label:not([data-disabled]):active
    input:is(:checked, :indeterminate) {
    background: var(--c-accent-press);
  }
  .ui-check.ui-check input::before {
    content: '';
    position: absolute;
    inset: 0;
    background: var(--c-on-accent);
    clip-path: polygon(20% 47%, 31% 37%, 43% 51%, 69% 21%, 80% 31%, 44% 73%);
    opacity: 0;
  }
  .ui-check.ui-check input:indeterminate::before {
    clip-path: inset(42% 22%);
  }
  .ui-check.ui-check input:is(:checked, :indeterminate)::before {
    opacity: 1;
  }
  .ui-check.ui-check input:focus-visible {
    outline: var(--ring-width) solid var(--c-ring);
    outline-offset: var(--ring-offset);
  }
  .ui-check.ui-check[data-invalid] input {
    border-color: var(--c-bad);
  }
  .text {
    min-width: 0;
    overflow-wrap: anywhere;
  }
  .hint {
    padding-left: calc(var(--icon-md) + var(--s-4));
    color: var(--c-text-2);
    font: var(--fw-caption) var(--fs-caption) / var(--lh-caption)
      var(--font-prose);
  }
  @media (forced-colors: active) {
    .ui-check.ui-check input {
      forced-color-adjust: none;
      border-color: ButtonText;
      background: Canvas;
    }
    .ui-check.ui-check input:is(:checked, :indeterminate) {
      border-color: Highlight;
      background: Highlight;
    }
    .ui-check.ui-check input::before {
      background: HighlightText;
    }
  }
</style>
