<script lang="ts">
  // The blocking screen for a page that lost its runtime. Terminals and pages
  // stay behind it, but nothing of them can be read as if it were current.
  import Button from '../lib/Button.svelte';
  import { check, link } from '../state/link.svelte';

  const down = $derived(link.state === 'stopped' || link.state === 'ended');
  function open(dialog: HTMLDialogElement) {
    dialog.showModal();
    // A browser closes a modal on a repeated Escape, whatever the page says.
    const reopen = () => dialog.isConnected && dialog.showModal();
    dialog.addEventListener('close', reopen);
    return () => {
      dialog.removeEventListener('close', reopen);
      dialog.close();
    };
  }
</script>

{#if down}
  <!-- svelte-ignore a11y_no_noninteractive_element_interactions -->
  <dialog
    class="runtime-link"
    data-testid="runtime-link"
    aria-labelledby="runtime-link-title"
    aria-describedby="runtime-link-text"
    tabindex="-1"
    oncancel={(event) => event.preventDefault()}
    onkeydown={(event) => {
      if (event.key === 'Escape') event.preventDefault();
    }}
    {@attach open}
  >
    {#if link.state === 'stopped'}
      <h1 id="runtime-link-title">rs-termix has stopped.</h1>
      <p id="runtime-link-text">
        Start it again. This page reconnects if the same session is still
        running.
      </p>
      <Button variant="primary" data-autofocus onclick={() => void check()}>
        Check now
      </Button>
    {:else if link.token}
      <h1 id="runtime-link-title">This session has ended.</h1>
      <p id="runtime-link-text">
        rs-termix was restarted, and each start makes a new private link. Open
        the new link from its terminal.
      </p>
    {:else}
      <h1 id="runtime-link-title">
        Open the private link that rs-termix printed when it started.
      </h1>
    {/if}
  </dialog>
{/if}

<style>
  dialog.runtime-link[open] {
    display: flex;
    flex-direction: column;
    align-items: center;
    justify-content: center;
    gap: var(--s-5);
    width: 100%;
    height: 100%;
    max-width: none;
    max-height: none;
    margin: 0;
    padding: var(--s-6);
    border: 0;
    background: var(--c-bg);
    color: var(--c-text);
    text-align: center;
  }
  h1,
  p {
    max-width: 30rem;
    overflow-wrap: anywhere;
  }
</style>
