// The hosts of the panel as plain data: searched, sorted and laid out as the
// rows of a tree. And the one field of Quick Connect.
import type { Host } from '../types';

export type Entry = {
  host: Host;
  name: string;
  pinned: boolean;
  tags: string[];
  /** The folder of each level: 'a', 'a/b'. */
  path: string[];
  /** Everything a search looks at, lower case. */
  text: string;
};
export type Row =
  | { type: 'folder'; path: string; depth: number; count: number }
  | { type: 'host'; entry: Entry; depth: number };

/** 0: A to Z, 1: Z to A, 2: pinned first. */
export type Sort = 0 | 1 | 2;
export const SORTS = ['A to Z', 'Z to A', 'pinned first'] as const;

// The depth of imported paths is bounded, and every host is kept.
function levels(folder: string) {
  const parts = folder.split('/').filter(Boolean);
  if (parts.length > 12)
    parts.splice(11, parts.length, parts.slice(11).join(' › '));
  return parts.map((_, i) => parts.slice(0, i + 1).join('/'));
}

// Read once from the hosts, which are reactive and slow to read many times.
export function indexHosts(hosts: Host[]): Entry[] {
  return hosts.map((host) => {
    const { name, address, username, folder } = host;
    const tags = [...host.tags];
    return {
      host,
      name,
      pinned: host.pinned,
      tags,
      path: levels(folder),
      text: `${name} ${address} ${username} ${folder} ${tags.join(' ')}`.toLowerCase(),
    };
  });
}

const collator = new Intl.Collator();
export function sortHosts(entries: Entry[], sort: Sort) {
  const byName = (a: Entry, b: Entry) => collator.compare(a.name, b.name);
  return [...entries].sort(
    sort === 1
      ? (a, b) => byName(b, a)
      : sort === 2
        ? (a, b) => Number(b.pinned) - Number(a.pinned) || byName(a, b)
        : byName,
  );
}

export function folderCounts(entries: Entry[]) {
  const counts = new Map<string, number>();
  for (const { path } of entries)
    for (const folder of path)
      counts.set(folder, (counts.get(folder) ?? 0) + 1);
  return counts;
}

/** Folders before hosts, and of a closed folder only itself. */
export function treeRows(
  entries: Entry[],
  counts: Map<string, number>,
  isOpen: (path: string) => boolean,
): Row[] {
  type Node = { folders: string[]; hosts: Entry[] };
  const nodes = new Map<string, Node>([['', { folders: [], hosts: [] }]]);
  for (const entry of entries) {
    let parent = nodes.get('')!;
    for (const path of entry.path) {
      let node = nodes.get(path);
      if (!node) {
        nodes.set(path, (node = { folders: [], hosts: [] }));
        parent.folders.push(path);
      }
      parent = node;
    }
    parent.hosts.push(entry);
  }
  const rows: Row[] = [];
  const add = ({ folders, hosts }: Node, depth: number) => {
    for (const path of folders.sort(collator.compare)) {
      rows.push({ type: 'folder', path, depth, count: counts.get(path) ?? 0 });
      if (isOpen(path)) add(nodes.get(path)!, depth + 1);
    }
    for (const entry of hosts) rows.push({ type: 'host', entry, depth });
  };
  add(nodes.get('')!, 0);
  return rows;
}

export type Destination = {
  address: string;
  username?: string;
  port?: number;
  badPort?: boolean;
};

/** "host", "user@host", "user@host:port" or "user@[IPv6]:port". */
export function parseDestination(text: string): Destination {
  const value = text.trim();
  const at = value.lastIndexOf('@');
  const username = at > 0 ? value.slice(0, at) : undefined;
  let address = value.slice(at + 1),
    port: string | undefined;
  const bracketed = /^\[([^\]]*)\](?::(.*))?$/.exec(address);
  if (bracketed) [, address, port] = bracketed;
  // More than one colon without brackets is an IPv6 address.
  else if (address.indexOf(':') === address.lastIndexOf(':'))
    [address, port] = address.split(':');
  if (port === undefined) return { address, username };
  const number = /^\d{1,5}$/.test(port) ? Number(port) : 0;
  return number >= 1 && number <= 65535
    ? { address, username, port: number }
    : { address, username, badPort: true };
}
