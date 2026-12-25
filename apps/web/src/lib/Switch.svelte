<script lang="ts">
  import type { HTMLButtonAttributes } from 'svelte/elements';
  import Hidden from './Hidden.svelte';
  import Spinner from './Spinner.svelte';
  import { tip } from './Tooltip.svelte';
  import { ids } from './types';
  let {
    checked,
    label,
    about,
    busy = false,
    stateText,
    error,
    disabled,
    reason,
    showLabel = false,
    onchange,
    class: className,
    onkeydown,
    'aria-describedby': described,
    ...rest
  }: {
    /** The last confirmed value. A click only calls `onchange`. */
    checked: boolean;
    label: string;
    /** Names the thing in announcements, if the label is an action. */
    about?: string;
    /** On its way. Unlike other controls, pressing it now cancels. */
    busy?: boolean;
    /** One word for the state: "Connecting". */
    stateText?: string;
    error?: string;
    disabled?: boolean;
    reason?: string;
    showLabel?: boolean;
    onchange: (next: boolean) => void;
  } & Omit<
    HTMLButtonAttributes,
    'onchange' | 'disabled' | 'children' | 'type' | 'role'
  > = $props();

  const uid = $props.id();
  const blocked = $derived(!!reason && disabled !== false);
  const off = $derived(!!disabled && !blocked);
  const on = $derived(checked && !error);
  const word = $derived(stateText ?? (busy ? 'Working' : ''));
  const description = $derived(
    blocked
      ? reason
      : busy
        ? `${word}. Activate to cancel.`
        : (error ?? stateText),
  );
  // Announced when it changes, not when the switch appears.
  let before: string | undefined;
  let news = $state('');
  $effect(() => {
    const now = error ?? word;
    if (before !== undefined && now !== before)
      news = now ? `${about ?? label}: ${now}` : '';
    before = now;
  });

  function click() {
    if (!blocked && !off) onchange(busy ? false : !on);
  }
  function keydown(event: KeyboardEvent) {
    // A held Enter would connect and cancel in turn.
    if (event.repeat && event.key === 'Enter') event.preventDefault();
    (onkeydown as ((event: KeyboardEvent) => void) | undefined | null)?.(event);
  }
</script>

<button
  {...rest}
  type="button"
  role="switch"
  class={['ui-switch', className]}
  data-state={busy ? 'busy' : on ? 'on' : 'off'}
  data-invalid={error ? '' : undefined}
  data-blocked={blocked || undefined}
  aria-checked={on}
  aria-label={label}
  aria-busy={busy || undefined}
  aria-disabled={blocked || undefined}
  aria-describedby={ids(described, description && `${uid}-state`)}
  disabled={off}
  onclick={click}
  onkeydown={keydown}
  {@attach blocked && tip(reason!)}
>
  <span class="track">
    <span class="knob">
      {#if busy}<Spinner size={14} />{/if}
    </span>
  </span>
  {#if showLabel}<span class="text">{label}</span>{/if}
</button>
<Hidden id="{uid}-state">{description}</Hidden>
<Hidden aria-live="polite">{news}</Hidden>

<style>
  .ui-switch.ui-switch {
    /* 40 × 22 in a target of at least 44 × 28. */
    --width: 2.5rem;
    --height: 1.375rem;
    --gap: var(--s-1);
    --knob: calc(var(--height) - 2 * var(--gap) - 2 * var(--border-width));
    display: inline-flex;
    align-items: center;
    justify-content: center;
    gap: var(--s-4);
    flex: none;
    min-width: max(2.75rem, 44px);
    min-height: var(--hit);
    margin: 0;
    padding: 0;
    border: 0;
    border-radius: var(--r-2);
    background: none;
    color: var(--c-text);
    font: var(--fw-body) var(--fs-body) / var(--lh-body) var(--font-mono);
    text-align: start;
    opacity: 1;
    cursor: pointer;
  }
  .ui-switch.ui-switch:focus-visible {
    outline: 0 solid transparent;
  }
  .ui-switch.ui-switch:focus-visible > .track {
    outline: var(--ring-width) solid var(--c-ring);
    outline-offset: var(--ring-offset);
  }
  .track {
    position: relative;
    flex: none;
    width: var(--width);
    height: var(--height);
    border: var(--border-width) solid var(--ui-control, var(--c-control));
    border-radius: var(--r-round);
    background: var(--c-raised);
    transition: background-color var(--t-fast) var(--ease);
  }
  .knob {
    position: absolute;
    top: var(--gap);
    left: var(--gap);
    display: flex;
    align-items: center;
    justify-content: center;
    width: var(--knob);
    height: var(--knob);
    border-radius: var(--r-round);
    background: var(--c-text-2);
    color: var(--c-bg);
    transition: transform var(--t-fast) var(--ease);
  }
  [data-state='on'] .knob {
    background: var(--c-on-accent);
    transform: translateX(calc(var(--width) - var(--height)));
  }
  [data-state='on'] .track {
    border-color: var(--c-accent);
    background: var(--c-accent);
  }
  [data-state='busy'] .knob {
    background: var(--c-info);
    transform: translateX(calc((var(--width) - var(--height)) / 2));
  }
  [data-state='busy'] .track {
    border-color: var(--c-info);
  }
  .ui-switch.ui-switch:hover .track {
    background: var(--c-hover);
  }
  .ui-switch.ui-switch:active .track {
    background: var(--c-bar);
  }
  .ui-switch.ui-switch[data-state='on']:hover .track {
    background: var(--c-accent-hover);
  }
  .ui-switch.ui-switch[data-state='on']:active .track {
    background: var(--c-accent-press);
  }
  .ui-switch.ui-switch[data-invalid] .track {
    border-color: var(--c-bad);
  }
  .ui-switch.ui-switch:disabled,
  .ui-switch.ui-switch[data-blocked] {
    cursor: default;
  }
  .ui-switch.ui-switch:disabled > * {
    opacity: 0.45;
  }
  .ui-switch.ui-switch[data-blocked] {
    color: var(--c-text-3);
  }
  .ui-switch.ui-switch[data-blocked] .track {
    border-color: var(--c-line);
    background: none;
  }
  .ui-switch.ui-switch[data-blocked] .knob {
    background: var(--c-text-3);
  }
  .text {
    min-width: 0;
    overflow-wrap: anywhere;
  }
  @media (forced-colors: active) {
    .track {
      forced-color-adjust: none;
      border-color: ButtonText;
      background: Canvas;
    }
    .knob {
      background: ButtonText;
      color: Canvas;
    }
    .ui-switch.ui-switch[data-state='on'] .track {
      border-color: Highlight;
      background: Highlight;
    }
    .ui-switch.ui-switch[data-state='on'] .knob {
      background: HighlightText;
    }
  }
</style>
