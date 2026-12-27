import { linkFetch } from './state/link.svelte';

export type SyncSettings = {
  railPinned: boolean;
  sidebarOpen: boolean;
  splitStacked: boolean;
  sidebarWidth: number;
};
type HeldProfile = {
  address: string;
  port: number;
  username: string;
};
/** A change from another device that waits for a decision on this one. */
export type HeldChange = {
  review: string;
  label: string;
  deleted: boolean;
  edited: boolean;
  local: HeldProfile | null;
  remote: HeldProfile | null;
  key: boolean;
  scripts: number;
  folders: number;
  remoteScripts: number;
  remoteFolders: number;
};
export type AccountStatus = {
  configured: boolean;
  managed: boolean;
  oauth: boolean;
  cliAvailable: boolean;
  needsSetup: boolean;
  login: string;
  code: string;
  repo: string;
  detail: string;
  automatic: boolean;
  remembered: boolean;
  busy: boolean;
  ticket: string;
  generation: number;
  lastSync: number;
  held?: HeldChange[];
  settings: SyncSettings;
};
export type AccountRequest = {
  action: string;
  useCli?: boolean;
  clientId?: string;
  token?: string;
  repo?: string;
  passphrase?: string;
  ticket?: string;
  hold?: string;
  remember?: boolean;
  settings?: SyncSettings;
};

// The workspace keeps the runtime token here for the lifetime of the browser tab.
export async function fetchDiagnostics(): Promise<Blob> {
  let token = '';
  try {
    token = sessionStorage.getItem('termix-token') || '';
  } catch {}
  const response = await linkFetch('/api/diagnostics', {
    headers: {
      'X-Rs-Termix-Request': '1',
      ...(token ? { Authorization: `Bearer ${token}` } : {}),
    },
  });
  if (!response.ok) throw new Error('Diagnostics request failed');
  return response.blob();
}
