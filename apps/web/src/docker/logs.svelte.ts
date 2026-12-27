// The log lines of one view: bounded, and drawn once per frame however fast
// they come.
import { plain } from '../lib/format';
import type { Frame } from '../transport';
import { follow, type Following } from './stream';
import { failure, type DockerPage, type Failure } from './page.svelte';

export type Line = {
  n: number;
  err: boolean;
  time: string;
  text: string;
  name: string;
};
/** The page keeps this many lines. */
export const KEPT = 10_000;
export const TAILS = [100, 500, 1000, 5000];
type Wire = ['o' | 'e', string | null, string, string];

export class LogView {
  tail = $state(500);
  following = $state(true);
  /** Changes when `lines` or a counter did. */
  version = $state(0);
  /** Why there is no more to come. */
  ended = $state.raw<{ text: string; failed?: Failure }>();
  lines: Line[] = [];
  skipped = 0;
  dropped = 0;
  /** All lines ever taken, so that a paused view can say how many are new. */
  total = 0;
  /** The view starts over: what was kept of it is gone. */
  oncleared?: () => void;
  #current?: Following;
  #run = 0;
  #frame = 0;
  #last = '';
  #seen = new Set<string>();
  /** Lines at `#last` that a reconnect with `since` sends again. */
  #repeats = new Set<string>();
  #reconnected = false;
  #retry?: ReturnType<typeof setTimeout>;

  constructor(
    private page: DockerPage,
    private containers: string[],
  ) {}

  /** Starts over: the old socket is closed and gone first. */
  restart(since?: string) {
    const run = ++this.#run;
    clearTimeout(this.#retry);
    this.ended = undefined;
    const closed = this.#close();
    void closed.then(() => {
      if (run !== this.#run) return;
      if (since === undefined) this.#clear();
      else this.#repeats = new Set(this.#seen);
      this.#open(run, since);
    });
  }

  stop() {
    this.#run++;
    clearTimeout(this.#retry);
    cancelAnimationFrame(this.#frame);
    this.#frame = 0;
    void this.#close();
  }

  #close() {
    if (this.#current) this.page.logGate = this.#current.close();
    this.#current = undefined;
    return this.page.logGate;
  }

  #clear() {
    this.lines = [];
    this.skipped = this.dropped = this.total = 0;
    this.#last = '';
    this.#seen.clear();
    this.#repeats.clear();
    this.#reconnected = false;
    this.oncleared?.();
    this.#draw();
  }

  #open(run: number, since?: string) {
    const request = this.page.streamRequest({
      kind: 'logs',
      containers: this.containers,
      tail: this.tail,
      follow: this.following,
      ...(since ? { since } : {}),
    });
    this.#current = follow(request, {
      frame: (frame, asked) => {
        if (run === this.#run) this.#take(frame, asked);
      },
      end: (end) => {
        if (run !== this.#run) return;
        if (end.error) {
          const failed = failure(end.error, 'Could not read the logs.');
          this.ended = { text: failed.message, failed };
        } else if (end.code === 'done') this.ended = { text: 'End of log.' };
        // The SSH connection was lost. One try; a line resets that.
        else if (end.code === 'closed' && !this.#reconnected && this.#last) {
          this.#reconnected = true;
          this.#retry = setTimeout(() => this.restart(this.#last), 1000);
        } else
          this.ended = {
            text: plain(end.message, 500),
            failed: {
              code: end.code,
              hostKey: undefined,
              message: plain(end.message, 500),
              engines: [],
            },
          };
      },
    });
  }

  #take(frame: Frame, asked: number | undefined) {
    if (frame.type !== 'log') return;
    // A lower number than asked for: the old stream is gone, a new one began.
    if (asked !== undefined && (frame.first ?? 0) < asked) this.#clear();
    this.skipped += Number(frame.skipped) || 0;
    for (const [source, time, text, name] of (frame.lines ?? []) as Wire[]) {
      const key = `${name}\n${source}\n${text}`;
      if (time && time === this.#last && this.#repeats.delete(key)) continue;
      // Times of several containers may step back a little.
      if (time && time > this.#last) {
        this.#last = time;
        this.#seen.clear();
      }
      if (time === this.#last) this.#seen.add(key);
      this.#reconnected = false;
      this.lines.push({
        n: this.total++,
        err: source === 'e',
        time: time ?? '',
        text: plain(text.replaceAll('\t', '    '), 16_500),
        name: plain(name, 128),
      });
    }
    if (this.lines.length > KEPT)
      this.dropped += this.lines.splice(0, this.lines.length - KEPT).length;
    this.#draw();
  }

  #draw() {
    this.#frame ||= requestAnimationFrame(() => {
      this.#frame = 0;
      this.version++;
    });
  }
}
