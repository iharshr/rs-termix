<svelte:options runes />

<script lang="ts">
  import { Terminal as TerminalIcon } from '@lucide/svelte';
  import Dashboard from '../Dashboard.svelte';
  import Files from '../Files.svelte';
  import Import from '../Import.svelte';
  import { Button, EmptyState } from '../lib';
  import Manage from '../Manage.svelte';
  import Scripts from '../Scripts.svelte';
  import Terminal from '../Terminal.svelte';
  import { account, accountRequest, chooseMode } from '../state/account.svelte';
  import { remember } from '../state/device';
  import {
    add,
    catalog,
    edit,
    forgetSecret,
    record,
    reload,
    save,
    saved,
  } from '../state/hosts.svelte';
  import { api, link } from '../state/link.svelte';
  import { load } from '../state/load';
  import {
    connect,
    markSession,
    openContainerShell,
    requestClose,
    runScript,
    sessions,
  } from '../state/sessions.svelte';
  import {
    activateTab,
    close,
    isVisible,
    open,
    openDocker,
    openFiles,
    openScripts,
    pageStates,
    workspace,
  } from '../state/tabs.svelte';
  import { askAssistant, ui } from '../state/ui.svelte';
  import AccessCard from './AccessCard.svelte';
  import Panel from './Panel.svelte';

  const accountComponent = () => import('../Account.svelte');
  const networkComponent = () => import('../Network.svelte');
  const projectsComponent = () => import('../Projects.svelte');
  const dockerComponent = () => import('../Docker.svelte');

  function resizeSplit(e: PointerEvent, cross = false) {
    const parent = (e.currentTarget as HTMLElement).closest(
      '.workspace-content',
    )!;
    const bounds = parent.getBoundingClientRect();
    const move = (event: PointerEvent) => {
      const size = Math.max(
        20,
        Math.min(
          80,
          (100 *
            ((cross ? !workspace.splitStacked : workspace.splitStacked)
              ? event.clientY - bounds.top
              : event.clientX - bounds.left)) /
            ((cross ? !workspace.splitStacked : workspace.splitStacked)
              ? bounds.height
              : bounds.width),
        ),
      );
      if (cross) workspace.crossSize = size;
      else workspace.splitSize = size;
    };
    const stop = () => {
      window.removeEventListener('pointermove', move);
      window.removeEventListener('pointerup', stop);
      window.removeEventListener('pointercancel', stop);
    };
    window.addEventListener('pointermove', move);
    window.addEventListener('pointerup', stop);
    window.addEventListener('pointercancel', stop);
  }
</script>

<div
  class={[
    'workspace-content',
    {
      'pane-split': workspace.inSplit,
      stacked: workspace.splitStacked,
      'two-panes': workspace.visibleTabs.length === 2,
      'three-panes': workspace.visibleTabs.length === 3,
      'four-panes': workspace.visibleTabs.length === 4,
    },
  ]}
  style={`--pane-count:${workspace.visibleTabs.length};--split-size:${workspace.splitSize}%;--cross-size:${workspace.crossSize}%`}
>
  {#each workspace.tabs.filter((t) => t.kind === 'account') as tab (tab.id)}
    <Panel id={tab.id} label="Account & sync">
      {#await accountComponent()}
        <p role="status">Loading Account & sync…</p>
      {:then module}
        <module.default
          enabled={link.runtime?.syncEnabled ?? false}
          status={account.status}
          pending={account.pending}
          error={account.error}
          failures={account.failures}
          send={accountRequest}
        />
      {:catch}
        <p role="alert">Could not load Account & sync.</p>
      {/await}
    </Panel>
  {/each}
  <Panel id="dashboard" label="Dashboard">
    <Dashboard
      hosts={catalog.hosts}
      sessions={sessions.list}
      activity={catalog.activity}
      runtime={link.runtime}
      onadd={() => add()}
      onimport={() => open('import', 'Import')}
      onquick={() => chooseMode('quick')}
      onconnect={(h) => connect(h)}
      onfiles={openFiles}
      onscripts={openScripts}
      ondocker={openDocker}
      {api}
      onedit={edit}
      onclear={() => (catalog.activity = [])}
      onhelp={() => (ui.help = true)}
      loading={ui.loading}
      onretry={() => void load()}
    />
  </Panel>
  {#each workspace.tabs.filter((t) => t.kind === 'projects') as tab (tab.id)}
    <Panel id={tab.id} label="Projects">
      <!-- A draft is not thrown away with the access. -->
      {#if !link.runtime?.projectsEnabled && !workspace.projectsBlocked}
        <AccessCard
          title="Projects access is off"
          reason="Projects edit and run Terraform and Ansible on the computer running rs-termix."
          flag="--enable-projects"
        />
      {:else}{#await projectsComponent()}<p role="status">
            Loading projects…
          </p>{:then module}<module.default
            {api}
            onstate={(blocked) => (workspace.projectsBlocked = blocked)}
            onprepare={askAssistant}
            enabled={link.runtime?.projectsEnabled ?? false}
          />{:catch}<p role="alert">Could not load Projects.</p>{/await}{/if}
    </Panel>
  {/each}
  {#each workspace.tabs.filter((t) => t.kind === 'docker') as tab (tab.id)}
    <Panel id={tab.id} label="Docker">
      {#if !link.runtime?.dockerEnabled}
        <AccessCard
          title="Docker access is off"
          reason="Docker can control this machine and saved SSH servers."
          flag="--enable-docker"
        />
      {:else}
        {#await dockerComponent()}<p role="status">
            Loading Docker…
          </p>{:then module}<module.default
            onshell={openContainerShell}
            openShells={sessions.list.flatMap(({ id, shell }) =>
              shell
                ? [{ id, container: shell.container, title: shell.title }]
                : [],
            )}
            onshowshell={activateTab}
            onterminal={link.runtime?.terminalEnabled
              ? (host) => host && connect(host)
              : undefined}
            hosts={catalog.hosts}
            {api}
            startingHost={workspace.dockerHost}
            reconnects={link.generation}
            visible={isVisible(tab.id)}
            onprepare={askAssistant}
            onjob={(text) => (ui.dockerJob = text)}
          />{:catch}<p role="alert">
            Could not load Docker. Reopen the tab to retry.
          </p>{/await}
      {/if}
    </Panel>
  {/each}
  {#each workspace.tabs.filter((t) => t.kind === 'network') as tab (tab.id)}<Panel
      id={tab.id}
      label="Network"
    >
      {#await networkComponent()}<p role="status">
          Loading Network…
        </p>{:then module}<module.default
          refresh={(account.generation ?? 0) + link.generation}
          hosts={catalog.hosts}
          {api}
          visible={isVisible(tab.id)}
        />{:catch}<p role="alert">
          Could not load Network. Reopen the tab to retry.
        </p>{/await}
    </Panel>{/each}
  {#each workspace.tabs.filter((t) => t.kind === 'scripts') as tab (tab.id)}
    <Panel id={tab.id} label={tab.title}>
      {#if tab.host}{#key JSON.stringify( [tab.host.address, tab.host.username, tab.host.port] )}<Scripts
            refresh={(account.generation ?? 0) + link.generation}
            host={tab.host}
            startingFolder={tab.startingFolder}
            hosts={catalog.hosts}
            {api}
            enabled={link.runtime?.terminalEnabled ?? false}
            visible={isVisible(tab.id)}
            onrun={runScript}
          />{/key}{/if}
    </Panel>
  {/each}
  {#each workspace.tabs.filter((t) => t.kind === 'files') as tab (tab.id)}
    <Panel id={tab.id} label={tab.title}>
      <!-- A draft is not thrown away with the access: the page says it. -->
      {#if link.runtime && !link.runtime.terminalEnabled && !pageStates.get(tab.id)?.dirty}
        <AccessCard
          title="Files access is off"
          reason="Files need terminal access to saved SSH servers."
          flag="--enable-terminal"
        />
      {:else if tab.host}<Files
          reconnects={link.generation}
          refresh={(account.generation ?? 0) + link.generation}
          onterminal={(host, directory) => connect(host, false, directory)}
          onscripts={openScripts}
          onstate={(state) => pageStates.set(tab.id, state)}
          host={tab.host}
          startingFolder={tab.startingFolder}
          restored={tab.restored}
          hosts={catalog.hosts}
          enabled={link.runtime?.terminalEnabled ?? false}
          {api}
        />{/if}
    </Panel>
  {/each}
  {#each workspace.tabs.filter((t) => t.kind === 'manage') as tab (tab.id)}
    {const editor = $derived(catalog.editors[tab.id])}
    <Panel id={tab.id} label={tab.title}>
      {#if editor}{#key editor.version}<Manage
            tabId={tab.id}
            draft={editor.draft}
            stored={catalog.hosts.find((h) => h.id === editor.hostId)}
            editing={!!editor.hostId}
            busy={ui.busy}
            keyring={link.runtime?.keyringAvailable ?? false}
            {api}
            onreload={() => reload(tab.id)}
            onsave={(host) => save(tab.id, host)}
            onsaved={(host, connect) => saved(tab.id, host, connect)}
            onforget={(kind) => forgetSecret(tab.id, kind)}
            oncancel={() => close(tab.id)}
            onstate={(state) => pageStates.set(tab.id, state)}
          />{/key}{/if}
    </Panel>
  {/each}
  {#if workspace.tabs.some((t) => t.id === 'import')}<Import />{/if}
  {#each workspace.tabs.filter((t) => t.kind === 'terminal' && !sessions.list.some((s) => s.id === t.id)) as tab (tab.id)}
    <Panel id={tab.id} label={tab.title}>
      <EmptyState icon={TerminalIcon} title="Not connected">
        {tab.host
          ? `${tab.host.username}@${tab.host.address}:${tab.host.port}`
          : tab.title}
        {#snippet actions()}<Button
            variant="primary"
            onclick={() => {
              if (tab.host) connect(tab.host, false, undefined, tab.id);
            }}
          >
            Connect to {tab.title}
          </Button>{/snippet}
      </EmptyState>
    </Panel>
  {/each}
  {#if workspace.inSplit && workspace.visibleTabs.length >= 2}<div
      class="split-divider"
      role="slider"
      aria-label={workspace.selectedSessions.length === 2
        ? 'Resize terminal split'
        : 'Resize split panes'}
      aria-valuemin="20"
      aria-valuemax="80"
      aria-valuenow={workspace.splitSize}
      aria-orientation={workspace.splitStacked ? 'vertical' : 'horizontal'}
      tabindex="0"
      onpointerdown={(e) => resizeSplit(e)}
      onkeydown={(e) => {
        if (['ArrowLeft', 'ArrowUp'].includes(e.key)) {
          e.preventDefault();
          workspace.splitSize = Math.max(20, workspace.splitSize - 5);
        }
        if (['ArrowRight', 'ArrowDown'].includes(e.key)) {
          e.preventDefault();
          workspace.splitSize = Math.min(80, workspace.splitSize + 5);
        }
      }}
    ></div>{/if}
  {#if workspace.inSplit && workspace.visibleTabs.length > 2}<div
      class="split-divider cross-divider"
      role="slider"
      aria-label="Resize cross split panes"
      aria-valuemin="20"
      aria-valuemax="80"
      aria-valuenow={workspace.crossSize}
      aria-orientation={workspace.splitStacked ? 'horizontal' : 'vertical'}
      tabindex="0"
      onpointerdown={(e) => resizeSplit(e, true)}
      onkeydown={(e) => {
        if (
          ['ArrowLeft', 'ArrowUp', 'ArrowRight', 'ArrowDown'].includes(e.key)
        ) {
          e.preventDefault();
          workspace.crossSize = Math.max(
            20,
            Math.min(
              80,
              workspace.crossSize +
                (['ArrowLeft', 'ArrowUp'].includes(e.key) ? -5 : 5),
            ),
          );
        }
      }}
    ></div>{/if}
  <div
    style={`--split-size:${workspace.splitSize}%;--cross-size:${workspace.crossSize}%`}
    class={[
      'terminal-workspace',
      {
        hidden: !workspace.selectedSessions.length,
        split: workspace.split && workspace.selectedSessions.length > 1,
        stacked: workspace.splitStacked,
      },
    ]}
  >
    {#each sessions.list as session (session.id)}<div
        id={`panel-${session.id}`}
        style:order={workspace.visibleTabs.indexOf(session.id)}
        data-lead={workspace.visibleTabs[0] === session.id}
        data-session={session.id}
        data-focused={(workspace.inSplit && workspace.active === session.id) ||
          undefined}
        class={[
          'terminal-pane',
          {
            'in-split': workspace.inSplit && isVisible(session.id),
            hidden: !workspace.selectedSessions.some(
              (s) => s.id === session.id,
            ),
          },
        ]}
        role="tabpanel"
        aria-label={session.host.name}
        onfocusin={(event) => {
          // Only the screen: a button of the header keeps its focus.
          if (
            workspace.inSplit &&
            (event.target as Element).closest('.terminal-surface')
          )
            workspace.active = session.id;
        }}
      >
        <Terminal
          host={session.host}
          container={session.shell}
          onfiles={() => openFiles(session.host, session.directory)}
          directory={session.directory}
          takeScript={session.takeScript}
          quick={session.quick}
          focused={workspace.active === session.id}
          token={link.token}
          visible={workspace.selectedSessions.some((s) => s.id === session.id)}
          onclose={() => close(session.id)}
          paneClose={workspace.inSplit && isVisible(session.id)
            ? () => requestClose(session.id)
            : undefined}
          onoutput={() => {
            if (!isVisible(session.id))
              markSession(session.id, { unseen: true });
          }}
          onattention={(failed, question) =>
            markSession(session.id, { failed, question })}
          onstatus={(status) => {
            const current = sessions.list.find((s) => s.id === session.id);
            if (!current || current.status === status) return;
            markSession(session.id, { status });
            // A container shell is no host: nothing to remember of it.
            if (session.shell) return;
            if (status === 'Terminal open' && !session.quick)
              remember(session.host);
            if (status === 'Disconnected')
              record(
                session.host.name,
                'Terminal disconnected',
                session.quick ? undefined : session.host.id,
              );
          }}
        />
      </div>{/each}
  </div>
</div>
