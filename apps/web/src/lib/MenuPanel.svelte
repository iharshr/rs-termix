<script lang="ts">
  import { onMount } from 'svelte';
  import { Check } from '@lucide/svelte';
  import Hidden from './Hidden.svelte';
  import { keyText } from './keys';
  import type { MenuItem, Point } from './menu-state.svelte';
  import { place, pushOverlay, restoreFocus, type Placement } from './overlays';
  import { typeahead } from './search';
  import { ids } from './types';
  let {
    items,
    label,
    at,
    opener,
    placement = 'bottom-start',
    first = 'first',
    id,
    onclose,
  }: {
    items: MenuItem[];
    label: string;
    at: Point | HTMLElement;
    opener: Element | null;
    placement?: Placement;
    first?: 'first' | 'last';
    id?: string;
    onclose: () => void;
  } = $props();

  const uid = $props.id();
  type Entry = Exclude<MenuItem, 'separator'>;
  let panel: HTMLDivElement;
  let done = false;
  const jump = typeahead();
  const entries = () => [
    ...panel.querySelectorAll<HTMLElement>('[role^="menuitem"]'),
  ];
  // As in Button: with `disabled: false` the reason does not apply.
  const why = (item: Entry) =>
    item.disabled === false ? undefined : item.reason;
  const blocked = (item: Entry) => !!item.disabled || !!why(item);
  // With one checked item all others leave room for the mark.
  const marks = $derived(
    items.some((item) => item !== 'separator' && item.checked !== undefined),
  );

  onMount(() => {
    panel.showPopover();
    place(panel, at, placement);
    const pop = pushOverlay({ element: () => panel, escape: () => close() });
    const list = entries();
    (first === 'last' ? list.at(-1) : list[0])?.focus({ preventScroll: true });
    const outside = (event: Event) => {
      const target = event.target as Node;
      if (panel.contains(target)) return;
      // The button toggles the menu by itself.
      if (at instanceof HTMLElement && at.contains(target)) return;
      close(false);
    };
    const leave = () => close();
    window.addEventListener('pointerdown', outside, true);
    window.addEventListener('blur', leave);
    window.addEventListener('resize', leave);
    return () => {
      done = true;
      pop();
      window.removeEventListener('pointerdown', outside, true);
      window.removeEventListener('blur', leave);
      window.removeEventListener('resize', leave);
    };
  });

  function close(back = true) {
    if (done) return;
    done = true;
    // Also after a click outside, unless the click takes the focus itself.
    if (back || panel.contains(document.activeElement)) restoreFocus(opener);
    onclose();
  }
  function run(item: Entry) {
    if (blocked(item)) return;
    // First, so a dialog that the item opens returns the focus to the opener.
    close();
    item.run();
  }
  function keydown(event: KeyboardEvent) {
    const list = entries(),
      index = list.indexOf(document.activeElement as HTMLElement);
    const go = (next: number) =>
      list[(next + list.length) % list.length]?.focus();
    if (event.key === 'ArrowDown') go(index + 1);
    else if (event.key === 'ArrowUp') go(index < 0 ? -1 : index - 1);
    else if (event.key === 'Home') go(0);
    else if (event.key === 'End') go(-1);
    else if (event.key === 'Tab') close();
    else if (event.key === 'Enter' || event.key === ' ') {
      if (event.repeat) event.preventDefault();
      event.stopPropagation();
      return;
    } else if (
      event.key.length === 1 &&
      !event.ctrlKey &&
      !event.metaKey &&
      !event.altKey
    ) {
      const texts = items.filter((item) => item !== 'separator');
      const found = jump.find(
        event.key,
        event.timeStamp,
        texts.length,
        index,
        (i) => texts[i].label,
      );
      if (found >= 0) go(found);
    } else return;
    event.preventDefault();
    event.stopPropagation();
  }
</script>

<div
  bind:this={panel}
  {id}
  class="ui-menu"
  role="menu"
  aria-label={label}
  tabindex="-1"
  popover="manual"
  data-marks={marks || undefined}
  onkeydown={keydown}
  onfocusout={(event) => {
    const to = event.relatedTarget;
    if (!(to instanceof Node) || panel.contains(to)) return;
    if (at instanceof HTMLElement && at.contains(to)) return;
    close(false);
  }}
>
  {#each items as item, index (index)}
    {#if item === 'separator'}
      <div class="line" role="separator"></div>
    {:else}
      <button
        type="button"
        class="ui-menu-item"
        role={item.checked === undefined ? 'menuitem' : 'menuitemcheckbox'}
        tabindex="-1"
        aria-checked={item.checked}
        aria-disabled={blocked(item) || undefined}
        aria-describedby={ids(why(item) && `${uid}-${index}`)}
        data-variant={item.danger ? 'danger' : undefined}
        onclick={() => run(item)}
        onpointermove={(event) => {
          if (event.pointerType !== 'touch')
            event.currentTarget.focus({ preventScroll: true });
        }}
      >
        {#if marks}
          <span class="icon">
            {#if item.checked}<Check aria-hidden="true" />{/if}
          </span>
        {/if}
        {#if item.icon}
          <span class="icon"><item.icon aria-hidden="true" /></span>
        {/if}
        <span class="text">
          {item.label}
          {#if why(item)}
            <span class="reason" aria-hidden="true">{why(item)}</span>
          {/if}
        </span>
        {#if item.keys}
          <span class="keys" aria-hidden="true">{keyText(item.keys)}</span>
        {/if}
      </button>
    {/if}
  {/each}
  {#each items as item, index (index)}
    {#if item !== 'separator' && why(item)}
      <Hidden id="{uid}-{index}" hidden>{why(item)}</Hidden>
    {/if}
  {/each}
</div>

<style>
  .ui-menu.ui-menu {
    position: fixed;
    inset: auto;
    width: max-content;
    min-width: 11.25rem;
    max-width: min(22.5rem, calc(100vw - var(--s-4)));
    max-height: calc(100dvh - var(--s-4));
    margin: 0;
    padding: var(--s-2);
    border: var(--border-width) solid var(--c-line-strong);
    border-radius: var(--r-3);
    outline: 0 solid transparent;
    background: var(--c-panel);
    color: var(--c-text);
    box-shadow: var(--shadow-pop);
    overflow: auto;
    font: var(--fw-body) var(--fs-body) / var(--lh-body) var(--font-mono);
    animation: enter var(--t-base) var(--ease);
  }
  .line {
    height: var(--border-width);
    margin: var(--s-2) 0;
    background: var(--c-line);
  }
  .ui-menu-item.ui-menu-item {
    display: flex;
    align-items: flex-start;
    gap: var(--s-4);
    width: 100%;
    min-height: var(--hit);
    margin: 0;
    padding: var(--s-2) var(--s-4);
    border: 0;
    border-radius: var(--r-2);
    background: none;
    color: var(--c-text);
    font: inherit;
    text-align: start;
    cursor: pointer;
  }
  .ui-menu-item.ui-menu-item:is(:hover, :focus) {
    background: var(--c-hover);
  }
  .ui-menu-item.ui-menu-item:active {
    background: var(--c-raised);
  }
  .ui-menu-item.ui-menu-item:focus-visible {
    outline: var(--ring-width) solid var(--c-ring);
    outline-offset: var(--ring-inset);
  }
  .ui-menu-item.ui-menu-item[data-variant='danger'] {
    color: var(--c-bad);
  }
  .ui-menu-item.ui-menu-item[aria-disabled] {
    color: var(--c-text-3);
    cursor: default;
  }
  .icon {
    display: inline-flex;
    align-items: center;
    flex: none;
    width: var(--icon-md);
    height: var(--lh-body);
  }
  .ui-menu-item.ui-menu-item .icon :global(svg) {
    width: var(--icon-md);
    height: var(--icon-md);
    stroke-width: var(--icon-stroke);
  }
  .text {
    flex: 1;
    min-width: 0;
    overflow-wrap: anywhere;
  }
  .reason {
    display: block;
    color: var(--c-text-2);
    font: var(--fw-caption) var(--fs-caption) / var(--lh-caption)
      var(--font-prose);
  }
  .keys {
    flex: none;
    margin-left: var(--s-5);
    color: var(--c-text-2);
    font-size: var(--fs-caption);
  }
  @keyframes enter {
    from {
      opacity: 0;
      transform: translateY(calc(-1 * var(--s-2)));
    }
  }
  @media (forced-colors: active) {
    .ui-menu-item.ui-menu-item:is(:hover, :focus) {
      outline: 2px solid Highlight;
      outline-offset: -2px;
    }
    .ui-menu-item.ui-menu-item[aria-disabled] {
      color: GrayText;
    }
  }
</style>
