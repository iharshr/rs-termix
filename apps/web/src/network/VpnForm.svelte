<script lang="ts">
  import { tick, untrack } from 'svelte';
  import {
    Banner,
    Button,
    Checkbox,
    Dialog,
    Field,
    RadioGroup,
    Select,
    TextInput,
  } from '../lib';
  import type {
    NetworkListing,
    NetworkRow,
    NetworkSpec,
    SaveVpn,
    VpnRouting,
  } from '../types';
  import FilePick from './FilePick.svelte';
  import SignIn from './SignIn.svelte';
  import {
    checkGroup,
    checkName,
    checkSecret,
    checkUsername,
    ERRORS,
    focusInvalid,
    formError,
    onLinux,
    PROTOCOLS,
    readCertificate,
    rememberReason,
    ROUTING_HINT,
    routingChoices,
    setupOf,
    shownRouting,
    SYSTEMS,
    validServer,
    VPN_OFF,
    vpnCaption,
    type Certificate,
  } from './network';
  let {
    listing,
    row,
    target,
    problem,
    onsave,
    onimport,
    onclose,
  }: {
    listing: NetworkListing;
    /** The profile to edit, as it was when the form opened. */
    row?: NetworkRow;
    /** What the next save replaces. A failed one can have stored the profile. */
    target?: { id: string; revision: string };
    /** Of the file chosen instead. */
    problem?: string;
    /** Resolves to an error, or to nothing when the page closes the form. */
    onsave: (
      body: SaveVpn,
      options?: { reconnect: boolean; onLaunch: boolean },
    ) => Promise<string | undefined>;
    /** Choose an .ovpn file instead. */
    onimport: () => void;
    onclose: () => void;
  } = $props();
  const uid = $props.id();

  // A refresh of the list must not change what is typed.
  const old = untrack(() => row);
  const spec = old?.profile.spec;
  const openvpn = spec?.openvpn;
  const kind: NetworkSpec['kind'] = openvpn ? 'openvpn' : 'openconnect';
  const needs = openvpn?.needs ?? spec?.needs ?? [];
  const linux = untrack(() => onLinux(listing));
  const startRouting = openvpn && shownRouting(openvpn.routing, linux);
  let server = $state(spec?.gateway ?? ''),
    protocol = $state(spec?.protocol ?? ''),
    username = $state(spec?.username ?? ''),
    password = $state(''),
    passphrase = $state(''),
    remember = $state(!!old?.savedPassword),
    name = $state(spec?.name ?? ''),
    group = $state(spec?.group ?? ''),
    os = $state(spec?.os ?? ''),
    routing = $state<string>(startRouting ?? 'all'),
    reconnect = $state(old?.options?.reconnect ?? true),
    onLaunch = $state(old?.options?.onLaunch ?? false),
    certificate = $state.raw<Certificate>(),
    key = $state.raw<Certificate>(),
    removeCertificate = $state(false),
    fileError = $state('');
  let form = $state<HTMLFormElement>(),
    advanced = $state<HTMLDetailsElement>();
  let submitted = $state(false),
    busy = $state<'save' | 'connect'>(),
    // From the server, until something is typed.
    refused = $state<{ field?: string; text: string }>();

  const reason = $derived(rememberReason(listing));
  const setup = $derived(setupOf(listing, kind));
  const off = $derived(!!setup?.startsWith(VPN_OFF));
  const byFile = $derived(protocol === 'openvpn');
  const other = $derived(
    listing.rows.find(
      (r) => r.options?.onLaunch && r.profile.id !== target?.id,
    ),
  );
  const stored = $derived(needs.length > 0 && !removeCertificate);
  const askPassphrase = $derived(
    certificate
      ? certificate.encrypted || !!key?.encrypted
      : stored && needs.some((need) => need === 'key' || need === 'pkcs12'),
  );
  const checks = $derived({
    server: openvpn
      ? undefined
      : !server.trim()
        ? ERRORS.server
        : validServer(server.trim())
          ? undefined
          : ERRORS.badServer,
    type: openvpn || protocol ? undefined : ERRORS.type,
    username: checkUsername(username),
    password: checkSecret(password),
    passphrase: checkSecret(passphrase),
    certificate:
      certificate && !certificate.certificate ? ERRORS.certificate : undefined,
    key:
      certificate?.certificate && !certificate.key && !key?.key
        ? ERRORS.key
        : undefined,
    name: checkName(name, listing.rows, target?.id),
    group: checkGroup(group),
  });
  type FieldName = keyof typeof checks;
  const errors = $derived.by(() => {
    const shown: Partial<Record<FieldName, string>> = submitted
      ? { ...checks }
      : {};
    if (refused?.field) shown[refused.field as FieldName] ??= refused.text;
    if (fileError) shown.certificate = fileError;
    return shown;
  });

  async function pick(file: File, part: 'certificate' | 'key') {
    fileError = '';
    try {
      const read = await readCertificate(file);
      if (part === 'key') key = read;
      else {
        certificate = read;
        if (read.key) key = undefined;
      }
    } catch (e) {
      fileError = e instanceof Error ? e.message : ERRORS.certificate;
    }
  }
  async function submit(connect: boolean) {
    if (busy || byFile) return;
    submitted = true;
    refused = undefined;
    if (!target && listing.rows.length + (listing.unreadable || 0) >= 64) {
      refused = { text: ERRORS.full };
      return;
    }
    if (Object.values(checks).some(Boolean) || fileError) {
      if ((checks.name || checks.group) && advanced) advanced.open = true;
      await tick();
      focusInvalid(form);
      return;
    }
    // A typed secret goes along only where it is used.
    const secrets = connect || (remember && !reason);
    const next: NetworkSpec = openvpn
      ? {
          name: name.trim(),
          kind,
          username: username.trim(),
          openvpn: {
            ...openvpn,
            routing:
              routing === startRouting
                ? openvpn.routing
                : (routing as VpnRouting),
          },
        }
      : {
          name: name.trim(),
          kind,
          gateway: server.trim(),
          protocol,
          username: username.trim(),
          group: group.trim(),
          os,
          needs: spec?.needs ?? [],
        };
    const changed =
      reconnect !== (old?.options?.reconnect ?? true) ||
      onLaunch !== (old?.options?.onLaunch ?? false);
    busy = connect ? 'connect' : 'save';
    const error = await onsave(
      {
        ...target,
        spec: next,
        ...(certificate && {
          certificate: {
            files: [certificate, ...(key && !certificate.key ? [key] : [])].map(
              ({ name, data }) => ({ name, data }),
            ),
          },
        }),
        ...(removeCertificate && !certificate && { removeCertificate: true }),
        ...(secrets && password && { password }),
        ...(secrets && passphrase && askPassphrase && { passphrase }),
        remember: remember && !reason,
        connect,
      },
      changed && !off ? { reconnect, onLaunch } : undefined,
    );
    busy = undefined;
    if (error === undefined) return;
    refused = formError(error);
    if (['name', 'group'].includes(refused.field ?? '') && advanced)
      advanced.open = true;
    await tick();
    focusInvalid(form);
  }
</script>

<Dialog
  open
  size="md"
  title={old ? `Edit ${spec?.name}` : 'Add VPN'}
  busy={!!busy}
  {onclose}
>
  <form
    bind:this={form}
    id="{uid}-form"
    class="network-form"
    autocomplete="off"
    novalidate
    onsubmit={(event) => {
      event.preventDefault();
      void submit(!setup);
    }}
    oninput={() => (refused = undefined)}
  >
    {#if setup}<Banner tone="info">{setup}</Banner>{/if}
    {#if openvpn}
      <p class="fact">{vpnCaption({ ...spec!, username: '' })}</p>
      <div>
        <Button size="sm" disabled={!!busy} onclick={onimport}>
          Import a new file…
        </Button>
      </div>
      <Field label="Name" error={errors.name}>
        {#snippet children(control)}
          <TextInput {...control} mono={false} bind:value={name} />
        {/snippet}
      </Field>
    {:else}
      <Field label="Server" error={errors.server}>
        {#snippet children(control)}
          <TextInput
            {...control}
            placeholder="vpn.example.com"
            bind:value={server}
          />
        {/snippet}
      </Field>
      <Field label="Type" error={errors.type}>
        {#snippet children(control)}
          <Select
            {...control}
            placeholder="Choose the VPN type"
            options={[
              ...PROTOCOLS,
              ...(old
                ? []
                : [{ value: 'openvpn', label: 'OpenVPN — import a file' }]),
            ]}
            bind:value={protocol}
          />
        {/snippet}
      </Field>
    {/if}
    {#if byFile}
      <Banner tone="info">
        An OpenVPN profile comes as a file from your provider.
        {#snippet actions()}
          <Button size="sm" onclick={onimport}>Choose .ovpn file…</Button>
        {/snippet}
      </Banner>
    {/if}
    <SignIn
      bind:username
      bind:password
      bind:passphrase
      bind:remember
      saved={!!(old?.savedPassword || old?.savedPassphrase)}
      askPassword={!openvpn || openvpn.password}
      {askPassphrase}
      passwordHint={old?.savedPassword
        ? 'A password is saved on this device. Leave this empty to keep it.'
        : undefined}
      passphraseHint={old?.savedPassphrase && !certificate
        ? 'A passphrase is saved on this device. Leave this empty to keep it.'
        : 'Only if the private key is protected.'}
      {reason}
      {errors}
    >
      {#if !openvpn}
        <Field
          label="Client certificate"
          optional
          hint={old && needs.length && !certificate
            ? removeCertificate
              ? 'The certificate is removed when you save.'
              : old.missing?.length
                ? 'This VPN needs a certificate that is not on this device.'
                : 'A certificate is stored on this device.'
            : 'One PEM or PKCS#12 file.'}
          error={errors.certificate}
        >
          {#snippet children(control)}
            <FilePick
              id={control.id}
              describedby={control.describedby}
              invalid={control.invalid}
              label="Client certificate"
              accept=".pem,.crt,.cer,.p12,.pfx,.key"
              name={certificate?.name}
              onpick={(file) => pick(file, 'certificate')}
              onremove={() => (certificate = key = undefined)}
            />
          {/snippet}
        </Field>
        {#if certificate?.certificate && !certificate.key}
          <Field label="Private key file" error={errors.key}>
            {#snippet children(control)}
              <FilePick
                id={control.id}
                describedby={control.describedby}
                invalid={control.invalid}
                label="Private key file"
                accept=".pem,.key"
                name={key?.name}
                onpick={(file) => pick(file, 'key')}
                onremove={() => (key = undefined)}
              />
            {/snippet}
          </Field>
        {/if}
        {#if needs.length && !certificate}
          <Checkbox
            label="Remove the client certificate"
            bind:checked={removeCertificate}
          />
        {/if}
      {/if}
    </SignIn>
    {#if openvpn}
      <Field label="Traffic" hint={ROUTING_HINT}>
        {#snippet children(control)}
          <RadioGroup
            id={control.id}
            describedby={control.describedby}
            label="Traffic"
            options={routingChoices(linux)}
            bind:value={routing}
          />
        {/snippet}
      </Field>
    {/if}
    <details bind:this={advanced}>
      <summary>Advanced</summary>
      <div class="network-form">
        {#if !openvpn}
          <Field
            label="Name"
            optional
            hint="The server address, if you leave it empty."
            error={errors.name}
          >
            {#snippet children(control)}
              <TextInput {...control} mono={false} bind:value={name} />
            {/snippet}
          </Field>
          <Field label="Group or gateway" optional error={errors.group}>
            {#snippet children(control)}
              <TextInput {...control} bind:value={group} />
            {/snippet}
          </Field>
          <Field
            label="Reported system"
            hint="Some servers only accept certain systems."
          >
            {#snippet children(control)}
              <Select {...control} options={SYSTEMS} bind:value={os} />
            {/snippet}
          </Field>
        {/if}
        <Checkbox
          label="Reconnect automatically"
          disabled={off}
          bind:checked={reconnect}
        />
        <Checkbox
          label="Connect when rs-termix starts"
          hint={onLaunch && other
            ? `Replaces ${other.profile.spec.name}`
            : undefined}
          disabled={off}
          bind:checked={onLaunch}
        />
      </div>
    </details>
    {#if problem}<Banner tone="bad">{problem}</Banner>{/if}
    {#if refused && !refused.field}
      <Banner tone="bad">{refused.text}</Banner>
    {/if}
  </form>
  {#snippet footer()}
    <Button disabled={!!busy} onclick={onclose}>Cancel</Button>
    <Button
      type={setup ? 'submit' : 'button'}
      form={setup ? `${uid}-form` : undefined}
      busy={busy === 'save'}
      disabled={!!busy && busy !== 'save'}
      reason={byFile && !busy ? 'Choose the .ovpn file first.' : undefined}
      onclick={setup ? undefined : () => submit(false)}
    >
      Save
    </Button>
    <Button
      variant="primary"
      type="submit"
      form="{uid}-form"
      busy={busy === 'connect'}
      disabled={!!busy && busy !== 'connect' ? true : undefined}
      reason={(setup ?? undefined) ||
        (byFile ? 'Choose the .ovpn file first.' : undefined)}
    >
      Save & Connect
    </Button>
  {/snippet}
</Dialog>

<style>
  .network-form {
    display: flex;
    flex-direction: column;
    gap: var(--s-5);
    margin: 0;
  }
  .fact {
    margin: 0;
    overflow-wrap: anywhere;
    font-family: var(--font-mono);
  }
  summary {
    min-height: var(--hit);
    color: var(--c-text-2);
    cursor: pointer;
  }
  details > .network-form {
    padding-top: var(--s-4);
  }
</style>
