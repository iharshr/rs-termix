<script lang="ts">
  import { CircleCheck, CircleX, Info, X } from '@lucide/svelte';
  import { untrack } from 'svelte';
  import Button from './Button.svelte';
  import type { ToastItem } from './toast.svelte';
  let {
    item,
    paused,
    ondismiss,
  }: { item: ToastItem; paused: boolean; ondismiss: () => void } = $props();

  const icons = { info: Info, ok: CircleCheck, bad: CircleX };
  const tone = $derived(item.tone ?? 'info');
  const Icon = $derived(icons[tone]);
  const lasting = $derived(item.sticky || tone === 'bad');
  // A toast never changes: a new one with the same key is a new row.
  let left = untrack(() => (item.action ? 10000 : 5000));
  $effect(() => {
    if (paused || lasting) return;
    const start = performance.now();
    const timer = setTimeout(ondismiss, left);
    return () => {
      clearTimeout(timer);
      left -= performance.now() - start;
    };
  });
</script>

<!-- No role: the live regions of ToastRegion announce it. -->
<!-- svelte-ignore a11y_no_noninteractive_element_interactions -->
<!-- svelte-ignore a11y_no_static_element_interactions -->
<div
  class={['ui-toast', { 'app-error': tone === 'bad' }]}
  data-variant={tone}
  tabindex="-1"
  onkeydown={(event) => {
    if (event.key !== 'Escape' || event.defaultPrevented) return;
    event.preventDefault();
    event.stopPropagation();
    ondismiss();
  }}
>
  <span class="icon"><Icon aria-hidden="true" /></span>
  <span class="text">{item.text}</span>
  {#if item.action}
    <Button
      size="sm"
      onclick={() => {
        const run = item.action!.run;
        ondismiss();
        run();
      }}
    >
      {item.action.label}
    </Button>
  {/if}
  <Button
    variant="ghost"
    size="sm"
    iconOnly
    icon={X}
    label="Dismiss"
    onclick={ondismiss}
  />
</div>

<style>
  .ui-toast.ui-toast {
    --ink: var(--c-info);
    display: flex;
    align-items: center;
    gap: var(--s-4);
    width: 100%;
    min-width: 0;
    margin: 0;
    padding: var(--s-3) var(--s-3) var(--s-3) var(--s-5);
    border: var(--border-width) solid var(--c-line-strong);
    border-radius: var(--r-3);
    background: var(--c-panel);
    color: var(--c-text);
    box-shadow: var(--shadow-pop);
    font: var(--fw-body) var(--fs-body) / var(--lh-body) var(--font-prose);
    text-align: start;
    pointer-events: auto;
    animation: enter var(--t-base) var(--ease);
  }
  .ui-toast.ui-toast[data-variant='ok'] {
    --ink: var(--c-ok);
  }
  .ui-toast.ui-toast[data-variant='bad'] {
    --ink: var(--c-bad);
    border-color: var(--c-bad);
  }
  .ui-toast.ui-toast:focus-visible {
    outline: var(--ring-width) solid var(--c-ring);
    outline-offset: var(--ring-offset);
  }
  .icon {
    display: inline-flex;
    flex: none;
    color: var(--ink);
  }
  .ui-toast.ui-toast .icon :global(svg) {
    width: var(--icon-md);
    height: var(--icon-md);
    color: inherit;
    stroke-width: var(--icon-stroke);
  }
  .text {
    flex: 1;
    min-width: 0;
    max-height: 30vh;
    overflow: auto;
    overflow-wrap: anywhere;
  }
  @keyframes enter {
    from {
      opacity: 0;
      transform: translateY(var(--s-4));
    }
  }
</style>
