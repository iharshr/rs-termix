<script lang="ts">
  // The one tooltip on screen. Tooltip.svelte.ts mounts it.
  import { onMount } from 'svelte';
  import { place } from './overlays';
  let {
    anchor,
    text,
    keys,
    id,
  }: { anchor: Element; text: string; keys?: string; id: string } = $props();
  let panel: HTMLDivElement;
  onMount(() => {
    panel.showPopover();
    move();
  });
  export function move() {
    place(panel, anchor, 'top', 6);
  }
</script>

<div bind:this={panel} {id} class="ui-tip" role="tooltip" popover="manual">
  {text}{#if keys}<kbd class="keys">{keys}</kbd>{/if}
</div>

<style>
  .ui-tip.ui-tip {
    position: fixed;
    inset: auto;
    width: max-content;
    max-width: min(20rem, calc(100vw - var(--s-4)));
    margin: 0;
    padding: var(--s-2) var(--s-4);
    border: var(--border-width) solid var(--c-line-strong);
    border-radius: var(--r-2);
    background: var(--c-raised);
    color: var(--c-text);
    box-shadow: var(--shadow-pop);
    font: var(--fw-caption) var(--fs-caption) / var(--lh-caption)
      var(--font-mono);
    overflow-wrap: anywhere;
    pointer-events: none;
  }
  .keys.keys.keys {
    margin-left: var(--s-4);
    padding: 0;
    border: 0;
    color: var(--c-text-2);
    font: inherit;
  }
</style>
