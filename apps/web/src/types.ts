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
  /** The command that started this runtime, shell-quoted and without token. */
  command?: string | null;
  /** The shell the command is quoted for, when only one reads it. */
  commandShell?: string | null;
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
  /** The connection failed, a question waits, or output nobody has seen. */
  failed?: boolean;
  question?: boolean;
  unseen?: boolean;
  /**
   * A shell in a container, not an SSH connection: `host` is only a
   * placeholder, and the session is never saved or opened again by itself.
   */
  shell?: {
    container: string;
    ticket: StreamTicket;
    title: string;
    again: () => Promise<StreamTicket>;
  };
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

/** What the VPN supervisor of the runtime shows. */
export type VpnStage =
  | 'off'
  | 'resolving'
  | 'signing-in'
  | 'approval'
  | 'configuring'
  | 'connected'
  | 'reconnecting'
  | 'disconnecting'
  | 'needs-sign-in'
  | 'failed';
export type VpnStatus = {
  id: string;
  name: string;
  stage: VpnStage;
  /** Connected since, Unix ms. */
  since?: number;
  address?: string;
  server?: string;
  /** From the actual routes. Missing when they are not known. */
  routing?: 'all' | 'all-ipv4' | 'vpn-only';
  bytesIn?: number;
  bytesOut?: number;
  attempt: number;
  retryInMs?: number;
  asking: boolean;
  error?: { code: string; message: string };
  notice?: string;
};
export type VpnRouting = 'all' | 'vpn-only' | 'server';
/** Only what the page reads. The rest goes back to the server as it came. */
export type OpenVpnSpec = {
  remotes: { host: string; port: number; proto: string }[];
  needs: string[];
  password: boolean;
  routing: VpnRouting;
  unchecked?: boolean;
};
export type NetworkSpec = {
  name: string;
  kind: 'local' | 'remote' | 'dynamic' | 'openconnect' | 'openvpn';
  host?: Pick<Host, 'id' | 'address' | 'username' | 'port'> | null;
  listenPort?: number;
  target?: string;
  targetPort?: number;
  gateway?: string;
  protocol?: string;
  username?: string;
  group?: string;
  os?: string;
  needs?: string[];
  openvpn?: OpenVpnSpec;
};
export type NetworkRow = {
  profile: { id: string; revision: string; spec: NetworkSpec };
  review: string;
  state: string;
  detail: string;
  canStart: boolean;
  running: boolean;
  savedPassword: boolean;
  savedPins: number;
  code?: string;
  hostKey?: unknown;
  traffic?: {
    connections: number;
    total: number;
    sent: number;
    received: number;
    lastError?: string;
  };
  vpn?: VpnStatus;
  options?: { reconnect: boolean; onLaunch: boolean };
  savedPassphrase?: boolean;
  missing?: string[];
};
export type NetworkListing = {
  rows: NetworkRow[];
  keyringLabel: string;
  keyringAvailable: boolean;
  tunnelsEnabled: boolean;
  /** Saved profiles of a newer version. */
  unreadable: number;
  desktopSignIn: boolean;
  /** What to do before a kind of VPN works here, or null. */
  setup: { openvpn: string | null; openconnect: string | null };
};
export type ImportLine = { line: number; directive: string; text: string };
export type VpnImport = {
  name: string;
  username?: string;
  hasPassword: boolean;
  openvpn: OpenVpnSpec;
  review: {
    servers: string[];
    signIn: string[];
    routing: string[];
    included: string[];
    missing: { material: string; fileName: string }[];
    warnings: string[];
    refused: ImportLine[];
    ignored: ImportLine[];
    unknown: ImportLine[];
    problems: ImportLine[];
    signInFile: string | null;
  };
};
/** `data` is base64. */
export type DataFile = { name: string; data: string };
export type ImportFiles = {
  file: { name: string; text: string };
  files: DataFile[];
  skipUnknown?: boolean;
};
export type SaveVpn = {
  id?: string;
  revision?: string;
  spec: NetworkSpec;
  import?: ImportFiles;
  certificate?: { files: DataFile[] };
  removeCertificate?: boolean;
  password?: string;
  passphrase?: string;
  remember: boolean;
  connect: boolean;
};

/** What the reply to a request for a stream or a container shell holds. */
export type StreamTicket = { id: string; ticket: string };
/** What would be lost if this browser tab were closed now. */
export type PageState = { uploading: boolean; dirty: boolean };
export type FilesCallbacks = {
  onstate: (state: PageState) => void;
  onscripts: (host: Host, folder: string) => void;
  onterminal: (host: Host, folder: string) => void;
};
export type DockerCallbacks = {
  /** Opens a shell in a container as a workspace tab. */
  onshell: (
    ticket: StreamTicket,
    title: string,
    again: () => Promise<StreamTicket>,
    container: string,
  ) => void;
};
export type DashboardCallbacks = {
  ondocker: (host: Host) => void;
};
