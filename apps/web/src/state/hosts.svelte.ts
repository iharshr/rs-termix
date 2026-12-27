// Saved hosts, what was done with them and the profiles in the editors.
import { optimistic } from '../lib/optimistic';
import { toast } from '../lib/toast.svelte';
import type { Activity, Host, HostWrite, NewHost, SaveResult } from '../types';
import { request } from './link.svelte';
import { openTerminal } from './sessions.svelte';
import { close, editorHolds, showEditor, workspace } from './tabs.svelte';
import { emptyHost, message } from './types';
import { closeDrawer, ui } from './ui.svelte';

/**
 * What one editor tab was opened with. Kept in memory only; what is typed
 * into the form, secrets included, stays in that tab's component.
 */
type Editor = {
  draft: NewHost & Partial<Host>;
  /** Null until a new host is saved. */
  hostId: string | null;
  /** The form starts again when this changes. */
  version: number;
  /** What "Add host" was asked to fill in. */
  seed: string;
};

class Catalog {
  hosts = $state<Host[]>([]);
  /** The saved hosts arrived at least once. */
  loaded = $state(false);
  activity = $state<Activity[]>([]);
  /** By tab id. */
  editors = $state<Record<string, Editor>>({});
}
export const catalog = new Catalog();

export function record(name: string, action: string, hostId?: string) {
  catalog.activity = [
    { at: Date.now(), name, action, hostId },
    ...catalog.activity,
  ].slice(0, 50);
}
let opened = 0;
const copy = <T extends NewHost>(host: T): T => ({
  ...host,
  tags: [...host.tags],
});
const editTitle = (host: NewHost) => `Edit ${host.name || host.address}`;
const editorOf = (hostId: string | null) =>
  Object.keys(catalog.editors).find(
    (id) => catalog.editors[id].hostId === hostId,
  );
function retitle(tabId: string, title: string) {
  workspace.tabs = workspace.tabs.map((t) =>
    t.id === tabId ? { ...t, title } : t,
  );
}
/** One tab for a new host. Another seed replaces what it holds, after asking. */
export function add(seed?: NewHost) {
  const draft = seed ? copy(seed) : emptyHost();
  const key = JSON.stringify(draft);
  const open = editorOf(null);
  const current = open ? catalog.editors[open] : undefined;
  const id = open ?? `manage-${++opened}`;
  if (current?.seed !== key) {
    if (current && editorHolds(id, () => add(seed))) return;
    catalog.editors[id] = {
      draft,
      hostId: null,
      version: (current?.version ?? 0) + 1,
      seed: key,
    };
  }
  showEditor(id, 'Add host');
}
/** One tab for each host. An open one keeps what was typed into it. */
export function edit(host: Host) {
  const open = editorOf(host.id);
  const id = open ?? `manage-${++opened}`;
  if (!open)
    catalog.editors[id] = {
      draft: copy(host),
      hostId: host.id,
      version: 0,
      seed: '',
    };
  showEditor(id, editTitle(catalog.editors[id].draft));
}
/** Takes over the host as it is saved now. */
export function reload(tabId: string) {
  const editor = catalog.editors[tabId];
  const host = catalog.hosts.find((h) => h.id === editor?.hostId);
  if (!host) return;
  editor.draft = copy(host);
  retitle(tabId, editTitle(host));
}
// Saves and keeps the editor open; the form decides what happens next.
export async function save(
  tabId: string,
  host: HostWrite,
): Promise<SaveResult> {
  ui.busy = true;
  const id = catalog.editors[tabId]?.hostId,
    version = catalog.editors[tabId]?.version;
  try {
    const { notice: warning, ...result } = await request<Host>(
      id ? `/api/hosts/${encodeURIComponent(id)}` : '/api/hosts',
      { method: id ? 'PUT' : 'POST', body: JSON.stringify(host) },
    );
    catalog.hosts = id
      ? catalog.hosts.map((h) => (h.id === id ? result : h))
      : [...catalog.hosts, result];
    record(result.name, id ? 'Profile updated' : 'Profile created', result.id);
    toast({
      text: warning || (id ? 'Host updated.' : 'Host added.'),
      tone: warning ? 'info' : 'ok',
      sticky: !!warning,
      key: 'host-saved',
    });
    const editor = catalog.editors[tabId];
    if (editor && editor.version === version) {
      editor.hostId = result.id;
      editor.draft = copy(result);
      retitle(tabId, editTitle(result));
    }
    return { host: result };
  } catch (e) {
    // The form shows it.
    return { error: message(e), code: (e as { code?: string }).code };
  } finally {
    ui.busy = false;
  }
}
export function saved(tabId: string, host: Host, connectNow: boolean) {
  close(tabId);
  ui.mode = 'hosts';
  if (!connectNow) return;
  // The destination was typed just now, so it needs no review.
  closeDrawer();
  openTerminal(host, false);
}
export async function forgetSecret(
  tabId: string,
  kind: 'password' | 'passphrase',
) {
  const id = catalog.editors[tabId]?.hostId;
  if (!id) return;
  await request('/api/ssh', {
    method: 'POST',
    body: JSON.stringify({ action: 'forgetSecret', hostId: id, kind }),
  });
  const key = kind === 'password' ? 'savedPassword' : 'savedPassphrase';
  catalog.hosts = catalog.hosts.map((h) =>
    h.id === id ? { ...h, [key]: false } : h,
  );
  const editor = catalog.editors[tabId];
  if (editor?.hostId === id) editor.draft = { ...editor.draft, [key]: false };
}
function setPinned(id: string, pinned: boolean) {
  catalog.hosts = catalog.hosts.map((h) =>
    h.id === id ? { ...h, pinned } : h,
  );
}
export function pin(host: Host) {
  const pinned = !host.pinned;
  const verb = pinned ? 'pin' : 'unpin';
  void optimistic(
    () => setPinned(host.id, pinned),
    async () => {
      const current = catalog.hosts.find((h) => h.id === host.id) ?? host;
      const result = await request<Host>(
        `/api/hosts/${encodeURIComponent(host.id)}`,
        { method: 'PUT', body: JSON.stringify({ ...current, pinned }) },
      );
      // A later change may be on screen already.
      catalog.hosts = catalog.hosts.map((h) =>
        h.id === host.id ? { ...result, pinned: h.pinned } : h,
      );
    },
    () => setPinned(host.id, !pinned),
    { key: `pin:${host.id}`, failed: `Could not ${verb} ${host.name}.` },
  );
}
export async function remove() {
  if (!ui.deleting) return;
  ui.busy = true;
  ui.deleteError = '';
  try {
    const host = ui.deleting;
    await request(`/api/hosts/${encodeURIComponent(host.id)}`, {
      method: 'DELETE',
    });
    catalog.hosts = catalog.hosts.filter((h) => h.id !== host.id);
    record(host.name, 'Profile deleted', host.id);
    ui.deleting = null;
    toast({ text: 'Host deleted.', tone: 'ok' });
  } catch (e) {
    ui.deleteError = `Could not delete the host. ${message(e)}`;
  } finally {
    ui.busy = false;
  }
}
