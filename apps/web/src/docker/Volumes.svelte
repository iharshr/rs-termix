<script lang="ts">
  import Button from '../lib/Button.svelte';
  import Checkbox from '../lib/Checkbox.svelte';
  import { dateTime, plain } from '../lib/format';
  import type { Volume } from './api';
  import Destinations from './Destinations.svelte';
  import ObjectList from './ObjectList.svelte';
  import type { DockerPage } from './page.svelte';

  let { page, ssh }: { page: DockerPage; ssh: boolean } = $props();

  // The details can be missing; the older rows then name the volumes.
  const all = $derived.by((): Volume[] => {
    const reply = page.data.volumes;
    return reply?.volumes?.length
      ? reply.volumes
      : (reply?.rows ?? []).map((r) => ({ name: r.name, driver: r.image }));
  });
  const shown = $derived.by(() => {
    const text = (page.filters.volumes ?? '').trim().toLowerCase();
    return all.filter((v) => v.name.toLowerCase().includes(text));
  });
  const created = (text?: string) => {
    const time = text ? Date.parse(text) : NaN;
    return Number.isNaN(time) ? '' : ` · ${dateTime(time)}`;
  };
  const podman = $derived(
    page.engine?.flavor === 'podman' ? 'Not available with Podman' : undefined,
  );
  const nowhere = $derived(
    !page.local && !page.remote ? 'Choose a backup destination.' : undefined,
  );
</script>

<p class="note">
  Stop writers before backup for consistency. Live archives may be inconsistent;
  databases need application-aware backups.
</p>
<Destinations {page} {ssh} />
<ObjectList
  {page}
  tab="volumes"
  label="volumes"
  items={shown}
  all={all.length}
  matched={shown.length}
  key={(v: Volume) => v.name}
  text={(v: Volume) => v.name}
  empty="No named volumes yet. Compose projects and containers create them."
>
  {#snippet tools()}
    <Checkbox label="Allow live volume backup" bind:checked={page.live} />
  {/snippet}
  {#snippet row(v: Volume)}
    {const busy = $derived(page.busy(`v:${v.name}`))}
    {const name = $derived(plain(v.name, 255))}
    <article class="row">
      <span class="what">
        <strong>{name}</strong>
        <small>{plain(v.driver, 64)}{created(v.created)}</small>
      </span>
      <span class="actions">
        <Button
          size="sm"
          {busy}
          disabled={!!(podman || nowhere) || undefined}
          reason={podman ?? nowhere}
          onclick={() =>
            void page.ask(
              {
                action: 'volumebackup',
                name: v.name,
                local: page.local,
                remote: page.remote,
                live: page.live,
              },
              [`v:${v.name}`],
              name,
            )}
        >
          Back up volume
        </Button>
        <Button
          size="sm"
          variant="ghost"
          disabled={busy || undefined}
          onclick={() =>
            void page.ask(
              { action: 'remove', kind: 'volume', ids: [v.name] },
              [`v:${v.name}`],
              v.name,
            )}
        >
          Remove…
        </Button>
      </span>
    </article>
  {/snippet}
</ObjectList>

<style>
  .note {
    margin: 0;
    color: var(--c-text-2);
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
