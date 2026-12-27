<script lang="ts">
  // Breadcrumbs that turn into a field for an absolute path.
  import { ChevronRight, PencilLine } from '@lucide/svelte';
  import Button from '../lib/Button.svelte';
  import { shown, shownPath } from './api';

  let { path, ongo }: { path?: string; ongo: (path: string) => void } =
    $props();
  let draft = $state<string>();
  const crumbs = $derived.by(() => {
    const at = path ?? '';
    const parts = at.startsWith('/') ? [{ name: '/', target: '/' }] : [];
    for (const match of at.matchAll(/[^/]+/g))
      parts.push({
        name: match[0],
        target: at.slice(0, match.index + match[0].length),
      });
    return parts;
  });
  function edit() {
    draft = path ?? '/';
  }
  function keydown(event: KeyboardEvent) {
    if (event.key === 'Escape') {
      event.preventDefault();
      event.stopPropagation();
      draft = undefined;
    } else if (event.key === 'Enter' && !event.isComposing) {
      event.preventDefault();
      const to = draft;
      draft = undefined;
      if (to) ongo(to);
    }
  }
  function start(input: HTMLInputElement) {
    input.focus();
    input.select();
  }
</script>

<div class="path-bar" data-keys>
  {#if draft !== undefined}
    <input
      aria-label="Remote folder"
      autocomplete="off"
      spellcheck="false"
      bind:value={draft}
      onkeydown={keydown}
      onblur={() => (draft = undefined)}
      {@attach start}
    />
  {:else}
    <nav
      aria-label="Remote folder breadcrumbs"
      title={path ? shownPath(path) : undefined}
    >
      {#each crumbs as crumb, i}
        {#if i}<ChevronRight aria-hidden="true" />{/if}
        <button
          type="button"
          aria-current={i === crumbs.length - 1 ? 'location' : undefined}
          onclick={() =>
            i === crumbs.length - 1 ? edit() : ongo(crumb.target)}
        >
          {shown(crumb.name)}
        </button>
      {/each}
    </nav>
    <Button
      variant="ghost"
      size="sm"
      iconOnly
      icon={PencilLine}
      label="Edit path"
      onclick={edit}
    />
  {/if}
</div>

<style>
  .path-bar {
    display: flex;
    align-items: center;
    gap: var(--s-2);
    flex: 1 1 14rem;
    min-width: 0;
  }
  nav {
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    min-width: 0;
  }
  nav :global(svg) {
    width: var(--icon-sm);
    height: var(--icon-sm);
    color: var(--c-text-3);
  }
  nav button {
    min-height: var(--hit);
    padding: 0 var(--s-2);
    border: 0;
    background: none;
    color: var(--c-text-2);
    font: inherit;
    overflow-wrap: anywhere;
    white-space: pre-wrap;
  }
  nav button[aria-current] {
    color: var(--c-text);
    font-weight: var(--fw-strong);
  }
  input {
    flex: 1;
    min-width: 0;
    margin: 0;
    min-height: var(--h-md);
    padding: 0 var(--s-4);
    border: var(--border-width) solid var(--c-control);
    border-radius: var(--r-2);
    background: var(--c-raised);
    color: var(--c-text);
    font: inherit;
  }
</style>
