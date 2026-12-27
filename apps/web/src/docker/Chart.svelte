<script lang="ts">
  // A line of recent values. The numbers beside it say the same in words.
  let {
    values,
    max,
    small = false,
  }: { values: number[]; max?: number; small?: boolean } = $props();

  const points = $derived.by(() => {
    const top = Math.max(max ?? 0, ...values) || 1;
    const step = values.length > 1 ? 100 / (values.length - 1) : 0;
    return values
      .map(
        (v, i) =>
          `${(i * step).toFixed(1)},${(29 - (v / top) * 28).toFixed(1)}`,
      )
      .join(' ');
  });
</script>

<svg
  class={{ small }}
  viewBox="0 0 100 30"
  preserveAspectRatio="none"
  aria-hidden="true"
  data-points={values.length}
>
  <polyline {points} />
</svg>

<style>
  svg {
    display: block;
    width: 100%;
    height: 3rem;
  }
  .small {
    width: 4rem;
    height: 1.2rem;
  }
  polyline {
    fill: none;
    stroke: var(--c-accent);
    stroke-width: 1.5;
    vector-effect: non-scaling-stroke;
  }
</style>
