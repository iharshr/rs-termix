// Terminal sessions: connecting, the questions before it and closing.
import { toast } from '../lib/toast.svelte';
import type {
  DockerCallbacks,
  Host,
  NewHost,
  ScriptRun,
  Session,
} from '../types';
import { moved } from './device';
import { catalog, record } from './hosts.svelte';
import { activateTab, close, editorHolds, workspace } from './tabs.svelte';
import { emptyHost, sameEndpoint } from './types';
import { closeDrawer, ui } from './ui.svelte';

class Sessions {
  list = $state<Session[]>([]);
  closing = $state<Session | null>(null);
  /** The question takes the place of one that was just answered. */
  follows = $state(false);
}
export const sessions = new Sessions();

/** Each terminal pane owns its socket, and says here how to end it. */
export const disconnectors = new Map<string, () => void>();
export const disconnect = (id: string) => disconnectors.get(id)?.();

export function runScript(host: Host, script: ScriptRun) {
  const id = crypto.randomUUID();
  // One request per click, even if the terminal component is remounted.
  let pending: ScriptRun | undefined = script;
  const takeScript = () => {
    const run = pending;
    pending = undefined;
    return run;
  };
  sessions.list = [
    ...sessions.list,
    { id, host, takeScript, quick: false, status: 'Requesting session…' },
  ];
  workspace.tabs = [
    ...workspace.tabs,
    { id, kind: 'terminal', title: `${host.name} · Script` },
  ];
  activateTab(id);
}
export const openContainerShell: DockerCallbacks['onshell'] = (
  ticket,
  title,
  again,
  container,
) => {
  const id = crypto.randomUUID();
  const host = {
    ...emptyHost(),
    id: `container-${id}`,
    name: title,
  };
  sessions.list = [
    ...sessions.list,
    {
      id,
      host,
      quick: false,
      shell: { container, ticket, title, again },
      status: 'Requesting session…',
    },
  ];
  // Without a host, so the tab is never saved in a layout.
  workspace.tabs = [...workspace.tabs, { id, kind: 'terminal', title }];
  activateTab(id);
  closeDrawer();
};
export function connect(
  host: Host,
  quick = false,
  directory?: string,
  restoredId?: string,
) {
  closeDrawer();
  // First use and changed keys are asked about by the SSH engine itself.
  if (quick || moved(host))
    ui.confirmation = { host, quick, directory, restoredId };
  else openTerminal(host, quick, directory, restoredId);
}
export function quick(host: NewHost) {
  connect({ ...host, id: `quick-${crypto.randomUUID()}` }, true);
}
export function confirmConnect() {
  if (!ui.confirmation) return;
  const { host, quick, directory, restoredId } = ui.confirmation;
  ui.confirmation = null;
  openTerminal(host, quick, directory, restoredId);
}
export function openTerminal(
  host: Host,
  quick: boolean,
  directory?: string,
  restoredId?: string,
) {
  if (
    restoredId &&
    (!catalog.hosts.some((h) => sameEndpoint(h, host)) ||
      !workspace.tabs.some((t) => t.id === restoredId))
  ) {
    toast({
      text: 'Could not connect. The host changed. Reopen the terminal from the current profile.',
      tone: 'bad',
      key: 'connect',
    });
    return;
  }
  const id = restoredId ?? crypto.randomUUID();
  sessions.list = [
    ...sessions.list,
    { id, host, quick, directory, status: 'Requesting session…' },
  ];
  if (!restoredId)
    workspace.tabs = [
      ...workspace.tabs,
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
export const isLive = (s: Session) =>
  s.status === 'Terminal open' || s.status === 'Reconnecting…';
// Live sessions that still have to be asked about.
let waiting: string[] = [];
/** Closes tabs. Live sessions ask first, one after the other. */
export function requestClose(...ids: string[]) {
  closeTabs(ids, false);
}
function closeTabs(ids: string[], follows: boolean) {
  // Editors ask before anything else closes, one question at a time. A
  // discarded one closes at once; Cancel keeps all that is left.
  for (const id of ids) {
    const rest = () => {
      close(id);
      closeTabs(
        ids.filter((other) => other !== id),
        true,
      );
    };
    if (editorHolds(id, rest, follows)) return;
  }
  waiting = [];
  for (const id of ids) {
    const session = sessions.list.find((s) => s.id === id);
    if (session && isLive(session)) waiting.push(id);
    else close(id);
  }
  ask(follows);
}
function ask(follows: boolean) {
  const id = waiting.shift();
  sessions.follows = follows;
  sessions.closing = sessions.list.find((s) => s.id === id) ?? null;
}
export function confirmClose() {
  if (sessions.closing) close(sessions.closing.id);
  ask(true);
}
export function cancelClose() {
  waiting = [];
  sessions.closing = null;
}
export function markSession(id: string, change: Partial<Session>) {
  const current = sessions.list.find((s) => s.id === id);
  if (
    !current ||
    Object.entries(change).every(
      ([key, value]) => current[key as keyof Session] === value,
    )
  )
    return;
  sessions.list = sessions.list.map((s) =>
    s.id === id ? { ...s, ...change } : s,
  );
}
