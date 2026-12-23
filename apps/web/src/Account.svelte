<script lang="ts">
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
  function invalidate() {
    review = '';
  }
  async function preview() {
    review = '';
    const secret = passphrase;
    passphrase = '';
    await send({
      action: 'preview',
      repo: repo.trim() || status?.repo || `${status?.login}/rs-termix-config`,
      passphrase: secret,
    });
    review = status?.ticket || '';
  }
</script>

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
        {#if !status?.configured}<label>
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
        <button
          class="primary"
          disabled={blocked || (!status?.configured && !clientId.trim())}
          onclick={() =>
            send({
              action: 'login',
              ...(clientId.trim() ? { clientId: clientId.trim() } : {}),
            })}
        >
          Sign in with GitHub
        </button>
        {#if status?.code}<div class="device-code">
            <p>
              Enter this code at <a
                href="https://github.com/login/device"
                target="_blank"
                rel="noreferrer"
              >
                github.com/login/device
              </a>
            </p>
            <strong>{status.code}</strong><button
              class="secondary"
              onclick={() => navigator.clipboard.writeText(status?.code || '')}
            >
              Copy code
            </button>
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
          <p>
            Use an existing, dedicated private repository. On another device,
            sign in and use the same repository and passphrase. <a
              href="https://github.com/new"
              target="_blank"
              rel="noreferrer"
            >
              Create a private configuration repository
            </a>.
          </p>
          <form
            onsubmit={(e) => {
              e.preventDefault();
              void preview();
            }}
          >
            <label>
              Configuration repository<input
                bind:value={repo}
                disabled={blocked}
                oninput={invalidate}
                placeholder={status.repo || `${status.login}/rs-termix-config`}
                autocomplete="off"
                maxlength="200"
              />
            </label>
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
              text, remote bookmarks, tunnels and VPN definitions. Review
              embedded secrets. The local SQLite database remains decrypted.
              Deletions propagate. Sync excludes temporary credentials and never
              runs scripts, tunnels or VPNs.
            </p>
            <button
              class="primary"
              disabled={blocked || passphrase.length < 12}
            >
              Preview encrypted sync
            </button>
          </form>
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
    max-width: 920px;
    margin: 0 auto;
    width: 100%;
    box-sizing: border-box;
  }
  .flow-card {
    display: flex;
    flex-direction: column;
    gap: 14px;
    min-width: 0;
  }
  form,
  label {
    display: flex;
    flex-direction: column;
    gap: 8px;
  }
  form {
    gap: 16px;
  }
  input {
    width: 100%;
    box-sizing: border-box;
    min-width: 0;
  }
  p {
    margin: 0;
    line-height: 1.6;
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
    padding: 16px;
    border: 1px solid var(--border, #35394a);
    border-radius: 10px;
    display: grid;
    gap: 14px;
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
  button {
    white-space: normal;
    overflow-wrap: anywhere;
  }
  summary {
    cursor: pointer;
    padding: 10px 0;
  }
</style>
