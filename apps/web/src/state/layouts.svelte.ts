// Named layouts and the workspace restored on startup.
import { optimistic } from '../lib/optimistic';
import { toast } from '../lib/toast.svelte';
import { lastWorkspaceKey, restoreKey, restorePreference } from './device';
import { catalog } from './hosts.svelte';
import { request } from './link.svelte';
import { sessions } from './sessions.svelte';
import { activateTab, workspace } from './tabs.svelte';
import { message, sameEndpoint, type Endpoint, type Tab } from './types';
import { ui } from './ui.svelte';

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
type SavedTab =
  string | { terminal: Endpoint } | { files: Endpoint } | { scripts: Endpoint };
export type SavedLayout = {
  tabs: SavedTab[];
  visible: number[];
  stacked: boolean;
  split: number;
  cross: number;
  assistant: boolean;
};

class LayoutState {
  layouts = $state<{ name: string; data: SavedLayout }[]>([]);
  busy = $state(false);
  error = $state('');
  restoreStartup = $state(restorePreference());
  startupApplied = $state(false);
  // Typed into the popover.
  name = $state('');
  workspaceRestored = false;
  generation = 0;
  refreshing = false;
}
export const layoutState = new LayoutState();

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
    const host = catalog.hosts.find((h) => sameEndpoint(h, endpoint));
    if (!host) return null;
    const live = workspace.tabs.find(
      (tab) =>
        tab.kind === kind &&
        tab.host &&
        sameEndpoint(tab.host, endpoint) &&
        !used.has(tab.id) &&
        !sessions.list.find((s) => s.id === tab.id)?.quick &&
        !sessions.list.find((s) => s.id === tab.id)?.takeScript,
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
export async function refreshLayouts() {
  if (layoutState.refreshing) return;
  layoutState.refreshing = true;
  const generation = ++layoutState.generation;
  layoutState.busy = true;
  layoutState.error = '';
  try {
    let response = await request<{ layouts: Record<string, SavedLayout> }>(
      '/api/layouts',
    );
    if (generation !== layoutState.generation) return;
    layoutState.layouts = Object.entries(response.layouts).map(
      ([name, data]) => ({
        name,
        data,
      }),
    );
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
        layoutState.error =
          'Some older layouts could not be imported. Their backup stays on this browser.';
    }
    if (generation === layoutState.generation)
      layoutState.layouts = Object.entries(response.layouts).map(
        ([name, data]) => ({
          name,
          data,
        }),
      );
  } catch (e) {
    if (generation === layoutState.generation) layoutState.error = message(e);
  } finally {
    layoutState.refreshing = false;
    if (generation === layoutState.generation) layoutState.busy = false;
  }
}
function snapshotWorkspace(): Layout {
  const kept = workspace.tabs.filter((tab) => {
    const session = sessions.list.find((s) => s.id === tab.id);
    return (
      tab.kind !== 'manage' &&
      !session?.quick &&
      !session?.takeScript &&
      (tab.kind !== 'terminal' || !!tab.host)
    );
  });
  return {
    name: '',
    tabs: kept,
    active: workspace.active,
    panes: workspace.inSplit ? workspace.splitTabs : [],
    stacked: workspace.splitStacked,
    size: workspace.splitSize,
    cross: workspace.crossSize,
    assistant: ui.assistantOpen,
  };
}
export function setStartupRestore(enabled: boolean) {
  try {
    localStorage.setItem(restoreKey, String(enabled));
    if (enabled && snapshotWorkspace().tabs.length <= 100)
      localStorage.setItem(
        lastWorkspaceKey,
        JSON.stringify(encodeLayout(snapshotWorkspace())),
      );
    else localStorage.removeItem(lastWorkspaceKey);
    layoutState.restoreStartup = enabled;
  } catch {
    layoutState.error =
      'Could not update workspace preferences on this device.';
  }
}
export async function saveLayout() {
  if (layoutState.busy) return;
  const name = layoutState.name.trim();
  if (!name || new TextEncoder().encode(name).length > 96) {
    layoutState.error = 'Use a layout name of up to 96 bytes.';
    return;
  }
  ++layoutState.generation;
  layoutState.busy = true;
  layoutState.error = '';
  try {
    const data = encodeLayout(snapshotWorkspace());
    const response = await request<{ layouts: Record<string, SavedLayout> }>(
      '/api/layouts',
      {
        method: 'POST',
        body: JSON.stringify({ action: 'save', name, layout: data }),
      },
    );
    layoutState.layouts = Object.entries(response.layouts).map(
      ([name, data]) => ({
        name,
        data,
      }),
    );
    layoutState.name = '';
    toast({ text: 'Layout saved.', tone: 'ok', key: 'layout' });
  } catch (e) {
    layoutState.error = message(e);
  } finally {
    layoutState.busy = false;
  }
}
export function persistLastWorkspace() {
  if (layoutState.restoreStartup && layoutState.startupApplied && !ui.loading) {
    const data = encodeLayout(snapshotWorkspace());
    if (data.tabs.length > 100) return;
    try {
      // An opt-out in another window also clears the shared startup copy.
      if (localStorage.getItem(restoreKey) === 'true')
        localStorage.setItem(lastWorkspaceKey, JSON.stringify(data));
    } catch {
      layoutState.error = 'Could not remember this workspace on this device.';
    }
  }
}
export function restoreSaved(data: SavedLayout) {
  try {
    const layout = decodeLayout(data);
    restoreLayout(layout);
    layoutState.workspaceRestored = true;
    if (layout.tabs.length < data.tabs.length)
      toast({
        text: 'Skipped missing or changed hosts and unsupported tabs.',
        key: 'restore',
      });
  } catch {
    layoutState.error = 'Could not restore this workspace.';
    // The open list shows it itself.
    if (!ui.allTabs)
      toast({ text: layoutState.error, tone: 'bad', key: 'restore' });
  }
}
function restoreLayout(layout: Layout) {
  // Existing terminals remain available; restoration never opens a transport.
  const restored = layout.tabs
    .filter((t) => {
      if (!t.host) return true;
      const endpoint = t.host;
      const live = workspace.tabs.find((tab) => tab.id === t.id);
      return (
        catalog.hosts.some((h) => sameEndpoint(h, endpoint)) &&
        (!live || (!!live.host && sameEndpoint(live.host, endpoint)))
      );
    })
    .map(
      (t) =>
        workspace.tabs.find((tab) => tab.id === t.id) ?? {
          ...t,
          restored: true,
          host: t.host
            ? catalog.hosts.find((h) => h.id === t.host?.id)
            : undefined,
        },
    );
  workspace.tabs = [
    ...restored,
    ...workspace.tabs.filter((t) => !restored.some((r) => r.id === t.id)),
  ];
  workspace.splitTabs = layout.panes
    .filter((id) => restored.some((t) => t.id === id))
    .slice(0, 4);
  workspace.split = workspace.splitTabs.length >= 2;
  workspace.splitStacked = layout.stacked;
  workspace.splitSize = Number.isFinite(layout.size)
    ? Math.max(20, Math.min(80, layout.size))
    : 50;
  workspace.crossSize = Math.max(20, Math.min(80, layout.cross ?? 50));
  ui.assistantOpen = layout.assistant === true;
  activateTab(
    workspace.split
      ? workspace.splitTabs.includes(layout.active)
        ? layout.active
        : workspace.splitTabs[0]
      : restored.some((t) => t.id === layout.active)
        ? layout.active
        : (restored[0]?.id ?? workspace.active),
  );
  if (restored.length < layout.tabs.length)
    toast({ text: 'Skipped missing or changed hosts.', key: 'restore' });
  ui.allTabs = false;
}
export async function deleteLayout(name: string) {
  if (layoutState.busy) return;
  ++layoutState.generation;
  layoutState.error = '';
  const index = layoutState.layouts.findIndex((l) => l.name === name);
  const removed = layoutState.layouts[index];
  if (!removed) return;
  await optimistic(
    () => {
      layoutState.layouts = layoutState.layouts.filter((l) => l.name !== name);
    },
    async () => {
      await request('/api/layouts', {
        method: 'POST',
        body: JSON.stringify({ action: 'delete', name }),
      });
      // A list that was asked for before this is out of date.
      ++layoutState.generation;
    },
    () => {
      if (layoutState.layouts.some((l) => l.name === name)) return;
      const next = [...layoutState.layouts];
      next.splice(index, 0, removed);
      layoutState.layouts = next;
    },
    { key: `layout:${name}`, failed: `Could not remove layout ${name}.` },
  );
}
