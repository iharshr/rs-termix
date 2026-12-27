<script lang="ts" generics="T">
  import { flushSync, untrack, type Snippet } from 'svelte';
  import type { Attachment } from 'svelte/attachments';
  import type { HTMLAttributes } from 'svelte/elements';
  import { TYPING } from './guard';
  import { contextTarget } from './menu-state.svelte';
  import { focusables } from './overlays';
  import { typeahead } from './search';
  import {
    fixedLayout,
    scrollFor,
    variableLayout,
    visibleRange,
  } from './window';

  type RowState = { active: boolean; selected: boolean };
  let {
    items,
    key,
    row,
    height,
    estimate = 36,
    label,
    overscan = 8,
    selected,
    active = $bindable(),
    as,
    level,
    expanded,
    busy,
    text,
    activateOn = 'double',
    ontoggle,
    onactivate,
    onselect,
    oncontext,
    empty,
    header,
    class: className,
    ...rest
  }: {
    items: T[];
    /** Unique in the list. */
    key: (item: T) => string;
    row: Snippet<[item: T, index: number, state: RowState]>;
    /** px at a root of 16. Undefined: measured, starting with `estimate`. */
    height: number | ((item: T, index: number) => number | undefined);
    estimate?: number;
    label: string;
    overscan?: number;
    selected?: Set<string>;
    active?: string;
    as: 'list' | 'listbox' | 'grid' | 'tree';
    level?: (item: T) => number;
    /** Undefined for a row that is no folder. */
    expanded?: (item: T) => boolean | undefined;
    busy?: (item: T) => boolean;
    /** The name that typing jumps to. Rows out of sight have no text. */
    text?: (item: T) => string;
    /** Which click activates. A tap always does. */
    activateOn?: 'click' | 'double';
    ontoggle?: (item: T, open: boolean) => void;
    onactivate?: (item: T) => void;
    onselect?: (keys: Set<string>) => void;
    oncontext?: (item: T, at: { x: number; y: number }) => void;
    empty?: Snippet;
    header?: Snippet;
  } & Omit<
    HTMLAttributes<HTMLDivElement>,
    'children' | 'onselect' | 'ontoggle'
  > = $props();

  let scroller = $state<HTMLDivElement>();
  let rows = $state<HTMLElement>();
  let outerHeight = $state(0),
    headHeight = $state(0),
    scrollTop = $state(0);
  let root = $state(16),
    coarse = $state(false);
  // Counts corrections of measured rows, which change a layout in place.
  let version = $state(0);
  // Rows of a tree have controls, or not. Known once they were rendered.
  let controls = $state(false);

  const interactive = $derived(as !== 'list');
  const cells = $derived(as === 'grid' || (as === 'tree' && controls));
  const containerRole = $derived(as === 'tree' && controls ? 'treegrid' : as);
  const rowRole = $derived(
    cells
      ? 'row'
      : ({ list: 'listitem', listbox: 'option', tree: 'treeitem', grid: 'row' }[
          as
        ] as 'listitem' | 'option' | 'treeitem' | 'row'),
  );
  const viewport = $derived(Math.max(0, outerHeight - headHeight));
  const positions = $derived(new Map(items.map((item, i) => [key(item), i])));
  const px = (value: number) => Math.max((value * root) / 16, coarse ? 44 : 0);

  const measured = new Map<string, number>();
  const layout = $derived.by(() => {
    const given = height;
    if (typeof given === 'number') return fixedLayout(items.length, px(given));
    return variableLayout(items.length, (i) => {
      const own = given(items[i], i);
      return own === undefined
        ? (measured.get(key(items[i])) ?? px(estimate))
        : px(own);
    });
  });
  const isMeasured = (item: T, i: number) =>
    typeof height !== 'number' && height(item, i) === undefined;
  const total = $derived.by(() => {
    void version;
    return layout.total;
  });
  const topOf = (i: number) => {
    void version;
    return layout.top(i);
  };
  const chosen = (i: number) => interactive && !!selected?.has(key(items[i]));
  const range = $derived.by(() => {
    void version;
    return visibleRange(layout, scrollTop, viewport, overscan);
  });
  const activeIndex = $derived(
    active === undefined ? undefined : positions.get(active),
  );
  // The one row that Tab reaches: the active one, else the first in sight.
  const stop = $derived.by(() => {
    void version;
    if (interactive) return activeIndex ?? layout.at(scrollTop);
  });
  // The active row stays, or the focus would be lost by scrolling.
  const shown = $derived.by(() => {
    const list = Array.from(
      { length: range.end - range.start },
      (_, i) => range.start + i,
    );
    if (interactive && activeIndex !== undefined) {
      if (activeIndex < range.start) list.unshift(activeIndex);
      else if (activeIndex >= range.end) list.push(activeIndex);
    }
    return list;
  });
  // Place among the siblings, for a tree.
  const siblings = $derived.by(() => {
    if (as !== 'tree' || controls) return;
    const place = new Uint32Array(items.length),
      size = new Uint32Array(items.length);
    let open: number[][] = [];
    const finish = (group: number[] | undefined) =>
      group?.forEach((i) => (size[i] = group.length));
    items.forEach((item, i) => {
      const depth = Math.max(1, level?.(item) ?? 1);
      for (const group of open.splice(depth)) finish(group);
      (open[depth - 1] ??= []).push(i);
      place[i] = open[depth - 1].length;
    });
    for (const group of open) finish(group);
    return { place, size };
  });

  // --- Scrolling -----------------------------------------------------------

  // The first row in sight, to find the place again when the items change.
  let top: { key: string; offset: number } | undefined;
  let adjust = false;
  function remember() {
    const i = layout.at(scrollTop);
    top =
      scrollTop > 0 && items.length
        ? { key: key(items[i]), offset: scrollTop - layout.top(i) }
        : undefined;
  }
  function scrolled() {
    if (!scroller) return;
    scrollTop = scroller.scrollTop;
    remember();
  }
  // Heights of rows that are gone, once they are the most of them.
  $effect.pre(() => {
    if (measured.size <= 2 * positions.size) return;
    for (const k of measured.keys()) if (!positions.has(k)) measured.delete(k);
  });
  $effect.pre(() => {
    const next = layout,
      where = positions;
    untrack(() => {
      const i = top && where.get(top.key);
      if (i === undefined) return;
      const wanted = next.top(i) + top!.offset;
      if (Math.abs(wanted - scrollTop) < 0.5) return;
      scrollTop = wanted;
      adjust = true;
    });
  });
  function settle() {
    if (!scroller) return;
    if (adjust) scroller.scrollTop = scrollTop;
    adjust = false;
    if (scroller.scrollTop !== scrollTop) scrolled();
  }
  $effect(() => {
    void layout;
    untrack(settle);
  });
  function scrollTo(i: number, block: 'nearest' | 'center' = 'nearest') {
    if (!scroller) return;
    // Rows on the way may turn out to have another height.
    for (let round = 0; round < 3; round++) {
      const next = scrollFor(layout, i, scrollTop, viewport, block);
      if (Math.abs(next - scrollTop) < 0.5) break;
      scroller.scrollTop = scrollTop = next;
      flushSync();
      if (typeof height === 'number') break;
      measure(
        [...elements].map(([k, element]) => [k, element.offsetHeight] as const),
      );
    }
    scrolled();
  }

  function measure(sizes: (readonly [string, number])[]) {
    let above = 0,
      changed = false;
    const first = layout.at(scrollTop);
    for (const [k, size] of sizes) {
      const i = positions.get(k);
      // A hidden page has no sizes.
      if (i === undefined || !size || !isMeasured(items[i], i)) continue;
      measured.set(k, size);
      if (Math.abs(size - layout.size(i)) < 0.5) continue;
      const change = layout.resize(i, size);
      if (i < first) above += change;
      changed = true;
    }
    if (!changed) return;
    version++;
    if (above) {
      scrollTop += above;
      adjust = true;
    }
    // Before the browser paints, so nothing jumps.
    flushSync();
    settle();
    remember();
  }
  const elements = new Map<string, HTMLElement>();
  const names = new WeakMap<Element, string>();
  let observer: ResizeObserver | undefined;
  $effect(() => () => observer?.disconnect());
  const observe = (k: string, measuring: boolean): Attachment<HTMLElement> => {
    return (element) => {
      elements.set(k, element);
      if (measuring) {
        observer ??= new ResizeObserver((entries) =>
          measure(
            entries.map(
              (entry) =>
                [
                  names.get(entry.target)!,
                  entry.borderBoxSize[0].blockSize,
                ] as const,
            ),
          ),
        );
        names.set(element, k);
        observer.observe(element);
      }
      return () => {
        if (elements.get(k) === element) elements.delete(k);
        observer?.unobserve(element);
      };
    };
  };

  // A probe of 1rem tells when the browser's font size changes.
  const probe: Attachment<HTMLElement> = (element) => {
    const read = () => {
      const size = parseFloat(
        getComputedStyle(document.documentElement).fontSize,
      );
      if (size && size !== root) {
        measured.clear();
        root = size;
      }
    };
    read();
    const watch = new ResizeObserver(read);
    watch.observe(element);
    const pointer = matchMedia('(pointer: coarse)');
    const change = () => (coarse = pointer.matches);
    change();
    pointer.addEventListener('change', change);
    return () => {
      watch.disconnect();
      pointer.removeEventListener('change', change);
    };
  };

  // --- Focus ---------------------------------------------------------------

  // The focused row can be removed or moved by a change of the items.
  let held: { element: HTMLElement; index: number } | undefined;
  $effect.pre(() => {
    void shown;
    void items;
    untrack(() => {
      const element = document.activeElement;
      held =
        element instanceof HTMLElement && rows?.contains(element)
          ? { element, index: lastIndex }
          : undefined;
    });
  });
  let lastIndex = 0;
  $effect(() => {
    void shown;
    void items;
    untrack(() => {
      if (activeIndex !== undefined) lastIndex = activeIndex;
      const before = held;
      held = undefined;
      if (!before || document.activeElement !== document.body) return;
      if (before.element.isConnected) before.element.focus();
      else if (items.length)
        // After this update, because it causes another one.
        queueMicrotask(() => {
          if (items.length && document.activeElement === document.body)
            focusRow(activeIndex ?? Math.min(before.index, items.length - 1));
        });
      else scroller?.focus();
    });
  });
  function focusRow(i: number) {
    active = key(items[i]);
    scrollTo(i);
    flushSync();
    elements.get(key(items[i]))?.focus({ preventScroll: true });
  }

  /** Brings a row into sight without giving it the focus. */
  export function scrollToKey(k: string, block?: 'nearest' | 'center') {
    const i = positions.get(k);
    if (i !== undefined) scrollTo(i, block);
  }
  export function focus() {
    if (interactive && items.length && stop !== undefined) focusRow(stop);
    else scroller?.focus();
  }

  // Controls in a row are reached with Right, not with Tab.
  const FOCUS = 'a[href], button, input, select, textarea, [tabindex]';
  const tame: Attachment<HTMLElement> = (element) => {
    const all = (from: Element) => {
      for (const control of from.querySelectorAll<HTMLElement>(FOCUS))
        hold(control);
      hold(from);
    };
    function hold(control: Element) {
      if (!control.matches(FOCUS) || control.matches('.ui-row')) return;
      controls = true;
      if ((control as HTMLElement).tabIndex >= 0)
        (control as HTMLElement).tabIndex = -1;
    }
    if (as !== 'grid' && as !== 'tree') return;
    all(element);
    const watch = new MutationObserver((changes) => {
      for (const change of changes) {
        // A link of Button gets its own stop back when it was busy or blocked.
        if (change.type === 'attributes') hold(change.target as Element);
        for (const node of change.addedNodes)
          if (node instanceof Element) all(node);
      }
    });
    watch.observe(element, {
      subtree: true,
      childList: true,
      attributeFilter: ['tabindex', 'href'],
    });
    return () => watch.disconnect();
  };

  // --- Keys and pointer ----------------------------------------------------

  const jump = typeahead();
  const nameOf = (i: number) => {
    const item = items[i] as { name?: unknown; label?: unknown } | string;
    if (text) return text(items[i]);
    if (typeof item === 'string') return item;
    return String(item.name ?? item.label ?? key(items[i]));
  };
  // Where a selection with Shift starts. By the time of a Shift+click the press
  // has moved `active`, so every plain move sets it.
  let anchor: string | undefined;
  function moveTo(i: number) {
    anchor = key(items[i]);
    focusRow(i);
  }
  function toggle(i: number) {
    const k = key(items[i]);
    const next = new Set(selected);
    if (!next.delete(k)) next.add(k);
    anchor = k;
    onselect?.(next);
  }
  function extend(from: number, to: number) {
    if (anchor === undefined || !positions.has(anchor))
      anchor = key(items[from]);
    const start = positions.get(anchor)!;
    const next = new Set<string>();
    for (let i = Math.min(start, to); i <= Math.max(start, to); i++)
      next.add(key(items[i]));
    onselect?.(next);
  }

  const rowOf = (target: EventTarget | null) => {
    const element = (target as Element | null)?.closest<HTMLElement>('.ui-row');
    return element && rows?.contains(element) ? element : undefined;
  };
  const indexOf = (element: HTMLElement) => Number(element.dataset.index);

  function keydown(event: KeyboardEvent) {
    const element = rowOf(event.target);
    if (!element || !interactive || event.defaultPrevented) return;
    const handled =
      event.target === element
        ? rowKey(event, element, indexOf(element))
        : controlKey(event, element);
    if (!handled) return;
    event.preventDefault();
    event.stopPropagation();
  }
  function rowKey(event: KeyboardEvent, element: HTMLElement, i: number) {
    const last = items.length - 1,
      { key: pressed, shiftKey } = event;
    if (event.altKey) return false;
    if (event.ctrlKey || event.metaKey) {
      if (pressed.toLowerCase() !== 'a' || shiftKey || !onselect) return false;
      onselect(new Set(items.map(key)));
      return true;
    }
    // Page keys move by what fits into the list.
    const page = (y: number) => layout.at(layout.top(i) + y);
    const next = {
      ArrowDown: Math.min(last, i + 1),
      ArrowUp: Math.max(0, i - 1),
      PageDown: Math.max(page(viewport), Math.min(last, i + 1)),
      PageUp: Math.min(page(-viewport), Math.max(0, i - 1)),
      Home: 0,
      End: last,
    }[pressed];
    if (next !== undefined) {
      if (shiftKey && onselect) {
        extend(i, next);
        focusRow(next);
      } else moveTo(next);
      return true;
    }
    if (pressed === ' ' && !jump.active(event.timeStamp)) {
      if (event.repeat || !onselect) return true;
      if (shiftKey) extend(i, i);
      else toggle(i);
      return true;
    }
    if (pressed === 'Enter') {
      if (shiftKey || !onactivate) return false;
      if (!event.repeat) onactivate(items[i]);
      return true;
    }
    if (pressed === 'ArrowRight' || pressed === 'ArrowLeft') {
      if (shiftKey) return false;
      return sideways(element, i, pressed === 'ArrowRight');
    }
    // Symbols count inside a name only: "/" alone belongs to the page.
    const typing = jump.active(event.timeStamp) && pressed.length === 1;
    if (typing || /^[\p{L}\p{N}]$/u.test(pressed)) {
      const found = jump.find(
        pressed,
        event.timeStamp,
        items.length,
        i,
        nameOf,
      );
      if (found >= 0) moveTo(found);
      return true;
    }
    return false;
  }
  function sideways(element: HTMLElement, i: number, right: boolean) {
    const open = as === 'tree' ? expanded?.(items[i]) : undefined;
    const depth = (index: number) => level?.(items[index]) ?? 1;
    if (right) {
      if (open === false) ontoggle?.(items[i], true);
      else if (open) {
        if (i + 1 < items.length && depth(i + 1) > depth(i)) moveTo(i + 1);
      } else {
        const first = focusables(element)[0];
        first?.focus();
        return !!first;
      }
      return true;
    }
    if (as !== 'tree') return false;
    if (open) ontoggle?.(items[i], false);
    else
      for (let parent = i - 1; parent >= 0; parent--)
        if (depth(parent) < depth(i)) {
          moveTo(parent);
          break;
        }
    return true;
  }
  function controlKey(event: KeyboardEvent, element: HTMLElement) {
    if (event.altKey || event.ctrlKey || event.metaKey || event.shiftKey)
      return false;
    if (event.key === 'Escape') {
      element.focus();
      return true;
    }
    const target = event.target as HTMLElement;
    // Arrows belong to the text of a field, and to a group of choices.
    if (target.matches(TYPING) || target.matches('[type=radio]')) return false;
    if (event.key !== 'ArrowRight' && event.key !== 'ArrowLeft') return false;
    const list = focusables(element);
    const to = list.indexOf(target) + (event.key === 'ArrowRight' ? 1 : -1);
    if (to < 0) element.focus();
    else list[to]?.focus();
    return true;
  }

  const onControl = (event: Event, element: HTMLElement) => {
    const control = (event.target as Element).closest(`${FOCUS}, label`);
    return !!control && control !== element && element.contains(control);
  };
  function click(event: MouseEvent) {
    const element = rowOf(event.target);
    if (!element || !interactive) return;
    const i = indexOf(element);
    if (onControl(event, element)) {
      if (!event.shiftKey) anchor = key(items[i]);
      return;
    }
    if (onselect && event.shiftKey) {
      extend(lastClicked(i), i);
    } else if (onselect && (event.ctrlKey || event.metaKey)) toggle(i);
    else {
      anchor = key(items[i]);
      const touch = (event as PointerEvent).pointerType === 'touch';
      if (activateOn === 'click' || touch) onactivate?.(items[i]);
    }
  }
  const lastClicked = (i: number) =>
    (anchor !== undefined ? positions.get(anchor) : undefined) ?? i;
  function doubleClick(event: MouseEvent) {
    const element = rowOf(event.target);
    if (!element || !interactive || onControl(event, element)) return;
    if (activateOn === 'double' && !event.shiftKey && !event.ctrlKey)
      onactivate?.(items[indexOf(element)]);
  }
  const context = contextTarget((at, target) => {
    const element = rowOf(target);
    if (!element) return;
    const i = indexOf(element);
    if (interactive) moveTo(i);
    oncontext?.(items[i], at);
  });
</script>

<!-- The role element cannot scroll itself: the header is no row of a list. -->
<!-- svelte-ignore a11y_no_noninteractive_tabindex -->
<div
  {...rest}
  bind:this={scroller}
  bind:clientHeight={outerHeight}
  class={['ui-list', className]}
  data-variant={as}
  role={interactive ? undefined : 'group'}
  aria-label={interactive ? undefined : label}
  tabindex={interactive ? -1 : 0}
  onscroll={scrolled}
>
  <span class="probe" aria-hidden="true" {@attach probe}></span>
  {#if header && as !== 'grid'}
    <div class="head" bind:offsetHeight={headHeight}>{@render header()}</div>
  {/if}
  {#if !items.length && empty}
    <div class="empty">{@render empty()}</div>
  {/if}
  <!-- svelte-ignore a11y_no_static_element_interactions -->
  <!-- svelte-ignore a11y_click_events_have_key_events -->
  <!-- svelte-ignore a11y_interactive_supports_focus -->
  <div
    bind:this={rows}
    role={containerRole}
    aria-label={label}
    aria-multiselectable={(interactive && !!onselect) || undefined}
    aria-rowcount={cells
      ? items.length + (header && as === 'grid' ? 1 : 0)
      : undefined}
    hidden={!items.length && !!empty}
    onkeydown={keydown}
    onclick={click}
    ondblclick={doubleClick}
    onfocusin={(event) => {
      const element = rowOf(event.target);
      if (element && interactive) {
        const k = key(items[indexOf(element)]);
        if (active !== k) active = k;
      }
    }}
    {@attach tame}
    {@attach oncontext && context}
  >
    {#if header && as === 'grid'}
      <div
        class="head"
        role="row"
        aria-rowindex="1"
        bind:offsetHeight={headHeight}
      >
        <div role="columnheader">{@render header()}</div>
      </div>
    {/if}
    <div class="space" role="presentation" style:height="{total}px">
      {#each shown as i (key(items[i]))}
        <!-- svelte-ignore a11y_no_noninteractive_tabindex -->
        <div
          class="ui-row"
          role={rowRole}
          data-index={i}
          data-active={(interactive && i === activeIndex) || undefined}
          data-state={chosen(i) ? 'selected' : undefined}
          tabindex={interactive ? (i === stop ? 0 : -1) : undefined}
          aria-selected={interactive &&
          (as === 'listbox' || onselect || selected)
            ? chosen(i)
            : undefined}
          aria-busy={busy?.(items[i]) || undefined}
          aria-level={as === 'tree' ? (level?.(items[i]) ?? 1) : undefined}
          aria-expanded={as === 'tree' ? expanded?.(items[i]) : undefined}
          aria-rowindex={cells
            ? i + 1 + (header && as === 'grid' ? 1 : 0)
            : undefined}
          aria-posinset={cells ? undefined : (siblings?.place[i] ?? i + 1)}
          aria-setsize={cells ? undefined : (siblings?.size[i] ?? items.length)}
          style:top="{topOf(i)}px"
          style:height={isMeasured(items[i], i)
            ? undefined
            : `${layout.size(i)}px`}
          {@attach observe(key(items[i]), isMeasured(items[i], i))}
        >
          {#if cells}
            <div class="cell" role="gridcell">
              {@render row(items[i], i, {
                active: i === activeIndex,
                selected: chosen(i),
              })}
            </div>
          {:else}
            {@render row(items[i], i, {
              active: i === activeIndex,
              selected: chosen(i),
            })}
          {/if}
        </div>
      {/each}
    </div>
  </div>
</div>

<style>
  .ui-list.ui-list {
    position: relative;
    height: 100%;
    min-width: 0;
    min-height: 0;
    overflow: auto;
    /* The list keeps the first row in place by itself. */
    overflow-anchor: none;
    color: var(--c-text);
    font: var(--fw-body) var(--fs-body) / var(--lh-body) var(--font-mono);
  }
  .ui-list.ui-list:focus {
    outline: 0 solid transparent;
  }
  .ui-list.ui-list:focus-visible {
    outline: var(--ring-width) solid var(--c-ring);
    outline-offset: var(--ring-inset);
  }
  .probe {
    position: absolute;
    width: 1rem;
    height: 0;
    visibility: hidden;
  }
  .head {
    position: sticky;
    top: 0;
    z-index: var(--z-sticky);
    border-bottom: var(--border-width) solid var(--c-line);
    background: var(--c-raised);
    color: var(--c-text-2);
    font: var(--fw-caption) var(--fs-caption) / var(--lh-caption)
      var(--font-mono);
  }
  .space {
    position: relative;
  }
  .ui-row.ui-row {
    position: absolute;
    left: 0;
    width: 100%;
    min-height: var(--hit);
    contain: layout style;
    cursor: default;
  }
  [data-variant='list'] .ui-row {
    min-height: 0;
  }
  .cell {
    height: 100%;
  }
  .ui-list.ui-list:not([data-variant='list']) .ui-row:hover {
    background: var(--c-hover);
  }
  .ui-list.ui-list:not([data-variant='list']) .ui-row:active {
    background: var(--c-raised);
  }
  .ui-row.ui-row[data-active] {
    box-shadow: inset 0 0 0 var(--border-width) var(--c-line-strong);
  }
  .ui-list.ui-list .ui-row[data-state='selected'] {
    --ui-control: var(--c-text-3);
    background: var(--c-selected);
  }
  .ui-list.ui-list:not([data-variant='list'])
    .ui-row[data-state='selected']:is(:hover, :active) {
    background: var(--c-selected-hover);
  }
  .ui-row.ui-row[data-state='selected']::before {
    content: '';
    position: absolute;
    inset: 0 auto 0 0;
    width: var(--s-1);
    background: var(--c-accent);
  }
  .ui-row.ui-row[aria-busy] {
    cursor: progress;
  }
  .ui-row.ui-row:focus {
    outline: 0 solid transparent;
  }
  .ui-row.ui-row:focus-visible {
    outline: var(--ring-width) solid var(--c-ring);
    outline-offset: var(--ring-inset);
  }
  @media (forced-colors: active) {
    .ui-row.ui-row[data-state='selected']::before {
      forced-color-adjust: none;
      background: Highlight;
    }
    .ui-list.ui-list:not([data-variant='list']) .ui-row:hover {
      outline: 1px dotted ButtonText;
      outline-offset: -1px;
    }
  }
</style>
