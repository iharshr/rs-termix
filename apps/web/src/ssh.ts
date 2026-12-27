// Questions of SSH servers and VPNs, and changed host keys, for one dialog.
import type { VpnStatus } from './types';
import { acceptVpn, isBusy, stamp, vpn } from './vpn.svelte';

export type Request = <T>(url: string, options?: RequestInit) => Promise<T>;

export type Prompt = {
  id: string;
  hostId?: string | null;
  profileId?: string;
  target: string;
  purpose:
    'terminal' | 'files' | 'tunnel' | 'docker' | 'test' | 'vpn' | 'stats';
  expiresInMs: number;
} & (
  | {
      kind: 'host-key';
      algorithm: string;
      fingerprint: string;
      openssh: 'none' | 'match' | 'conflict';
    }
  | {
      kind: 'password' | 'passphrase';
      retry: boolean;
      canRemember: boolean;
    }
  | {
      kind: 'interactive';
      title: string;
      instructions: string;
      fields: { label: string; echo: boolean }[];
    }
  | {
      kind: 'certificate';
      server: string;
      port: number | null;
      fingerprint: string;
      reason: string;
      changed: boolean;
      canRemember: boolean;
    }
  | {
      kind: 'choice';
      title: string;
      choices: string[];
      canRemember: boolean;
    }
);

export type Answer =
  | { type: 'trust' }
  | { type: 'trust-once' }
  | { type: 'choice'; index: number; remember: boolean }
  | { type: 'cancel' }
  | { type: 'secret'; value: string; remember: boolean }
  | { type: 'fields'; values: string[] };

export type KeyFingerprint = { algorithm: string; fingerprint: string };
export type ChangedKey = {
  address: string;
  port: number;
  offered: KeyFingerprint;
  stored: KeyFingerprint[];
};

export function isChangedKey(value: unknown): value is ChangedKey {
  const key = value as ChangedKey | undefined;
  return (
    !!key &&
    typeof key.address === 'string' &&
    typeof key.port === 'number' &&
    typeof key.offered?.fingerprint === 'string' &&
    Array.isArray(key.stored) &&
    key.stored.length > 0
  );
}

// While something is waiting for SSH or a VPN, ask every second.
const FAST = 1000;
const SLOW = 5000;
const pace = () =>
  holds || vpn.status?.asking || isBusy(vpn.status?.stage) ? FAST : SLOW;

let holds = 0;
let changed: ChangedKey | null = null;
const keyListeners = new Set<(key: ChangedKey | null) => void>();
const promptListeners = new Set<(prompts: Prompt[]) => void>();
let prompts: Prompt[] = [];
let generation = -1;

let request: Request | null = null;
let timer: ReturnType<typeof setTimeout> | undefined;
let due = 0;
let polling = false;
let again = false;

function schedule(delay: number) {
  if (!request || document.hidden) return;
  const at = Date.now() + delay;
  // A new request may only bring the next poll closer.
  if (timer !== undefined && due <= at) return;
  clearTimeout(timer);
  due = at;
  timer = setTimeout(() => void poll(), delay);
}

function stopTimer() {
  clearTimeout(timer);
  timer = undefined;
}

type Listing = {
  generation?: number;
  prompts?: Prompt[];
  vpn?: VpnStatus | null;
};

function accept(reply: Listing) {
  if (!Array.isArray(reply?.prompts)) return;
  // A slow poll must not bring back a question that was answered meanwhile.
  if (typeof reply.generation === 'number') {
    if (reply.generation < generation) return;
    generation = reply.generation;
  }
  prompts = reply.prompts;
  for (const listener of promptListeners) listener(prompts);
}

async function poll() {
  stopTimer();
  if (!request) return;
  if (polling) {
    again = true;
    return;
  }
  polling = true;
  const send = request;
  try {
    const at = stamp();
    const reply = await send<Listing>('/api/status');
    if (request === send) {
      accept(reply);
      if (reply?.vpn !== undefined) acceptVpn(at, reply.vpn);
    }
  } catch {
    // The server is stopping. Try again later.
  } finally {
    polling = false;
    if (again) {
      again = false;
      void poll();
    } else schedule(pace());
  }
}

/** Poll for questions and the VPN until the returned function is called. */
export function startPrompts(send: Request) {
  request = send;
  generation = -1;
  const visibility = () => {
    if (document.hidden) stopTimer();
    else void poll();
  };
  document.addEventListener('visibilitychange', visibility);
  schedule(pace());
  return () => {
    document.removeEventListener('visibilitychange', visibility);
    stopTimer();
    request = null;
    prompts = [];
  };
}

/** Something needs SSH now. Call the returned function when it is done. */
export function holdPrompts() {
  holds++;
  schedule(FAST);
  let held = true;
  return () => {
    if (held) holds--;
    held = false;
  };
}

export function pollPrompts() {
  if (request && !document.hidden) void poll();
}

export function onPrompts(listener: (prompts: Prompt[]) => void) {
  promptListeners.add(listener);
  listener(prompts);
  return () => void promptListeners.delete(listener);
}

/** Throws the request error, with its HTTP status. */
export async function answerPrompt(id: string, answer: Answer) {
  if (!request) return;
  accept(
    await request<Listing>('/api/ssh', {
      method: 'POST',
      body: JSON.stringify({ action: 'answer', id, answer }),
    }),
  );
}

// With --known-hosts the file decides trust, and only its owner can change it.
let fileTrust = false;
export const FILE_TRUST_HELP =
  'rs-termix was started with --known-hosts. Update that file to change which key is trusted.';
export function setFileTrust(value: boolean) {
  fileTrust = value;
}
export function usesFileTrust() {
  return fileTrust;
}
/** Failures that the trusted key, or the lack of one, decides. */
export function isKeyRefusal(code: string | undefined) {
  return code === 'host-key-changed' || code === 'host-key-unknown';
}

// Failures that trying again can get past without changing anything first.
const RETRYABLE = new Set([
  'dns',
  'refused',
  'unreachable',
  'timeout',
  'closed',
  'channel-refused',
  'prompt-timeout',
]);
export function isRetryable(code: string | undefined) {
  return !!code && RETRYABLE.has(code);
}

/** What a failed request says about the SSH engine, for the next step. */
export type SshCause = { code?: string; hostKey?: unknown };
export function sshCause(error: unknown): SshCause {
  const { code, hostKey } = (error ?? {}) as SshCause;
  return { code, hostKey };
}

export function reportChangedKey(key: unknown) {
  if (!isChangedKey(key)) return;
  changed = key;
  for (const listener of keyListeners) listener(changed);
}

const forgottenListeners = new Set<(key: ChangedKey) => void>();
/** The user removed these stored keys. Warnings about them are out of date. */
export function changedKeyForgotten(key: ChangedKey) {
  for (const listener of forgottenListeners) listener(key);
}
export function onKeyForgotten(listener: (key: ChangedKey) => void) {
  forgottenListeners.add(listener);
  return () => void forgottenListeners.delete(listener);
}
export function sameStoredKey(value: unknown, key: ChangedKey) {
  return (
    isChangedKey(value) &&
    value.address === key.address &&
    value.port === key.port &&
    value.stored[0].fingerprint === key.stored[0].fingerprint
  );
}

export function dismissChangedKey() {
  changed = null;
  for (const listener of keyListeners) listener(null);
}

export function onChangedKey(listener: (key: ChangedKey | null) => void) {
  keyListeners.add(listener);
  listener(changed);
  return () => void keyListeners.delete(listener);
}
