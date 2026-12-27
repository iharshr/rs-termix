<script lang="ts">
  import { onDestroy, tick } from 'svelte';
  import { TriangleAlert } from '@lucide/svelte';
  import {
    Banner,
    Button,
    Checkbox,
    ConfirmDialog,
    Field,
    TextInput,
  } from './lib';
  import { fetchDiagnostics } from './account';
  import AccessCard from './shell/AccessCard.svelte';
  import type { AccountRequest, AccountStatus, HeldChange } from './account';
  let {
    enabled,
    status,
    pending,
    error,
    failures,
    send,
  }: {
    enabled: boolean;
    status: AccountStatus | null;
    pending: boolean;
    error: string;
    failures: number;
    send: (
      request: AccountRequest,
      automatic?: boolean,
    ) => Promise<string | void>;
  } = $props();
  let clientId = $state(''),
    pat = $state(''),
    repo = $state(''),
    passphrase = $state(''),
    remember = $state(false),
    review = $state('');
  // The user's own request, from the click to the answer. The status polls of
  // the shell do not count, so buttons neither flicker nor lose focus.
  let acting = $state(false);
  // Why it failed, until the next action of the user.
  let failure = $state('');
  // The last failure of the shell that such an action has put behind it.
  let dismissed = $state(0);
  const blocked = $derived(acting || !!status?.busy);
  async function run(request: AccountRequest) {
    if (acting) return '';
    acting = true;
    failure = '';
    dismissed = failures;
    // The shell drops a request made while a poll is in flight.
    while (pending && alive) await new Promise((done) => setTimeout(done, 30));
    const result = (await send(request)) ?? '';
    if (!result.startsWith(STALE_PREFIX)) failure = result;
    acting = false;
    return result;
  }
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
  // The section below explains an outdated decision, so the banner does not.
  const problem = $derived(
    failure ||
      (failures === dismissed || error.startsWith(STALE_PREFIX) ? '' : error),
  );
  // The section below explains holds and outdated decisions in its own words.
  const detail = $derived.by(() => {
    const text = status?.detail ?? '';
    if (text.startsWith(STALE_PREFIX)) return '';
    return held.length
      ? text.split(/ \d+ change\(s\) from another device/)[0]
      : text;
  });
  type Choice = 'keep-mine' | 'accept-theirs';
  // Kept after closing, so the text stays while the dialog fades out.
  let question = $state({
    review: '',
    action: 'keep-mine' as Choice,
    title: '',
    body: '',
    verb: '',
    tone: 'danger' as 'danger' | 'default',
  });
  let asking = $state(false);
  // A change that is gone or different takes its question with it.
  const questionOpen = $derived(
    asking && held.some((h) => h.review === question.review),
  );
  // Forgotten, so the same change coming back does not reopen it.
  $effect(() => {
    if (asking && !questionOpen) asking = false;
  });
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
  function ask(change: HeldChange, action: Choice) {
    const keeping = action === 'keep-mine';
    // Only adding a deleted host back removes and replaces nothing.
    const destroys = keeping || !!change.local;
    question = {
      review: change.review,
      action,
      title: keeping
        ? `Remove ${list(keepLosses(change))} from your other devices?`
        : acceptQuestion(change),
      body: keeping
        ? `You keep your version of ${change.label}. This cannot be undone.`
        : destroys
          ? `You accept the change to ${change.label}. This cannot be undone.`
          : `You accept the change to ${change.label}. Nothing is removed.`,
      verb: keeping
        ? 'Remove and keep mine'
        : losses(change).length
          ? 'Remove and accept'
          : 'Apply change',
      tone: destroys ? 'danger' : 'default',
    };
    asking = true;
  }
  function answer() {
    asking = false;
    void decide(question.action, question.review);
  }
  async function decide(action: Choice, hold: string) {
    invalidate();
    const result = await run({ action, hold });
    // Nothing was written. Reload the list the engine has just refreshed.
    if (result.startsWith(STALE_PREFIX)) {
      stale = true;
      await run({ action: 'status' });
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
    await run({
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
      if (!pending && !blocked) void send({ action: 'check-install' }, true);
      if (--left <= 0) window.clearInterval(timer);
    }, 10000);
    return () => window.clearInterval(timer);
  });
  function checkInstallation() {
    if (waitingForInstall && needsSetup && !pending && !blocked) {
      waitingForInstall = false;
      void send({ action: 'check-install' }, true);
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
  function connectToken() {
    if (blocked || !pat.trim()) return;
    const token = pat;
    pat = '';
    invalidate();
    void run({ action: 'token', token });
  }
  async function preview() {
    if (blocked || passphrase.length < 12) return;
    review = '';
    const secret = passphrase;
    passphrase = '';
    await run({
      action: 'preview',
      repo: status?.oauth
        ? status.repo
        : repo.trim() || status?.repo || `${status?.login}/rs-termix-config`,
      passphrase: secret,
    });
    review = status?.ticket || '';
  }
  function signOut() {
    invalidate();
    pat = '';
    passphrase = '';
    copyFailed = false;
    waitingForInstall = false;
    method = 'restricted';
    repo = '';
    remember = false;
    void run({ action: 'logout' });
  }
</script>

<svelte:window onfocus={checkInstallation} />
<section class="account-panel">
  <header>
    <h1>GitHub account & sync</h1>
    <p>Bring your workspace to your other devices.</p>
  </header>
  {#if !enabled}<AccessCard
      title="Sync is off"
      reason="Sync connects the computer running rs-termix to your GitHub account."
      flag="--enable-sync"
    />
  {:else}
    <div class="card">
      <div class="row">
        <h2 tabindex="-1" bind:this={cardHeading}>
          {status?.login ? `Signed in as ${status.login}` : 'Connect GitHub'}
        </h2>
        {#if held.length}<Button
            size="sm"
            icon={TriangleAlert}
            class="held-badge"
            onclick={showHeld}
          >
            {count(held.length, 'change')} waiting
          </Button>{/if}
      </div>
      {#if problem}<Banner tone="bad">{problem}</Banner>{/if}
      {#if acting || status?.busy}<p role="status">Working…</p>{/if}
      {#if detail && !review}<p class="detail" role="status">{detail}</p>{/if}
      {#if stale}<Banner tone="warn">
          {held.length
            ? 'That change was updated in the meantime, so nothing was applied. Review the current list before deciding.'
            : 'That change is no longer waiting. Nothing was applied.'}
        </Banner>{/if}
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
                <div class="row">
                  <Button
                    disabled={blocked || undefined}
                    onclick={() =>
                      keepLosses(change).length
                        ? ask(change, 'keep-mine')
                        : void decide('keep-mine', change.review)}
                  >
                    Keep mine
                  </Button>
                  <Button
                    disabled={blocked || undefined}
                    onclick={() => ask(change, 'accept-theirs')}
                  >
                    Accept theirs
                  </Button>
                </div>
              </li>
            {/each}
          </ul>
        </section>{/if}
      {#if !status?.login}
        {#if status?.managed && !status.code}
          <div class="methods" role="group" aria-label="GitHub sign-in method">
            <Button
              pressed={method === 'restricted'}
              disabled={blocked || undefined}
              onclick={() => (method = 'restricted')}
            >
              Restricted · GitHub App
            </Button>
            <Button
              pressed={method === 'oauth'}
              disabled={blocked || undefined}
              onclick={() => (method = 'oauth')}
            >
              Automatic setup · OAuth
            </Button>
          </div>
          {#if useOAuth}
            <p>
              <strong>rs-termix Automatic Sync</strong> creates or reuses your
              private <strong>rs-termix-config</strong> repository. No CLI or GitHub
              App installation is needed.
            </p>
            <Banner tone="warn">
              GitHub’s OAuth <code>repo</code> scope grants read and write access
              to all accessible public and private repositories. rs-termix uses it
              for this sync repository only.
            </Banner>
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
        {:else if status && !status.configured}
          <Field label="GitHub App client ID">
            {#snippet children(control)}
              <TextInput {...control} bind:value={clientId} />
            {/snippet}
          </Field>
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
          <Button
            variant="primary"
            class="start"
            disabled={blocked || !status || undefined}
            reason={status && !status.configured && !clientId.trim()
              ? 'Enter the client ID first.'
              : undefined}
            onclick={signIn}
          >
            {useOAuth ? 'Sign in with GitHub OAuth' : 'Sign in with GitHub'}
          </Button>{/if}
        {#if status?.code}<div class="box">
            {#if status.oauth}<Banner tone="warn">
                Authorize rs-termix Automatic Sync only if you accept access to
                all your accessible public and private repositories.
              </Banner>{/if}
            <p>
              Enter this code at <a
                href="https://github.com/login/device"
                target="_blank"
                rel="noreferrer"
              >
                github.com/login/device
              </a>
            </p>
            <strong class="code">{status.code}</strong>
            <Button
              variant="primary"
              class="start"
              href="https://github.com/login/device"
              target="_blank"
              rel="noreferrer"
              onclick={() => void copyCode()}
            >
              Copy code & open GitHub
            </Button>
            {#if popupBlocked}<Banner tone="bad">
                GitHub did not open. Use the link above.
              </Banner>{/if}
            {#if copyFailed}<Banner tone="bad">
                Copy the code above manually and enter it on GitHub.
              </Banner>{/if}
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
              connectToken();
            }}
          >
            <Field label="GitHub access token">
              {#snippet children(control)}
                <TextInput
                  {...control}
                  type="password"
                  reveal={false}
                  bind:value={pat}
                />
              {/snippet}
            </Field>
            <Button
              type="submit"
              class="start"
              disabled={blocked || undefined}
              reason={pat.trim() ? undefined : 'Enter the token first.'}
            >
              Connect with token
            </Button>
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
        {#if status.automatic}<div class="row">
            <Button
              variant="primary"
              disabled={blocked || undefined}
              onclick={() => {
                invalidate();
                void run({ action: 'sync' });
              }}
            >
              Sync now
            </Button><Button
              disabled={blocked || undefined}
              onclick={() => {
                invalidate();
                void run({ action: 'pause' });
              }}
            >
              Pause sync
            </Button>
          </div>
        {:else}
          {#if status.needsSetup && status.oauth}
            <Button
              variant="primary"
              class="start"
              disabled={blocked || undefined}
              onclick={() => void run({ action: 'setup' })}
            >
              Retry OAuth setup
            </Button>
          {:else if status.needsSetup}
            <div class="box">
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
              <Button
                variant="primary"
                class="start"
                disabled={blocked || undefined}
                onclick={() => {
                  invalidate();
                  repo = '';
                  void run({ action: 'setup' });
                }}
              >
                Retry private repository setup
              </Button>
              {#if status.cliAvailable}
                <Button
                  class="start"
                  disabled={blocked || undefined}
                  onclick={() => {
                    invalidate();
                    repo = '';
                    void run({ action: 'setup', useCli: true });
                  }}
                >
                  Optional · Create with my matching GitHub CLI login
                </Button>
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
              {#if !status.oauth}<Field label="Configuration repository">
                  {#snippet children(control)}
                    <TextInput
                      {...control}
                      bind:value={repo}
                      disabled={blocked}
                      oninput={invalidate}
                      placeholder={status.repo ||
                        `${status.login}/rs-termix-config`}
                      maxlength={200}
                    />
                  {/snippet}
                </Field>{/if}
              <Field label="Sync passphrase">
                {#snippet children(control)}
                  <TextInput
                    {...control}
                    type="password"
                    reveal={false}
                    required
                    bind:value={passphrase}
                    disabled={blocked}
                    oninput={invalidate}
                    minlength={12}
                    maxlength={4096}
                  />
                {/snippet}
              </Field>
              <Banner tone="warn">
                Sync includes settings, SSH profiles, saved scripts with literal
                text, remote bookmarks, tunnels, VPN definitions and named
                workspace layouts. Review embedded secrets. The local SQLite
                database remains decrypted. Deletions propagate. Sync excludes
                temporary credentials and never runs scripts, tunnels or VPNs.
                Startup restore preferences and the last workspace stay on this
                browser.
              </Banner>
              <Button
                type="submit"
                variant={status.needsSetup ||
                (review && review === status.ticket)
                  ? 'secondary'
                  : 'primary'}
                class="start"
                disabled={blocked || undefined}
                reason={passphrase.length < 12
                  ? 'Enter a passphrase of at least 12 characters.'
                  : undefined}
              >
                Preview encrypted sync
              </Button>
            </form>
          {/if}
          {#if review && review === status.ticket}<div class="box">
              <h3>Review before enabling</h3>
              <p class="detail">{status.detail}</p>
              <Checkbox
                label="Remember on this device using the OS credential store (optional)"
                bind:checked={remember}
              />
              <p>
                Windows and macOS use the system credential store. Linux uses
                secret-tool.
              </p>
              <Button
                variant="primary"
                class="start"
                disabled={blocked || undefined}
                onclick={() => {
                  const ticket = review;
                  invalidate();
                  void run({ action: 'enable', ticket, remember });
                }}
              >
                Apply reviewed changes & enable automatic sync
              </Button>
            </div>{/if}
        {/if}
      {/if}
      <div class="row">
        <Button
          variant="ghost"
          disabled={acting || undefined}
          onclick={() => {
            invalidate();
            void run({ action: 'status' });
          }}
        >
          Refresh status
        </Button>{#if status?.login || status?.code || status?.remembered}<Button
            disabled={acting || undefined}
            onclick={signOut}
          >
            {status?.login || status?.remembered
              ? 'Sign out & forget device'
              : 'Cancel sign-in'}
          </Button>{/if}
      </div>
    </div>
  {/if}
  <div class="card diagnostics">
    <h2>Diagnostics</h2>
    <p id="diagnostics-note">
      A text report for troubleshooting. Known secrets are removed and nothing
      is sent. It can still include local paths, your account name and host
      details, so read it before sharing.
    </p>
    <Button
      class="start"
      aria-describedby="diagnostics-note"
      busy={diagnostics === 'loading'}
      busyLabel="Preparing…"
      onclick={() => void downloadDiagnostics()}
    >
      Download diagnostics
    </Button>
    {#if diagnostics === 'saved'}<p role="status">
        Diagnostics saved to your downloads.
      </p>{:else if diagnostics === 'failed'}<Banner tone="bad">
        Could not get diagnostics. Check that rs-termix is running, then try
        again.
      </Banner>{/if}
  </div>
</section>

<ConfirmDialog
  open={questionOpen}
  title={question.title}
  body={question.body}
  verb={question.verb}
  tone={question.tone}
  onconfirm={answer}
  oncancel={() => (asking = false)}
/>

<style>
  .account-panel {
    display: flex;
    flex-direction: column;
    gap: var(--s-5);
    width: 100%;
    max-width: 48rem;
    min-width: 0;
    padding: var(--inset);
    font: var(--fw-body) var(--fs-body) / var(--lh-body) var(--font-prose);
  }
  h1 {
    margin: 0;
    font: var(--fw-title) var(--fs-title) / var(--lh-title) var(--font-mono);
  }
  h2,
  h3 {
    margin: 0;
    font: var(--fw-strong) var(--fs-strong) / var(--lh-strong) var(--font-mono);
    overflow-wrap: anywhere;
  }
  p {
    margin: 0;
    overflow-wrap: anywhere;
  }
  header p {
    color: var(--c-text-2);
  }
  code,
  .code {
    font-family: var(--font-mono);
  }
  a {
    color: var(--c-accent-text);
  }
  .card,
  .box,
  form,
  .held {
    display: flex;
    flex-direction: column;
    gap: var(--s-5);
    min-width: 0;
  }
  .card,
  .box,
  .held {
    padding: var(--inset-narrow);
    border: var(--border-width) solid var(--c-line);
    border-radius: var(--r-2);
  }
  .card {
    background: var(--c-panel);
  }
  .held {
    border-color: var(--c-warn);
  }
  details > :global(*) {
    margin-top: var(--s-4);
  }
  summary {
    cursor: pointer;
    min-height: var(--hit);
    display: flex;
    align-items: center;
  }
  .row {
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    gap: var(--s-4);
  }
  .methods {
    display: grid;
    grid-template-columns: repeat(auto-fit, minmax(min(13rem, 100%), 1fr));
    gap: var(--s-4);
  }
  .account-panel :global(.start) {
    align-self: flex-start;
  }
  .detail {
    white-space: pre-wrap;
  }
  .code {
    font-size: var(--fs-code-large);
    line-height: var(--lh-code-large);
    font-weight: var(--fw-code-large);
    letter-spacing: 0.12em;
  }
  ul {
    display: flex;
    flex-direction: column;
    gap: var(--s-5);
    margin: 0;
    padding: 0;
    list-style: none;
  }
  li {
    display: flex;
    flex-direction: column;
    gap: var(--s-3);
    padding-top: var(--s-4);
    border-top: var(--border-width) solid var(--c-line);
    overflow-wrap: anywhere;
  }
</style>
