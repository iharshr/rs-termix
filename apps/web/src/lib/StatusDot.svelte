<script lang="ts">
  import type { HTMLAttributes } from 'svelte/elements';
  let {
    state,
    label,
    hideLabel = false,
    class: className,
    ...rest
  }: {
    state: 'on' | 'busy' | 'warn' | 'bad' | 'off';
    label: string;
    hideLabel?: boolean;
  } & HTMLAttributes<HTMLSpanElement> = $props();
</script>

<!-- Each state has a shape of its own, so none depends on colour. -->
<span {...rest} class={['ui-dot', className]} data-state={state}>
  <svg
    viewBox="0 0 12 12"
    role={hideLabel ? 'img' : undefined}
    aria-label={hideLabel ? label : undefined}
    aria-hidden={hideLabel ? undefined : 'true'}
  >
    {#if state === 'on'}<circle class="fill" cx="6" cy="6" r="4.5" />
    {:else if state === 'busy'}<circle
        class="line gap"
        cx="6"
        cy="6"
        r="4"
        pathLength="100"
      />
    {:else if state === 'warn'}<path class="fill" d="M6 1 11.5 11H.5Z" />
    {:else if state === 'bad'}<circle class="fill" cx="6" cy="6" r="5.5" /><path
        class="cross"
        d="m4 4 4 4m0-4-4 4"
      />
    {:else}<circle class="line" cx="6" cy="6" r="4" />{/if}
  </svg>
  {#if !hideLabel}<span class="text">{label}</span>{/if}
</span>

<style>
  .ui-dot.ui-dot {
    --ink: var(--c-text-2);
    display: inline-flex;
    align-items: center;
    gap: var(--s-3);
    min-width: 0;
    color: var(--c-text-2);
    font: var(--fw-caption) var(--fs-caption) / var(--lh-caption)
      var(--font-mono);
  }
  .ui-dot.ui-dot[data-state='on'] {
    --ink: var(--c-ok);
  }
  .ui-dot.ui-dot[data-state='busy'] {
    --ink: var(--c-info);
  }
  .ui-dot.ui-dot[data-state='warn'] {
    --ink: var(--c-warn);
  }
  .ui-dot.ui-dot[data-state='bad'] {
    --ink: var(--c-bad);
  }
  .ui-dot.ui-dot > svg {
    flex: none;
    width: var(--s-5);
    height: var(--s-5);
  }
  .fill {
    fill: var(--ink);
  }
  .line {
    fill: none;
    stroke: var(--ink);
    stroke-width: 2;
  }
  .gap {
    stroke-dasharray: 70 30;
  }
  .cross {
    stroke: var(--c-bg);
    stroke-width: 1.6;
  }
  .text {
    min-width: 0;
    overflow-wrap: anywhere;
  }
  @media (forced-colors: active) {
    .ui-dot.ui-dot > svg {
      forced-color-adjust: none;
    }
  }
</style>
