<svelte:options runes />

<script lang="ts">
  import { Ellipsis, LayoutGrid, X } from '@lucide/svelte';
  import Menu from '../lib/Menu.svelte';
  import { pushOverlay } from '../lib/overlays';
  import {
    layoutState,
    restoreSaved,
    saveLayout,
    setStartupRestore,
  } from '../state/layouts.svelte';
  import { requestClose } from '../state/sessions.svelte';
  import { moveTab, selectTab, workspace } from '../state/tabs.svelte';
  import { ui } from '../state/ui.svelte';

  const overlay = (node: HTMLElement) =>
    pushOverlay({ element: () => node, escape: () => (ui.allTabs = false) });
</script>

<div class="all-tabs" role="group" aria-label="Open tabs" {@attach overlay}>
  <div class="layout-heading">Open tabs</div>
  {#each workspace.tabs as tab (tab.id)}<div class="layout-row">
      <button
        aria-current={workspace.active === tab.id ? 'page' : undefined}
        onclick={(event) => selectTab(tab.id, event.shiftKey)}
      >
        <span>{tab.title}</span>{#if workspace.active === tab.id}<small>
            Active
          </small>{/if}
      </button><button
        aria-label={`Move ${tab.title} left`}
        onclick={() => moveTab(tab.id, -1)}
      >
        ←
      </button><button
        aria-label={`Move ${tab.title} right`}
        onclick={() => moveTab(tab.id, 1)}
      >
        →
      </button>{#if tab.id !== 'dashboard'}<button
          aria-label={`Close ${tab.title}`}
          title="Close tab"
          onclick={() => requestClose(tab.id)}
        >
          <X />
        </button>{/if}
    </div>{/each}
  <div class="layout-heading"><LayoutGrid /> Workspace layouts</div>
  <form
    class="layout-save"
    onsubmit={(event) => {
      event.preventDefault();
      if (layoutState.name.trim()) void saveLayout();
    }}
  >
    <input
      aria-label="Layout name"
      placeholder="Name this layout"
      bind:value={layoutState.name}
      maxlength="96"
    />
    <button
      type="submit"
      class="primary"
      disabled={!layoutState.name.trim() || layoutState.busy}
    >
      Save layout
    </button>
  </form>
  <small class="layout-hint">
    Reuse a name to update its layout. GitHub sync includes named layouts when
    enabled.
  </small>
  {#if layoutState.error}<p role="alert">{layoutState.error}</p>{/if}
  {#if layoutState.busy}<p role="status">Loading layouts…</p>{/if}
  {#each layoutState.layouts as layout}<div class="layout-row">
      <button
        aria-label={`Restore ${layout.name}`}
        onclick={() => restoreSaved(layout.data)}
      >
        <span>{layout.name}</span><small>Restore</small>
      </button>
      <Menu
        label={`Layout ${layout.name}`}
        placement="bottom-end"
        items={[
          {
            label: 'Delete layout…',
            danger: true,
            disabled: layoutState.busy,
            run: () => (ui.layoutRemoving = layout.name),
          },
        ]}
      >
        {#snippet trigger(props)}<button
            {...props}
            aria-label={`More for ${layout.name}`}
            title={`More for ${layout.name}`}
          >
            <Ellipsis />
          </button>{/snippet}
      </Menu>
    </div>{/each}
  <label class="startup-restore">
    <input
      type="checkbox"
      checked={layoutState.restoreStartup}
      onchange={(event) => setStartupRestore(event.currentTarget.checked)}
    />Restore last workspace on startup
  </label>
  <small class="layout-hint">
    Startup restore stays on this browser. Connections wait for you.
  </small>
</div>
