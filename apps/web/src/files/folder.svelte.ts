// The folder a Files tab shows, read in pages.
import {
  call,
  failure,
  type Failure,
  type Listing,
  type Protocol,
  type Row,
} from './api';
import type { Api } from '../transport';
import type { Host } from '../types';

export type Column = 'name' | 'size' | 'modified' | 'mode';
export type Sort = { by: Column; up: boolean };

const names = new Intl.Collator(undefined, { numeric: true });
const isFolder = (row: Row) =>
  row.kind === 'folder' || (row.kind === 'link' && row.linkFolder);

export class Folder {
  /** The last listing that arrived, without its entries. */
  listing = $state.raw<Omit<Listing, 'entries' | 'cursor'>>();
  rows = $state.raw<Row[]>([]);
  home = $state<string>();
  /** The folder being read. */
  loading = $state<string | null>(null);
  more = $state(false);
  /** A failed read, and the folder it was for. */
  error = $state.raw<(Failure & { target?: string }) | null>(null);
  filter = $state('');
  sort = $state.raw<Sort>({ by: 'name', up: true });
  selected = $state.raw(new Set<string>());
  active = $state<string>();
  #generation = 0;

  readonly path = $derived(this.listing?.path);
  readonly visible = $derived.by(() => {
    const wanted = this.filter.toLocaleLowerCase();
    const rows = wanted
      ? this.rows.filter((row) => row.name.toLocaleLowerCase().includes(wanted))
      : this.rows;
    const { by, up } = this.sort;
    // The server sends folders first, then by natural name.
    if (by === 'name' && up) return rows;
    const value = (row: Row) =>
      by === 'size'
        ? row.size
        : by === 'modified'
          ? (row.modified ?? 0)
          : by === 'mode'
            ? (row.mode ?? 0)
            : 0;
    return [...rows].sort(
      (a, b) =>
        Number(isFolder(b)) - Number(isFolder(a)) ||
        (value(a) - value(b) || names.compare(a.name, b.name)) * (up ? 1 : -1),
    );
  });

  #api: Api;
  #host: () => Host;
  /** Called for every failure, so that a question can be asked. */
  #failed: (error: Failure) => void;
  constructor(api: Api, host: () => Host, failed: (error: Failure) => void) {
    this.#api = api;
    this.#host = host;
    this.#failed = failed;
  }

  /** Reads `target`, or the home folder. Resolves to whether it arrived. */
  async go(target?: string) {
    const g = ++this.#generation;
    const host = this.#host();
    this.loading = target ?? '';
    this.more = false;
    this.error = null;
    // Pages of a long folder are numbered through, for their keys.
    let count = 0;
    const keyed = (reply: Listing) =>
      reply.entries.map((entry) => {
        count++;
        return { ...entry, key: entry.usable ? entry.name : `/${count}` };
      });
    try {
      let reply = await call<Listing>(
        this.#api,
        host,
        this.home === undefined || target === undefined
          ? {
              action: 'open',
              ...(target === undefined ? {} : { path: target }),
            }
          : { action: 'list', path: target },
      );
      if (g !== this.#generation) return false;
      const same = reply.path === this.path;
      if (!same) {
        this.filter = '';
        this.selected = new Set();
        this.active = undefined;
      }
      this.home = reply.home ?? this.home;
      const { entries: _, cursor: __, ...listing } = reply;
      // A folder read again keeps its rows until all pages are there.
      const rows = keyed(reply);
      this.listing = listing;
      if (!same || !reply.cursor) this.rows = rows;
      this.loading = null;
      this.more = !!reply.cursor;
      while (reply.cursor) {
        reply = await call<Listing>(this.#api, host, {
          action: 'list',
          path: listing.path,
          cursor: reply.cursor,
        });
        if (g !== this.#generation) return false;
        for (const row of keyed(reply)) rows.push(row);
        if (!same) this.rows = rows.slice();
      }
      if (same) this.rows = rows;
      this.more = false;
      const there = new Set(this.rows.map((row) => row.key));
      this.selected = new Set([...this.selected].filter((k) => there.has(k)));
      return true;
    } catch (e) {
      if (g !== this.#generation) return false;
      this.loading = null;
      this.more = false;
      this.error = { ...failure(e), target };
      this.#failed(this.error);
      return false;
    }
  }
  refresh() {
    return this.go(this.path);
  }
  /** Adds or replaces one row after a change, without reading again. */
  put(row: Row, instead?: string) {
    const rows = this.rows.filter(
      (other) => other.key !== row.key && other.key !== instead,
    );
    const at = rows.findIndex(
      (other) =>
        Number(isFolder(row)) - Number(isFolder(other)) > 0 ||
        (isFolder(row) === isFolder(other) &&
          names.compare(row.name, other.name) < 0),
    );
    rows.splice(at < 0 ? rows.length : at, 0, row);
    this.rows = rows;
    this.selected = new Set();
    this.active = row.key;
  }
  get protocol(): Protocol | undefined {
    return this.listing?.protocol;
  }
  stop() {
    this.#generation++;
    this.loading = null;
    this.more = false;
  }
}
