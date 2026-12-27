<script lang="ts">
  import {
    Bot,
    CircleHelp,
    Command,
    Container,
    FolderGit2,
    Import,
    Network as NetworkIcon,
    Pin,
    PinOff,
    Plug,
    Plus,
    Search,
    Server,
    ShieldCheck,
    Zap,
  } from '@lucide/svelte';
  import { label } from '../lib/keys';
  import { pushOverlay } from '../lib/overlays';
  import {
    account,
    accountRequest,
    chooseMode,
    persistSettings,
    searchHosts,
    setSidebar,
  } from '../state/account.svelte';
  import { add } from '../state/hosts.svelte';
  import { open, workspace } from '../state/tabs.svelte';
  import {
    cancelRailHover,
    enterRail,
    leaveRail,
    openPalette,
    ui,
  } from '../state/ui.svelte';
  import type { SidebarMode } from '../types';
  import { vpn } from '../vpn.svelte';
  import { roving } from './areas';

  let rail: HTMLElement;
  // Names show by themselves once the rail is wide.
  const collapsed = $derived(!ui.railHover && !ui.railPinned && !ui.compact);
  const tip = (text: string) => (collapsed ? text : undefined);
  const online = $derived(vpn.status?.stage === 'connected' || vpn.tunnels > 0);
  const waiting = $derived(account.status?.held?.length ?? 0);
  $effect(() => {
    if (ui.navOpen)
      return pushOverlay({
        element: () => rail,
        escape: () => (ui.navOpen = false),
      });
  });
  const panelOpen = (mode: SidebarMode) => ui.sidebarOpen && ui.mode === mode;
  function toggle(mode: SidebarMode) {
    if (panelOpen(mode)) setSidebar(false);
    else chooseMode(mode);
  }
  // One accent marker: the page of the focused pane. A page in another split
  // has a dot.
  const page = (kind: string) => ({
    active: workspace.activeTab?.kind === kind,
    shown:
      workspace.activeTab?.kind !== kind &&
      workspace.visibleTabs.some(
        (id) => workspace.tabs.find((t) => t.id === id)?.kind === kind,
      ),
  });
  const current = (kind: string) =>
    workspace.activeTab?.kind === kind ? ('page' as const) : undefined;
</script>

{#if ui.compact && ui.navOpen}<button
    class="nav-backdrop"
    aria-label="Close navigation"
    onclick={() => (ui.navOpen = false)}
  ></button>{/if}
<!-- svelte-ignore a11y_click_events_have_key_events -->
<!-- svelte-ignore a11y_no_noninteractive_element_interactions -->
<nav
  bind:this={rail}
  {@attach roving('y')}
  class={[
    'rail',
    {
      expanded: ui.railHover,
      drawer: ui.compact,
      open: ui.compact && ui.navOpen,
    },
  ]}
  onclick={(event) => {
    if ((event.target as Element).closest('button')) ui.navOpen = false;
  }}
  aria-label="Main"
  onpointerenter={enterRail}
  onpointerleave={leaveRail}
>
  <button
    title={tip('Search hosts (/)')}
    aria-label="Search hosts"
    onclick={searchHosts}
  >
    <Search /><span>Search hosts <kbd>/</kbd></span>
  </button>
  <div class="rail-divider"></div>
  <button
    class={{ open: panelOpen('hosts') }}
    aria-label="Hosts"
    aria-pressed={panelOpen('hosts')}
    title={tip('Hosts')}
    onclick={() => toggle('hosts')}
  >
    <Server /><span>Hosts</span>
  </button>
  <button
    class={{ open: panelOpen('connections') }}
    aria-label="Connections"
    aria-pressed={panelOpen('connections')}
    title={tip('Connections')}
    onclick={() => toggle('connections')}
  >
    <Plug /><span>Connections</span>
  </button>
  <button
    class={{ open: panelOpen('quick') }}
    aria-label="Quick Connect"
    aria-pressed={panelOpen('quick')}
    title={tip('Quick Connect')}
    onclick={() => toggle('quick')}
  >
    <Zap /><span>Quick Connect</span>
  </button>
  <div class="rail-divider"></div>
  <button
    class={page('manage')}
    aria-current={current('manage')}
    aria-label="Add host"
    title={tip('Add host')}
    onclick={() => add()}
  >
    <Plus /><span>Add host</span>
  </button><button
    aria-label="Import"
    class={page('import')}
    aria-current={current('import')}
    title={tip('Import')}
    onclick={() => open('import', 'Import')}
  >
    <Import /><span>Import from Termix</span>
  </button><button
    aria-label="Ask assistant"
    class={{ open: ui.assistantOpen }}
    aria-pressed={ui.assistantOpen}
    title={tip('Assistant')}
    onclick={() => (ui.assistantOpen = !ui.assistantOpen)}
  >
    <Bot /><span>Assistant</span>
  </button>
  <button
    aria-label="Network"
    class={page('network')}
    aria-current={current('network')}
    title={tip('Network')}
    onclick={() => open('network', 'Network')}
  >
    <NetworkIcon />{#if online}<i
        class="rail-badge"
        title="A VPN or tunnel is up"
      ></i>{/if}<span>Network · Tunnels & VPN</span>
  </button>
  <button
    aria-label="Projects"
    class={page('projects')}
    aria-current={current('projects')}
    title={tip('Projects')}
    onclick={() => open('projects', 'Projects')}
  >
    <FolderGit2 /><span>Projects</span>
  </button>
  <button
    aria-label="Docker"
    class={page('docker')}
    aria-current={current('docker')}
    title={tip('Docker')}
    onclick={() => open('docker', 'Docker')}
  >
    <Container /><span>Docker</span>
  </button>
  <button
    aria-label="GitHub account & sync"
    class={page('account')}
    aria-current={current('account')}
    title={tip('Account & sync')}
    onclick={() => {
      open('account', 'Account & sync');
      void accountRequest({ action: 'status' });
    }}
  >
    <ShieldCheck />{#if waiting}<i class="rail-badge held">
        {waiting}
      </i>{/if}<span>Account & sync</span>
  </button>
  <div class="rail-spacer"></div>
  <button
    class="rail-pin"
    aria-label={ui.railPinned ? 'Unpin navigation' : 'Pin navigation'}
    aria-pressed={ui.railPinned}
    title={tip(ui.railPinned ? 'Unpin navigation' : 'Pin navigation')}
    onclick={() => {
      ui.railPinned = !ui.railPinned;
      persistSettings();
      cancelRailHover();
    }}
  >
    {#if ui.railPinned}<PinOff />{:else}<Pin />{/if}
    <span>{ui.railPinned ? 'Unpin navigation' : 'Pin navigation'}</span>
  </button>
  <button
    aria-label="Command palette"
    title={tip('Command palette')}
    onclick={openPalette}
  >
    <Command /><span>
      Command palette <kbd>{label('palette', 'page')}</kbd>
    </span>
  </button><button
    aria-label="Help"
    title={tip('Help & shortcuts')}
    onclick={() => (ui.help = true)}
  >
    <CircleHelp /><span>Help & shortcuts</span>
  </button>
</nav>
