<script lang="ts">
  import { Checkbox, Field, TextInput } from '../lib';
  // The same fields for a new VPN, an edited one and an imported file.
  let {
    username = $bindable(),
    password = $bindable(),
    passphrase = $bindable(),
    remember = $bindable(),
    askPassword = true,
    askPassphrase = false,
    passwordHint,
    passphraseHint,
    saved = false,
    reason,
    errors,
    children,
  }: {
    username: string;
    password: string;
    passphrase: string;
    remember: boolean;
    askPassword?: boolean;
    askPassphrase?: boolean;
    passwordHint?: string;
    passphraseHint?: string;
    /** A sign-in of this VPN is saved. Unticking the box does not delete it. */
    saved?: boolean;
    /** Why nothing can be remembered. */
    reason?: string;
    errors: { username?: string; password?: string; passphrase?: string };
    children?: import('svelte').Snippet;
  } = $props();
</script>

{#if askPassword}
  <Field
    label="Username"
    optional
    hint="Leave it empty if the server should ask."
    error={errors.username}
  >
    {#snippet children(control)}
      <TextInput {...control} bind:value={username} />
    {/snippet}
  </Field>
  <Field label="Password" optional hint={passwordHint} error={errors.password}>
    {#snippet children(control)}
      <TextInput
        {...control}
        type="password"
        autocomplete="off"
        bind:value={password}
      />
    {/snippet}
  </Field>
{/if}
{@render children?.()}
{#if askPassphrase}
  <Field
    label="Key passphrase"
    optional
    hint={passphraseHint}
    error={errors.passphrase}
  >
    {#snippet children(control)}
      <TextInput
        {...control}
        type="password"
        autocomplete="off"
        bind:value={passphrase}
      />
    {/snippet}
  </Field>
{/if}
{#if askPassword || askPassphrase}
  <Checkbox
    label="Remember on this device"
    hint={reason ??
      (saved && !remember
        ? 'The saved sign-in stays on this device. “Forget sign-in…” in the menu of this VPN deletes it.'
        : undefined)}
    disabled={!!reason}
    bind:checked={remember}
  />
{/if}
