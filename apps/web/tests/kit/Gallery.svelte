<script lang="ts">
  import { ToastRegion } from '../../src/lib';
  import Lab from './Lab.svelte';
  import Specimen from './Specimen.svelte';
  import states from './states.json';

  const parts = new URLSearchParams(location.search).get('part');
  const own = (list: string[]) => [
    'default',
    ...list.filter((state) => !states.pointer.includes(state)),
  ];
  const components = [
    ...Object.entries<string[]>(states.matrix),
    ...Object.entries<string[]>(states.display),
  ];
</script>

<main>
  <h1>rs-termix kit</h1>
  {#if parts !== 'lab'}
    {#each components as [component, list] (component)}
      <section>
        <h2>{component}</h2>
        <div class="grid">
          {#each own(list) as state (state)}
            <div class="cell">
              <p>{state}</p>
              <div class="specimen" data-specimen="{component}/{state}">
                <Specimen {component} {state} />
              </div>
            </div>
          {/each}
        </div>
      </section>
    {/each}
  {/if}
  {#if parts !== 'states'}<Lab />{/if}
</main>
<ToastRegion />

<style>
  main {
    max-width: 90rem;
    padding: var(--s-6);
    background: var(--c-bg);
    font: var(--fw-body) var(--fs-body) / var(--lh-body) var(--font-mono);
  }
  main > section {
    margin-top: var(--s-7);
  }
  h1,
  h2 {
    font: var(--fw-title) var(--fs-title) / var(--lh-title) var(--font-mono);
  }
  .grid {
    display: grid;
    grid-template-columns: repeat(auto-fill, minmax(min(100%, 22rem), 1fr));
    gap: var(--s-6);
    margin-top: var(--s-4);
  }
  .cell {
    min-width: 0;
  }
  .cell > p {
    margin-bottom: var(--s-2);
    color: var(--c-text-3);
    font: var(--fw-caption) var(--fs-caption) / var(--lh-caption)
      var(--font-mono);
  }
  .specimen > :global(.ui-field) {
    flex: 1;
  }
  .specimen {
    display: flex;
    flex-wrap: wrap;
    gap: var(--s-5);
    padding: var(--s-5);
    border-radius: var(--r-2);
    background: var(--c-panel);
  }
</style>
