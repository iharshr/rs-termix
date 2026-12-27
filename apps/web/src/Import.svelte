<script lang="ts" module>
  // The import flow. The preview outlives the panel until it is cleared, so
  // closing and Escape call clearImport.
  import Panel from './shell/Panel.svelte';
  import { toast } from './lib/toast.svelte';
  import { record } from './state/hosts.svelte';
  import { request } from './state/link.svelte';
  import { load } from './state/load';
  import { close } from './state/tabs.svelte';
  import { message } from './state/types';
  import { ui } from './state/ui.svelte';
  import type { NewHost } from './types';

  type Preview = {
    hosts: NewHost[];
    skipped: number;
    warnings: string[];
    applied: boolean;
    keys_new?: number;
    keys_matching?: number;
    keys_unavailable?: number;
    keys_existing?: number;
  };

  let includeKeys = $state(false);
  let importBody = '',
    importGeneration = 0,
    importBusy = $state(false),
    preview = $state<Preview | null>(null),
    importError = $state('');

  export function clearImport() {
    importGeneration++;
    importBody = '';
    preview = null;
    importError = '';
  }
  async function readImport(file?: File) {
    if (importBusy) return;
    clearImport();
    if (!file) return;
    if (file.size > 16 * 1024 * 1024) {
      importError = 'Choose a JSON export no larger than 16 MiB.';
      return;
    }
    const generation = importGeneration;
    importBusy = true;
    try {
      const body = await file.text();
      const result = await request<Preview>(
        `/api/import/termix?apply=false&include_keys=${includeKeys}`,
        {
          method: 'POST',
          body,
        },
      );
      if (generation === importGeneration) {
        importBody = body;
        preview = result;
      }
    } catch (e) {
      if (generation === importGeneration) importError = message(e);
    } finally {
      importBusy = false;
    }
  }
  async function applyImport() {
    const body = importBody;
    clearImport();
    importBusy = true;
    try {
      const result = await request<Preview>(
        `/api/import/termix?apply=true&include_keys=${includeKeys}`,
        {
          method: 'POST',
          body,
        },
      );
      if (!result.applied)
        throw new Error(
          'Import was not applied. Select your export to review it again.',
        );
      await load();
      record('Termix import', `${result.hosts.length} profiles imported`);
      toast({
        text: includeKeys
          ? `Imported ${result.hosts.length} profiles · Attached ${(result.keys_new ?? 0) + (result.keys_matching ?? 0)} SSH keys · ${result.keys_unavailable ?? 0} unavailable`
          : `Imported ${result.hosts.length} profiles.`,
        tone: 'ok',
        key: 'import',
      });
      close('import');
    } catch (e) {
      importError = message(e);
    } finally {
      importBusy = false;
    }
  }
</script>

<script lang="ts">
  import { Upload } from '@lucide/svelte';
  import { Banner, Button, Checkbox, Spinner, VirtualList } from './lib';
  import { workspace } from './state/tabs.svelte';

  let dragging = $state(false);
  const rows = $derived(
    preview?.hosts.map((host, id) => ({ id: String(id), host })) ?? [],
  );

  // A file dropped anywhere on the page is the export, margins included. The
  // browser must never open it instead.
  function dropTarget(element: HTMLElement) {
    const page = element.closest<HTMLElement>('.workspace-panel') ?? element;
    const over = (event: DragEvent) => {
      if (!event.dataTransfer?.types.includes('Files')) return;
      event.preventDefault();
      dragging = true;
    };
    const leave = (event: DragEvent) => {
      if (!page.contains(event.relatedTarget as Node | null)) dragging = false;
    };
    const drop = (event: DragEvent) => {
      if (!event.dataTransfer?.types.includes('Files')) return;
      event.preventDefault();
      dragging = false;
      void readImport(event.dataTransfer.files[0]);
    };
    page.addEventListener('dragover', over);
    page.addEventListener('dragleave', leave);
    page.addEventListener('drop', drop);
    return () => {
      page.removeEventListener('dragover', over);
      page.removeEventListener('dragleave', leave);
      page.removeEventListener('drop', drop);
    };
  }
</script>

<Panel id="import" label="Import" flow>
  <div class="import" {@attach dropTarget}>
    <header>
      <h1>Import from Termix</h1>
      <p class="muted">Review profiles before adding them to this workspace.</p>
    </header>
    <p class="muted">
      Use host JSON or a plaintext Termix user export up to 16 MiB. Passwords
      and unsupported fields are excluded. If a key is omitted, open Edit Host
      to attach it before connecting.
    </p>
    <Checkbox
      label="Include supported SSH private keys from this export (stored locally)"
      hint="For already imported hosts, this can attach a missing key to an identical endpoint. Existing keys stay unchanged. Select your export again after changing this option."
      bind:checked={includeKeys}
      disabled={importBusy}
      onchange={() => clearImport()}
    />
    <label class={['drop', { dragging }]}>
      <Upload aria-hidden="true" />
      <strong>Drop a JSON export anywhere on this page</strong>
      <span>or browse files</span>
      <input
        type="file"
        accept=".json,application/json"
        aria-label="Choose Termix JSON export"
        disabled={importBusy}
        onchange={(e) => readImport(e.currentTarget.files?.[0])}
      />
    </label>
    {#if importBusy}<p class="loading" role="status">
        <Spinner />Processing export…
      </p>{/if}
    {#if importError}<Banner tone="bad">{importError}</Banner>{/if}
    {#if preview}
      <div class="summary">
        <h2>
          {preview.hosts.length}
          {preview.hosts.length === 1 ? 'profile' : 'profiles'} ready
        </h2>
        <span class="muted">{preview.skipped} skipped</span>
      </div>
      {#if includeKeys}<p class="muted">
          {preview.keys_new ?? 0} keys for new hosts · {preview.keys_matching ??
            0} missing keys for existing hosts · {preview.keys_unavailable ?? 0}
          unavailable · {preview.keys_existing ?? 0} already attached
        </p>{/if}
      {#each preview.warnings as warning}<Banner tone="warn">
          {warning}
        </Banner>{/each}
      {#if rows.length}
        <div class="list" style:--rows={rows.length}>
          <VirtualList
            items={rows}
            key={(row) => row.id}
            height={52}
            label="Profiles to import"
            as="list"
          >
            {#snippet row({ host })}
              <div class="profile-row">
                <strong title={host.name}>{host.name}</strong>
                <span
                  class="muted"
                  title={`${host.username}@${host.address}:${host.port}`}
                >
                  {host.username}@{host.address}:{host.port}
                </span>
              </div>
            {/snippet}
          </VirtualList>
        </div>
      {/if}
      <div class="actions">
        <Button
          variant="primary"
          disabled={importBusy ||
            (!preview.hosts.length && !(includeKeys && preview.keys_matching))}
          onclick={applyImport}
        >
          {#if !preview.hosts.length && preview.keys_matching}
            Attach missing SSH keys
          {:else}
            Import {preview.hosts.length}
            {preview.hosts.length === 1 ? 'profile' : 'profiles'}
          {/if}
        </Button>
        <Button onclick={clearImport}>Cancel preview</Button>
      </div>
    {/if}
  </div>
</Panel>

<style>
  .import {
    display: flex;
    flex-direction: column;
    gap: var(--s-5);
    max-width: 44rem;
    min-height: 100%;
    color: var(--c-text);
    font: var(--fw-body) var(--fs-body) / var(--lh-body) var(--font-mono);
  }
  h1,
  h2,
  p {
    margin: 0;
    overflow-wrap: anywhere;
  }
  h1 {
    font: var(--fw-title) var(--fs-title) / var(--lh-title) var(--font-mono);
  }
  h2 {
    font: var(--fw-strong) var(--fs-strong) / var(--lh-strong) var(--font-mono);
  }
  .muted {
    color: var(--c-text-2);
    font: var(--fw-caption) var(--fs-caption) / var(--lh-caption)
      var(--font-prose);
  }
  .drop {
    position: relative;
    display: flex;
    flex-direction: column;
    align-items: center;
    gap: var(--s-3);
    margin: 0;
    padding: var(--s-7) var(--s-5);
    border: var(--border-width) dashed var(--c-control);
    border-radius: var(--r-3);
    background: var(--c-panel);
    color: var(--c-text);
    font: inherit;
    text-align: center;
    cursor: pointer;
  }
  .drop:hover,
  .drop.dragging {
    border-color: var(--c-accent);
    background: var(--c-selected);
  }
  .drop:focus-within {
    outline: var(--ring-width) solid var(--c-ring);
    outline-offset: var(--ring-offset);
  }
  .drop :global(svg) {
    width: var(--icon-lg);
    height: var(--icon-lg);
    color: var(--c-accent-text);
  }
  .drop span {
    color: var(--c-text-2);
  }
  .drop input {
    position: absolute;
    inset: 0;
    width: 100%;
    height: 100%;
    opacity: 0;
    cursor: pointer;
  }
  .loading,
  .summary,
  .actions {
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    gap: var(--s-4);
  }
  .summary {
    justify-content: space-between;
  }
  /* The list scrolls itself, so it needs a height. */
  .list {
    flex: none;
    height: min(calc(var(--rows) * 3.25rem + 2px), 40dvh);
    border: var(--border-width) solid var(--c-line);
    border-radius: var(--r-2);
  }
  .profile-row {
    display: flex;
    flex-direction: column;
    justify-content: center;
    box-sizing: border-box;
    height: 100%;
    min-width: 0;
    padding: 0 var(--s-5);
    border-bottom: var(--border-width) solid var(--c-line);
  }
  .profile-row > * {
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }
</style>
