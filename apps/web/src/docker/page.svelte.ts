// What the Docker page knows about its target, and every call it makes.
import { SvelteSet } from 'svelte/reactivity';
import { plain } from '../lib/format';
import { sshCause, type SshCause } from '../ssh';
import type { Api } from '../transport';
import type { DockerCallbacks, Host, StreamTicket } from '../types';
import {
  lines,
  type Engine,
  type Found,
  type Job,
  type Op,
  type Reply,
  type Review,
  type Tab,
} from './api';
import { Stats } from './stat-view.svelte';

export type DetailTab = 'logs' | 'stats' | 'inspect' | 'terminal';
/** What the shell of the app does for container shells. */
export type ShellHooks = {
  onshell: DockerCallbacks['onshell'];
  /** The shells that are open as tabs. */
  list: () => { id: string; container: string; title: string }[];
  show: (id: string) => void;
};

export type Failure = SshCause & {
  message: string;
  status?: number;
  engines: Found[];
};
export type Pending = {
  op: Op;
  ticket: string;
  review: Review;
  keys: string[];
  /** What the question names, from the row it was asked on. */
  name: string;
  running: boolean;
  busy: boolean;
  /** Asked again in the same place, so keys count only after a pause. */
  again: boolean;
  error: string;
};
type Tracked = { id: string; keys: string[]; op?: Op; view?: Job };
/** The changed row says that these worked. */
const QUIET = /^(start|stop|restart|pause|unpause|rename)$/;

/** Signing in failed or was refused: listing again could ask a second time. */
const SIGN_IN =
  /^(cancelled|prompt-timeout|auth-|ssh-auth|ssh-host-key|bad-passphrase|host-key-)/;
/** The connection to the server is gone. */
const GONE =
  /^(closed|unreachable|timeout|refused|dns|ssh-connection|channel-refused)$/;

export function failure(error: unknown, fallback: string): Failure {
  const detail = error as {
    status?: number;
    body?: { engines?: Found[] };
  } | null;
  return {
    ...sshCause(error),
    message: error instanceof Error ? lines(error.message) : fallback,
    status: detail?.status,
    engines: detail?.body?.engines ?? [],
  };
}
export const offline = (failed: Failure) =>
  failed.code ? GONE.test(failed.code) : !failed.status;

export class DockerPage {
  tab = $state<Tab>('containers');
  data = $state.raw<Partial<Record<Tab, Reply>>>({});
  loading = $state<Partial<Record<Tab, boolean>>>({});
  /** Why a list could not be read. */
  failed = $state.raw<Partial<Record<Tab, Failure>>>({});
  /** Why an action failed. Polling never removes it. */
  notice = $state.raw<Failure>();
  /** What the last action said. */
  output = $state('');
  locked = new SvelteSet<string>();
  selected = new SvelteSet<string>();
  filters = $state<Partial<Record<Tab, string>>>({});
  runningOnly = $state(false);
  engine = $state.raw<Engine>();
  unencrypted = $state(false);
  engines = $state.raw<Found[]>([]);
  jobs = $state.raw<Tracked[]>([]);
  review = $state<Pending>();
  asking = $state(false);
  /** "Clean up…" is open. */
  cleaning = $state(false);
  /** The container whose side panel is open. */
  detail = $state.raw<{
    id: string;
    name: string;
    tab: DetailTab;
    /** The containers of a Compose project: the panel then has logs only. */
    ids?: string[];
  }>();
  /** A volume that a failed restore left and that can be removed. */
  partial = $state<string>();
  /** Partial volumes removed or dismissed: the failed job goes on naming them. */
  #gone = new Set<string>();
  /** The page is on screen. Streams end when it is not. */
  watching = $state(false);
  stats = new Stats(this);
  /** Settles when the last log socket is closed. */
  logGate = Promise.resolve();
  local = $state(true);
  remote = $state(false);
  live = $state(false);
  /** Changes with the target; a late reply of the old one is dropped. */
  generation = 0;
  #sequence: Partial<Record<Tab, number>> = {};
  #cache = new Map<string, Partial<Record<Tab, Reply>>>();
  #key = '';
  #polling = false;

  constructor(
    readonly api: Api,
    private target: () => { id: string; host?: Host },
    private onprepare: (draft: string) => void,
    readonly shells?: ShellHooks,
  ) {}

  /** Where to work, as the runtime wants it named. */
  endpoint() {
    const { id, host } = this.target();
    if (id && !host)
      throw new Error(
        'Selected host was removed. Select another Docker runtime.',
      );
    return host
      ? {
          id: host.id,
          address: host.address,
          port: host.port,
          username: host.username,
        }
      : null;
  }

  #post<T>(url: string, body: object) {
    return this.api.request<T>(url, {
      method: 'POST',
      body: JSON.stringify(body),
    });
  }

  async call(op: Op, ticket?: string) {
    return this.#post<Reply>('/api/docker', {
      host: this.endpoint(),
      op,
      ...(ticket ? { ticket } : {}),
    });
  }

  /** Asks for stream tickets of the target as it is now, also later. */
  streamRequest(request: object) {
    const host = this.endpoint();
    return (from?: number) =>
      this.#post<StreamTicket>('/api/docker/streams', {
        host,
        ...request,
        ...(from === undefined ? {} : { from }),
      });
  }

  open(id: string, name: string, tab: DetailTab = 'logs') {
    this.detail = { id, name, tab };
  }

  /** One log view over all containers of a project. */
  openProject(name: string, ids: string[]) {
    this.detail = { id: `project:${name}`, name, tab: 'logs', ids };
  }

  /** A service of a project: its container, with what the panel needs. */
  openService(id: string, name: string) {
    this.open(id, name);
    if (!this.data.containers) void this.load('containers', true);
  }

  /** Adds a project from a Compose file and gives its name. */
  async openFile(path: string) {
    const generation = this.generation;
    this.notice = undefined;
    const reply = await this.call({ action: 'stackopen', path });
    if (generation !== this.generation) return;
    await this.load('compose');
    return generation === this.generation ? reply.project : undefined;
  }

  runs(id: string) {
    return !!this.data.containers?.containers?.some(
      (c) => c.id === id && c.state === 'running',
    );
  }

  shellsOf(id: string) {
    return this.shells?.list().filter((s) => s.container === id) ?? [];
  }
  showShell(id: string) {
    this.shells?.show(id);
  }

  /** A shell in a container, as a tab of the workspace. One click. */
  async shell(id: string, options: { user?: string; program?: string } = {}) {
    const key = `x:${id}`;
    if (!this.shells || this.busy(key)) return;
    const generation = this.generation;
    this.lock([key]);
    this.notice = undefined;
    try {
      const body = {
        host: this.endpoint(),
        container: id,
        ...(options.user ? { user: options.user } : {}),
        ...(options.program ? { program: options.program } : {}),
      };
      // The same request opens the next one, on the user's word only.
      const again = () =>
        this.#post<StreamTicket & { label?: string }>('/api/docker/exec', body);
      const reply = await again();
      // A tab of a target that was left is not opened.
      if (generation !== this.generation) return;
      this.shells.onshell(
        { id: reply.id, ticket: reply.ticket },
        plain(reply.label ?? 'Container shell', 120),
        again,
        id,
      );
    } catch (error) {
      if (generation === this.generation)
        this.notice = failure(error, 'Could not open a shell.');
    } finally {
      if (generation === this.generation) this.lock([key], false);
    }
  }

  /** Another target: keep what was listed, forget everything else. */
  retarget(key: string) {
    this.#cache.set(this.#key, this.data);
    this.#key = key;
    this.data = this.#cache.get(key) ?? {};
    this.generation++;
    this.#sequence = {};
    this.#polling = false;
    this.loading = {};
    this.failed = {};
    this.notice = undefined;
    this.output = '';
    this.locked.clear();
    this.selected.clear();
    this.engine = undefined;
    this.engines = [];
    this.unencrypted = false;
    this.jobs = [];
    this.review = undefined;
    this.asking = false;
    this.cleaning = false;
    this.detail = undefined;
    this.partial = undefined;
    this.stats.clear();
    this.remote = false;
  }

  async load(tab: Tab = this.tab, quiet = false) {
    if (quiet && this.loading[tab]) return;
    const generation = this.generation,
      sequence = (this.#sequence[tab] = (this.#sequence[tab] ?? 0) + 1);
    const stale = () =>
      generation !== this.generation || sequence !== this.#sequence[tab];
    this.loading[tab] = true;
    try {
      const reply = await this.call({ action: tab });
      if (stale()) return;
      this.data = { ...this.data, [tab]: reply };
      this.failed = { ...this.failed, [tab]: undefined };
      if (tab === 'containers') {
        const there = new Set(reply.containers?.map((row) => row.id));
        for (const id of this.selected)
          if (!there.has(id)) this.selected.delete(id);
      }
      // Listing the archives needs no engine.
      if (!this.engine && tab !== 'backups') void this.probe();
    } catch (error) {
      if (stale()) return;
      const failed = failure(error, 'Could not load Docker.');
      this.failed = { ...this.failed, [tab]: failed };
      if (failed.engines.length) this.engines = failed.engines;
    } finally {
      if (!stale()) this.loading[tab] = false;
    }
  }

  /** The engine in use and the others, after the rows are shown. */
  async probe() {
    const generation = this.generation;
    try {
      const reply = await this.call({ action: 'engines' });
      if (generation !== this.generation) return;
      this.engine = reply.engine;
      this.unencrypted = !!reply.unencrypted;
      this.engines = reply.engines ?? [];
    } catch {
      // The header goes without a name; the lists say what is wrong.
    }
  }

  async use(found: Found) {
    const generation = this.generation;
    this.notice = undefined;
    try {
      await this.call({ action: 'use', engine: found.choice });
    } catch (error) {
      if (generation === this.generation)
        this.notice = failure(error, 'Could not select the engine.');
      return;
    }
    if (generation !== this.generation) return;
    // What the other engine listed is not this one's.
    this.data = {};
    this.failed = {};
    this.selected.clear();
    this.engine = undefined;
    this.detail = undefined;
    this.partial = undefined;
    this.stats.clear();
    await this.load();
  }

  lock(keys: string[], on = true) {
    for (const key of keys)
      if (on) this.locked.add(key);
      else this.locked.delete(key);
  }
  busy = (key: string) => this.locked.has(key);

  #volume = (name: string) => `${this.#key}\n${name}`;

  dismissPartial() {
    if (this.partial) this.#gone.add(this.#volume(this.partial));
    this.partial = undefined;
  }

  #finished(reply: Reply | Job, op?: Op) {
    if (reply.partial) {
      this.partial = reply.partial;
      this.#gone.delete(this.#volume(reply.partial));
    }
    const failed = reply.results?.filter((result) => !result.ok) ?? [];
    const detail = lines(
      [
        reply.detail,
        ...failed.map((r) => `${r.name}: ${r.error ?? 'failed'}`),
      ].join('\n'),
    ).trim();
    if (reply.code || failed.length)
      this.notice = {
        message: detail || 'Docker operation failed.',
        code: reply.code,
        hostKey: undefined,
        engines: [],
      };
    else {
      if (op?.action === 'partial' && op.volume)
        this.#gone.add(this.#volume(op.volume));
      if (!QUIET.test(op?.action ?? '')) this.output = detail;
    }
  }

  /** Follow a started operation, or take its result and list again. */
  async #started(reply: Reply, keys: string[], op: Op) {
    if (reply.running && reply.job) {
      this.lock(keys);
      this.jobs = [...this.jobs, { id: reply.job, keys, op }];
      return;
    }
    this.#finished(reply, op);
    await this.load();
  }

  /** One click: runs at once. Only the rows in `keys` wait. */
  async act(op: Op, keys: string[] = []) {
    if (keys.some(this.busy)) return;
    const generation = this.generation;
    this.lock(keys);
    this.notice = undefined;
    this.output = '';
    let tracked = false;
    try {
      const reply = await this.call(op);
      if (generation !== this.generation) return;
      tracked = !!(reply.running && reply.job);
      await this.#started(reply, keys, op);
    } catch (error) {
      if (generation !== this.generation) return;
      this.notice = failure(error, 'Docker operation failed.');
      // A job that failed at once may still have changed the list.
      if (!SIGN_IN.test(this.notice.code ?? '')) await this.load();
    } finally {
      if (!tracked && generation === this.generation) this.lock(keys, false);
    }
  }

  /** Puts the health summary of a container into the assistant's draft. */
  async diagnose(id: string) {
    const generation = this.generation;
    this.notice = undefined;
    this.lock([`c:${id}`]);
    try {
      const reply = await this.call({ action: 'diagnose', id });
      if (generation === this.generation) this.onprepare(reply.detail);
    } catch (error) {
      if (generation === this.generation)
        this.notice = failure(error, 'Could not read the container.');
    } finally {
      if (generation === this.generation) this.lock([`c:${id}`], false);
    }
  }

  async #plan(op: Op) {
    const reply = await this.call(op);
    if (!reply.ticket) throw new Error('The runtime sent no review.');
    return {
      ticket: reply.ticket,
      review: reply.review ?? {
        digest: '',
        lines: reply.detail.split('\n'),
        warnings: [],
      },
    };
  }

  /** Asks the engine what an action would do, then asks the user. */
  async ask(
    op: Op,
    keys: string[] = [],
    name = '',
    running = false,
    /** It follows another question at the same place. */
    again = false,
  ) {
    if (this.asking || this.review || keys.some(this.busy)) return;
    const generation = this.generation,
      tab = this.tab;
    this.asking = true;
    this.lock(keys);
    this.notice = undefined;
    this.output = '';
    try {
      const made = await this.#plan(op);
      // A question about a page that was left is not asked.
      if (generation !== this.generation || tab !== this.tab) return;
      if (op.action === 'prune' && !this.cleaning) return;
      this.review = {
        op,
        ...made,
        keys,
        name,
        running,
        busy: false,
        again,
        error: '',
      };
    } catch (error) {
      if (generation === this.generation)
        this.notice = failure(error, 'Docker operation failed.');
    } finally {
      if (generation === this.generation) {
        this.lock(keys, false);
        this.asking = false;
      }
    }
  }

  /** A choice in the question changes what is taken: review that instead. */
  async rereview(extra: Partial<Op>) {
    const review = this.review;
    if (!review || review.busy) return;
    const generation = this.generation,
      op: Op = { ...$state.snapshot(review.op), ...extra };
    review.busy = true;
    review.error = '';
    try {
      const made = await this.#plan(op);
      if (generation === this.generation)
        Object.assign(review, made, { op, again: true });
    } catch (error) {
      if (generation === this.generation)
        review.error = failure(error, 'Docker operation failed.').message;
    } finally {
      review.busy = false;
    }
  }

  /** The user agreed. `extra` is what was ticked or typed in the dialog. */
  async approve(extra: Partial<Op> = {}) {
    const review = this.review;
    if (!review || review.busy) return;
    const generation = this.generation,
      op: Op = { ...$state.snapshot(review.op), ...extra };
    review.busy = true;
    review.error = '';
    try {
      let { ticket } = review;
      // The ticket binds this choice, so it is reviewed again with it.
      if (op.action === 'remove' && !!op.volumes !== !!review.op.volumes)
        ticket = (await this.#plan(op)).ticket;
      if (generation !== this.generation) return;
      const reply = await this.call(op, ticket);
      if (generation !== this.generation) return;
      this.review = undefined;
      if (op.action === 'partial') this.partial = undefined;
      if (op.action === 'remove' && op.kind === 'container')
        for (const id of op.ids ?? []) this.selected.delete(id);
      await this.#started(reply, review.keys, op);
    } catch (error) {
      if (generation !== this.generation) return;
      const failed = failure(error, 'Docker operation failed.');
      if (failed.code === 'confirm-required') review.error = failed.message;
      else if (
        failed.code === 'review-expired' ||
        failed.code === 'engine-changed'
      ) {
        try {
          const made = await this.#plan($state.snapshot(review.op));
          if (generation !== this.generation) return;
          Object.assign(review, made, { again: true, error: failed.message });
        } catch (again) {
          if (generation !== this.generation) return;
          this.review = undefined;
          this.notice = failure(again, failed.message);
        }
      } else {
        this.review = undefined;
        this.notice = failed;
        if (!SIGN_IN.test(failed.code ?? '')) await this.load();
      }
    } finally {
      review.busy = false;
    }
  }

  /** Jobs that were running before this page was opened. */
  async findJobs() {
    const generation = this.generation;
    try {
      const reply = await this.call({ action: 'jobs' });
      if (generation !== this.generation) return;
      const known = new Set(this.jobs.map((job) => job.id));
      this.partial ??= reply.jobs?.find(
        (job) => job.partial && !this.#gone.has(this.#volume(job.partial)),
      )?.partial;
      this.jobs = [
        ...this.jobs,
        ...(reply.jobs ?? [])
          .filter((job) => job.running && !known.has(job.id))
          .map((view) => ({ id: view.id, keys: [], view })),
      ];
    } catch {
      // Nothing to show; an action will say that one is in the way.
    }
  }

  async poll() {
    if (this.#polling || !this.jobs.length) return;
    this.#polling = true;
    const generation = this.generation,
      asked = this.jobs.map((job) => job.id);
    try {
      const reply = await this.call({ action: 'jobs' });
      if (generation !== this.generation) return;
      let ended = false;
      this.jobs = this.jobs.flatMap((job) => {
        const view = reply.jobs?.find((v) => v.id === job.id);
        if (view?.running) return [{ ...job, view }];
        // Started after the question: the next answer knows it.
        if (!asked.includes(job.id)) return [job];
        ended = true;
        this.lock(job.keys, false);
        if (view) this.#finished(view, job.op);
        return [];
      });
      if (ended) await this.load();
    } catch (error) {
      if (generation !== this.generation) return;
      const failed = failure(error, 'Could not check the operation.');
      // The runtime did not answer: the job runs on, ask again.
      if (!failed.status) return;
      this.notice = failed;
      for (const job of this.jobs) this.lock(job.keys, false);
      this.jobs = [];
    } finally {
      if (generation === this.generation) this.#polling = false;
    }
  }

  async jobRequest(action: 'cancel' | 'keepwaiting', job: string) {
    const generation = this.generation;
    try {
      await this.call({ action, job });
    } catch (error) {
      if (generation === this.generation)
        this.notice = failure(error, 'Docker operation failed.');
      return;
    }
    await this.poll();
  }

  /** What the status bar and the header say about running jobs. */
  get jobText() {
    const [first] = this.jobs;
    if (!first) return null;
    const label = plain(first.view?.label ?? 'Docker operation', 120);
    const more = this.jobs.length > 1 ? ` (+${this.jobs.length - 1})` : '';
    return label + more;
  }
}
