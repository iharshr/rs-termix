<script lang="ts">
  import { Copy } from '@lucide/svelte';
  import Button from './lib/Button.svelte';

  let {
    title,
    output,
    open = true,
  }: { title: string; output: string; open?: boolean } = $props();
  let panel = $state<HTMLElement>(),
    follow = true,
    copied = $state('');
  // The engine writes this line where it left output out.
  const truncated = $derived(output.includes('[... some output omitted ...]'));
  function tail() {
    if (panel && follow) panel.scrollTop = panel.scrollHeight;
  }
  $effect(() => {
    output;
    copied = '';
    tail();
  });
  async function copy() {
    try {
      await navigator.clipboard.writeText(output);
      copied = 'Copied';
    } catch {
      copied = 'Copy failed';
    }
  }
</script>

<section class="output" aria-label="Tool output">
  <details {open} ontoggle={tail}>
    <summary><h2>{title}</h2></summary>
    <div class="bar">
      <Button
        size="sm"
        icon={Copy}
        disabled={!output}
        onclick={copy}
        aria-live="polite"
      >
        {copied || 'Copy output'}
      </Button>
    </div>
    {#if truncated}<p>
        This output is too long to keep in full. The part left out is marked
        below.
      </p>{/if}
    <!-- svelte-ignore a11y_no_noninteractive_tabindex (keyboard scrolling) -->
    <pre
      role="log"
      aria-live="off"
      aria-label="Tool output text"
      tabindex="0"
      bind:this={panel}
      onscroll={() => {
        if (panel)
          follow =
            panel.scrollHeight - panel.scrollTop - panel.clientHeight < 12;
      }}>{output || 'No output yet.'}</pre>
  </details>
</section>

<style>
  .output {
    border: var(--border-width) solid var(--c-line);
    border-radius: var(--r-2);
    margin-top: var(--s-5);
    padding: var(--s-4) var(--s-5);
    min-width: 0;
  }
  summary {
    cursor: pointer;
    min-height: var(--hit);
  }
  summary:focus-visible,
  pre:focus-visible {
    outline: var(--ring-width) solid var(--c-ring);
    outline-offset: var(--ring-offset);
  }
  h2 {
    display: inline;
    margin: 0;
    font: var(--fw-title) var(--fs-body) / var(--lh-body) var(--font-mono);
    overflow-wrap: anywhere;
  }
  .bar {
    display: flex;
    justify-content: flex-end;
  }
  p {
    color: var(--c-warn);
    font-size: var(--fs-caption);
    margin: var(--s-4) 0 0;
  }
  pre {
    font-family: var(--font-mono);
    font-size: var(--fs-caption);
    line-height: 1.6;
    white-space: pre-wrap;
    overflow-wrap: anywhere;
    background: var(--c-raised);
    border: var(--border-width) solid var(--c-line);
    border-radius: var(--r-2);
    padding: var(--s-4) var(--s-5);
    margin: var(--s-4) 0 0;
    height: 16rem;
    overflow: auto;
  }
</style>
