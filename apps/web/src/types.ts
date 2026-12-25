export type Host = {
  id: string;
  name: string;
  address: string;
  port: number;
  username: string;
  folder: string;
  tags: string[];
  pinned: boolean;
  hasPrivateKey?: boolean;
  savedPassword?: boolean;
  savedPassphrase?: boolean;
  auth?: AuthPreference;
  sshEngine?: SshEngine;
  notice?: string;
};
export type AuthPreference = 'auto' | 'key' | 'password' | 'agent';
export type SshEngine = 'builtin' | 'system';
export type NewHost = Omit<
  Host,
  | 'id'
  | 'hasPrivateKey'
  | 'savedPassword'
  | 'savedPassphrase'
  | 'auth'
  | 'sshEngine'
  | 'notice'
>;
export type HostWrite = NewHost & {
  privateKey?: string;
  removePrivateKey?: boolean;
  password?: string;
  passphrase?: string;
  remember?: boolean;
  forgetSaved?: boolean;
  auth?: AuthPreference;
  sshEngine?: SshEngine;
};
export type SaveResult =
  | { host: Host; error?: undefined }
  | { host?: undefined; error: string; code?: string };
export type RuntimeInfo = {
  version: string;
  uptimeSeconds: number;
  terminalEnabled: boolean;
  dockerEnabled: boolean;
  keyringAvailable?: boolean;
  knownHostsFile?: boolean;
  projectsEnabled?: boolean;
  syncEnabled?: boolean;
  aiConfigured: boolean;
  aiProviders?: {
    id: string;
    name: string;
    enabled: boolean;
    detail: string;
  }[];
};
export type Session = {
  id: string;
  host: Host;
  quick: boolean;
  directory?: string;
  status?: string;
  takeScript?: () => ScriptRun | undefined;
};
export type Activity = {
  at: number;
  name: string;
  action: string;
  hostId?: string;
};
export type SidebarMode = 'hosts' | 'quick' | 'connections';

export type SavedScript = {
  id: string;
  revision: string;
  name: string;
  command: string;
  directory: string;
  parameters: string[];
};
export type ScriptRun = {
  id: string;
  revision: string;
  values: string[];
  preview: string;
};
