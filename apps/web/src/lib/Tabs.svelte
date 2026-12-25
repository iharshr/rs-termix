<script lang="ts">
  import type { Snippet } from 'svelte';
  import type { HTMLAttributes } from 'svelte/elements';
  import Spinner from './Spinner.svelte';
  let {
    tabs,
    active = $bindable(),
    label,
    panel,
    keep = false,
    class: className,
    ...rest
  }: {
    tabs: {
      id: string;
      label: string;
      count?: number;
      busy?: boolean;
      disabled?: boolean;
    }[];
    active: string;
    label: string;
    panel: Snippet<[id: string]>;
    /** Panels stay in the page once they were shown. */
    keep?: boolean;
  } & Omit<HTMLAttributes<HTMLDivElement>, 'children'> = $props();

  const uid = $props.id();
  let strip: HTMLDivElement;
  // The one stop for Tab also exists when nothing valid is active.
  const stop = $derived(
    tabs.find((tab) => tab.id === active && !tab.disabled)?.id ??
      tabs.find((tab) => !tab.disabled)?.id,
  );
  let seen = $state.raw(new Set<string>());
  $effect.pre(() => {
    if (keep && !seen.has(active)) seen = new Set([...seen, active]);
  });
  const mounted = $derived(
    tabs.filter((tab) => tab.id === active || (keep && seen.has(tab.id))),
  );

  function select(id: string) {
    active = id;
    const element = [...strip.children].find(
      (tab) => (tab as HTMLElement).dataset.tab === id,
    ) as HTMLElement | undefined;
    element?.focus();
    element?.scrollIntoView({ block: 'nearest', inline: 'nearest' });
  }
  function keydown(event: KeyboardEvent) {
    if (event.altKey || event.ctrlKey || event.metaKey || event.shiftKey)
      return;
    const ready = tabs.filter((tab) => !tab.disabled);
    const index = ready.findIndex((tab) => tab.id === stop);
    const next = {
      ArrowRight: index + 1,
      ArrowLeft: index - 1,
      Home: 0,
      End: ready.length - 1,
    }[event.key];
    if (next === undefined || !ready.length) return;
    event.preventDefault();
    select(ready[(next + ready.length) % ready.length].id);
  }
</script>

<div {...rest} class={['ui-tabs', className]}>
  <div
    bind:this={strip}
    class="strip"
    role="tablist"
    aria-label={label}
    tabindex="-1"
    onkeydown={keydown}
  >
    {#each tabs as tab (tab.id)}
      <button
        type="button"
        role="tab"
        id="{uid}-tab-{tab.id}"
        class="ui-tab"
        data-tab={tab.id}
        aria-selected={tab.id === active}
        aria-controls={mounted.includes(tab)
          ? `${uid}-panel-${tab.id}`
          : undefined}
        aria-busy={tab.busy || undefined}
        tabindex={tab.id === stop ? 0 : -1}
        disabled={tab.disabled}
        onclick={() => (active = tab.id)}
      >
        <span>{tab.label}</span>
        {#if tab.busy}<Spinner size={14} />
        {:else if tab.count !== undefined}
          <span class="count">{tab.count.toLocaleString()}</span>
        {/if}
      </button>
    {/each}
  </div>
  {#each mounted as tab (tab.id)}
    <div
      class="panel"
      role="tabpanel"
      id="{uid}-panel-{tab.id}"
      aria-labelledby="{uid}-tab-{tab.id}"
      hidden={tab.id !== active}
    >
      {@render panel(tab.id)}
    </div>
  {/each}
</div>

<style>
  .ui-tabs.ui-tabs {
    display: flex;
    flex-direction: column;
    min-width: 0;
    min-height: 0;
  }
  .strip {
    display: flex;
    flex: none;
    min-width: 0;
    overflow-x: auto;
    scrollbar-width: none;
    border-bottom: var(--border-width) solid var(--c-line);
  }
  .ui-tab.ui-tab {
    display: inline-flex;
    align-items: center;
    gap: var(--s-3);
    flex: none;
    min-width: var(--hit);
    min-height: max(var(--h-md), var(--hit));
    margin: 0;
    padding: 0 var(--s-5);
    border: 0;
    border-radius: 0;
    background: none;
    color: var(--c-text-2);
    font: var(--fw-body) var(--fs-body) / var(--lh-body) var(--font-mono);
    white-space: nowrap;
    opacity: 1;
    transition: background-color var(--t-fast) var(--ease);
  }
  .ui-tab.ui-tab:hover:not(:disabled) {
    background: var(--c-hover);
    color: var(--c-text);
  }
  .ui-tab.ui-tab:active:not(:disabled) {
    background: var(--c-raised);
  }
  .ui-tab.ui-tab[aria-selected='true'] {
    background: var(--c-selected);
    box-shadow: inset 0 var(--s-1) var(--c-accent);
    color: var(--c-text);
  }
  .ui-tab.ui-tab[aria-selected='true']:hover:not(:disabled) {
    background: var(--c-selected-hover);
  }
  .ui-tab.ui-tab:focus-visible {
    outline: var(--ring-width) solid var(--c-ring);
    outline-offset: var(--ring-inset);
  }
  .ui-tab.ui-tab:disabled > * {
    opacity: 0.45;
  }
  .count {
    color: var(--c-text-2);
    font: var(--fw-micro) var(--fs-micro) / var(--lh-micro) var(--font-mono);
  }
  .panel {
    flex: 1;
    min-width: 0;
    min-height: 0;
  }
  .panel[hidden] {
    display: none;
  }
  @media (forced-colors: active) {
    .ui-tab.ui-tab[aria-selected='true'] {
      border-top: 2px solid Highlight;
    }
  }
</style>
