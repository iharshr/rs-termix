// The one statistics stream of the page: every container's recent samples.
import { plain } from '../lib/format';
import type { DockerPage } from './page.svelte';

export type Sample = {
  cpu: number;
  memory: [number, number];
  network: [number, number];
  block: [number, number];
  pids: number;
};
/** About five minutes, as the runtime keeps them. */
const KEPT = 150;

export class Stats {
  version = $state(0);
  /** Why the stream ended. Only the user asks again. */
  error = $state('');
  #samples = new Map<string, Sample[]>();

  constructor(private page: DockerPage) {}

  of(id: string): Sample[] {
    void this.version;
    return this.#samples.get(id) ?? [];
  }

  /** Follows the statistics. Returns how to stop. */
  open(): () => void {
    const ask = this.page.streamRequest({ kind: 'stats' });
    const stream = this.page.api.stream(
      // A new stream begins with its history.
      async () => {
        const ticket = await ask();
        this.#samples.clear();
        return ticket;
      },
      {
        frame: (frame) => {
          if (frame.type !== 'stats') return;
          for (const item of (frame.items ?? []) as (Sample & {
            id: string;
          })[]) {
            let list = this.#samples.get(item.id);
            if (!list) this.#samples.set(item.id, (list = []));
            list.push(item);
            if (list.length > KEPT) list.shift();
          }
          this.version++;
        },
        end: (end) => {
          this.error = plain(end.message, 500) || 'Statistics stopped.';
        },
      },
    );
    return () => stream.close();
  }

  clear() {
    this.#samples.clear();
    this.error = '';
    this.version++;
  }
}
