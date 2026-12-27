<script lang="ts">
  import { X } from '@lucide/svelte';
  import Button from '../lib/Button.svelte';
  import Tabs from '../lib/Tabs.svelte';
  import Inspect from './Inspect.svelte';
  import Logs from './Logs.svelte';
  import type { DockerPage, DetailTab } from './page.svelte';
  import Shells from './Shells.svelte';
  import Stats from './Stats.svelte';

  let { page }: { page: DockerPage } = $props();

  // The last one while the panel goes away.
  const detail = $derived(
    page.detail ?? { id: '', name: '', tab: 'logs' as const },
  );
  const project = $derived(!!detail.ids);
  const tabs = $derived([
    { id: 'logs', label: 'Logs' },
    ...(project
      ? []
      : [
          { id: 'stats', label: 'Stats' },
          { id: 'inspect', label: 'Inspect' },
          ...(page.shells ? [{ id: 'terminal', label: 'Terminal' }] : []),
        ]),
  ]);
  /** One log view follows this many containers at most. */
  const MOST = 20;
  function escape(event: KeyboardEvent) {
    // Escape in a field clears it first.
    if (event.key !== 'Escape' || event.defaultPrevented) return;
    if ((event.target as Element).closest('input, select')) return;
    event.preventDefault();
    page.detail = undefined;
  }
</script>

<!-- svelte-ignore a11y_no_noninteractive_element_interactions -->
<aside
  class="detail"
  aria-label="{project ? 'Project' : 'Container'} {detail.name}"
  onkeydown={escape}
>
  <header>
    <h2>{detail.name}</h2>
    <Button
      size="sm"
      variant="ghost"
      iconOnly
      icon={X}
      label="Close details"
      onclick={() => (page.detail = undefined)}
    />
  </header>
  <Tabs
    class="detail-tabs"
    label="Container details"
    {tabs}
    bind:active={
      () => detail.tab,
      (tab) => (page.detail = { ...detail, tab: tab as DetailTab })
    }
  >
    {#snippet panel(tab)}
      <div class="body">
        {#key `${detail.id} ${detail.ids?.join()}`}
          {#if tab === 'logs'}
            {#if (detail.ids?.length ?? 0) > MOST}
              <p class="note">Only the first {MOST} containers are shown.</p>
            {/if}
            <Logs
              {page}
              ids={detail.ids?.slice(0, MOST) ?? [detail.id]}
              name={detail.name}
            />
          {:else if tab === 'stats'}
            <Stats {page} id={detail.id} />
          {:else if tab === 'inspect'}
            <Inspect {page} id={detail.id} />
          {:else}
            <Shells {page} id={detail.id} />
          {/if}
        {/key}
      </div>
    {/snippet}
  </Tabs>
</aside>

<style>
  .detail {
    display: flex;
    flex-direction: column;
    gap: var(--s-3);
    min-width: 0;
    min-height: 24rem;
  }
  header {
    display: flex;
    align-items: center;
    justify-content: space-between;
    gap: var(--s-3);
  }
  h2 {
    margin: 0;
    min-width: 0;
    overflow-wrap: anywhere;
    font: var(--fw-strong) var(--fs-strong) / var(--lh-strong) var(--font-mono);
  }
  .detail :global(.detail-tabs) {
    flex: 1;
  }
  .detail :global(.detail-tabs > .panel:not([hidden])) {
    display: flex;
    flex-direction: column;
    flex: 1;
    min-height: 0;
  }
  .note {
    margin: 0;
    color: var(--c-text-2);
  }
  .body {
    display: flex;
    flex-direction: column;
    flex: 1;
    gap: var(--s-4);
    min-height: 0;
    overflow: auto;
    padding-top: var(--s-4);
  }
</style>
