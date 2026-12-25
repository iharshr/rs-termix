<script lang="ts">
  import type { HTMLTextareaAttributes } from 'svelte/elements';
  import { ids, type Control } from './types';
  let {
    value = $bindable(''),
    ref = $bindable(),
    rows = 4,
    mono = true,
    wrap = true,
    size = 'md',
    onenter,
    id,
    disabled = false,
    readonly = false,
    required = false,
    invalid = false,
    describedby,
    class: className,
    onkeydown,
    'aria-describedby': described,
    ...rest
  }: {
    value: string;
    ref?: HTMLTextAreaElement;
    rows?: number;
    mono?: boolean;
    wrap?: boolean;
    size?: 'sm' | 'md';
    /** Ctrl+Enter, on a Mac Command+Enter. Enter alone is a new line. */
    onenter?: () => void;
  } & Control &
    Omit<
      HTMLTextareaAttributes,
      'value' | 'rows' | 'wrap' | keyof Control
    > = $props();

  function keydown(
    event: KeyboardEvent & { currentTarget: HTMLTextAreaElement },
  ) {
    (onkeydown as ((event: KeyboardEvent) => void) | undefined | null)?.(event);
    if (event.defaultPrevented || event.isComposing || !onenter) return;
    if (event.key === 'Enter' && (event.ctrlKey || event.metaKey)) {
      event.preventDefault();
      if (!event.repeat) onenter();
    }
  }
</script>

<textarea
  autocomplete="off"
  autocapitalize="off"
  spellcheck={!mono}
  {...rest}
  bind:this={ref}
  bind:value
  class={['ui-area', className]}
  data-size={size}
  data-state={disabled ? 'disabled' : readonly ? 'readonly' : undefined}
  data-invalid={invalid || undefined}
  data-prose={!mono || undefined}
  wrap={wrap ? 'soft' : 'off'}
  {id}
  {rows}
  {disabled}
  {readonly}
  {required}
  aria-invalid={invalid || undefined}
  aria-describedby={ids(describedby, described)}
  onkeydown={keydown}></textarea>

<style>
  .ui-area.ui-area {
    display: block;
    width: 100%;
    min-width: 0;
    min-height: max(var(--h-md), var(--hit));
    margin: 0;
    padding: var(--s-3) var(--s-4);
    border: var(--border-width) solid var(--c-control);
    border-radius: var(--r-2);
    background: var(--c-raised);
    color: var(--c-text);
    font: var(--fw-body) var(--fs-input) / var(--lh-body) var(--font-mono);
    resize: vertical;
    transition: background-color var(--t-fast) var(--ease);
  }
  .ui-area.ui-area[data-size='sm'] {
    padding: var(--s-2) var(--s-3);
  }
  .ui-area.ui-area[data-prose] {
    font-family: var(--font-prose);
  }
  .ui-area.ui-area::placeholder {
    color: var(--c-text-3);
    opacity: 1;
  }
  .ui-area.ui-area:hover:not([data-state], :focus) {
    background: var(--c-hover);
  }
  .ui-area.ui-area:focus {
    outline: 0 solid transparent;
  }
  .ui-area.ui-area:focus-visible {
    outline: var(--ring-width) solid var(--c-ring);
    outline-offset: var(--ring-offset);
  }
  .ui-area.ui-area[data-invalid] {
    border-color: var(--c-bad);
  }
  .ui-area.ui-area[data-state='readonly'] {
    border-color: var(--c-line-strong);
    background: none;
  }
  /* The text fades by colour: opacity would fade the ring as well. */
  .ui-area.ui-area[data-state='disabled'] {
    border-color: color-mix(in srgb, var(--c-control) 45%, transparent);
    background: color-mix(in srgb, var(--c-raised) 45%, transparent);
    color: color-mix(in srgb, var(--c-text) 45%, transparent);
    resize: none;
  }
</style>
