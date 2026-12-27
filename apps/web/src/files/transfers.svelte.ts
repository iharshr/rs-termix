// The transfers of the runtime, shared by every Files tab, and the uploads and
// downloads that this page works on. Both go on when their tab is closed.
import { SvelteMap } from 'svelte/reactivity';
import type { Api } from '../transport';
import type { Host } from '../types';
import { failure, shown, target, type Kind, type Review } from './api';
import { hostKey } from './memory.svelte';
import type { Picked } from './pick';
import { toast } from '../lib/toast.svelte';

export type Choice = 'replace' | 'skip' | 'keepBoth';
export type Decision = { all?: Choice; files?: Record<string, Choice> };
export type TransferView = {
  id: string;
  kind: 'upload' | 'download' | 'delete' | 'permissions';
  hostId: string;
  label: string;
  folder: string;
  state:
    | 'checking'
    | 'conflict'
    | 'review'
    | 'queued'
    | 'waiting'
    | 'running'
    | 'done'
    | 'failed'
    | 'cancelled';
  /** A web download that may fetch its ticket. */
  ready: boolean;
  files: [number, number];
  bytes: [number, number | null];
  rate?: number | null;
  remaining?: number | null;
  current: string;
  conflicts: { path: string; kind: Kind; replaceable: boolean }[];
  conflictsTotal: number;
  review?: Review | null;
  skipped: { path: string; reason: string }[];
  skippedTotal: number;
  error?: { error: string; code: string } | null;
  /** Partial files that can be removed. */
  leftover: string[];
  /** The only good copies of files. Never to be removed. */
  kept: string[];
};

export const finished = (row: Pick<TransferView, 'state'>) =>
  row.state === 'done' || row.state === 'failed' || row.state === 'cancelled';

type Spec =
  | { kind: 'upload'; api: Api; host: Host; folder: string; picked: Picked[] }
  | { kind: 'download'; api: Api; host: Host; paths: string[] };
/** A tab, and whether its work is lost with the page. */
type Job = { owner: string; upload: boolean };

const pause = (ms: number, signal: AbortSignal) =>
  new Promise<void>((done) => {
    const end = () => {
      clearTimeout(timer);
      signal.removeEventListener('abort', end);
      done();
    };
    const timer = setTimeout(end, ms);
    signal.addEventListener('abort', end);
  });

class Transfers {
  rows = $state.raw<TransferView[]>([]);
  /** The drawer. */
  open = $state(false);
  /** What this page still works on, by id. */
  running = new SvelteMap<string, Job>();
  /** Uploads whose plan is being made: the tab. */
  planning = new SvelteMap<symbol, string>();
  /** The tab that asks about the conflicts of an upload. */
  askers = new SvelteMap<string, string>();
  /** What went wrong on this page with a row. A new frame does not clear it. */
  notes = new SvelteMap<string, string>();

  #specs = new Map<string, Spec>();
  /** Rows of this page that no frame has shown yet. */
  #unseen = new Set<string>();
  #aborts = new Map<string, AbortController>();
  /** Entries that the user chose to skip: they are not sent. */
  #skip = new Map<string, Set<number>>();
  #changes = new Set<() => void>();
  #feeds = new Map<string, { count: number; close: () => void }>();
  #finished = new Set<(row: TransferView) => void>();

  uploading(owner?: string) {
    const mine = (tab: string) => owner === undefined || tab === owner;
    return (
      [...this.planning.values()].some(mine) ||
      [...this.running.values()].some((job) => job.upload && mine(job.owner))
    );
  }
  /** Whether this page can send the upload again, or answer for it. */
  ours(id: string) {
    return this.#specs.has(id);
  }
  onfinish(listener: (row: TransferView) => void) {
    this.#finished.add(listener);
    return () => void this.#finished.delete(listener);
  }

  /** Follows the rows while anyone needs them; also keeps the connection. */
  watch(api: Api, host: Host) {
    const key = hostKey(host);
    let feed = this.#feeds.get(key);
    if (!feed) {
      const stream = api.stream(
        () =>
          api.request('/api/files/stream', {
            method: 'POST',
            body: JSON.stringify({ target: target(host) }),
          }),
        {
          frame: (frame) => {
            if (frame.type === 'transfers')
              this.#frame(frame.items as TransferView[]);
          },
          end: () => this.#feeds.delete(key),
        },
      );
      feed = { count: 0, close: () => stream.close() };
      this.#feeds.set(key, feed);
    }
    feed.count++;
    const held = feed;
    let released = false;
    return () => {
      if (released || --held.count > 0) return void (released = true);
      released = true;
      held.close();
      if (this.#feeds.get(key) === held) this.#feeds.delete(key);
    };
  }
  watching(host: Host) {
    return this.#feeds.has(hostKey(host));
  }

  /** Every frame holds all rows of the runtime. */
  #frame(items: TransferView[]) {
    const ids = new Set(items.map((row) => row.id));
    for (const id of ids) this.#unseen.delete(id);
    this.#set([
      ...items,
      ...this.rows.filter((r) => this.#unseen.has(r.id) && !ids.has(r.id)),
    ]);
  }
  #set(rows: TransferView[]) {
    const before = new Map(this.rows.map((row) => [row.id, row.state]));
    this.rows = rows;
    for (const row of rows) {
      const was = before.get(row.id);
      if (!was || was === row.state || !finished(row)) continue;
      if (row.state === 'failed' && this.#specs.has(row.id))
        toast({
          text: `${row.kind === 'upload' ? 'Upload' : 'Download'} of ${shown(row.label)} failed.`,
          tone: 'bad',
          key: `files-failed-${row.id}`,
        });
      for (const listener of this.#finished) listener(row);
    }
    for (const change of [...this.#changes]) change();
  }
  #put(row: TransferView) {
    const at = this.rows.findIndex((r) => r.id === row.id);
    this.#set(
      at < 0
        ? [...this.rows, row]
        : this.rows.map((old, i) => (i === at ? row : old)),
    );
  }
  #drop(id: string) {
    this.#unseen.delete(id);
    this.#specs.delete(id);
    this.#skip.delete(id);
    this.notes.delete(id);
    this.askers.delete(id);
    this.#set(this.rows.filter((row) => row.id !== id));
  }

  /** The row, once `test` holds. Undefined when it is gone or aborted. */
  async #until(
    id: string,
    signal: AbortSignal,
    test: (row: TransferView) => boolean,
  ) {
    for (;;) {
      if (signal.aborted) return;
      const row = this.rows.find((r) => r.id === id);
      if (!row || test(row)) return row;
      await new Promise<void>((done) => {
        const end = () => {
          this.#changes.delete(end);
          signal.removeEventListener('abort', end);
          done();
        };
        this.#changes.add(end);
        signal.addEventListener('abort', end);
      });
    }
  }

  #create(api: Api, body: unknown) {
    return api.request<TransferView>('/api/files/transfers', {
      method: 'POST',
      body: JSON.stringify(body),
    });
  }
  /** A frame may have shown the row already, and further than the reply. */
  #add(row: TransferView) {
    if (this.rows.some((old) => old.id === row.id)) return;
    this.#unseen.add(row.id);
    this.#put(row);
  }
  #begin(row: TransferView, spec: Spec, owner: string) {
    this.#specs.set(row.id, spec);
    this.#aborts.set(row.id, new AbortController());
    this.running.set(row.id, { owner, upload: spec.kind === 'upload' });
    if (spec.kind === 'upload') this.askers.set(row.id, owner);
    this.open = true;
    this.#add(row);
  }

  /** A delete or a permission change, which only counts until it is approved. */
  async plan(api: Api, body: unknown) {
    const row = await this.#create(api, body);
    this.#add(row);
    return row;
  }
  /** The row once it can be reviewed, or has ended. */
  reviewed(id: string, signal: AbortSignal) {
    return this.#until(id, signal, (row) => !!row.review || finished(row));
  }
  /** Rejects with the runtime's refusal. */
  async approve(api: Api, id: string, ticket: string) {
    const row = await api.request<TransferView>(`/api/files/transfers/${id}`, {
      method: 'POST',
      body: JSON.stringify({ action: 'approve', ticket }),
    });
    this.#put(row);
  }

  /** Rejects when no plan could be made. */
  async upload(
    api: Api,
    host: Host,
    folder: string,
    picked: Picked[],
    owner: string,
  ) {
    const plan = Symbol();
    this.planning.set(plan, owner);
    try {
      const row = await this.#create(api, {
        target: target(host),
        kind: 'upload',
        folder,
        entries: picked.map(({ path, kind, file }) => ({
          path,
          kind,
          size: file?.size ?? 0,
        })),
      });
      const spec = { kind: 'upload' as const, api, host, folder, picked };
      this.#begin(row, spec, owner);
      void this.#send(row.id, spec);
    } finally {
      this.planning.delete(plan);
    }
  }

  async #send(id: string, { api, host, picked }: Spec & { kind: 'upload' }) {
    const release = this.watch(api, host);
    const { signal } = this.#aborts.get(id)!;
    try {
      for (const [index, { path, file }] of picked.entries()) {
        if (!file) continue;
        // Failures that are the fault of this request, not of the queue.
        let failures = 0;
        for (;;) {
          const row = await this.#until(
            id,
            signal,
            (r) =>
              finished(r) || r.state === 'running' || r.state === 'waiting',
          );
          if (!row || finished(row)) return;
          if (this.#skip.get(id)?.has(index)) break;
          try {
            await api.upload(`/api/files/transfers/${id}/${index}`, file, {
              signal,
            });
            break;
          } catch (error) {
            if (signal.aborted) return;
            const { status, code } = failure(error);
            // No slot yet, or the first request for this file still runs.
            if (code === 'transfer-queued') await pause(1000, signal);
            else if (code === 'transfer-closed' && ++failures <= 30)
              await pause(1000, signal);
            // A short body or a lost connection: the file can be sent again.
            else if (!status || status === 400) {
              if (++failures > (status ? 1 : 3)) {
                await this.cancel(api, id);
                this.notes.set(id, `Could not send ${shown(path)}.`);
                return;
              }
              await pause(1000, signal);
            } // The server refused this one file; the others go on.
            else break;
          }
        }
      }
    } finally {
      this.running.delete(id);
      this.#aborts.delete(id);
      release();
    }
  }

  async download(api: Api, host: Host, paths: string[], owner: string) {
    const row = await this.#create(api, {
      target: target(host),
      kind: 'download',
      paths,
    });
    this.#begin(row, { kind: 'download', api, host, paths }, owner);
    void this.#fetch(row.id, api, host);
  }
  /** Hands a download to the browser once the runtime has a place for it. */
  async #fetch(id: string, api: Api, host: Host) {
    const release = this.watch(api, host);
    const { signal } = this.#aborts.get(id)!;
    try {
      for (;;) {
        const row = await this.#until(
          id,
          signal,
          (r) => finished(r) || r.ready,
        );
        if (!row || finished(row)) return;
        try {
          await api.download(`/api/files/transfers/${id}`, {
            method: 'POST',
            body: JSON.stringify({ action: 'ticket' }),
          });
          return;
        } catch (error) {
          const { status, message } = failure(error);
          if (status !== 409) {
            this.notes.set(id, message);
            return;
          }
          await pause(1500, signal);
        }
      }
    } finally {
      this.running.delete(id);
      this.#aborts.delete(id);
      release();
    }
  }

  async #act(api: Api, id: string, body: Record<string, unknown>) {
    this.notes.delete(id);
    try {
      return await api.request<TransferView>(`/api/files/transfers/${id}`, {
        method: 'POST',
        body: JSON.stringify(body),
      });
    } catch (error) {
      this.notes.set(id, failure(error).message);
    }
  }
  async cancel(api: Api, id: string) {
    this.#aborts.get(id)?.abort();
    const row = await this.#act(api, id, { action: 'cancel' });
    if (row) this.#put(row);
  }
  async clear(api: Api, id: string) {
    if (await this.#act(api, id, { action: 'clear' })) this.#drop(id);
  }
  async cleanup(api: Api, id: string) {
    const row = await this.#act(api, id, { action: 'cleanup' });
    if (row) this.#put(row);
  }
  async decide(api: Api, id: string, decision: Decision) {
    const spec = this.#specs.get(id);
    const row = this.rows.find((r) => r.id === id);
    if (spec?.kind === 'upload' && row) {
      const skip = new Set<number>();
      for (const { path, replaceable } of row.conflicts) {
        const choice = decision.files?.[path] ?? decision.all;
        if (choice !== 'skip' && !(choice === 'replace' && !replaceable))
          continue;
        spec.picked.forEach((entry, index) => {
          if (entry.path === path || entry.path.startsWith(`${path}/`))
            skip.add(index);
        });
      }
      this.#skip.set(id, skip);
    }
    const next = await this.#act(api, id, { action: 'decide', ...decision });
    if (next) this.#put(next);
  }
  /** Sends the same again, as a new transfer in place of the old row. */
  async retry(api: Api, id: string, owner: string) {
    const spec = this.#specs.get(id);
    if (!spec || this.running.has(id)) return;
    await this.clear(api, id);
    if (this.rows.some((row) => row.id === id)) return;
    try {
      if (spec.kind === 'upload')
        await this.upload(api, spec.host, spec.folder, spec.picked, owner);
      else await this.download(api, spec.host, spec.paths, owner);
    } catch (error) {
      toast({ text: failure(error).message, tone: 'bad', key: 'files-retry' });
    }
  }
}
export const transfers = new Transfers();

// Also for a tab that was closed: the upload is still the page's.
if (typeof window !== 'undefined')
  window.addEventListener('beforeunload', (event) => {
    if (!transfers.uploading()) return;
    event.preventDefault();
    event.returnValue = '';
  });
