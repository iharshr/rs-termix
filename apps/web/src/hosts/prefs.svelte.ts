// The open folders and filters of the hosts panel, remembered on this device.
import { SvelteSet } from 'svelte/reactivity';
import type { Sort } from './model';

const KEY = 'termix-hosts-panel';

function stored(): Record<string, unknown> {
  try {
    return JSON.parse(localStorage.getItem(KEY) || '{}') ?? {};
  } catch {
    return {};
  }
}
const from = stored();

class Prefs {
  open = new SvelteSet<string>(
    Array.isArray(from.open)
      ? from.open.filter((path) => typeof path === 'string')
      : [],
  );
  sort = $state<Sort>(from.sort === 1 || from.sort === 2 ? from.sort : 0);
  pinnedOnly = $state(from.pinnedOnly === true);
  tag = $state(typeof from.tag === 'string' ? from.tag : '');
}
export const prefs = new Prefs();

export function savePrefs() {
  const { open, sort, pinnedOnly, tag } = prefs;
  try {
    localStorage.setItem(
      KEY,
      JSON.stringify({ open: [...open], sort, pinnedOnly, tag }),
    );
  } catch {}
}
export function setFolder(path: string, open: boolean) {
  if (open) prefs.open.add(path);
  else prefs.open.delete(path);
  savePrefs();
}
