<script lang="ts">
  import type { HTMLInputAttributes } from 'svelte/elements';
  import { Eye, EyeOff, X } from '@lucide/svelte';
  import { ids, type Control, type Icon } from './types';
  let {
    value = $bindable(''),
    ref = $bindable(),
    type = 'text',
    prefix: Prefix,
    clearable = false,
    reveal = true,
    mono = true,
    size = 'md',
    onenter,
    id,
    disabled = false,
    readonly = false,
    required = false,
    invalid = false,
    describedby,
    class: className,
    oninput,
    onkeydown,
    'aria-describedby': described,
    ...rest
  }: {
    value: string;
    ref?: HTMLInputElement;
    type?: 'text' | 'password' | 'search' | 'number' | 'url';
    prefix?: Icon;
    clearable?: boolean;
    /** Off for SSH prompts and pasted keys: no "Show password" button. */
    reveal?: boolean;
    mono?: boolean;
    size?: 'sm' | 'md';
    onenter?: () => void;
  } & Control &
    Omit<
      HTMLInputAttributes,
      'value' | 'type' | 'prefix' | 'size' | keyof Control
    > = $props();

  let shown = $state(false);

  function clear() {
    if (!ref) return;
    ref.value = '';
    ref.focus();
    // As if it was deleted by hand, so whoever listens for typing hears it.
    ref.dispatchEvent(new Event('input', { bubbles: true }));
  }
  type Typed<E extends Event> = E & { currentTarget: HTMLInputElement };
  function input(event: Typed<Event>) {
    // By hand, because bind:value turns the text of a number field into a
    // number.
    value = event.currentTarget.value;
    (oninput as ((event: Event) => void) | undefined | null)?.(event);
  }
  function keydown(event: Typed<KeyboardEvent>) {
    (onkeydown as ((event: KeyboardEvent) => void) | undefined | null)?.(event);
    if (event.defaultPrevented || event.isComposing) return;
    if (event.key === 'Enter' && onenter) {
      event.preventDefault();
      if (!event.repeat) onenter();
    } else if (event.key === 'Escape' && clearable && value && !readonly) {
      event.preventDefault();
      event.stopPropagation();
      clear();
    }
  }
</script>

<span
  class={['ui-input', className]}
  data-size={size}
  data-state={disabled ? 'disabled' : readonly ? 'readonly' : undefined}
  data-invalid={invalid || undefined}
>
  {#if Prefix}<span class="prefix"><Prefix aria-hidden="true" /></span>{/if}
  <input
    autocomplete="off"
    autocapitalize="off"
    spellcheck={!mono}
    {...rest}
    bind:this={ref}
    type={type === 'password' && shown ? 'text' : type}
    {id}
    {value}
    {disabled}
    {readonly}
    {required}
    aria-invalid={invalid || undefined}
    aria-describedby={ids(describedby, described)}
    data-prose={!mono || undefined}
    oninput={input}
    onkeydown={keydown}
  />
  {#if clearable && value && !disabled && !readonly}
    <button type="button" aria-label="Clear" onclick={clear}>
      <X aria-hidden="true" />
    </button>
  {/if}
  {#if type === 'password' && reveal && !disabled}
    <button
      type="button"
      aria-label="Show password"
      aria-pressed={shown}
      onclick={() => (shown = !shown)}
    >
      {#if shown}<EyeOff aria-hidden="true" />{:else}<Eye
          aria-hidden="true"
        />{/if}
    </button>
  {/if}
</span>

<style>
  .ui-input.ui-input {
    display: flex;
    align-items: center;
    width: 100%;
    min-width: 0;
    min-height: max(var(--h-md), var(--hit));
    border: var(--border-width) solid var(--c-control);
    border-radius: var(--r-2);
    background: var(--c-raised);
    color: var(--c-text);
    transition: background-color var(--t-fast) var(--ease);
  }
  .ui-input.ui-input[data-size='sm'] {
    min-height: max(var(--h-sm), var(--hit));
  }
  .ui-input.ui-input:hover:not([data-state], :focus-within) {
    background: var(--c-hover);
  }
  .ui-input.ui-input:has(> input:focus-visible) {
    outline: var(--ring-width) solid var(--c-ring);
    outline-offset: var(--ring-offset);
  }
  .ui-input.ui-input[data-invalid] {
    border-color: var(--c-bad);
  }
  .ui-input.ui-input[data-state='readonly'] {
    border-color: var(--c-line-strong);
    background: none;
  }
  .ui-input.ui-input[data-state='disabled'] {
    border-color: color-mix(in srgb, var(--c-control) 45%, transparent);
    background: color-mix(in srgb, var(--c-raised) 45%, transparent);
  }
  .ui-input.ui-input[data-state='disabled'] > * {
    opacity: 0.45;
  }
  .ui-input.ui-input > input {
    flex: 1;
    width: 0;
    min-width: 0;
    min-height: 0;
    margin: 0;
    padding: var(--s-2) var(--s-4);
    border: 0;
    outline: 0;
    background: none;
    color: inherit;
    appearance: none;
    font: var(--fw-body) var(--fs-input) / var(--lh-body) var(--font-mono);
    text-overflow: ellipsis;
  }
  .ui-input.ui-input > input[data-prose] {
    font-family: var(--font-prose);
  }
  .ui-input.ui-input > input::placeholder {
    color: var(--c-text-3);
    opacity: 1;
  }
  .ui-input.ui-input > input::-webkit-search-cancel-button,
  .ui-input.ui-input > input::-webkit-inner-spin-button {
    display: none;
  }
  .prefix {
    display: inline-flex;
    flex: none;
    margin-left: var(--s-4);
    color: var(--c-text-3);
  }
  .ui-input.ui-input :global(svg) {
    width: var(--icon-md);
    height: var(--icon-md);
    stroke-width: var(--icon-stroke);
  }
  .ui-input.ui-input > button {
    display: inline-flex;
    align-items: center;
    justify-content: center;
    align-self: stretch;
    flex: none;
    min-width: var(--hit);
    /* Over the border, for the full height as a target. */
    margin: calc(-1 * var(--border-width));
    margin-left: 0;
    padding: 0;
    border: 0;
    border-radius: var(--r-2);
    background: none;
    color: var(--c-text-2);
  }
  .ui-input.ui-input > button:hover {
    background: var(--c-hover);
    color: var(--c-text);
  }
  .ui-input.ui-input > button:focus-visible {
    outline: var(--ring-width) solid var(--c-ring);
    outline-offset: var(--ring-inset);
  }
</style>
