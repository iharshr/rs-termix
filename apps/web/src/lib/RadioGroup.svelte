<script lang="ts">
  import type { HTMLAttributes } from 'svelte/elements';
  import { ids, type Control } from './types';
  let {
    value = $bindable(''),
    label,
    options,
    layout = 'column',
    look = 'radio',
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
    value: string;
    /** The name of the group for screen readers. */
    label: string;
    options: {
      value: string;
      label: string;
      hint?: string;
      disabled?: boolean;
    }[];
    layout?: 'row' | 'column';
    look?: 'radio' | 'segment';
    onchange?: (value: string) => void;
  } & Control &
    Omit<
      HTMLAttributes<HTMLDivElement>,
      'onchange' | 'children' | keyof Control
    > = $props();
  const uid = $props.id();
  const off = (option: { disabled?: boolean }) =>
    disabled || readonly || option.disabled;
</script>

<div
  {...rest}
  {id}
  role="radiogroup"
  class={['ui-radio', className]}
  aria-label={label}
  aria-required={required || undefined}
  aria-invalid={invalid || undefined}
  aria-disabled={disabled || undefined}
  aria-readonly={readonly || undefined}
  aria-describedby={ids(describedby, described)}
  data-layout={look === 'segment' ? 'row' : layout}
  data-look={look}
  data-invalid={invalid || undefined}
>
  {#each options as option, index (option.value)}
    <label
      data-disabled={off(option) || undefined}
      data-checked={value === option.value || undefined}
    >
      <input
        type="radio"
        name={uid}
        value={option.value}
        bind:group={value}
        disabled={off(option)}
        aria-describedby={option.hint && `${uid}-${index}`}
        onchange={() => onchange?.(option.value)}
      />
      <span class="text">
        {option.label}
        {#if option.hint}<span
            id="{uid}-{index}"
            class="hint"
            aria-hidden="true"
          >
            {option.hint}
          </span>{/if}
      </span>
    </label>
  {/each}
</div>

<style>
  .ui-radio.ui-radio {
    display: flex;
    flex-wrap: wrap;
    gap: 0 var(--s-6);
    min-width: 0;
    margin: 0;
    color: var(--c-text);
    font: var(--fw-body) var(--fs-body) / var(--lh-body) var(--font-mono);
  }
  .ui-radio.ui-radio[data-layout='column'] {
    flex-direction: column;
  }
  .ui-radio.ui-radio > label {
    position: relative;
    display: flex;
    align-items: flex-start;
    gap: var(--s-4);
    min-width: 0;
    min-height: var(--hit);
    margin: 0;
    padding: var(--s-2) 0;
    color: inherit;
    font: inherit;
    cursor: pointer;
  }
  .ui-radio.ui-radio > label[data-disabled] {
    cursor: default;
  }
  .ui-radio.ui-radio > label[data-disabled] > * {
    opacity: 0.45;
  }
  .ui-radio.ui-radio input {
    flex: none;
    width: var(--icon-md);
    height: var(--icon-md);
    min-height: 0;
    margin: var(--s-1) 0 0;
    padding: 0;
    border: var(--border-width) solid var(--ui-control, var(--c-control));
    border-radius: var(--r-round);
    background: var(--c-raised);
    appearance: none;
    cursor: inherit;
    transition: background-color var(--t-fast) var(--ease);
  }
  .ui-radio.ui-radio > label:not([data-disabled]):hover input {
    background: var(--c-hover);
  }
  .ui-radio.ui-radio > label:not([data-disabled]):active input {
    background: var(--c-bar);
  }
  .ui-radio.ui-radio input:checked {
    border: 0.3125rem solid var(--c-accent);
    background: var(--c-on-accent);
  }
  .ui-radio.ui-radio input:focus-visible {
    outline: var(--ring-width) solid var(--c-ring);
    outline-offset: var(--ring-offset);
  }
  .ui-radio.ui-radio[data-invalid] input:not(:checked) {
    border-color: var(--c-bad);
  }
  .text {
    display: flex;
    flex-direction: column;
    min-width: 0;
    overflow-wrap: anywhere;
  }
  .hint {
    color: var(--c-text-2);
    font: var(--fw-caption) var(--fs-caption) / var(--lh-caption)
      var(--font-prose);
  }

  /* One of a few short words. */
  .ui-radio.ui-radio[data-look='segment'] {
    display: inline-flex;
    flex-wrap: nowrap;
    gap: 0;
    max-width: 100%;
    border: var(--border-width) solid var(--c-control);
    border-radius: var(--r-2);
    background: var(--c-raised);
  }
  .ui-radio.ui-radio[data-look='segment'] > label {
    flex: 1 1 auto;
    align-items: center;
    justify-content: center;
    min-width: var(--hit);
    padding: var(--s-2) var(--s-5);
    border-radius: var(--r-2);
    color: var(--c-text-2);
    text-align: center;
  }
  .ui-radio.ui-radio[data-look='segment'] input {
    position: absolute;
    inset: 0;
    width: 100%;
    height: 100%;
    margin: 0;
    opacity: 0;
  }
  .ui-radio.ui-radio[data-look='segment']
    > label:not([data-disabled], [data-checked]):hover {
    background: var(--c-hover);
    color: var(--c-text);
  }
  .ui-radio.ui-radio[data-look='segment'] > label[data-checked] {
    background: var(--c-selected);
    box-shadow: inset 0 calc(-1 * var(--s-1)) var(--c-accent);
    color: var(--c-text);
  }
  .ui-radio.ui-radio[data-look='segment']
    > label[data-checked]:not([data-disabled]):hover {
    background: var(--c-selected-hover);
  }
  .ui-radio.ui-radio[data-look='segment'] > label:has(input:focus-visible) {
    outline: var(--ring-width) solid var(--c-ring);
    outline-offset: var(--ring-inset);
  }
  .ui-radio.ui-radio[data-look='segment'][data-invalid] {
    border-color: var(--c-bad);
  }
  @media (forced-colors: active) {
    .ui-radio.ui-radio input {
      forced-color-adjust: none;
      border-color: ButtonText;
      background: Canvas;
    }
    .ui-radio.ui-radio input:checked {
      border-color: Highlight;
      background: Canvas;
    }
    .ui-radio.ui-radio[data-look='segment'] > label[data-checked] {
      border-bottom: 2px solid Highlight;
    }
  }
</style>
