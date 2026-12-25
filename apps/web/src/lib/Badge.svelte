<script lang="ts">
  import type { Snippet } from 'svelte';
  import type { HTMLAttributes } from 'svelte/elements';
  let {
    tone = 'neutral',
    children,
    class: className,
    ...rest
  }: {
    tone?: 'neutral' | 'accent' | 'ok' | 'warn' | 'bad' | 'info';
    children: Snippet;
  } & HTMLAttributes<HTMLSpanElement> = $props();
</script>

<span {...rest} class={['ui-badge', className]} data-variant={tone}>
  {@render children()}
</span>

<style>
  .ui-badge.ui-badge {
    --ink: var(--c-text-2);
    --fill: var(--c-raised);
    display: inline-flex;
    align-items: center;
    max-width: 100%;
    padding: 0 var(--s-3);
    border: var(--border-width) solid transparent;
    border-radius: var(--r-1);
    background: var(--fill);
    color: var(--ink);
    font: var(--fw-micro) var(--fs-micro) / var(--lh-micro) var(--font-mono);
    overflow-wrap: anywhere;
  }
  .ui-badge.ui-badge[data-variant='neutral'] {
    border-color: var(--c-line-strong);
  }
  .ui-badge.ui-badge[data-variant='accent'] {
    --ink: var(--c-accent-text);
    --fill: var(--c-selected);
  }
  .ui-badge.ui-badge[data-variant='ok'] {
    --ink: var(--c-ok);
    --fill: var(--c-ok-soft);
  }
  .ui-badge.ui-badge[data-variant='warn'] {
    --ink: var(--c-warn);
    --fill: var(--c-warn-soft);
  }
  .ui-badge.ui-badge[data-variant='bad'] {
    --ink: var(--c-bad);
    --fill: var(--c-bad-soft);
  }
  .ui-badge.ui-badge[data-variant='info'] {
    --ink: var(--c-info);
    --fill: var(--c-info-soft);
  }
  @media (forced-colors: active) {
    .ui-badge.ui-badge {
      border-color: ButtonText;
    }
  }
</style>
