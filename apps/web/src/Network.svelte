<script lang="ts">
  import { untrack } from 'svelte';
  import { Network, Plus, ShieldCheck } from '@lucide/svelte';
  import type { Host } from './types';
  import { holdPrompts } from './ssh';
  import SshActions from './SshActions.svelte';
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
    savedPassword: boolean;
    savedPins: number;
    code?: string;
    hostKey?: unknown;
    certificate?: {
      port: number | null;
      changed: boolean;
      token: string;
      server: string;
      fingerprint: string;
      reason: string;
    };
  };
  type Listing = {
    rows: Row[];
    vpnAvailable: boolean;
    vpnPasswordAvailable: boolean;
    vpnOsLogin: boolean;
    keyringLabel: string;
    keyringAvailable: boolean;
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
    vpnPasswordAvailable: false,
    vpnOsLogin: false,
    keyringLabel: 'OS keyring',
    keyringAvailable: false,
    tunnelsEnabled: false,
    vpnNote: '',
  });
  let selected = $state(''),
    editing = $state(false),
    quickVpn = $state(false),
    remember = $state(false),
    forgetting = $state(false),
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
    username = $state(''),
    password = $state('');
  let pageVisible = $state(true);
  let editRevision = '';
  let removeRevision = '';
  let reviewGeneration = 0;
  let requestGeneration = 0;
  const row = $derived(listing.rows.find((r) => r.profile.id === selected));
  const cert = $derived(row?.certificate);
  // Signing in and retrying both go through the review that starts a tunnel.
  const startable = $derived(
    !!row && !review && !row.running && row.canStart && listing.tunnelsEnabled,
  );
  const passwordLogin = $derived(
    kind === 'openconnect' && listing.vpnPasswordAvailable,
  );
  const savedVpn = $derived(
    row?.profile.spec.kind === 'openconnect' && listing.vpnPasswordAvailable,
  );
  const uid = $props.id();
  const stateLabel = (state: string) =>
    state === 'needs-login' ? 'needs sign-in' : state;
  // A tunnel that is signing in can ask a question at any moment.
  $effect(() => {
    if (
      listing.rows.some(
        (r) =>
          r.profile.spec.kind !== 'openconnect' &&
          (r.state === 'starting' || r.state === 'reconnecting'),
      )
    )
      return holdPrompts();
  });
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
      error = '';
      const latest = result.rows.find((r) => r.profile.id === selected);
      if (!editing && row?.profile.revision !== latest?.profile.revision) {
        password = '';
        remember = false;
        forgetting = false;
      }
      listing = result;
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
  function clearLogin() {
    password = '';
    remember = false;
  }
  function choose(r?: Row, edit = false, vpn = false) {
    password = '';
    remember = false;
    forgetting = false;
    quickVpn = vpn;
    reviewGeneration++;
    editRevision = r?.profile.revision ?? '';
    selected = r?.profile.id ?? '';
    editing = edit;
    review = null;
    removing = false;
    error = '';
    const s = r?.profile.spec;
    name = s?.name ?? '';
    kind = s?.kind ?? (vpn || !hosts.length ? 'openconnect' : 'local');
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
    protocol = s?.protocol || (s ? 'anyconnect' : 'gp');
    username = s?.username ?? '';
  }
  async function mutate(
    action: string,
    challenge?: string,
    rememberPin = false,
  ) {
    if (busy) return;
    const current = row;
    const saving = action === 'save' || action === 'connectVpn';
    if (saving && selected && !current) {
      error =
        'This profile was removed. Cancel the editor and create a new profile.';
      return;
    }
    if (!saving && !current) return;
    if (saving && current?.running) return;
    busy = true;
    requestGeneration++;
    const previousIds = new Set(listing.rows.map((r) => r.profile.id));
    error = '';
    try {
      let extra: Record<string, unknown> = current
        ? { id: current.profile.id, revision: current.profile.revision }
        : {};
      if (saving && editing) {
        const h = hosts.find((h) => h.id === hostId);
        const spec: Spec = { name, kind };
        if (kind === 'openconnect') {
          Object.assign(spec, {
            gateway: gateway.trim(),
            protocol,
            username: username.trim(),
          });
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
      if (action === 'connectVpn') {
        if (!editing) extra.spec = current?.profile.spec;
        extra.password = password;
        extra.remember = remember;
      }
      password = '';
      remember = false;
      if (action === 'trust') {
        if (!challenge || challenge !== current?.certificate?.token) return;
        extra.challenge = challenge;
        extra.remember = rememberPin;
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
      if (
        action === 'forgetVpn' &&
        (!forgetting || current?.profile.revision !== removeRevision)
      )
        return;
      listing = await api(action, extra);
      if (saving && !current)
        selected =
          listing.rows.find(
            (r) =>
              !previousIds.has(r.profile.id) &&
              (name.trim()
                ? r.profile.spec.name === name
                : r.profile.spec.gateway === gateway.trim()),
          )?.profile.id ?? '';
      editing = false;
      forgetting = false;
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
    password = '';
    remember = false;
    forgetting = false;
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
      password = '';
      remember = false;
      forgetting = false;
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
  {#snippet rememberChoice()}
    {#if listing.keyringAvailable}
      <label class="remember">
        <input type="checkbox" bind:checked={remember} />
        Remember password in {listing.keyringLabel} on the runtime computer
      </label>
    {:else}
      <p class="muted">
        Password for this connection only. {listing.keyringLabel} is unavailable on
        the runtime computer.
      </p>
    {/if}
  {/snippet}
  <header>
    <Network size={24} />
    <div>
      <h1>Network</h1>
      <p>Tunnels & OpenConnect · managed by this runtime</p>
    </div>
    <button
      class="primary"
      disabled={busy}
      onclick={() => choose(undefined, true, true)}
    >
      <Plus size={15} /> VPN
    </button>
    <button
      class="secondary"
      disabled={busy}
      onclick={() => choose(undefined, true)}
    >
      <Plus size={15} /> New profile
    </button>
  </header>
  <p class="muted">
    Connections stay active when you close this tab. Disconnect here or exit
    rs-termix.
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
              <span class={{ live: r.state === 'running' }}>
                {stateLabel(r.state)}
              </span>
            </span>
          </button>{:else}<p class="muted empty">
            No saved profiles
          </p>{/each}{/each}
      <button class="secondary" disabled={busy} onclick={load}>
        Refresh status
      </button>
    </aside>
    <div class="flow-card detail">
      {#if editing}<h2>
          {row
            ? 'Edit profile'
            : kind === 'openconnect'
              ? 'Connect to VPN'
              : 'New network profile'}
        </h2>
        <form
          onsubmit={(e) => {
            e.preventDefault();
            mutate(
              passwordLogin &&
                (e.submitter?.getAttribute('value') === 'connect' ||
                  (!e.submitter && password))
                ? 'connectVpn'
                : 'save',
            );
          }}
        >
          {#if !quickVpn}
            <label for={`${uid}-name`}>Profile name</label><input
              id={`${uid}-name`}
              required={kind !== 'openconnect'}
              placeholder={kind === 'openconnect'
                ? 'Optional · defaults to the server address'
                : ''}
              maxlength="100"
              bind:value={name}
            />
            <label for={`${uid}-kind`}>Connection type</label><select
              id={`${uid}-kind`}
              bind:value={kind}
              onchange={clearLogin}
            >
              <option value="local">Local forwarding</option><option
                value="remote"
              >
                Remote forwarding
              </option><option value="dynamic">
                Dynamic SOCKS proxy
              </option><option value="openconnect"> OpenConnect VPN </option>
            </select>
          {/if}
          {#if kind === 'openconnect'}<label for={`${uid}-gateway`}>
              VPN gateway
            </label><input
              id={`${uid}-gateway`}
              required
              placeholder="Server IP, hostname or https://vpn.example.com/group"
              oninput={clearLogin}
              bind:value={gateway}
            /><label for={`${uid}-username`}> Username </label><input
              id={`${uid}-username`}
              autocomplete="off"
              oninput={clearLogin}
              bind:value={username}
            />
            {#if passwordLogin}
              <label for={`${uid}-password`}>VPN password</label>
              <input
                id={`${uid}-password`}
                type="password"
                autocomplete="off"
                placeholder={remember
                  ? 'Saved after connecting'
                  : 'This connection only'}
                bind:value={password}
                onkeydown={(e) => {
                  if (e.key === 'Enter') {
                    e.preventDefault();
                    void mutate('connectVpn');
                  }
                }}
              />
            {/if}
            <label for={`${uid}-protocol`}>VPN protocol</label><select
              id={`${uid}-protocol`}
              bind:value={protocol}
              onchange={clearLogin}
            >
              {#each ['gp', 'anyconnect', 'nc', 'pulse', 'fortinet', 'f5', 'array'] as p}<option
                  value={p}
                >
                  {p === 'gp' ? 'GlobalProtect (gp)' : p}
                </option>{/each}
            </select>
            {#if passwordLogin}
              {@render rememberChoice()}
            {/if}
            <p class="warning">{listing.vpnNote}</p>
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
              Tunnels sign in like terminals and ask about an unknown host key.
              A host set to system OpenSSH needs a trusted key and a sign-in
              without a prompt. {kind === 'remote'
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
            </button><button
              class={passwordLogin ? 'secondary' : 'primary'}
              disabled={busy || !!row?.running}
            >
              Save profile
            </button>
            {#if passwordLogin}
              <button
                class="primary"
                value="connect"
                disabled={busy || !!row?.running}
              >
                Save & connect
              </button>
            {/if}
          </div>
        </form>{:else if row}<h2>{row.profile.spec.name}</h2>
        <p class={{ live: row.state === 'running' }} role="status">
          {stateLabel(row.state)}
          {row.detail && !row.review.startsWith(row.detail)
            ? '· ' + row.detail
            : ''}
        </p>
        <SshActions
          code={row.state === 'needs-login' ? 'auth-needed' : row.code}
          hostKey={row.hostKey}
          disabled={busy}
          onsignin={startable ? prepare : undefined}
          onretry={startable ? prepare : undefined}
        />
        {#if !review}<p class="connection-summary">
            {savedVpn ? row.review.split('\n')[0] : row.review}
          </p>{/if}
        {#if row.profile.spec.kind === 'openconnect' && !row.running && row.detail !== listing.vpnNote}<p
            class="warning"
          >
            {listing.vpnNote}
          </p>{/if}
        {#if cert}
          <section class="certificate" aria-label="Verify VPN certificate">
            <h3>
              {cert.changed
                ? 'Certificate changed for'
                : 'Unverified certificate for'}
              {cert.server}{cert.port ? ':' + cert.port : ''}
            </h3>
            <p>{cert.reason}</p>
            <code>{cert.fingerprint}</code>
            <p>
              Compare the full fingerprint with your VPN administrator before
              trusting this server.
            </p>
            <div class="dialog-actions">
              <button
                class="secondary"
                disabled={busy}
                onclick={() => mutate('stop')}
              >
                Cancel connection
              </button>
              <button
                class="secondary"
                disabled={busy}
                onclick={() => mutate('trust', cert?.token)}
              >
                Trust once
              </button>
              {#if listing.keyringAvailable && cert.port}
                <button
                  class="primary"
                  disabled={busy}
                  onclick={() => mutate('trust', cert?.token, true)}
                >
                  {cert.changed ? 'Replace trust' : 'Trust & remember'}
                </button>
              {/if}
            </div>
          </section>
        {:else}
          {#if savedVpn && (row.savedPassword || row.savedPins)}
            <div class="saved-login">
              <span>
                {row.savedPassword
                  ? 'Password in ' + listing.keyringLabel
                  : 'Ask for password'}{row.savedPins
                  ? ' · Trusted servers ' + row.savedPins
                  : ''}
              </span>
              {#if !row.running && !review && !removing && !forgetting}
                <button
                  class="secondary"
                  disabled={busy}
                  onclick={() => {
                    removeRevision = row?.profile.revision ?? '';
                    password = '';
                    remember = false;
                    forgetting = true;
                  }}
                >
                  Forget login
                </button>
              {/if}
            </div>
          {/if}
          {#if forgetting}
            <section class="warning" aria-label="Forget saved login">
              <p>
                Remove the saved password and trusted certificates from this
                device? Your VPN profile stays saved.
              </p>
              <div class="dialog-actions">
                <button
                  class="secondary"
                  disabled={busy}
                  onclick={() => (forgetting = false)}
                >
                  Cancel
                </button>
                <button
                  class="danger"
                  disabled={busy}
                  onclick={() => mutate('forgetVpn')}
                >
                  Confirm forget login
                </button>
              </div>
            </section>
          {/if}
          {#if savedVpn && !row.running && row.canStart && !review && !removing && !forgetting}
            {#if row.savedPassword}
              <button
                class="primary"
                disabled={busy}
                onclick={() => mutate('connectSavedVpn')}
              >
                Connect
              </button>
            {:else if row.profile.spec.username}
              <form
                class="vpn-login"
                onsubmit={(e) => {
                  e.preventDefault();
                  void mutate('connectVpn');
                }}
              >
                <label for={`${uid}-login`}>VPN password</label>
                <input
                  id={`${uid}-login`}
                  type="password"
                  autocomplete="off"
                  required
                  placeholder={remember
                    ? 'Saved after connecting'
                    : 'This connection only'}
                  bind:value={password}
                />
                <button class="primary" disabled={busy}>Connect VPN</button>
                {@render rememberChoice()}
              </form>
            {:else}
              <button
                class="primary"
                disabled={busy}
                onclick={() => choose(row, true)}
              >
                Add username & connect
              </button>
            {/if}
          {/if}
          {#if !forgetting}<div class="dialog-actions">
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
                  password = '';
                  remember = false;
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
                    : row.profile.spec.kind === 'openconnect'
                      ? 'Disconnect'
                      : 'Stop connection'}
                </button>{:else if row.profile.spec.kind !== 'openconnect' || listing.vpnOsLogin}<button
                  class={savedVpn ? 'secondary' : 'primary'}
                  disabled={busy ||
                    !row.canStart ||
                    (row.profile.spec.kind === 'openconnect'
                      ? !listing.vpnAvailable
                      : !listing.tunnelsEnabled)}
                  onclick={prepare}
                >
                  {savedVpn ? 'OS sign-in' : 'Review connection'}
                </button>{/if}
            </div>{/if}
        {/if}
        {#if removing}<div
            class="warning"
            role="group"
            aria-label="Confirm profile removal"
          >
            <p>
              Remove “{row.profile.spec.name}”{row.savedPassword ||
              row.savedPins
                ? ' and forget its login on this device'
                : ''}?
            </p>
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
                The server’s host key is checked. A host set to system OpenSSH
                needs a trusted key and a sign-in without a prompt.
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
          <p>
            Choose VPN to connect to a server, or New profile to set up an SSH
            tunnel.
          </p>
          <p class="muted">{listing.vpnNote}</p>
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
  .vpn-login {
    grid-template-columns: auto minmax(0, 1fr) auto;
    margin: 14px 0;
  }
  .remember,
  .saved-login {
    display: flex;
    align-items: center;
    gap: 8px;
    grid-column: 1/-1;
    line-height: 1.45;
    color: var(--muted);
  }
  .remember {
    cursor: pointer;
  }
  .remember input {
    width: 15px;
    height: 15px;
    flex-shrink: 0;
    margin: 0;
    accent-color: var(--accent);
  }
  .saved-login {
    flex-wrap: wrap;
    justify-content: space-between;
    margin: 12px 0;
  }
  .certificate {
    background: #251d14;
    border: 1px solid #784b29;
    border-radius: 6px;
    padding: 12px;
    line-height: 1.55;
  }
  .certificate h3 {
    margin-top: 0;
    color: var(--accent);
  }
  .certificate code {
    user-select: all;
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
    form,
    .vpn-login {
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
