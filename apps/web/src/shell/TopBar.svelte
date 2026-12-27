<script lang="ts">
  import {
    Bot,
    ChevronDown,
    Command,
    Columns2,
    LayoutGrid,
    Menu as MenuIcon,
    PanelLeft,
    Rows2,
    ShieldCheck,
  } from '@lucide/svelte';
  import { label } from '../lib/keys';
  import StatusDot from '../lib/StatusDot.svelte';
  import {
    account,
    persistSettings,
    setSidebar,
  } from '../state/account.svelte';
  import { layoutState, refreshLayouts } from '../state/layouts.svelte';
  import { link } from '../state/link.svelte';
  import { sessions } from '../state/sessions.svelte';
  import { open, toggleSplit, workspace } from '../state/tabs.svelte';
  import { openPalette, ui } from '../state/ui.svelte';
  import { chip, vpn } from '../vpn.svelte';
  import { roving } from './areas';
  import AllTabs from './AllTabs.svelte';
  import TabStrip from './TabStrip.svelte';
</script>

<div class="workspace-tabs">
  {#if ui.compact}<button
      class="icon-button sidebar-toggle"
      aria-label="Open navigation"
      title="Open navigation"
      aria-expanded={ui.navOpen}
      onclick={() => (ui.navOpen = true)}
    >
      <MenuIcon />
    </button>{/if}
  {#if !ui.sidebarOpen}<button
      class="icon-button sidebar-toggle"
      aria-label="Open sidebar"
      title="Open sidebar"
      aria-controls="connection-sidebar"
      aria-expanded={ui.sidebarVisible}
      onclick={() => setSidebar(true)}
    >
      <PanelLeft />
    </button>{/if}
  <TabStrip />
  <div
    class="tab-tools"
    role="toolbar"
    aria-label="Workspace tools"
    {@attach roving('x')}
  >
    {#if workspace.selectedTabs.length || workspace.selecting}<span
        class="selection-count"
        role="status"
        title="Shift+click or use Select multiple tabs to choose up to four panes"
      >
        {workspace.selectedTabs.length}/4 selected
      </span>{/if}
    {#if chip()}
      {const state = $derived(chip()!)}
      <button
        class="vpn-chip"
        title={vpn.status?.error?.message ?? 'Open Network'}
        aria-label={`${state.text}. Open Network`}
        onclick={() => open('network', 'Network')}
      >
        <StatusDot state={state.dot} label={state.text} />
      </button>
    {/if}
    <button
      class="icon-button"
      title={`Command palette (${label('palette', 'page')})`}
      aria-label="Open command palette"
      onclick={openPalette}
    >
      <Command />
    </button>
    <button
      class="header-shortcut"
      title={link.runtime?.aiConfigured
        ? 'AI assistant ready'
        : 'Configure AI assistant'}
      aria-label="Open AI assistant"
      aria-expanded={ui.assistantOpen}
      onclick={() => (ui.assistantOpen = !ui.assistantOpen)}
    >
      <Bot /><span>AI</span><i class={{ ready: link.runtime?.aiConfigured }}
      ></i>
    </button>
    <button
      class="header-shortcut"
      title={account.status?.detail || 'Account & sync'}
      aria-label="Open account and login"
      onclick={() => open('account', 'Account & sync')}
    >
      <ShieldCheck /><span>{account.status?.login || 'Sign in'}</span><i
        class={{ ready: !!account.status?.login }}
      ></i>
    </button>
    <button
      class="icon-button"
      title="Select tabs for split"
      aria-label="Select multiple tabs"
      aria-pressed={workspace.selecting}
      onclick={() => {
        workspace.selecting = !workspace.selecting;
        if (!workspace.selecting) workspace.selectedTabs = [];
      }}
    >
      <LayoutGrid />
    </button>
    <button
      class="icon-button"
      aria-label={workspace.exitSplit
        ? 'Exit split view'
        : workspace.selectedTabs.length >= 2
          ? 'Split selected tabs'
          : workspace.activeTab?.kind === 'terminal'
            ? 'Split two sessions'
            : 'Select tabs to split'}
      title={workspace.exitSplit
        ? 'Exit split view'
        : 'Split selected tabs (Shift+click to select up to four)'}
      aria-pressed={workspace.inSplit}
      onclick={toggleSplit}
    >
      <Columns2 />
    </button>{#if workspace.inSplit}<button
        class="icon-button split-orientation"
        title={workspace.splitStacked ? 'Arrange side by side' : 'Stack panes'}
        aria-label={workspace.splitStacked
          ? workspace.splitTabs.every((id) =>
              sessions.list.some((session) => session.id === id),
            )
            ? 'Arrange terminals side by side'
            : 'Arrange panes side by side'
          : workspace.splitTabs.every((id) =>
                sessions.list.some((session) => session.id === id),
              )
            ? 'Stack terminals'
            : 'Stack panes'}
        onclick={() => {
          layoutState.workspaceRestored = false;
          workspace.splitStacked = !workspace.splitStacked;
          persistSettings();
          workspace.splitSize = 50;
        }}
      >
        {#if workspace.splitStacked}<Columns2 />{:else}<Rows2 />{/if}
      </button>{/if}<button
      class="icon-button tab-picker"
      title="All tabs and saved layouts"
      aria-label="All tabs"
      aria-expanded={ui.allTabs}
      onclick={() => {
        ui.allTabs = !ui.allTabs;
        if (ui.allTabs) void refreshLayouts();
      }}
    >
      <b class="tab-count">{workspace.tabs.length}</b><span>
        Layouts
      </span><ChevronDown />
    </button>
  </div>
  {#if ui.allTabs}<AllTabs />{/if}
</div>
