<script lang="ts">
  // The wiring of the shell. The parts are in shell/, what they share in state/.
  import { onMount, untrack } from 'svelte';
  import ConfirmDialog from './lib/ConfirmDialog.svelte';
  import { toast } from './lib/toast.svelte';
  import ToastRegion from './lib/ToastRegion.svelte';
  import AssistantDrawer from './shell/AssistantDrawer.svelte';
  import CloseDialog from './shell/CloseDialog.svelte';
  import ConnectDialog from './shell/ConnectDialog.svelte';
  import DeleteDialog from './shell/DeleteDialog.svelte';
  import HelpDialog from './shell/HelpDialog.svelte';
  import { globalKeys } from './shell/keyboard';
  import PaneGrid from './shell/PaneGrid.svelte';
  import Palette from './shell/Palette.svelte';
  import Rail from './shell/Rail.svelte';
  import RuntimeLink from './shell/RuntimeLink.svelte';
  import SidePanel from './shell/SidePanel.svelte';
  import StatusBar from './shell/StatusBar.svelte';
  import TopBar from './shell/TopBar.svelte';
  import SshPrompt from './SshPrompt.svelte';
  import { vpn } from './vpn.svelte';
  import { watchRestart } from './state/access.svelte';
  import { account, accountRequest } from './state/account.svelte';
  import { deleteLayout, persistLastWorkspace } from './state/layouts.svelte';
  import { link, loadVpn, onReconnect, request } from './state/link.svelte';
  import { load } from './state/load';
  import { isLive, sessions } from './state/sessions.svelte';
  import { isVisible, pageStates } from './state/tabs.svelte';
  import { closeDrawer, narrow, ui } from './state/ui.svelte';

  $effect(persistLastWorkspace);
  $effect(() => {
    // Again after a sync brought other profiles.
    void account.generation;
    if (link.runtime) untrack(() => void loadVpn());
  });
  // Tunnels are not part of the VPN status, so the status bar asks.
  const tunnelling = $derived(vpn.tunnels > 0);
  $effect(() => {
    if (!tunnelling) return;
    const timer = setInterval(() => void loadVpn(), 10000);
    return () => clearInterval(timer);
  });
  function beforeUnload(event: BeforeUnloadEvent) {
    const unsaved = [...pageStates.values()].some(
      (state) => state.uploading || state.dirty,
    );
    if (!unsaved && !sessions.list.some(isLive)) return;
    event.preventDefault();
    event.returnValue = '';
  }
  // A file that no drop target took must not be opened by the browser in place
  // of the app. Targets handle the event first.
  function guardDrop(event: DragEvent) {
    const transfer = event.dataTransfer;
    if (event.defaultPrevented || !transfer?.types.includes('Files')) return;
    event.preventDefault();
    transfer.dropEffect = 'none';
  }
  $effect(watchRestart);
  onMount(() => {
    onReconnect(() => {
      void load();
      toast({ text: 'Connected again.', tone: 'ok', key: 'link' });
    });
    load();
    const accountTimer = setInterval(() => {
      if (
        link.runtime?.syncEnabled &&
        (account.status?.automatic ||
          account.status?.code ||
          account.status?.busy ||
          isVisible('account'))
      )
        void accountRequest({ action: 'status' });
    }, 5000);
    const stopKeys = globalKeys();
    const dismissPreview = () => (ui.railHover = false);
    const dismissTabs = (event: PointerEvent | FocusEvent) => {
      if (
        ui.allTabs &&
        event.target instanceof Element &&
        !event.target.closest('.all-tabs, .tab-picker, .ui-menu, dialog')
      )
        ui.allTabs = false;
    };
    let wideSidebar: boolean | undefined;
    const resizeLayout = () => {
      dismissPreview();
      // Keep account approvals accessible while resizing without changing
      // drawer behavior in other tools such as Quick Connect.
      if (narrow.matches && isVisible('account')) {
        wideSidebar = ui.sidebarOpen;
        closeDrawer();
      } else if (!narrow.matches && wideSidebar !== undefined) {
        ui.sidebarOpen = account.status?.settings.sidebarOpen ?? wideSidebar;
        wideSidebar = undefined;
      }
    };
    window.addEventListener('blur', dismissPreview);
    window.addEventListener('pointerdown', dismissTabs);
    window.addEventListener('focusin', dismissTabs);
    narrow.addEventListener('change', resizeLayout);
    return () => {
      clearInterval(accountTimer);
      stopKeys();
      window.removeEventListener('blur', dismissPreview);
      window.removeEventListener('pointerdown', dismissTabs);
      window.removeEventListener('focusin', dismissTabs);
      narrow.removeEventListener('change', resizeLayout);
    };
  });
</script>

<div
  class={[
    'app-shell',
    {
      'rail-pinned': ui.railPinned,
      'assistant-open': ui.assistantOpen,
      'assistant-wide': ui.assistantWide,
    },
  ]}
  style={`--sidebar-width:${ui.sidebarOpen ? ui.sidebarWidth : 0}px; --panel-width:${ui.sidebarWidth}px`}
>
  <Rail />
  <SidePanel />
  <div class="main-workspace">
    <TopBar />
    <main>
      <PaneGrid />
    </main>
    <StatusBar />
  </div>
  <AssistantDrawer />
</div>
<ConnectDialog />
<ConfirmDialog
  open={ui.layoutRemoving !== null}
  title={`Delete layout ${ui.layoutRemoving ?? ''}?`}
  body="The saved tabs and split are removed. Open tabs stay. This cannot be undone."
  verb="Delete layout"
  onconfirm={() => {
    const name = ui.layoutRemoving;
    ui.layoutRemoving = null;
    if (name !== null) void deleteLayout(name);
  }}
  oncancel={() => (ui.layoutRemoving = null)}
/>
<CloseDialog />
<svelte:window
  onbeforeunload={beforeUnload}
  ondragover={guardDrop}
  ondrop={guardDrop}
/>
<SshPrompt {request} enabled={!!link.runtime} />
<DeleteDialog />
<Palette />
<HelpDialog />
<ToastRegion />
<RuntimeLink />
