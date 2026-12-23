<script lang="ts">
  import { onMount } from 'svelte';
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
    FolderOpen,
    FolderGit2,
    X,
    ChevronDown,
    Columns2,
    Rows2,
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
  import Network from './Network.svelte';
  const projectsComponent = () => import('./Projects.svelte');
  let projectsBlocked = $state(false);
  const dockerComponent = () => import('./Docker.svelte');
  import type { ScriptRun } from './types';
  import type {
    Host,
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
      | 'ai'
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
  let draft = $state<NewHost>(emptyHost()),
    editing = $state<string | null>(null),
    draftVersion = $state(0);
  let splitStacked = $state(false),
    splitSize = $state(50);
  let split = $state(false),
    allTabs = $state(false),
    palette = $state(false),
    query = $state(''),
    help = $state(false),
    confirmation = $state<{
      host: Host;
      quick: boolean;
      directory?: string;
    } | null>(null),
    deleting = $state<Host | null>(null);
  let importBody = '',
    importGeneration = 0,
    importBusy = $state(false),
    preview = $state<Preview | null>(null),
    importError = $state('');
  let prompt = $state(''),
    aiBusy = $state(false),
    aiError = $state(''),
    messages = $state<{ role: string; text: string }[]>([]);
  const activeTab = $derived(tabs.find((t) => t.id === active));
  const selectedSessions = $derived(
    activeTab?.kind === 'terminal'
      ? split
        ? [
            sessions.find((s) => s.id === active),
            sessions.find((s) => s.id !== active),
          ].filter((s): s is Session => !!s)
        : sessions.filter((s) => s.id === active)
      : [],
  );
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
      let message = 'Request failed';
      try {
        message = (await response.json()).error || message;
      } catch {}
      throw Object.assign(new Error(message), { status: response.status });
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
        splitStacked = next.settings.splitStacked;
        sidebarWidth = next.settings.sidebarWidth;
        appliedSettings = settingsKey;
      }
      if ((accountGeneration ?? 0) !== next.generation) {
        hosts = await request<Host[]>('/api/hosts');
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
  async function load() {
    loading = true;
    error = '';
    try {
      [hosts, runtime] = await Promise.all([
        request<Host[]>('/api/hosts'),
        request<RuntimeInfo>('/api/runtime'),
      ]);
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
    active = kind;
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
    active = id;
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
    active = id;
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
    active = id;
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
      split && sessions.some((session) => session.id === id)
        ? sessions.find((session) => session.id !== id)?.id
        : undefined;
    if (id === 'import') clearImport();
    tabs = tabs.filter((tab) => tab.id !== id);
    sessions = sessions.filter((session) => session.id !== id);
    if (active === id)
      active =
        partner ||
        tabs[Math.max(0, index - 1)]?.id ||
        tabs[0]?.id ||
        'dashboard';
    if (sessions.length < 2) split = false;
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
  async function save(host: NewHost) {
    busy = true;
    error = '';
    try {
      const result = await request<Host>(
        editing ? `/api/hosts/${encodeURIComponent(editing)}` : '/api/hosts',
        { method: editing ? 'PUT' : 'POST', body: JSON.stringify(host) },
      );
      hosts = editing
        ? hosts.map((h) => (h.id === editing ? result : h))
        : [...hosts, result];
      record(
        result.name,
        editing ? 'Profile updated' : 'Profile created',
        result.id,
      );
      notice = editing ? 'Host updated' : 'Host added';
      close('manage');
      mode = 'hosts';
    } catch (e) {
      error = message(e);
    } finally {
      busy = false;
    }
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
  function connect(host: Host, quick = false, directory?: string) {
    closeDrawer();
    confirmation = { host, quick, directory };
  }
  function quick(host: NewHost) {
    connect({ ...host, id: `quick-${crypto.randomUUID()}` }, true);
  }
  function confirmConnect() {
    if (!confirmation) return;
    const { host, quick, directory } = confirmation;
    const id = crypto.randomUUID();
    sessions = [
      ...sessions,
      { id, host, quick, directory, status: 'Requesting session…' },
    ];
    tabs = [
      ...tabs,
      {
        id,
        kind: 'terminal',
        title: directory
          ? `${host.name || host.address} · ${directory.split('/').filter(Boolean).at(-1) || '/'}`
          : host.name || host.address,
      },
    ];
    active = id;
    closeDrawer();
    confirmation = null;
    record(
      host.name || host.address,
      'Terminal requested',
      quick ? undefined : host.id,
    );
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
      const result = await request<Preview>('/api/import/termix?apply=false', {
        method: 'POST',
        body,
      });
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
      const result = await request<Preview>('/api/import/termix?apply=true', {
        method: 'POST',
        body,
      });
      if (!result.applied)
        throw new Error(
          'Import was not applied. Select your export to review it again.',
        );
      await load();
      record('Termix import', `${result.hosts.length} profiles imported`);
      notice = 'Import complete';
      close('import');
    } catch (e) {
      importError = message(e);
    } finally {
      importBusy = false;
    }
  }
  async function ask() {
    if (aiBusy || !prompt.trim()) return;
    const text = prompt.trim();
    prompt = '';
    messages = [...messages, { role: 'You', text }];
    aiBusy = true;
    aiError = '';
    try {
      const result = await request<{ reply: string }>('/api/ai', {
        method: 'POST',
        body: JSON.stringify({ message: text }),
      });
      messages = [...messages, { role: 'Assistant', text: result.reply }];
    } catch (e) {
      aiError = message(e);
    } finally {
      aiBusy = false;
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
  function resizeSplit(e: PointerEvent) {
    const parent = (e.currentTarget as HTMLElement).parentElement!;
    const bounds = parent.getBoundingClientRect();
    const move = (event: PointerEvent) => {
      splitSize = Math.max(
        20,
        Math.min(
          80,
          (100 *
            (splitStacked
              ? event.clientY - bounds.top
              : event.clientX - bounds.left)) /
            (splitStacked ? bounds.height : bounds.width),
        ),
      );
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
      node.querySelector<HTMLElement>('input,button,textarea')?.focus(),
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
      name: 'Projects · Terraform & Ansible',
      run: () => open('projects', 'Projects'),
    },
    { name: 'Add host', run: () => add() },
    { name: 'Quick Connect', run: () => chooseMode('quick') },
    { name: 'Import from Termix', run: () => open('import', 'Import') },
    {
      name: 'Docker · Containers, images & backups',
      run: () => open('docker', 'Docker'),
    },
    { name: 'Ask assistant', run: () => open('ai', 'Assistant') },
    {
      name: 'Network · SSH tunnels & OpenConnect VPN',
      run: () => open('network', 'Network'),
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
    active = tabs[next].id;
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
          active === 'account')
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
      const dialog = confirmation || deleting || help;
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
        allTabs = false;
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
    let wideSidebar: boolean | undefined;
    const resizeLayout = () => {
      dismissPreview();
      // Keep account approvals accessible while resizing without changing
      // drawer behavior in other tools such as Quick Connect.
      if (narrow.matches && active === 'account') {
        wideSidebar = sidebarOpen;
        closeDrawer();
      } else if (!narrow.matches && wideSidebar !== undefined) {
        sidebarOpen = account?.settings.sidebarOpen ?? wideSidebar;
        wideSidebar = undefined;
      }
    };
    window.addEventListener('keydown', keyboard);
    window.addEventListener('blur', dismissPreview);
    narrow.addEventListener('change', resizeLayout);
    return () => {
      clearInterval(accountTimer);
      window.removeEventListener('keydown', keyboard);
      window.removeEventListener('blur', dismissPreview);
      narrow.removeEventListener('change', resizeLayout);
    };
  });
</script>

<div
  class={['app-shell', { 'rail-pinned': railPinned }]}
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
    <button aria-label="Add host" onclick={() => add()}>
      <Settings2 /><span>Manage hosts</span>
    </button><button
      aria-label="Import"
      onclick={() => open('import', 'Import')}
    >
      <Import /><span>Import from Termix</span>
    </button><button
      aria-label="Ask assistant"
      onclick={() => open('ai', 'Assistant')}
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
      <FolderOpen /><span>Projects</span>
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
      <Search /><span>Command palette <kbd>⌃K</kbd></span>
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
        active = id;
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
    <div class="workspace-tabs" role="tablist" aria-label="Workspace tabs">
      {#if !sidebarOpen}<button
          class="icon-button sidebar-toggle"
          aria-label="Open sidebar"
          aria-controls="connection-sidebar"
          aria-expanded={sidebarVisible}
          onclick={() => setSidebar(true)}
        >
          <PanelLeft />
        </button>{/if}
      <div class="tab-scroll">
        {#each tabs as tab}<div
            class={['workspace-tab', { selected: active === tab.id }]}
            data-tab={tab.id}
          >
            <button
              role="tab"
              aria-label={tab.title}
              onkeydown={tabKeyboard}
              aria-selected={active === tab.id}
              aria-controls={`panel-${tab.id}`}
              onclick={() => {
                active = tab.id;
                allTabs = false;
              }}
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
                />{/if}<span>{tab.title}</span>
            </button>{#if tab.id !== 'dashboard'}<button
                class="close-tab"
                aria-label={`Close ${tab.title} tab`}
                onclick={() => close(tab.id)}
              >
                <X />
              </button>{/if}
          </div>{/each}
      </div>
      <div class="tab-tools">
        <button
          class="icon-button"
          aria-label="Split two sessions"
          aria-pressed={split}
          disabled={sessions.length < 2 || activeTab?.kind !== 'terminal'}
          onclick={() => (split = !split)}
        >
          <Columns2 />
        </button>{#if split && activeTab?.kind === 'terminal'}<button
            class="icon-button split-orientation"
            aria-label={splitStacked
              ? 'Arrange terminals side by side'
              : 'Stack terminals'}
            onclick={() => {
              splitStacked = !splitStacked;
              persistSettings();
              splitSize = 50;
            }}
          >
            {#if splitStacked}<Columns2 />{:else}<Rows2 />{/if}
          </button>{/if}<button
          class="icon-button"
          aria-label="All tabs"
          aria-expanded={allTabs}
          onclick={() => (allTabs = !allTabs)}
        >
          <ChevronDown />
        </button>
      </div>
      {#if allTabs}<div class="all-tabs">
          {#each tabs as tab}<button
              onclick={() => {
                active = tab.id;
                allTabs = false;
              }}
            >
              {tab.title}{#if active === tab.id}<span>Active</span>{/if}
            </button>{/each}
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
    <div class="workspace-content">
      {#each tabs.filter((t) => t.kind === 'account') as tab (tab.id)}
        <div
          id={`panel-${tab.id}`}
          class={['workspace-panel', { hidden: active !== 'account' }]}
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
        class={['workspace-panel', { hidden: active !== 'dashboard' }]}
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
          onedit={edit}
          onclear={() => (activity = [])}
          onhelp={() => (help = true)}
        />
      </div>
      {#each tabs.filter((t) => t.kind === 'projects') as tab (tab.id)}
        <div
          id={`panel-${tab.id}`}
          class={['workspace-panel', { hidden: active !== tab.id }]}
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
                  open('ai', 'Assistant');
                }}
              />{:catch}<p role="alert">
                Could not load Projects.
              </p>{/await}{/if}
        </div>
      {/each}
      {#each tabs.filter((t) => t.kind === 'docker') as tab (tab.id)}
        <div
          id={`panel-${tab.id}`}
          class={['workspace-panel', { hidden: active !== tab.id }]}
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
                visible={active === tab.id}
                onprepare={(draft: string) => {
                  prompt = draft;
                  open('ai', 'Assistant');
                }}
              />{:catch}<p role="alert">
                Could not load Docker. Reopen the tab to retry.
              </p>{/await}
          {/if}
        </div>
      {/each}
      {#each tabs.filter((t) => t.kind === 'network') as tab (tab.id)}<div
          id={`panel-${tab.id}`}
          class={['workspace-panel', { hidden: active !== tab.id }]}
          role="tabpanel"
          aria-label="Network"
        >
          <Network
            refresh={accountGeneration}
            {hosts}
            {request}
            visible={active === tab.id}
          />
        </div>{/each}
      {#each tabs.filter((t) => t.kind === 'scripts') as tab (tab.id)}
        <div
          id={`panel-${tab.id}`}
          class={['workspace-panel', { hidden: active !== tab.id }]}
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
                visible={active === tab.id}
                onrun={runScript}
              />{/key}{/if}
        </div>
      {/each}
      {#each tabs.filter((t) => t.kind === 'files') as tab (tab.id)}
        <div
          class={['workspace-panel', { hidden: active !== tab.id }]}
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
          class={['workspace-panel', { hidden: active !== 'manage' }]}
          role="tabpanel"
          aria-label="Manage host"
        >
          {#key draftVersion}<Manage
              {draft}
              editing={!!editing}
              {busy}
              onsave={save}
              oncancel={() => close('manage')}
            />{/key}
        </div>{/if}
      {#if tabs.some((t) => t.id === 'import')}<div
          id="panel-import"
          class={[
            'workspace-panel',
            'flow-panel',
            { hidden: active !== 'import' },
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
              Host JSON or a plaintext Termix user export. Up to 16 MiB.
              Credentials and unsupported fields are excluded.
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
                or select a file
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
              <button
                class="primary"
                disabled={importBusy || !preview.hosts.length}
                onclick={applyImport}
              >
                Import {preview.hosts.length}
                {preview.hosts.length === 1 ? 'profile' : 'profiles'}
              </button><button class="secondary" onclick={clearImport}>
                Cancel preview
              </button>{/if}
          </div>
        </div>{/if}
      {#if tabs.some((t) => t.id === 'ai')}<div
          id="panel-ai"
          class={['workspace-panel', 'flow-panel', { hidden: active !== 'ai' }]}
          role="tabpanel"
          aria-label="Assistant"
        >
          <div class="flow-heading">
            <Bot />
            <div>
              <h1>Assistant</h1>
              <p>SSH, Docker, Terraform and Ansible guidance.</p>
            </div>
          </div>
          <div class="flow-card ai-chat">
            <p class="warning">
              <ShieldCheck />Review the prompt before sending it to your
              provider. No profiles or terminal content are attached. Avoid
              passwords and private keys. Review commands before running them.
            </p>
            {#if runtime && !runtime.aiConfigured}<div class="empty-inline">
                <Bot />
                <h2>Assistant is not configured</h2>
                <p>
                  Set RS_TERMIX_AI_API_KEY and restart the server to enable it.
                  A compatible HTTPS provider can be configured in the runtime.
                </p>
              </div>{/if}{#each messages as m}<article class="message">
                <strong>{m.role}</strong>
                <p>{m.text}</p>
              </article>{/each}{#if aiBusy}<p role="status">
                Waiting for the provider…
              </p>{/if}{#if aiError}<div class="error" role="alert">
                {aiError}
              </div>{/if}
            <form
              class="ai-compose"
              onsubmit={(e) => {
                e.preventDefault();
                ask();
              }}
            >
              <label for="ai-prompt">Your prompt</label><textarea
                id="ai-prompt"
                aria-label="Your question for the assistant"
                bind:value={prompt}
                placeholder="How do SSH aliases work?"
                maxlength="8000"
                required></textarea><button
                class="primary"
                disabled={aiBusy || !prompt.trim()}
              >
                Send prompt
              </button>
            </form>
          </div>
        </div>{/if}
      <div
        style={`--split-size:${splitSize}%`}
        class={[
          'terminal-workspace',
          {
            hidden: activeTab?.kind !== 'terminal',
            split: split && selectedSessions.length > 1,
            stacked: splitStacked,
          },
        ]}
      >
        {#if split && selectedSessions.length > 1}<div
            class="split-divider"
            role="slider"
            aria-label="Resize terminal split"
            aria-valuemin="20"
            aria-valuemax="80"
            aria-valuenow={splitSize}
            aria-orientation={splitStacked ? 'vertical' : 'horizontal'}
            tabindex="0"
            onpointerdown={resizeSplit}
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
        {#each sessions as session (session.id)}<div
            id={`panel-${session.id}`}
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
              onstatus={(status) => {
                const current = sessions.find((s) => s.id === session.id);
                if (!current || current.status === status) return;
                sessions = sessions.map((s) =>
                  s.id === session.id ? { ...s, status } : s,
                );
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
      <p>Open a terminal to this destination. This device runs OpenSSH.</p>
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
            <Plus />{action.name}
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
        Open connections stay in their tabs while you navigate. Use split view
        for two terminals. Close a tab to end its session.
      </p>
      <p class="muted">
        Imports contain profile metadata only. The assistant receives only what
        you type.
      </p>
    </div>
  </div>{/if}
