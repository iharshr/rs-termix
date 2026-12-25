// Which rows of a long list are in the DOM.

export type RowLayout = {
  readonly count: number;
  readonly total: number;
  top: (index: number) => number;
  size: (index: number) => number;
  /** The row at a distance from the top, kept inside the list. */
  at: (y: number) => number;
  /** Corrects one measured row. Returns the difference. */
  resize: (index: number, size: number) => number;
};

const inside = (index: number, count: number) =>
  Math.max(0, Math.min(count - 1, index));

/** Rows of one height: positions by multiplication. */
export function fixedLayout(count: number, size: number): RowLayout {
  return {
    count,
    total: count * size,
    top: (index) => index * size,
    size: () => size,
    at: (y) => inside(Math.floor(y / size), count),
    resize: () => 0,
  };
}

/** Rows of different heights: prefix sums, updated from the first change on. */
export function variableLayout(
  count: number,
  sizeOf: (index: number) => number,
): RowLayout {
  const sizes = new Float64Array(count),
    tops = new Float64Array(count + 1);
  let valid = 0;
  for (let i = 0; i < count; i++) sizes[i] = sizeOf(i);
  function sum(to: number) {
    for (; valid < to; valid++) tops[valid + 1] = tops[valid] + sizes[valid];
  }
  return {
    count,
    get total() {
      sum(count);
      return tops[count];
    },
    top(index) {
      sum(index);
      return tops[index];
    },
    size: (index) => sizes[index],
    at(y) {
      sum(count);
      let low = 0,
        high = count;
      while (low < high) {
        const middle = (low + high) >> 1;
        if (tops[middle + 1] <= y) low = middle + 1;
        else high = middle;
      }
      return inside(low, count);
    },
    resize(index, size) {
      const change = size - sizes[index];
      sizes[index] = size;
      valid = Math.min(valid, index);
      return change;
    },
  };
}

/** The rows to render: the visible ones and `overscan` on both sides. */
export function visibleRange(
  layout: RowLayout,
  scrollTop: number,
  viewport: number,
  overscan = 8,
) {
  if (!layout.count) return { start: 0, end: 0 };
  const first = layout.at(scrollTop);
  // A row that starts at the lower edge is not visible.
  const last = layout.at(Math.max(scrollTop, scrollTop + viewport - 0.01));
  return {
    start: Math.max(0, first - overscan),
    end: Math.min(layout.count, last + 1 + overscan),
  };
}

/** The scroll position that shows a row. */
export function scrollFor(
  layout: RowLayout,
  index: number,
  scrollTop: number,
  viewport: number,
  block: 'nearest' | 'center' = 'nearest',
) {
  const top = layout.top(index),
    size = layout.size(index);
  let next = scrollTop;
  if (block === 'center') next = top - (viewport - size) / 2;
  else if (top < scrollTop || size > viewport) next = top;
  else if (top + size > scrollTop + viewport) next = top + size - viewport;
  return Math.max(0, Math.min(next, Math.max(0, layout.total - viewport)));
}
