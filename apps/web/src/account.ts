export type SyncSettings = {
  railPinned: boolean;
  sidebarOpen: boolean;
  splitStacked: boolean;
  sidebarWidth: number;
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
  remember?: boolean;
  settings?: SyncSettings;
};
