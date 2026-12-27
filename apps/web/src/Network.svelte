<script lang="ts">
  import type { Api } from './transport';
  import { onMount, untrack } from 'svelte';
  import { Cable, FileUp, Plus, Shield } from '@lucide/svelte';
  import type {
    Host,
    ImportFiles,
    NetworkListing,
    NetworkRow,
    NetworkSpec,
    SaveVpn,
    VpnImport,
    VpnStatus,
  } from './types';
  import { holdPrompts, pollPrompts, type Request } from './ssh';
  import { acceptRows, isBusy, stamp, vpn } from './vpn.svelte';
  import {
    Banner,
    Button,
    ConfirmDialog,
    Dialog,
    EmptyState,
    Skeleton,
    type MenuItem,
  } from './lib';
  import { bytes } from './lib/format';
  import SshActions from './SshActions.svelte';
  import ImportReview from './network/ImportReview.svelte';
  import Row from './network/Row.svelte';
  import TunnelForm from './network/TunnelForm.svelte';
  import VpnForm from './network/VpnForm.svelte';
  import {
    checkSize,
    helpFor,
    isVpn,
    message,
    readImport,
    remedy,
    setupOf,
    tunnelRoute,
    TUNNEL_STATES,
    vpnCaption,
    vpnDot,
    vpnText,
    vpnWord,
    VPN_OFF,
    type Failure,
    type Remedy,
  } from './network/network';
  let {
    hosts,
    refresh = 0,
    api,
    visible,
  }: {
    hosts: Host[];
    refresh?: number;
    api: Api;
    visible: boolean;
  } = $props();
  function request<T>(url: string, options?: RequestInit) {
    return api.request<T>(url, options);
  }

  type Target = { id: string; revision: string };
  type Options = { reconnect: boolean; onLaunch: boolean };
  /** An action that can need an answer first. Then it is sent once more. */
  type Ask = Target & {
    action: 'connect' | 'addVpnFile' | 'desktopSignIn' | 'start';
    [field: string]: unknown;
  };
  let listing = $state.raw<NetworkListing>();
  // Of loading the list, and of the last file or action without a row.
  let error = $state(''),
    problem = $state(''),
    failures = $state<Record<string, string>>({}),
    working = $state<Record<string, 'on' | 'off'>>({}),
    reading = $state(false),
    dragging = $state(false),
    pageVisible = $state(document.visibilityState === 'visible'),
    now = $state(Date.now());
  // One dialog at a time.
  let form = $state.raw<
    | { kind: 'vpn'; row?: NetworkRow }
    | { kind: 'tunnel'; row?: NetworkRow }
    | {
        kind: 'import';
        first: VpnImport;
        files: ImportFiles;
        row?: NetworkRow;
        add?: boolean;
      }
  >();
  let target = $state.raw<Target>();
  // Can hold what was typed, so it goes as soon as it is answered.
  let question = $state.raw<
    { ask: Ask; name: string } & ({ other: string } | { review: string })
  >();
  let removing = $state.raw<NetworkRow>(),
    forgetting = $state.raw<NetworkRow>(),
    helping = $state.raw<NetworkRow>(),
    confirming = $state(false),
    confirmError = $state('');
  let picker: HTMLInputElement;
  // For which profile the file dialog was opened.
  let picking: { row?: NetworkRow; add?: boolean } = {};

  const vpns = $derived(listing?.rows.filter((r) => isVpn(r.profile.spec)));
  const tunnels = $derived(listing?.rows.filter((r) => !isVpn(r.profile.spec)));
  // One text for each kind that is used, or for both before there is one.
  const setups = $derived.by(() => {
    if (!listing) return [];
    const { openvpn, openconnect } = listing.setup;
    const uses = (kind: NetworkSpec['kind']) =>
      !vpns?.length || vpns.some((r) => r.profile.spec.kind === kind);
    return [
      ...new Set([
        uses('openvpn') && openvpn,
        uses('openconnect') && openconnect,
      ]),
    ].filter((text) => typeof text === 'string');
  });
  const off = (row: NetworkRow): VpnStatus => ({
    id: row.profile.id,
    name: row.profile.spec.name,
    stage: 'off',
    attempt: 0,
    asking: false,
  });
  const statusOf = (row: NetworkRow) =>
    vpn.status?.id === row.profile.id ? vpn.status : off(row);
  const isActive = (row: NetworkRow) => {
    if (!isVpn(row.profile.spec)) return row.running;
    const { stage } = statusOf(row);
    return stage === 'connected' || isBusy(stage);
  };
  const idOf = ({ profile }: NetworkRow): Target => ({
    id: profile.id,
    revision: profile.revision,
  });

  // ---- The list ----

  let listed = 0;
  function accept(next: NetworkListing, at: number) {
    if (at < listed) return;
    listed = at;
    listing = next;
    now = Date.now();
    acceptRows(at, next.rows);
  }
  async function call(action: string, extra: object = {}) {
    const body = JSON.stringify({ action, ...extra });
    checkSize(body);
    const next = await request<NetworkListing>('/api/network', {
      method: 'POST',
      body,
    });
    if (!Array.isArray(next?.rows))
      throw new Error('Could not load network profiles.');
    return next;
  }
  /** The reply of an action is newer than everything asked before its end. */
  async function change(action: string, extra: object) {
    const next = await call(action, extra);
    accept(next, stamp());
    pollPrompts();
    return next;
  }
  async function load(action: 'list' | 'refresh' = 'list') {
    const at = stamp();
    try {
      accept(await call(action), at);
      error = '';
      return true;
    } catch (e) {
      if (at >= listed) error = message(e);
      return false;
    }
  }
  $effect(() => {
    void refresh;
    if (!visible || !pageVisible) return;
    untrack(() => void load('refresh'));
  });
  // The status of a VPN comes by itself. What was saved with it does not.
  let lastStage = '';
  $effect(() => {
    const stage = `${vpn.status?.id} ${vpn.status?.stage}`;
    if (stage === lastStage) return;
    const known = lastStage;
    lastStage = stage;
    if (known && visible && !isBusy(vpn.status?.stage))
      untrack(() => void load());
  });
  $effect(() => {
    now = vpn.received;
  });
  // Tunnels are not part of the status.
  const moving = $derived(
    !!tunnels?.some((r) => ['starting', 'stopping'].includes(r.state)),
  );
  const running = $derived(!!tunnels?.some((r) => r.running));
  $effect(() => {
    if (!visible || !pageVisible || !running) return;
    const timer = setInterval(() => void load(), moving ? 1000 : 2000);
    return () => clearInterval(timer);
  });
  // A tunnel that is signing in can ask a question at any moment.
  $effect(() => {
    if (
      tunnels?.some((r) => r.state === 'starting' || r.state === 'reconnecting')
    )
      return holdPrompts();
  });

  // ---- Actions ----

  function fail(id: string, text?: string) {
    const { [id]: _, ...rest } = failures;
    failures = text ? { ...rest, [id]: text } : rest;
  }
  const nameOf = (id: string) =>
    listing?.rows.find((r) => r.profile.id === id)?.profile.spec.name ?? '';
  /** Whether the server wants an answer first. */
  function asks(e: unknown, ask: Ask) {
    const { status, body } = e as Failure;
    if (status !== 409 || !body) return false;
    const name = nameOf(ask.id);
    if (body.code === 'review-needed' && body.review)
      question = { ask, name, review: body.review };
    // Only `connect` can take the place of the other VPN.
    else if (body.code === 'vpn-active' && ask.action === 'connect')
      question = { ask, name, other: body.name ?? 'Another VPN' };
    else return false;
    return true;
  }
  /** Returns the error for a form, or shows it on the row. */
  async function perform(ask: Ask) {
    const { id } = ask;
    const { action, ...rest } = ask;
    fail(id);
    working = { ...working, [id]: 'on' };
    try {
      await change(action, rest);
    } catch (e) {
      if (!asks(e, ask)) {
        fail(id, message(e));
        void load();
      }
    } finally {
      const { [id]: _, ...others } = working;
      working = others;
    }
  }
  async function stop(row: NetworkRow) {
    const { id } = row.profile;
    fail(id);
    working = { ...working, [id]: 'off' };
    try {
      if (isVpn(row.profile.spec)) await change('disconnect', { id });
      else await change('stop', idOf(row));
    } catch (e) {
      fail(id, message(e));
      void load();
    } finally {
      const { [id]: _, ...others } = working;
      working = others;
    }
  }
  function toggle(row: NetworkRow, next: boolean) {
    if (!next) return void stop(row);
    void perform({
      action: isVpn(row.profile.spec) ? 'connect' : 'start',
      ...idOf(row),
    });
  }
  async function setOptions(row: NetworkRow, options: Partial<Options>) {
    const { id } = row.profile;
    fail(id);
    try {
      await change('vpnOptions', {
        id,
        reconnect: true,
        onLaunch: false,
        ...row.options,
        ...options,
      });
    } catch (e) {
      fail(id, message(e));
    }
  }
  function answer() {
    if (!question) return;
    const { ask } = question;
    const more =
      'review' in question ? { review: question.review } : { replace: true };
    question = undefined;
    void perform({ ...ask, ...more });
  }
  async function confirm(action: 'remove' | 'forgetVpnLogin', row: NetworkRow) {
    confirming = true;
    confirmError = '';
    const { id, revision } = idOf(row);
    try {
      await change(action, action === 'remove' ? { id, revision } : { id });
      fail(id);
      removing = forgetting = undefined;
    } catch (e) {
      confirmError = message(e);
      void load();
    } finally {
      confirming = false;
    }
  }

  // ---- Forms ----

  /** Edits start from what is stored now: a sign-in can save a group. */
  async function fresh(row: NetworkRow) {
    if (!(await load())) return;
    return listing?.rows.find((r) => r.profile.id === row.profile.id);
  }
  async function edit(row: NetworkRow) {
    const latest = await fresh(row);
    if (!latest || form) return;
    target = idOf(latest);
    problem = '';
    form = {
      kind: isVpn(latest.profile.spec) ? 'vpn' : 'tunnel',
      row: latest,
    };
  }
  function create(kind: 'vpn' | 'tunnel') {
    target = undefined;
    problem = '';
    form = { kind };
  }
  function close() {
    form = target = undefined;
    problem = '';
  }

  async function saveVpn(body: SaveVpn, options?: Options) {
    const before = new Set(listing?.rows.map((r) => r.profile.id));
    const newest = () =>
      body.id ??
      listing?.rows.find(
        (r) =>
          !before.has(r.profile.id) &&
          r.profile.spec.kind === body.spec.kind &&
          (!body.spec.name || r.profile.spec.name === body.spec.name),
      )?.profile.id;
    let id: string | undefined, ask: Ask | undefined, failure: unknown;
    try {
      await change('saveVpn', body);
      id = newest();
    } catch (e) {
      const text = message(e);
      const { saved } = (e as Failure).body ?? {};
      if (!saved && !text.startsWith('The VPN was saved')) return text;
      // Stored, but something after that did not work.
      await load();
      id = saved ?? newest();
      const row = listing?.rows.find((r) => r.profile.id === id);
      if (!row) {
        close();
        problem = text;
        return;
      }
      ask = { action: 'connect', ...idOf(row) };
      for (const key of ['password', 'passphrase'] as const)
        if (body[key]) ask[key] = body[key];
      ask.remember = body.remember;
      failure = e;
      if (saved && (e as Failure).status !== 409) {
        // The form stays, and must not store a second profile.
        target = idOf(row);
        return text;
      }
    }
    close();
    if (id) {
      fail(id);
      const row = listing?.rows.find((r) => r.profile.id === id);
      if (options && row) await setOptions(row, options);
      if (failure && ask && !asks(failure, ask)) fail(id, message(failure));
    }
  }
  async function saveTunnel(spec: NetworkSpec) {
    try {
      await change('save', { ...target, spec });
      if (target) fail(target.id);
      close();
    } catch (e) {
      return message(e);
    }
  }
  async function addFile(files: ImportFiles) {
    const ask: Ask = { action: 'addVpnFile', ...target!, import: files };
    const { action, ...rest } = ask;
    try {
      await change(action, rest);
      fail(ask.id);
    } catch (e) {
      if (!asks(e, ask)) return message(e);
    }
    close();
  }

  const preview = async (files: ImportFiles) => {
    const body = JSON.stringify({ action: 'importVpn', ...files });
    checkSize(body);
    return request<VpnImport>('/api/network', { method: 'POST', body });
  };
  function choose(row?: NetworkRow, add = false) {
    picking = { row, add };
    picker.click();
  }
  async function take(files: File[], { row, add }: typeof picking = {}) {
    if (!files.length || reading) return;
    problem = '';
    reading = true;
    try {
      const read = await readImport(files);
      const first = await preview(read);
      const latest = row && (await fresh(row));
      target = latest && idOf(latest);
      // In place of the form that asked for the file.
      form = { kind: 'import', first, files: read, row: latest, add };
    } catch (e) {
      // A form that is open keeps what was typed, and shows this.
      problem = message(e);
    } finally {
      reading = false;
    }
  }
  function fix(row: NetworkRow, { run }: Remedy) {
    if (run === 'edit') void edit(row);
    else if (run === 'file')
      if (row.profile.spec.kind === 'openvpn') choose(row, true);
      else void edit(row);
    else if (run === 'help') helping = row;
    else
      void perform({
        action: run === 'desktop' ? 'desktopSignIn' : 'connect',
        ...idOf(row),
      });
  }

  function menu(row: NetworkRow): MenuItem[] {
    const active = isActive(row);
    const isTunnel = !isVpn(row.profile.spec);
    const blocked = !active
      ? undefined
      : isTunnel
        ? 'Stop this tunnel first.'
        : 'Disconnect this VPN first.';
    const items: MenuItem[] = [
      { label: 'Edit', reason: blocked, run: () => void edit(row) },
    ];
    if (!isTunnel) {
      const other = vpns?.find((r) => r !== row && r.options?.onLaunch);
      const { reconnect = true, onLaunch = false } = row.options ?? {};
      // Without --enable-vpn the server refuses the options.
      const off = setupOf(listing!, row.profile.spec.kind)?.startsWith(VPN_OFF)
        ? VPN_OFF
        : undefined;
      items.push(
        {
          label:
            other && !onLaunch
              ? `Connect on launch (replaces ${other.profile.spec.name})`
              : 'Connect on launch',
          checked: onLaunch,
          reason: off,
          run: () => void setOptions(row, { onLaunch: !onLaunch }),
        },
        {
          label: 'Reconnect automatically',
          checked: reconnect,
          reason: off,
          run: () => void setOptions(row, { reconnect: !reconnect }),
        },
        {
          label: 'Forget sign-in…',
          reason:
            row.savedPassword || row.savedPassphrase || row.savedPins
              ? blocked
              : 'Nothing is saved for this VPN.',
          run: () => {
            confirmError = '';
            forgetting = row;
          },
        },
      );
      if (listing?.desktopSignIn && row.profile.spec.kind === 'openconnect')
        items.push({
          label: 'Desktop sign-in',
          reason: blocked,
          run: () => void perform({ action: 'desktopSignIn', ...idOf(row) }),
        });
    }
    items.push('separator', {
      label: 'Remove…',
      danger: true,
      reason: blocked,
      run: () => {
        confirmError = '';
        removing = row;
      },
    });
    return items;
  }

  function tunnelText(row: NetworkRow) {
    const parts = [TUNNEL_STATES[row.state] ?? row.state];
    // Without a problem the detail only describes the tunnel once more.
    if (row.detail && !row.review.startsWith(row.detail))
      parts.push(row.detail);
    if (row.traffic && row.running)
      parts.push(
        `↓ ${bytes(row.traffic.received)} ↑ ${bytes(row.traffic.sent)}`,
      );
    return parts.join(' · ');
  }
  function tunnelDot(state: string) {
    if (state === 'running') return 'on';
    if (state === 'needs-login') return 'warn';
    if (state === 'failed') return 'bad';
    return state === 'stopped' ? 'off' : 'busy';
  }
  function tunnelReason(row: NetworkRow) {
    if (row.canStart || row.running) return;
    if (row.state === 'stopped' && row.detail) return row.detail;
    return listing?.tunnelsEnabled
      ? 'Edit this tunnel and select its SSH host again.'
      : 'Tunnels are off for this server.';
  }

  // ---- Files dropped anywhere on the page ----

  const carriesFiles = (event: DragEvent) =>
    !!event.dataTransfer?.types.includes('Files');
  function over(event: DragEvent) {
    if (!carriesFiles(event)) return;
    event.preventDefault();
    dragging = !form;
  }
  function drop(event: DragEvent) {
    if (!carriesFiles(event)) return;
    event.preventDefault();
    dragging = false;
    if (!form) void take([...event.dataTransfer!.files]);
  }
  // The browser would open a file that is dropped on a dialog, or beside the
  // page, and discard what was typed.
  function keep(event: DragEvent) {
    if ((visible || form) && carriesFiles(event)) event.preventDefault();
  }
  onMount(() => {
    // The file dialog can be closed without a file.
    const cancel = () => (picking = {});
    picker.addEventListener('cancel', cancel);
    return () => picker.removeEventListener('cancel', cancel);
  });
</script>

<svelte:window ondragover={keep} ondrop={keep} />
<svelte:document
  onvisibilitychange={() =>
    (pageVisible = document.visibilityState === 'visible')}
/>
<!-- Dropping is a shortcut. The button does the same. -->
<!-- svelte-ignore a11y_no_noninteractive_element_interactions -->
<section
  class="network-view"
  aria-label="VPN and tunnels"
  ondragover={over}
  ondragleave={(event) => {
    if (!event.currentTarget.contains(event.relatedTarget as Node | null))
      dragging = false;
  }}
  ondrop={drop}
>
  <header>
    <h1>Network</h1>
    <Button icon={Plus} onclick={() => create('vpn')} disabled={!listing}>
      Add VPN
    </Button>
    <Button
      icon={FileUp}
      busy={reading}
      disabled={!listing}
      onclick={() => choose()}
    >
      Import .ovpn
    </Button>
    <Button icon={Plus} onclick={() => create('tunnel')} disabled={!listing}>
      Add tunnel
    </Button>
    <input
      bind:this={picker}
      type="file"
      hidden
      multiple
      accept=".ovpn,.conf,.crt,.cer,.pem,.key,.p12,.pfx,.crl,.txt"
      aria-label="OpenVPN file"
      onchange={() => {
        const files = [...(picker.files ?? [])];
        picker.value = '';
        void take(files, picking);
        picking = {};
      }}
    />
  </header>
  {#if error}<Banner tone="bad">{error}</Banner>{/if}
  {#if problem && !form}
    <Banner tone="bad" ondismiss={() => (problem = '')}>{problem}</Banner>
  {/if}
  {#if listing?.unreadable}
    <Banner tone="warn">
      {listing.unreadable === 1
        ? '1 profile needs a newer version of rs-termix.'
        : `${listing.unreadable} profiles need a newer version of rs-termix.`}
    </Banner>
  {/if}

  {#if !listing && !error}
    <Skeleton label="Loading VPNs and tunnels" rows={3} height={52} />
  {:else if listing}
    <section aria-labelledby="network-vpn">
      <h2 id="network-vpn">VPN</h2>
      {#each setups as text}<Banner tone="info">{text}</Banner>{/each}
      {#if vpns?.length}
        <ul>
          {#each vpns as row (row.profile.id)}
            {const status = $derived(statusOf(row))}
            {const act = $derived(working[row.profile.id])}
            {const help = $derived(remedy(row, status, listing.desktopSignIn))}
            {const missing = $derived(
              status.stage === 'off' && !!row.missing?.length,
            )}
            {const busy = $derived(isBusy(status.stage) || !!act)}
            <Row
              name={row.profile.spec.name}
              caption={vpnCaption(row.profile.spec)}
              dot={busy ? 'busy' : vpnDot(status)}
              text={missing
                ? 'The certificate or key for this VPN is not on this device.'
                : vpnText(status, now)}
              word={act && !isBusy(status.stage)
                ? act === 'on'
                  ? 'Connecting'
                  : 'Disconnecting'
                : vpnWord(status)}
              alert={status.stage === 'failed' ||
                status.stage === 'needs-sign-in'}
              notice={status.notice}
              failure={failures[row.profile.id]}
              on={status.stage === 'connected'}
              {busy}
              reason={setupOf(listing, row.profile.spec.kind) ?? undefined}
              menu={() => menu(row)}
              ontoggle={(next) => toggle(row, next)}
            >
              {#snippet actions()}
                {#if help && !busy}
                  <Button size="sm" onclick={() => fix(row, help)}>
                    {help.label}
                  </Button>
                {/if}
              {/snippet}
            </Row>
          {/each}
        </ul>
      {:else}
        <EmptyState icon={Shield} title="No VPNs yet." compact>
          Add the server your provider gave you, or drop an .ovpn file here.
        </EmptyState>
      {/if}
    </section>
    <section aria-labelledby="network-tunnels">
      <h2 id="network-tunnels">Tunnels</h2>
      {#if tunnels?.length}
        <ul>
          {#each tunnels as row (row.profile.id)}
            {const act = $derived(working[row.profile.id])}
            {const bad = $derived(
              ['failed', 'needs-login'].includes(row.state),
            )}
            {const reason = $derived(tunnelReason(row))}
            {const start = $derived(
              reason ? undefined : () => toggle(row, true),
            )}
            <Row
              name={row.profile.spec.name}
              caption={tunnelRoute(row.profile.spec, hosts)}
              dot={act ? 'busy' : tunnelDot(row.state)}
              text={tunnelText(row)}
              word={act && !row.running
                ? 'Connecting'
                : bad
                  ? ''
                  : (TUNNEL_STATES[row.state] ?? row.state).replace(/…$/, '')}
              alert={bad}
              notice={row.running && row.state === 'running'
                ? row.traffic?.lastError
                : undefined}
              failure={failures[row.profile.id]}
              on={row.state === 'running'}
              busy={!!act || (row.running && row.state !== 'running')}
              {reason}
              menu={() => menu(row)}
              ontoggle={(next) => toggle(row, next)}
            >
              {#snippet actions()}
                <SshActions
                  code={row.state === 'needs-login' ? 'auth-needed' : row.code}
                  hostKey={row.hostKey}
                  disabled={!!act}
                  onsignin={start}
                  onretry={start}
                />
              {/snippet}
            </Row>
          {/each}
        </ul>
      {:else}
        <EmptyState icon={Cable} title="No tunnels yet." compact>
          A tunnel forwards a port through one of your SSH hosts.
        </EmptyState>
      {/if}
    </section>
    <p class="footnote">
      Connections stay on when you close this page. They end when rs-termix
      stops.
    </p>
  {/if}
  {#if dragging}<div class="drop" aria-hidden="true">Drop to import</div>{/if}
</section>

{#if listing && form}
  {#if form.kind === 'vpn'}
    {const row = $derived(form.row)}
    <VpnForm
      {listing}
      {row}
      {target}
      {problem}
      onsave={saveVpn}
      onimport={() => choose(row)}
      onclose={close}
    />
  {:else if form.kind === 'tunnel'}
    <TunnelForm
      {listing}
      {hosts}
      row={form.row}
      onsave={saveTunnel}
      onclose={close}
    />
  {:else}
    <ImportReview
      {listing}
      first={form.first}
      files={form.files}
      row={form.row}
      {target}
      add={form.add}
      onread={preview}
      onsave={saveVpn}
      onadd={addFile}
      onclose={close}
    />
  {/if}
{/if}

{#if question}
  {#if 'other' in question}
    <ConfirmDialog
      open
      tone="default"
      title={`Switch to ${question.name}?`}
      body={`${question.other} is active, and only one VPN can be on at a time. It is disconnected first.`}
      verb={`Switch to ${question.name}`}
      onconfirm={answer}
      oncancel={() => (question = undefined)}
    />
  {:else}
    <Dialog
      open
      size="md"
      title={`Review ${question.name}`}
      onclose={() => (question = undefined)}
    >
      <p class="review-lead">
        Check this once. You are asked again only if it changes.
      </p>
      <pre class="review-text">{question.review}</pre>
      {#snippet footer()}
        <Button onclick={() => (question = undefined)}>Cancel</Button>
        <Button variant="primary" onclick={answer}>
          {question?.ask.action === 'start'
            ? 'Start tunnel'
            : question?.ask.action === 'addVpnFile'
              ? 'Add files'
              : 'Connect'}
        </Button>
      {/snippet}
    </Dialog>
  {/if}
{/if}
{#if removing}
  {const row = $derived(removing)}
  <ConfirmDialog
    open
    title={`Remove ${row.profile.spec.name}?`}
    body={isVpn(row.profile.spec)
      ? 'Its saved sign-in and certificates are deleted from this device too. This cannot be undone.'
      : 'The tunnel is deleted. Its SSH host stays. This cannot be undone.'}
    verb="Remove"
    busy={confirming}
    error={confirmError || undefined}
    onconfirm={() => confirm('remove', row)}
    oncancel={() => (removing = undefined)}
  />
{/if}
{#if forgetting}
  {const row = $derived(forgetting)}
  <ConfirmDialog
    open
    title={`Forget the sign-in of ${row.profile.spec.name}?`}
    body="The saved password, passphrase and trusted server certificates are deleted from this device. The VPN stays in the list."
    verb="Forget sign-in"
    busy={confirming}
    error={confirmError || undefined}
    onconfirm={() => confirm('forgetVpnLogin', row)}
    oncancel={() => (forgetting = undefined)}
  />
{/if}
{#if helping && listing}
  <Dialog
    open
    size="md"
    title="Setup help"
    onclose={() => (helping = undefined)}
  >
    {#each helpFor(helping, statusOf(helping), listing) as text}
      <p class="review-lead">{text}</p>
    {/each}
    {#snippet footer()}
      <Button onclick={() => (helping = undefined)}>Close</Button>
      <Button
        variant="primary"
        onclick={() => {
          helping = undefined;
          void load('refresh');
        }}
      >
        Check again
      </Button>
    {/snippet}
  </Dialog>
{/if}

<style>
  .network-view {
    container: network / inline-size;
    position: relative;
    display: flex;
    flex-direction: column;
    gap: var(--s-5);
    box-sizing: border-box;
    height: 100%;
    min-width: 0;
    padding: var(--inset);
    overflow: auto;
    font: var(--fw-body) var(--fs-body) / var(--lh-body) var(--font-prose);
  }
  .network-view > :global(*) {
    flex: none;
    width: 100%;
    max-width: 60rem;
    margin-inline: auto;
  }
  header {
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    gap: var(--s-4);
  }
  h1 {
    flex: 1 1 8rem;
    margin: 0;
    font: var(--fw-title) var(--fs-title) / var(--lh-title) var(--font-mono);
  }
  section > section {
    display: flex;
    flex-direction: column;
    gap: var(--s-4);
    min-width: 0;
  }
  h2 {
    margin: 0;
    font: var(--fw-strong) var(--fs-strong) / var(--lh-strong) var(--font-mono);
  }
  ul {
    margin: 0;
    padding: 0;
    border: var(--border-width) solid var(--c-line);
    border-radius: var(--r-2);
    background: var(--c-panel);
    list-style: none;
  }
  .footnote {
    color: var(--c-text-2);
    font-size: var(--fs-caption);
  }
  .network-view > .drop {
    position: absolute;
    inset: var(--s-4);
    z-index: var(--z-sticky);
    display: grid;
    place-items: center;
    width: auto;
    max-width: none;
    border: 2px dashed var(--c-accent);
    border-radius: var(--r-3);
    background: var(--c-scrim);
    pointer-events: none;
  }
  .review-lead {
    margin: 0 0 var(--s-4);
  }
  .review-text {
    max-height: 40vh;
    margin: 0;
    padding: var(--s-5);
    border: var(--border-width) solid var(--c-line);
    border-radius: var(--r-2);
    background: var(--c-bg);
    font: var(--fw-body) var(--fs-body) / var(--lh-body) var(--font-mono);
    white-space: pre-wrap;
    overflow: auto;
    overflow-wrap: anywhere;
  }
  @container network (max-width: 30rem) {
    h1 {
      flex-basis: 100%;
    }
  }
</style>
