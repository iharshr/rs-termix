<script lang="ts">
  import Badge from '../lib/Badge.svelte';
  import Button from '../lib/Button.svelte';
  import Checkbox from '../lib/Checkbox.svelte';
  import Dialog from '../lib/Dialog.svelte';
  import Field from '../lib/Field.svelte';
  import Select from '../lib/Select.svelte';
  import TextInput from '../lib/TextInput.svelte';
  import { plain } from '../lib/format';
  import { count, validName, type Network } from './api';
  import ObjectList from './ObjectList.svelte';
  import type { DockerPage } from './page.svelte';

  let { page }: { page: DockerPage } = $props();

  const all = $derived(page.data.networks?.networks ?? []);
  const shown = $derived.by(() => {
    const text = (page.filters.networks ?? '').trim().toLowerCase();
    return all.filter((n) => n.name.toLowerCase().includes(text));
  });
  const drivers = $derived(page.data.networks?.drivers ?? []);

  let creating = $state(false),
    name = $state(''),
    driver = $state('bridge'),
    subnet = $state(''),
    internal = $state(false);
  function open() {
    name = subnet = '';
    driver = 'bridge';
    internal = false;
    creating = true;
  }
  function create() {
    if (!validName(name)) return;
    creating = false;
    void page.act(
      {
        action: 'networkcreate',
        name,
        driver,
        ...(subnet.trim() ? { subnet: subnet.trim() } : {}),
        internal,
      },
      ['network'],
    );
  }
</script>

<ObjectList
  {page}
  tab="networks"
  label="networks"
  items={shown}
  all={all.length}
  matched={shown.length}
  key={(n: Network) => n.id}
  text={(n: Network) => n.name}
  empty="No networks listed."
>
  {#snippet tools()}
    <Button size="sm" busy={page.busy('network')} onclick={open}>
      New network…
    </Button>
  {/snippet}
  {#snippet row(n: Network)}
    {const label = $derived(plain(n.name, 128))}
    <article class="row">
      <span class="what">
        <strong>{label}</strong>
        <small>
          {plain(n.driver, 64)}
          {#if n.subnets.length}· {plain(n.subnets.join(', '), 200)}{/if}
          · {count(n.containers.length, 'container')}
          {#if n.containers.length}({plain(n.containers.join(', '), 300)}){/if}
        </small>
      </span>
      {#if n.internal}<Badge>Internal</Badge>{/if}
      <Button
        size="sm"
        variant="ghost"
        disabled={n.builtin || page.busy(`n:${n.id}`) || undefined}
        reason={n.builtin ? 'Built into the engine.' : undefined}
        onclick={() =>
          void page.ask(
            { action: 'remove', kind: 'network', ids: [n.id] },
            [`n:${n.id}`],
            label,
          )}
      >
        Remove…
      </Button>
    </article>
  {/snippet}
</ObjectList>

<Dialog open={creating} title="New network" onclose={() => (creating = false)}>
  <div class="form">
    <Field label="Network name">
      {#snippet children(control)}
        <TextInput {...control} bind:value={name} onenter={create} />
      {/snippet}
    </Field>
    <Field label="Driver">
      {#snippet children(control)}
        <Select
          {...control}
          bind:value={driver}
          options={(drivers.length ? drivers : ['bridge']).map((d) => ({
            value: d,
            label: plain(d, 64),
          }))}
        />
      {/snippet}
    </Field>
    <Field label="Subnet" optional hint="For example 10.20.0.0/24">
      {#snippet children(control)}
        <TextInput {...control} bind:value={subnet} onenter={create} />
      {/snippet}
    </Field>
    <Checkbox label="Internal, with no way out" bind:checked={internal} />
  </div>
  {#snippet footer()}
    <Button onclick={() => (creating = false)}>Cancel</Button>
    <Button
      variant="primary"
      disabled={!validName(name) || undefined}
      onclick={create}
    >
      Create network
    </Button>
  {/snippet}
</Dialog>

<style>
  .form {
    display: flex;
    flex-direction: column;
    gap: var(--s-5);
  }
  .row {
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    gap: var(--s-2) var(--s-4);
    padding: var(--s-3) var(--s-2);
    border-bottom: var(--border-width) solid var(--c-line);
  }
  .what {
    flex: 1 1 14rem;
    min-width: 0;
    overflow-wrap: anywhere;
  }
  strong,
  small {
    display: block;
  }
  small {
    color: var(--c-text-2);
  }
</style>
