// A change that is shown at once and sent afterwards. Never for anything that
// connects, deletes data, runs a program or changes security.
import { toast } from './toast.svelte';

type Change = {
  commit: () => Promise<unknown>;
  done: (ok: boolean) => void;
  replaced: () => void;
};
type Item = {
  waiting: Change | undefined;
  /** How to get back to the last confirmed value, newest last. */
  undo: (() => void)[];
};
const items = new Map<string, Item>();

/**
 * Applies a change, commits it and undoes it on failure. Changes with the same
 * `key` belong to one item: a later one waits for the one on its way, and only
 * the last of the waiting ones is sent. `failed` is the text of the toast,
 * which offers to try again. Resolves to whether the item has the new value.
 */
export function optimistic(
  apply: () => void,
  commit: () => Promise<unknown>,
  undo: () => void,
  options: { key?: string; failed?: string } = {},
): Promise<boolean> {
  return new Promise((done) => {
    apply();
    const key = options.key;
    const again = () => void optimistic(apply, commit, undo, options);
    const change: Change = {
      commit,
      replaced: () => done(false),
      done(ok) {
        if (!ok && options.failed)
          toast({
            text: options.failed,
            tone: 'bad',
            key: key && `optimistic:${key}`,
            action: { label: 'Try again', run: again },
          });
        done(ok);
      },
    };
    const item = key === undefined ? undefined : items.get(key);
    if (item) {
      // Replaced before it was sent: the newer change speaks for the item.
      item.waiting?.replaced();
      item.undo.push(undo);
      item.waiting = change;
    } else {
      const fresh: Item = { waiting: undefined, undo: [undo] };
      if (key !== undefined) items.set(key, fresh);
      void send(fresh, change, key);
    }
  });
}

async function send(item: Item, change: Change, key: string | undefined) {
  for (let next: Change | undefined = change; next;) {
    const sent = item.undo.length;
    let ok = true;
    try {
      await next.commit();
    } catch {
      ok = false;
    }
    const newer: Change | undefined = item.waiting;
    item.waiting = undefined;
    if (ok) item.undo.splice(0, sent);
    else if (!newer) for (const undo of item.undo.splice(0).reverse()) undo();
    if (!newer && key !== undefined) items.delete(key);
    // With a newer change on screen a failure is not worth a message.
    if (ok || !newer) next.done(ok);
    else next.replaced();
    next = newer;
  }
}
