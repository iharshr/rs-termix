// The link to the runtime: the access token of this browser tab, the API
// built on it and what the runtime says about itself.
import { createApi, runtimeFetch, type Runtime } from '../transport';
import { acceptRows, stamp } from '../vpn.svelte';
import type { NetworkListing, RuntimeInfo } from '../types';

function takeToken() {
  const fragment = new URLSearchParams(location.hash.slice(1));
  const incoming = fragment.get('token');
  if (incoming) {
    history.replaceState(null, '', location.pathname + location.search);
    try {
      sessionStorage.setItem('termix-token', incoming);
    } catch {}
    return incoming;
  }
  try {
    return sessionStorage.getItem('termix-token') || '';
  } catch {
    return '';
  }
}

class Link {
  token = $state(takeToken());
  runtime = $state<RuntimeInfo | null>(null);
  /**
   * `checking`: something failed and the runtime is being asked. `stopped`: no
   * answer for 3 s. `ended`: it refuses this page's token, for good.
   */
  state = $state<'up' | 'checking' | 'stopped' | 'ended'>('up');
  /** How often a stopped runtime answered again. Pages reload on a change. */
  generation = $state(0);
}
export const link = new Link();

const DELAYS = [1, 2, 4, 8, 10];
const GRACE = 3000;
let attempt = 0,
  asking = false,
  grace: ReturnType<typeof setTimeout> | undefined,
  next: ReturnType<typeof setTimeout> | undefined;
let reload = () => {};
/** What to do when the same runtime answers again after it was gone. */
export function onReconnect(run: () => void) {
  reload = run;
}

const runtime: Runtime = {
  down: () => link.state === 'stopped' || link.state === 'ended',
  lost() {
    if (link.state !== 'up') return;
    link.state = 'checking';
    attempt = 0;
    grace = setTimeout(() => {
      if (link.state === 'checking') link.state = 'stopped';
    }, GRACE);
    void check();
  },
};

/** Asks the runtime now. Also the "Check now" button. */
export async function check() {
  if (asking || link.state === 'up' || link.state === 'ended') return;
  asking = true;
  clearTimeout(next);
  let status = 0;
  try {
    // Not through `api`, which sends nothing while the runtime is gone.
    const response = await fetch('/api/runtime', {
      headers: {
        'X-Rs-Termix-Request': '1',
        ...(link.token ? { Authorization: `Bearer ${link.token}` } : {}),
      },
      signal: AbortSignal.timeout(10000),
    });
    status = response.status;
  } catch {}
  asking = false;
  if (status !== 200 && status !== 401) {
    const seconds = DELAYS[Math.min(attempt++, DELAYS.length - 1)];
    next = setTimeout(() => void check(), seconds * 1000);
    return;
  }
  clearTimeout(grace);
  const wasStopped = link.state === 'stopped';
  if (status === 401) {
    link.state = 'ended';
    return;
  }
  link.state = 'up';
  if (wasStopped) {
    link.generation++;
    reload();
  }
}

export const api = createApi(() => link.token, runtime);
export const request = api.request;
/** For the few requests that do not go through `api`. */
export const linkFetch = (url: string, init?: RequestInit) =>
  runtimeFetch(runtime, url, init);

// The top bar shows a VPN also before the Network page was opened.
export async function loadVpn() {
  const at = stamp();
  try {
    const { rows } = await request<NetworkListing>('/api/network', {
      method: 'POST',
      body: JSON.stringify({ action: 'list' }),
    });
    if (Array.isArray(rows)) acceptRows(at, rows);
  } catch {
    // The Network page shows what is wrong.
  }
}
