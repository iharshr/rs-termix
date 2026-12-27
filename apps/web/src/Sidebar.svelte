<svelte:options runes />

<script lang="ts">
  import {
    ChevronLeft,
    ChevronRight,
    Copy,
    Folder,
    Pencil,
    Pin,
    PinOff,
    ScrollText,
    Terminal,
    Trash2,
  } from '@lucide/svelte';
  import Connections from './hosts/Connections.svelte';
  import HostsPanel from './hosts/HostsPanel.svelte';
  import QuickConnect from './hosts/QuickConnect.svelte';
  import Button from './lib/Button.svelte';
  import MenuPanel from './lib/MenuPanel.svelte';
  import type { MenuItem, Point } from './lib/menu-state.svelte';
  import { toast } from './lib/toast.svelte';
  import { ui } from './state/ui.svelte';
  import type { Host, NewHost, Session, SidebarMode } from './types';

  let {
    mode,
    hosts,
    sessions,
    busy,
    loading,
    loaded,
    preview,
    oncollapse,
    onreset,
    onadd,
    onedit,
    onfiles,
    onscripts,
    onpin,
    ondelete,
    onconnect,
    onquick,
    onimport,
    onselect,
  }: {
    mode: SidebarMode;
    hosts: Host[];
    sessions: Session[];
    busy: boolean;
    loading: boolean;
    loaded: boolean;
    preview: boolean;
    oncollapse: () => void;
    onreset: () => void;
    onadd: (seed?: NewHost) => void;
    onedit: (h: Host) => void;
    onfiles: (h: Host) => void;
    onscripts: (h: Host) => void;
    onpin: (h: Host) => void;
    ondelete: (h: Host) => void;
    onconnect: (h: Host) => void;
    onquick: (h: NewHost) => void;
    onimport: () => void;
    onselect: (id: string) => void;
  } = $props();

  // Kept while another view of the panel is shown.
  let query = $state('');
  const quickForm = $state({ address: '', username: '', port: '22' });
  const title = $derived(
    mode === 'hosts'
      ? 'Hosts'
      : mode === 'quick'
        ? 'Quick Connect'
        : 'Connections',
  );

  // One menu for all rows, outside the list: rows come and go with scrolling.
  let menu = $state.raw<{
    id: string;
    name: string;
    at: HTMLElement | Point;
    opener: Element | null;
    items: MenuItem[];
  }>();
  let copyFallback = $state('');

  function quote(s: string) {
    return `'${s.replaceAll("'", "'\\''")}'`;
  }
  async function copy(h: Host) {
    const command = `ssh -l ${quote(h.username)} -p ${h.port} -- ${quote(h.address)}`;
    try {
      await navigator.clipboard.writeText(command);
      copyFallback = '';
      toast({ text: 'SSH command copied.', tone: 'ok', key: 'copy-ssh' });
    } catch {
      copyFallback = command;
    }
  }
  function actions(h: Host): MenuItem[] {
    return [
      {
        label: 'Connect',
        icon: Terminal,
        disabled: busy,
        run: () => onconnect(h),
      },
      { label: 'Files', icon: Folder, run: () => onfiles(h) },
      { label: 'Scripts', icon: ScrollText, run: () => onscripts(h) },
      { label: 'Copy SSH command', icon: Copy, run: () => void copy(h) },
      { label: 'Edit', icon: Pencil, disabled: busy, run: () => onedit(h) },
      {
        label: h.pinned ? 'Unpin' : 'Pin',
        icon: h.pinned ? PinOff : Pin,
        disabled: busy,
        run: () => onpin(h),
      },
      'separator',
      {
        label: 'Delete…',
        icon: Trash2,
        danger: true,
        disabled: busy,
        run: () => ondelete(h),
      },
    ];
  }
  function openMenu(host: Host, at: HTMLElement | Point) {
    const button = at instanceof HTMLElement;
    // Its button closes it again.
    if (button && menu?.id === host.id && menu.at === at) {
      menu = undefined;
      at.focus();
    } else
      menu = {
        id: host.id,
        name: host.name,
        at,
        opener: button ? at : document.activeElement,
        items: actions(host),
      };
  }
</script>

<div class="host-sidebar">
  <header class="sidebar-heading">
    <h2>{title}</h2>
    <Button
      iconOnly
      size="sm"
      variant="ghost"
      icon={preview ? ChevronRight : ChevronLeft}
      label={preview ? 'Keep sidebar open' : 'Collapse sidebar'}
      onclick={oncollapse}
    />
  </header>
  {#if mode === 'hosts'}
    <HostsPanel
      bind:query
      {hosts}
      {sessions}
      {busy}
      {loading}
      {loaded}
      menuFor={menu?.id}
      onadd={() => onadd()}
      {onimport}
      {onconnect}
      onmenu={openMenu}
      {onreset}
    />
    {#if copyFallback}<div class="copy-fallback">
        <p role="status">
          Clipboard unavailable. Select and copy the command below.
        </p>
        <label for="ssh-command">SSH command</label>
        <input
          id="ssh-command"
          readonly
          value={copyFallback}
          onfocus={(e) => e.currentTarget.select()}
        />
        <Button size="sm" variant="ghost" onclick={() => (copyFallback = '')}>
          Dismiss
        </Button>
      </div>{/if}
  {:else if mode === 'quick'}
    <QuickConnect
      form={quickForm}
      {busy}
      {onquick}
      onsave={(host) => onadd(host)}
    />
  {:else}
    <Connections {sessions} visible={ui.sidebarVisible} {onselect} />
  {/if}
</div>
{#if menu}{#key menu}<MenuPanel
      items={menu.items}
      at={menu.at}
      opener={menu.opener}
      label={`Actions for ${menu.name}`}
      onclose={() => (menu = undefined)}
    />{/key}{/if}

<style>
  .host-sidebar {
    display: flex;
    flex-direction: column;
    width: 100%;
    height: 100%;
    min-height: 0;
    overflow: hidden;
    background: var(--c-panel);
    color: var(--c-text);
    font: var(--fw-body) var(--fs-body) / var(--lh-body) var(--font-mono);
  }
  .sidebar-heading {
    display: flex;
    align-items: center;
    justify-content: space-between;
    min-height: 2.5rem;
    padding: 0 var(--s-4) 0 var(--s-6);
    border-bottom: var(--border-width) solid var(--c-line);
  }
  .sidebar-heading h2 {
    margin: 0;
    font: var(--fw-title) var(--fs-title) / var(--lh-title) var(--font-mono);
  }
  .copy-fallback {
    display: flex;
    flex-direction: column;
    gap: var(--s-2);
    padding: var(--s-4) var(--s-5);
    border-top: var(--border-width) solid var(--c-line);
    color: var(--c-text-2);
    font: var(--fw-caption) var(--fs-caption) / var(--lh-caption)
      var(--font-mono);
  }
  .copy-fallback p {
    margin: 0;
  }
</style>
