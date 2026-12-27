<script lang="ts">
  import Button from '../lib/Button.svelte';
  import Dialog from '../lib/Dialog.svelte';
  import Field from '../lib/Field.svelte';
  import TextInput from '../lib/TextInput.svelte';
  import { bytes, dateTime, plain } from '../lib/format';
  import { validName, type Backup } from './api';
  import ObjectList from './ObjectList.svelte';
  import { failure, type DockerPage } from './page.svelte';

  let { page }: { page: DockerPage } = $props();

  // Newest first, as the runtime sends them.
  const all = $derived(page.data.backups?.backups ?? []);
  const subject = (b: Backup) =>
    plain(
      b.tag ||
        (b.kind === 'image'
          ? b.subject.replace(/^sha256:/, '').slice(0, 12)
          : b.subject),
      300,
    );
  const shown = $derived.by(() => {
    const text = (page.filters.backups ?? '').trim().toLowerCase();
    return all.filter((b) =>
      `${b.tag ?? ''} ${b.subject} ${b.file}`.toLowerCase().includes(text),
    );
  });
  const key = (b: Backup) => `b:${b.remote}:${b.file}`;
  const podman = $derived(
    page.engine?.flavor === 'podman' ? 'Not available with Podman' : undefined,
  );

  async function download(file: string) {
    page.notice = undefined;
    try {
      await page.api.download('/api/docker/download', {
        method: 'POST',
        body: JSON.stringify({ file, link: true }),
      });
    } catch (e) {
      if (!(e instanceof DOMException && e.name === 'AbortError'))
        page.notice = failure(e, 'Download failed.');
    }
  }

  let restoring = $state.raw<Backup>();
  let volume = $state('');
  function restoreVolume() {
    const b = restoring;
    if (!b || !validName(volume)) return;
    restoring = undefined;
    void page.ask(
      {
        action: 'volumerestore',
        file: b.file,
        remote: b.remote,
        name: volume,
      },
      [key(b)],
      volume,
      false,
      true,
    );
  }
</script>

<p class="note">
  Restore image loads an image into the selected Docker runtime without
  recreating containers. Volume restore extracts into a new named volume; it
  never overwrites an existing volume. Load only trusted archives.
</p>
<ObjectList
  {page}
  tab="backups"
  label="backups"
  items={shown}
  all={all.length}
  matched={shown.length}
  {key}
  text={subject}
  empty="No saved archives. Back up an image or a volume to make one."
>
  {#snippet tools()}
    <Button size="sm" variant="ghost" onclick={() => (page.tab = 'images')}>
      Back up an image
    </Button>
    <Button size="sm" variant="ghost" onclick={() => (page.tab = 'volumes')}>
      Back up a volume
    </Button>
  {/snippet}
  {#snippet row(b: Backup)}
    {const busy = $derived(page.busy(key(b)))}
    <article class="row">
      <span class="what">
        <strong>{subject(b)}</strong>
        <small>
          {b.kind === 'volume' ? 'Volume' : 'Image'} archive ·
          {b.remote ? 'Selected SSH server' : 'The computer running rs-termix'} ·
          {b.created ? dateTime(b.created * 1000) : 'Unknown date'} ·
          {bytes(b.size)}
        </small>
        <small>{plain(b.file, 300)}</small>
      </span>
      <span class="actions">
        {#if !b.remote}
          <Button size="sm" onclick={() => download(b.file)}>
            Download archive
          </Button>
        {/if}
        <Button
          size="sm"
          {busy}
          disabled={!!podman || undefined}
          reason={podman}
          onclick={() => {
            if (b.kind === 'volume') {
              volume = '';
              restoring = b;
            } else
              void page.ask(
                { action: 'restore', file: b.file, remote: b.remote },
                [key(b)],
              );
          }}
        >
          {b.kind === 'volume' ? 'Restore to new volume…' : 'Restore image'}
        </Button>
        <Button
          size="sm"
          variant="ghost"
          disabled={busy || undefined}
          onclick={() =>
            void page.ask(
              { action: 'backupdelete', file: b.file, remote: b.remote },
              [key(b)],
            )}
        >
          Delete…
        </Button>
      </span>
    </article>
  {/snippet}
</ObjectList>

<Dialog
  open={!!restoring}
  title="Restore {restoring ? subject(restoring) : ''} to a new volume"
  onclose={() => (restoring = undefined)}
>
  <Field
    label="New volume name"
    error={volume && !validName(volume)
      ? 'Use letters, digits, ".", "_" and "-".'
      : undefined}
  >
    {#snippet children(control)}
      <TextInput {...control} bind:value={volume} onenter={restoreVolume} />
    {/snippet}
  </Field>
  {#snippet footer()}
    <Button onclick={() => (restoring = undefined)}>Cancel</Button>
    <Button
      variant="primary"
      disabled={!validName(volume) || undefined}
      onclick={restoreVolume}
    >
      Review restore
    </Button>
  {/snippet}
</Dialog>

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
