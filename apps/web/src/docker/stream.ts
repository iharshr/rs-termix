// A log stream whose `close()` says when the socket is gone. The runtime limits
// the open log views of a host, so a changed view asks only after the old one
// ended, and a ticket that is no longer wanted is used up, not left to expire.
// `Api.stream` offers neither.
import type { Frame } from '../transport';
import type { StreamTicket } from '../types';

export type Following = { close(): Promise<void> };
export type FollowHandlers = {
  frame: (frame: Frame, asked: number | undefined) => void;
  end: (end: { code: string; message: string; error?: unknown }) => void;
};

/** Seconds between attempts to make a lost socket again. */
const RETRY = [1, 2, 4, 8, 10];
/** A dead runtime must not hold up the next view for ever. */
const GIVE_UP = 5000;

export function follow(
  issue: (from?: number) => Promise<StreamTicket>,
  handlers: FollowHandlers,
): Following {
  let socket: WebSocket | undefined,
    timer: ReturnType<typeof setTimeout> | undefined,
    from: number | undefined,
    attempt = 0,
    over = false,
    /** A ticket is asked for, or a socket is open. */
    busy = false,
    idle = () => {};

  function free() {
    busy = false;
    idle();
  }
  function retry() {
    if (over) return;
    const seconds = RETRY[Math.min(attempt++, RETRY.length - 1)];
    timer = setTimeout(() => void connect(), seconds * 1000);
  }
  async function connect() {
    busy = true;
    // Said with the first log frame only: a new stream starts over once.
    let asked = from;
    let ticket: StreamTicket;
    try {
      ticket = await issue(asked);
    } catch (error) {
      free();
      if (over) return;
      const status = (error as { status?: number }).status;
      // The runtime said no. Asking again would not change that.
      if (status && status < 500 && status !== 408 && status !== 429) {
        over = true;
        handlers.end({
          code: (error as { code?: string }).code ?? 'failed',
          message: (error as Error).message,
          error,
        });
      } else retry();
      return;
    }
    const scheme = location.protocol === 'https:' ? 'wss' : 'ws';
    const next = new WebSocket(
      `${scheme}://${location.host}/api/stream/${encodeURIComponent(ticket.id)}`,
    );
    socket = next;
    next.onopen = () => {
      next.send(ticket.ticket);
      if (over) next.close();
    };
    next.onmessage = (event) => {
      if (over) return;
      let frame: Frame;
      try {
        frame = JSON.parse(event.data);
      } catch {
        return;
      }
      if (frame.type === 'end') {
        over = true;
        next.close();
        handlers.end({
          code: String(frame.code),
          message: String(frame.message),
        });
        return;
      }
      attempt = 0;
      handlers.frame(frame, asked);
      if (typeof frame.first === 'number' && Array.isArray(frame.lines)) {
        from = frame.first + frame.lines.length;
        asked = undefined;
      }
    };
    next.onclose = () => {
      free();
      retry();
    };
  }
  void connect();

  return {
    close() {
      over = true;
      clearTimeout(timer);
      // One that is still connecting sends its ticket first.
      if (socket?.readyState === WebSocket.OPEN) socket.close();
      if (!busy) return Promise.resolve();
      return new Promise<void>((done) => {
        const late = setTimeout(done, GIVE_UP);
        idle = () => {
          clearTimeout(late);
          done();
        };
      });
    },
  };
}
