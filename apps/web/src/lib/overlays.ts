// The open overlays, lowest first. The only answer to "is a modal open" and
// "who gets Escape".

export type Overlay = {
  element: () => HTMLElement | null | undefined;
  modal?: boolean;
  escape: (event: KeyboardEvent) => void;
};

// Dialogs that are not in the stack: SshPrompt and the old ones of App.svelte.
const MODAL = 'dialog:modal, [aria-modal="true"]';
const stack: Overlay[] = [];
const listeners = new Set<() => void>();

export function isModalOpen() {
  return (
    stack.some((overlay) => overlay.modal) ||
    document.querySelector(MODAL) !== null
  );
}
export const isOverlayOpen = () => stack.length > 0 || isModalOpen();

/** Calls back when an overlay of the kit opens or closes. */
export function onOverlays(changed: () => void) {
  listeners.add(changed);
  return () => void listeners.delete(changed);
}

/** Registers an open overlay. Returns the function that removes it. */
export function pushOverlay(overlay: Overlay) {
  if (!stack.length) window.addEventListener('keydown', escape, true);
  stack.push(overlay);
  for (const changed of [...listeners]) changed();
  return () => {
    const index = stack.indexOf(overlay);
    if (index < 0) return;
    stack.splice(index, 1);
    if (!stack.length) window.removeEventListener('keydown', escape, true);
    for (const changed of [...listeners]) changed();
  };
}

// In the capture phase, so no terminal or page sees an Escape that closes an
// overlay.
function escape(event: KeyboardEvent) {
  const top = stack.at(-1);
  if (event.key !== 'Escape' || event.isComposing || !top) return;
  // A dialog that is not ours was opened above: it has the focus.
  const holder = document.activeElement?.closest<HTMLElement>(MODAL);
  if (
    holder &&
    !stack.some((overlay) => overlay.element() === holder) &&
    !holder.contains(top.element() ?? null)
  )
    return;
  event.preventDefault();
  event.stopPropagation();
  // A held key closes one overlay, not all of them.
  if (!event.repeat) top.escape(event);
}

const FOCUSABLE =
  'a[href], button:not(:disabled), input:not(:disabled, [type=hidden]), select:not(:disabled), textarea:not(:disabled), summary, [contenteditable], [tabindex]';

/** Visible elements that can take the focus, in document order. */
export function focusables(root: Element) {
  return [...root.querySelectorAll<HTMLElement>(FOCUSABLE)].filter((element) =>
    element.checkVisibility({ visibilityProperty: true }),
  );
}

/** The ones Tab stops at. A group of radio buttons is one stop. */
export function tabbables(root: Element) {
  return focusables(root).filter((element) => {
    if (element.tabIndex < 0) return false;
    if (!(element instanceof HTMLInputElement) || element.type !== 'radio')
      return true;
    const group = [
      ...root.querySelectorAll<HTMLInputElement>('input[type=radio]'),
    ].filter((other) => other.name === element.name && !other.disabled);
    return element === (group.find((other) => other.checked) ?? group[0]);
  });
}

function take(element: Element | null | undefined) {
  if (!(element instanceof HTMLElement) || !element.isConnected) return false;
  if (element === document.body) return false;
  element.focus({ preventScroll: true });
  return document.activeElement === element;
}

/**
 * Gives the focus back after an overlay closed: to its opener, else to the
 * active tab, else to the active pane.
 */
export function restoreFocus(opener: Element | null | undefined) {
  if (take(opener)) return;
  for (const selector of [
    '.workspace-tab [role="tab"][aria-selected="true"]',
    '[role="tab"][aria-selected="true"]',
  ])
    for (const tab of document.querySelectorAll(selector))
      if (take(tab)) return;
  for (const pane of document.querySelectorAll(
    '.workspace-panel:not(.hidden), main',
  ))
    if (take(pane) || tabbables(pane).some(take)) return;
}

/** Where a floating element must live: not in the inert page behind a modal. */
export const floatingRoot = (near: Element | null | undefined) =>
  near?.closest<HTMLElement>('dialog:modal') ??
  [...document.querySelectorAll<HTMLElement>('dialog:modal')].at(-1) ??
  document.body;

export type Placement = 'bottom-start' | 'bottom-end' | 'top';
type Point = { x: number; y: number };

/** Puts a fixed element at an anchor and flips it at the window edge. */
export function place(
  element: HTMLElement,
  at: Point | Element,
  placement: Placement,
  gap = 4,
) {
  const anchor =
    at instanceof Element
      ? at.getBoundingClientRect()
      : new DOMRect(at.x, at.y, 0, 0);
  if (!(at instanceof Element)) gap = 0;
  const { offsetWidth: width, offsetHeight: height } = element;
  const edge = 4,
    right = document.documentElement.clientWidth - edge,
    bottom = window.innerHeight - edge;
  const below = anchor.bottom + gap,
    above = anchor.top - gap - height;
  let y = placement === 'top' ? above : below;
  if (y + height > bottom && above >= edge) y = above;
  else if (y < edge) y = below;
  let x = anchor.left;
  if (placement === 'bottom-end') x = anchor.right - width;
  else if (placement === 'top') x = anchor.left + (anchor.width - width) / 2;
  else if (x + width > right) x = anchor.right - width;
  element.style.left = `${Math.max(edge, Math.min(x, right - width))}px`;
  element.style.top = `${Math.max(edge, Math.min(y, bottom - height))}px`;
}
