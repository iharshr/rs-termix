<script lang="ts">
  import Badge from '../lib/Badge.svelte';
  import Button from '../lib/Button.svelte';
  import Field from '../lib/Field.svelte';
  import TextInput from '../lib/TextInput.svelte';
  import { bytes, date, plain } from '../lib/format';
  import type { Image } from './api';
  import Destinations from './Destinations.svelte';
  import ObjectList from './ObjectList.svelte';
  import type { DockerPage } from './page.svelte';

  let { page, ssh }: { page: DockerPage; ssh: boolean } = $props();

  let reference = $state('');
  const all = $derived(page.data.images?.images ?? []);
  const name = (i: Image) =>
    i.tags.length ? plain(i.tags.join(', '), 300) : i.id.slice(0, 19);
  const shown = $derived.by(() => {
    const text = (page.filters.images ?? '').trim().toLowerCase();
    return all.filter((i) => name(i).toLowerCase().includes(text));
  });
  const podman = $derived(
    page.engine?.flavor === 'podman' ? 'Not available with Podman' : undefined,
  );
  const nowhere = $derived(
    !page.local && !page.remote ? 'Choose a backup destination.' : undefined,
  );
  // One tag with a name after the last slash, which a pull can follow.
  const tagged = (i: Image) =>
    i.tags.find(
      (tag) =>
        !tag.includes('@') && tag.lastIndexOf(':') > tag.lastIndexOf('/'),
    );
  function pull() {
    if (reference.trim())
      void page.act({ action: 'pull', image: reference.trim() }, ['pull']);
  }
</script>

<div class="pull">
  <div class="reference">
    <Field
      label="Image reference"
      hint="Pull downloads an image. It does not deploy or create a container."
    >
      {#snippet children(control)}
        <TextInput
          {...control}
          bind:value={reference}
          placeholder="nginx:stable"
          onenter={pull}
        />
      {/snippet}
    </Field>
  </div>
  <Button
    variant="primary"
    busy={page.busy('pull')}
    disabled={!reference.trim() || undefined}
    onclick={pull}
  >
    Pull image
  </Button>
</div>
<Destinations {page} {ssh} />
<ObjectList
  {page}
  tab="images"
  label="images"
  items={shown}
  all={all.length}
  matched={shown.length}
  key={(i: Image) => i.id}
  text={name}
  empty="No images yet. Pull one above."
>
  {#snippet row(i: Image)}
    {const busy = $derived(page.busy(`i:${i.id}`))}
    <article class="row">
      <span class="what">
        <strong>{name(i)}</strong>
        <small>
          {i.id.slice(7, 19)}
          {#if i.size !== undefined}· {bytes(i.size)}{/if}
          {#if i.created}· {date(i.created * 1000)}{/if}
        </small>
      </span>
      {#if i.recovery}<Badge tone="info">Kept for rollback</Badge>{/if}
      {#if i.dangling}<Badge>No tag</Badge>{/if}
      <span class="actions">
        <Button
          size="sm"
          {busy}
          disabled={!!(podman || nowhere) || undefined}
          reason={podman ?? nowhere}
          onclick={() =>
            void page.ask(
              {
                action: 'backup',
                id: i.id,
                local: page.local,
                remote: page.remote,
              },
              [`i:${i.id}`],
              name(i),
            )}
        >
          Back up image
        </Button>
        {#if tagged(i)}
          <Button
            size="sm"
            disabled={!!(busy || podman || nowhere) || undefined}
            reason={podman ?? nowhere}
            onclick={() =>
              void page.ask(
                {
                  action: 'update',
                  id: i.id,
                  image: tagged(i),
                  local: page.local,
                  remote: page.remote,
                },
                [`i:${i.id}`],
                name(i),
              )}
          >
            Back up & pull
          </Button>
        {/if}
        <Button
          size="sm"
          variant="ghost"
          disabled={busy || undefined}
          onclick={() =>
            void page.ask(
              { action: 'remove', kind: 'image', ids: [i.id] },
              [`i:${i.id}`],
              name(i),
            )}
        >
          Remove…
        </Button>
      </span>
    </article>
  {/snippet}
</ObjectList>

<style>
  .pull {
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    gap: var(--s-4);
  }
  .reference {
    flex: 1 1 16rem;
    max-width: 30rem;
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
  .actions {
    display: inline-flex;
    flex-wrap: wrap;
    gap: var(--s-2);
  }
</style>
