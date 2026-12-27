// What Files says to the runtime, and the names it shows.
import { plain } from '../lib/format';
import type { Api } from '../transport';
import type { Host } from '../types';

export type Kind = 'file' | 'folder' | 'link' | 'other';
export type Entry = {
  name: string;
  kind: Kind;
  size: number;
  /** Seconds since 1970. */
  modified?: number | null;
  mode?: number | null;
  linkFolder: boolean;
  /** False: the name cannot be addressed. It is shown, without actions. */
  usable: boolean;
};
/** `key` is unique in one folder. It is never sent. */
export type Row = Entry & { key: string };
export type Protocol = 'sftp' | 'ftps' | 'ftp';
export type Listing = {
  protocol: Protocol;
  home?: string;
  path: string;
  entries: Entry[];
  cursor?: string | null;
  total: number;
  hidden: number;
  truncated: boolean;
};
export type Endpoint = { protocol: Protocol; port: number; username: string };
export type Conflict = {
  path: string;
  kind: Kind;
  size: number;
  modified?: number | null;
  replaceable: boolean;
};
/** What a delete or a permission change will do, and the ticket for that. */
export type Review = {
  ticket: string;
  digest: string;
  files: number;
  folders: number;
  links: number;
  bytes: number;
  sample: string[];
};
export type Newline = 'lf' | 'crlf' | 'mixed';
/** A file as the editor gets it, with LF line ends. */
export type Opened = {
  /** Links followed: the path to save to. */
  path: string;
  text: string;
  encoding: string;
  newline: Newline;
  mode?: number | null;
  /** Null: only a save can tell. */
  writable?: boolean | null;
  revision: string;
};
export type Moved = {
  moved: { from: string; to: string }[];
  conflicts: Conflict[];
  failed: { path: string; error: string; code: string }[];
};

export type Failure = {
  message: string;
  status?: number;
  code?: string;
  hostKey?: unknown;
  /** The rest of the reply: a taken name, a certificate. */
  body: {
    kind?: Kind;
    size?: number;
    modified?: number | null;
    certificate?: { sha256: string; reason?: string; stored?: string };
    /** What is stored for this host, with a refusal that asks about it. */
    endpoint?: Endpoint;
  };
};
export function failure(error: unknown): Failure {
  const e = (error ?? {}) as Partial<Failure>;
  return {
    // The runtime puts server paths into its messages.
    message:
      error instanceof Error
        ? shownPath(error.message)
        : 'File operation failed',
    status: e.status,
    code: e.code,
    hostKey: e.hostKey,
    body: e.body ?? {},
  };
}
/** The connection is gone, not merely this one request refused. */
export const isLost = (e: Failure) => e.code === 'closed' || !e.status;

export const target = (host: Host) => ({
  id: host.id,
  address: host.address,
  port: host.port,
  username: host.username,
});

export function call<T>(api: Api, host: Host, op: Record<string, unknown>) {
  return api.request<T>('/api/files/v2', {
    method: 'POST',
    body: JSON.stringify({ target: target(host), op }),
  });
}

// Names come from the server. These two are for the screen only: what goes back
// to the server is the name as it came.
export const shown = (name: string) => plain(name, 4096) || '(unnamed)';
export const shownPath = (path: string) => plain(path, 8192);

export const join = (folder: string, name: string) =>
  `${folder.replace(/\/$/, '')}/${name}`;
export const parent = (path: string) =>
  path.replace(/\/+$/, '').replace(/\/[^/]*$/, '') || '/';
export const lastName = (path: string) =>
  path.replace(/\/+$/, '').split('/').pop() || '/';

/** Why a typed name cannot be used, or nothing. */
export function badName(name: string) {
  if (!name) return 'Enter a name.';
  if (name === '.' || name === '..' || /[/\p{Cc}]/u.test(name))
    return 'A name cannot be "." or "..", or hold "/" or control characters.';
}

/** 0o754 → "rwxr-xr--". */
export function permissions(mode: number | null | undefined) {
  if (mode === null || mode === undefined) return '';
  const text = [...'rwxrwxrwx']
    .map((letter, i) => (mode & (0o400 >> i) ? letter : '-'))
    .join('');
  const special = mode >> 9;
  return special ? `${text} +${special.toString(8)}` : text;
}
