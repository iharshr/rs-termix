// The card of a page whose permission is off: it shows the command that turns
// it on. It asks the runtime often, so a restart is noticed at once: the new
// runtime refuses this page's token, which ends the session (RuntimeLink).
import { api, link } from './link.svelte';
import { workspace } from './tabs.svelte';

class Access {
  off = $derived(
    !!link.runtime &&
      workspace.tabs.some(
        (tab) =>
          (tab.kind === 'docker' && !link.runtime?.dockerEnabled) ||
          (tab.kind === 'projects' && !link.runtime?.projectsEnabled) ||
          (tab.kind === 'account' && !link.runtime?.syncEnabled) ||
          (tab.kind === 'files' && !link.runtime?.terminalEnabled),
      ),
  );
  copied = $state('');
  copyFailed = $state(false);
}
export const access = new Access();

// An effect: polls while such a card is open.
export function watchRestart() {
  if (!access.off) return;
  let asking = false;
  const timer = setInterval(async () => {
    if (asking || document.hidden) return;
    asking = true;
    try {
      await api.request('/api/runtime');
    } catch {
      // The transport reports it.
    } finally {
      asking = false;
    }
  }, 2000);
  return () => clearInterval(timer);
}

export async function copyCommand(command: string) {
  try {
    await navigator.clipboard.writeText(command);
    access.copied = command;
    access.copyFailed = false;
  } catch {
    access.copied = '';
    access.copyFailed = true;
  }
}
