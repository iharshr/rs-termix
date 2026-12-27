<script lang="ts">
  import Button from '../lib/Button.svelte';
  import { bytes } from '../lib/format';
  import Chart from './Chart.svelte';
  import type { DockerPage } from './page.svelte';

  let { page, id }: { page: DockerPage; id: string } = $props();

  const samples = $derived(page.stats.of(id).slice());
  const now = $derived(samples.at(-1));
  // Network and disk count from the start: the chart shows each step.
  const steps = (pick: (s: (typeof samples)[number]) => number) =>
    samples.slice(1).map((s, i) => Math.max(0, pick(s) - pick(samples[i])));
  const charts = $derived(
    now
      ? [
          {
            title: 'CPU',
            value: `${now.cpu.toFixed(1)}%`,
            values: samples.map((s) => s.cpu),
            max: 100,
          },
          {
            title: 'Memory',
            value: `${bytes(now.memory[0])} of ${bytes(now.memory[1])}`,
            values: samples.map((s) => s.memory[0]),
          },
          {
            title: 'Network',
            value: `${bytes(now.network[0])} received, ${bytes(now.network[1])} sent`,
            values: steps((s) => s.network[0] + s.network[1]),
          },
          {
            title: 'Disk',
            value: `${bytes(now.block[0])} read, ${bytes(now.block[1])} written`,
            values: steps((s) => s.block[0] + s.block[1]),
          },
        ]
      : [],
  );
</script>

{#if page.stats.error}
  <p class="note" role="alert">{page.stats.error}</p>
  <Button size="sm" onclick={() => (page.stats.error = '')}>Retry</Button>
{:else if !now}
  <p class="note">
    No statistics yet. A container that is not running has none.
  </p>
{:else}
  <div class="charts">
    {#each charts as chart (chart.title)}
      <figure aria-label={chart.title}>
        <figcaption><strong>{chart.title}</strong> {chart.value}</figcaption>
        <Chart values={chart.values} max={chart.max} />
      </figure>
    {/each}
  </div>
  <p class="note">{now.pids.toLocaleString()} processes</p>
{/if}

<style>
  .charts {
    display: grid;
    grid-template-columns: repeat(auto-fit, minmax(14rem, 1fr));
    gap: var(--s-4);
  }
  figure {
    margin: 0;
    padding: var(--s-3);
    border: var(--border-width) solid var(--c-line);
  }
  .note {
    margin: 0;
    color: var(--c-text-2);
  }
</style>
