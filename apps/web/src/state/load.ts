// The first load, and the reload after an import.
import { toast } from '../lib/toast.svelte';
import { setFileTrust } from '../ssh';
import type { Host, RuntimeInfo } from '../types';
import { accountRequest } from './account.svelte';
import { lastWorkspaceKey } from './device';
import { catalog } from './hosts.svelte';
import { layoutState, refreshLayouts, restoreSaved } from './layouts.svelte';
import { link, request } from './link.svelte';
import { message } from './types';
import { ui } from './ui.svelte';

let dismissFailure = () => {};

export async function load() {
  ui.loading = true;
  dismissFailure();
  try {
    [catalog.hosts, link.runtime] = await Promise.all([
      request<Host[]>('/api/hosts'),
      request<RuntimeInfo>('/api/runtime'),
    ]);
    catalog.loaded = true;
    setFileTrust(!!link.runtime.knownHostsFile);
    if (!layoutState.startupApplied) {
      if (layoutState.restoreStartup) {
        try {
          const raw = localStorage.getItem(lastWorkspaceKey);
          if (raw) restoreSaved(JSON.parse(raw));
        } catch {
          layoutState.error =
            'Could not load the last workspace on this device.';
        }
      }
      layoutState.startupApplied = true;
    }
    void refreshLayouts();
    if (link.runtime?.syncEnabled) void accountRequest({ action: 'status' });
  } catch (e) {
    // A refused token has its own screen.
    if ((e as { status?: number }).status !== 401)
      dismissFailure = toast({
        text: `Could not load rs-termix. ${message(e)}`,
        tone: 'bad',
        key: 'load',
        action: { label: 'Retry', run: () => void load() },
      });
  } finally {
    ui.loading = false;
  }
}
