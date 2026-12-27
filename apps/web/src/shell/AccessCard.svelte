<script lang="ts">
  import { Copy } from '@lucide/svelte';
  import Button from '../lib/Button.svelte';
  import { access, copyCommand } from '../state/access.svelte';
  import { link } from '../state/link.svelte';

  let { title, reason, flag }: { title: string; reason: string; flag: string } =
    $props();
</script>

<section class="flow-card access-card">
  <h1>{title}</h1>
  <p>{reason}</p>
  {#if link.runtime?.command}
    <p>
      To turn it on, stop rs-termix and start it again {link.runtime
        .commandShell
        ? `in ${link.runtime.commandShell} `
        : ''}with:
    </p>
    <pre><code>{link.runtime.command} {flag}</code></pre>
    <Button
      icon={Copy}
      onclick={() => copyCommand(`${link.runtime?.command} ${flag}`)}
    >
      {access.copied === `${link.runtime.command} ${flag}` ? 'Copied' : 'Copy'}
    </Button>
    {#if access.copyFailed}<p role="alert">
        Select the command and copy it.
      </p>{/if}
  {:else}
    <p>
      To turn it on, add <code>{flag}</code> to the command that starts rs-termix.
    </p>
  {/if}
</section>
