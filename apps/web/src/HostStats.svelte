<script module lang="ts">
  // The shapes of the stats stream (`/api/stats`), and the card of one server.
  export type Usage = { used: number | null; total: number };
  export type Sample = {
    at: number;
    cpu: number | null;
    cores: number | null;
    memory: Usage | null;
    swap: Usage | null;
    disk: Usage | null;
    load: number[] | null;
    uptime: number | null;
    network: { received: number; sent: number } | null;
    os: string | null;
  };
  export type HostStat = {
    hostId: string;
    state:
      | 'idle'
      | 'connecting'
      | 'live'
      | 'waiting'
      | 'signIn'
      | 'unavailable'
      | 'engine';
    monitor: boolean;
    sample: Sample | null;
    history: { cpu: (number | null)[] };
    message: string | null;
  };
  type Process = { pid: number; name: string; share: number };
  type Processes = {
    cpu: Process[];
    memory: Process[];
    ownOnly: boolean;
    partial: boolean;
  };
  /** Older than this, the figures are not shown as live. */
  const STALE = 20000;
</script>

<script lang="ts">
  import {
    Container,
    Folder,
    Gauge,
    KeyRound,
    SquareTerminal,
  } from '@lucide/svelte';
  import { Button, StatusDot, Switch } from './lib';
  import { bytes, duration, plain } from './lib/format';
  import type { Api } from './transport';
  import type { Host, StreamTicket } from './types';

  let {
    host,
    stat,
    api,
    now,
    connected,
    active,
    open,
    busy,
    switching,
    error,
    off,
    onopen,
    onload,
    onmonitor,
    onconnect,
    onfiles,
    ondocker,
  }: {
    host: Host;
    stat: HostStat | undefined;
    api: Api;
    now: number;
    /** The stream of the page is open: figures can be current. */
    connected: boolean;
    /** The dashboard is in sight. */
    active: boolean;
    /** The detail with the processes is shown. */
    open: boolean;
    /** A sign-in of Show load is under way. */
    busy: boolean;
    switching: boolean;
    error: string;
    /** Why nothing can connect, or undefined. */
    off: string | undefined;
    onopen: () => void;
    onload: () => void;
    onmonitor: (on: boolean) => void;
    onconnect: () => void;
    onfiles: () => void;
    ondocker: () => void;
  } = $props();

  const phase = $derived(busy ? 'connecting' : (stat?.state ?? 'idle'));
  const sample = $derived(
    phase === 'engine' || phase === 'unavailable' ? null : stat?.sample,
  );
  const age = $derived(sample ? Math.max(0, now - sample.at * 1000) : 0);
  const stale = $derived(
    !!sample && (phase !== 'live' || !connected || age > STALE),
  );
  const name = $derived(plain(host.name, 200));

  const percent = (value: number | null | undefined) =>
    typeof value === 'number' && Number.isFinite(value)
      ? (value / 100).toLocaleString(undefined, {
          style: 'percent',
          maximumFractionDigits: 0,
        })
      : '—';
  const share = (usage: Usage | null | undefined) =>
    usage && usage.used !== null && usage.total > 0
      ? Math.min(100, (usage.used / usage.total) * 100)
      : null;
  const amount = (usage: Usage | null | undefined) =>
    usage
      ? `${usage.used === null ? '—' : bytes(usage.used)} of ${bytes(usage.total)}`
      : '—';
  const bars = $derived(
    sample
      ? [
          {
            label: 'CPU',
            value: sample.cpu,
            text:
              percent(sample.cpu) +
              (sample.cores
                ? ` of ${sample.cores} ${sample.cores === 1 ? 'core' : 'cores'}`
                : ''),
          },
          {
            label: 'Memory',
            value: share(sample.memory),
            text: amount(sample.memory),
          },
          {
            label: 'Disk',
            value: share(sample.disk),
            text: amount(sample.disk),
          },
        ]
      : [],
  );
  const load = $derived(
    sample?.load
      ? sample.load
          .map((n) =>
            n.toLocaleString(undefined, {
              minimumFractionDigits: 2,
              maximumFractionDigits: 2,
            }),
          )
          .join(' ')
      : '—',
  );
  /** The CPU history as lines; a missing value breaks them. */
  const lines = $derived.by(() => {
    const values = sample ? (stat?.history?.cpu ?? []) : [];
    const step = 100 / Math.max(1, values.length - 1);
    const parts: string[][] = [[]];
    values.forEach((value, i) => {
      if (typeof value !== 'number') return parts.push([]);
      parts[parts.length - 1].push(
        `${(i * step).toFixed(1)},${(23 - (Math.min(100, Math.max(0, value)) / 100) * 22).toFixed(1)}`,
      );
    });
    return parts.filter((p) => p.length > 1).map((p) => p.join(' '));
  });
  const status = $derived(
    {
      idle: 'Not connected',
      connecting: 'Connecting…',
      live: stale ? 'Old figures' : sample ? 'Live' : 'Reading the load…',
      waiting: 'Unreachable. rs-termix tries again later.',
      signIn: 'Sign in to resume',
      unavailable: 'Not available for this system',
      engine: 'Live load needs the built-in engine here.',
    }[phase],
  );
  const dot = $derived(
    phase === 'live' && !stale
      ? 'on'
      : phase === 'connecting'
        ? 'busy'
        : phase === 'waiting' || phase === 'signIn' || stale
          ? 'warn'
          : 'off',
  );

  let list = $state.raw<Processes>();
  let ended = $state('');
  // The process list is read only while it can be seen.
  const reading = $derived(open && active && phase === 'live');
  $effect(() => {
    if (!reading) return;
    const target = {
      id: host.id,
      address: host.address,
      port: host.port,
      username: host.username,
    };
    ended = '';
    const stream = api.stream(
      () =>
        api.request<StreamTicket>('/api/stats', {
          method: 'POST',
          body: JSON.stringify({ action: 'processes', target }),
        }),
      {
        frame: (frame) => {
          if (frame.type !== 'processes') return;
          const last = (frame.items as Processes[] | undefined)?.at(-1);
          if (last) list = last;
        },
        end: (end) => {
          ended = plain(end.message, 300) || 'The process list stopped.';
        },
      },
    );
    return () => stream.close();
  });
  function toggle(event: MouseEvent) {
    if (!(event.target as Element).closest('button, a, input, .detail'))
      onopen();
  }
</script>

<!-- svelte-ignore a11y_click_events_have_key_events -->
<!-- svelte-ignore a11y_no_noninteractive_element_interactions -->
<article
  class="server-card"
  aria-label={name}
  data-state={phase}
  data-stale={stale || undefined}
  onclick={toggle}
>
  <header>
    <Button
      variant="ghost"
      size="sm"
      expanded={open}
      aria-label={`Processes on ${name}`}
      onclick={onopen}
    >
      {name}
    </Button>
    {#if sample?.os}<span class="os">{plain(sample.os, 64)}</span>{/if}
  </header>
  <p class="status">
    <StatusDot state={dot} label={status} />
    {#if sample}<span class="age">
        {age < 1000 ? 'Updated now' : `Updated ${duration(age)} ago`}
      </span>{/if}
  </p>
  <!-- An error is said once: the item often repeats the reply's. -->
  {#if stat?.message && plain(stat.message, 300) !== error && phase !== 'engine' && phase !== 'unavailable'}
    <p class="note">{plain(stat.message, 300)}</p>
  {/if}
  {#if error && phase !== 'engine'}<p class="note bad" role="alert">
      {error}
    </p>{/if}
  {#if sample}
    <div class={['figures', { dimmed: stale }]}>
      {#each bars as bar (bar.label)}
        <div class="bar">
          <span>{bar.label}</span><span class="value">{bar.text}</span>
          <span
            class="track"
            role="meter"
            aria-label={`${bar.label} of ${name}`}
            aria-valuemin="0"
            aria-valuemax="100"
            aria-valuenow={bar.value === null
              ? undefined
              : Math.round(bar.value)}
            aria-valuetext={bar.text}
          >
            <span style:width="{bar.value ?? 0}%"></span>
          </span>
        </div>
      {/each}
      <dl>
        <dt>Load</dt>
        <dd>{load}</dd>
        <dt>Network</dt>
        <dd>
          {#if sample.network}
            in {bytes(sample.network.received)}/s, out {bytes(
              sample.network.sent,
            )}/s
          {:else}—{/if}
        </dd>
        <dt>Uptime</dt>
        <dd>
          {sample.uptime === null ? '—' : duration(sample.uptime * 1000)}
        </dd>
      </dl>
      {#if lines.length}
        <svg
          viewBox="0 0 100 24"
          preserveAspectRatio="none"
          role="img"
          aria-label={`CPU history of ${name}`}
        >
          {#each lines as points, i (i)}<polyline {points} />{/each}
        </svg>
      {/if}
    </div>
  {/if}
  <div class="actions">
    {#if phase === 'signIn'}
      <Button
        size="sm"
        variant="primary"
        icon={KeyRound}
        {busy}
        aria-label={`Sign in to ${name}`}
        disabled={off ? true : undefined}
        reason={off}
        onclick={onload}
      >
        Sign in
      </Button>
    {:else if phase !== 'live' && phase !== 'engine'}
      <Button
        size="sm"
        icon={Gauge}
        {busy}
        aria-label={`Show load of ${name} again`}
        disabled={off ? true : undefined}
        reason={off}
        onclick={onload}
      >
        Show load
      </Button>
    {/if}
    <Button
      size="sm"
      icon={SquareTerminal}
      aria-label={`Terminal on ${name}`}
      disabled={off ? true : undefined}
      reason={off}
      onclick={onconnect}
    >
      Terminal
    </Button>
    <Button
      size="sm"
      icon={Folder}
      aria-label={`Files on ${name}`}
      onclick={onfiles}
    >
      Files
    </Button>
    <Button
      size="sm"
      icon={Container}
      aria-label={`Docker on ${name}`}
      onclick={ondocker}
    >
      Docker
    </Button>
    <span class="monitor">
      <span aria-hidden="true">Monitor</span>
      <Switch
        checked={stat?.monitor ?? false}
        label={`Monitor ${name}`}
        busy={switching}
        disabled={off ? true : undefined}
        reason={off}
        onchange={(next) => !switching && onmonitor(next)}
      />
    </span>
  </div>
  {#if open}
    <div class="detail">
      {#if list}
        <div class={['processes', { dimmed: !reading || !connected }]}>
          {#each [['Top CPU', list.cpu], ['Top memory', list.memory]] as const as [title, items] (title)}
            <table aria-label={`${title} on ${name}`}>
              <thead>
                <tr>
                  <th>{title}</th>
                  <th>PID</th>
                  <th>Share</th>
                </tr>
              </thead>
              <tbody>
                <!-- A server can list one PID twice. -->
                {#each items as item, i (i)}
                  <tr>
                    <td>{plain(item.name, 32)}</td>
                    <td>{item.pid}</td>
                    <td>{percent(item.share)}</td>
                  </tr>
                {/each}
              </tbody>
            </table>
          {/each}
        </div>
        {#if list.ownOnly}<p class="note">
            Only this account's processes are visible.
          </p>{/if}
        {#if list.partial}<p class="note">
            Part of the list could not be read.
          </p>{/if}
      {/if}
      {#if ended}<p class="note">{ended}</p>
      {:else if !reading && !list}<p class="note">
          The processes show while the load is live.
        </p>
      {:else if !list}<p class="note" role="status">Reading processes…</p>{/if}
    </div>
  {/if}
</article>

<style>
  .server-card {
    display: flex;
    flex-direction: column;
    gap: var(--s-3);
    min-width: 0;
    padding: var(--s-5);
    border: var(--border-width) solid var(--c-line);
    border-radius: var(--r-3);
    background: var(--c-panel);
    cursor: pointer;
  }
  header {
    display: flex;
    align-items: center;
    gap: var(--s-4);
    min-width: 0;
  }
  header :global(.ui-btn) {
    min-width: 0;
    font-weight: var(--fw-strong);
    overflow: hidden;
    white-space: nowrap;
  }
  .os,
  .age,
  .note,
  dt {
    color: var(--c-text-2);
    font: var(--fw-caption) var(--fs-caption) / var(--lh-caption)
      var(--font-mono);
  }
  .os {
    margin-left: auto;
    min-width: 0;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }
  .status {
    display: flex;
    flex-wrap: wrap;
    justify-content: space-between;
    gap: var(--s-4);
    margin: 0;
  }
  .note {
    margin: 0;
    overflow-wrap: anywhere;
  }
  .note.bad {
    color: var(--c-bad);
  }
  .figures {
    display: flex;
    flex-direction: column;
    gap: var(--s-3);
  }
  .dimmed {
    opacity: 0.55;
  }
  .bar {
    display: grid;
    grid-template-columns: auto 1fr;
    gap: 0 var(--s-4);
    font: var(--fw-caption) var(--fs-caption) / var(--lh-caption)
      var(--font-mono);
  }
  .value {
    text-align: right;
  }
  .track {
    grid-column: 1 / -1;
    height: var(--s-3);
    border-radius: var(--r-1);
    background: var(--c-raised);
    overflow: hidden;
  }
  .track span {
    display: block;
    height: 100%;
    background: var(--c-accent);
  }
  dl {
    display: grid;
    grid-template-columns: auto 1fr;
    gap: 0 var(--s-4);
    margin: 0;
  }
  dd {
    margin: 0;
    text-align: right;
    font: var(--fw-caption) var(--fs-caption) / var(--lh-caption)
      var(--font-mono);
    overflow-wrap: anywhere;
  }
  svg {
    width: 100%;
    height: 1.5rem;
  }
  polyline {
    fill: none;
    stroke: var(--c-accent);
    stroke-width: 1.5;
    vector-effect: non-scaling-stroke;
  }
  .actions {
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    gap: var(--s-3);
  }
  .monitor {
    display: inline-flex;
    align-items: center;
    gap: var(--s-3);
    margin-left: auto;
  }
  .detail {
    cursor: auto;
  }
  table {
    width: 100%;
    border-collapse: collapse;
    table-layout: fixed;
    font: var(--fw-caption) var(--fs-caption) / var(--lh-caption)
      var(--font-mono);
  }
  th {
    color: var(--c-text-2);
    font-weight: var(--fw-strong);
    text-align: left;
  }
  th:not(:first-child),
  td:not(:first-child) {
    width: 4.5rem;
    text-align: right;
  }
  td {
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }
</style>
