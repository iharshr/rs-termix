<script lang="ts">
  import { tick, untrack } from 'svelte';
  import { Banner, Button, Dialog, Field, Select, TextInput } from '../lib';
  import type { Host, NetworkListing, NetworkRow, NetworkSpec } from '../types';
  import {
    checkName,
    ERRORS,
    focusInvalid,
    formError,
    validHost,
  } from './network';
  let {
    listing,
    hosts,
    row,
    onsave,
    onclose,
  }: {
    listing: NetworkListing;
    hosts: Host[];
    row?: NetworkRow;
    onsave: (spec: NetworkSpec) => Promise<string | undefined>;
    onclose: () => void;
  } = $props();
  const uid = $props.id();
  const spec = untrack(() => row?.profile.spec);
  let name = $state(spec?.name ?? ''),
    kind = $state<string>(spec?.kind ?? 'local'),
    hostId = $state(
      untrack(() =>
        spec
          ? (hosts.find(
              (h) =>
                h.id === spec.host?.id &&
                h.address === spec.host.address &&
                h.port === spec.host.port &&
                h.username === spec.host.username,
            )?.id ?? '')
          : (hosts[0]?.id ?? ''),
      ),
    ),
    listenPort = $state(String(spec?.listenPort || 8080)),
    target = $state(spec?.target ?? ''),
    targetPort = $state(String(spec?.targetPort || 80));
  let form = $state<HTMLFormElement>();
  let submitted = $state(false),
    busy = $state(false),
    refused = $state<{ field?: string; text: string }>();
  const port = (text: string) =>
    /^\d{1,5}$/.test(text) && Number(text) > 0 && Number(text) <= 65535
      ? undefined
      : 'Use a port from 1 to 65535.';
  const checks = $derived({
    name: name.trim()
      ? checkName(name, listing.rows, row?.profile.id)
      : 'Enter a name.',
    host: hosts.some((h) => h.id === hostId)
      ? undefined
      : hosts.length
        ? 'Choose a saved SSH host.'
        : 'Save an SSH host first.',
    listenPort: port(listenPort),
    target:
      kind === 'dynamic' || validHost(target.trim())
        ? undefined
        : 'Enter the host name or IP address of the target.',
    targetPort: kind === 'dynamic' ? undefined : port(targetPort),
  });
  const errors = $derived.by(() => {
    const shown: Partial<typeof checks> = submitted ? { ...checks } : {};
    if (refused?.field === 'name') shown.name ??= refused.text;
    return shown;
  });
  async function submit() {
    if (busy) return;
    submitted = true;
    refused = undefined;
    const host = hosts.find((h) => h.id === hostId);
    if (!row && listing.rows.length + (listing.unreadable || 0) >= 64) {
      refused = { text: ERRORS.full };
      return;
    }
    if (!host || Object.values(checks).some(Boolean)) {
      await tick();
      focusInvalid(form);
      return;
    }
    busy = true;
    const error = await onsave({
      name: name.trim(),
      kind: kind as NetworkSpec['kind'],
      host: {
        id: host.id,
        address: host.address,
        username: host.username,
        port: host.port,
      },
      listenPort: Number(listenPort),
      ...(kind !== 'dynamic' && {
        target: target.trim(),
        targetPort: Number(targetPort),
      }),
    });
    busy = false;
    if (error !== undefined)
      refused = error.includes('Stop the connection before')
        ? { text: 'Stop this tunnel before changing it.' }
        : formError(error);
  }
</script>

<Dialog
  open
  size="md"
  title={row ? `Edit ${spec?.name}` : 'Add tunnel'}
  {busy}
  {onclose}
>
  <form
    bind:this={form}
    id="{uid}-form"
    autocomplete="off"
    novalidate
    onsubmit={(event) => {
      event.preventDefault();
      void submit();
    }}
    oninput={() => (refused = undefined)}
  >
    <Field label="Name" error={errors.name}>
      {#snippet children(control)}
        <TextInput {...control} mono={false} bind:value={name} />
      {/snippet}
    </Field>
    <Field label="Type">
      {#snippet children(control)}
        <Select
          {...control}
          options={[
            { value: 'local', label: 'Local forwarding' },
            { value: 'remote', label: 'Remote forwarding' },
            { value: 'dynamic', label: 'SOCKS proxy' },
          ]}
          bind:value={kind}
        />
      {/snippet}
    </Field>
    <Field label="SSH host" error={errors.host}>
      {#snippet children(control)}
        <Select
          {...control}
          placeholder={hosts.length ? 'Choose a host' : 'No saved hosts'}
          options={hosts.map((h) => ({
            value: h.id,
            label: `${h.name} · ${h.username}@${h.address}:${h.port}`,
          }))}
          bind:value={hostId}
        />
      {/snippet}
    </Field>
    <Field
      label="Listening port"
      hint={kind === 'remote'
        ? 'On the SSH server. Its GatewayPorts setting can expose the port to others.'
        : 'On 127.0.0.1 of the computer running rs-termix.'}
      error={errors.listenPort}
    >
      {#snippet children(control)}
        <TextInput {...control} inputmode="numeric" bind:value={listenPort} />
      {/snippet}
    </Field>
    {#if kind !== 'dynamic'}
      <Field label="Target host" error={errors.target}>
        {#snippet children(control)}
          <TextInput {...control} bind:value={target} />
        {/snippet}
      </Field>
      <Field label="Target port" error={errors.targetPort}>
        {#snippet children(control)}
          <TextInput {...control} inputmode="numeric" bind:value={targetPort} />
        {/snippet}
      </Field>
    {/if}
    {#if refused && !refused.field}
      <Banner tone="bad">{refused.text}</Banner>
    {/if}
  </form>
  {#snippet footer()}
    <Button disabled={busy} onclick={onclose}>Cancel</Button>
    <Button variant="primary" type="submit" form="{uid}-form" {busy}>
      Save
    </Button>
  {/snippet}
</Dialog>

<style>
  form {
    display: flex;
    flex-direction: column;
    gap: var(--s-5);
    margin: 0;
  }
</style>
