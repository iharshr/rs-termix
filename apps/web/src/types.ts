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
};
export type NewHost = Omit<Host, 'id' | 'hasPrivateKey'>;
export type HostWrite = NewHost & {
  privateKey?: string;
  removePrivateKey?: boolean;
};
export type RuntimeInfo = {
  version: string;
  uptimeSeconds: number;
  terminalEnabled: boolean;
  dockerEnabled: boolean;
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
