// What stays on this browser: the startup workspace and the destinations
// that hosts last connected to.
import type { Host } from '../types';

export const lastWorkspaceKey = 'termix-last-workspace';
export const restoreKey = 'termix-restore-workspace';

export function restorePreference() {
  try {
    return localStorage.getItem(restoreKey) === 'true';
  } catch {
    return false;
  }
}

// The destination each saved host last connected to from this browser.
const trustedKey = 'termix-connected-destinations';
const destination = (h: Host) =>
  JSON.stringify([h.username, h.address, h.port]);
function connected(): Record<string, string> {
  try {
    return JSON.parse(localStorage.getItem(trustedKey) || '{}') ?? {};
  } catch {
    return {};
  }
}
export function remember(host: Host) {
  try {
    localStorage.setItem(
      trustedKey,
      JSON.stringify({ ...connected(), [host.id]: destination(host) }),
    );
  } catch {}
}
export const moved = (host: Host) => {
  const last = connected()[host.id];
  return !!last && last !== destination(host);
};
