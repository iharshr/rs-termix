<script lang="ts">
  import { onMount, tick, untrack } from 'svelte';
  import { KeyRound, ShieldAlert, ShieldCheck } from '@lucide/svelte';
  import Button from './lib/Button.svelte';
  import Dialog from './lib/Dialog.svelte';
  import {
    answerPrompt,
    changedKeyForgotten,
    dismissChangedKey,
    holdPrompts,
    onChangedKey,
    onPrompts,
    pollPrompts,
    startPrompts,
    usesFileTrust,
    FILE_TRUST_HELP,
    type Answer,
    type ChangedKey,
    type Prompt,
    type Request,
  } from './ssh';
  import { isBusy, vpn } from './vpn.svelte';
  let {
    request,
    enabled,
  }: {
    request: Request;
    enabled: boolean;
  } = $props();

  let prompts = $state<Prompt[]>([]),
    changed = $state<ChangedKey | null>(null),
    confirming = $state(false),
    secret = $state(''),
    values = $state<string[]>([]),
    remember = $state(false),
    chosen = $state<number>(),
    busy = $state(false),
    error = $state('');
  const prompt = $derived(prompts[0]);
  const newCertificate = $derived(
    prompt?.kind === 'certificate' && prompt.changed,
  );
  const TITLES = {
    'host-key': 'Trust this server?',
    password: 'Password required',
    passphrase: 'Key passphrase required',
    interactive: 'The server asks a question',
    certificate: 'Trust this VPN server?',
    choice: 'Choose how to connect',
  };
  // What the dialog is about. A new subject resets its inputs and focus.
  const subject = $derived(
    prompt
      ? prompt.id
      : changed
        ? `key ${changed.address}:${changed.port} ${confirming}`
        : '',
  );
  onMount(() => {
    const stopQuestions = onPrompts((next) => (prompts = next));
    const stopKeys = onChangedKey((next) => {
      changed = next;
      confirming = false;
      error = '';
    });
    return () => {
      stopQuestions();
      stopKeys();
    };
  });
  $effect(() => {
    // Starting reads the VPN status. A new status must not restart the poll.
    if (enabled) return untrack(() => startPrompts(request));
  });
  // A status that came with the list brings the next poll closer.
  const quick = $derived(!!vpn.status?.asking || isBusy(vpn.status?.stage));
  $effect(() => {
    if (enabled && quick) return untrack(holdPrompts);
  });
  // A new question gets empty inputs. The dialog guards it against typing.
  $effect.pre(() => {
    void subject;
    untrack(() => {
      secret = '';
      values =
        prompt?.kind === 'interactive' ? prompt.fields.map(() => '') : [];
      remember = false;
      chosen = undefined;
      busy = false;
      error = '';
    });
  });
  // The poll replaces the objects; only a new question changes the inputs.
  const title = $derived(
    !subject
      ? ''
      : newCertificate
        ? 'Warning: VPN certificate changed'
        : prompt
          ? TITLES[prompt.kind]
          : confirming
            ? 'Forget the old key?'
            : 'Warning: host key changed',
  );

  async function answer(value: Answer) {
    const current = prompt;
    if (!current || busy) return;
    busy = true;
    error = '';
    try {
      await answerPrompt(current.id, value);
      secret = '';
      values = values.map(() => '');
    } catch (e) {
      if ((e as { status?: number }).status === 409) pollPrompts();
      else error = e instanceof Error ? e.message : 'Could not send answer.';
      busy = false;
    }
  }
  function submit(event: SubmitEvent) {
    event.preventDefault();
    if (!prompt || prompt.kind === 'host-key' || prompt.kind === 'certificate')
      return;
    if (prompt.kind === 'choice') {
      if (chosen !== undefined)
        void answer({ type: 'choice', index: chosen, remember });
      return;
    }
    void answer(
      prompt.kind === 'interactive'
        ? { type: 'fields', values: [...values] }
        : { type: 'secret', value: secret, remember },
    );
  }
  function cancel() {
    if (prompt) void answer({ type: 'cancel' });
    else dismissChangedKey();
  }
  async function forget() {
    const key = changed;
    if (!key || busy) return;
    busy = true;
    error = '';
    try {
      await request('/api/ssh', {
        method: 'POST',
        body: JSON.stringify({
          action: 'forgetHostKey',
          address: key.address,
          port: key.port,
          fingerprint: key.stored[0].fingerprint,
        }),
      });
      dismissChangedKey();
      changedKeyForgotten(key);
    } catch (e) {
      error = e instanceof Error ? e.message : 'Could not forget the key.';
    } finally {
      busy = false;
    }
  }
</script>

<Dialog
  class="ssh-prompt"
  open={!!subject}
  {subject}
  {title}
  guard
  tone={(prompt ? newCertificate : !!changed) ? 'danger' : 'default'}
  icon={(prompt ? newCertificate : !!changed)
    ? ShieldAlert
    : prompt?.kind === 'host-key' || prompt?.kind === 'certificate'
      ? ShieldCheck
      : KeyRound}
  describedby="ssh-prompt-target"
  // These open by themselves: a click beside one must not answer it.
  backdrop={false}
  onclose={cancel}
>
  {#if prompt}
    {#key prompt.id}
      <p class="ssh-target" id="ssh-prompt-target">
        {prompt.target} · {prompt.purpose === 'test'
          ? 'connection test'
          : prompt.purpose === 'vpn'
            ? 'VPN'
            : prompt.purpose === 'stats'
              ? 'server load'
              : prompt.purpose}{prompts.length > 1
          ? ` · 1 of ${prompts.length}`
          : ''}
      </p>
      <form id="ssh-prompt-form" onsubmit={submit} autocomplete="off">
        {#if prompt.kind === 'host-key'}
          <p>
            This is the first connection to this server. Compare the fingerprint
            with one from a source you trust.
          </p>
          <dl class="destination">
            <div>
              <dt>Key type</dt>
              <dd>{prompt.algorithm}</dd>
            </div>
            <div>
              <dt>Fingerprint</dt>
              <dd class="fingerprint">{prompt.fingerprint}</dd>
            </div>
          </dl>
          {#if prompt.openssh === 'match'}
            <p>Your OpenSSH known_hosts has this same key.</p>
          {:else if prompt.openssh === 'conflict'}
            <p class="warning">
              Your OpenSSH known_hosts has a DIFFERENT key for this server. Do
              not continue unless you know why it changed.
            </p>
          {/if}
        {:else if prompt.kind === 'certificate'}
          <p>
            {prompt.changed
              ? "This VPN server's certificate has changed. Check the new fingerprint with your administrator before you trust it."
              : 'Compare the fingerprint with one from your VPN administrator.'}
          </p>
          <dl class="destination">
            <div>
              <dt>Server</dt>
              <dd class="fingerprint">
                {prompt.server}{prompt.port ? `:${prompt.port}` : ''}
              </dd>
            </div>
            <div>
              <dt>Fingerprint</dt>
              <dd class="fingerprint">{prompt.fingerprint}</dd>
            </div>
          </dl>
          {#if prompt.reason}<p class="server-text">{prompt.reason}</p>{/if}
        {:else if prompt.kind === 'choice'}
          <fieldset class="choices">
            <legend class="server-text">
              {prompt.title || 'The VPN server asks you to choose.'}
            </legend>
            {#each prompt.choices as choice, index}
              <label class="remember">
                <input
                  type="radio"
                  name="ssh-prompt-choice"
                  value={index}
                  data-autofocus={index === 0 ? '' : undefined}
                  bind:group={chosen}
                />
                <span class="server-text">{choice}</span>
              </label>
            {/each}
          </fieldset>
          {#if prompt.canRemember}<label class="remember">
              <input type="checkbox" bind:checked={remember} />
              Remember this choice
            </label>{/if}
        {:else if prompt.kind === 'interactive'}
          <p>The server asks:</p>
          {#if prompt.title}<p class="server-text">{prompt.title}</p>{/if}
          {#if prompt.instructions}<p class="server-text">
              {prompt.instructions}
            </p>{/if}
          {#each prompt.fields as field, index}
            <label>
              <span class="server-text">{field.label}</span>
              <input
                type={field.echo ? 'text' : 'password'}
                autocomplete="off"
                maxlength="1024"
                data-autofocus={index === 0 ? '' : undefined}
                bind:value={values[index]}
              />
            </label>
          {/each}
        {:else}
          {#if prompt.retry}<p class="warning" role="alert">
              {prompt.kind === 'password'
                ? 'That password was rejected. Try again.'
                : 'That passphrase did not unlock the key. Try again.'}
            </p>{/if}
          <label>
            <span>
              {prompt.kind === 'password' ? 'Password' : 'Key passphrase'}
            </span>
            <input
              type="password"
              autocomplete="off"
              maxlength="1024"
              data-autofocus
              bind:value={secret}
            />
          </label>
          {#if prompt.canRemember}<label class="remember">
              <input type="checkbox" bind:checked={remember} />
              Remember on this device
            </label>{/if}
        {/if}
        {#if error}<p class="error" role="alert">{error}</p>{/if}
      </form>
    {/key}
  {:else if changed}
    <p class="ssh-target" id="ssh-prompt-target">
      {changed.address} port {changed.port}
    </p>
    {#if confirming}
      <p>
        The next connection will treat this server as new and show the
        fingerprint to check. Forget the old key only if the server's
        administrator confirms that its key changed.
      </p>
    {:else}
      <p>
        The server did not present the key you trusted before. Someone may be
        intercepting the connection, or the server was reinstalled. Nothing was
        sent to it.
      </p>
    {/if}
    <dl class="destination">
      {#each changed.stored as key}<div>
          <dt>Trusted {key.algorithm}</dt>
          <dd class="fingerprint">{key.fingerprint}</dd>
        </div>{/each}
      <div>
        <dt>Offered {changed.offered.algorithm}</dt>
        <dd class="fingerprint">{changed.offered.fingerprint}</dd>
      </div>
    </dl>
    {#if usesFileTrust()}<p class="warning">{FILE_TRUST_HELP}</p>{/if}
    {#if error}<p class="error" role="alert">{error}</p>{/if}
  {/if}
  {#snippet footer({ armed, deliberate })}
    {#if prompt}
      <Button
        disabled={busy}
        data-autofocus={newCertificate ||
        (prompt.kind === 'host-key' && prompt.openssh === 'conflict')
          ? ''
          : undefined}
        onclick={cancel}
      >
        Cancel
      </Button>
      {#if prompt.kind === 'host-key'}
        <Button
          variant={prompt.openssh === 'conflict' ? 'secondary' : 'primary'}
          disabled={busy || !armed}
          data-autofocus={prompt.openssh === 'conflict' ? undefined : ''}
          onclick={() => answer({ type: 'trust' })}
        >
          Trust and connect
        </Button>
      {:else if prompt.kind === 'certificate'}
        {const alone = $derived(!prompt.canRemember && !prompt.changed)}
        <Button
          variant={alone ? 'primary' : 'secondary'}
          disabled={busy || !armed}
          data-autofocus={alone ? '' : undefined}
          onclick={(event) => {
            if (!newCertificate || deliberate(event))
              void answer({ type: 'trust-once' });
          }}
        >
          Trust once
        </Button>
        {#if prompt.canRemember}
          <Button
            variant={prompt.changed ? 'danger' : 'primary'}
            disabled={busy || !armed}
            data-autofocus={prompt.changed ? undefined : ''}
            onclick={(event) => {
              if (!newCertificate || deliberate(event))
                void answer({ type: 'trust' });
            }}
          >
            {prompt.changed ? 'Trust the new certificate' : 'Trust'}
          </Button>
        {/if}
      {:else}
        <Button
          type="submit"
          form="ssh-prompt-form"
          variant="primary"
          disabled={busy || (prompt.kind === 'choice' && chosen === undefined)}
          data-autofocus={prompt.kind === 'interactive' && !prompt.fields.length
            ? ''
            : undefined}
        >
          Continue
        </Button>
      {/if}
    {:else if changed}
      <Button disabled={busy} data-autofocus="" onclick={cancel}>Cancel</Button>
      {#if usesFileTrust()}
        <!-- Nothing to forget here: the file is not ours to change. -->
      {:else if confirming}
        <Button
          variant="danger"
          disabled={busy || !armed}
          onclick={(event) => {
            if (deliberate(event)) void forget();
          }}
        >
          Forget old key
        </Button>
      {:else}
        <Button
          disabled={!armed}
          onclick={(event) => {
            if (deliberate(event)) confirming = true;
          }}
        >
          Forget old key…
        </Button>
      {/if}
    {/if}
  {/snippet}
</Dialog>

<style>
  .ssh-target {
    margin-top: 0;
    overflow-wrap: anywhere;
    font-family: var(--font-mono);
  }
  form p,
  label {
    margin: var(--s-5) 0 0;
  }
  label {
    display: flex;
    flex-direction: column;
    gap: var(--s-3);
  }
  .remember {
    flex-direction: row;
    align-items: center;
    gap: var(--s-4);
  }
  .remember input {
    width: auto;
    flex: none;
  }
  .choices {
    min-width: 0;
    max-height: 40vh;
    margin: var(--s-5) 0 0;
    padding: 0;
    border: 0;
    overflow: auto;
  }
  .choices .remember {
    min-height: var(--h-sm);
    margin: 0;
  }
  .server-text {
    white-space: pre-wrap;
    overflow-wrap: anywhere;
  }
  .destination {
    margin: var(--s-5) 0 0;
    padding: var(--s-3) 0;
    border-block: var(--border-width) solid var(--c-line);
  }
  .destination > div {
    display: flex;
    justify-content: space-between;
    gap: var(--s-6);
    padding: var(--s-2) 0;
  }
  .destination dt {
    flex: none;
    color: var(--c-text-2);
  }
  .fingerprint {
    font-family: var(--font-mono);
    overflow-wrap: anywhere;
    min-width: 0;
  }
</style>
