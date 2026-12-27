<script lang="ts">
  import { pushOverlay } from '../lib/overlays';
  import Sidebar from '../Sidebar.svelte';
  import { persistSettings, setSidebar } from '../state/account.svelte';
  import { add, catalog, edit, pin } from '../state/hosts.svelte';
  import { connect, quick, sessions } from '../state/sessions.svelte';
  import {
    activateTab,
    open,
    openFiles,
    openScripts,
  } from '../state/tabs.svelte';
  import { closeDrawer, leaveRail, ui } from '../state/ui.svelte';

  let panel: HTMLElement;
  // The panel that floats over the workspace, as a preview or a drawer.
  const floating = $derived(ui.sidebarPreview || (ui.sidebarOpen && ui.narrow));
  $effect(() => {
    if (floating)
      return pushOverlay({ element: () => panel, escape: closeDrawer });
  });

  function resetWidth() {
    ui.sidebarWidth = 290;
    persistSettings();
  }

  function resizeSidebar(e: PointerEvent) {
    const start = e.clientX,
      width = ui.sidebarWidth;
    const move = (event: PointerEvent) =>
      (ui.sidebarWidth = Math.max(
        230,
        Math.min(460, width + event.clientX - start),
      ));
    const stop = () => {
      persistSettings();
      window.removeEventListener('pointermove', move);
      window.removeEventListener('pointerup', stop);
      window.removeEventListener('pointercancel', stop);
    };
    window.addEventListener('pointermove', move);
    window.addEventListener('pointerup', stop);
    window.addEventListener('pointercancel', stop);
  }
</script>

{#if ui.sidebarOpen}<button
    class="drawer-backdrop"
    aria-label="Close sidebar"
    onclick={() => (ui.sidebarOpen = false)}
  ></button>{/if}
<aside
  bind:this={panel}
  class={[
    'sidebar',
    { collapsed: !ui.sidebarVisible, preview: ui.sidebarPreview },
  ]}
  id="connection-sidebar"
  onpointerleave={leaveRail}
  aria-label={ui.mode === 'hosts'
    ? 'Hosts'
    : ui.mode === 'quick'
      ? 'Quick Connect'
      : 'Connections'}
  inert={!ui.sidebarVisible}
  aria-hidden={!ui.sidebarVisible}
>
  <Sidebar
    mode={ui.mode}
    hosts={catalog.hosts}
    sessions={sessions.list}
    busy={ui.busy || ui.loading}
    loading={ui.loading}
    loaded={catalog.loaded}
    preview={ui.sidebarPreview}
    oncollapse={() => setSidebar(!ui.sidebarOpen)}
    onreset={resetWidth}
    onadd={add}
    onedit={edit}
    onfiles={openFiles}
    onscripts={openScripts}
    onpin={pin}
    ondelete={(h) => (ui.deleting = h)}
    onconnect={(h) => connect(h)}
    onquick={quick}
    onimport={() => open('import', 'Import')}
    onselect={(id) => {
      activateTab(id);
      closeDrawer();
    }}
  />
</aside>
{#if ui.sidebarOpen}<div
    class="sidebar-resizer"
    role="slider"
    aria-valuemin="230"
    aria-valuemax="460"
    aria-valuenow={ui.sidebarWidth}
    aria-label="Resize sidebar"
    aria-orientation="horizontal"
    tabindex="0"
    onpointerdown={resizeSidebar}
    ondblclick={resetWidth}
    onkeydown={(e) => {
      if (e.key === 'ArrowLeft')
        ui.sidebarWidth = Math.max(230, ui.sidebarWidth - 10);
      if (e.key === 'ArrowRight')
        ui.sidebarWidth = Math.min(460, ui.sidebarWidth + 10);
      if (['ArrowLeft', 'ArrowRight'].includes(e.key)) persistSettings();
    }}
  ></div>{/if}
