<script lang="ts">
  import type { HTMLAttributes } from 'svelte/elements';
  let {
    rows = 5,
    height = 36,
    label,
    class: className,
    ...rest
  }: {
    rows?: number;
    /** px at a root of 16. */
    height?: number;
    /** What is loading: "Loading hosts". */
    label: string;
  } & HTMLAttributes<HTMLDivElement> = $props();
</script>

<div
  {...rest}
  role="progressbar"
  aria-label={label}
  class={['ui-skeleton', className]}
  style:--row="{height / 16}rem"
>
  <span class="text" aria-hidden="true">{label}</span>
  {#each { length: rows }, index}
    <span class="row">
      <span style:width="{62 - ((index * 17) % 34)}%"></span>
    </span>
  {/each}
</div>

<style>
  .ui-skeleton.ui-skeleton {
    width: 100%;
    min-width: 0;
    overflow: hidden;
    /* Nothing at all in the first 150 ms, also for a screen reader. */
    animation: appear 0s 150ms both;
  }
  .text {
    display: none;
    padding: var(--s-4) var(--s-5);
    color: var(--c-text-2);
    font: var(--fw-caption) var(--fs-caption) / var(--lh-caption)
      var(--font-mono);
  }
  .row {
    display: flex;
    align-items: center;
    height: var(--row);
    padding: 0 var(--s-5);
  }
  .row > span {
    height: var(--s-4);
    border-radius: var(--r-1);
    background: var(--c-hover);
    animation: pulse 1.4s var(--ease) infinite alternate;
  }
  @keyframes appear {
    from {
      visibility: hidden;
    }
    to {
      visibility: visible;
    }
  }
  @keyframes pulse {
    to {
      opacity: 0.45;
    }
  }
  @media (prefers-reduced-motion: reduce) {
    .row > span {
      animation: none;
    }
    .text {
      display: block;
    }
  }
  @media (forced-colors: active) {
    .row > span {
      border: 1px solid GrayText;
    }
  }
</style>
