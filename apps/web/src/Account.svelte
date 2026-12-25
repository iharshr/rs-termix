<script lang="ts">
  import { onDestroy, tick } from 'svelte';
  import { fetchDiagnostics } from './account';
  import type { AccountRequest, AccountStatus, HeldChange } from './account';
  let {
    enabled,
    status,
    pending,
    error,
    send,
  }: {
    enabled: boolean;
    status: AccountStatus | null;
    pending: boolean;
    error: string;
    send: (request: AccountRequest) => Promise<void>;
  } = $props();
  let clientId = $state(''),
    pat = $state(''),
    repo = $state(''),
    passphrase = $state(''),
    remember = $state(false),
    review = $state('');
  const blocked = $derived(pending || !!status?.busy);
  const needsSetup = $derived(!!status?.needsSetup && !status.oauth);
  let method = $state<'restricted' | 'oauth'>('restricted');
  const useOAuth = $derived(!!status?.managed && method === 'oauth');
  let copyFailed = $state(false);
  let waitingForInstall = $state(false);
  let popupBlocked = $state(false);
  let alive = true;
  onDestroy(() => {
    alive = false;
  });

  const held = $derived(status?.held ?? []);
  // How the engine's answer to an outdated decision begins.
  const STALE_PREFIX = 'That change is different now';
  // The section below explains holds and outdated decisions in its own words.
  const detail = $derived.by(() => {
    const text = status?.detail ?? '';
    if (text.startsWith(STALE_PREFIX)) return '';
    return held.length
      ? text.split(/ \d+ change\(s\) from another device/)[0]
      : text;
  });
  type Choice = 'keep-mine' | 'accept-theirs';
  let confirming = $state<{ review: string; action: Choice } | null>(null);
  let stale = $state(false);
  let heldSection = $state<HTMLElement>();
  let cardHeading = $state<HTMLElement>();

  const count = (n: number, noun: string) =>
    `${n} ${noun}${n === 1 ? '' : 's'}`;
  const list = (items: string[]) =>
    items.length > 1
      ? `${items.slice(0, -1).join(', ')} and ${items.at(-1)}`
      : (items[0] ?? '');
  const saved = (scripts: number, folders: number) => [
    ...(scripts ? [count(scripts, 'saved script')] : []),
    ...(folders ? [count(folders, 'saved folder')] : []),
  ];
  function theirChange(change: HeldChange) {
    const to = change.remote;
    return change.deleted || !to
      ? 'Another device deleted this host.'
      : `Another device changed where this host connects, to ${to.username}@${to.address} port ${to.port}.`;
  }
  // The attached key survives when the destination stays the same.
  const moved = ({ local, remote }: HeldChange) =>
    !local ||
    !remote ||
    local.address !== remote.address ||
    local.port !== remote.port ||
    local.username !== remote.username;
  // What accepting removes from this device.
  function losses(change: HeldChange) {
    if (!change.local) return [];
    return [
      ...(change.deleted ? ['this host'] : []),
      ...(change.key && moved(change) ? ['its private key'] : []),
      ...saved(change.scripts, change.folders),
    ];
  }
  // What keeping this device's version removes from the other devices.
  const keepLosses = (change: HeldChange) => [
    ...(change.local ? [] : ['this host']),
    ...saved(change.remoteScripts, change.remoteFolders),
  ];
  const replaced = (change: HeldChange) =>
    `this host's details${change.edited ? ', including your edits,' : ''}`;
  function acceptSummary(change: HeldChange) {
    const lost = losses(change);
    if (!change.local) return 'Accepting adds this host back on this device.';
    if (!change.remote)
      return `Accepting removes ${list(lost)} from this device.`;
    const also = lost.length ? ` and removes ${list(lost)} from` : ' on';
    return `Accepting replaces ${replaced(change)}${also} this device.`;
  }
  function acceptQuestion(change: HeldChange) {
    const lost = losses(change);
    if (!change.local) return 'Add this host back on this device?';
    if (!change.remote) return `Remove ${list(lost)} from this device?`;
    const also = lost.length ? ` and remove ${list(lost)} from` : ' on';
    return `Replace ${replaced(change)}${also} this device?`;
  }
  const keeping = $derived(confirming?.action === 'keep-mine');
  // Only adding a deleted host back removes and replaces nothing.
  const destroys = (change: HeldChange) => keeping || !!change.local;
  async function ask(review: string, action: Choice) {
    confirming = { review, action };
    await tick();
    heldSection?.querySelector<HTMLElement>('[data-cancel]')?.focus();
  }
  async function cancel() {
    if (!confirming) return;
    const { review, action } = confirming;
    confirming = null;
    await tick();
    heldSection
      ?.querySelector<HTMLElement>(`[data-${action}="${review}"]`)
      ?.focus();
  }
  async function decide(action: Choice, hold: string) {
    confirming = null;
    invalidate();
    await send({ action, hold });
    // Nothing was written. Reload the list the engine has just refreshed.
    if (error.startsWith(STALE_PREFIX)) {
      stale = true;
      await send({ action: 'status' });
    }
    // The control that had focus is gone.
    await tick();
    (heldSection?.isConnected ? heldSection : cardHeading)?.focus();
  }
  function showHeld() {
    heldSection?.scrollIntoView({ block: 'nearest' });
    heldSection?.focus({ preventScroll: true });
  }

  let diagnostics = $state<'idle' | 'loading' | 'saved' | 'failed'>('idle');
  async function downloadDiagnostics() {
    diagnostics = 'loading';
    try {
      const url = URL.createObjectURL(await fetchDiagnostics());
      const link = document.createElement('a');
      link.href = url;
      link.download = 'rs-termix-diagnostics.txt';
      link.click();
      window.setTimeout(() => URL.revokeObjectURL(url), 1000);
      diagnostics = 'saved';
    } catch {
      diagnostics = 'failed';
    }
  }

  // The tab must be created during the click. Never pass the runtime URL,
  // verification code or a return token to GitHub in the navigation.
  async function signIn() {
    const popup = window.open('about:blank', '_blank');
    popupBlocked = !popup;
    copyFailed = false;
    if (popup) {
      popup.opener = null;
      popup.document.title = 'Connecting to GitHub';
      popup.document.body.textContent = 'Getting a device code from GitHub…';
    }
    await send({
      action: useOAuth ? 'login-oauth' : 'login',
      ...(!status?.configured && clientId.trim()
        ? { clientId: clientId.trim() }
        : {}),
    });
    if (!popup || popup.closed) return;
    try {
      if (popup.location.href !== 'about:blank') return;
      if (!alive || !status?.code) {
        popup.close();
        return;
      }
      await copyCode(popup);
      if (popup.closed || popup.location.href !== 'about:blank') return;
      const link = popup.document.createElement('a');
      link.href = 'https://github.com/login/device';
      link.rel = 'noreferrer';
      link.textContent = 'Open GitHub';
      popup.document.body.replaceChildren(link);
      link.click();
    } catch {
      popupBlocked = true;
    }
  }
  // Look for a completed installation after a tab switch and for three
  // minutes after a denied creation. These checks can never create a repo.
  $effect(() => {
    if (!needsSetup) return;
    let left = 18;
    const timer = window.setInterval(() => {
      if (!blocked) void send({ action: 'check-install' });
      if (--left <= 0) window.clearInterval(timer);
    }, 10000);
    return () => window.clearInterval(timer);
  });
  function checkInstallation() {
    if (waitingForInstall && needsSetup && !blocked) {
      waitingForInstall = false;
      void send({ action: 'check-install' });
    }
  }
  async function copyCode(target: Window = window) {
    if (!status?.code) return;
    try {
      await target.navigator.clipboard.writeText(status.code);
      copyFailed = false;
    } catch {
      copyFailed = true;
    }
  }
  function invalidate() {
    review = '';
    stale = false;
  }
  async function preview() {
    review = '';
    const secret = passphrase;
    passphrase = '';
    await send({
      action: 'preview',
      repo: status?.oauth
        ? status.repo
        : repo.trim() || status?.repo || `${status?.login}/rs-termix-config`,
      passphrase: secret,
    });
    review = status?.ticket || '';
  }
</script>

<svelte:window onfocus={checkInstallation} />
<section class="account-panel flow-panel">
  <div class="flow-heading">
    <div>
      <h1>GitHub account & sync</h1>
      <p>Bring your workspace to your other devices.</p>
    </div>
  </div>
  {#if !enabled}<div class="flow-card">
      <h2>Sync is off</h2>
      <p>
        Start the runtime with <code>rs-termix serve --enable-sync</code> to connect
        your account.
      </p>
    </div>
  {:else}
    <div class="flow-card">
      <div class="card-heading">
        <h2 tabindex="-1" bind:this={cardHeading}>
          {status?.login ? `Signed in as ${status.login}` : 'Connect GitHub'}
        </h2>
        {#if held.length}<button class="held-badge" onclick={showHeld}>
            {count(held.length, 'change')} waiting
          </button>{/if}
      </div>
      {#if error}<p class="error" role="alert">{error}</p>{/if}
      {#if pending || status?.busy}<p role="status">Working…</p>{/if}
      {#if detail && !review}<p class="account-detail" role="status">
          {detail}
        </p>{/if}
      {#if stale}<p class="warning" role="status">
          {held.length
            ? 'That change was updated in the meantime, so nothing was applied. Review the current list before deciding.'
            : 'That change is no longer waiting. Nothing was applied.'}
        </p>{/if}
      {#if held.length}<section
          class="held"
          aria-labelledby="held-heading"
          tabindex="-1"
          bind:this={heldSection}
        >
          <h3 id="held-heading">Changes waiting for your decision</h3>
          <p>
            This device keeps its version until you decide. Everything else
            syncs.
          </p>
          <ul>
            {#each held as change (change.review)}
              <li aria-label={change.label}>
                <strong>{change.label}</strong>
                <p>
                  {theirChange(change)}
                  {#if !change.local}You deleted it on this device.{/if}
                </p>
                {#if change.local}<p>
                    This device connects to {change.local.username}@{change
                      .local.address} port {change.local.port}{change.edited
                      ? ' (edited here)'
                      : ''}.
                  </p>{/if}
                <p>{acceptSummary(change)}</p>
                {#if keepLosses(change).length}<p>
                    Keeping yours removes {list(keepLosses(change))} from your other
                    devices.
                  </p>{/if}
                {#if confirming?.review === change.review}
                  <div
                    class="held-actions"
                    role="group"
                    aria-label={`Confirm ${keeping ? 'keeping your version of' : 'accepting the change to'} ${change.label}`}
                  >
                    <span>
                      {keeping
                        ? `Remove ${list(keepLosses(change))} from your other devices?`
                        : acceptQuestion(change)}
                    </span>
                    <button
                      onkeydown={(e) => {
                        if (e.key === 'Escape') void cancel();
                      }}
                      class={destroys(change) ? 'danger' : 'primary'}
                      disabled={blocked}
                      onclick={() =>
                        void decide(
                          keeping ? 'keep-mine' : 'accept-theirs',
                          change.review,
                        )}
                    >
                      {keeping
                        ? 'Remove and keep mine'
                        : losses(change).length
                          ? 'Remove and accept'
                          : 'Apply change'}
                    </button>
                    <button
                      class="secondary"
                      onkeydown={(e) => {
                        if (e.key === 'Escape') void cancel();
                      }}
                      data-cancel
                      onclick={() => void cancel()}
                    >
                      Cancel
                    </button>
                  </div>
                {:else}
                  <div class="held-actions">
                    <button
                      class="secondary"
                      data-keep-mine={change.review}
                      disabled={blocked}
                      onclick={() =>
                        void (keepLosses(change).length
                          ? ask(change.review, 'keep-mine')
                          : decide('keep-mine', change.review))}
                    >
                      Keep mine
                    </button>
                    <button
                      class="secondary destructive"
                      data-accept-theirs={change.review}
                      disabled={blocked}
                      onclick={() => void ask(change.review, 'accept-theirs')}
                    >
                      Accept theirs
                    </button>
                  </div>
                {/if}
              </li>
            {/each}
          </ul>
        </section>{/if}
      {#if !status?.login}
        {#if status?.managed && !status.code}
          <div
            class="login-methods"
            role="group"
            aria-label="GitHub sign-in method"
          >
            <button
              class="secondary"
              aria-pressed={method === 'restricted'}
              disabled={blocked}
              onclick={() => (method = 'restricted')}
            >
              Restricted · GitHub App
            </button>
            <button
              class="secondary"
              aria-pressed={method === 'oauth'}
              disabled={blocked}
              onclick={() => (method = 'oauth')}
            >
              Automatic setup · OAuth
            </button>
          </div>
          {#if useOAuth}
            <p>
              <strong>rs-termix Automatic Sync</strong> creates or reuses your
              private <strong>rs-termix-config</strong> repository. No CLI or GitHub
              App installation is needed.
            </p>
            <p class="warning">
              GitHub’s OAuth <code>repo</code> scope grants read and write access
              to all accessible public and private repositories. rs-termix uses it
              for this sync repository only.
            </p>
          {:else}
            <p>
              Install <strong>rs-termix-sync</strong> on your private
              <strong>rs-termix-config</strong> repository only. GitHub grants Administration
              and Contents access there. First-time setup may require creating the
              repository.
            </p>
          {/if}
          <p>
            Your workspace stays on this device until you approve a preview.
          </p>
        {:else if status && !status.configured}<label>
            GitHub App client ID<input
              bind:value={clientId}
              autocomplete="off"
            />
          </label>
          <p>
            Create or configure a <a
              href="https://github.com/settings/apps"
              target="_blank"
              rel="noreferrer"
            >
              GitHub App
            </a> with Device flow enabled and Contents read/write permission for your
            selected private configuration repository.
          </p>{/if}
        {#if !status?.code}
          <p>
            Sign in copies a one-time code and opens GitHub. Paste the code and
            authorize this device.
          </p>
          <button
            class="primary"
            disabled={blocked ||
              !status ||
              (!status.configured && !clientId.trim())}
            onclick={signIn}
          >
            {useOAuth ? 'Sign in with GitHub OAuth' : 'Sign in with GitHub'}
          </button>{/if}
        {#if status?.code}<div class="device-code">
            {#if status.oauth}<p class="warning">
                Authorize rs-termix Automatic Sync only if you accept access to
                all your accessible public and private repositories.
              </p>{/if}
            <p>
              Enter this code at <a
                href="https://github.com/login/device"
                target="_blank"
                rel="noreferrer"
              >
                github.com/login/device
              </a>
            </p>
            <strong>{status.code}</strong>
            <a
              class="primary"
              href="https://github.com/login/device"
              target="_blank"
              rel="noreferrer"
              onclick={() => void copyCode()}
            >
              Copy code & open GitHub
            </a>
            {#if popupBlocked}<p role="alert">
                GitHub did not open. Use the link above.
              </p>{/if}
            {#if copyFailed}<p role="alert">
                Copy the code above manually and enter it on GitHub.
              </p>{/if}
          </div>{/if}
        <details>
          <summary>Use a fine-grained access token</summary>
          <p>
            Grant Contents read/write access only to your dedicated private
            configuration repository.
          </p>
          <form
            onsubmit={(e) => {
              e.preventDefault();
              const token = pat;
              pat = '';
              invalidate();
              void send({ action: 'token', token });
            }}
          >
            <label>
              GitHub access token<input
                type="password"
                bind:value={pat}
                autocomplete="off"
              />
            </label><button class="secondary" disabled={blocked || !pat.trim()}>
              Connect with token
            </button>
          </form>
        </details>
      {:else}
        <p>
          {status.automatic
            ? 'Automatic encrypted sync is on.'
            : 'Automatic sync is paused.'}
          {status.remembered
            ? 'This device can restore sync using the system credential store.'
            : ''}
        </p>
        {#if status.oauth}<p>
            OAuth sync repository · <strong>{status.repo}</strong>
            <br />Signing out clears this device. To revoke access for all
            devices, review
            <a
              href="https://github.com/settings/applications"
              target="_blank"
              rel="noreferrer"
            >
              Authorized OAuth Apps on GitHub
            </a>.
          </p>{/if}
        <p>
          Last sync · {status.lastSync
            ? new Date(status.lastSync * 1000).toLocaleString()
            : 'Never'}
        </p>
        {#if status.automatic}<button
            class="primary"
            disabled={blocked}
            onclick={() => {
              invalidate();
              void send({ action: 'sync' });
            }}
          >
            Sync now
          </button><button
            class="secondary"
            disabled={blocked}
            onclick={() => {
              invalidate();
              void send({ action: 'pause' });
            }}
          >
            Pause sync
          </button>
        {:else}
          {#if status.needsSetup && status.oauth}
            <button
              class="primary"
              disabled={blocked}
              onclick={() => void send({ action: 'setup' })}
            >
              Retry OAuth setup
            </button>
          {:else if status.needsSetup}
            <div class="account-review">
              <h3>Finish repository setup</h3>
              <p>
                If missing, create <strong>
                  {status.login}/rs-termix-config
                </strong> as private with a README. Install rs-termix-sync on just
                that repository. Access is checked automatically when you return.
              </p>
              <a
                href="https://github.com/new?name=rs-termix-config&visibility=private&readme=1"
                target="_blank"
                rel="noreferrer"
              >
                Create private repository on GitHub
              </a>
              <a
                href="https://github.com/apps/rs-termix-sync/installations/new"
                onclick={() => {
                  waitingForInstall = true;
                }}
                target="_blank"
                rel="noreferrer"
              >
                Install or configure rs-termix-sync
              </a>
              <button
                class="primary"
                disabled={blocked}
                onclick={() => {
                  invalidate();
                  repo = '';
                  void send({ action: 'setup' });
                }}
              >
                Retry private repository setup
              </button>
              {#if status.cliAvailable}
                <button
                  class="secondary"
                  disabled={blocked}
                  onclick={() => {
                    invalidate();
                    repo = '';
                    void send({ action: 'setup', useCli: true });
                  }}
                >
                  Optional · Create with my matching GitHub CLI login
                </button>
              {/if}
            </div>
          {:else if status.managed && status.repo}
            <p>
              Use the same passphrase on every device. Save it in your password
              manager. GitHub cannot recover it.
            </p>
          {:else}<p>
              Use an existing, dedicated private repository. On another device,
              sign in and use the same repository and passphrase. <a
                href="https://github.com/new?visibility=private&readme=1"
                target="_blank"
                rel="noreferrer"
              >
                Create a private configuration repository
              </a>.
            </p>{/if}
          {#if !status.oauth || !status.needsSetup}
            <form
              onsubmit={(e) => {
                e.preventDefault();
                void preview();
              }}
            >
              {#if !status.oauth}<label>
                  Configuration repository<input
                    bind:value={repo}
                    disabled={blocked}
                    oninput={invalidate}
                    placeholder={status.repo ||
                      `${status.login}/rs-termix-config`}
                    autocomplete="off"
                    maxlength="200"
                  />
                </label>{/if}
              <label>
                Sync passphrase<input
                  type="password"
                  bind:value={passphrase}
                  disabled={blocked}
                  oninput={invalidate}
                  minlength="12"
                  maxlength="4096"
                  autocomplete="off"
                  required
                />
              </label>
              <p class="warning">
                Sync includes settings, SSH profiles, saved scripts with literal
                text, remote bookmarks, tunnels, VPN definitions and named
                workspace layouts. Review embedded secrets. The local SQLite
                database remains decrypted. Deletions propagate. Sync excludes
                temporary credentials and never runs scripts, tunnels or VPNs.
                Startup restore preferences and the last workspace stay on this
                browser.
              </p>
              <button
                class="primary"
                disabled={blocked || passphrase.length < 12}
              >
                Preview encrypted sync
              </button>
            </form>
          {/if}
          {#if review && review === status.ticket}<div class="account-review">
              <h3>Review before enabling</h3>
              <p class="account-detail">{status.detail}</p>
              <label class="remember">
                <input type="checkbox" bind:checked={remember} /> Remember on this
                device using the OS credential store (optional)
              </label>
              <p>
                Windows and macOS use the system credential store. Linux uses
                secret-tool.
              </p>
              <button
                class="primary"
                disabled={blocked}
                onclick={() => {
                  const ticket = review;
                  invalidate();
                  void send({ action: 'enable', ticket, remember });
                }}
              >
                Apply reviewed changes & enable automatic sync
              </button>
            </div>{/if}
        {/if}
      {/if}
      <div class="account-actions">
        <button
          class="secondary"
          disabled={pending}
          onclick={() => {
            invalidate();
            void send({ action: 'status' });
          }}
        >
          Refresh status
        </button>{#if status?.login || status?.code || status?.remembered}<button
            class="secondary"
            disabled={pending}
            onclick={() => {
              invalidate();
              pat = '';
              passphrase = '';
              copyFailed = false;
              waitingForInstall = false;
              method = 'restricted';
              repo = '';
              remember = false;
              void send({ action: 'logout' });
            }}
          >
            {status?.login || status?.remembered
              ? 'Sign out & forget device'
              : 'Cancel sign-in'}
          </button>{/if}
      </div>
    </div>
  {/if}
  <div class="flow-card diagnostics">
    <h2>Diagnostics</h2>
    <p id="diagnostics-note">
      A text report for troubleshooting. Known secrets are removed and nothing
      is sent. It can still include local paths, your account name and host
      details, so read it before sharing.
    </p>
    <button
      class="secondary"
      aria-describedby="diagnostics-note"
      disabled={diagnostics === 'loading'}
      onclick={() => void downloadDiagnostics()}
    >
      {diagnostics === 'loading' ? 'Preparing…' : 'Download diagnostics'}
    </button>
    {#if diagnostics === 'saved'}<p role="status">
        Diagnostics saved to your downloads.
      </p>{:else if diagnostics === 'failed'}<p class="error" role="alert">
        Could not get diagnostics. Check that rs-termix is running, then try
        again.
      </p>{/if}
  </div>
</section>

<style>
  .account-panel {
    width: 100%;
    box-sizing: border-box;
    padding: 16px;
    font-size: 12px;
    max-width: 1080px;
    margin: 0;
  }
  .flow-card {
    display: flex;
    flex-direction: column;
    gap: 10px;
    min-width: 0;
  }
  form,
  label {
    display: flex;
    flex-direction: column;
    gap: 8px;
  }
  form {
    gap: 10px;
    max-width: 680px;
  }
  input {
    width: 100%;
    box-sizing: border-box;
    min-width: 0;
  }
  p {
    margin: 0;
    line-height: 1.55;
    overflow-wrap: anywhere;
  }
  a {
    color: var(--accent, #a2bfff);
  }
  .account-detail {
    white-space: pre-wrap;
  }
  .device-code,
  .account-review {
    padding: 12px;
    border: 1px solid var(--border, #35394a);
    border-radius: 5px;
    display: grid;
    gap: 10px;
  }
  .device-code strong {
    font-size: 24px;
    letter-spacing: 0.12em;
  }
  .remember {
    flex-direction: row;
    align-items: start;
  }
  .remember input {
    width: auto;
  }
  .account-actions {
    display: flex;
    flex-wrap: wrap;
    gap: 10px;
  }
  .login-methods {
    display: grid;
    grid-template-columns: repeat(auto-fit, minmax(min(210px, 100%), 1fr));
    gap: 8px;
  }
  .login-methods [aria-pressed='true'] {
    color: var(--accent, #ff9633);
    border-color: currentColor;
    background: color-mix(in srgb, currentColor 9%, transparent);
  }
  button {
    white-space: normal;
    overflow-wrap: anywhere;
  }
  summary {
    cursor: pointer;
    padding: 10px 0;
  }
  h1 {
    font-size: 18px;
    margin: 0 0 4px;
  }
  h2 {
    font-size: 15px;
    margin: 0;
  }
  h3 {
    font-size: 13px;
    margin: 0;
  }
  .card-heading,
  .held-actions {
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    gap: 10px;
  }
  .held-badge {
    padding: 2px 9px;
    font-size: 11px;
    border-radius: 999px;
    border: 1px solid var(--accent);
    background: color-mix(in srgb, var(--accent) 14%, transparent);
    color: var(--accent);
    cursor: pointer;
  }
  .held {
    padding: 12px;
    border: 1px solid var(--accent);
    border-radius: 5px;
    background: var(--panel);
    display: grid;
    gap: 10px;
  }
  .held ul {
    list-style: none;
    margin: 0;
    padding: 0;
    display: grid;
    gap: 10px;
  }
  .held li {
    display: grid;
    gap: 6px;
    padding-top: 10px;
    border-top: 1px solid var(--border, #35394a);
    overflow-wrap: anywhere;
  }
  .destructive {
    color: #efb1a1;
    border-color: #b63e30;
  }
  .diagnostics {
    margin-top: 20px;
    align-items: flex-start;
  }
  .account-panel > .flow-heading {
    margin-bottom: 12px;
  }
  form > button {
    align-self: start;
  }
  .account-review {
    border-color: var(--accent);
    background: var(--panel);
  }
  @media (max-width: 600px) {
    .account-panel {
      padding: 12px;
    }
    .account-actions button {
      flex: 1 1 130px;
    }
    .login-methods {
      grid-template-columns: 1fr;
    }
  }
</style>
