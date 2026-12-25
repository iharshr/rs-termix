<script lang="ts">
  import type { Snippet } from 'svelte';
  import type { HTMLButtonAttributes } from 'svelte/elements';
  import Hidden from './Hidden.svelte';
  import Spinner from './Spinner.svelte';
  import { tip } from './Tooltip.svelte';
  import { ids, type Icon as IconType } from './types';

  type Common = {
    variant?: 'primary' | 'secondary' | 'ghost' | 'danger';
    size?: 'sm' | 'md' | 'lg';
    busy?: boolean;
    /** Shown instead of the label while busy: "Saving…". */
    busyLabel?: string;
    disabled?: boolean;
    /**
     * Why the button does nothing. It stays focusable and readable. With
     * `disabled={false}` the reason does not apply.
     */
    reason?: string;
    /** For a button that switches something on and off. */
    pressed?: boolean;
    expanded?: boolean;
    href?: string;
    target?: string;
    rel?: string;
  } & Omit<HTMLButtonAttributes, 'children' | 'disabled'>;
  type Props = Common &
    (
      | { iconOnly?: false; icon?: IconType; label?: never; children: Snippet }
      | { iconOnly: true; icon: IconType; label: string; children?: never }
    );

  let {
    variant = 'secondary',
    size = 'md',
    icon: Icon,
    iconOnly = false,
    label,
    busy = false,
    busyLabel,
    disabled,
    reason,
    pressed,
    expanded,
    href,
    children,
    class: className,
    onclick,
    onkeydown,
    'aria-describedby': describedby,
    ...rest
  }: Props = $props();

  const uid = $props.id();
  const blocked = $derived(!!reason && disabled !== false);
  const off = $derived(!!disabled && !blocked);
  const shared = $derived({
    'aria-label': label,
    'aria-pressed': pressed,
    'aria-expanded': expanded,
    ...rest,
    class: ['ui-btn', className],
    'data-variant': variant,
    'data-size': size,
    'data-state': busy
      ? 'busy'
      : blocked
        ? 'blocked'
        : off
          ? 'disabled'
          : undefined,
    'data-icon-only': iconOnly || undefined,
    'aria-busy': busy || undefined,
    'aria-disabled': blocked || (off && href !== undefined) || undefined,
    'aria-describedby': ids(describedby, blocked && `${uid}-why`),
    onclick: click,
    onkeydown: keydown,
  } as const);

  function click(event: MouseEvent) {
    if (busy || blocked || off) {
      event.preventDefault();
      event.stopPropagation();
      return;
    }
    (onclick as ((event: MouseEvent) => void) | undefined | null)?.(event);
  }
  function keydown(event: KeyboardEvent) {
    // A held Enter would press the button again and again.
    if (event.repeat && event.key === 'Enter') event.preventDefault();
    (onkeydown as ((event: KeyboardEvent) => void) | undefined | null)?.(event);
  }
</script>

{#snippet content()}
  {#if Icon}
    <span class="icon">
      {#if busy}<Spinner size={size === 'sm' ? 14 : 16} />{:else}<Icon
          aria-hidden="true"
        />{/if}
    </span>
  {/if}
  {#if children}
    <span
      class="label"
      data-busy={busyLabel}
      data-lead={(busyLabel && !Icon) || undefined}
    >
      <span class="text">{@render children()}</span>
      {#if busy && busyLabel && !Icon}
        <span class="lead"><Spinner size={size === 'sm' ? 14 : 16} /></span>
      {/if}
    </span>
  {/if}
  {#if busy && !Icon && !busyLabel}
    <span class="over"><Spinner size={size === 'sm' ? 14 : 16} /></span>
  {/if}
{/snippet}

{#if href !== undefined}
  <a
    {...shared as Record<string, unknown>}
    href={busy || blocked || off ? undefined : href}
    role={busy || blocked || off ? 'link' : undefined}
    tabindex={blocked || busy ? 0 : undefined}
    {@attach blocked ? tip(reason!) : label && tip(label)}
  >
    {@render content()}
  </a>
{:else}
  <button
    type="button"
    {...shared}
    disabled={off}
    {@attach blocked ? tip(reason!) : label && tip(label)}
  >
    {@render content()}
  </button>
{/if}
{#if blocked}<Hidden id="{uid}-why">{reason}</Hidden>{/if}

<style>
  .ui-btn.ui-btn {
    --fill: var(--c-raised);
    --fill-hover: var(--c-hover);
    --fill-press: var(--c-bar);
    --edge: var(--c-line-strong);
    --ink: var(--c-text);
    --icon: var(--icon-md);
    position: relative;
    display: inline-flex;
    align-items: center;
    justify-content: center;
    gap: var(--s-3);
    flex: none;
    max-width: 100%;
    min-width: var(--hit);
    min-height: max(var(--h-md), var(--hit));
    margin: 0;
    padding: 0 var(--s-5);
    border: var(--border-width) solid var(--edge);
    border-radius: var(--r-2);
    background: var(--fill);
    color: var(--ink);
    font: var(--fw-body) var(--fs-body) / var(--lh-body) var(--font-mono);
    text-decoration: none;
    text-align: center;
    opacity: 1;
    cursor: pointer;
    transition:
      background-color var(--t-fast) var(--ease),
      border-color var(--t-fast) var(--ease);
  }
  .ui-btn.ui-btn[data-size='sm'] {
    --icon: var(--icon-sm);
    min-height: max(var(--h-sm), var(--hit));
    padding: 0 var(--s-4);
  }
  .ui-btn.ui-btn[data-size='lg'] {
    min-height: var(--h-lg);
    padding: 0 var(--s-6);
  }
  .ui-btn.ui-btn[data-icon-only] {
    aspect-ratio: 1;
    padding: 0;
  }
  .ui-btn.ui-btn[data-variant='primary'] {
    --fill: var(--c-accent);
    --fill-hover: var(--c-accent-hover);
    --fill-press: var(--c-accent-press);
    --edge: transparent;
    --ink: var(--c-on-accent);
    font-weight: var(--fw-strong);
  }
  .ui-btn.ui-btn[data-variant='danger'] {
    --fill: var(--c-danger);
    --fill-hover: var(--c-danger-hover);
    --fill-press: var(--c-danger);
    --edge: transparent;
    --ink: var(--c-on-danger);
    font-weight: var(--fw-strong);
  }
  .ui-btn.ui-btn[data-variant='ghost'] {
    --fill: transparent;
    --edge: transparent;
    --ink: var(--c-text-2);
  }
  .ui-btn.ui-btn[data-variant='ghost']:hover {
    --ink: var(--c-text);
  }
  .ui-btn.ui-btn[aria-pressed='true'] {
    --fill: var(--c-selected);
    --fill-hover: var(--c-selected-hover);
    --edge: var(--c-accent);
    --ink: var(--c-accent-text);
  }
  .ui-btn.ui-btn[aria-expanded='true'] {
    --fill: var(--c-hover);
    --ink: var(--c-text);
  }
  .ui-btn.ui-btn:hover {
    background: var(--fill-hover);
  }
  .ui-btn.ui-btn:active {
    background: var(--fill-press);
  }
  .ui-btn.ui-btn:focus-visible {
    outline: var(--ring-width) solid var(--c-ring);
    outline-offset: var(--ring-offset);
  }
  .ui-btn.ui-btn[data-state='busy'] {
    background: var(--fill);
    cursor: progress;
  }
  .ui-btn.ui-btn[data-state='disabled'] {
    border-color: color-mix(in srgb, var(--edge) 45%, transparent);
    background: color-mix(in srgb, var(--fill) 45%, transparent);
    cursor: default;
  }
  .ui-btn.ui-btn[data-state='disabled'] > span {
    opacity: 0.45;
  }
  .ui-btn.ui-btn[data-state='blocked'] {
    --ink: var(--c-text-3);
    border-color: var(--c-line);
    background: none;
    cursor: default;
  }
  .icon,
  .lead,
  .over {
    display: inline-flex;
    align-items: center;
    justify-content: center;
    flex: none;
  }
  .icon {
    width: var(--icon);
    height: var(--icon);
  }
  .ui-btn.ui-btn .icon :global(svg) {
    width: var(--icon);
    height: var(--icon);
    stroke-width: var(--icon-stroke);
  }
  .over {
    position: absolute;
    inset: 0;
  }
  /* Both texts share one cell, so the width never changes. */
  .label {
    position: relative;
    display: inline-grid;
    min-width: 0;
    padding: var(--s-2) 0;
  }
  .label > .text,
  .label[data-busy]::after {
    grid-area: 1 / 1;
    min-width: 0;
    overflow-wrap: anywhere;
  }
  .label[data-busy]::after {
    content: attr(data-busy);
    visibility: hidden;
  }
  .label[data-lead]::after {
    padding-left: calc(var(--icon) + var(--s-3));
  }
  .lead {
    position: absolute;
    inset: 0 auto 0 0;
  }
  [data-state='busy'] > .label[data-busy] > .text {
    visibility: hidden;
  }
  [data-state='busy'] > .label[data-busy]::after {
    visibility: visible;
  }
  [data-state='busy']:not([data-icon-only]) > .label:has(+ .over) {
    opacity: 0;
  }
  @media (forced-colors: active) {
    .ui-btn.ui-btn {
      border-color: ButtonText;
    }
    .ui-btn.ui-btn[aria-pressed='true'] {
      border-color: Highlight;
      outline: 1px solid Highlight;
    }
    .ui-btn.ui-btn[data-state='disabled'],
    .ui-btn.ui-btn[data-state='blocked'] {
      border-color: GrayText;
      color: GrayText;
    }
  }
</style>
