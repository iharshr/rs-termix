<svelte:options runes />

<script lang="ts">
  import { Save, Terminal } from '@lucide/svelte';
  import Button from '../lib/Button.svelte';
  import Field from '../lib/Field.svelte';
  import TextInput from '../lib/TextInput.svelte';
  import type { NewHost } from '../types';
  import { parseDestination } from './model';

  let {
    form,
    busy,
    onquick,
    onsave,
  }: {
    /** Kept by the panel while another view is shown. */
    form: { address: string; username: string; port: string };
    busy: boolean;
    onquick: (host: NewHost) => void;
    onsave: (host: NewHost) => void;
  } = $props();

  let submitted = $state(false);
  // What "user@host:port" names wins over the fields, which show it.
  const parsed = $derived(parseDestination(form.address));
  const username = $derived(parsed.username ?? form.username);
  const port = $derived(String(parsed.port ?? form.port));
  const portNumber = $derived(Number(port));
  const errors = $derived({
    address: parsed.badPort
      ? 'The port must be a number from 1 to 65535.'
      : !parsed.address
        ? 'Enter the server address.'
        : /[\s/]/.test(parsed.address)
          ? 'Enter a host name or IP address.'
          : '',
    username: username.trim() ? '' : 'Enter a username.',
    port:
      Number.isInteger(portNumber) && portNumber >= 1 && portNumber <= 65535
        ? ''
        : 'Enter a port from 1 to 65535.',
  });
  const valid = $derived(!errors.address && !errors.username && !errors.port);

  function host(): NewHost {
    return {
      name: parsed.address,
      address: parsed.address,
      username: username.trim(),
      port: portNumber,
      folder: '',
      tags: [],
      pinned: false,
    };
  }
  function submit(run: (host: NewHost) => void) {
    submitted = true;
    if (valid) run(host());
  }
</script>

<form
  class="quick-form"
  novalidate
  onsubmit={(event) => {
    event.preventDefault();
    submit(onquick);
  }}
>
  <Field
    label="Address"
    id="quick-address"
    error={submitted ? errors.address : ''}
  >
    {#snippet children(field)}
      <TextInput
        {...field}
        placeholder="user@host[:port]"
        bind:value={form.address}
      />
    {/snippet}
  </Field>
  <div class="pair">
    <Field
      label="Username"
      id="quick-username"
      error={submitted ? errors.username : ''}
    >
      {#snippet children(field)}
        <TextInput
          {...field}
          placeholder="root"
          readonly={parsed.username !== undefined}
          bind:value={() => username, (value) => (form.username = value)}
        />
      {/snippet}
    </Field>
    <Field label="Port" id="quick-port" error={submitted ? errors.port : ''}>
      {#snippet children(field)}
        <TextInput
          {...field}
          type="number"
          min="1"
          max="65535"
          aria-label="Quick connect port"
          readonly={parsed.port !== undefined}
          bind:value={() => port, (value) => (form.port = value)}
        />
      {/snippet}
    </Field>
  </div>
  <p class="hint">
    You are asked for a password or passphrase only if the server needs one.
    Nothing is saved.
  </p>
  <Button type="submit" variant="primary" icon={Terminal} disabled={busy}>
    Connect to Terminal
  </Button>
  <Button
    variant="ghost"
    size="sm"
    icon={Save}
    disabled={busy || !valid}
    onclick={() => submit(onsave)}
  >
    Save as Host
  </Button>
</form>

<style>
  .quick-form {
    display: flex;
    flex-direction: column;
    gap: var(--s-5);
    min-height: 0;
    padding: var(--s-5);
    overflow: auto;
  }
  .pair {
    display: grid;
    grid-template-columns: minmax(0, 1fr) 6rem;
    align-items: start;
    gap: var(--s-4);
  }
  .hint {
    margin: 0;
    color: var(--c-text-2);
    font: var(--fw-caption) var(--fs-caption) / var(--lh-caption)
      var(--font-prose);
  }
</style>
