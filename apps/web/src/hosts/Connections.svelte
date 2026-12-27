<svelte:options runes />

<script lang="ts">
  import { Cable, Square, Unplug, X } from '@lucide/svelte';
  import { onMount } from 'svelte';
  import Button from '../lib/Button.svelte';
  import EmptyState from '../lib/EmptyState.svelte';
  import StatusDot from '../lib/StatusDot.svelte';
  import { toast } from '../lib/toast.svelte';
  import { roving } from '../shell/areas';
  import { link, request } from '../state/link.svelte';
  import { disconnect, isLive, requestClose } from '../state/sessions.svelte';
  import { open } from '../state/tabs.svelte';
  import type { NetworkListing, NetworkRow, Session } from '../types';
  import { acceptRows, isBusy, stamp } from '../vpn.svelte';

  let {
    sessions,
    visible,
    onselect,
  }: {
    sessions: Session[];
    /** The panel is shown, so it asks the runtime what runs. */
    visible: boolean;
    onselect: (id: string) => void;
  } = $props();

  let network = $state.raw<NetworkRow[]>([]);
  let working = $state<string[]>([]);
  const vpns = $derived(
    network.filter((row) => row.vpn && row.vpn.stage !== 'off'),
  );
  const tunnels = $derived(network.filter((row) => !row.vpn && row.running));

  // A slow list must not bring back what an action has ended since.
  let listed = 0;
  async function call(body: {
    action: string;
    id?: string;
    revision?: string;
  }) {
    const asked = stamp();
    const { rows } = await request<NetworkListing>('/api/network', {
      method: 'POST',
      body: JSON.stringify(body),
    });
    // The reply of an action is newer than everything asked before its end.
    const at = body.action === 'list' ? asked : stamp();
    if (!Array.isArray(rows) || at < listed) return;
    listed = at;
    network = rows;
    acceptRows(at, rows);
  }
  const list = () =>
    // The Network page says what is wrong.
    void call({ action: 'list' }).catch(() => {});
  $effect(() => {
    if (visible && link.runtime) list();
  });
  onMount(() => {
    const timer = setInterval(() => {
      if (visible && link.runtime && !document.hidden) list();
    }, 5000);
    return () => clearInterval(timer);
  });

  async function stop(row: NetworkRow) {
    const { id, revision, spec } = row.profile;
    working = [...working, id];
    try {
      await call(
        row.vpn
          ? { action: 'disconnect', id }
          : { action: 'stop', id, revision },
      );
    } catch {
      toast({
        text: `Could not ${row.vpn ? 'disconnect' : 'stop'} ${spec.name}.`,
        tone: 'bad',
        key: `stop:${id}`,
        action: { label: 'Open Network', run: openNetwork },
      });
    } finally {
      working = working.filter((other) => other !== id);
    }
  }
  const openNetwork = () => open('network', 'Network');

  function shown({ vpn, state }: NetworkRow) {
    if (!vpn)
      return state === 'running'
        ? ({ state: 'on', label: 'Running' } as const)
        : ({ state: 'busy', label: 'Starting' } as const);
    if (vpn.stage === 'connected')
      return { state: 'on', label: 'Connected' } as const;
    return isBusy(vpn.stage)
      ? ({ state: 'busy', label: 'Connecting' } as const)
      : ({ state: 'warn', label: 'Needs attention' } as const);
  }

  const stateOf = (status = 'Pending') =>
    status === 'Terminal open'
      ? 'on'
      : status === 'Connection lost' || status === 'Unavailable'
        ? 'bad'
        : status === 'Disconnected'
          ? 'off'
          : 'busy';
  const destination = ({ host, shell }: Session) =>
    shell
      ? 'Container shell'
      : `${host.username}@${host.address}${host.port !== 22 ? `:${host.port}` : ''}`;
</script>

<div class="connections-list" {@attach roving('y', '.connection-row')}>
  {#if !sessions.length && !vpns.length && !tunnels.length}
    <EmptyState icon={Cable} title="No active connections">
      Connect to a host to see your terminal sessions here.
    </EmptyState>
  {/if}
  {#each sessions as session (session.id)}
    <div class="connection-row">
      <button
        type="button"
        class="connection-select"
        aria-label={`Switch to ${session.host.name}`}
        onclick={() => onselect(session.id)}
      >
        <strong>{session.host.name}</strong>
        <span>{destination(session)}</span>
        <StatusDot
          state={stateOf(session.status)}
          label={`${session.status || 'Pending'}${session.quick ? ' · Quick connect' : ''}`}
        />
      </button>
      {#if isLive(session)}<Button
          iconOnly
          size="sm"
          variant="ghost"
          icon={Unplug}
          label={`Disconnect ${session.host.name}`}
          onclick={() => disconnect(session.id)}
        />{/if}
      <Button
        iconOnly
        size="sm"
        variant="ghost"
        icon={X}
        label={`Close connection ${session.host.name}`}
        onclick={() => requestClose(session.id)}
      />
    </div>
  {/each}
  {#each [...vpns, ...tunnels] as row (row.profile.id)}
    <div class="connection-row">
      <button
        type="button"
        class="connection-select"
        aria-label={`Open ${row.profile.spec.name} in Network`}
        onclick={openNetwork}
      >
        <strong>{row.profile.spec.name}</strong>
        <span>{row.vpn ? 'VPN' : 'Tunnel'}</span>
        <StatusDot {...shown(row)} />
      </button>
      <Button
        iconOnly
        size="sm"
        variant="ghost"
        icon={row.vpn ? Unplug : Square}
        label={row.vpn
          ? `Disconnect VPN ${row.profile.spec.name}`
          : `Stop tunnel ${row.profile.spec.name}`}
        busy={working.includes(row.profile.id)}
        onclick={() => stop(row)}
      />
    </div>
  {/each}
</div>
<footer class="sidebar-footer">
  {sessions.length}
  {sessions.length === 1 ? 'connection' : 'connections'}
</footer>

<style>
  .connections-list {
    flex: 1;
    min-height: 0;
    overflow: auto;
  }
  .connection-row {
    display: flex;
    align-items: center;
    gap: var(--s-2);
    padding: var(--s-3) var(--s-3) var(--s-3) var(--s-5);
    border-bottom: var(--border-width) solid var(--c-line);
  }
  .connection-select {
    display: flex;
    flex: 1;
    flex-direction: column;
    align-items: flex-start;
    gap: var(--s-1);
    min-width: 0;
    padding: 0;
    border: 0;
    color: var(--c-text);
    font: var(--fw-body) var(--fs-body) / var(--lh-body) var(--font-mono);
    text-align: start;
  }
  .connection-select strong,
  .connection-select > span:not(:global(.ui-dot)) {
    max-width: 100%;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }
  .connection-select > span:not(:global(.ui-dot)) {
    color: var(--c-text-2);
    font-size: var(--fs-caption);
  }
  .sidebar-footer {
    display: flex;
    align-items: center;
    min-height: 1.75rem;
    padding: 0 var(--s-5);
    border-top: var(--border-width) solid var(--c-line);
    color: var(--c-text-3);
    font: var(--fw-caption) var(--fs-caption) / var(--lh-caption)
      var(--font-mono);
  }
</style>
