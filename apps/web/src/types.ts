export type Host = {
  id: string;
  name: string;
  address: string;
  port: number;
  username: string;
  folder: string;
  tags: string[];
  pinned: boolean;
};
export type NewHost = Omit<Host, 'id'>;
export type RuntimeInfo = {
  version: string;
  uptimeSeconds: number;
  terminalEnabled: boolean;
  aiConfigured: boolean;
};
export type Session = {
  id: string;
  host: Host;
  quick: boolean;
  directory?: string;
  status?: string;
};
export type Activity = {
  at: number;
  name: string;
  action: string;
  hostId?: string;
};
export type SidebarMode = 'hosts' | 'quick' | 'connections';
