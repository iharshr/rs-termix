<script lang="ts">
  import type { Snippet } from 'svelte';
  import type { HTMLAttributes } from 'svelte/elements';
  import type { Icon as IconType } from './types';
  let {
    icon: Icon,
    title,
    children,
    actions,
    compact = false,
    class: className,
    ...rest
  }: {
    icon?: IconType;
    title: string;
    children?: Snippet;
    actions?: Snippet;
    compact?: boolean;
  } & Omit<HTMLAttributes<HTMLDivElement>, 'title' | 'children'> = $props();
</script>

<div
  {...rest}
  class={['ui-empty', className]}
  data-size={compact ? 'sm' : 'md'}
>
  {#if Icon}<span class="icon"><Icon aria-hidden="true" /></span>{/if}
  <p class="title">{title}</p>
  {#if children}<div class="body">{@render children()}</div>{/if}
  {#if actions}<div class="actions">{@render actions()}</div>{/if}
</div>

<style>
  .ui-empty.ui-empty {
    display: flex;
    flex-direction: column;
    align-items: center;
    justify-content: center;
    gap: var(--s-4);
    min-width: 0;
    padding: var(--s-8) var(--inset);
    color: var(--c-text-2);
    text-align: center;
  }
  .ui-empty.ui-empty[data-size='sm'] {
    align-items: flex-start;
    padding: var(--s-5) var(--inset-narrow);
    text-align: start;
  }
  .icon {
    display: inline-flex;
    color: var(--c-text-3);
  }
  .ui-empty.ui-empty .icon :global(svg) {
    width: var(--icon-lg);
    height: var(--icon-lg);
    stroke-width: var(--icon-stroke);
  }
  .ui-empty.ui-empty > .title {
    margin: 0;
    color: var(--c-text);
    font: var(--fw-strong) var(--fs-strong) / var(--lh-strong) var(--font-mono);
    overflow-wrap: anywhere;
  }
  .ui-empty.ui-empty > .body {
    max-width: 65ch;
    font: var(--fw-body) var(--fs-body) / var(--lh-body) var(--font-prose);
    overflow-wrap: anywhere;
  }
  .ui-empty.ui-empty > .actions {
    display: flex;
    flex-wrap: wrap;
    gap: var(--s-4);
    justify-content: inherit;
    margin-top: var(--s-2);
  }
</style>
