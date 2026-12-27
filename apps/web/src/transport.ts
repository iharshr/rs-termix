// Everything the pages say to the runtime. The app makes one `Api` and hands it on.
import { holdPrompts, reportChangedKey } from './ssh';
import type { StreamTicket } from './types';

/** One JSON frame of `/api/stream/{id}`. The `end` frame is not passed on. */
export type Frame = {
  type: string;
  first?: number;
  skipped?: number;
  lines?: unknown[];
  [key: string]: unknown;
};
export type StreamHandlers = {
  frame: (frame: Frame) => void;
  /**
   * The stream is over: the runtime ended it, or gave no new ticket (`error`).
   * Not called after `close()`.
   */
  end?: (end: { code: string; message: string; error?: unknown }) => void;
  /** False while a lost connection is made again. */
  live?: (live: boolean) => void;
};
export type Api = {
  /** An authenticated JSON call. A failure is an Error with `status`, `code`, `body`. */
  request<T>(url: string, options?: RequestInit): Promise<T>;
  /** Sends a file as the raw body. An abort rejects with an `AbortError`. */
  upload<T = void>(
    url: string,
    body: Blob,
    options?: {
      method?: 'PUT' | 'POST';
      signal?: AbortSignal;
      onprogress?: (sent: number, total: number) => void;
    },
  ): Promise<T>;
  /**
   * Follows a stream. `issue` asks for a ticket, which works once; after a lost
   * connection it is asked again, with `from` as the next line that is missing.
   */
  stream(
    issue: (from?: number) => Promise<StreamTicket>,
    handlers: StreamHandlers,
  ): { close(): void };
  /**
   * Asks for a download ticket (`{ url }`) and lets the browser download it.
   * Resolves when the download was handed to the browser, not when it is done.
   */
  download(url: string, options?: RequestInit): Promise<void>;
};

/** What the app knows about the runtime itself. */
export type Runtime = {
  /** It is known to be gone: nothing is sent. */
  down(): boolean;
  /** A request was refused (401) or got no answer (0). */
  lost(status: 0 | 401): void;
};

/** `fetch` that tells `runtime` when the runtime does not answer. */
export async function runtimeFetch(
  runtime: Runtime | undefined,
  url: string,
  init?: RequestInit,
) {
  if (runtime?.down()) throw new TypeError('rs-termix is not reachable.');
  let response: Response;
  try {
    response = await fetch(url, init);
  } catch (error) {
    if ((error as Error).name !== 'AbortError') runtime?.lost(0);
    throw error;
  }
  if (response.status === 401) runtime?.lost(401);
  return response;
}

/** Seconds between attempts to make a lost stream again. */
const RETRY = [1, 2, 4, 8, 10];

function failure(status: number, text: string) {
  let message = 'Request failed',
    output: string | undefined,
    code: string | undefined,
    hostKey: unknown,
    body: { [key: string]: any } = {};
  try {
    body = JSON.parse(text);
    message = body.error || message;
    output = body.output;
    code = body.code;
    hostKey = body.hostKey;
  } catch {}
  // One warning for every tool that can meet a changed key.
  if (code === 'host-key-changed') reportChangedKey(hostKey);
  return Object.assign(new Error(message), {
    status,
    output,
    code,
    hostKey,
    // The Network page also reads `saved`, `review`, `id` and `name`.
    body,
  });
}

/** Routes that can always ask. */
const ASKING = new Set([
  '/api/files/v2',
  '/api/files/transfers',
  '/api/docker',
  '/api/docker/streams',
  '/api/docker/exec',
]);
/** Routes where the action decides. */
const ACTION_DECIDES = new Set(['/api/network', '/api/ssh', '/api/stats']);

export function createApi(token: () => string, runtime?: Runtime): Api {
  function headers(): Record<string, string> {
    const value = token();
    return {
      'X-Rs-Termix-Request': '1',
      ...(value ? { Authorization: `Bearer ${value}` } : {}),
    };
  }

  async function send<T>(url: string, options: RequestInit): Promise<T> {
    const { Authorization, ...base } = headers();
    const response = await runtimeFetch(runtime, url, {
      ...options,
      headers: {
        ...base,
        ...(options.body ? { 'Content-Type': 'application/json' } : {}),
        ...options.headers,
        ...(Authorization ? { Authorization } : {}),
      },
    });
    if (!response.ok)
      throw failure(response.status, await response.text().catch(() => ''));
    return response.status === 204 ? (undefined as T) : response.json();
  }

  async function request<T>(
    url: string,
    options: RequestInit = {},
  ): Promise<T> {
    // These can be waiting for an answer to an SSH question.
    const transfer = url.startsWith('/api/files/transfers/');
    const action =
      typeof options.body === 'string' && (transfer || ACTION_DECIDES.has(url))
        ? (JSON.parse(options.body) as { action?: string }).action
        : undefined;
    const release =
      ASKING.has(url) ||
      (url === '/api/network' && action !== 'list' && action !== 'refresh') ||
      (url === '/api/ssh' && action === 'test') ||
      (url === '/api/stats' && action === 'connect') ||
      (transfer && action === 'cleanup')
        ? holdPrompts()
        : undefined;
    try {
      return await send<T>(url, options);
    } finally {
      release?.();
    }
  }

  const upload: Api['upload'] = <T>(
    url: string,
    body: Blob,
    { method = 'PUT', signal, onprogress }: Parameters<Api['upload']>[2] = {},
  ) =>
    new Promise<T>((resolve, reject) => {
      const aborted = () =>
        new DOMException('The upload was cancelled.', 'AbortError');
      if (signal?.aborted) return reject(aborted());
      if (runtime?.down())
        return reject(new TypeError('rs-termix is not reachable.'));
      const xhr = new XMLHttpRequest();
      const abort = () => xhr.abort();
      xhr.open(method, url);
      for (const [name, value] of Object.entries(headers()))
        xhr.setRequestHeader(name, value);
      xhr.setRequestHeader('Content-Type', 'application/octet-stream');
      if (onprogress)
        xhr.upload.onprogress = (event) =>
          onprogress(event.loaded, event.total);
      xhr.onload = () => {
        if (xhr.status === 401) runtime?.lost(401);
        if (xhr.status < 200 || xhr.status > 299)
          return reject(failure(xhr.status, xhr.responseText));
        try {
          resolve(
            (xhr.status === 204 || !xhr.responseText
              ? undefined
              : JSON.parse(xhr.responseText)) as T,
          );
        } catch (error) {
          reject(error);
        }
      };
      // Like `fetch`: without an answer there is no status.
      xhr.onerror = () => {
        runtime?.lost(0);
        reject(new TypeError('The upload failed.'));
      };
      xhr.onabort = () => reject(aborted());
      xhr.onloadend = () => signal?.removeEventListener('abort', abort);
      signal?.addEventListener('abort', abort);
      xhr.send(body);
    });

  const stream: Api['stream'] = (issue, handlers) => {
    let socket: WebSocket | undefined,
      timer: ReturnType<typeof setTimeout> | undefined,
      from: number | undefined,
      attempt = 0,
      over = false;
    function retry() {
      if (over) return;
      handlers.live?.(false);
      const seconds = RETRY[Math.min(attempt++, RETRY.length - 1)];
      timer = setTimeout(() => void connect(), seconds * 1000);
    }
    async function connect() {
      let ticket: StreamTicket;
      try {
        ticket = await issue(from);
      } catch (error) {
        if (over) return;
        const status = (error as { status?: number }).status;
        // The runtime said no. Asking again would not change that.
        if (status && status < 500 && status !== 408 && status !== 429) {
          over = true;
          handlers.end?.({
            code: (error as { code?: string }).code ?? 'failed',
            message: (error as Error).message,
            error,
          });
        } else retry();
        return;
      }
      if (over) return;
      const scheme = location.protocol === 'https:' ? 'wss' : 'ws';
      const next = new WebSocket(
        `${scheme}://${location.host}/api/stream/${encodeURIComponent(ticket.id)}`,
      );
      socket = next;
      let settled: ReturnType<typeof setTimeout> | undefined;
      next.onopen = () => {
        next.send(ticket.ticket);
        // A quiet source sends nothing. A refused ticket is closed at once, so
        // a socket that stays open is live.
        settled = setTimeout(() => {
          if (over) return;
          attempt = 0;
          handlers.live?.(true);
        }, 1000);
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
          handlers.end?.({
            code: String(frame.code),
            message: String(frame.message),
          });
          return;
        }
        attempt = 0;
        if (typeof frame.first === 'number' && Array.isArray(frame.lines))
          from = frame.first + frame.lines.length;
        handlers.live?.(true);
        handlers.frame(frame);
      };
      // Without an `end` frame the connection was lost.
      next.onclose = () => {
        clearTimeout(settled);
        retry();
      };
    }
    void connect();
    return {
      close() {
        over = true;
        clearTimeout(timer);
        socket?.close();
      },
    };
  };

  async function download(url: string, options?: RequestInit) {
    const reply = await request<{ url: string }>(url, options);
    // Only the runtime's own ticket route is followed.
    if (!reply.url.startsWith('/api/files/download/'))
      throw new Error('The runtime sent no download link.');
    const link = document.createElement('a');
    link.href = reply.url;
    link.download = '';
    link.click();
  }

  return { request, upload, stream, download };
}
