export type Slow = 'none' | 'skeleton' | 'message';

const SKELETON = 150,
  MESSAGE = 5000,
  MINIMUM = 300;

/**
 * What to show while something is pending: nothing at first, a skeleton after
 * 150 ms, "Still working…" after 5 s. A skeleton that was shown stays 300 ms.
 * Call it while a component is created and read `current`.
 */
export function slow(pending: () => boolean): { readonly current: Slow } {
  let current = $state<Slow>('none');
  let shown = 0;
  $effect(() => {
    const timers: ReturnType<typeof setTimeout>[] = [];
    const later = (ms: number, next: Slow) =>
      timers.push(
        setTimeout(() => {
          if (next === 'skeleton') shown = performance.now();
          current = next;
        }, ms),
      );
    if (pending()) {
      const visible = shown > 0;
      if (!visible) later(SKELETON, 'skeleton');
      later(MESSAGE, 'message');
    } else if (shown) {
      timers.push(
        setTimeout(
          () => {
            shown = 0;
            current = 'none';
          },
          Math.max(0, MINIMUM - (performance.now() - shown)),
        ),
      );
    }
    return () => timers.forEach(clearTimeout);
  });
  return {
    get current() {
      return current;
    },
  };
}
