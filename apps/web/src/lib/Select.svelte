<script lang="ts">
  import type { HTMLSelectAttributes } from 'svelte/elements';
  import { ChevronDown } from '@lucide/svelte';
  import { ids, type Control } from './types';
  type Option = {
    value: string;
    label: string;
    disabled?: boolean;
    group?: string;
  };
  let {
    value = $bindable(''),
    options,
    placeholder,
    size = 'md',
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
    options: Option[];
    placeholder?: string;
    size?: 'sm' | 'md';
  } & Control &
    Omit<
      HTMLSelectAttributes,
      'value' | 'size' | 'placeholder' | keyof Control
    > = $props();

  // Options of one group stand together, in the order of the first of each.
  const groups = $derived.by(() => {
    const map = new Map<string, Option[]>();
    for (const option of options) {
      const name = option.group ?? '';
      const list = map.get(name);
      if (list) list.push(option);
      else map.set(name, [option]);
    }
    return [...map];
  });
</script>

{#snippet entries(list: Option[])}
  {#each list as option (option.value)}
    <option value={option.value} disabled={option.disabled}>
      {option.label}
    </option>
  {/each}
{/snippet}

<!-- HTML has no read-only select: such a one cannot be opened. -->
<span
  class={['ui-select', className]}
  data-size={size}
  data-state={disabled ? 'disabled' : readonly ? 'readonly' : undefined}
  data-invalid={invalid || undefined}
>
  <select
    {...rest}
    bind:value
    {id}
    disabled={disabled || readonly}
    {required}
    aria-invalid={invalid || undefined}
    aria-describedby={ids(describedby, described)}
    data-placeholder={value === '' || undefined}
  >
    {#if placeholder !== undefined}
      <option value="" disabled hidden>{placeholder}</option>
    {/if}
    {#each groups as [name, list] (name)}
      {#if name}<optgroup label={name}>{@render entries(list)}</optgroup>
      {:else}{@render entries(list)}{/if}
    {/each}
  </select>
  <span class="chevron"><ChevronDown aria-hidden="true" /></span>
</span>

<style>
  .ui-select.ui-select {
    position: relative;
    display: flex;
    width: 100%;
    min-width: 0;
    color: var(--c-text);
  }
  .ui-select.ui-select > select {
    flex: 1;
    width: 100%;
    min-width: 0;
    min-height: max(var(--h-md), var(--hit));
    margin: 0;
    padding: var(--s-2) var(--s-8) var(--s-2) var(--s-4);
    border: var(--border-width) solid var(--c-control);
    border-radius: var(--r-2);
    background: var(--c-raised);
    color: var(--c-text);
    appearance: none;
    font: var(--fw-body) var(--fs-input) / var(--lh-body) var(--font-mono);
    text-overflow: ellipsis;
    opacity: 1;
    transition: background-color var(--t-fast) var(--ease);
  }
  .ui-select.ui-select[data-size='sm'] > select {
    min-height: max(var(--h-sm), var(--hit));
  }
  .ui-select.ui-select > select:hover:not(:disabled) {
    background: var(--c-hover);
  }
  .ui-select.ui-select > select:active:not(:disabled) {
    background: var(--c-bar);
  }
  .ui-select.ui-select > select:focus {
    outline: 0 solid transparent;
  }
  .ui-select.ui-select > select:focus-visible {
    outline: var(--ring-width) solid var(--c-ring);
    outline-offset: var(--ring-offset);
  }
  .ui-select.ui-select > select[data-placeholder] {
    color: var(--c-text-3);
  }
  .ui-select.ui-select[data-invalid] > select {
    border-color: var(--c-bad);
  }
  .ui-select.ui-select[data-state='readonly'] > select {
    border-color: var(--c-line-strong);
    background: none;
  }
  .ui-select.ui-select[data-state='readonly'] > .chevron {
    display: none;
  }
  .ui-select.ui-select[data-state='disabled'] > select {
    border-color: color-mix(in srgb, var(--c-control) 45%, transparent);
    background: color-mix(in srgb, var(--c-raised) 45%, transparent);
    color: color-mix(in srgb, var(--c-text) 45%, transparent);
  }
  .ui-select.ui-select[data-state='disabled'] > .chevron {
    opacity: 0.45;
  }
  option,
  optgroup {
    background: var(--c-panel);
    color: var(--c-text);
  }
  .chevron {
    position: absolute;
    inset: 0 var(--s-4) 0 auto;
    display: flex;
    align-items: center;
    color: var(--c-text-2);
    pointer-events: none;
  }
  .ui-select.ui-select .chevron :global(svg) {
    width: var(--icon-md);
    height: var(--icon-md);
    stroke-width: var(--icon-stroke);
  }
</style>
