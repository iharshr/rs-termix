// What the Files tabs of this page session remember. Nothing is stored.
import type { Host } from '../types';

export const hostKey = (host: Host) =>
  JSON.stringify([host.id, host.address, host.port, host.username]);
/** The folder last shown per host. */
export const lastFolders = new Map<string, string>();
type Held = {
  host: string;
  protocol: string;
  folder: string;
  paths: string[];
};
/** What was cut, to be moved by Paste, and what is being dragged. */
export const clipboard = $state<{ cut?: Held; drag?: Held }>({});
