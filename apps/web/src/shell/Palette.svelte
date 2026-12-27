<script lang="ts">
  import {
    ArrowRightToLine,
    Bot,
    CircleHelp,
    Columns2,
    Container,
    FolderGit2,
    Import,
    MessageSquare,
    Network as NetworkIcon,
    PanelLeft,
    Plus,
    Rows2,
    Search,
    Server,
    ShieldCheck,
    X,
    Zap,
  } from '@lucide/svelte';
  import Hidden from '../lib/Hidden.svelte';
  import { label, type ActionId } from '../lib/keys';
  import { openMenu, type MenuItem } from '../lib/menu-state.svelte';
  import { searchIndex } from '../lib/search';
  import type { Icon } from '../lib/types';
  import { focusToast } from '../lib/toast.svelte';
  import { chooseMode, searchHosts, setSidebar } from '../state/account.svelte';
  import { add, catalog, edit } from '../state/hosts.svelte';
  import { request } from '../state/link.svelte';
  import { connect, quick, requestClose } from '../state/sessions.svelte';
  import {
    activateTab,
    open,
    openDocker,
    openFiles,
    openScripts,
    splitBeside,
    workspace,
  } from '../state/tabs.svelte';
  import type { Tab } from '../state/types';
  import { ui } from '../state/ui.svelte';
  import type { Host, NetworkListing, NetworkRow } from '../types';
  import { nextArea } from './areas';
  import { focusDialog } from './focus-dialog';
  import TabIcon from './TabIcon.svelte';

  const PER_SECTION = 8;
  type Item = {
    text: string;
    detail?: string;
    keys?: ActionId;
    icon?: Icon;
    kind?: Tab['kind'];
    run: () => void;
    /** Ctrl/Cmd+Enter. */
    other?: () => void;
    menu?: () => MenuItem[];
  };

  // Network profiles are asked for each time the palette opens.
  let profiles = $state.raw<NetworkRow[]>([]);
  $effect(() => {
    if (!ui.palette) return;
    request<NetworkListing>('/api/network', {
      method: 'POST',
      body: JSON.stringify({ action: 'list' }),
    })
      .then((next) => (profiles = Array.isArray(next?.rows) ? next.rows : []))
      .catch(() => (profiles = []));
  });

  /** After the palette closed and the focus went back. */
  const later = (run: () => void) => () => void requestAnimationFrame(run);
  const actions = $derived.by(() => {
    const active = workspace.active;
    const several = workspace.tabs.length > 1;
    const list: (Item | false)[] = [
      {
        icon: FolderGit2,
        text: 'Projects · Terraform & Ansible',
        run: () => open('projects', 'Projects'),
      },
      { icon: Plus, text: 'Add host', run: () => add() },
      { icon: Zap, text: 'Quick Connect', run: () => chooseMode('quick') },
      {
        icon: Import,
        text: 'Import from Termix',
        run: () => open('import', 'Import'),
      },
      {
        icon: Container,
        text: 'Docker · Containers, images & backups',
        run: () => open('docker', 'Docker'),
      },
      {
        icon: Bot,
        text: 'Ask assistant',
        run: () => (ui.assistantOpen = true),
      },
      {
        icon: NetworkIcon,
        text: 'Network · SSH tunnels & VPN',
        run: () => open('network', 'Network'),
      },
      {
        icon: ShieldCheck,
        text: 'GitHub account & sync',
        run: () => open('account', 'Account & sync'),
      },
      { icon: Search, text: 'Search hosts', keys: 'search', run: searchHosts },
      {
        icon: CircleHelp,
        text: 'Keyboard shortcuts',
        keys: 'help',
        run: () => (ui.help = true),
      },
      {
        icon: PanelLeft,
        text: ui.sidebarOpen ? 'Hide side panel' : 'Show side panel',
        run: () => setSidebar(!ui.sidebarOpen),
      },
      {
        icon: ArrowRightToLine,
        text: 'Next area',
        keys: 'next-area',
        run: later(() => nextArea(workspace.active)),
      },
      {
        icon: MessageSquare,
        text: 'Go to message',
        keys: 'message',
        run: later(focusToast),
      },
      active !== 'dashboard' && {
        icon: X,
        text: 'Close tab',
        keys: 'close-tab',
        run: () => requestClose(active),
      },
      several && {
        icon: Columns2,
        text: 'Split right',
        run: () => splitBeside(active, false),
      },
      several && {
        icon: Rows2,
        text: 'Split down',
        run: () => splitBeside(active, true),
      },
    ];
    return list.filter((item) => item !== false);
  });

  const hostMenu = (host: Host) => (): MenuItem[] => {
    const run = (action: () => void) => () => {
      ui.palette = false;
      action();
    };
    return [
      { label: 'Files', run: run(() => openFiles(host)) },
      { label: 'Scripts', run: run(() => openScripts(host)) },
      { label: 'Docker', run: run(() => openDocker(host)) },
      { label: 'Edit', run: run(() => edit(host)) },
    ];
  };

  // The indexes are built once for a list, not for every key.
  const findHosts = $derived.by(() => {
    const used = new Map<string, number>();
    for (const entry of catalog.activity)
      if (entry.hostId && !used.has(entry.hostId))
        used.set(entry.hostId, entry.at);
    return searchIndex(
      catalog.hosts,
      (h) => [h.name, `${h.username}@${h.address}`, h.folder, ...h.tags],
      { pinned: (h) => h.pinned, recent: (h) => used.get(h.id) },
    );
  });
  const findTabs = $derived(searchIndex(workspace.tabs, (t) => t.title));
  const findProfiles = $derived(
    searchIndex(profiles, (r) => [r.profile.spec.name, r.profile.spec.kind]),
  );
  const findActions = $derived(searchIndex(actions, (a) => a.text));

  // "user@host[:port]", also with an IPv6 address in brackets.
  function destination(text: string): Item[] {
    const found = /^([^\s@]+)@(\[[\w:.%]+\]|[^\s:@/[\]]+)(?::(\d{1,5}))?$/.exec(
      text,
    );
    if (!found) return [];
    const [, username, shown, digits] = found;
    const address = shown.replace(/^\[|\]$/g, ''),
      port = Number(digits ?? 22);
    if (port < 1 || port > 65535) return [];
    return [
      {
        icon: Zap,
        text: `Connect to ${username}@${shown}${digits ? `:${port}` : ''}`,
        run: () =>
          quick({
            name: address,
            address,
            username,
            port,
            folder: '',
            tags: [],
            pinned: false,
          }),
      },
    ];
  }

  const sections = $derived.by(() => {
    if (!ui.palette) return [];
    const query = ui.query.trim();
    const all: [string, Item[]][] = [
      ['Quick Connect', destination(query)],
      [
        'Open tabs',
        query
          ? findTabs(query, PER_SECTION).map((tab) => ({
              kind: tab.kind,
              text: tab.title,
              run: () => {
                ui.allTabs = false;
                activateTab(tab.id);
              },
            }))
          : [],
      ],
      [
        query ? 'Hosts' : 'Recent hosts',
        findHosts(query, PER_SECTION).map((host) => ({
          icon: Server,
          text: host.name,
          detail: `${host.username}@${host.address}`,
          run: () => connect(host),
          other: () => openFiles(host),
          menu: hostMenu(host),
        })),
      ],
      [
        'Network profiles',
        query
          ? findProfiles(query, PER_SECTION).map((row) => ({
              icon: NetworkIcon,
              text: row.profile.spec.name,
              detail: row.profile.spec.kind,
              run: () => open('network', 'Network'),
            }))
          : [],
      ],
      ['Actions', findActions(query, PER_SECTION)],
    ];
    return all.filter(([, list]) => list.length);
  });
  const items = $derived(sections.flatMap(([, list]) => list));
  /** Where each section starts among all options. */
  const offsets = $derived(
    sections.map((_, at) =>
      sections.slice(0, at).reduce((sum, [, list]) => sum + list.length, 0),
    ),
  );
  let index = $state(0);
  $effect(() => {
    ui.query;
    ui.palette;
    index = 0;
  });
  const current = $derived(Math.min(index, items.length - 1));
  const option = (at: number) =>
    document.getElementById(`palette-option-${at}`);

  function choose(item: Item | undefined, other = false) {
    if (!item) return;
    ui.palette = false;
    (other && item.other ? item.other : item.run)();
  }
  function showMenu(item: Item, at: number) {
    const box = option(at)!.getBoundingClientRect();
    openMenu(
      { x: box.left + 40, y: box.bottom },
      item.menu!(),
      `Actions for ${item.text}`,
    );
  }
  function keydown(event: KeyboardEvent) {
    if (event.isComposing || !items.length) return;
    const item = items[current];
    if (event.key === 'ArrowDown' || event.key === 'ArrowUp') {
      index =
        (current + (event.key === 'ArrowDown' ? 1 : -1) + items.length) %
        items.length;
      option(index)?.scrollIntoView({ block: 'nearest' });
    } else if (event.key === 'Enter') {
      choose(item, event.ctrlKey || event.metaKey);
    } else if (event.key === 'Tab' && !event.shiftKey && item.menu) {
      // Not for the trap of the dialog.
      event.stopPropagation();
      showMenu(item, current);
    } else return;
    event.preventDefault();
  }
</script>

{#if ui.palette}<div class="overlay palette-overlay">
    <div
      class="dialog command-palette"
      role="dialog"
      aria-modal="true"
      aria-labelledby="palette-title"
      tabindex="-1"
      {@attach focusDialog(() => (ui.palette = false))}
    >
      <label id="palette-title" for="palette-query">
        Search hosts and actions
      </label>
      <div class="palette-input">
        <Search /><input
          id="palette-query"
          role="combobox"
          aria-expanded="true"
          aria-controls="palette-results"
          aria-autocomplete="list"
          aria-activedescendant={current < 0
            ? undefined
            : `palette-option-${current}`}
          autocomplete="off"
          spellcheck="false"
          bind:value={ui.query}
          onkeydown={keydown}
          placeholder="Hosts, tabs, actions or user@host"
        /><kbd>ESC</kbd>
      </div>
      <div
        class="palette-results"
        id="palette-results"
        role="listbox"
        aria-labelledby="palette-title"
      >
        {#each sections as [name, list], section (name)}<div
            role="group"
            aria-labelledby={`palette-section-${section}`}
          >
            <h3 id={`palette-section-${section}`} role="presentation">
              {name}
            </h3>
            {#each list as item, place}{const at = $derived(
                offsets[section] + place,
              )}
              <!-- The keys are those of the field, which keeps the focus. -->
              <!-- svelte-ignore a11y_click_events_have_key_events -->
              <!-- svelte-ignore a11y_interactive_supports_focus -->
              <div
                id={`palette-option-${at}`}
                role="option"
                aria-selected={current === at}
                class={{ highlighted: current === at }}
                onmousedown={(event) => event.preventDefault()}
                onpointermove={() => (index = at)}
                onclick={(event) =>
                  choose(item, event.ctrlKey || event.metaKey)}
                oncontextmenu={(event) => {
                  if (!item.menu) return;
                  event.preventDefault();
                  showMenu(item, at);
                }}
              >
                {#if item.kind}<TabIcon
                    kind={item.kind}
                  />{:else if item.icon}<item.icon />{/if}<span>
                  {item.text}
                  {#if item.detail}<small>{item.detail}</small>{/if}
                </span>{#if item.keys}<kbd>{label(item.keys)}</kbd>{/if}
              </div>{/each}
          </div>{/each}
      </div>
      {#if !items.length}<p class="muted palette-none">
          No matching hosts or actions.
        </p>{/if}
      <Hidden role="status">
        {items.length}
        {items.length === 1 ? 'result' : 'results'}
      </Hidden>
    </div>
  </div>{/if}
