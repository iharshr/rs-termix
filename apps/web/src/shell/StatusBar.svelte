<script lang="ts">
  import {
    Cable,
    LoaderCircle,
    Plug,
    ShieldAlert,
    Upload,
  } from '@lucide/svelte';
  import { finished, transfers } from '../files/transfers.svelte';
  import { account, chooseMode } from '../state/account.svelte';
  import { catalog } from '../state/hosts.svelte';
  import { sessions } from '../state/sessions.svelte';
  import {
    activateTab,
    open,
    openFiles,
    workspace,
  } from '../state/tabs.svelte';
  import { ui } from '../state/ui.svelte';
  import { vpn } from '../vpn.svelte';
  import { roving } from './areas';

  const connected = $derived(
    // SSH connections only: a container shell is none.
    sessions.list.filter((s) => !s.shell && s.status === 'Terminal open')
      .length,
  );
  // What this page sends, also for tabs that are closed. Only these rows are
  // sure to be followed.
  const sending = $derived(
    transfers.rows.filter(
      (row) => transfers.running.has(row.id) && !finished(row),
    ),
  );
  // An upload whose plan is being made has no row yet.
  const count = $derived(sending.length || (transfers.uploading() ? 1 : 0));
  const percent = $derived.by(() => {
    let done = 0,
      total = 0;
    for (const { bytes } of sending)
      if (bytes[1]) {
        done += bytes[0];
        total += bytes[1];
      }
    return total ? Math.floor((100 * done) / total) : undefined;
  });
  /** The queue is drawn in a Files tab. */
  function showTransfers() {
    transfers.open = true;
    const files = workspace.tabs.filter((t) => t.kind === 'files');
    const tab = files.find((t) => t.id === workspace.active) ?? files[0];
    if (tab) return activateTab(tab.id);
    const host = catalog.hosts.find((h) => h.id === sending[0]?.hostId);
    if (host) openFiles(host);
  }
  const sync = $derived(
    !!account.status?.held?.length ||
      !!account.status?.detail.startsWith('Sync needs attention'),
  );
  const counted = (n: number, noun: string) =>
    `${n} ${noun}${n > 1 ? 's' : ''}`;
</script>

<footer class="status-bar" aria-label="Status" {@attach roving('x')}>
  {#if connected}<button onclick={() => chooseMode('connections')}>
      <Plug />{connected} connected
    </button>{/if}
  {#if vpn.tunnels}<button onclick={() => open('network', 'Network')}>
      <Cable />{counted(vpn.tunnels, 'tunnel')}
    </button>{/if}
  <span class="status-space"></span>
  {#if count}<button onclick={showTransfers}>
      <Upload />{counted(count, 'transfer')}{percent === undefined
        ? ''
        : ` · ${percent}%`}
    </button>{/if}
  {#if ui.dockerJob}<button onclick={() => open('docker', 'Docker')}>
      <LoaderCircle />{ui.dockerJob}
    </button>{/if}
  {#if sync}<button onclick={() => open('account', 'Account & sync')}>
      <ShieldAlert />Sync needs a look
    </button>{/if}
</footer>
