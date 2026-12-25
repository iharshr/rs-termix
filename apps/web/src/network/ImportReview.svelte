<script lang="ts">
  import { tick, untrack } from 'svelte';
  import {
    Banner,
    Button,
    Checkbox,
    Dialog,
    Field,
    RadioGroup,
    TextInput,
  } from '../lib';
  import type {
    ImportFiles,
    ImportLine,
    NetworkListing,
    NetworkRow,
    SaveVpn,
    VpnImport,
    VpnRouting,
  } from '../types';
  import FilePick from './FilePick.svelte';
  import SignIn from './SignIn.svelte';
  import {
    checkName,
    checkSecret,
    checkUsername,
    ERRORS,
    focusInvalid,
    formError,
    isUnchecked,
    MATERIAL,
    message,
    needsPassphrase,
    onLinux,
    readData,
    rememberReason,
    ROUTING_HINT,
    routingChoices,
    setupOf,
    shownRouting,
  } from './network';
  let {
    listing,
    first,
    files: given,
    row,
    target,
    add = false,
    onread,
    onsave,
    onadd,
    onclose,
  }: {
    listing: NetworkListing;
    /** What the server found in the file. */
    first: VpnImport;
    files: ImportFiles;
    /** The profile that gets this file. */
    row?: NetworkRow;
    target?: { id: string; revision: string };
    /** Only fills what the profile lacks on this device. */
    add?: boolean;
    onread: (files: ImportFiles) => Promise<VpnImport>;
    onsave: (body: SaveVpn) => Promise<string | undefined>;
    onadd: (files: ImportFiles) => Promise<string | undefined>;
    onclose: () => void;
  } = $props();
  const uid = $props.id();

  const start = untrack(() => ({ first, given, row }));
  const before = start.row?.profile.spec;
  let reply = $state.raw(start.first),
    files = $state.raw(start.given);
  let name = $state(before?.name ?? start.first.name),
    username = $state(before?.username || start.first.username || ''),
    password = $state(''),
    passphrase = $state(''),
    remember = $state(!!start.row?.savedPassword),
    // What is shown is what gets saved: Linux cannot leave it to the server.
    routing = $state<string>(
      shownRouting(
        start.first.openvpn.routing,
        untrack(() => onLinux(listing)),
      ),
    ),
    required = $state(true),
    skip = $state(false);
  let form = $state<HTMLFormElement>();
  let submitted = $state(false),
    reading = $state(false),
    busy = $state<'save' | 'connect'>(),
    problem = $state(''),
    refused = $state<{ field?: string; text: string }>();

  const review = $derived(reply.review);
  const linux = $derived(onLinux(listing));
  const reason = $derived(rememberReason(listing));
  const setup = $derived(setupOf(listing, 'openvpn'));
  type Needed = { fileName: string; label: string; optional: boolean };
  const wanted = (from: VpnImport): Needed[] => [
    ...from.review.missing.map(({ material, fileName }) => ({
      fileName,
      label: MATERIAL[material] ?? material,
      optional: false,
    })),
    // It holds the username and password, which can be typed instead.
    ...(from.review.signInFile
      ? [
          {
            fileName: from.review.signInFile,
            label: 'Username and password',
            optional: true,
          },
        ]
      : []),
  ];
  // A file that was added stays in the list, so that it can be changed.
  let needed = $state.raw(untrack(() => wanted(reply)));
  const added = (fileName: string) =>
    files.files.some((file) => file.name === fileName);
  const blocked = $derived(
    reading
      ? 'Reading the file…'
      : review.missing.length
        ? 'Add the files it needs first.'
        : review.problems.length
          ? 'This file cannot be used because of its problems.'
          : review.unknown.length && !skip && !add
            ? 'Tick “Save without these settings” first.'
            : undefined,
  );
  const askPassphrase = $derived(needsPassphrase(reply));
  const checks = $derived({
    name: name.trim() ? checkName(name, listing.rows, target?.id) : undefined,
    username: checkUsername(username),
    password: checkSecret(password),
    passphrase: checkSecret(passphrase),
  });
  const errors = $derived.by(() => {
    const shown: Partial<typeof checks> = submitted ? { ...checks } : {};
    if (refused?.field)
      shown[refused.field as keyof typeof checks] = refused.text;
    return shown;
  });

  async function attach(chosen: File[], fileName?: string) {
    if (reading || busy) return;
    problem = '';
    reading = true;
    try {
      const read = await Promise.all(
        chosen.map((file) => readData(file, fileName ?? file.name)),
      );
      const next = {
        ...files,
        files: [
          ...files.files.filter(
            (old) => !read.some((r) => r.name === old.name),
          ),
          ...read,
        ],
      };
      const latest = await onread(next);
      files = next;
      reply = latest;
      if (!username && latest.username) username = latest.username;
      needed = [
        ...needed,
        ...wanted(latest).filter(
          (n) => !needed.some((old) => old.fileName === n.fileName),
        ),
      ];
    } catch (e) {
      problem = message(e);
    } finally {
      reading = false;
    }
  }
  async function submit(connect: boolean) {
    if (busy || blocked) return;
    submitted = true;
    refused = undefined;
    if (add) {
      busy = 'save';
      const error = await onadd(files);
      busy = undefined;
      if (error !== undefined) refused = { text: error };
      return;
    }
    if (!target && listing.rows.length + (listing.unreadable || 0) >= 64) {
      refused = { text: ERRORS.full };
      return;
    }
    if (Object.values(checks).some(Boolean)) {
      await tick();
      focusInvalid(form);
      return;
    }
    const secrets = connect || (remember && !reason);
    busy = connect ? 'connect' : 'save';
    const error = await onsave({
      ...target,
      spec: {
        name: name.trim(),
        kind: 'openvpn',
        username: username.trim(),
        openvpn: {
          ...reply.openvpn,
          routing: routing as VpnRouting,
          unchecked: !required && review.warnings.some(isUnchecked),
        },
      },
      import: { ...files, skipUnknown: skip },
      ...(secrets && password && { password }),
      ...(secrets && passphrase && askPassphrase && { passphrase }),
      remember: remember && !reason,
      connect,
    });
    busy = undefined;
    if (error === undefined) return;
    refused = formError(error);
    await tick();
    focusInvalid(form);
  }
  function drop(event: DragEvent) {
    // The page behind would read it as another profile.
    event.preventDefault();
    event.stopPropagation();
    const dropped = [...(event.dataTransfer?.files ?? [])];
    if (dropped.length) void attach(dropped);
  }
</script>

{#snippet lines(title: string, list: ImportLine[])}
  <h3>{title}</h3>
  {@render items(list)}
{/snippet}
{#snippet items(list: ImportLine[])}
  <ul>
    {#each list as { line, directive, text }}
      <li>
        {#if line}Line {line}{/if}
        <code>{directive}</code>
        <span>{text}</span>
      </li>
    {/each}
  </ul>
{/snippet}

<Dialog
  open
  size="md"
  title={add
    ? `Add files for ${before?.name}`
    : before
      ? `Replace the file of ${before.name}`
      : 'Import VPN'}
  busy={!!busy}
  {onclose}
  ondrop={drop}
  ondragover={(event) => event.preventDefault()}
>
  <form
    bind:this={form}
    id="{uid}-form"
    class="review"
    autocomplete="off"
    novalidate
    onsubmit={(event) => {
      event.preventDefault();
      void submit(!setup && !add);
    }}
    oninput={() => (refused = undefined)}
  >
    {#if setup && !add}<Banner tone="info">{setup}</Banner>{/if}
    {#if !add}
      <Field label="Name" error={errors.name}>
        {#snippet children(control)}
          <TextInput {...control} mono={false} bind:value={name} />
        {/snippet}
      </Field>
    {/if}
    <dl>
      <dt>{review.servers.length === 1 ? 'Server' : 'Servers'}</dt>
      <dd>
        {#each review.servers as server}<div>{server}</div>{:else}None{/each}
      </dd>
      {#if review.signIn.length}
        <dt>Signs in with</dt>
        <dd>{review.signIn.join(', ')}</dd>
      {/if}
    </dl>

    {#if needed.length}
      <section aria-labelledby="{uid}-needed">
        <h3 id="{uid}-needed">Needs these files</h3>
        {#each needed as { fileName, label, optional } (fileName)}
          <div class="needed">
            <span>
              {label}: <code>{fileName}</code>{optional ? ' (optional)' : ''}
            </span>
            <FilePick
              label={fileName}
              name={added(fileName) ? 'Added' : undefined}
              disabled={reading || !!busy}
              onpick={(file) => attach([file], fileName)}
            />
          </div>
        {/each}
      </section>
    {/if}
    {#if problem}<Banner tone="bad">{problem}</Banner>{/if}

    {#if review.problems.length}
      <section class="bad" role="alert">
        {@render lines('This file cannot be used', review.problems)}
      </section>
    {/if}
    {#if !add}
      {#each review.warnings as warning}
        <Banner tone="warn">
          {warning}
          {#if isUnchecked(warning)}
            <Checkbox
              label="Require a server certificate"
              bind:checked={required}
            />
          {/if}
        </Banner>
      {/each}
      {#if review.unknown.length}
        <section>
          {@render lines('Unknown settings', review.unknown)}
          <Checkbox label="Save without these settings" bind:checked={skip} />
        </section>
      {/if}
      {#if review.refused.length}
        <section>{@render lines('Refused', review.refused)}</section>
      {/if}
      {#if review.ignored.length}
        <details>
          <summary>Ignored lines ({review.ignored.length})</summary>
          {@render items(review.ignored)}
        </details>
      {/if}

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
      <!-- The first entry repeats the choice above. -->
      {#if review.routing.length > 1}
        <ul class="routes">
          {#each review.routing.slice(1) as route}<li>{route}</li>{/each}
        </ul>
      {/if}

      <SignIn
        bind:username
        bind:password
        bind:passphrase
        bind:remember
        saved={!!(row?.savedPassword || row?.savedPassphrase)}
        askPassword={reply.openvpn.password}
        {askPassphrase}
        passwordHint={reply.hasPassword
          ? 'The file contains a password. Leave this empty to use it.'
          : undefined}
        passphraseHint="Only if the private key is protected."
        {reason}
        {errors}
      />
    {/if}
    {#if refused && !refused.field}
      <Banner tone="bad">{refused.text}</Banner>
    {/if}
  </form>
  {#snippet footer()}
    <Button disabled={!!busy} onclick={onclose}>Cancel</Button>
    {#if add}
      <Button
        variant="primary"
        type="submit"
        form="{uid}-form"
        busy={!!busy}
        reason={blocked}
      >
        Add files
      </Button>
    {:else}
      <Button
        type={setup ? 'submit' : 'button'}
        form={setup ? `${uid}-form` : undefined}
        busy={busy === 'save'}
        disabled={busy === 'connect' ? true : undefined}
        reason={busy ? undefined : blocked}
        onclick={setup ? undefined : () => submit(false)}
      >
        Save
      </Button>
      <Button
        variant="primary"
        type="submit"
        form="{uid}-form"
        busy={busy === 'connect'}
        disabled={busy === 'save' ? true : undefined}
        reason={busy ? undefined : (blocked ?? setup ?? undefined)}
      >
        Save & Connect
      </Button>
    {/if}
  {/snippet}
</Dialog>

<style>
  .review,
  section,
  details {
    display: flex;
    flex-direction: column;
    gap: var(--s-5);
    min-width: 0;
    margin: 0;
  }
  section,
  details {
    gap: var(--s-3);
  }
  h3 {
    margin: 0;
    font: var(--fw-strong) var(--fs-strong) / var(--lh-strong) var(--font-mono);
  }
  .bad h3 {
    color: var(--c-bad);
  }
  dl {
    display: grid;
    grid-template-columns: auto minmax(0, 1fr);
    gap: var(--s-2) var(--s-5);
    margin: 0;
  }
  dt {
    color: var(--c-text-2);
  }
  dd {
    margin: 0;
    overflow-wrap: anywhere;
  }
  ul {
    display: flex;
    flex-direction: column;
    gap: var(--s-3);
    margin: 0;
    padding: 0;
    list-style: none;
  }
  li {
    overflow-wrap: anywhere;
    color: var(--c-text-2);
  }
  li > code {
    color: var(--c-text);
  }
  li > span {
    display: block;
  }
  .needed {
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    justify-content: space-between;
    gap: var(--s-2) var(--s-5);
    overflow-wrap: anywhere;
  }
  code {
    font-family: var(--font-mono);
  }
  .routes {
    font-family: var(--font-mono);
  }
  summary {
    min-height: var(--hit);
    color: var(--c-text-2);
    cursor: pointer;
  }
</style>
