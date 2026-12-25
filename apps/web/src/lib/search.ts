// Search in lists: every item gets one lowercase key, made once.

export type SearchOptions<T> = {
  pinned?: (item: T) => boolean;
  /** Larger is more recent, a time for example. */
  recent?: (item: T) => number | undefined;
};

const WORD = /[\p{L}\p{N}]/u;

// 0 prefix, 1 start of a word, 2 anywhere, -1 not found.
function rank(text: string, term: string) {
  let at = text.indexOf(term);
  if (at <= 0) return at;
  for (; at > 0; at = text.indexOf(term, at + 1))
    if (!WORD.test(text[at - 1])) return 1;
  return 2;
}

/**
 * Prepares `items` for search in the texts of `fields`; the first text is the
 * name and counts most. The result finds the items with every word of a query:
 * prefix, then start of a word, then substring; then pinned, then recent, then
 * the given order.
 */
export function searchIndex<T>(
  items: readonly T[],
  fields: (item: T) => string | (string | undefined)[],
  options: SearchOptions<T> = {},
) {
  const entries = items.map((item) => {
    const [name = '', ...more] = [fields(item)].flat();
    return {
      item,
      name: name.toLowerCase(),
      more: more.filter(Boolean).join('\n').toLowerCase(),
      pinned: options.pinned?.(item) ? 0 : 1,
      recent: options.recent?.(item) ?? 0,
    };
  });
  return (query: string, limit = Infinity): T[] => {
    const terms = query.toLowerCase().split(/\s+/).filter(Boolean);
    const found: { entry: (typeof entries)[number]; score: number }[] = [];
    next: for (const entry of entries) {
      let score = 0;
      for (const term of terms) {
        let best = rank(entry.name, term);
        if (best < 0) {
          best = rank(entry.more, term);
          if (best < 0) continue next;
          best += 3;
        }
        score = Math.max(score, best);
      }
      found.push({ entry, score });
    }
    found.sort(
      (a, b) =>
        a.score - b.score ||
        a.entry.pinned - b.entry.pinned ||
        b.entry.recent - a.entry.recent,
    );
    return found.slice(0, limit).map(({ entry }) => entry.item);
  };
}

/** Typing in a list or menu jumps to a name. Returns the index to go to. */
export function typeahead() {
  let typed = '',
    last = -Infinity;
  return {
    /** Whether a Space belongs to a name that is being typed. */
    active: (time: number) => typed !== '' && time - last < 500,
    find(
      character: string,
      time: number,
      count: number,
      from: number,
      text: (index: number) => string,
    ) {
      if (time - last >= 500) typed = '';
      last = time;
      typed += character.toLowerCase();
      // The same letter again goes to the next name with it.
      const same = [...typed].every((letter) => letter === typed[0]);
      const wanted = same ? typed[0] : typed;
      for (let step = same ? 1 : 0; step <= count; step++) {
        const index = (from + step + count) % count;
        if (text(index).toLowerCase().startsWith(wanted)) return index;
      }
      return -1;
    },
  };
}
