<script lang="ts" module>
  import type { Endpoint, Protocol } from './api';

  /** What Files asks about the way it reaches a host. */
  export type Question =
    | { kind: 'settings' }
    | { kind: 'password' }
    | { kind: 'plain' }
    | { kind: 'untrusted'; sha256: string; reason?: string }
    | { kind: 'changed'; sha256: string; stored: string }
    | { kind: 'forget'; sha256: string };
  export type Answer = {
    protocol: Protocol;
    port?: number;
    username?: string;
    password?: string;
    acceptPlain?: boolean;
  };

  // What the runtime last said is stored for a host, to fill the fields. Kept
  // for this page only, and never a secret.
  const stored = new Map<string, Endpoint>();
  export function remember(id: string, value: Endpoint) {
    stored.set(id, value);
  }
  /** A listing over another protocol shows that it was changed elsewhere. */
  export function listed(id: string, protocol: Protocol) {
    if (stored.get(id)?.protocol !== protocol) stored.delete(id);
  }
</script>

<script lang="ts">
  import { untrack } from 'svelte';
  import Banner from '../lib/Banner.svelte';
  import Button from '../lib/Button.svelte';
  import ConfirmDialog from '../lib/ConfirmDialog.svelte';
  import Dialog from '../lib/Dialog.svelte';
  import Field from '../lib/Field.svelte';
  import Select from '../lib/Select.svelte';
  import TextInput from '../lib/TextInput.svelte';
  import type { Host } from '../types';

  let {
    question,
    host,
    protocol,
    busy,
    error,
    onanswer,
    ontrust,
    onforget,
    onask,
    oncancel,
  }: {
    question?: Question;
    host: Host;
    /** What the last listing used. */
    protocol?: Protocol;
    busy: boolean;
    error?: string;
    onanswer: (answer: Answer) => void;
    ontrust: (sha256: string) => void;
    onforget: (sha256: string) => void;
    onask: (question: Question) => void;
    oncancel: () => void;
  } = $props();

  const SFTP = 'SFTP (SSH)';
  const options = [
    { value: 'sftp', label: SFTP },
    { value: 'ftps', label: 'FTPS (encrypted FTP)' },
    { value: 'ftp', label: 'FTP without encryption' },
  ];
  let chosen = $state('sftp'),
    port = $state(''),
    username = $state(''),
    password = $state(''),
    typed = $state({ port: false, username: false });
  // A new question starts with what is known, and never with an old password.
  $effect.pre(() => {
    const kind = question?.kind;
    untrack(() => {
      password = '';
      typed = { port: false, username: false };
      const last = stored.get(host.id);
      // A refusal is newer than what the last listing used.
      const known = last?.protocol ?? protocol;
      // A password is only asked for over FTP, and FTPS is the safe guess.
      chosen =
        kind === 'password' && (!known || known === 'sftp')
          ? 'ftps'
          : (known ?? 'sftp');
      const ftp = last && last.protocol !== 'sftp' ? last : undefined;
      port = ftp ? String(ftp.port) : '';
      username = ftp?.username ?? '';
    });
  });
  const badPort = $derived(
    typed.port &&
      port !== '' &&
      !(/^\d+$/.test(port) && +port >= 1 && +port <= 65535),
  );
  function answer() {
    if (busy || badPort) return;
    const given: Answer = { protocol: chosen as Protocol };
    if (chosen !== 'sftp') {
      // Left alone, the runtime keeps what is stored.
      // An emptied port is the default one, as its placeholder says.
      if (typed.port) given.port = port ? +port : 21;
      if (typed.username) given.username = username;
      if (password) given.password = password;
    }
    password = '';
    onanswer(given);
  }
</script>

<Dialog
  open={question?.kind === 'settings' || question?.kind === 'password'}
  title={question?.kind === 'password' ? 'FTP password' : 'Connection'}
  subject={question?.kind}
  backdrop={question?.kind !== 'password'}
  guard={question?.kind === 'password'}
  {busy}
  onclose={oncancel}
>
  <form
    class="fields"
    onsubmit={(event) => {
      event.preventDefault();
      answer();
    }}
  >
    <Field label="Protocol">
      {#snippet children(control)}
        <Select {...control} bind:value={chosen} {options} />
      {/snippet}
    </Field>
    {#if chosen === 'sftp'}
      <p>
        SFTP signs in like the terminal, with this host's saved sign-in and SSH
        port {host.port}.
      </p>
    {:else}
      {#if chosen === 'ftp'}
        <Banner tone="warn">
          FTP sends passwords and files readable over the network.
        </Banner>
      {/if}
      <Field label="Port" optional error={badPort ? 'Enter 1 to 65535.' : ''}>
        {#snippet children(control)}
          <TextInput
            {...control}
            bind:value={port}
            inputmode="numeric"
            placeholder="21"
            oninput={() => (typed.port = true)}
          />
        {/snippet}
      </Field>
      <Field label="Username" optional hint="Empty: {host.username}">
        {#snippet children(control)}
          <TextInput
            {...control}
            bind:value={username}
            oninput={() => (typed.username = true)}
          />
        {/snippet}
      </Field>
      <Field
        label="FTP password"
        optional
        hint="Kept by rs-termix in memory until it stops. Never saved."
      >
        {#snippet children(control)}
          <TextInput {...control} type="password" bind:value={password} />
        {/snippet}
      </Field>
    {/if}
    {#if error}<Banner tone="bad">{error}</Banner>{/if}
    <button type="submit" hidden aria-label="Connect"></button>
  </form>
  {#snippet footer({ armed, deliberate })}
    <Button disabled={busy} onclick={oncancel}>Cancel</Button>
    <Button
      variant="primary"
      {busy}
      disabled={!armed || badPort || undefined}
      onclick={(event) => {
        if (question?.kind !== 'password' || deliberate(event)) answer();
      }}
    >
      Connect
    </Button>
  {/snippet}
</Dialog>

<Dialog
  open={question?.kind === 'untrusted' || question?.kind === 'changed'}
  title={question?.kind === 'changed'
    ? 'The certificate of this server changed'
    : 'Unknown certificate'}
  subject={question?.kind}
  tone={question?.kind === 'changed' ? 'danger' : 'default'}
  backdrop={false}
  guard
  {busy}
  onclose={oncancel}
>
  {#if question?.kind === 'untrusted'}
    <p>
      {host.address} presented a certificate that cannot be verified{question.reason
        ? ` (${question.reason.replaceAll('-', ' ')})`
        : ''}. Nothing was sent. Trust it only if this fingerprint is the one of
      your server.
    </p>
    <p class="print"><code>{question.sha256}</code></p>
  {:else if question?.kind === 'changed'}
    <p>
      The connection is refused. Someone may be between you and {host.address},
      or the server has a new certificate.
    </p>
    <p class="print">Trusted: <code>{question.stored}</code></p>
    <p class="print">Offered: <code>{question.sha256}</code></p>
  {/if}
  {#if error}<Banner tone="bad">{error}</Banner>{/if}
  {#snippet footer({ armed, deliberate })}
    <Button data-autofocus="" disabled={busy} onclick={oncancel}>Cancel</Button>
    {#if question?.kind === 'changed'}
      <Button
        disabled={!armed || undefined}
        onclick={(event) => {
          if (deliberate(event) && question?.kind === 'changed')
            onask({ kind: 'forget', sha256: question.stored });
        }}
      >
        Forget old certificate…
      </Button>
    {:else}
      <Button
        variant="primary"
        {busy}
        disabled={!armed || undefined}
        onclick={(event) => {
          if (deliberate(event) && question?.kind === 'untrusted')
            ontrust(question.sha256);
        }}
      >
        Trust this certificate
      </Button>
    {/if}
  {/snippet}
</Dialog>

<ConfirmDialog
  open={question?.kind === 'forget'}
  title="Forget the old certificate?"
  body="rs-termix then asks about the certificate that {host.address} presents now."
  verb="Forget certificate"
  backdrop={false}
  guard
  {busy}
  {error}
  onconfirm={() => {
    if (question?.kind === 'forget') onforget(question.sha256);
  }}
  {oncancel}
/>

<ConfirmDialog
  open={question?.kind === 'plain'}
  title="Connect without encryption?"
  body="Your password and files can be read by anyone on the network between you and {host.address}."
  verb="Use FTP without encryption"
  backdrop={false}
  guard
  {busy}
  {error}
  onconfirm={() => onanswer({ protocol: 'ftp', acceptPlain: true })}
  {oncancel}
/>

<style>
  .fields {
    display: flex;
    flex-direction: column;
    gap: var(--s-5);
  }
  .fields p,
  .print {
    margin: 0 0 var(--s-4);
  }
  .print code {
    overflow-wrap: anywhere;
    user-select: all;
  }
</style>
