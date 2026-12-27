<script lang="ts">
  import Button from '../lib/Button.svelte';
  import Field from '../lib/Field.svelte';
  import TextInput from '../lib/TextInput.svelte';
  import type { DockerPage } from './page.svelte';

  let { page, id }: { page: DockerPage; id: string } = $props();

  let user = $state(''),
    program = $state('');
  const open = $derived(page.shellsOf(id));
  const running = $derived(page.runs(id));
  const start = () => {
    if (running) void page.shell(id, { user, program });
  };
</script>

{#if open.length}
  <ul aria-label="Open shells">
    {#each open as shell (shell.id)}
      <li>
        <Button
          size="sm"
          variant="ghost"
          onclick={() => page.showShell(shell.id)}
        >
          {shell.title}
        </Button>
      </li>
    {/each}
  </ul>
{/if}
<div class="form">
  <Field label="User" hint="Empty for the image’s own user">
    {#snippet children(control)}
      <TextInput {...control} bind:value={user} onenter={start} />
    {/snippet}
  </Field>
  <Field label="Program" hint="Empty for bash or sh">
    {#snippet children(control)}
      <TextInput {...control} bind:value={program} onenter={start} />
    {/snippet}
  </Field>
  <Button
    variant="primary"
    disabled={!running || undefined}
    reason={running ? undefined : 'The container is not running.'}
    busy={page.busy(`x:${id}`)}
    onclick={start}
  >
    New shell
  </Button>
</div>

<style>
  ul {
    margin: 0;
    padding: 0;
    list-style: none;
  }
  .form {
    display: flex;
    flex-direction: column;
    align-items: flex-start;
    gap: var(--s-4);
    max-width: 24rem;
  }
</style>
