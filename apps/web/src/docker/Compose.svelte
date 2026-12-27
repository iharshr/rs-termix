<script lang="ts">
  import Button from '../lib/Button.svelte';
  import Checkbox from '../lib/Checkbox.svelte';
  import Dialog from '../lib/Dialog.svelte';
  import Field from '../lib/Field.svelte';
  import StatusDot from '../lib/StatusDot.svelte';
  import TextInput from '../lib/TextInput.svelte';
  import { plain } from '../lib/format';
  import type { Row, Stack, StackService } from './api';
  import Destinations from './Destinations.svelte';
  import ObjectList from './ObjectList.svelte';
  import { failure, type DockerPage } from './page.svelte';

  let { page, ssh }: { page: DockerPage; ssh: boolean } = $props();

  type Item =
    | { key: string; stack: Stack; loose?: undefined }
    | { key: string; stack?: undefined; loose: Row };
  const stacks = $derived(page.data.compose?.stacks ?? []);
  const rows = $derived(page.data.compose?.rows ?? []);
  // Nothing is hidden: a service that no project names keeps its own row.
  const items = $derived.by((): Item[] => {
    const grouped = new Set(
      stacks.flatMap((s) => s.services.flatMap((v) => v.containers)),
    );
    return [
      ...stacks.map((stack) => ({ key: `p:${stack.project}`, stack })),
      ...rows
        .filter((r) => !grouped.has(r.id))
        .map((loose) => ({ key: `s:${loose.id}`, loose })),
    ];
  });
  const words = (item: Item) =>
    item.stack
      ? [
          item.stack.project,
          ...item.stack.services.flatMap((s) => [s.name, s.image]),
        ]
      : [item.loose.name, item.loose.image];
  const shown = $derived.by(() => {
    const text = (page.filters.compose ?? '').trim().toLowerCase();
    return items.filter((item) =>
      words(item).some((w) => w.toLowerCase().includes(text)),
    );
  });
  /** The row of the reviewed update for a service, if it has one. */
  const older = (service: StackService) =>
    rows.find((r) => service.containers.includes(r.id));
  const reasons: Record<string, string> = {
    'one-off': 'A one-off container has no update.',
    'multi-file': 'Back up & update needs a single Compose file.',
    'file not found on this machine': 'Its Compose file was not found.',
    replicated: 'Back up & update handles one container per service.',
    'digest-pinned': 'The image is pinned to a digest.',
  };
  const standing = (running: number, total: number) =>
    !total
      ? 'Down'
      : running === total
        ? 'Running'
        : running
          ? `${running} of ${total} running`
          : 'Stopped';
  const dot = (running: number, total: number) =>
    running && running === total ? 'on' : running ? 'warn' : 'off';

  // Trust is for one service with its file; a refresh does not take it back.
  const trustKey = (row: Row) => JSON.stringify([row.id, row.file]);
  let trusted = $state<Record<string, boolean>>({});
  const nowhere = $derived(
    !page.local && !page.remote ? 'Choose a backup destination.' : undefined,
  );
  const podman = $derived(
    page.engine?.flavor === 'podman' ? 'Not available with Podman' : undefined,
  );
  function untrusted(row: Row) {
    if (podman) return podman;
    if (!trusted[trustKey(row)]) return 'Trust the Compose file first.';
    if (!row.file) return 'No single Compose file reported.';
  }

  const verb = (stack: Stack, verb: string) =>
    void page.act({ action: 'stack', verb, project: stack.project }, [
      `p:${stack.project}`,
    ]);
  const review = (stack: Stack, verb: string) =>
    void page.ask(
      { action: 'stack', verb, project: stack.project, volumes: false },
      [`p:${stack.project}`],
      plain(stack.project, 128),
    );
  const forget = (stack: Stack) =>
    void page.act({ action: 'stackforget', project: stack.project }, [
      `p:${stack.project}`,
    ]);

  let opening = $state(false),
    path = $state(''),
    reading = $state(false),
    wrong = $state('');
  async function openFile() {
    const file = path.trim();
    if (!file || reading) return;
    reading = true;
    wrong = '';
    try {
      const project = await page.openFile(file);
      if (!project) return;
      opening = false;
      path = '';
      // The same question as "Up…". Its keys count only after a pause.
      await page.ask(
        { action: 'stack', verb: 'up', project },
        [`p:${project}`],
        plain(project, 128),
        false,
        true,
      );
    } catch (error) {
      const failed = failure(error, 'Could not open the Compose file.');
      // Signing in and host keys are answered on the page.
      if (failed.code && /^(auth-|ssh-|host-key-)/.test(failed.code)) {
        opening = false;
        page.notice = failed;
      } else wrong = failed.message;
    } finally {
      reading = false;
    }
  }
</script>

<p class="note">
  Back up & update pulls the reviewed digest, recreates this service and checks
  Docker health. If verification fails, rs-termix attempts to restore the
  previous image. Volume data stays separate. Review only Compose files you
  trust. They can run code and mount host files.
</p>
<Destinations {page} {ssh} />

{#snippet older_actions(r: Row, name: string)}
  {const busy = $derived(page.busy(`s:${r.id}`))}
  <Checkbox
    label="I trust this exact Compose file for {name}"
    bind:checked={
      () => !!trusted[trustKey(r)], (on) => (trusted[trustKey(r)] = on)
    }
  />
  <span class="actions">
    <Button
      size="sm"
      variant="primary"
      {busy}
      disabled={!!(untrusted(r) || nowhere) || undefined}
      reason={untrusted(r) ?? nowhere}
      onclick={() =>
        void page.ask(
          {
            action: 'deploy',
            id: r.id,
            file: r.file,
            local: page.local,
            remote: page.remote,
          },
          [`s:${r.id}`],
          name,
        )}
    >
      Back up & update
    </Button>
    {#if r.recovery}
      <Button
        size="sm"
        disabled={!!(busy || untrusted(r)) || undefined}
        reason={untrusted(r)}
        onclick={() =>
          void page.ask(
            { action: 'rollback', id: r.id, file: r.file },
            [`s:${r.id}`],
            name,
          )}
      >
        Roll back
      </Button>
    {/if}
  </span>
{/snippet}

<ObjectList
  {page}
  tab="compose"
  label="Compose projects"
  items={shown}
  all={items.length}
  matched={shown.length}
  key={(item: Item) => item.key}
  text={(item: Item) => (item.stack ? item.stack.project : item.loose.name)}
  empty="No Compose projects yet. Open a Compose file, or start one from a terminal."
>
  {#snippet tools()}
    <Button
      size="sm"
      onclick={() => {
        wrong = '';
        opening = true;
      }}
    >
      Open Compose file…
    </Button>
  {/snippet}
  {#snippet row(item: Item)}
    {#if item.stack}
      {const stack = $derived(item.stack!)}
      {const project = $derived(plain(stack.project, 128))}
      {const busy = $derived(page.busy(`p:${stack.project}`))}
      {const ids = $derived(stack.services.flatMap((s) => s.containers))}
      <article class="card" aria-label="Project {project}">
        <header>
          <h2>{project}</h2>
          <StatusDot
            state={dot(stack.running, stack.total)}
            label={standing(stack.running, stack.total)}
          />
          <span class="actions">
            {#if stack.up}
              <Button
                size="sm"
                disabled={busy || undefined}
                onclick={() => review(stack, 'up')}
              >
                Up…
              </Button>
            {/if}
            {#if stack.total}
              {#if !stack.running}
                <Button size="sm" {busy} onclick={() => verb(stack, 'start')}>
                  Start
                </Button>
              {/if}
              <Button
                size="sm"
                disabled={busy || undefined}
                onclick={() => verb(stack, 'restart')}
              >
                Restart
              </Button>
              {#if stack.running}
                <Button size="sm" {busy} onclick={() => verb(stack, 'stop')}>
                  Stop
                </Button>
              {/if}
            {/if}
            {#if stack.up}
              <Button
                size="sm"
                disabled={busy || undefined}
                onclick={() => verb(stack, 'pull')}
              >
                Pull
              </Button>
            {/if}
            {#if stack.total}
              <Button
                size="sm"
                variant="ghost"
                onclick={() => page.openProject(project, ids)}
              >
                Logs
              </Button>
              <Button
                size="sm"
                variant="ghost"
                disabled={busy || undefined}
                onclick={() => review(stack, 'down')}
              >
                Down…
              </Button>
            {:else if stack.saved}
              <Button
                size="sm"
                variant="ghost"
                disabled={busy || undefined}
                onclick={() => forget(stack)}
              >
                Forget
              </Button>
            {/if}
          </span>
        </header>
        {#if stack.files.length}
          <small>
            {stack.files.map((file) => plain(file, 500)).join(', ')}
          </small>
        {/if}
        {#if !stack.up}
          <small>
            Its Compose files are not known or not found, so there is no Up.
          </small>
        {/if}
        {#if stack.services.length}
          <ul aria-label="Services of {project}">
            {#each stack.services as service (`${service.name} ${service.containers[0]}`)}
              {const name = $derived(plain(service.name, 128))}
              {const full = $derived(`${project} / ${name}`)}
              {const r = $derived(older(service))}
              <li>
                <span class="what">
                  <button
                    type="button"
                    class="open"
                    onclick={() =>
                      page.openService(service.containers[0], full)}
                  >
                    <strong>{name}</strong>
                  </button>
                  <small>
                    {plain(service.image, 200)} ·
                    {standing(service.running, service.containers.length)}
                  </small>
                  {#if r}<small>{plain(r.status, 120)}</small>{/if}
                  {#if service.reason}
                    <small>
                      {reasons[service.reason] ?? plain(service.reason, 120)}
                    </small>
                  {/if}
                </span>
                {#if r && !service.reason}
                  {@render older_actions(r, full)}
                {/if}
              </li>
            {/each}
          </ul>
        {/if}
      </article>
    {:else}
      {const r = $derived(item.loose!)}
      {const name = $derived(plain(r.name, 260))}
      <article class="row">
        <span class="what">
          <strong>{name}</strong>
          <small>{plain(r.image, 200)} · {plain(r.status, 120)}</small>
          <small>
            Compose file: {plain(
              r.file || 'No single Compose file reported',
              500,
            )}
          </small>
        </span>
        {@render older_actions(r, name)}
      </article>
    {/if}
  {/snippet}
</ObjectList>

<Dialog
  open={opening}
  title="Open Compose file"
  busy={reading}
  onclose={() => (opening = false)}
>
  <Field
    label="Path of the Compose file"
    hint={ssh
      ? 'An absolute path on the selected server'
      : 'An absolute path on the computer running rs-termix'}
    error={wrong || undefined}
  >
    {#snippet children(control)}
      <TextInput {...control} bind:value={path} onenter={openFile} />
    {/snippet}
  </Field>
  {#snippet footer()}
    <Button disabled={reading} onclick={() => (opening = false)}>Cancel</Button>
    <Button
      variant="primary"
      busy={reading}
      disabled={!path.trim() || undefined}
      onclick={openFile}
    >
      Open
    </Button>
  {/snippet}
</Dialog>

<style>
  .note {
    margin: 0;
    color: var(--c-text-2);
  }
  .card {
    margin: 0 0 var(--s-4);
    padding: var(--s-3) var(--s-4);
    border: var(--border-width) solid var(--c-line);
    border-radius: var(--r-2);
    overflow-wrap: anywhere;
  }
  header,
  li,
  .row {
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    gap: var(--s-2) var(--s-4);
  }
  h2 {
    margin: 0;
    min-width: 0;
    font: var(--fw-strong) var(--fs-strong) / var(--lh-strong) var(--font-mono);
  }
  ul {
    margin: 0;
    padding: 0;
    list-style: none;
  }
  li {
    padding: var(--s-3) 0 0;
  }
  .row {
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
  .open {
    display: block;
    margin: 0;
    padding: 0;
    border: 0;
    background: none;
    color: inherit;
    font: inherit;
    text-align: start;
    cursor: pointer;
  }
  .open:hover strong {
    text-decoration: underline;
  }
  .actions {
    display: inline-flex;
    flex-wrap: wrap;
    gap: var(--s-2);
  }
</style>
