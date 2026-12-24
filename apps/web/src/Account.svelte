<script lang="ts">
  import { onDestroy } from 'svelte';
  import type { AccountRequest, AccountStatus } from './account';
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
      <h2>
        {status?.login ? `Signed in as ${status.login}` : 'Connect GitHub'}
      </h2>
      {#if error}<p class="error" role="alert">{error}</p>{/if}
      {#if pending || status?.busy}<p role="status">Working…</p>{/if}
      {#if status?.detail && !review}<p class="account-detail" role="status">
          {status.detail}
        </p>{/if}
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
            onclick={() => send({ action: 'sync' })}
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
