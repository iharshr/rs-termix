<script lang="ts">
  import { Copy } from '@lucide/svelte';
  let { title, output }: { title: string; output: string } = $props();
  let panel = $state<HTMLElement>(),
    follow = true,
    copied = $state('');
  // The engine writes this line where it left output out.
  const truncated = $derived(output.includes('[... some output omitted ...]'));
  $effect(() => {
    output;
    copied = '';
    if (panel && follow) panel.scrollTop = panel.scrollHeight;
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
  <div class="bar">
    <h2>{title}</h2>
    <button disabled={!output} onclick={copy}>
      <Copy size={14} /><span aria-live="polite">
        {copied || 'Copy output'}
      </span>
    </button>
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
        follow = panel.scrollHeight - panel.scrollTop - panel.clientHeight < 12;
    }}>{output || 'No output yet.'}</pre>
</section>

<style>
  .output {
    border: 1px solid #ffffff20;
    border-radius: 5px;
    margin-top: 12px;
    padding: 12px 16px;
    min-width: 0;
  }
  .bar {
    display: flex;
    align-items: center;
    justify-content: space-between;
    flex-wrap: wrap;
    gap: 10px;
  }
  h2 {
    font-size: 15px;
    margin: 0;
    overflow-wrap: anywhere;
  }
  p {
    color: #d9ad62;
    font-size: 12px;
    margin: 8px 0 0;
  }
  button {
    display: inline-flex;
    align-items: center;
    justify-content: center;
    gap: 7px;
    min-width: 120px;
    background: #ffffff07;
    border: 1px solid #ffffff18;
    border-radius: 5px;
    padding: 5px 9px;
    color: inherit;
    font-size: 12px;
    cursor: pointer;
  }
  button:hover {
    background: #ffffff12;
  }
  button:disabled {
    opacity: 0.4;
    cursor: default;
  }
  pre {
    font-family: 'JetBrains Mono Variable', monospace;
    font-size: 12px;
    line-height: 1.6;
    white-space: pre-wrap;
    overflow-wrap: anywhere;
    background: #101114;
    border: 1px solid #ffffff14;
    border-radius: 5px;
    padding: 10px 12px;
    margin: 10px 0 0;
    height: 260px;
    overflow: auto;
  }
  pre:focus-visible {
    outline: 1px solid var(--accent);
    outline-offset: 2px;
  }
</style>
