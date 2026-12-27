<script lang="ts">
  import Checkbox from '../lib/Checkbox.svelte';
  import type { DockerPage } from './page.svelte';

  let { page, ssh }: { page: DockerPage; ssh: boolean } = $props();
</script>

<fieldset>
  <legend>Save backups to</legend>
  <Checkbox label="The computer running rs-termix" bind:checked={page.local} />
  {#if ssh}
    <Checkbox label="Selected SSH server" bind:checked={page.remote} />
  {/if}
</fieldset>

<style>
  fieldset {
    display: flex;
    flex-wrap: wrap;
    gap: var(--s-2) var(--s-6);
    margin: 0;
    padding: var(--s-2) var(--s-5);
    border: var(--border-width) solid var(--c-line);
    border-radius: var(--r-2);
  }
</style>
