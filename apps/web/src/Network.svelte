<script lang="ts">
  import { untrack } from 'svelte';
  import { Network, Plus, ShieldCheck } from '@lucide/svelte';
  import type { Host } from './types';
  type Spec = {
    name: string;
    kind: 'local' | 'remote' | 'dynamic' | 'openconnect';
    host?: Pick<Host, 'id' | 'address' | 'username' | 'port'>;
    listenPort?: number;
    target?: string;
    targetPort?: number;
    gateway?: string;
    protocol?: string;
    username?: string;
  };
  type Row = {
    profile: { id: string; revision: string; spec: Spec };
    review: string;
    state: string;
    detail: string;
    canStart: boolean;
    running: boolean;
  };
  type Listing = {
    rows: Row[];
    vpnAvailable: boolean;
    tunnelsEnabled: boolean;
    vpnNote: string;
  };
  let {
    hosts,
    refresh = 0,
    request,
    visible,
  }: {
    hosts: Host[];
    refresh?: number;
    request: <T>(url: string, options?: RequestInit) => Promise<T>;
    visible: boolean;
  } = $props();
  let listing = $state<Listing>({
    rows: [],
    vpnAvailable: false,
    tunnelsEnabled: false,
    vpnNote: '',
  });
  let selected = $state(''),
    editing = $state(false),
    busy = $state(false),
    error = $state(''),
    review = $state<Row | null>(null),
    removing = $state(false);
  let name = $state(''),
    kind = $state<Spec['kind']>('local'),
    hostId = $state(''),
    listenPort = $state<number | undefined>(8080),
    target = $state(''),
    targetPort = $state<number | undefined>(80),
    gateway = $state(''),
    protocol = $state('anyconnect'),
    username = $state('');
  let pageVisible = $state(true);
  let editRevision = '';
  let removeRevision = '';
  let reviewGeneration = 0;
  let requestGeneration = 0;
  const row = $derived(listing.rows.find((r) => r.profile.id === selected));
  const uid = $props.id();
  async function api(action: string, extra = {}) {
    return request<Listing>('/api/network', {
      method: 'POST',
      body: JSON.stringify({ action, ...extra }),
    });
  }
  async function load() {
    if (busy) return;
    const generation = ++requestGeneration;
    try {
      const result = await api('list');
      if (generation !== requestGeneration) return;
      listing = result;
      error = '';
      const latest = result.rows.find((r) => r.profile.id === selected);
      if (
        (review && review.profile.revision !== latest?.profile.revision) ||
        (removing && latest?.profile.revision !== removeRevision)
      ) {
        review = null;
        removing = false;
        error =
          'Profile changed. Check the current settings before continuing.';
      }
      return true;
    } catch (e) {
      if (generation !== requestGeneration) return;
      error =
        e instanceof Error ? e.message : 'Could not load network profiles.';
    }
  }
  function choose(r?: Row, edit = false) {
    reviewGeneration++;
    editRevision = r?.profile.revision ?? '';
    selected = r?.profile.id ?? '';
    editing = edit;
    review = null;
    removing = false;
    error = '';
    const s = r?.profile.spec;
    name = s?.name ?? '';
    kind = s?.kind ?? (hosts.length ? 'local' : 'openconnect');
    hostId = s?.host
      ? (hosts.find(
          (h) =>
            h.id === s.host?.id &&
            h.address === s.host.address &&
            h.port === s.host.port &&
            h.username === s.host.username,
        )?.id ?? '')
      : (hosts[0]?.id ?? '');
    listenPort = s?.listenPort || 8080;
    target = s?.target ?? '';
    targetPort = s?.targetPort || 80;
    gateway = s?.gateway ?? '';
    protocol = s?.protocol || 'anyconnect';
    username = s?.username ?? '';
  }
  async function mutate(action: string) {
    if (busy) return;
    const current = row;
    if (action === 'save' && selected && !current) {
      error =
        'This profile was removed. Cancel the editor and create a new profile.';
      return;
    }
    if (action !== 'save' && !current) return;
    if (action === 'save' && current?.running) return;
    busy = true;
    requestGeneration++;
    const previousIds = new Set(listing.rows.map((r) => r.profile.id));
    error = '';
    try {
      let extra: Record<string, unknown> = current
        ? { id: current.profile.id, revision: current.profile.revision }
        : {};
      if (action === 'save') {
        const h = hosts.find((h) => h.id === hostId);
        const spec: Spec = { name, kind };
        if (kind === 'openconnect') {
          Object.assign(spec, { gateway, protocol, username });
        } else {
          if (!h) throw new Error('Choose a saved SSH host.');
          Object.assign(spec, {
            host: {
              id: h.id,
              address: h.address,
              username: h.username,
              port: h.port,
            },
            listenPort,
          });
          if (kind !== 'dynamic') Object.assign(spec, { target, targetPort });
        }
        extra = {
          ...extra,
          ...(current ? { revision: editRevision } : {}),
          spec,
        };
      }
      if (action === 'start') {
        if (
          !review ||
          review.profile.id !== current?.profile.id ||
          review.profile.revision !== current?.profile.revision
        )
          return;
        extra.review = review.review;
      }
      if (action === 'remove') extra.revision = removeRevision;
      listing = await api(action, extra);
      if (action === 'save' && !current)
        selected =
          listing.rows.find(
            (r) =>
              !previousIds.has(r.profile.id) && r.profile.spec.name === name,
          )?.profile.id ?? '';
      editing = false;
      review = null;
      removing = false;
      if (action === 'remove') selected = '';
    } catch (e) {
      error = e instanceof Error ? e.message : 'Network operation failed.';
      review = null;
    } finally {
      busy = false;
    }
  }
  async function prepare() {
    if (busy) return;
    const generation = ++reviewGeneration;
    const id = selected;
    review = null;
    if (
      !(await load()) ||
      generation !== reviewGeneration ||
      !visible ||
      !pageVisible ||
      selected !== id
    )
      return;
    const latest = listing.rows.find((r) => r.profile.id === selected);
    if (latest?.canStart && !latest.running)
      review = structuredClone($state.snapshot(latest));
  }
  $effect(() => {
    refresh;
    if (!visible || !pageVisible) {
      reviewGeneration++;
      review = null;
      removing = false;
      return;
    }
    untrack(() => void load());
    const timer = setInterval(() => {
      if (listing.rows.some((r) => r.running)) void load();
    }, 2000);
    return () => clearInterval(timer);
  });
</script>

<svelte:document
  onvisibilitychange={() => {
    pageVisible = document.visibilityState === 'visible';
  }}
/>
<section class="network-view">
  <header>
    <Network size={24} />
    <div>
      <h1>Network</h1>
      <p>Tunnels & OpenConnect · managed by this runtime</p>
    </div>
    <button
      class="primary"
      disabled={busy}
      onclick={() => choose(undefined, true)}
    >
      <Plus size={15} /> New profile
    </button>
  </header>
  <p class="muted">
    Connections run on this device and stay active when you close the tab. Use
    Stop to disconnect. Saving a profile never starts it.
  </p>
  {#if error}<p class="error" role="alert">{error}</p>{/if}
  <div class="network-layout">
    <aside aria-label="Network profiles">
      {#each ['Tunnels', 'OpenConnect'] as group}<h2 class="group">{group}</h2>
        {#each listing.rows.filter((r) => (r.profile.spec.kind === 'openconnect') === (group === 'OpenConnect')) as r (r.profile.id)}<button
            class={['profile', { chosen: selected === r.profile.id }]}
            aria-pressed={selected === r.profile.id}
            disabled={busy}
            onclick={() => choose(r)}
          >
            <strong>{r.profile.spec.name}</strong><span>
              {r.profile.spec.kind} ·
              <span class={{ live: r.running }}>{r.state}</span>
            </span>
          </button>{:else}<p class="muted empty">
            No saved profiles
          </p>{/each}{/each}
      <button class="secondary" disabled={busy} onclick={load}>
        Refresh status
      </button>
    </aside>
    <div class="flow-card detail">
      {#if editing}<h2>{row ? 'Edit profile' : 'New network profile'}</h2>
        <form
          onsubmit={(e) => {
            e.preventDefault();
            mutate('save');
          }}
        >
          <label for={`${uid}-name`}>Profile name</label><input
            id={`${uid}-name`}
            required
            maxlength="100"
            bind:value={name}
          />
          <label for={`${uid}-kind`}>Connection type</label><select
            id={`${uid}-kind`}
            bind:value={kind}
          >
            <option value="local">Local forwarding</option><option
              value="remote"
            >
              Remote forwarding
            </option><option value="dynamic">Dynamic SOCKS proxy</option><option
              value="openconnect"
            >
              OpenConnect VPN
            </option>
          </select>
          {#if kind === 'openconnect'}<label for={`${uid}-gateway`}>
              VPN gateway
            </label><input
              id={`${uid}-gateway`}
              required
              placeholder="https://vpn.example.com/group"
              bind:value={gateway}
            /><label for={`${uid}-protocol`}>VPN protocol</label><select
              id={`${uid}-protocol`}
              bind:value={protocol}
            >
              {#each ['anyconnect', 'gp', 'nc', 'pulse', 'fortinet', 'f5', 'array'] as p}<option
                  value={p}
                >
                  {p}
                </option>{/each}
            </select><label for={`${uid}-username`}>
              Username hint (optional)
            </label><input
              id={`${uid}-username`}
              autocomplete="off"
              bind:value={username}
            />
            <p class="warning">
              VPN routes and DNS on the runtime machine can change. Linux
              NetworkManager may show OS authentication prompts. Do not save
              passwords or other secrets.
            </p>
          {:else}<label for={`${uid}-host`}>Saved SSH host</label><select
              id={`${uid}-host`}
              required
              bind:value={hostId}
            >
              <option value="" disabled>
                Choose a host
              </option>{#each hosts as h}<option value={h.id}>
                  {h.name} · {h.username}@{h.address}:{h.port}
                </option>{/each}
            </select><label for={`${uid}-listen`}>
              Listening port (127.0.0.1)
            </label><input
              id={`${uid}-listen`}
              type="number"
              min="1"
              max="65535"
              required
              bind:value={listenPort}
            />{#if kind !== 'dynamic'}<label for={`${uid}-target`}>
                Target hostname or IP
              </label><input
                id={`${uid}-target`}
                required
                bind:value={target}
              /><label for={`${uid}-port`}>Target port</label><input
                id={`${uid}-port`}
                type="number"
                min="1"
                max="65535"
                required
                bind:value={targetPort}
              />{/if}
            <p class="muted">
              SSH requires a verified known host and noninteractive key
              authentication. {kind === 'remote'
                ? 'The remote SSH server owns the listening port. Its GatewayPorts policy may expose the port beyond loopback.'
                : 'The runtime machine owns the listening port.'}
            </p>{/if}
          <div class="dialog-actions">
            <button
              type="button"
              class="secondary"
              disabled={busy}
              onclick={() => choose(row)}
            >
              Cancel
            </button><button class="primary" disabled={busy || !!row?.running}>
              Save profile
            </button>
          </div>
        </form>{:else if row}<h2>{row.profile.spec.name}</h2>
        <p class={{ live: row.running }} role="status">
          {row.state}
          {row.detail && !row.review.startsWith(row.detail)
            ? '· ' + row.detail
            : ''}
        </p>
        {#if !review}<p class="connection-summary">{row.review}</p>{/if}
        {#if row.profile.spec.kind === 'openconnect' && row.detail !== listing.vpnNote}<p
            class="warning"
          >
            {listing.vpnNote}
          </p>{/if}
        <div class="dialog-actions">
          <button
            class="secondary"
            disabled={busy || row.running}
            onclick={() => choose(row, true)}
          >
            Edit profile
          </button><button
            class="secondary"
            disabled={busy || row.running}
            onclick={() => {
              removeRevision = row?.profile.revision ?? '';
              removing = true;
              review = null;
            }}
          >
            Remove profile
          </button>{#if row.running}<button
              class="danger"
              disabled={busy || row.state === 'stopping'}
              onclick={() => mutate('stop')}
            >
              {row.state === 'starting'
                ? 'Cancel connection'
                : 'Stop connection'}
            </button>{:else}<button
              class="primary"
              disabled={busy ||
                !row.canStart ||
                (row.profile.spec.kind === 'openconnect'
                  ? !listing.vpnAvailable
                  : !listing.tunnelsEnabled)}
              onclick={prepare}
            >
              Review connection
            </button>{/if}
        </div>
        {#if removing}<div
            class="warning"
            role="group"
            aria-label="Confirm profile removal"
          >
            <p>Remove “{row.profile.spec.name}”?</p>
            <button
              class="secondary"
              disabled={busy}
              onclick={() => (removing = false)}
            >
              Cancel removal
            </button><button
              class="danger"
              disabled={busy}
              onclick={() => mutate('remove')}
            >
              Confirm remove profile
            </button>
          </div>{/if}
        {#if review}<section class="review" aria-label="Connection review">
            <h3><ShieldCheck size={17} /> Review before connecting</h3>
            <pre>{review.review}</pre>
            {#if row.profile.spec.kind !== 'openconnect'}
              <p class="warning">
                OpenSSH will verify the saved host key and use a noninteractive
                key or agent.
              </p>
            {/if}
            <div class="dialog-actions">
              <button
                class="secondary"
                disabled={busy}
                onclick={() => (review = null)}
              >
                Cancel review
              </button><button
                class="primary"
                disabled={busy || row.running || !row.canStart}
                onclick={() => mutate('start')}
              >
                Confirm and start
              </button>
            </div>
          </section>{/if}
      {:else}<div class="empty-detail">
          <Network size={32} />
          <h2>SSH tunnels and VPN profiles</h2>
          <p>Save a tunnel or VPN profile, then review it before each start.</p>
          <p class="muted">
            OpenConnect profiles work independently of SSH hosts.
          </p>
        </div>{/if}
    </div>
  </div>
</section>

<style>
  .network-view {
    padding: 16px;
    height: 100%;
    overflow: auto;
    font-size: 12px;
    box-sizing: border-box;
    min-width: 0;
  }
  header {
    display: flex;
    align-items: center;
    gap: 10px;
  }
  header div {
    flex: 1;
  }
  h1 {
    font-size: 18px;
    margin: 0 0 5px;
  }
  header p {
    margin: 0;
    color: var(--muted);
  }
  .network-view > p {
    line-height: 1.55;
    max-width: 850px;
    margin: 12px 0;
  }
  .network-layout {
    display: grid;
    grid-template-columns: 210px minmax(0, 1fr);
    gap: 12px;
  }
  aside {
    display: flex;
    flex-direction: column;
    align-items: stretch;
    gap: 7px;
  }
  .group {
    font-size: 11px;
    letter-spacing: 1.2px;
    text-transform: uppercase;
    color: var(--muted);
    margin: 13px 0 5px;
  }
  .profile {
    display: flex;
    flex-direction: column;
    align-items: flex-start;
    text-align: left;
    gap: 8px;
    padding: 9px 10px;
    background: var(--panel);
    border: 1px solid var(--line);
    overflow-wrap: anywhere;
    border-radius: 5px;
  }
  .profile span {
    font-size: 11px;
    color: var(--muted);
  }
  .profile:hover {
    background: var(--field);
  }
  .profile.chosen {
    border-color: var(--accent);
    background: #251c12;
  }
  .profile .live,
  .live {
    color: #b5ce91;
  }
  .detail {
    min-width: 0;
    align-self: start;
    overflow-wrap: anywhere;
    padding: 12px;
    border: 1px solid var(--line);
    border-radius: 5px;
  }
  h2 {
    font-size: 15px;
  }
  form {
    display: grid;
    grid-template-columns: 150px minmax(0, 1fr);
    align-items: center;
    gap: 10px 12px;
  }
  form input,
  form select {
    width: 100%;
    min-width: 0;
  }
  label {
    font-size: 11px;
    color: var(--muted);
    margin-top: 5px;
  }
  .empty {
    padding: 8px;
  }
  .empty-detail {
    text-align: center;
    padding: 24px 12px;
    color: var(--muted);
  }
  .empty-detail h2 {
    color: var(--text);
  }
  .connection-summary {
    white-space: pre-wrap;
    overflow-wrap: anywhere;
    line-height: 1.55;
  }
  .review {
    margin-top: 12px;
    border-top: 1px solid var(--line);
    padding-top: 12px;
  }
  .review h3 {
    display: flex;
    align-items: center;
    gap: 8px;
  }
  pre {
    white-space: pre-wrap;
    overflow-wrap: anywhere;
    padding: 16px;
    background: #0c0d0b;
    border: 1px solid var(--line);
    line-height: 1.55;
    max-height: 40vh;
    overflow: auto;
  }
  .warning {
    line-height: 1.55;
  }
  .dialog-actions {
    flex-wrap: wrap;
  }
  form > label {
    margin: 0;
    line-height: 1.5;
  }
  form > p,
  form > .dialog-actions {
    grid-column: 1 / -1;
    margin: 2px 0;
  }
  .detail > h2 {
    margin: 0 0 10px;
  }
  @media (max-width: 870px) {
    .network-layout {
      grid-template-columns: 1fr;
    }
    header {
      flex-wrap: wrap;
    }
    aside {
      max-height: 30vh;
      overflow: auto;
    }
    .detail {
      padding: 16px;
    }
  }
  @media (max-width: 600px) {
    .network-view {
      padding: 12px;
    }
    form {
      grid-template-columns: 1fr;
      gap: 6px;
    }
    form > label {
      margin-top: 6px;
    }
    .detail {
      padding: 10px;
    }
  }
</style>
