import { untrack } from 'svelte';
import { SvelteMap } from 'svelte/reactivity';

export type ToastOptions = {
  text: string;
  tone?: 'info' | 'ok' | 'bad';
  action?: { label: string; run: () => void };
  /** A new toast with the same key takes the place of the old one. */
  key?: string;
  sticky?: boolean;
};
export type ToastItem = ToastOptions & { id: number };
type News = { id: number; text: string; assertive: boolean };

let last = 0;
const list = new SvelteMap<number, ToastItem>();
let news = $state.raw<News[]>([]);
let focusNewest: (() => boolean) | undefined;

// An effect may raise a toast, so nothing here may make it depend on the lists
// that it changes.

/** For ToastRegion only: the toasts, oldest first, and what to announce. */
export const region = {
  get items() {
    return [...list.values()];
  },
  get news() {
    return news;
  },
  announced: (id: number) =>
    untrack(() => (news = news.filter((item) => item.id !== id))),
  dismiss: (id: number) => untrack(() => void list.delete(id)),
  connect(focus: () => boolean) {
    focusNewest = focus;
    return () => {
      if (focusNewest === focus) focusNewest = undefined;
    };
  },
};

/** Says a text through the live regions of the page, without showing it. */
export function announce(text: string, assertive = false) {
  untrack(() => (news = [...news, { id: ++last, text, assertive }]));
}

/**
 * Shows a message that moves nothing. 5 s, 10 s with an action; errors and
 * `sticky` ones until they are dismissed. Returns the function to dismiss it.
 */
export function toast(options: ToastOptions): () => void {
  return untrack(() => raise(options));
}
function raise(options: ToastOptions) {
  const id = ++last;
  const item = { ...options, id };
  const old =
    options.key === undefined
      ? undefined
      : region.items.find((other) => other.key === options.key);
  if (old) {
    // In the same place, not at the end.
    const items = region.items.map((other) => (other === old ? item : other));
    list.clear();
    for (const other of items) list.set(other.id, other);
  } else {
    list.set(id, item);
  }
  // Now, not when a place becomes free.
  announce(
    options.action ? `${options.text} ${options.action.label}.` : options.text,
    options.tone === 'bad',
  );
  return () => region.dismiss(id);
}

/** "Go to message": moves the focus to the newest toast, if there is one. */
export const focusToast = () => focusNewest?.() ?? false;
