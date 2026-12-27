<svelte:options runes />

<script lang="ts">
  import { Bot, Maximize2, Minimize2, X } from '@lucide/svelte';
  import Assistant from '../Assistant.svelte';
  import { api, link } from '../state/link.svelte';
  import { ui } from '../state/ui.svelte';
</script>

<aside
  class={['assistant-drawer', { hidden: !ui.assistantOpen }]}
  aria-label="Assistant"
>
  <header>
    <strong><Bot /> Assistant</strong><button
      class="icon-button assistant-size"
      aria-label={ui.assistantWide ? 'Shrink assistant' : 'Expand assistant'}
      onclick={() => (ui.assistantWide = !ui.assistantWide)}
    >
      {#if ui.assistantWide}<Minimize2 />{:else}<Maximize2 />{/if}
    </button><button
      class="icon-button"
      aria-label="Close assistant"
      onclick={() => (ui.assistantOpen = false)}
    >
      <X />
    </button>
  </header>
  <Assistant runtime={link.runtime} {api} bind:prompt={ui.prompt} />
</aside>
