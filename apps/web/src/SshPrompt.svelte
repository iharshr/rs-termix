<script lang="ts">
  import { onDestroy, onMount, tick, untrack } from 'svelte';
  import { KeyRound, ShieldAlert, ShieldCheck } from '@lucide/svelte';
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
    // A question can appear while the user is typing elsewhere, so keys reach
    // it only a moment later.
    armed = $state(true),
    // That user has to click or Tab into it.
    manual = $state(false),
    error = $state(''),
    // A key pressed on a button that removes trust, too soon after another.
    hurried = $state(false);
  let arming: ReturnType<typeof setTimeout> | undefined;
  const ARM_DELAY = 700;
  // When the last key arrived, whether a pause came before it, and the Enter
  // and Space presses that began here.
  let lastKey = -Infinity,
    rested = true;
  const pressed = new Set<string>();
  const TYPING =
    'textarea, select, [contenteditable], input:not([type=checkbox], [type=radio], [type=button], [type=submit])';
  onDestroy(() => clearTimeout(arming));
  // Whether the question on screen was answered here, not replaced under us.
  let engaged = false;
  let dialog = $state<HTMLDialogElement>();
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
  let previous: HTMLElement | null = null;
  let shown = '';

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
  $effect(() => {
    const next = subject;
    void tick().then(() => present(next));
  });

  async function present(next: string) {
    if (!dialog || next !== subject || next === shown) return;
    shown = next;
    secret = '';
    values = prompt?.kind === 'interactive' ? prompt.fields.map(() => '') : [];
    remember = false;
    chosen = undefined;
    busy = false;
    error = '';
    clearTimeout(arming);
    armed = true;
    manual = false;
    hurried = false;
    lastKey = -Infinity;
    rested = true;
    pressed.clear();
    if (!next) {
      if (dialog.open) dialog.close();
      previous?.focus();
      previous = null;
      return;
    }
    // Before the dialog takes it. Inside an open one, `previous` stays.
    const typing = dialog.open
      ? !engaged
      : !!document.activeElement?.matches(TYPING);
    engaged = false;
    armed = false;
    if (!dialog.open) {
      previous = document.activeElement as HTMLElement | null;
      // Modal: the rest of the page, terminals included, cannot take focus.
      dialog.showModal();
    }
    await tick();
    if (next !== subject) return;
    const target = () =>
      dialog?.querySelector<HTMLElement>('[data-autofocus]')?.focus();
    // Nothing inside holds the focus, so keys still being typed do nothing.
    dialog.focus();
    arming = setTimeout(async () => {
      armed = true;
      await tick();
      // Someone who was typing has to choose with the mouse or Tab.
      if (next !== subject || document.activeElement !== dialog) return;
      if (typing) manual = true;
      else target();
    }, ARM_DELAY);
  }
  const activates = (key: string) => key === 'Enter' || key === ' ';
  // Releasing Space presses a button, so its press has to have begun here.
  function released(event: KeyboardEvent) {
    if (activates(event.key) && !pressed.delete(event.key))
      event.preventDefault();
  }
  // Keys typed for something else must not remove a trusted key: a keyboard
  // press counts only after a pause. A pointer click has a `detail`.
  function deliberate(event: MouseEvent) {
    hurried = event.detail === 0 && !rested;
    return !hurried;
  }

  async function answer(value: Answer) {
    const current = prompt;
    if (!current || busy) return;
    busy = true;
    engaged = true;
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
  function keydown(event: KeyboardEvent) {
    if (!event.repeat) {
      rested = event.timeStamp - lastKey >= ARM_DELAY;
      lastKey = event.timeStamp;
    }
    if (event.key === 'Escape') {
      event.preventDefault();
      event.stopPropagation();
      cancel();
    } else if (!armed) {
      // Tab included: a shell completion must not move into a field.
      event.preventDefault();
      event.stopPropagation();
    } else if (
      event.repeat &&
      (event.key === 'Enter' ||
        (event.key === ' ' && !(event.target as Element).matches(TYPING)))
    ) {
      // A key held from the page behind must not answer a question.
      event.preventDefault();
    } else if (!event.repeat && activates(event.key)) {
      pressed.add(event.key);
    }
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

<dialog
  bind:this={dialog}
  class={[
    'dialog',
    'ssh-prompt',
    { danger: prompt ? newCertificate : !!changed },
  ]}
  aria-labelledby="ssh-prompt-title"
  aria-describedby="ssh-prompt-target"
  tabindex="-1"
  onkeydown={keydown}
  onkeyup={released}
  oncancel={(event) => {
    event.preventDefault();
    cancel();
  }}
  onclose={() => {
    // The browser can close a modal on a repeated Escape. The event is late,
    // so ignore one for a dialog that is open again.
    if (subject && !dialog?.open) {
      shown = '';
      cancel();
    }
  }}
>
  {#if prompt}
    {#key prompt.id}
      <div class="dialog-heading">
        {#if newCertificate}<ShieldAlert
          />{:else if prompt.kind === 'host-key' || prompt.kind === 'certificate'}<ShieldCheck
          />{:else}<KeyRound />{/if}
        <h2 id="ssh-prompt-title">
          {newCertificate
            ? 'Warning: VPN certificate changed'
            : TITLES[prompt.kind]}
        </h2>
      </div>
      <p class="ssh-target" id="ssh-prompt-target">
        {prompt.target} · {prompt.purpose === 'test'
          ? 'connection test'
          : prompt.purpose === 'vpn'
            ? 'VPN'
            : prompt.purpose}{prompts.length > 1
          ? ` · 1 of ${prompts.length}`
          : ''}
      </p>
      <form onsubmit={submit} autocomplete="off">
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
        {#if manual}<p role="status">
            You were typing. Click here or press Tab to answer.
          </p>{/if}
        {#if newCertificate && hurried}<p role="status">
            Keys came too quickly. Pause, then press again.
          </p>{/if}
        <div class="dialog-actions">
          <button
            type="button"
            class="secondary"
            disabled={busy}
            data-autofocus={newCertificate ||
            (prompt.kind === 'host-key' && prompt.openssh === 'conflict')
              ? ''
              : undefined}
            onclick={cancel}
          >
            Cancel
          </button>
          {#if prompt.kind === 'host-key'}
            <button
              type="button"
              class={prompt.openssh === 'conflict' ? 'secondary' : 'primary'}
              disabled={busy || !armed}
              data-autofocus={prompt.openssh === 'conflict' ? undefined : ''}
              onclick={() => answer({ type: 'trust' })}
            >
              Trust and connect
            </button>
          {:else if prompt.kind === 'certificate'}
            {const alone = $derived(!prompt.canRemember)}
            <button
              type="button"
              class={alone && !prompt.changed ? 'primary' : 'secondary'}
              disabled={busy || !armed}
              data-autofocus={alone && !prompt.changed ? '' : undefined}
              onclick={(event) => {
                if (!newCertificate || deliberate(event))
                  void answer({ type: 'trust-once' });
              }}
            >
              Trust once
            </button>
            {#if prompt.canRemember}
              <button
                type="button"
                class={prompt.changed ? 'danger' : 'primary'}
                disabled={busy || !armed}
                data-autofocus={prompt.changed ? undefined : ''}
                onclick={(event) => {
                  if (!newCertificate || deliberate(event))
                    void answer({ type: 'trust' });
                }}
              >
                {prompt.changed ? 'Trust the new certificate' : 'Trust'}
              </button>
            {/if}
          {:else}
            <button
              type="submit"
              class="primary"
              disabled={busy ||
                (prompt.kind === 'choice' && chosen === undefined)}
              data-autofocus={prompt.kind === 'interactive' &&
              !prompt.fields.length
                ? ''
                : undefined}
            >
              Continue
            </button>
          {/if}
        </div>
      </form>
    {/key}
  {:else if changed}
    <div class="dialog-heading">
      <ShieldAlert />
      <h2 id="ssh-prompt-title">
        {confirming ? 'Forget the old key?' : 'Warning: host key changed'}
      </h2>
    </div>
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
    {#if manual}<p role="status">
        You were typing. Click here or press Tab to answer.
      </p>{/if}
    {#if hurried}<p role="status">
        Keys came too quickly. Pause, then press again.
      </p>{/if}
    <div class="dialog-actions">
      <button
        type="button"
        class="secondary"
        disabled={busy}
        data-autofocus
        onclick={cancel}
      >
        Cancel
      </button>
      {#if usesFileTrust()}
        <!-- Nothing to forget here: the file is not ours to change. -->
      {:else if confirming}
        <button
          type="button"
          class="danger"
          disabled={busy || !armed}
          onclick={(event) => {
            if (deliberate(event)) void forget();
          }}
        >
          Forget old key
        </button>
      {:else}
        <button
          type="button"
          class="secondary"
          disabled={!armed}
          onclick={(event) => {
            if (!deliberate(event)) return;
            engaged = true;
            confirming = true;
          }}
        >
          Forget old key…
        </button>
      {/if}
    </div>
  {/if}
</dialog>

<style>
  .ssh-prompt {
    color: var(--text);
    margin: auto;
  }
  .ssh-prompt:not([open]) {
    display: none;
  }
  .ssh-prompt::backdrop {
    background: #000a;
  }
  /* The global .danger style is for buttons. */
  .ssh-prompt.danger {
    background: var(--panel);
    border-color: #d35443;
    border-top-width: 3px;
  }
  .ssh-prompt.danger .dialog-heading :global(svg) {
    color: #ff8a75;
  }
  .ssh-target {
    overflow-wrap: anywhere;
    font-family: var(--mono, monospace);
  }
  form p,
  label {
    font-size: 11px;
    margin: 10px 0 0;
  }
  label {
    display: flex;
    flex-direction: column;
    gap: 5px;
  }
  .remember {
    flex-direction: row;
    align-items: center;
    gap: 8px;
  }
  .remember input {
    width: auto;
    flex: none;
  }
  .choices {
    min-width: 0;
    max-height: 40vh;
    margin: 10px 0 0;
    padding: 0;
    border: 0;
    overflow: auto;
  }
  .choices .remember {
    min-height: 28px;
    margin: 0;
  }
  .server-text {
    white-space: pre-wrap;
    overflow-wrap: anywhere;
  }
  .fingerprint {
    font-family: var(--mono, monospace);
    overflow-wrap: anywhere;
    min-width: 0;
  }
</style>
