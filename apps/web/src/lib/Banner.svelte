<script lang="ts">
  import type { Snippet } from 'svelte';
  import type { HTMLAttributes } from 'svelte/elements';
  import { CircleCheck, CircleX, Info, TriangleAlert, X } from '@lucide/svelte';
  import Button from './Button.svelte';
  let {
    tone,
    title,
    children,
    actions,
    ondismiss,
    overlay = false,
    class: className,
    ...rest
  }: {
    tone: 'info' | 'ok' | 'warn' | 'bad';
    title?: string;
    children: Snippet;
    actions?: Snippet;
    ondismiss?: () => void;
    /** Over the content of a positioned parent, which keeps its size. */
    overlay?: boolean;
  } & Omit<HTMLAttributes<HTMLDivElement>, 'title' | 'children'> = $props();
  const icons = {
    info: Info,
    ok: CircleCheck,
    warn: TriangleAlert,
    bad: CircleX,
  };
  const Icon = $derived(icons[tone]);
</script>

<div
  role={tone === 'bad' ? 'alert' : 'status'}
  {...rest}
  class={['ui-banner', className]}
  data-variant={tone}
  data-overlay={overlay || undefined}
>
  <span class="icon"><Icon aria-hidden="true" /></span>
  <div class="text">
    {#if title}<p class="title">{title}</p>{/if}
    <div class="body">{@render children()}</div>
  </div>
  {#if actions}<div class="actions">{@render actions()}</div>{/if}
  {#if ondismiss}
    <Button
      variant="ghost"
      size="sm"
      iconOnly
      icon={X}
      label="Dismiss"
      onclick={() => ondismiss()}
    />
  {/if}
</div>

<style>
  .ui-banner.ui-banner {
    --ink: var(--c-info);
    --fill: var(--c-info-soft);
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    gap: var(--s-4);
    min-width: 0;
    padding: var(--s-3) var(--s-5);
    border: var(--border-width) solid var(--ink);
    border-radius: var(--r-2);
    /* The tint is translucent, and an overlay has content behind it. */
    background: linear-gradient(var(--fill), var(--fill)) var(--c-panel);
    color: var(--c-text);
  }
  .ui-banner.ui-banner[data-variant='ok'] {
    --ink: var(--c-ok);
    --fill: var(--c-ok-soft);
  }
  .ui-banner.ui-banner[data-variant='warn'] {
    --ink: var(--c-warn);
    --fill: var(--c-warn-soft);
  }
  .ui-banner.ui-banner[data-variant='bad'] {
    --ink: var(--c-bad);
    --fill: var(--c-bad-soft);
  }
  .ui-banner.ui-banner[data-overlay] {
    position: absolute;
    inset: var(--s-4) var(--s-4) auto;
    z-index: var(--z-sticky);
    box-shadow: var(--shadow-pop);
  }
  .icon {
    display: inline-flex;
    flex: none;
    color: var(--ink);
  }
  .ui-banner.ui-banner .icon :global(svg) {
    width: var(--icon-md);
    height: var(--icon-md);
    stroke-width: var(--icon-stroke);
  }
  .text {
    flex: 1 1 12rem;
    min-width: 0;
    overflow-wrap: anywhere;
  }
  .ui-banner.ui-banner .title {
    margin: 0;
    font: var(--fw-strong) var(--fs-strong) / var(--lh-strong) var(--font-mono);
  }
  .body {
    font: var(--fw-body) var(--fs-body) / var(--lh-body) var(--font-prose);
  }
  .actions {
    display: flex;
    flex-wrap: wrap;
    gap: var(--s-4);
  }
</style>
