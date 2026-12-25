<script lang="ts">
  import Assistant from './Assistant.svelte';
  import { onMount, untrack } from 'svelte';
  import {
    Search,
    Server,
    Plug,
    Network as NetworkIcon,
    Container,
    Zap,
    Settings2,
    Import,
    Bot,
    CircleHelp,
    PanelLeft,
    Pin,
    PinOff,
    LayoutGrid,
    Maximize2,
    Minimize2,
    FolderOpen,
    FolderGit2,
    X,
    ChevronDown,
    Columns2,
    Rows2,
    Command,
    Plus,
    Terminal as TerminalIcon,
    ShieldCheck,
    LoaderCircle,
  } from '@lucide/svelte';
  import Sidebar from './Sidebar.svelte';
  const accountComponent = () => import('./Account.svelte');
  import type { AccountRequest, AccountStatus } from './account';
  import Manage from './Manage.svelte';
  import Dashboard from './Dashboard.svelte';
  import Terminal from './Terminal.svelte';
  import Files from './Files.svelte';
  import Scripts from './Scripts.svelte';
  const networkComponent = () => import('./Network.svelte');
  import StatusDot from './lib/StatusDot.svelte';
  import { acceptRows, chip, stamp, vpn } from './vpn.svelte';
  import SshPrompt from './SshPrompt.svelte';
  import { holdPrompts, reportChangedKey, setFileTrust } from './ssh';
  const projectsComponent = () => import('./Projects.svelte');
  let projectsBlocked = $state(false);
  const dockerComponent = () => import('./Docker.svelte');
  import type { NetworkListing, ScriptRun } from './types';
  import type {
    Host,
    HostWrite,
    SaveResult,
    NewHost,
    Session,
    Activity,
    RuntimeInfo,
    SidebarMode,
  } from './types';
  type Tab = {
    id: string;
    kind:
      | 'account'
      | 'dashboard'
      | 'manage'
      | 'import'
      | 'terminal'
      | 'files'
      | 'scripts'
      | 'network'
      | 'docker'
      | 'projects';
    host?: Host;
    startingFolder?: string;
    title: string;
  };
  type Preview = {
    hosts: NewHost[];
    skipped: number;
    warnings: string[];
    applied: boolean;
    keys_new?: number;
    keys_matching?: number;
    keys_unavailable?: number;
    keys_existing?: number;
  };
  const emptyHost = (): NewHost => ({
    name: '',
    address: '',
    port: 22,
    username: '',
    folder: '',
    tags: [],
    pinned: false,
  });
  let railHover = $state(false);
  let railPinned = $state(false);
  const narrow = matchMedia('(max-width: 700px)');
  function enterRail(event: PointerEvent) {
    if (!narrow.matches && event.pointerType === 'mouse') railHover = true;
  }
  function leaveRail(event: PointerEvent) {
    const next = event.relatedTarget;
    if (
      !sidebarOpen &&
      next instanceof Element &&
      next.closest('.rail, .sidebar.preview')
    )
      return;
    railHover = false;
  }
  function setSidebar(open: boolean) {
    railHover = false;
    sidebarOpen = open;
    persistSettings();
  }
  let token = $state('');
  const fragment = new URLSearchParams(location.hash.slice(1));
  const incoming = fragment.get('token');
  if (incoming) {
    token = incoming;
    history.replaceState(null, '', location.pathname + location.search);
    try {
      sessionStorage.setItem('termix-token', incoming);
    } catch {}
  } else {
    try {
      token = sessionStorage.getItem('termix-token') || '';
    } catch {}
  }
  let hosts = $state<Host[]>([]),
    runtime = $state<RuntimeInfo | null>(null),
    sessions = $state<Session[]>([]),
    activity = $state<Activity[]>([]);
  let tabs = $state<Tab[]>([
      { id: 'dashboard', kind: 'dashboard', title: 'Dashboard' },
    ]),
    active = $state('dashboard');
  let mode = $state<SidebarMode>('hosts'),
    sidebarOpen = $state(!narrow.matches),
    sidebarWidth = $state(290),
    busy = $state(false),
    loading = $state(true),
    error = $state(''),
    notice = $state('');
  const sidebarPreview = $derived(!sidebarOpen && railHover);
  const sidebarVisible = $derived(sidebarOpen || sidebarPreview);
  let draft = $state<NewHost & Partial<Host>>(emptyHost()),
    editing = $state<string | null>(null),
    draftVersion = $state(0);
  let splitStacked = $state(false),
    splitSize = $state(50),
    crossSize = $state(50);
  let split = $state(false),
    allTabs = $state(false),
    palette = $state(false),
    query = $state(''),
    help = $state(false),
    confirmation = $state<{
      host: Host;
      quick: boolean;
      directory?: string;
      restoredId?: string;
    } | null>(null),
    deleting = $state<Host | null>(null);
  let includeKeys = $state(false);
  let importBody = '',
    importGeneration = 0,
    importBusy = $state(false),
    preview = $state<Preview | null>(null),
    importError = $state('');
  let prompt = $state('');
  let assistantOpen = $state(false);
  let assistantWide = $state(false);
  let draggedTab = '';
  let layoutName = $state('');
  let deleteCandidate = $state('');
  type Layout = {
    name: string;
    tabs: Tab[];
    active: string;
    panes: string[];
    stacked: boolean;
    size: number;
    cross?: number;
    assistant: boolean;
  };
  type Endpoint = Pick<Host, 'id' | 'address' | 'port' | 'username'>;
  type SavedTab =
    | string
    | { terminal: Endpoint }
    | { files: Endpoint }
    | { scripts: Endpoint };
  type SavedLayout = {
    tabs: SavedTab[];
    visible: number[];
    stacked: boolean;
    split: number;
    cross: number;
    assistant: boolean;
  };
  let layouts = $state<{ name: string; data: SavedLayout }[]>([]);
  let layoutsBusy = $state(false);
  let layoutsError = $state('');
  let restoreStartup = $state(false);
  let startupApplied = $state(false);
  let workspaceRestored = false;
  let layoutGeneration = 0;
  let layoutsRefreshing = false;
  const lastWorkspaceKey = 'termix-last-workspace';
  try {
    restoreStartup =
      localStorage.getItem('termix-restore-workspace') === 'true';
  } catch {}
  function encodeLayout(layout: Layout): SavedLayout {
    const saved = layout.tabs.filter((t) => t.kind !== 'manage');
    const indices = (layout.panes.length >= 2 ? layout.panes : [layout.active])
      .map((id) => saved.findIndex((t) => t.id === id))
      .filter((i) => i >= 0)
      .slice(0, 4);
    return {
      tabs: saved.map((t) =>
        t.host
          ? ({
              [t.kind]: {
                id: t.host.id,
                address: t.host.address,
                port: t.host.port,
                username: t.host.username,
              },
            } as SavedTab)
          : t.kind,
      ),
      visible: indices.length ? indices : [0],
      stacked: layout.stacked,
      split: Math.max(0.2, Math.min(0.8, layout.size / 100)),
      cross: (layout.cross ?? 50) / 100,
      assistant: layout.assistant,
    };
  }
  function decodeLayout(data: SavedLayout): Layout {
    if (
      !data ||
      !Array.isArray(data.tabs) ||
      !data.tabs.length ||
      data.tabs.length > 100 ||
      typeof data.stacked !== 'boolean' ||
      typeof data.assistant !== 'boolean' ||
      typeof data.split !== 'number' ||
      typeof data.cross !== 'number' ||
      !(data.split >= 0.2 && data.split <= 0.8) ||
      !(data.cross >= 0.2 && data.cross <= 0.8) ||
      !Array.isArray(data.visible) ||
      !data.visible.length ||
      data.visible.length > 4 ||
      new Set(data.visible).size !== data.visible.length ||
      !data.visible.every(
        (i) => Number.isInteger(i) && i >= 0 && i < data.tabs.length,
      ) ||
      data.tabs.filter((t) => t === 'dashboard').length !== 1
    )
      throw new Error('Invalid saved workspace.');
    const singleton = new Set<string>();
    for (const t of data.tabs) {
      let key = '';
      if (typeof t === 'string') {
        if (
          ![
            'dashboard',
            'account',
            'import',
            'docker',
            'projects',
            'network',
            'mcp',
          ].includes(t)
        )
          throw new Error('Invalid saved tab.');
        key = t;
      } else {
        if (!t || typeof t !== 'object' || Object.keys(t).length !== 1)
          throw new Error('Invalid saved tab.');
        const kind = Object.keys(t)[0];
        if (!['terminal', 'files', 'scripts'].includes(kind))
          throw new Error('Invalid saved tab.');
        const ep = (t as Record<string, Endpoint>)[kind];
        if (
          !ep ||
          typeof ep !== 'object' ||
          Object.keys(ep).sort().join(',') !== 'address,id,port,username' ||
          !['id', 'address', 'username'].every(
            (k) =>
              typeof (ep as unknown as Record<string, unknown>)[k] === 'string',
          ) ||
          !ep.id ||
          !ep.address ||
          !ep.username ||
          !Number.isInteger(ep.port) ||
          ep.port < 1 ||
          ep.port > 65535
        )
          throw new Error('Invalid saved endpoint.');
        if (kind !== 'terminal') key = kind + '-' + ep.id;
      }
      if (key && singleton.has(key)) throw new Error('Duplicate saved tab.');
      if (key) singleton.add(key);
    }
    const used = new Set<string>();
    const restored = data.tabs.map((t): Tab | null => {
      if (typeof t === 'string') {
        if (
          ![
            'dashboard',
            'account',
            'import',
            'docker',
            'projects',
            'network',
          ].includes(t)
        )
          return null;
        return {
          id: t,
          kind: t as Tab['kind'],
          title:
            t === 'dashboard' ? 'Dashboard' : t[0].toUpperCase() + t.slice(1),
        };
      }
      const kind = Object.keys(t)[0] as 'terminal' | 'files' | 'scripts';
      if (!['terminal', 'files', 'scripts'].includes(kind)) return null;
      const endpoint = (t as Record<string, Endpoint>)[kind];
      const host = hosts.find((h) => sameEndpoint(h, endpoint));
      if (!host) return null;
      const live = tabs.find(
        (tab) =>
          tab.kind === kind &&
          tab.host &&
          sameEndpoint(tab.host, endpoint) &&
          !used.has(tab.id) &&
          !sessions.find((s) => s.id === tab.id)?.quick &&
          !sessions.find((s) => s.id === tab.id)?.takeScript,
      );
      const id =
        live?.id ??
        (kind === 'terminal' ? crypto.randomUUID() : kind + '-' + host.id);
      used.add(id);
      return (
        live ?? {
          id,
          kind,
          host,
          title:
            kind === 'terminal'
              ? host.name || host.address
              : `${kind === 'files' ? 'Files' : 'Scripts'} · ${host.name || host.address}`,
        }
      );
    });
    const panes = data.visible
      .map((i) => restored[i]?.id)
      .filter((id): id is string => !!id);
    return {
      name: '',
      tabs: restored.filter((t): t is Tab => !!t),
      active: panes[0] ?? 'dashboard',
      panes,
      stacked: data.stacked,
      size: data.split * 100,
      cross: data.cross * 100,
      assistant: data.assistant,
    };
  }
  async function refreshLayouts() {
    if (layoutsRefreshing) return;
    layoutsRefreshing = true;
    const generation = ++layoutGeneration;
    layoutsBusy = true;
    layoutsError = '';
    try {
      let response = await request<{ layouts: Record<string, SavedLayout> }>(
        '/api/layouts',
      );
      if (generation !== layoutGeneration) return;
      layouts = Object.entries(response.layouts).map(([name, data]) => ({
        name,
        data,
      }));
      const raw = localStorage.getItem('termix-workspace-layouts');
      if (raw) {
        // Preserve the complete source before any import, including concurrent name collisions.
        localStorage.setItem('termix-legacy-layout-backup', raw);
        const legacy = JSON.parse(raw);
        if (!Array.isArray(legacy))
          throw new Error(
            'Could not read older layouts. Their backup stays on this browser.',
          );
        let failed = false;
        for (const entry of legacy) {
          try {
            if (
              !entry ||
              typeof entry.name !== 'string' ||
              !Array.isArray(entry.tabs) ||
              new Set(entry.tabs.map((t: Tab) => t?.id)).size !==
                entry.tabs.length ||
              !Array.isArray(entry.panes) ||
              typeof entry.active !== 'string'
            )
              throw new Error();
            const name = entry.name.trim();
            if (!name || new TextEncoder().encode(name).length > 96)
              throw new Error();
            if (Object.hasOwn(response.layouts, name)) continue;
            const data = encodeLayout(entry);
            decodeLayout(data);
            response = await request('/api/layouts', {
              method: 'POST',
              body: JSON.stringify({ action: 'import', name, layout: data }),
            });
          } catch {
            failed = true;
          }
        }
        if (!failed) localStorage.removeItem('termix-workspace-layouts');
        else
          layoutsError =
            'Some older layouts could not be imported. Their backup stays on this browser.';
      }
      if (generation === layoutGeneration)
        layouts = Object.entries(response.layouts).map(([name, data]) => ({
          name,
          data,
        }));
    } catch (e) {
      if (generation === layoutGeneration) layoutsError = message(e);
    } finally {
      layoutsRefreshing = false;
      if (generation === layoutGeneration) layoutsBusy = false;
    }
  }
  function snapshotWorkspace(): Layout {
    const saved = tabs.filter((tab) => {
      const session = sessions.find((s) => s.id === tab.id);
      return (
        tab.kind !== 'manage' &&
        !session?.quick &&
        !session?.takeScript &&
        (tab.kind !== 'terminal' || !!tab.host)
      );
    });
    return {
      name: '',
      tabs: saved,
      active,
      panes: inSplit ? splitTabs : [],
      stacked: splitStacked,
      size: splitSize,
      cross: crossSize,
      assistant: assistantOpen,
    };
  }
  function setStartupRestore(enabled: boolean) {
    try {
      localStorage.setItem('termix-restore-workspace', String(enabled));
      if (enabled && snapshotWorkspace().tabs.length <= 100)
        localStorage.setItem(
          lastWorkspaceKey,
          JSON.stringify(encodeLayout(snapshotWorkspace())),
        );
      else localStorage.removeItem(lastWorkspaceKey);
      restoreStartup = enabled;
    } catch {
      layoutsError = 'Could not update workspace preferences on this device.';
    }
  }
  $effect(() => {
    if (restoreStartup && startupApplied && !loading) {
      const data = encodeLayout(snapshotWorkspace());
      if (data.tabs.length > 100) return;
      try {
        // An opt-out in another window also clears the shared startup copy.
        if (localStorage.getItem('termix-restore-workspace') === 'true')
          localStorage.setItem(lastWorkspaceKey, JSON.stringify(data));
      } catch {
        layoutsError = 'Could not remember this workspace on this device.';
      }
    }
  });
  function moveTab(id: string, offset: number) {
    const index = tabs.findIndex((t) => t.id === id);
    const target = index + offset;
    if (index < 0 || target < 0 || target >= tabs.length) return;
    const next = [...tabs];
    next.splice(target, 0, ...next.splice(index, 1));
    tabs = next;
  }
  async function saveLayout() {
    if (layoutsBusy) return;
    deleteCandidate = '';
    const name = layoutName.trim();
    if (!name || new TextEncoder().encode(name).length > 96) {
      layoutsError = 'Use a layout name of up to 96 bytes.';
      return;
    }
    ++layoutGeneration;
    layoutsBusy = true;
    layoutsError = '';
    try {
      const data = encodeLayout(snapshotWorkspace());
      const response = await request<{ layouts: Record<string, SavedLayout> }>(
        '/api/layouts',
        {
          method: 'POST',
          body: JSON.stringify({ action: 'save', name, layout: data }),
        },
      );
      layouts = Object.entries(response.layouts).map(([name, data]) => ({
        name,
        data,
      }));
      layoutName = '';
      notice = 'Layout saved. Included in encrypted GitHub sync when enabled.';
    } catch (e) {
      layoutsError = message(e);
    } finally {
      layoutsBusy = false;
    }
  }
  function restoreSaved(data: SavedLayout) {
    try {
      const layout = decodeLayout(data);
      restoreLayout(layout);
      workspaceRestored = true;
      if (layout.tabs.length < data.tabs.length)
        notice = 'Skipped missing or changed hosts and unsupported tabs.';
    } catch {
      layoutsError = 'Could not restore this workspace.';
      notice = layoutsError;
    }
  }
  function restoreLayout(layout: Layout) {
    // Existing terminals remain available; restoration never opens a transport.
    const restored = layout.tabs
      .filter((t) => {
        if (!t.host) return true;
        const endpoint = t.host;
        const live = tabs.find((tab) => tab.id === t.id);
        return (
          hosts.some((h) => sameEndpoint(h, endpoint)) &&
          (!live || (!!live.host && sameEndpoint(live.host, endpoint)))
        );
      })
      .map(
        (t) =>
          tabs.find((tab) => tab.id === t.id) ?? {
            ...t,
            host: t.host ? hosts.find((h) => h.id === t.host?.id) : undefined,
          },
      );
    tabs = [
      ...restored,
      ...tabs.filter((t) => !restored.some((r) => r.id === t.id)),
    ];
    splitTabs = layout.panes
      .filter((id) => restored.some((t) => t.id === id))
      .slice(0, 4);
    split = splitTabs.length >= 2;
    splitStacked = layout.stacked;
    splitSize = Number.isFinite(layout.size)
      ? Math.max(20, Math.min(80, layout.size))
      : 50;
    crossSize = Math.max(20, Math.min(80, layout.cross ?? 50));
    assistantOpen = layout.assistant === true;
    activateTab(
      split
        ? splitTabs.includes(layout.active)
          ? layout.active
          : splitTabs[0]
        : restored.some((t) => t.id === layout.active)
          ? layout.active
          : (restored[0]?.id ?? active),
    );
    if (restored.length < layout.tabs.length)
      notice = 'Skipped missing or changed hosts.';
    allTabs = false;
  }
  function sameEndpoint(a: Endpoint, b: Endpoint) {
    return (
      a.id === b.id &&
      a.address === b.address &&
      a.port === b.port &&
      a.username === b.username
    );
  }
  async function deleteLayout(name: string) {
    if (layoutsBusy) return;
    if (deleteCandidate !== name) {
      deleteCandidate = name;
      return;
    }
    deleteCandidate = '';
    ++layoutGeneration;
    layoutsBusy = true;
    layoutsError = '';
    try {
      const response = await request<{ layouts: Record<string, SavedLayout> }>(
        '/api/layouts',
        { method: 'POST', body: JSON.stringify({ action: 'delete', name }) },
      );
      layouts = Object.entries(response.layouts).map(([name, data]) => ({
        name,
        data,
      }));
    } catch (e) {
      layoutsError = message(e);
    } finally {
      layoutsBusy = false;
    }
  }
  const activeTab = $derived(tabs.find((t) => t.id === active));
  let tabStrip: HTMLDivElement;
  // A new terminal or file tab can land outside a narrow strip. Reveal its
  // title and close button without moving focus away from the current panel.
  $effect(() => {
    active;
    sidebarOpen;
    railPinned;
    tabStrip?.querySelector('.selected')?.scrollIntoView({
      block: 'nearest',
      inline: 'nearest',
    });
  });
  let selectedTabs = $state<string[]>([]);
  let splitTabs = $state<string[]>([]);
  let selecting = $state(false);
  const inSplit = $derived(split && splitTabs.includes(active));
  const visibleTabs = $derived(inSplit ? splitTabs : [active]);
  const exitSplit = $derived(inSplit && selectedTabs.length < 2);
  const selectedSessions = $derived(
    sessions.filter((session) => visibleTabs.includes(session.id)),
  );
  function isVisible(id: string) {
    return visibleTabs.includes(id);
  }
  function activateTab(id: string) {
    selectedTabs = [];
    selecting = false;
    active = id;
  }
  function selectTab(id: string, extend = false) {
    if (extend || selecting) {
      const current = selectedTabs.length ? selectedTabs : [active];
      if (current.includes(id))
        selectedTabs = current.filter((value) => value !== id);
      else if (current.length < 4) selectedTabs = [...current, id];
      else {
        notice =
          'Select up to four tabs for a split. Deselect a tab before adding another.';
        return;
      }
    } else selectedTabs = [];
    active = selectedTabs.at(-1) ?? id;
    allTabs = false;
  }
  function toggleSplit() {
    if (exitSplit) {
      split = false;
      activateTab(active);
      return;
    }
    const candidates =
      selectedTabs.length >= 2
        ? selectedTabs
        : activeTab?.kind === 'terminal'
          ? [
              active,
              ...sessions.filter((s) => s.id !== active).map((s) => s.id),
            ].slice(0, 2)
          : [];
    if (candidates.length < 2) {
      selecting = true;
      notice = 'Select two to four tabs, then choose Split selected tabs.';
      return;
    }
    splitTabs = candidates.slice(0, 4);
    split = true;
    activateTab(splitTabs[0]);
    splitSize = 50;
  }
  const matches = $derived(
    hosts
      .filter((h) =>
        [h.name, h.address, h.username, h.folder, ...h.tags]
          .join(' ')
          .toLowerCase()
          .includes(query.toLowerCase()),
      )
      .slice(0, 12),
  );
  async function request<T>(
    url: string,
    options: RequestInit = {},
  ): Promise<T> {
    // These can be waiting for an answer to an SSH question.
    const action =
      typeof options.body === 'string' &&
      (url === '/api/network' || url === '/api/ssh')
        ? (JSON.parse(options.body) as { action?: string }).action
        : undefined;
    const release =
      url === '/api/files' ||
      url === '/api/docker' ||
      (url === '/api/network' && action !== 'list' && action !== 'refresh') ||
      action === 'test'
        ? holdPrompts()
        : undefined;
    try {
      return await send<T>(url, options);
    } finally {
      release?.();
    }
  }
  async function send<T>(url: string, options: RequestInit): Promise<T> {
    const response = await fetch(url, {
      ...options,
      headers: {
        'X-Rs-Termix-Request': '1',
        ...(options.body ? { 'Content-Type': 'application/json' } : {}),
        ...options.headers,
        ...(token ? { Authorization: `Bearer ${token}` } : {}),
      },
    });
    if (!response.ok) {
      let message = 'Request failed',
        output: string | undefined,
        code: string | undefined,
        hostKey: unknown,
        body: { [key: string]: any } = {};
      try {
        body = await response.json();
        message = body.error || message;
        output = body.output;
        code = body.code;
        hostKey = body.hostKey;
      } catch {}
      // One warning for every tool that can meet a changed key.
      if (code === 'host-key-changed') reportChangedKey(hostKey);
      throw Object.assign(new Error(message), {
        status: response.status,
        output,
        code,
        hostKey,
        // The Network page also reads `saved`, `review`, `id` and `name`.
        body,
      });
    }
    return response.status === 204 ? (undefined as T) : response.json();
  }
  let account = $state<AccountStatus | null>(null);
  let accountPending = $state(false),
    accountError = $state('');
  let accountGeneration = $state<number | undefined>(undefined);
  let queuedSettings: AccountRequest | null = null;
  let appliedSettings = '';
  async function accountRequest(body: AccountRequest) {
    if (!runtime?.syncEnabled) return;
    if (accountPending) {
      if (body.action === 'settings') queuedSettings = body;
      return;
    }
    accountPending = true;
    accountError = '';
    try {
      const next = await request<AccountStatus>('/api/sync', {
        method: 'POST',
        body: JSON.stringify(body),
      });
      const settingsKey = JSON.stringify(next.settings);
      if (!queuedSettings && settingsKey !== appliedSettings) {
        railPinned = next.settings.railPinned;
        sidebarOpen = !narrow.matches && next.settings.sidebarOpen;
        if (!workspaceRestored) splitStacked = next.settings.splitStacked;
        sidebarWidth = next.settings.sidebarWidth;
        appliedSettings = settingsKey;
      }
      if ((accountGeneration ?? 0) !== next.generation) {
        hosts = await request<Host[]>('/api/hosts');
        await refreshLayouts();
        notice =
          'Workspace updated. Review synced scripts before running them.';
      } else if (
        active !== 'account' &&
        next.detail !== account?.detail &&
        next.detail.startsWith('Sync needs attention')
      ) {
        notice = next.detail;
      }
      accountGeneration = next.generation;
      account = next;
    } catch (e) {
      accountError = message(e);
      if (account) account = { ...account, ticket: '' };
    } finally {
      accountPending = false;
      if (queuedSettings) {
        const next = queuedSettings;
        queuedSettings = null;
        void accountRequest(next);
      }
    }
  }
  function persistSettings() {
    if (!runtime?.syncEnabled) return;
    const settings = {
      railPinned,
      sidebarOpen: narrow.matches
        ? (account?.settings.sidebarOpen ?? true)
        : sidebarOpen,
      splitStacked,
      sidebarWidth: Math.round(sidebarWidth),
    };
    appliedSettings = JSON.stringify(settings);
    void accountRequest({ action: 'settings', settings });
  }
  const downloadSupported =
    typeof window !== 'undefined' && 'showSaveFilePicker' in window;
  async function downloadDocker(file: string) {
    const picker = (
      window as unknown as {
        showSaveFilePicker: (options: {
          suggestedName: string;
        }) => Promise<{ createWritable: () => Promise<WritableStream> }>;
      }
    ).showSaveFilePicker;
    const handle = await picker.call(window, { suggestedName: file });
    const response = await fetch('/api/docker/download', {
      method: 'POST',
      headers: {
        'X-Rs-Termix-Request': '1',
        'Content-Type': 'application/json',
        ...(token ? { Authorization: `Bearer ${token}` } : {}),
      },
      body: JSON.stringify({ file }),
    });
    if (!response.ok || !response.body)
      throw new Error('Could not download image backup.');
    await response.body.pipeTo(await handle.createWritable());
  }
  // The top bar shows a VPN also before the Network page was opened.
  async function loadVpn() {
    const at = stamp();
    try {
      const { rows } = await request<NetworkListing>('/api/network', {
        method: 'POST',
        body: JSON.stringify({ action: 'list' }),
      });
      if (Array.isArray(rows)) acceptRows(at, rows);
    } catch {
      // The Network page shows what is wrong.
    }
  }
  $effect(() => {
    // Again after a sync brought other profiles.
    void accountGeneration;
    if (runtime) untrack(() => void loadVpn());
  });
  async function load() {
    loading = true;
    error = '';
    try {
      [hosts, runtime] = await Promise.all([
        request<Host[]>('/api/hosts'),
        request<RuntimeInfo>('/api/runtime'),
      ]);
      setFileTrust(!!runtime.knownHostsFile);
      if (!startupApplied) {
        if (restoreStartup) {
          try {
            const raw = localStorage.getItem(lastWorkspaceKey);
            if (raw) restoreSaved(JSON.parse(raw));
          } catch {
            layoutsError = 'Could not load the last workspace on this device.';
          }
        }
        startupApplied = true;
      }
      void refreshLayouts();
      if (runtime?.syncEnabled) void accountRequest({ action: 'status' });
    } catch (e) {
      error = message(e);
    } finally {
      loading = false;
    }
  }
  const message = (e: unknown) =>
    e instanceof Error ? e.message : 'The operation could not be completed.';
  function record(name: string, action: string, hostId?: string) {
    activity = [{ at: Date.now(), name, action, hostId }, ...activity].slice(
      0,
      50,
    );
  }
  function closeDrawer() {
    railHover = false;
    if (narrow.matches) sidebarOpen = false;
  }
  function open(kind: Tab['kind'], title: string) {
    if (!tabs.some((t) => t.id === kind))
      tabs = [...tabs, { id: kind, kind, title }];
    else tabs = tabs.map((tab) => (tab.id === kind ? { ...tab, title } : tab));
    activateTab(kind);
    closeDrawer();
    allTabs = false;
  }
  function openFiles(host: Host, startingFolder?: string) {
    const saved = hosts.find((h) => h.id === host.id);
    if (!saved) {
      error = 'Save this host before opening files.';
      return;
    }
    if (
      saved.address !== host.address ||
      saved.port !== host.port ||
      saved.username !== host.username
    ) {
      error = 'Host changed. Open Files from the updated profile.';
      return;
    }
    const id = `files-${host.id}`;
    if (!tabs.some((t) => t.id === id))
      tabs = [
        ...tabs,
        {
          id,
          kind: 'files',
          title: `Files · ${saved.name}`,
          host: { ...saved },
          startingFolder,
        },
      ];
    activateTab(id);
    closeDrawer();
  }
  function openScripts(host: Host, startingFolder?: string) {
    const id = `scripts-${host.id}`;
    const tab = tabs.find((t) => t.id === id);
    if (tab) {
      tab.startingFolder = startingFolder;
      tab.host = { ...host };
      tab.title = `Scripts · ${host.name}`;
    } else
      tabs = [
        ...tabs,
        {
          id,
          kind: 'scripts',
          host: { ...host },
          startingFolder,
          title: `Scripts · ${host.name}`,
        },
      ];
    activateTab(id);
    closeDrawer();
  }
  function runScript(host: Host, script: ScriptRun) {
    const id = crypto.randomUUID();
    // One request per click, even if the terminal component is remounted.
    let pending: ScriptRun | undefined = script;
    const takeScript = () => {
      const run = pending;
      pending = undefined;
      return run;
    };
    sessions = [
      ...sessions,
      { id, host, takeScript, quick: false, status: 'Requesting session…' },
    ];
    tabs = [...tabs, { id, kind: 'terminal', title: `${host.name} · Script` }];
    activateTab(id);
  }
  function close(id: string) {
    if (id === 'dashboard') return;
    if (id === 'projects' && projectsBlocked) {
      notice =
        'Save or discard the project draft and wait for running work before closing Projects.';
      return;
    }
    const index = tabs.findIndex((tab) => tab.id === id);
    const partner =
      split && splitTabs.includes(id)
        ? splitTabs.find((value) => value !== id)
        : undefined;
    selectedTabs = selectedTabs.filter((value) => value !== id);
    splitTabs = splitTabs.filter((value) => value !== id);
    if (id === 'import') clearImport();
    tabs = tabs.filter((tab) => tab.id !== id);
    sessions = sessions.filter((session) => session.id !== id);
    if (active === id)
      active =
        partner ||
        tabs[Math.max(0, index - 1)]?.id ||
        tabs[0]?.id ||
        'dashboard';
    if (splitTabs.length < 2) split = false;
  }
  function add(seed?: NewHost) {
    draft = seed ? { ...seed, tags: [...seed.tags] } : emptyHost();
    editing = null;
    draftVersion++;
    open('manage', 'Add host');
  }
  function edit(host: Host) {
    draft = { ...host, tags: [...host.tags] };
    editing = host.id;
    draftVersion++;
    open('manage', 'Edit host');
  }
  // Saves and keeps the editor open; the form decides what happens next.
  async function save(host: HostWrite): Promise<SaveResult> {
    busy = true;
    error = '';
    const id = editing,
      version = draftVersion;
    try {
      const { notice: warning, ...result } = await request<Host>(
        id ? `/api/hosts/${encodeURIComponent(id)}` : '/api/hosts',
        { method: id ? 'PUT' : 'POST', body: JSON.stringify(host) },
      );
      hosts = id
        ? hosts.map((h) => (h.id === id ? result : h))
        : [...hosts, result];
      record(
        result.name,
        id ? 'Profile updated' : 'Profile created',
        result.id,
      );
      notice = warning || (id ? 'Host updated' : 'Host added');
      if (version === draftVersion) {
        editing = result.id;
        draft = { ...result, tags: [...result.tags] };
        tabs = tabs.map((t) =>
          t.id === 'manage' ? { ...t, title: 'Edit host' } : t,
        );
      }
      return { host: result };
    } catch (e) {
      const code = (e as { code?: string }).code;
      // The form shows a wrong passphrase beside its field.
      if (code !== 'bad-passphrase') error = message(e);
      return { error: message(e), code };
    } finally {
      busy = false;
    }
  }
  function saved(host: Host, connectNow: boolean) {
    close('manage');
    mode = 'hosts';
    if (!connectNow) return;
    // The destination was typed just now, so it needs no review.
    closeDrawer();
    openTerminal(host, false);
  }
  async function forgetSecret(kind: 'password' | 'passphrase') {
    const id = editing;
    if (!id) return;
    await request('/api/ssh', {
      method: 'POST',
      body: JSON.stringify({ action: 'forgetSecret', hostId: id, kind }),
    });
    const key = kind === 'password' ? 'savedPassword' : 'savedPassphrase';
    hosts = hosts.map((h) => (h.id === id ? { ...h, [key]: false } : h));
    if (editing === id) draft = { ...draft, [key]: false };
  }
  async function pin(host: Host) {
    try {
      const result = await request<Host>(
        `/api/hosts/${encodeURIComponent(host.id)}`,
        {
          method: 'PUT',
          body: JSON.stringify({ ...host, pinned: !host.pinned }),
        },
      );
      hosts = hosts.map((h) => (h.id === host.id ? result : h));
    } catch (e) {
      error = message(e);
    }
  }
  async function remove() {
    if (!deleting) return;
    busy = true;
    try {
      const host = deleting;
      await request(`/api/hosts/${encodeURIComponent(host.id)}`, {
        method: 'DELETE',
      });
      hosts = hosts.filter((h) => h.id !== host.id);
      record(host.name, 'Profile deleted', host.id);
      deleting = null;
      notice = 'Profile deleted';
    } catch (e) {
      error = message(e);
    } finally {
      busy = false;
    }
  }
  // The destination each saved host last connected to from this browser.
  const trustedKey = 'termix-connected-destinations';
  const destination = (h: Host) =>
    JSON.stringify([h.username, h.address, h.port]);
  function connected(): Record<string, string> {
    try {
      return JSON.parse(localStorage.getItem(trustedKey) || '{}') ?? {};
    } catch {
      return {};
    }
  }
  function remember(host: Host) {
    try {
      localStorage.setItem(
        trustedKey,
        JSON.stringify({ ...connected(), [host.id]: destination(host) }),
      );
    } catch {}
  }
  const moved = (host: Host) => {
    const last = connected()[host.id];
    return !!last && last !== destination(host);
  };
  function connect(
    host: Host,
    quick = false,
    directory?: string,
    restoredId?: string,
  ) {
    closeDrawer();
    // First use and changed keys are asked about by the SSH engine itself.
    if (quick || moved(host))
      confirmation = { host, quick, directory, restoredId };
    else openTerminal(host, quick, directory, restoredId);
  }
  function quick(host: NewHost) {
    connect({ ...host, id: `quick-${crypto.randomUUID()}` }, true);
  }
  function confirmConnect() {
    if (!confirmation) return;
    const { host, quick, directory, restoredId } = confirmation;
    confirmation = null;
    openTerminal(host, quick, directory, restoredId);
  }
  function openTerminal(
    host: Host,
    quick: boolean,
    directory?: string,
    restoredId?: string,
  ) {
    if (
      restoredId &&
      (!hosts.some((h) => sameEndpoint(h, host)) ||
        !tabs.some((t) => t.id === restoredId))
    ) {
      error = 'Host changed. Reopen the terminal from the current profile.';
      return;
    }
    const id = restoredId ?? crypto.randomUUID();
    sessions = [
      ...sessions,
      { id, host, quick, directory, status: 'Requesting session…' },
    ];
    if (!restoredId)
      tabs = [
        ...tabs,
        {
          id,
          kind: 'terminal',
          host: quick ? undefined : { ...host },
          title: directory
            ? `${host.name || host.address} · ${directory.split('/').filter(Boolean).at(-1) || '/'}`
            : host.name || host.address,
        },
      ];
    activateTab(id);
    closeDrawer();
    record(
      host.name || host.address,
      'Terminal requested',
      quick ? undefined : host.id,
    );
  }
  // A session with a remote shell that would be lost.
  const isLive = (s: Session) =>
    s.status === 'Terminal open' || s.status === 'Reconnecting…';
  let closing = $state<Session | null>(null);
  function requestClose(id: string) {
    const session = sessions.find((s) => s.id === id);
    if (session && isLive(session)) closing = session;
    else close(id);
  }
  function confirmClose() {
    if (closing) close(closing.id);
    closing = null;
  }
  function beforeUnload(event: BeforeUnloadEvent) {
    if (!sessions.some(isLive)) return;
    event.preventDefault();
    event.returnValue = '';
  }
  const tabStates: Record<string, string> = {
    'Requesting session…': 'connecting',
    'Opening terminal…': 'connecting',
    'Terminal open': 'connected',
    'Reconnecting…': 'reconnecting',
  };
  function tabState(id: string) {
    const session = sessions.find((s) => s.id === id);
    return session ? (tabStates[session.status ?? ''] ?? 'closed') : undefined;
  }
  function clearImport() {
    importGeneration++;
    importBody = '';
    preview = null;
    importError = '';
  }
  async function readImport(file?: File) {
    if (importBusy) return;
    clearImport();
    if (!file) return;
    if (file.size > 16 * 1024 * 1024) {
      importError = 'Choose a JSON export no larger than 16 MiB.';
      return;
    }
    const generation = importGeneration;
    importBusy = true;
    try {
      const body = await file.text();
      const result = await request<Preview>(
        `/api/import/termix?apply=false&include_keys=${includeKeys}`,
        {
          method: 'POST',
          body,
        },
      );
      if (generation === importGeneration) {
        importBody = body;
        preview = result;
      }
    } catch (e) {
      if (generation === importGeneration) importError = message(e);
    } finally {
      importBusy = false;
    }
  }
  async function applyImport() {
    const body = importBody;
    clearImport();
    importBusy = true;
    try {
      const result = await request<Preview>(
        `/api/import/termix?apply=true&include_keys=${includeKeys}`,
        {
          method: 'POST',
          body,
        },
      );
      if (!result.applied)
        throw new Error(
          'Import was not applied. Select your export to review it again.',
        );
      await load();
      record('Termix import', `${result.hosts.length} profiles imported`);
      notice = includeKeys
        ? `Imported ${result.hosts.length} profiles · Attached ${(result.keys_new ?? 0) + (result.keys_matching ?? 0)} SSH keys · ${result.keys_unavailable ?? 0} unavailable`
        : 'Import complete';
      close('import');
    } catch (e) {
      importError = message(e);
    } finally {
      importBusy = false;
    }
  }
  function chooseMode(next: SidebarMode) {
    mode = next;
    setSidebar(true);
  }
  function searchHosts() {
    chooseMode('hosts');
    requestAnimationFrame(() =>
      document.getElementById('host-search')?.focus(),
    );
  }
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
            ((cross ? !splitStacked : splitStacked)
              ? event.clientY - bounds.top
              : event.clientX - bounds.left)) /
            ((cross ? !splitStacked : splitStacked)
              ? bounds.height
              : bounds.width),
        ),
      );
      if (cross) crossSize = size;
      else splitSize = size;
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
  function resizeSidebar(e: PointerEvent) {
    const start = e.clientX,
      width = sidebarWidth;
    const move = (event: PointerEvent) =>
      (sidebarWidth = Math.max(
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
  function focusDialog(node: HTMLElement) {
    const previous = document.activeElement as HTMLElement;
    queueMicrotask(() =>
      (
        node.querySelector<HTMLElement>('[data-autofocus]') ??
        node.querySelector<HTMLElement>('input,button,textarea')
      )?.focus(),
    );
    const trap = (e: KeyboardEvent) => {
      if (e.key !== 'Tab') return;
      const items = [
        ...node.querySelectorAll<HTMLElement>(
          'button:not(:disabled),input,textarea,[tabindex="0"]',
        ),
      ];
      const first = items[0],
        last = items.at(-1);
      if (e.shiftKey && document.activeElement === first) {
        e.preventDefault();
        last?.focus();
      } else if (!e.shiftKey && document.activeElement === last) {
        e.preventDefault();
        first?.focus();
      }
    };
    node.addEventListener('keydown', trap);
    return () => {
      node.removeEventListener('keydown', trap);
      previous?.focus();
    };
  }
  let paletteIndex = $state(0);
  const actions = [
    {
      icon: FolderGit2,
      name: 'Projects · Terraform & Ansible',
      run: () => open('projects', 'Projects'),
    },
    { icon: Plus, name: 'Add host', run: () => add() },
    { icon: Zap, name: 'Quick Connect', run: () => chooseMode('quick') },
    {
      icon: Import,
      name: 'Import from Termix',
      run: () => open('import', 'Import'),
    },
    {
      icon: Container,
      name: 'Docker · Containers, images & backups',
      run: () => open('docker', 'Docker'),
    },
    { icon: Bot, name: 'Ask assistant', run: () => (assistantOpen = true) },
    {
      icon: NetworkIcon,
      name: 'Network · SSH tunnels & VPN',
      run: () => open('network', 'Network'),
    },
    {
      icon: ShieldCheck,
      name: 'GitHub account & sync',
      run: () => open('account', 'Account & sync'),
    },
  ];
  const paletteActions = $derived(
    actions.filter((action) =>
      action.name.toLowerCase().includes(query.toLowerCase()),
    ),
  );
  $effect(() => {
    query;
    paletteIndex = 0;
  });
  $effect(() => {
    if (notice) {
      const timer = setTimeout(() => (notice = ''), 4500);
      return () => clearTimeout(timer);
    }
  });
  function choosePalette(index: number) {
    palette = false;
    if (index < matches.length) connect(matches[index]);
    else paletteActions[index - matches.length]?.run();
  }
  function paletteKeyboard(e: KeyboardEvent) {
    const count = matches.length + paletteActions.length;
    if (!count) return;
    if (e.key === 'ArrowDown' || e.key === 'ArrowUp') {
      e.preventDefault();
      paletteIndex =
        (paletteIndex + (e.key === 'ArrowDown' ? 1 : -1) + count) % count;
      document
        .querySelector(`[data-palette-index="${paletteIndex}"]`)
        ?.scrollIntoView({ block: 'nearest' });
    } else if (e.key === 'Enter') {
      e.preventDefault();
      choosePalette(paletteIndex);
    }
  }
  function tabKeyboard(e: KeyboardEvent) {
    if (!['ArrowLeft', 'ArrowRight', 'Home', 'End'].includes(e.key)) return;
    e.preventDefault();
    const index = tabs.findIndex((t) => t.id === active);
    const next =
      e.key === 'Home'
        ? 0
        : e.key === 'End'
          ? tabs.length - 1
          : (index + (e.key === 'ArrowRight' ? 1 : -1) + tabs.length) %
            tabs.length;
    selectTab(tabs[next].id, e.shiftKey);
    requestAnimationFrame(() =>
      document
        .querySelector<HTMLButtonElement>(`[data-tab="${active}"] [role="tab"]`)
        ?.focus(),
    );
  }
  onMount(() => {
    load();
    const accountTimer = setInterval(() => {
      if (
        runtime?.syncEnabled &&
        (account?.automatic ||
          account?.code ||
          account?.busy ||
          isVisible('account'))
      )
        void accountRequest({ action: 'status' });
    }, 5000);
    let shift = 0;
    const keyboard = (e: KeyboardEvent) => {
      const target = e.target as HTMLElement;
      const terminal = target?.closest('.xterm');
      const typing = target?.closest(
        'input,textarea,[contenteditable="true"],.xterm',
      );
      const dialog = confirmation || deleting || closing || help;
      if (e.key === 'Escape') {
        railHover = false;
        if (palette) {
          palette = false;
          return;
        }
        palette = false;
        help = false;
        confirmation = null;
        deleting = null;
        closing = null;
        allTabs = false;
        selecting = false;
        selectedTabs = [];
        if (active === 'import') clearImport();
        closeDrawer();
        return;
      }
      if (dialog || terminal) return;
      if ((e.ctrlKey || e.metaKey) && e.key.toLowerCase() === 'k') {
        e.preventDefault();
        palette = !palette;
        query = '';
      } else if (e.key === 'Shift' && !typing) {
        if (Date.now() - shift < 350) {
          palette = true;
          query = '';
        }
        shift = Date.now();
      } else if (e.key === '/' && !typing && !palette) {
        e.preventDefault();
        searchHosts();
      }
    };
    const dismissPreview = () => (railHover = false);
    const dismissTabs = (event: PointerEvent | FocusEvent) => {
      // Shift+click is not a double-Shift palette gesture.
      if (event.type === 'pointerdown') shift = 0;
      if (
        allTabs &&
        event.target instanceof Element &&
        !event.target.closest('.all-tabs, .tab-picker')
      )
        allTabs = false;
    };
    let wideSidebar: boolean | undefined;
    const resizeLayout = () => {
      dismissPreview();
      // Keep account approvals accessible while resizing without changing
      // drawer behavior in other tools such as Quick Connect.
      if (narrow.matches && isVisible('account')) {
        wideSidebar = sidebarOpen;
        closeDrawer();
      } else if (!narrow.matches && wideSidebar !== undefined) {
        sidebarOpen = account?.settings.sidebarOpen ?? wideSidebar;
        wideSidebar = undefined;
      }
    };
    window.addEventListener('keydown', keyboard);
    window.addEventListener('blur', dismissPreview);
    window.addEventListener('pointerdown', dismissTabs);
    window.addEventListener('focusin', dismissTabs);
    narrow.addEventListener('change', resizeLayout);
    return () => {
      clearInterval(accountTimer);
      window.removeEventListener('keydown', keyboard);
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
      'rail-pinned': railPinned,
      'assistant-open': assistantOpen,
      'assistant-wide': assistantWide,
    },
  ]}
  style={`--sidebar-width:${sidebarOpen ? sidebarWidth : 0}px; --panel-width:${sidebarWidth}px`}
>
  <nav
    class={['rail', { expanded: railHover }]}
    aria-label="Workspace navigation"
    onpointerenter={enterRail}
    onpointerleave={leaveRail}
  >
    <button
      title="Search hosts (/)"
      aria-label="Search hosts"
      onclick={searchHosts}
    >
      <Search /><span>Search hosts <kbd>/</kbd></span>
    </button>
    <div class="rail-divider"></div>
    <button
      class={{ active: mode === 'hosts' && sidebarVisible }}
      aria-label="Hosts"
      onclick={() => chooseMode('hosts')}
    >
      <Server /><span>Hosts</span>
    </button>
    <button
      class={{ active: mode === 'connections' && sidebarVisible }}
      aria-label="Connections"
      onclick={() => chooseMode('connections')}
    >
      <Plug /><span>Connections</span>
    </button>
    <button
      class={{ active: mode === 'quick' && sidebarVisible }}
      aria-label="Quick Connect"
      onclick={() => chooseMode('quick')}
    >
      <Zap /><span>Quick Connect</span>
    </button>
    <div class="rail-divider"></div>
    <button
      class={{ active: active === 'manage' }}
      aria-label="Add host"
      onclick={() => add()}
    >
      <Settings2 /><span>Manage hosts</span>
    </button><button
      aria-label="Import"
      class={{ active: active === 'import' }}
      onclick={() => open('import', 'Import')}
    >
      <Import /><span>Import from Termix</span>
    </button><button
      aria-label="Ask assistant"
      class={{ active: assistantOpen }}
      onclick={() => (assistantOpen = true)}
    >
      <Bot /><span>Assistant</span>
    </button>
    <button
      aria-label="Network"
      class={{ active: active === 'network' }}
      onclick={() => open('network', 'Network')}
    >
      <NetworkIcon /><span>Network · Tunnels & VPN</span>
    </button>
    <button
      aria-label="Projects"
      class={{ active: active === 'projects' }}
      onclick={() => open('projects', 'Projects')}
    >
      <FolderGit2 /><span>Projects</span>
    </button>
    <button
      aria-label="Docker"
      class={{ active: active === 'docker' }}
      onclick={() => open('docker', 'Docker')}
    >
      <Container /><span>Docker</span>
    </button>
    <button
      aria-label="GitHub account & sync"
      class={{ active: active === 'account' }}
      onclick={() => {
        open('account', 'Account & sync');
        void accountRequest({ action: 'status' });
      }}
    >
      <ShieldCheck /><span>Account & sync</span>
    </button>
    <div class="rail-spacer"></div>
    <button
      class="rail-pin"
      aria-label={railPinned ? 'Unpin navigation' : 'Pin navigation'}
      aria-pressed={railPinned}
      onclick={() => {
        railPinned = !railPinned;
        persistSettings();
        railHover = false;
      }}
    >
      {#if railPinned}<PinOff />{:else}<Pin />{/if}
      <span>{railPinned ? 'Unpin navigation' : 'Pin navigation'}</span>
    </button>
    <button
      aria-label="Command palette"
      onclick={() => {
        palette = true;
        query = '';
      }}
    >
      <Command /><span>Command palette <kbd>⌃K</kbd></span>
    </button><button aria-label="Help" onclick={() => (help = true)}>
      <CircleHelp /><span>Help & shortcuts</span>
    </button>
  </nav>
  {#if sidebarOpen}<button
      class="drawer-backdrop"
      aria-label="Close sidebar"
      onclick={() => (sidebarOpen = false)}
    ></button>{/if}
  <aside
    class={['sidebar', { collapsed: !sidebarVisible, preview: sidebarPreview }]}
    id="connection-sidebar"
    onpointerleave={leaveRail}
    aria-label="Connection sidebar"
    inert={!sidebarVisible}
    aria-hidden={!sidebarVisible}
  >
    <Sidebar
      {mode}
      {hosts}
      {sessions}
      busy={busy || loading}
      preview={sidebarPreview}
      oncollapse={() => setSidebar(!sidebarOpen)}
      onreset={() => {
        sidebarWidth = 290;
        persistSettings();
      }}
      onadd={add}
      onedit={edit}
      onfiles={openFiles}
      onscripts={openScripts}
      onpin={pin}
      ondelete={(h) => (deleting = h)}
      onconnect={(h) => connect(h)}
      onquick={quick}
      onimport={() => open('import', 'Import')}
      onselect={(id) => {
        activateTab(id);
        closeDrawer();
      }}
      onclose={close}
    />
  </aside>
  {#if sidebarOpen}<div
      class="sidebar-resizer"
      role="slider"
      aria-valuemin="230"
      aria-valuemax="460"
      aria-valuenow={sidebarWidth}
      aria-label="Resize sidebar"
      aria-orientation="horizontal"
      tabindex="0"
      onpointerdown={resizeSidebar}
      onkeydown={(e) => {
        if (e.key === 'ArrowLeft')
          sidebarWidth = Math.max(230, sidebarWidth - 10);
        if (e.key === 'ArrowRight')
          sidebarWidth = Math.min(460, sidebarWidth + 10);
        if (['ArrowLeft', 'ArrowRight'].includes(e.key)) persistSettings();
      }}
    ></div>{/if}
  <main class="main-workspace">
    <div
      class="workspace-tabs"
      role="tablist"
      aria-multiselectable="true"
      aria-label="Workspace tabs"
    >
      {#if !sidebarOpen}<button
          class="icon-button sidebar-toggle"
          aria-label="Open sidebar"
          title="Open sidebar"
          aria-controls="connection-sidebar"
          aria-expanded={sidebarVisible}
          onclick={() => setSidebar(true)}
        >
          <PanelLeft />
        </button>{/if}
      <div class="tab-scroll" bind:this={tabStrip}>
        {#each tabs as tab (tab.id)}<div
            class={[
              'workspace-tab',
              {
                selected: active === tab.id,
                'multi-selected':
                  selectedTabs.includes(tab.id) ||
                  (inSplit && isVisible(tab.id)),
              },
            ]}
            data-tab={tab.id}
            role="presentation"
            draggable="true"
            ondragstart={() => (draggedTab = tab.id)}
            ondragend={() => (draggedTab = '')}
            ondragover={(event) => event.preventDefault()}
            ondrop={(event) => {
              event.preventDefault();
              moveTab(
                draggedTab,
                tabs.findIndex((t) => t.id === tab.id) -
                  tabs.findIndex((t) => t.id === draggedTab),
              );
              draggedTab = '';
            }}
          >
            <button
              role="tab"
              title={`${tab.title}${tabState(tab.id) ? ` · ${tabState(tab.id)}` : ''} · Shift+click to split · Alt+arrows to reorder`}
              aria-label={tab.title}
              onkeydown={(event) => {
                if (
                  event.altKey &&
                  ['ArrowLeft', 'ArrowRight'].includes(event.key)
                ) {
                  event.preventDefault();
                  moveTab(tab.id, event.key === 'ArrowLeft' ? -1 : 1);
                } else tabKeyboard(event);
              }}
              aria-selected={isVisible(tab.id) || selectedTabs.includes(tab.id)}
              aria-controls={`panel-${tab.id}`}
              onclick={(event) => selectTab(tab.id, event.shiftKey)}
            >
              {#if tab.kind === 'dashboard'}<LayoutGrid
                />{:else if tab.kind === 'terminal' || tab.kind === 'scripts'}<TerminalIcon
                />{:else if tab.kind === 'manage'}<Settings2
                />{:else if tab.kind === 'import'}<Import
                />{:else if tab.kind === 'network'}<NetworkIcon
                />{:else if tab.kind === 'docker'}<Container
                />{:else if tab.kind === 'projects'}<FolderGit2
                />{:else if tab.kind === 'account'}<ShieldCheck
                />{:else if tab.kind === 'files'}<FolderOpen />{:else}<Bot
                />{/if}<span>{tab.title}</span>{#if tabState(tab.id)}<i
                  class="tab-state"
                  data-state={tabState(tab.id)}
                  aria-hidden="true"
                ></i>{/if}
            </button>{#if tab.id !== 'dashboard'}<button
                class="close-tab"
                title={`Close ${tab.title}`}
                aria-label={`Close ${tab.title} tab`}
                onclick={() => requestClose(tab.id)}
              >
                <X />
              </button>{/if}
          </div>{/each}
      </div>
      <div class="tab-tools">
        {#if selectedTabs.length || selecting}<span
            class="selection-count"
            role="status"
            title="Shift+click or use Select multiple tabs to choose up to four panes"
          >
            {selectedTabs.length}/4 selected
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
          class="header-shortcut"
          title={runtime?.aiConfigured
            ? 'AI assistant ready'
            : 'Configure AI assistant'}
          aria-label="Open AI assistant"
          aria-expanded={assistantOpen}
          onclick={() => (assistantOpen = !assistantOpen)}
        >
          <Bot /><span>AI</span><i class={{ ready: runtime?.aiConfigured }}></i>
        </button>
        <button
          class="header-shortcut"
          title={account?.detail || 'Account & sync'}
          aria-label="Open account and login"
          onclick={() => open('account', 'Account & sync')}
        >
          <ShieldCheck /><span>{account?.login || 'Sign in'}</span><i
            class={{ ready: !!account?.login }}
          ></i>
        </button>
        <button
          class="icon-button"
          title="Select tabs for split"
          aria-label="Select multiple tabs"
          aria-pressed={selecting}
          onclick={() => {
            selecting = !selecting;
            if (!selecting) selectedTabs = [];
          }}
        >
          <LayoutGrid />
        </button>
        <button
          class="icon-button"
          aria-label={exitSplit
            ? 'Exit split view'
            : selectedTabs.length >= 2
              ? 'Split selected tabs'
              : activeTab?.kind === 'terminal'
                ? 'Split two sessions'
                : 'Select tabs to split'}
          title={exitSplit
            ? 'Exit split view'
            : 'Split selected tabs (Shift+click to select up to four)'}
          aria-pressed={inSplit}
          onclick={toggleSplit}
        >
          <Columns2 />
        </button>{#if inSplit}<button
            class="icon-button split-orientation"
            title={splitStacked ? 'Arrange side by side' : 'Stack panes'}
            aria-label={splitStacked
              ? splitTabs.every((id) =>
                  sessions.some((session) => session.id === id),
                )
                ? 'Arrange terminals side by side'
                : 'Arrange panes side by side'
              : splitTabs.every((id) =>
                    sessions.some((session) => session.id === id),
                  )
                ? 'Stack terminals'
                : 'Stack panes'}
            onclick={() => {
              workspaceRestored = false;
              splitStacked = !splitStacked;
              persistSettings();
              splitSize = 50;
            }}
          >
            {#if splitStacked}<Columns2 />{:else}<Rows2 />{/if}
          </button>{/if}<button
          class="icon-button tab-picker"
          title="All tabs and saved layouts"
          aria-label="All tabs"
          aria-expanded={allTabs}
          onclick={() => {
            allTabs = !allTabs;
            deleteCandidate = '';
            if (allTabs) void refreshLayouts();
          }}
        >
          <span>Layouts</span><ChevronDown />
        </button>
      </div>
      {#if allTabs}<div class="all-tabs" role="group" aria-label="Open tabs">
          <div class="layout-heading"><LayoutGrid /> Workspace layouts</div>
          <form
            class="layout-save"
            onsubmit={(event) => {
              event.preventDefault();
              if (layoutName.trim()) void saveLayout();
            }}
          >
            <input
              aria-label="Layout name"
              placeholder="Name this layout"
              bind:value={layoutName}
              maxlength="96"
            />
            <button
              type="submit"
              class="primary"
              disabled={!layoutName.trim() || layoutsBusy}
            >
              Save layout
            </button>
          </form>
          <small class="layout-hint">
            Reuse a name to update its layout. GitHub sync includes named
            layouts when enabled.
          </small>
          {#if layoutsError}<p role="alert">{layoutsError}</p>{/if}
          {#if layoutsBusy}<p role="status">Loading layouts…</p>{/if}
          {#each layouts as layout}<div class="layout-row">
              <button
                aria-label={`Restore ${layout.name}`}
                onclick={() => restoreSaved(layout.data)}
              >
                <span>{layout.name}</span><small>Restore</small>
              </button><button
                aria-label={deleteCandidate === layout.name
                  ? `Confirm delete ${layout.name}`
                  : `Delete layout ${layout.name}`}
                disabled={layoutsBusy}
                class={{ danger: deleteCandidate === layout.name }}
                onclick={() => deleteLayout(layout.name)}
              >
                {#if deleteCandidate === layout.name}Confirm{:else}Delete{/if}
              </button>
            </div>{/each}
          <label class="startup-restore">
            <input
              type="checkbox"
              checked={restoreStartup}
              onchange={(event) =>
                setStartupRestore(event.currentTarget.checked)}
            />Restore last workspace on startup
          </label>
          <small class="layout-hint">
            Startup restore stays on this browser. Connections wait for you.
          </small>
          <div class="layout-heading">Open tabs</div>
          {#each tabs as tab}<div class="layout-row">
              <button
                aria-current={active === tab.id ? 'page' : undefined}
                onclick={(event) => selectTab(tab.id, event.shiftKey)}
              >
                <span>{tab.title}</span>{#if active === tab.id}<small>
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
              </button>
            </div>{/each}
        </div>{/if}
    </div>
    {#if error}<div class="app-error" role="alert">
        {error}<button onclick={() => (error = '')} aria-label="Dismiss error">
          <X />
        </button>
      </div>{/if}
    {#if notice}<div class="app-notice" role="status">
        {notice}<button
          onclick={() => (notice = '')}
          aria-label="Dismiss notification"
        >
          <X />
        </button>
      </div>{/if}
    <div
      class={[
        'workspace-content',
        {
          'pane-split': inSplit,
          stacked: splitStacked,
          'two-panes': visibleTabs.length === 2,
          'three-panes': visibleTabs.length === 3,
          'four-panes': visibleTabs.length === 4,
        },
      ]}
      style={`--pane-count:${visibleTabs.length};--split-size:${splitSize}%;--cross-size:${crossSize}%`}
    >
      {#each tabs.filter((t) => t.kind === 'account') as tab (tab.id)}
        <div
          id={`panel-${tab.id}`}
          style:order={visibleTabs.indexOf(tab.id)}
          data-lead={visibleTabs[0] === tab.id}
          class={['workspace-panel', { hidden: !isVisible('account') }]}
          role="tabpanel"
          aria-label="Account & sync"
        >
          {#await accountComponent()}
            <p role="status">Loading Account & sync…</p>
          {:then module}
            <module.default
              enabled={runtime?.syncEnabled ?? false}
              status={account}
              pending={accountPending}
              error={accountError}
              send={accountRequest}
            />
          {:catch}
            <p role="alert">Could not load Account & sync.</p>
          {/await}
        </div>
      {/each}
      <div
        id="panel-dashboard"
        style:order={visibleTabs.indexOf('dashboard')}
        data-lead={visibleTabs[0] === 'dashboard'}
        class={['workspace-panel', { hidden: !isVisible('dashboard') }]}
        role="tabpanel"
        aria-label="Dashboard"
      >
        <Dashboard
          {hosts}
          {sessions}
          {activity}
          {runtime}
          onadd={() => add()}
          onimport={() => open('import', 'Import')}
          onquick={() => chooseMode('quick')}
          onconnect={(h) => connect(h)}
          onfiles={openFiles}
          onscripts={openScripts}
          onedit={edit}
          onclear={() => (activity = [])}
          onhelp={() => (help = true)}
        />
      </div>
      {#each tabs.filter((t) => t.kind === 'projects') as tab (tab.id)}
        <div
          id={`panel-${tab.id}`}
          style:order={visibleTabs.indexOf(tab.id)}
          data-lead={visibleTabs[0] === tab.id}
          class={['workspace-panel', { hidden: !isVisible(tab.id) }]}
          role="tabpanel"
          aria-label="Projects"
        >
          {#if !runtime?.projectsEnabled}<section class="flow-card">
              <h1>Projects access is off</h1>
              <p>
                Start this runtime with <code>
                  rs-termix serve --enable-projects
                </code> to edit and run Terraform and Ansible projects.
              </p>
            </section>
          {:else}{#await projectsComponent()}<p role="status">
                Loading projects…
              </p>{:then module}<module.default
                {request}
                onstate={(blocked) => (projectsBlocked = blocked)}
                onprepare={(draft) => {
                  prompt = prompt ? prompt + '\n\n' + draft : draft;
                  assistantOpen = true;
                }}
              />{:catch}<p role="alert">
                Could not load Projects.
              </p>{/await}{/if}
        </div>
      {/each}
      {#each tabs.filter((t) => t.kind === 'docker') as tab (tab.id)}
        <div
          id={`panel-${tab.id}`}
          style:order={visibleTabs.indexOf(tab.id)}
          data-lead={visibleTabs[0] === tab.id}
          class={['workspace-panel', { hidden: !isVisible(tab.id) }]}
          role="tabpanel"
          aria-label="Docker"
        >
          {#if !runtime?.dockerEnabled}
            <section class="flow-card">
              <h1>Docker access is off</h1>
              <p>
                Docker can control this machine and saved SSH servers. To enable
                it, start the local runtime with <code>
                  rs-termix serve --enable-docker
                </code> and open the new private link.
              </p>
            </section>
          {:else}
            {#await dockerComponent()}<p role="status">
                Loading Docker…
              </p>{:then module}<module.default
                ondownload={downloadSupported ? downloadDocker : undefined}
                {hosts}
                {request}
                visible={isVisible(tab.id)}
                onprepare={(draft: string) => {
                  prompt = prompt ? prompt + '\n\n' + draft : draft;
                  assistantOpen = true;
                }}
              />{:catch}<p role="alert">
                Could not load Docker. Reopen the tab to retry.
              </p>{/await}
          {/if}
        </div>
      {/each}
      {#each tabs.filter((t) => t.kind === 'network') as tab (tab.id)}<div
          id={`panel-${tab.id}`}
          style:order={visibleTabs.indexOf(tab.id)}
          data-lead={visibleTabs[0] === tab.id}
          class={['workspace-panel', { hidden: !isVisible(tab.id) }]}
          role="tabpanel"
          aria-label="Network"
        >
          {#await networkComponent()}<p role="status">
              Loading Network…
            </p>{:then module}<module.default
              refresh={accountGeneration}
              {hosts}
              {request}
              visible={isVisible(tab.id)}
            />{:catch}<p role="alert">
              Could not load Network. Reopen the tab to retry.
            </p>{/await}
        </div>{/each}
      {#each tabs.filter((t) => t.kind === 'scripts') as tab (tab.id)}
        <div
          id={`panel-${tab.id}`}
          style:order={visibleTabs.indexOf(tab.id)}
          data-lead={visibleTabs[0] === tab.id}
          class={['workspace-panel', { hidden: !isVisible(tab.id) }]}
          role="tabpanel"
          aria-label={tab.title}
        >
          {#if tab.host}{#key JSON.stringify( [tab.host.address, tab.host.username, tab.host.port] )}<Scripts
                refresh={accountGeneration}
                host={tab.host}
                startingFolder={tab.startingFolder}
                {hosts}
                {request}
                enabled={runtime?.terminalEnabled ?? false}
                visible={isVisible(tab.id)}
                onrun={runScript}
              />{/key}{/if}
        </div>
      {/each}
      {#each tabs.filter((t) => t.kind === 'files') as tab (tab.id)}
        <div
          id={`panel-${tab.id}`}
          style:order={visibleTabs.indexOf(tab.id)}
          data-lead={visibleTabs[0] === tab.id}
          class={['workspace-panel', { hidden: !isVisible(tab.id) }]}
          role="tabpanel"
          aria-label={tab.title}
        >
          {#if tab.host}<Files
              refresh={accountGeneration}
              onterminal={(host, directory) => connect(host, false, directory)}
              onscripts={openScripts}
              host={tab.host}
              startingFolder={tab.startingFolder}
              {hosts}
              enabled={runtime?.terminalEnabled ?? false}
              {request}
            />{/if}
        </div>
      {/each}
      {#if tabs.some((t) => t.id === 'manage')}<div
          id="panel-manage"
          style:order={visibleTabs.indexOf('manage')}
          data-lead={visibleTabs[0] === 'manage'}
          class={['workspace-panel', { hidden: !isVisible('manage') }]}
          role="tabpanel"
          aria-label="Manage host"
        >
          {#key draftVersion}<Manage
              {draft}
              editing={!!editing}
              {busy}
              keyring={runtime?.keyringAvailable ?? false}
              {request}
              onsave={save}
              onsaved={saved}
              onforget={forgetSecret}
              oncancel={() => close('manage')}
            />{/key}
        </div>{/if}
      {#if tabs.some((t) => t.id === 'import')}<div
          id="panel-import"
          style:order={visibleTabs.indexOf('import')}
          data-lead={visibleTabs[0] === 'import'}
          class={[
            'workspace-panel',
            'flow-panel',
            { hidden: !isVisible('import') },
          ]}
          role="tabpanel"
          aria-label="Import"
        >
          <div class="flow-heading">
            <Import />
            <div>
              <h1>Import from Termix</h1>
              <p>Review profiles before adding them to this workspace.</p>
            </div>
          </div>
          <div class="flow-card">
            <h2>Choose an export</h2>
            <p>
              Use host JSON or a plaintext Termix user export up to 16 MiB.
              Passwords and unsupported fields are excluded. If a key is
              omitted, open Edit Host to attach it before connecting.
            </p>
            <label>
              <input
                type="checkbox"
                bind:checked={includeKeys}
                disabled={importBusy}
                onchange={clearImport}
              /> Include supported SSH private keys from this export (stored locally)
            </label>
            <p class="muted">
              For already imported hosts, this can attach a missing key to an
              identical endpoint. Existing keys stay unchanged. Select your
              export again after changing this option.
            </p>
            <label
              class="drop-zone"
              ondragover={(e) => e.preventDefault()}
              ondrop={(e) => {
                e.preventDefault();
                readImport(e.dataTransfer?.files[0]);
              }}
            >
              <Import /><strong>Drop a JSON export here</strong><span>
                Browse files
              </span><input
                type="file"
                accept=".json,application/json"
                aria-label="Choose Termix JSON export"
                disabled={importBusy}
                onchange={(e) => readImport(e.currentTarget.files?.[0])}
              />
            </label>{#if importBusy}<p class="inline-loading" role="status">
                <LoaderCircle />Processing export…
              </p>{/if}{#if importError}<div class="error" role="alert">
                {importError}
              </div>{/if}{#if preview}<div class="preview-summary">
                <h2>
                  {preview.hosts.length}
                  {preview.hosts.length === 1 ? 'profile' : 'profiles'} ready
                </h2>
                <span>{preview.skipped} skipped</span>
                {#if includeKeys}<p>
                    {preview.keys_new ?? 0} keys for new hosts · {preview.keys_matching ??
                      0} missing keys for existing hosts · {preview.keys_unavailable ??
                      0} unavailable · {preview.keys_existing ?? 0} already attached
                  </p>{/if}
              </div>
              {#each preview.warnings as warning}<p class="warning">
                  {warning}
                </p>{/each}
              <div class="preview-list">
                {#each preview.hosts as host}<div>
                    <strong>{host.name}</strong><span>
                      {host.username}@{host.address}:{host.port}
                    </span>
                  </div>{/each}
              </div>
              <div class="import-actions">
                <button
                  class="primary"
                  disabled={importBusy ||
                    (!preview.hosts.length &&
                      !(includeKeys && preview.keys_matching))}
                  onclick={applyImport}
                >
                  {#if !preview.hosts.length && preview.keys_matching}
                    Attach missing SSH keys
                  {:else}
                    Import {preview.hosts.length}
                    {preview.hosts.length === 1 ? 'profile' : 'profiles'}
                  {/if}
                </button><button class="secondary" onclick={clearImport}>
                  Cancel preview
                </button>
              </div>{/if}
          </div>
        </div>{/if}
      {#each tabs.filter((t) => t.kind === 'terminal' && !sessions.some((s) => s.id === t.id)) as tab (tab.id)}
        <div
          id={`panel-${tab.id}`}
          class={['workspace-panel', { hidden: !isVisible(tab.id) }]}
          style:order={visibleTabs.indexOf(tab.id)}
          data-lead={visibleTabs[0] === tab.id}
          role="tabpanel"
          aria-label={tab.title}
        >
          <h2>{tab.title}</h2>
          <p>Disconnected · Restored layout</p>
          <button
            class="primary"
            onclick={() => {
              if (tab.host) connect(tab.host, false, undefined, tab.id);
            }}
          >
            Connect
          </button>
        </div>
      {/each}
      {#if inSplit && visibleTabs.length >= 2}<div
          class="split-divider"
          role="slider"
          aria-label={selectedSessions.length === 2
            ? 'Resize terminal split'
            : 'Resize split panes'}
          aria-valuemin="20"
          aria-valuemax="80"
          aria-valuenow={splitSize}
          aria-orientation={splitStacked ? 'vertical' : 'horizontal'}
          tabindex="0"
          onpointerdown={(e) => resizeSplit(e)}
          onkeydown={(e) => {
            if (['ArrowLeft', 'ArrowUp'].includes(e.key)) {
              e.preventDefault();
              splitSize = Math.max(20, splitSize - 5);
            }
            if (['ArrowRight', 'ArrowDown'].includes(e.key)) {
              e.preventDefault();
              splitSize = Math.min(80, splitSize + 5);
            }
          }}
        ></div>{/if}
      {#if inSplit && visibleTabs.length > 2}<div
          class="split-divider cross-divider"
          role="slider"
          aria-label="Resize cross split panes"
          aria-valuemin="20"
          aria-valuemax="80"
          aria-valuenow={crossSize}
          aria-orientation={splitStacked ? 'horizontal' : 'vertical'}
          tabindex="0"
          onpointerdown={(e) => resizeSplit(e, true)}
          onkeydown={(e) => {
            if (
              ['ArrowLeft', 'ArrowUp', 'ArrowRight', 'ArrowDown'].includes(
                e.key,
              )
            ) {
              e.preventDefault();
              crossSize = Math.max(
                20,
                Math.min(
                  80,
                  crossSize +
                    (['ArrowLeft', 'ArrowUp'].includes(e.key) ? -5 : 5),
                ),
              );
            }
          }}
        ></div>{/if}
      <div
        style={`--split-size:${splitSize}%;--cross-size:${crossSize}%`}
        class={[
          'terminal-workspace',
          {
            hidden: !selectedSessions.length,
            split: split && selectedSessions.length > 1,
            stacked: splitStacked,
          },
        ]}
      >
        {#each sessions as session (session.id)}<div
            id={`panel-${session.id}`}
            style:order={visibleTabs.indexOf(session.id)}
            data-lead={visibleTabs[0] === session.id}
            data-session={session.id}
            class={[
              'terminal-pane',
              { hidden: !selectedSessions.some((s) => s.id === session.id) },
            ]}
            role="tabpanel"
            aria-label={session.host.name}
          >
            <Terminal
              host={session.host}
              onfiles={() => openFiles(session.host, session.directory)}
              directory={session.directory}
              takeScript={session.takeScript}
              quick={session.quick}
              focused={active === session.id}
              {token}
              visible={selectedSessions.some((s) => s.id === session.id)}
              onclose={() => close(session.id)}
              onstatus={(status) => {
                const current = sessions.find((s) => s.id === session.id);
                if (!current || current.status === status) return;
                sessions = sessions.map((s) =>
                  s.id === session.id ? { ...s, status } : s,
                );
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
  </main>
  <aside
    class={['assistant-drawer', { hidden: !assistantOpen }]}
    aria-label="Assistant"
  >
    <header>
      <strong><Bot /> Assistant</strong><button
        class="icon-button assistant-size"
        aria-label={assistantWide ? 'Shrink assistant' : 'Expand assistant'}
        onclick={() => (assistantWide = !assistantWide)}
      >
        {#if assistantWide}<Minimize2 />{:else}<Maximize2 />{/if}
      </button><button
        class="icon-button"
        aria-label="Close assistant"
        onclick={() => (assistantOpen = false)}
      >
        <X />
      </button>
    </header>
    <Assistant {runtime} {request} bind:prompt />
  </aside>
</div>
{#if confirmation}<div class="overlay">
    <div
      class="dialog"
      role="dialog"
      aria-modal="true"
      aria-labelledby="confirm-title"
      tabindex="-1"
      {@attach focusDialog}
    >
      <div class="dialog-heading">
        <TerminalIcon />
        <h2 id="confirm-title">Confirm connection</h2>
        <button
          class="icon-button"
          onclick={() => (confirmation = null)}
          aria-label="Cancel connection"
        >
          <X />
        </button>
      </div>
      <p>
        {confirmation.quick
          ? 'Open a terminal to this destination.'
          : 'This host’s destination changed since you last connected. Check it before continuing.'}
      </p>
      <dl class="destination">
        <div>
          <dt>Host</dt>
          <dd>{confirmation.host.address}</dd>
        </div>
        <div>
          <dt>Port</dt>
          <dd>{confirmation.host.port}</dd>
        </div>
        <div>
          <dt>Username</dt>
          <dd>{confirmation.host.username}</dd>
        </div>
        {#if confirmation.directory !== undefined}<div>
            <dt>Starting folder</dt>
            <dd style="white-space: pre-wrap; overflow-wrap: anywhere">
              {confirmation.directory}
            </dd>
          </div>{/if}
      </dl>
      <p class="muted">
        Verify host fingerprints independently. Local SSH config is bypassed.
        Default identity files may be used.
      </p>
      {#if runtime && !runtime.terminalEnabled}<p class="warning">
          Terminal access is disabled. Restart rs-termix with --enable-terminal
          and open its new startup link.
        </p>{/if}
      <div class="dialog-actions">
        <button class="secondary" onclick={() => (confirmation = null)}>
          Cancel
        </button><button class="primary" onclick={confirmConnect}>
          Connect
        </button>
      </div>
    </div>
  </div>{/if}
{#if closing}<div class="overlay">
    <div
      class="dialog"
      role="dialog"
      aria-modal="true"
      aria-labelledby="close-title"
      tabindex="-1"
      {@attach focusDialog}
    >
      <h2 id="close-title">Close this session?</h2>
      <p>
        The terminal to {closing.host.username}@{closing.host.address} is still connected.
        Closing it ends what runs there.
      </p>
      <div class="dialog-actions">
        <button
          class="secondary"
          data-autofocus
          onclick={() => (closing = null)}
        >
          Keep open
        </button><button class="danger" onclick={confirmClose}>
          Close session
        </button>
      </div>
    </div>
  </div>{/if}
<svelte:window onbeforeunload={beforeUnload} />
<SshPrompt {request} enabled={!!runtime} />
{#if deleting}<div class="overlay">
    <div
      class="dialog"
      role="dialog"
      aria-modal="true"
      aria-labelledby="delete-title"
      tabindex="-1"
      {@attach focusDialog}
    >
      <h2 id="delete-title">Delete host?</h2>
      <p>
        Delete “{deleting.name}” and its saved folders and scripts? The remote
        host is unaffected.
      </p>
      <div class="dialog-actions">
        <button class="secondary" onclick={() => (deleting = null)}>
          Cancel
        </button><button class="danger" disabled={busy} onclick={remove}>
          Delete host
        </button>
      </div>
    </div>
  </div>{/if}
{#if palette}<div class="overlay palette-overlay">
    <div
      class="dialog command-palette"
      onkeydown={paletteKeyboard}
      role="dialog"
      aria-modal="true"
      aria-labelledby="palette-title"
      tabindex="-1"
      {@attach focusDialog}
    >
      <label id="palette-title" for="palette-query">
        Search hosts and actions
      </label>
      <div class="palette-input">
        <Search /><input
          id="palette-query"
          bind:value={query}
          placeholder="Search hosts or choose an action…"
        /><kbd>ESC</kbd>
      </div>
      <div class="palette-results">
        {#each matches as host, index}<button
            class={{ highlighted: paletteIndex === index }}
            data-palette-index={index}
            onfocus={() => (paletteIndex = index)}
            onclick={() => choosePalette(index)}
          >
            <Server /><span>
              {host.name}<small>{host.username}@{host.address}</small>
            </span><kbd>SSH</kbd>
          </button>{/each}{#each paletteActions as action, index}<button
            class={{ highlighted: paletteIndex === matches.length + index }}
            data-palette-index={matches.length + index}
            onfocus={() => (paletteIndex = matches.length + index)}
            onclick={() => choosePalette(matches.length + index)}
          >
            <action.icon />{action.name}
          </button>{/each}{#if !matches.length && !paletteActions.length}<p
            class="muted"
          >
            No matching hosts or actions.
          </p>{/if}
      </div>
    </div>
  </div>{/if}
{#if help}<div class="overlay">
    <div
      class="dialog"
      role="dialog"
      aria-modal="true"
      aria-labelledby="help-title"
      tabindex="-1"
      {@attach focusDialog}
    >
      <div class="dialog-heading">
        <CircleHelp />
        <h2 id="help-title">rs-termix</h2>
        <button
          class="icon-button"
          aria-label="Close help"
          onclick={() => (help = false)}
        >
          <X />
        </button>
      </div>
      <p>Local SSH profiles and terminal sessions.</p>
      <dl class="shortcuts">
        <div>
          <dt>Search hosts</dt>
          <dd><kbd>/</kbd></dd>
        </div>
        <div>
          <dt>Command palette</dt>
          <dd><kbd>Ctrl K</kbd> or double <kbd>Shift</kbd></dd>
        </div>
        <div>
          <dt>Dismiss dialog</dt>
          <dd><kbd>Escape</kbd></dd>
        </div>
      </dl>
      <p class="muted">
        Open connections stay in their tabs while you navigate. Shift+click two
        to four tabs, then choose Split selected tabs. Use Select multiple tabs
        on touch screens. Close a tab to end its session.
      </p>
      <p class="muted">The assistant receives only what you type.</p>
    </div>
  </div>{/if}
