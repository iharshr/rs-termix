import { mount, unmount } from 'svelte';
import type { Attachment } from 'svelte/attachments';
import { floatingRoot, type Placement } from './overlays';
import type { Icon } from './types';
import MenuPanel from './MenuPanel.svelte';

export type MenuItem =
  | {
      label: string;
      icon?: Icon;
      /** An action of the shortcut table, or a text. */
      keys?: string;
      danger?: boolean;
      checked?: boolean;
      disabled?: boolean;
      /** Why it does nothing. Does not apply with `disabled: false`. */
      reason?: string;
      run: () => void;
    }
  | 'separator';
export type Point = { x: number; y: number };

let closeOpen: (() => void) | undefined;

/** Opens a menu at a point or below an element. Only one is open at a time. */
export function openMenu(
  at: Point | HTMLElement,
  items: MenuItem[],
  label: string,
  placement: Exclude<Placement, 'top'> = 'bottom-start',
): void {
  closeOpen?.();
  if (!items.length) return;
  const opener =
    at instanceof HTMLElement && !at.contains(document.activeElement)
      ? at
      : document.activeElement;
  const panel = mount(MenuPanel, {
    target: floatingRoot(at instanceof HTMLElement ? at : opener),
    props: { at, items, label, placement, opener, onclose: close },
  });
  function close() {
    if (closeOpen === close) closeOpen = undefined;
    void unmount(panel);
  }
  closeOpen = close;
}

const LONG_PRESS = 500,
  SLOP = 6;

/**
 * Calls `open` for every way to ask for a context menu: right click, long
 * press, the Menu key and Shift+F10.
 */
export function contextTarget(
  open: (at: Point, target: HTMLElement) => void,
): Attachment<HTMLElement> {
  return (element) => {
    let press: ReturnType<typeof setTimeout> | undefined;
    let from: Point = { x: 0, y: 0 };
    let opened = -Infinity,
      pressedAt = Infinity;

    function show(at: Point, target: EventTarget | null) {
      clearTimeout(press);
      // One key press or long press can arrive in two ways.
      if (performance.now() - opened < LONG_PRESS) return;
      opened = performance.now();
      open(at, target as HTMLElement);
    }
    function contextmenu(event: MouseEvent) {
      if (event.defaultPrevented) return;
      event.preventDefault();
      show({ x: event.clientX, y: event.clientY }, event.target);
    }
    function keydown(event: KeyboardEvent) {
      const target = event.target as HTMLElement;
      const f10 = event.key === 'F10' && event.shiftKey;
      if (event.defaultPrevented || event.repeat) return;
      if (event.key !== 'ContextMenu' && !f10) return;
      // In a terminal Shift+F10 belongs to the program.
      if (f10 && target.closest('.xterm')) return;
      event.preventDefault();
      const box = target.getBoundingClientRect();
      show(
        { x: box.left + Math.min(box.width / 2, 24), y: box.bottom },
        target,
      );
    }
    function down(event: PointerEvent) {
      clearTimeout(press);
      pressedAt = performance.now();
      if (event.pointerType !== 'touch' || !event.isPrimary) return;
      from = { x: event.clientX, y: event.clientY };
      press = setTimeout(() => show(from, event.target), LONG_PRESS);
    }
    function move(event: PointerEvent) {
      if (Math.hypot(event.clientX - from.x, event.clientY - from.y) > SLOP)
        clearTimeout(press);
    }
    const stop = () => clearTimeout(press);
    // Lifting the finger after a long press is no click on what is below, and
    // must not take the focus from the menu.
    function lift(event: TouchEvent) {
      if (opened >= pressedAt) event.preventDefault();
    }
    function click(event: MouseEvent) {
      if (
        (event as PointerEvent).pointerType !== 'touch' ||
        performance.now() - opened > 1500
      )
        return;
      event.preventDefault();
      event.stopPropagation();
    }

    element.addEventListener('contextmenu', contextmenu);
    element.addEventListener('keydown', keydown);
    element.addEventListener('pointerdown', down);
    element.addEventListener('pointermove', move);
    element.addEventListener('pointerup', stop);
    element.addEventListener('pointercancel', stop);
    element.addEventListener('touchend', lift, { passive: false });
    element.addEventListener('click', click, true);
    return () => {
      stop();
      element.removeEventListener('contextmenu', contextmenu);
      element.removeEventListener('keydown', keydown);
      element.removeEventListener('pointerdown', down);
      element.removeEventListener('pointermove', move);
      element.removeEventListener('pointerup', stop);
      element.removeEventListener('pointercancel', stop);
      element.removeEventListener('touchend', lift);
      element.removeEventListener('click', click, true);
    };
  };
}

/** A context menu, as `{@attach contextMenu(() => items, 'web-1')}`. */
export const contextMenu = (items: () => MenuItem[], label: string) =>
  contextTarget((at) => openMenu(at, items(), label));
