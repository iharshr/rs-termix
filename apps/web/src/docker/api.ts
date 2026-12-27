// The shapes of POST /api/docker, and the text of what a server sends.
import { plain } from '../lib/format';

export type Tab =
  'containers' | 'images' | 'volumes' | 'networks' | 'compose' | 'backups';
export type Choice =
  | { kind: 'auto' }
  | { kind: 'context'; name: string }
  | { kind: 'socket'; path: string };
export type Found = { choice: Choice; label: string };
export type Engine = {
  label: string;
  flavor: 'docker' | 'podman';
  endpoint: string;
  version: string;
};
export type Port = { host?: string; container: string };
export type Container = {
  id: string;
  name: string;
  image: string;
  state: string;
  status: string;
  health?: string;
  ports: Port[];
  project?: string;
  service?: string;
};
export type Image = {
  id: string;
  tags: string[];
  dangling: boolean;
  recovery: boolean;
  created: number;
  size?: number;
};
export type Volume = { name: string; driver: string; created?: string };
export type Network = {
  id: string;
  name: string;
  driver: string;
  internal: boolean;
  subnets: string[];
  containers: string[];
  builtin: boolean;
};
/** A Compose service or a saved archive of the older listings. */
export type Row = {
  kind: string;
  id: string;
  name: string;
  image: string;
  status: string;
  file?: string;
  recovery?: boolean;
};
export type StackService = {
  name: string;
  image: string;
  containers: string[];
  running: number;
  file?: string;
  /** Why "Back up & update" cannot handle it. */
  reason?: string;
};
/** A Compose project, also one without containers. */
export type Stack = {
  project: string;
  directory?: string;
  files: string[];
  running: number;
  total: number;
  services: StackService[];
  saved: boolean;
  up: boolean;
};
export type Backup = {
  file: string;
  remote: boolean;
  kind: 'image' | 'volume';
  subject: string;
  size: number;
  /** Seconds since 1970, 0 if unknown. */
  created: number;
  tag?: string;
};
export type Progress = {
  phase: string;
  bytes?: number;
  total?: number;
  line?: string;
};
export type Outcome = {
  name: string;
  ok: boolean;
  error?: string;
};
export type Job = {
  id: string;
  label: string;
  running: boolean;
  stalled: boolean;
  detail: string;
  code?: string;
  progress: Progress;
  results?: Outcome[];
  /** A volume that a failed restore left. */
  partial?: string;
};
export type Group = {
  kind: string;
  selected: boolean;
  confirm: boolean;
  items: { name: string; size?: number; note?: string }[];
  count: number;
  size?: number;
};
export type Inspection = {
  summary: {
    image: string;
    command: string[];
    created: string;
    state: string;
    exitCode: number | null;
    health: string | null;
    restart: string;
    ports: Port[];
    mounts: { source: string; target: string; readOnly: boolean }[];
    networks: { network: string; addresses: string[] }[];
    labels: Record<string, string>;
    limits: { memory: number | null; cpus: number | null };
    environment: string[];
  };
  raw: string;
};
export type Review = { digest: string; lines: string[]; warnings: string[] };
export type Reply = {
  rows: Row[];
  detail: string;
  ticket: string | null;
  job: string | null;
  running: boolean;
  code?: string;
  engine?: Engine;
  unencrypted?: boolean;
  engines?: Found[];
  containers?: Container[];
  images?: Image[];
  volumes?: Volume[];
  networks?: Network[];
  drivers?: string[];
  jobs?: Job[];
  review?: Review;
  total?: number;
  skipped?: number;
  groups?: Group[];
  results?: Outcome[];
  inspect?: Inspection;
  stacks?: Stack[];
  project?: string;
  backups?: Backup[];
  partial?: string;
};
export type Op = {
  action: string;
  id?: string;
  ids?: string[];
  kind?: string;
  verb?: string;
  image?: string;
  name?: string;
  driver?: string;
  subnet?: string;
  internal?: boolean;
  force?: boolean;
  volumes?: boolean;
  typed?: string;
  groups?: string[];
  confirm?: boolean;
  engine?: Choice;
  local?: boolean;
  remote?: boolean;
  live?: boolean;
  file?: string;
  job?: string;
  reveal?: boolean;
  project?: string;
  path?: string;
  volume?: string;
};

/** Server text of several lines: each without controls and bidi marks. */
export const lines = (text: string, limit = 4000) =>
  text
    .split('\n')
    .map((line) => plain(line, limit))
    .join('\n');

export const count = (n: number, one: string) =>
  `${n.toLocaleString()} ${one}${n === 1 ? '' : 's'}`;

/** "a, b and c". */
export const joined = (parts: string[]) =>
  parts.length < 2
    ? (parts[0] ?? '')
    : `${parts.slice(0, -1).join(', ')} and ${parts.at(-1)}`;

/** A name that a new container or network may have. */
export const validName = (name: string) =>
  /^[A-Za-z0-9][A-Za-z0-9_.-]{0,127}$/.test(name);
