<script lang="ts">
  import type { HTMLAttributes } from 'svelte/elements';
  let {
    size = 16,
    label,
    class: className,
    ...rest
  }: {
    size?: 14 | 16 | 24;
    /** Without it the spinner is decoration beside a text. */
    label?: string;
  } & HTMLAttributes<HTMLSpanElement> = $props();
</script>

<span
  role={label ? 'progressbar' : undefined}
  aria-label={label}
  aria-hidden={label ? undefined : 'true'}
  {...rest}
  class={['ui-spinner', className]}
  data-size={size}
>
  <svg viewBox="0 0 16 16" fill="none" aria-hidden="true">
    <circle cx="8" cy="8" r="6" pathLength="100" />
  </svg>
  {#if label}<span class="label" aria-hidden="true">{label}</span>{/if}
</span>

<style>
  .ui-spinner.ui-spinner {
    --size: var(--icon-md);
    display: inline-flex;
    align-items: center;
    gap: var(--s-3);
    flex: none;
    color: inherit;
    font: var(--fw-caption) var(--fs-caption) / var(--lh-caption)
      var(--font-mono);
  }
  .ui-spinner.ui-spinner[data-size='14'] {
    --size: var(--icon-sm);
  }
  .ui-spinner.ui-spinner[data-size='24'] {
    --size: var(--icon-lg);
  }
  .ui-spinner.ui-spinner svg {
    width: var(--size);
    height: var(--size);
    animation: turn 0.9s linear infinite;
  }
  .ui-spinner.ui-spinner circle {
    stroke: currentColor;
    stroke-width: 2;
    stroke-dasharray: 72 28;
    stroke-linecap: round;
  }
  .ui-spinner.ui-spinner .label {
    display: none;
  }
  @keyframes turn {
    to {
      transform: rotate(360deg);
    }
  }
  @media (prefers-reduced-motion: reduce) {
    .ui-spinner.ui-spinner svg {
      animation: none;
    }
    .ui-spinner.ui-spinner .label {
      display: inline;
    }
  }
</style>
