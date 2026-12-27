// The account and sync status, and the shell settings that sync keeps.
import { toast } from '../lib/toast.svelte';
import type { AccountRequest, AccountStatus } from '../account';
import type { Host } from '../types';
import { catalog } from './hosts.svelte';
import { layoutState, refreshLayouts } from './layouts.svelte';
import { link, request } from './link.svelte';
import { open, workspace } from './tabs.svelte';
import { message } from './types';
import { cancelRailHover, narrow, ui } from './ui.svelte';

class Account {
  status = $state<AccountStatus | null>(null);
  pending = $state(false);
  error = $state('');
  // Tells one failure from the next, also when both read the same.
  failures = $state(0);
  generation = $state<number | undefined>(undefined);
}
export const account = new Account();
let queuedSettings: AccountRequest | null = null;
let appliedSettings = '';
// The error shown came from a request that was sent by itself.
let quietError = false;

/**
 * Returns why it failed, and '' when it did not or was not sent. `automatic`
 * marks a request the user did not ask for.
 */
export async function accountRequest(body: AccountRequest, automatic = false) {
  if (!link.runtime?.syncEnabled) return '';
  if (account.pending) {
    if (body.action === 'settings') queuedSettings = body;
    return '';
  }
  account.pending = true;
  // Polls, settings saves and automatic checks come by themselves, so they do
  // not take away the explanation of what the user did.
  const quiet =
    automatic || body.action === 'status' || body.action === 'settings';
  if (!quiet) account.error = '';
  let failed = '';
  try {
    const next = await request<AccountStatus>('/api/sync', {
      method: 'POST',
      body: JSON.stringify(body),
    });
    const settingsKey = JSON.stringify(next.settings);
    if (!queuedSettings && settingsKey !== appliedSettings) {
      ui.railPinned = next.settings.railPinned;
      ui.sidebarOpen = !narrow.matches && next.settings.sidebarOpen;
      if (!layoutState.workspaceRestored)
        workspace.splitStacked = next.settings.splitStacked;
      ui.sidebarWidth = next.settings.sidebarWidth;
      appliedSettings = settingsKey;
    }
    if ((account.generation ?? 0) !== next.generation) {
      catalog.hosts = await request<Host[]>('/api/hosts');
      await refreshLayouts();
      toast({
        text: 'Workspace updated. Review synced scripts before running them.',
        key: 'sync',
      });
    } else if (
      workspace.active !== 'account' &&
      next.detail !== account.status?.detail &&
      next.detail.startsWith('Sync needs attention')
    ) {
      toast({
        text: next.detail,
        tone: 'bad',
        key: 'sync',
        action: {
          label: 'Open Account',
          run: () => open('account', 'Account & sync'),
        },
      });
    }
    account.generation = next.generation;
    account.status = next;
    // A later one that works ends what an earlier such request reported.
    if (quiet && quietError) account.error = '';
  } catch (e) {
    failed = message(e);
    account.error = failed;
    account.failures++;
    quietError = quiet;
    if (account.status) account.status = { ...account.status, ticket: '' };
  } finally {
    account.pending = false;
    if (queuedSettings) {
      const next = queuedSettings;
      queuedSettings = null;
      void accountRequest(next);
    }
  }
  return failed;
}

export function persistSettings() {
  if (!link.runtime?.syncEnabled) return;
  const settings = {
    railPinned: ui.railPinned,
    sidebarOpen: narrow.matches
      ? (account.status?.settings.sidebarOpen ?? true)
      : ui.sidebarOpen,
    splitStacked: workspace.splitStacked,
    sidebarWidth: Math.round(ui.sidebarWidth),
  };
  appliedSettings = JSON.stringify(settings);
  void accountRequest({ action: 'settings', settings });
}

export function setSidebar(open: boolean) {
  cancelRailHover();
  ui.sidebarOpen = open;
  persistSettings();
}
export function chooseMode(next: typeof ui.mode) {
  ui.mode = next;
  setSidebar(true);
}
export function searchHosts() {
  chooseMode('hosts');
  requestAnimationFrame(() => document.getElementById('host-search')?.focus());
}
