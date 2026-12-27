<script lang="ts">
  import { untrack } from 'svelte';
  import { ChevronDown, RotateCw } from '@lucide/svelte';
  import Badge from './lib/Badge.svelte';
  import Banner from './lib/Banner.svelte';
  import Button from './lib/Button.svelte';
  import EmptyState from './lib/EmptyState.svelte';
  import Field from './lib/Field.svelte';
  import Menu from './lib/Menu.svelte';
  import Select from './lib/Select.svelte';
  import Tabs from './lib/Tabs.svelte';
  import { plain } from './lib/format';
  import { toast } from './lib/toast.svelte';
  import SshActions from './SshActions.svelte';
  import type { Api } from './transport';
  import type { Host } from './types';
  import type { Found, Tab } from './docker/api';
  import Backups from './docker/Backups.svelte';
  import Cleanup from './docker/Cleanup.svelte';
  import Compose from './docker/Compose.svelte';
  import Confirm from './docker/Confirm.svelte';
  import Containers from './docker/Containers.svelte';
  import Detail from './docker/Detail.svelte';
  import Images from './docker/Images.svelte';
  import Networks from './docker/Networks.svelte';
  import {
    DockerPage,
    offline,
    type Failure,
    type ShellHooks,
  } from './docker/page.svelte';
  import Volumes from './docker/Volumes.svelte';

  let {
    reconnects = 0,
    hosts,
    api,
    startingHost,
    visible,
    onprepare,
    onjob = () => {},
    onshell,
    openShells,
    onshowshell,
    onterminal,
  }: {
    /** The runtime was gone and is back: what is listed is read again. */
    reconnects?: number;
    hosts: Host[];
    api: Api;
    /** Where the Dashboard asked to look. */
    startingHost?: Host;
    visible: boolean;
    onprepare: (draft: string) => void;
    /** Says what runs, for the status bar. */
    onjob?: (text: string | null) => void;
    /** Opens a container shell as a workspace tab. Without it there are none. */
    onshell?: ShellHooks['onshell'];
    /** The shell tabs that are open, and how to show one. */
    openShells?: ReturnType<ShellHooks['list']>;
    onshowshell?: (id: string) => void;
    /** Opens a terminal on a saved host. Without it none is offered. */
    onterminal?: (host?: Host) => void;
  } = $props();

  let hostId = $state(untrack(() => startingHost?.id ?? ''));
  $effect.pre(() => {
    const asked = startingHost;
    untrack(() => {
      if (asked && hosts.some((h) => h.id === asked.id)) hostId = asked.id;
    });
  });
  const host = $derived(hosts.find((h) => h.id === hostId));
  const page = untrack(
    () =>
      new DockerPage(
        api,
        () => ({ id: hostId, host }),
        (draft) => onprepare(draft),
        onshell && {
          onshell: (...shell) => onshell?.(...shell),
          list: () => openShells ?? [],
          show: (id) => onshowshell?.(id),
        },
      ),
  );
  // Compared as text: the list of hosts is read again now and then.
  const target = $derived(
    JSON.stringify([hostId, host?.address, host?.port, host?.username]),
  );
  $effect.pre(() => {
    const key = target;
    untrack(() => page.retarget(key));
  });

  let shownPage = $state(!document.hidden);
  $effect(() => {
    const update = () => (shownPage = !document.hidden);
    document.addEventListener('visibilitychange', update);
    return () => document.removeEventListener('visibilitychange', update);
  });
  const watching = $derived(visible && shownPage);
  $effect.pre(() => {
    page.watching = watching;
  });
  // One statistics stream, only while something on screen shows it.
  const wantsStats = $derived(
    watching &&
      !page.stats.error &&
      !page.failed.containers &&
      (page.detail?.tab === 'stats' ||
        (page.tab === 'containers' &&
          !!page.data.containers?.containers?.some(
            (c) => c.state === 'running',
          ))),
  );
  $effect(() => {
    void target;
    if (wantsStats) return untrack(() => page.stats.open());
  });

  // A tab loads when it is shown, and reads again when it is shown once more.
  // After a failure only the user asks again.
  $effect(() => {
    void target;
    const tab = page.tab;
    if (!watching) return;
    untrack(() => {
      if (!page.failed[tab]) void page.load(tab, true);
    });
  });
  let seenTarget = '';
  $effect(() => {
    const key = target;
    if (!watching || key === seenTarget) return;
    seenTarget = key;
    untrack(() => void page.findJobs());
  });
  $effect(() => {
    if (!watching) return;
    const timer = setInterval(() => {
      // Locked rows do not stop this: a job can run for many minutes.
      const quiet = !page.failed[page.tab] && !page.review && !page.asking;
      if (quiet) void page.load(page.tab, true);
    }, 10_000);
    return () => clearInterval(timer);
  });
  let seenReconnects = untrack(() => reconnects);
  $effect(() => {
    if (reconnects === seenReconnects) return;
    seenReconnects = reconnects;
    untrack(() => {
      page.failed = {};
      // A hidden page loads when it is shown.
      if (watching) {
        void page.load();
        void page.findJobs();
      }
    });
  });
  // A hidden panel still watches its job; a hidden window does not.
  $effect(() => {
    if (!shownPage || !page.jobs.length) return;
    const timer = setInterval(() => void page.poll(), 1500);
    return () => clearInterval(timer);
  });
  $effect(() => {
    const text = page.jobText;
    untrack(() => onjob(text));
  });
  // Closing the page stops the watching, not the job.
  $effect(() => () => onjob(null));

  const job = $derived(page.jobs[0]);
  const progress = $derived(job?.view?.progress);
  const failed = $derived(page.failed[page.tab]);
  const rows = $derived(page.data[page.tab]);
  /** Why there is no engine to talk to. */
  const causes: Record<string, { title: string; command?: string }> = {
    'not-installed': { title: 'Docker was not found' },
    'daemon-down': {
      title: 'Docker is not running',
      command: 'sudo systemctl start docker',
    },
    'permission-denied': {
      title: 'No permission to use Docker',
      command: 'dockerd-rootless-setuptool.sh install',
    },
    'unsupported-engine': { title: 'This engine cannot be used' },
  };
  const noEngine = $derived(
    failed?.code && !rows ? causes[failed.code] : undefined,
  );
  async function copy(command: string) {
    try {
      await navigator.clipboard.writeText(command);
      toast({ text: 'Command copied', tone: 'ok' });
    } catch {
      toast({ text: `Copy it yourself: ${command}`, tone: 'bad' });
    }
  }
  const use = (found: Found) => `Use ${plain(found.label, 80)}`;
  function retry() {
    page.notice = undefined;
    page.failed = { ...page.failed, [page.tab]: undefined };
    void page.load();
  }
  async function refresh() {
    page.notice = undefined;
    page.output = '';
    page.failed = {};
    page.stats.error = '';
    void page.findJobs();
    // The engine is asked after the list, so that sign-in asks only once.
    await page.load();
    if (!page.failed[page.tab]) await page.probe();
  }
  const counts = $derived({
    containers: page.data.containers?.containers?.length ?? 0,
    images: page.data.images?.images?.length ?? 0,
    volumes:
      page.data.volumes?.volumes?.length ?? page.data.volumes?.rows.length,
    networks: page.data.networks?.networks?.length ?? 0,
    compose:
      page.data.compose?.stacks?.length ?? page.data.compose?.rows.length,
    backups:
      page.data.backups?.backups?.length ?? page.data.backups?.rows.length,
  });
  const tabs = $derived(
    (
      [
        ['containers', 'Containers'],
        ['images', 'Images'],
        ['volumes', 'Volumes'],
        ['networks', 'Networks'],
        ['compose', 'Compose'],
        ['backups', 'Backups'],
      ] satisfies [Tab, string][]
    ).map(([id, label]) => ({
      id,
      label,
      count: page.data[id] ? counts[id] : undefined,
    })),
  );
</script>

{#snippet next(cause: Failure)}
  <SshActions
    code={cause.code}
    hostKey={cause.hostKey}
    onsignin={retry}
    onretry={retry}
  />
{/snippet}

<section class="docker-view">
  <header>
    <h1>Docker</h1>
    <div class="target">
      <Field label="Docker runtime" hideLabel>
        {#snippet children(control)}
          <Select
            {...control}
            size="sm"
            bind:value={hostId}
            options={[
              { value: '', label: 'This device' },
              ...hosts.map((h) => ({
                value: h.id,
                label: `${h.name} · ${h.username}@${h.address}`,
              })),
            ]}
          />
        {/snippet}
      </Field>
    </div>
    <Menu
      label="Docker engine"
      items={() =>
        page.engines.length
          ? page.engines.map((found) => ({
              label: plain(found.label, 80),
              run: () => void page.use(found),
            }))
          : [{ label: 'No other engine found', disabled: true, run() {} }]}
    >
      {#snippet trigger(props)}
        <Button size="sm" variant="ghost" icon={ChevronDown} {...props}>
          {page.engine
            ? `${plain(page.engine.label, 60)} ${plain(page.engine.version, 30)}`
            : 'Engine'}
        </Button>
      {/snippet}
    </Menu>
    {#if page.unencrypted}<Badge tone="warn">Unencrypted connection</Badge>{/if}
    <Button size="sm" icon={RotateCw} onclick={refresh}>Refresh</Button>
    <Button size="sm" onclick={() => (page.cleaning = true)}>Clean up…</Button>
    {#if job}
      <div class="job" role="group" aria-label="Running operation">
        <span role="status">
          {page.jobText}…
          {plain(progress?.line || progress?.phase || '', 120)}
        </span>
        {#if job.view?.stalled}
          <span>No progress for 5 minutes</span>
          <Button
            size="sm"
            onclick={() => void page.jobRequest('keepwaiting', job.id)}
          >
            Keep waiting
          </Button>
        {/if}
        <Button
          size="sm"
          onclick={() => void page.jobRequest('cancel', job.id)}
        >
          Cancel operation
        </Button>
      </div>
    {/if}
  </header>
  <p class="where">
    {host
      ? `Docker runs over SSH on ${host.address}.`
      : 'Docker runs on the computer running rs-termix, which may differ from this browser.'}
  </p>

  {#if page.notice}
    <Banner tone="bad" ondismiss={() => (page.notice = undefined)}>
      <span class="lines">{page.notice.message}</span>
      {@render next(page.notice!)}
      {#snippet actions()}
        {#each page.notice?.engines ?? [] as found}
          <Button size="sm" onclick={() => void page.use(found)}>
            {use(found)}
          </Button>
        {/each}
      {/snippet}
    </Banner>
  {/if}
  {#if failed && !noEngine}
    <Banner
      tone={offline(failed) && rows ? 'warn' : 'bad'}
      title={offline(failed) && rows ? 'Connection lost' : undefined}
    >
      <span class="lines">{failed.message}</span>
      {@render next(failed)}
      {#snippet actions()}
        <Button size="sm" onclick={retry}>
          {rows && offline(failed) ? 'Reconnect' : 'Retry'}
        </Button>
      {/snippet}
    </Banner>
  {/if}
  {#if page.partial}
    <Banner tone="warn" ondismiss={() => page.dismissPartial()}>
      A failed restore left the volume {plain(page.partial, 255)}.
      {#snippet actions()}
        <Button
          size="sm"
          onclick={() =>
            void page.ask({ action: 'partial', volume: page.partial })}
        >
          Remove partial volume…
        </Button>
      {/snippet}
    </Banner>
  {/if}
  {#if page.output}
    <Banner tone="info" ondismiss={() => (page.output = '')}>
      <span class="lines">{page.output}</span>
    </Banner>
  {/if}

  {#if noEngine && failed}
    <EmptyState title={noEngine.title}>
      <p class="lines">{failed.message}</p>
      {#snippet actions()}
        {#if failed.engines.length}
          <Button variant="primary" onclick={() => page.use(failed.engines[0])}>
            {use(failed.engines[0])}
          </Button>
        {:else if noEngine.command}
          <code>{noEngine.command}</code>
          <Button onclick={() => copy(noEngine.command!)}>Copy command</Button>
        {/if}
        <!-- To start the engine there. This device has its own terminals. -->
        {#if onterminal && host}
          <Button onclick={() => onterminal(host)}>Open terminal</Button>
        {/if}
        <Button onclick={retry}>Retry</Button>
      {/snippet}
    </EmptyState>
  {:else}
    <div class={['body', { open: page.detail }]}>
      <Tabs
        class="docker-tabs"
        label="Docker sections"
        {tabs}
        bind:active={() => page.tab, (tab) => (page.tab = tab as Tab)}
      >
        {#snippet panel(tab)}
          <div class="tab">
            <!-- Nothing typed or trusted goes over to another target. -->
            {#key target}
              {#if tab === 'containers'}
                <Containers {page} />
              {:else if tab === 'images'}
                <Images {page} ssh={!!host} />
              {:else if tab === 'volumes'}
                <Volumes {page} ssh={!!host} />
              {:else if tab === 'networks'}
                <Networks {page} />
              {:else if tab === 'compose'}
                <Compose {page} ssh={!!host} />
              {:else}
                <Backups {page} />
              {/if}
            {/key}
          </div>
        {/snippet}
      </Tabs>
      {#if page.detail}
        <Detail {page} />
      {/if}
    </div>
  {/if}
</section>

<Confirm {page} />
{#if page.cleaning}
  <Cleanup
    {page}
    server={host?.name ?? 'this device'}
    onclose={() => (page.cleaning = false)}
  />
{/if}

<style>
  .docker-view {
    display: flex;
    flex-direction: column;
    gap: var(--s-4);
    height: 100%;
    min-width: 0;
    padding: var(--inset);
    box-sizing: border-box;
    overflow: auto;
  }
  header {
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    gap: var(--s-4);
  }
  h1 {
    margin: 0;
    font: var(--fw-title) var(--fs-title) / var(--lh-title) var(--font-mono);
  }
  .target {
    flex: 0 1 20rem;
    min-width: 10rem;
  }
  .job {
    display: inline-flex;
    flex-wrap: wrap;
    align-items: center;
    gap: var(--s-3);
    min-width: 0;
    overflow-wrap: anywhere;
  }
  .where {
    margin: 0;
    color: var(--c-text-2);
  }
  .lines {
    white-space: pre-wrap;
    overflow-wrap: anywhere;
  }
  .body {
    display: flex;
    flex: 1 0 24rem;
    gap: var(--s-5);
    min-width: 0;
    min-height: 0;
  }
  .body :global(.docker-tabs) {
    flex: 1;
  }
  .body > :global(.detail) {
    flex: 0 1 44rem;
    width: 50%;
    padding-left: var(--s-4);
    border-left: var(--border-width) solid var(--c-line);
  }
  /* A narrow pane shows the container alone. */
  @container (max-width: 60rem) {
    .body.open :global(.docker-tabs) {
      display: none;
    }
    .body > :global(.detail) {
      flex: 1;
      width: auto;
      padding-left: 0;
      border-left: 0;
    }
  }
  .docker-view :global(.docker-tabs > .panel) {
    display: flex;
    flex-direction: column;
  }
  .docker-view :global(.docker-tabs > .panel[hidden]) {
    display: none;
  }
  .tab {
    display: flex;
    flex-direction: column;
    flex: 1;
    gap: var(--s-4);
    min-height: 0;
    padding-top: var(--s-4);
  }
</style>
