<script lang="ts">
  // Text for screen readers only.
  import type { Snippet } from 'svelte';
  import type { HTMLAttributes } from 'svelte/elements';
  let {
    children,
    ...rest
  }: { children?: Snippet } & HTMLAttributes<HTMLSpanElement> = $props();
</script>

<span {...rest} class="ui-hidden">{@render children?.()}</span>

<style>
  .ui-hidden.ui-hidden {
    position: absolute;
    width: 1px;
    height: 1px;
    margin: -1px;
    padding: 0;
    overflow: hidden;
    clip-path: inset(50%);
    white-space: nowrap;
  }
</style>
