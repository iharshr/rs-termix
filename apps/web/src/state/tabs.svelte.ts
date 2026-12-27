// Tabs, the split and which panes are visible.
import { SvelteMap } from 'svelte/reactivity';
import { toast } from '../lib/toast.svelte';
import { clearImport } from '../Import.svelte';
import { guardEditor } from '../Manage.svelte';
import { focusPane } from '../shell/areas';
import type { Host, PageState } from '../types';
import { catalog } from './hosts.svelte';
import { sessions } from './sessions.svelte';
import type { Tab } from './types';
import { closeDrawer, ui } from './ui.svelte';

class Workspace {
  tabs = $state<Tab[]>([
    { id: 'dashboard', kind: 'dashboard', title: 'Dashboard' },
  ]);
  active = $state('dashboard');
  selectedTabs = $state<string[]>([]);
  splitTabs = $state<string[]>([]);
  selecting = $state(false);
  split = $state(false);
  splitStacked = $state(false);
  splitSize = $state(50);
  crossSize = $state(50);
  projectsBlocked = $state(false);
  /** The Files tab whose unsaved draft is asked about before it closes. */
  discarding = $state.raw<{
    id: string;
    proceed: () => void;
    /** The question takes the place of one that was just answered. */
    follows: boolean;
  }>();
  // The host the Docker page is asked to show. It does not read this yet.
  dockerHost = $state<Host>();
  activeTab = $derived(this.tabs.find((t) => t.id === this.active));
  inSplit = $derived(this.split && this.splitTabs.includes(this.active));
  visibleTabs = $derived(this.inSplit ? this.splitTabs : [this.active]);
  exitSplit = $derived(this.inSplit && this.selectedTabs.length < 2);
  selectedSessions = $derived(
    sessions.list.filter((session) => this.visibleTabs.includes(session.id)),
  );
}
export const workspace = new Workspace();

// What the pages hold that only lives in this browser tab. Deletes, downloads
// and Docker jobs go on in the runtime.
export const pageStates = new SvelteMap<string, PageState>();

export function isVisible(id: string) {
  return workspace.visibleTabs.includes(id);
}
export function activateTab(id: string) {
  workspace.selectedTabs = [];
  workspace.selecting = false;
  workspace.active = id;
}
export function selectTab(id: string, extend = false) {
  if (extend || workspace.selecting) {
    const current = workspace.selectedTabs.length
      ? workspace.selectedTabs
      : [workspace.active];
    if (current.includes(id))
      workspace.selectedTabs = current.filter((value) => value !== id);
    else if (current.length < 4) workspace.selectedTabs = [...current, id];
    else {
      toast({
        text: 'Select up to four tabs for a split. Deselect a tab before adding another.',
        key: 'split',
      });
      return;
    }
  } else workspace.selectedTabs = [];
  workspace.active = workspace.selectedTabs.at(-1) ?? id;
  ui.allTabs = false;
}
export function toggleSplit() {
  if (workspace.exitSplit) {
    workspace.split = false;
    activateTab(workspace.active);
    return;
  }
  const active = workspace.active;
  const candidates =
    workspace.selectedTabs.length >= 2
      ? workspace.selectedTabs
      : workspace.activeTab?.kind === 'terminal'
        ? [
            active,
            ...sessions.list.filter((s) => s.id !== active).map((s) => s.id),
          ].slice(0, 2)
        : [];
  if (candidates.length < 2) {
    workspace.selecting = true;
    toast({
      text: 'Select two to four tabs, then choose Split selected tabs.',
      key: 'split',
    });
    return;
  }
  workspace.splitTabs = candidates.slice(0, 4);
  workspace.split = true;
  activateTab(workspace.splitTabs[0]);
  workspace.splitSize = 50;
}
export function moveTab(id: string, offset: number) {
  const index = workspace.tabs.findIndex((t) => t.id === id);
  const target = index + offset;
  if (index < 0 || target < 0 || target >= workspace.tabs.length) return;
  const next = [...workspace.tabs];
  next.splice(target, 0, ...next.splice(index, 1));
  workspace.tabs = next;
}
/** Shows a tab beside the focused one, or below it. */
export function splitBeside(id: string, stacked: boolean) {
  const index = workspace.tabs.findIndex((t) => t.id === id);
  const other =
    workspace.active !== id
      ? workspace.active
      : (workspace.tabs[index + 1] ?? workspace.tabs[index - 1])?.id;
  if (index < 0 || !other) return;
  const panes = workspace.inSplit ? [...workspace.splitTabs] : [other];
  if (!panes.includes(id)) {
    if (panes.length >= 4) {
      toast({ text: 'A split holds up to four panes.', key: 'split' });
      return;
    }
    panes.push(id);
  }
  workspace.splitTabs = panes;
  workspace.split = true;
  workspace.splitStacked = stacked;
  workspace.splitSize = 50;
  activateTab(id);
}
export function open(kind: Tab['kind'], title: string) {
  if (!workspace.tabs.some((t) => t.id === kind))
    workspace.tabs = [...workspace.tabs, { id: kind, kind, title }];
  else
    workspace.tabs = workspace.tabs.map((tab) =>
      tab.id === kind ? { ...tab, title } : tab,
    );
  activateTab(kind);
  closeDrawer();
  ui.allTabs = false;
  focusPane(kind);
}
export function openFiles(host: Host, startingFolder?: string) {
  const saved = catalog.hosts.find((h) => h.id === host.id);
  if (!saved) {
    toast({
      text: 'Could not open files. Save this host first.',
      tone: 'bad',
      key: 'files',
    });
    return;
  }
  if (
    saved.address !== host.address ||
    saved.port !== host.port ||
    saved.username !== host.username
  ) {
    toast({
      text: 'Could not open files. The host changed. Open Files from the updated profile.',
      tone: 'bad',
      key: 'files',
    });
    return;
  }
  const id = `files-${host.id}`;
  if (!workspace.tabs.some((t) => t.id === id))
    workspace.tabs = [
      ...workspace.tabs,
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
  focusPane(id);
}
export function openDocker(host: Host) {
  workspace.dockerHost = { ...host };
  open('docker', 'Docker');
}
export function openScripts(host: Host, startingFolder?: string) {
  const id = `scripts-${host.id}`;
  const tab = workspace.tabs.find((t) => t.id === id);
  if (tab) {
    tab.startingFolder = startingFolder;
    tab.host = { ...host };
    tab.title = `Scripts · ${host.name}`;
  } else
    workspace.tabs = [
      ...workspace.tabs,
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
  focusPane(id);
}
/** A host editor. Each has its own id, so these tabs are not one per kind. */
export function showEditor(id: string, title: string) {
  if (!workspace.tabs.some((t) => t.id === id))
    workspace.tabs = [...workspace.tabs, { id, kind: 'manage', title }];
  activateTab(id);
  closeDrawer();
  ui.allTabs = false;
  focusPane(id);
}
/**
 * True while unsaved changes in the editor of this tab hold up `proceed`, which
 * closes or replaces it. The tab is shown: a host editor asks in its own panel,
 * and for the draft of a Files tab the shell asks.
 */
export function editorHolds(id: string, proceed: () => void, follows = false) {
  if (!guardEditor(id, proceed)) {
    const files = workspace.tabs.some((t) => t.id === id && t.kind === 'files');
    if (!files || !pageStates.get(id)?.dirty) return false;
    workspace.discarding = { id, proceed, follows };
  }
  activateTab(id);
  return true;
}
export function discardDraft() {
  const asked = workspace.discarding;
  const state = asked && pageStates.get(asked.id);
  workspace.discarding = undefined;
  if (!asked || !state) return;
  pageStates.set(asked.id, { ...state, dirty: false });
  asked.proceed();
}
export function close(id: string) {
  if (id === 'dashboard') return;
  if (editorHolds(id, () => close(id))) return;
  if (id === 'projects' && workspace.projectsBlocked) {
    toast({
      text: 'Save or discard the project draft and wait for running work before closing Projects.',
      key: 'projects',
    });
    return;
  }
  const index = workspace.tabs.findIndex((tab) => tab.id === id);
  const partner =
    workspace.split && workspace.splitTabs.includes(id)
      ? workspace.splitTabs.find((value) => value !== id)
      : undefined;
  workspace.selectedTabs = workspace.selectedTabs.filter(
    (value) => value !== id,
  );
  workspace.splitTabs = workspace.splitTabs.filter((value) => value !== id);
  if (id === 'import') clearImport();
  delete catalog.editors[id];
  workspace.tabs = workspace.tabs.filter((tab) => tab.id !== id);
  pageStates.delete(id);
  sessions.list = sessions.list.filter((session) => session.id !== id);
  if (workspace.active === id)
    workspace.active =
      partner ||
      workspace.tabs[Math.max(0, index - 1)]?.id ||
      workspace.tabs[0]?.id ||
      'dashboard';
  if (workspace.splitTabs.length < 2) workspace.split = false;
}
