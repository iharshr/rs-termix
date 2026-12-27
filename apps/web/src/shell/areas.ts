// Areas and traversal: one stop for Tab in each area with arrows inside, the
// way from area to area, the way out of a terminal and where the focus goes
// when a pane opens.
import type { Attachment } from 'svelte/attachments';
import { isModalOpen, tabbables } from '../lib/overlays';
import { focusToast } from '../lib/toast.svelte';

const visible = (element: Element) =>
  element.checkVisibility({ visibilityProperty: true });

/**
 * One stop for Tab among the buttons of an element, arrows inside: up and down
 * for `y`, left and right for `x`. With `rows`, up and down go from row to row
 * and left and right through the buttons of one row.
 */
export function roving(
  axis: 'x' | 'y',
  rows?: string,
): Attachment<HTMLElement> {
  return (root) => {
    let current: HTMLElement | undefined;
    const all = () => [
      ...root.querySelectorAll<HTMLElement>('button:not(:disabled)'),
    ];
    function update() {
      const buttons = all();
      if (!current || !buttons.includes(current) || !visible(current))
        current = buttons.find(visible) ?? buttons[0];
      for (const button of buttons) {
        const index = button === current ? 0 : -1;
        if (button.tabIndex !== index) button.tabIndex = index;
      }
    }
    function focusin(event: FocusEvent) {
      const target = event.target as HTMLElement;
      if (!all().includes(target)) return;
      current = target;
      update();
    }
    function keydown(event: KeyboardEvent) {
      if (event.defaultPrevented) return;
      if (event.altKey || event.ctrlKey || event.metaKey || event.shiftKey)
        return;
      const from = event.target as HTMLElement;
      const buttons = all().filter(visible);
      if (!buttons.includes(from)) return;
      // The buttons of each row; without `rows` every button is a row.
      const lines: HTMLElement[][] = [];
      let last: Element | null = null;
      for (const button of buttons) {
        const row = (rows && button.closest(rows)) || button;
        if (row === last) lines.at(-1)!.push(button);
        else lines.push([button]);
        last = row;
      }
      const line = lines.findIndex((items) => items.includes(from));
      const at = lines[line].indexOf(from);
      const [back, on] =
        axis === 'y' ? ['ArrowUp', 'ArrowDown'] : ['ArrowLeft', 'ArrowRight'];
      let next: HTMLElement | undefined;
      if (event.key === back || event.key === on) {
        const step = event.key === on ? 1 : -1;
        next = lines[(line + step + lines.length) % lines.length][0];
      } else if (event.key === 'Home') next = lines[0][0];
      else if (event.key === 'End') next = lines.at(-1)![0];
      else if (rows && event.key === 'ArrowRight') next = lines[line][at + 1];
      else if (rows && event.key === 'ArrowLeft') next = lines[line][at - 1];
      else return;
      event.preventDefault();
      next?.focus();
    }
    update();
    const observer = new MutationObserver(update);
    observer.observe(root, {
      subtree: true,
      childList: true,
      attributeFilter: ['disabled', 'hidden', 'class', 'tabindex'],
    });
    root.addEventListener('focusin', focusin);
    root.addEventListener('keydown', keydown);
    return () => {
      observer.disconnect();
      root.removeEventListener('focusin', focusin);
      root.removeEventListener('keydown', keydown);
    };
  };
}

const paneOf = (id: string) => document.getElementById(`panel-${id}`);

// The first useful control of a pane: of its content before its header.
function useful(pane: Element) {
  const items = tabbables(pane);
  return (
    pane.querySelector<HTMLElement>('.xterm-helper-textarea') ??
    items.find((item) => !item.closest('.pane-header, .terminal-header')) ??
    items[0]
  );
}

// The action of the banner of a terminal, else the first one of its header.
const outOfTerminal = (pane: Element) =>
  pane.querySelector<HTMLElement>('.terminal-banner button:not(:disabled)') ??
  pane.querySelector<HTMLElement>('.terminal-header button:not(:disabled)');

// The areas in the order of Tab, each with what gets the focus in it.
type Area = [string, (area: Element, active: string) => boolean];
function take(element: HTMLElement | null | undefined) {
  if (!element) return false;
  element.focus();
  return document.activeElement === element;
}
const first: Area[1] = (area) => take(tabbables(area)[0]);
const AREAS: Area[] = [
  ['.rail', first],
  [
    '#connection-sidebar',
    (area) => {
      const items = tabbables(area);
      return take(items.find((item) => item.matches('input')) ?? items[0]);
    },
  ],
  ['.tab-scroll', first],
  ['.tab-tools', first],
  [
    '.main-workspace > main',
    (_, active) => {
      const pane = paneOf(active);
      return take(pane && useful(pane));
    },
  ],
  [
    '.assistant-drawer',
    (area) => take(area.querySelector('textarea')) || first(area, ''),
  ],
  ['.status-bar', first],
  ['.ui-toasts', () => focusToast()],
];

/** Moves to the next area that has something to focus. */
export function nextArea(active: string, back = false) {
  const now = document.activeElement;
  let from = AREAS.findIndex(([selector]) =>
    document.querySelector(selector)?.contains(now),
  );
  // What else is in the top bar belongs to its tools.
  if (from < 0 && now?.closest('.workspace-tabs'))
    from = AREAS.findIndex(([selector]) => selector === '.tab-tools');
  if (from < 0 && back) from = 0;
  const step = back ? -1 : 1;
  for (let count = 1; count <= AREAS.length; count++) {
    const index = (from + step * count + AREAS.length * 2) % AREAS.length;
    const [selector, focus] = AREAS[index];
    const area = document.querySelector(selector);
    if (area && visible(area) && focus(area, active)) return;
  }
}

/** From a terminal's screen to its banner or header, else to the next area. */
export function leaveTerminal(active: string) {
  const pane = document.activeElement
    ?.closest('.terminal-surface')
    ?.closest('.terminal-pane');
  if (!pane || !take(outOfTerminal(pane))) nextArea(active);
}

/**
 * Focuses the first useful control of a pane that was just opened, once its
 * content is there. Stops as soon as the focus is moved by someone else.
 */
export function focusPane(id: string) {
  let origin: Element | null | undefined;
  const until = performance.now() + 2000;
  const step = () => {
    const now = document.activeElement;
    // After the first frame: what opened the pane may give the focus back.
    if (origin === undefined) origin = now;
    else if (now !== origin && now !== document.body) return;
    if (isModalOpen()) return;
    const pane = paneOf(id);
    if (pane?.contains(now)) return;
    const target = pane && useful(pane);
    if (target) {
      // A touch screen would open its keyboard over the new page.
      if (
        !matchMedia('(pointer: coarse)').matches ||
        !target.matches('input, textarea')
      )
        target.focus({ preventScroll: true });
    } else if (performance.now() < until) requestAnimationFrame(step);
  };
  requestAnimationFrame(step);
}
