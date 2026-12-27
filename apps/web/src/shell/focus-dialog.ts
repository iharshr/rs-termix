import { pushOverlay, restoreFocus } from '../lib/overlays';

// Focus moves into a dialog, stays there and goes back when it closes. Escape
// closes it, wherever the focus is.
export const focusDialog = (close: () => void) => (node: HTMLElement) => {
  const remove = pushOverlay({
    element: () => node,
    modal: true,
    escape: close,
  });
  const previous = document.activeElement as HTMLElement;
  queueMicrotask(() =>
    (
      node.querySelector<HTMLElement>('[data-autofocus]') ??
      node.querySelector<HTMLElement>('input,button,textarea')
    )?.focus(),
  );
  const trap = (e: KeyboardEvent) => {
    if (e.key !== 'Tab') return;
    const items = [
      ...node.querySelectorAll<HTMLElement>(
        'button:not(:disabled),input,textarea,[tabindex="0"]',
      ),
    ];
    const first = items[0],
      last = items.at(-1);
    if (e.shiftKey && document.activeElement === first) {
      e.preventDefault();
      last?.focus();
    } else if (!e.shiftKey && document.activeElement === last) {
      e.preventDefault();
      first?.focus();
    }
  };
  node.addEventListener('keydown', trap);
  return () => {
    remove();
    node.removeEventListener('keydown', trap);
    previous?.focus();
    // The opener can be gone with what the dialog did.
    queueMicrotask(() => {
      if (previous && previous !== document.body && !previous.isConnected)
        restoreFocus(previous);
    });
  };
};
