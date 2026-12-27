import { mount, unmount } from 'svelte';
import type { Attachment } from 'svelte/attachments';
import { keyText, type ActionId } from './keys';
import { floatingRoot } from './overlays';
import { ids } from './types';
import TipPanel from './TipPanel.svelte';

const DELAY = 500;
let hideShown: (() => void) | undefined;
let count = 0;

/**
 * A tooltip, as `{@attach tip('Reload', { keys: 'palette' })}`: after 500 ms
 * under the pointer, at once on keyboard focus, never on touch. `keys` is an
 * action of the shortcut table, or a text. Never put anything essential here.
 */
export function tip(
  text: string,
  options: { keys?: ActionId | (string & {}) } = {},
): Attachment<HTMLElement | SVGElement> {
  return (anchor) => {
    let timer: ReturnType<typeof setTimeout> | undefined;
    let panel: { move: () => void } | undefined;
    let gone = false;
    const id = `ui-tip-${++count}`;

    function show() {
      if (panel || !anchor.isConnected || !text) return;
      hideShown?.();
      hideShown = hide;
      panel = mount(TipPanel, {
        target: floatingRoot(anchor),
        props: { anchor, text, keys: keyText(options.keys), id },
      });
      // Not a second time what the name or a description says already.
      if (
        text !== anchor.getAttribute('aria-label') &&
        !anchor.hasAttribute('aria-describedby')
      )
        anchor.setAttribute('aria-describedby', id);
      window.addEventListener('keydown', key, true);
      window.addEventListener('scroll', scroll, true);
      window.addEventListener('blur', hide);
    }
    function hide() {
      clearTimeout(timer);
      if (!panel) return;
      if (hideShown === hide) hideShown = undefined;
      void unmount(panel);
      panel = undefined;
      const rest = ids(
        ...(anchor.getAttribute('aria-describedby') ?? '')
          .split(' ')
          .filter((other) => other !== id),
      );
      if (rest) anchor.setAttribute('aria-describedby', rest);
      else anchor.removeAttribute('aria-describedby');
      window.removeEventListener('keydown', key, true);
      window.removeEventListener('scroll', scroll, true);
      window.removeEventListener('blur', hide);
    }
    // Not an overlay: Escape still closes the dialog or menu below.
    function key(event: KeyboardEvent) {
      if (event.key === 'Escape') hide();
    }
    // The focus can scroll its element into sight.
    function scroll() {
      if (anchor.matches(':focus-visible')) panel?.move();
      else hide();
    }
    function enter(event: Event) {
      if ((event as PointerEvent).pointerType === 'touch') return;
      clearTimeout(timer);
      timer = setTimeout(show, DELAY);
    }
    function leave() {
      clearTimeout(timer);
      if (!anchor.matches(':focus-visible')) hide();
    }
    function focus() {
      // After the task: a closing dialog gives the focus back inside an effect
      // cleanup, where a tooltip cannot be mounted.
      if (anchor.matches(':focus-visible'))
        queueMicrotask(() => {
          if (!gone && anchor.matches(':focus-visible')) show();
        });
    }

    const events: [string, (event: Event) => void][] = [
      ['pointerenter', enter],
      ['pointerleave', leave],
      ['pointerdown', hide],
      ['focus', focus],
      ['blur', hide],
    ];
    for (const [name, handler] of events)
      anchor.addEventListener(name, handler);
    return () => {
      gone = true;
      hide();
      for (const [name, handler] of events)
        anchor.removeEventListener(name, handler);
    };
  };
}
