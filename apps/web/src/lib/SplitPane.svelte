<script lang="ts">
  import type { Snippet } from 'svelte';
  import type { HTMLAttributes } from 'svelte/elements';
  let {
    direction,
    size = $bindable(),
    min = 20,
    max = 80,
    label,
    collapseBelow = 0,
    first,
    second,
    onresizeend,
    class: className,
    ...rest
  }: {
    direction: 'row' | 'column';
    /** Of the first part, in percent. */
    size: number;
    min?: number;
    max?: number;
    label: string;
    /** Narrower than this many px, the parts stand below each other. */
    collapseBelow?: number;
    first: Snippet;
    second: Snippet;
    /** After a drag or a key, the moment to store the size. */
    onresizeend?: (size: number) => void;
  } & Omit<HTMLAttributes<HTMLDivElement>, 'children'> = $props();

  const uid = $props.id();
  let box: HTMLDivElement;
  let width = $state(Infinity);
  const collapsed = $derived(width > 0 && width < collapseBelow);
  const clamp = (value: number) => Math.max(min, Math.min(max, value));
  const share = $derived(clamp(size));

  function drag(event: PointerEvent & { currentTarget: HTMLElement }) {
    if (event.button !== 0) return;
    const divider = event.currentTarget,
      pointer = event.pointerId,
      before = size;
    divider.setPointerCapture(pointer);
    const move = (event: PointerEvent) => {
      if (event.pointerId !== pointer) return;
      const area = box.getBoundingClientRect();
      const part =
        direction === 'row'
          ? (event.clientX - area.left) / area.width
          : (event.clientY - area.top) / area.height;
      if (Number.isFinite(part)) size = clamp(part * 100);
    };
    const end = (event: PointerEvent) => {
      if (event.pointerId !== pointer) return;
      divider.removeEventListener('pointermove', move);
      divider.removeEventListener('pointerup', end);
      divider.removeEventListener('pointercancel', end);
      if (size !== before) onresizeend?.(size);
    };
    divider.addEventListener('pointermove', move);
    divider.addEventListener('pointerup', end);
    divider.addEventListener('pointercancel', end);
  }
  function set(next: number) {
    if (clamp(next) === size) return;
    size = clamp(next);
    onresizeend?.(size);
  }
  function keydown(event: KeyboardEvent) {
    if (event.altKey || event.ctrlKey || event.metaKey || event.shiftKey)
      return;
    const [less, more] =
      direction === 'row'
        ? ['ArrowLeft', 'ArrowRight']
        : ['ArrowUp', 'ArrowDown'];
    if (event.key === less) set(share - 5);
    else if (event.key === more) set(share + 5);
    else if (event.key === 'Home') set(min);
    else if (event.key === 'End') set(max);
    else return;
    event.preventDefault();
  }
</script>

<div
  {...rest}
  bind:this={box}
  bind:clientWidth={width}
  class={['ui-split', className]}
  data-direction={collapsed ? 'column' : direction}
  data-state={collapsed ? 'collapsed' : undefined}
  style:--share={share}
>
  <div class="part first" id="{uid}-first">{@render first()}</div>
  {#if !collapsed}
    <!-- A separator that moves is a widget. -->
    <!-- svelte-ignore a11y_no_noninteractive_element_interactions -->
    <!-- svelte-ignore a11y_no_noninteractive_tabindex -->
    <div
      class="divider"
      role="separator"
      tabindex="0"
      aria-label={label}
      aria-orientation={direction === 'row' ? 'vertical' : 'horizontal'}
      aria-controls="{uid}-first"
      aria-valuenow={Math.round(share)}
      aria-valuemin={min}
      aria-valuemax={max}
      onpointerdown={drag}
      ondblclick={() => set(50)}
      onkeydown={keydown}
    ></div>
  {/if}
  <div class="part second">{@render second()}</div>
</div>

<style>
  .ui-split.ui-split {
    --bar: 5px;
    display: flex;
    width: 100%;
    height: 100%;
    min-width: 0;
    min-height: 0;
  }
  .ui-split.ui-split[data-direction='column'] {
    flex-direction: column;
  }
  .part {
    min-width: 0;
    min-height: 0;
    overflow: auto;
  }
  .first {
    flex: 0 0 calc((100% - var(--bar)) * var(--share) / 100);
  }
  .second {
    flex: 1 1 0;
  }
  .ui-split.ui-split[data-state='collapsed'] {
    height: auto;
  }
  .ui-split.ui-split[data-state='collapsed'] > .part {
    flex: none;
  }
  .divider {
    position: relative;
    z-index: var(--z-divider);
    flex: none;
    width: var(--bar);
    border: solid var(--c-line);
    border-width: 0 0 0 var(--border-width);
    background: var(--c-bg);
    cursor: col-resize;
    touch-action: none;
    transition: background-color var(--t-fast) var(--ease);
  }
  [data-direction='column'] > .divider {
    width: auto;
    height: var(--bar);
    border-width: var(--border-width) 0 0;
    cursor: row-resize;
  }
  /* 11 px to grab. */
  .divider::after {
    content: '';
    position: absolute;
    inset: 0 -3px;
  }
  [data-direction='column'] > .divider::after {
    inset: -3px 0;
  }
  .divider:hover {
    background: var(--c-control);
  }
  .divider:active {
    background: var(--c-accent);
  }
  .divider:focus-visible {
    outline: var(--ring-width) solid var(--c-ring);
    outline-offset: 0;
  }
  @media (pointer: coarse) {
    .divider::after {
      inset: 0 calc((44px - var(--bar)) / -2);
    }
    [data-direction='column'] > .divider::after {
      inset: calc((44px - var(--bar)) / -2) 0;
    }
  }
</style>
