<script lang="ts">
  // One text file, over the list. The draft lives only here.
  import { onDestroy, onMount, tick, untrack } from 'svelte';
  import Banner from '../lib/Banner.svelte';
  import Button from '../lib/Button.svelte';
  import ConfirmDialog from '../lib/ConfirmDialog.svelte';
  import Dialog from '../lib/Dialog.svelte';
  import Field from '../lib/Field.svelte';
  import Select from '../lib/Select.svelte';
  import TextArea from '../lib/TextArea.svelte';
  import TextInput from '../lib/TextInput.svelte';
  import { toast } from '../lib/toast.svelte';
  import type { Api } from '../transport';
  import type { Host } from '../types';
  import {
    badName,
    call,
    failure,
    join,
    lastName,
    parent,
    shown,
    shownPath,
    type Failure,
    type Newline,
    type Opened,
  } from './api';

  let {
    api,
    host,
    opened,
    usable,
    off,
    onclose,
    onsaved,
    ondirty,
    onfailed,
    onterminal,
  }: {
    api: Api;
    host: Host;
    opened: Opened;
    /** False: the profile is gone or changed, and nothing can be saved. */
    usable: boolean;
    /** Why nothing can be saved for now, though the profile is as it was. */
    off?: string;
    onclose: () => void;
    onsaved: (path: string) => void;
    ondirty: (dirty: boolean) => void;
    /** A failure that may need a question about the connection. */
    onfailed: (error: Failure) => void;
    onterminal?: (folder: string) => void;
  } = $props();

  let file = $state.raw(untrack(() => opened));
  let text = $state(untrack(() => opened.text)),
    newline = $state<Newline>(untrack(() => opened.newline)),
    saved = $state.raw(
      untrack(() => ({ text: opened.text, newline: opened.newline })),
    ),
    wrap = $state(true),
    busy = $state(false),
    problem = $state.raw<Failure>(),
    conflict = $state(false),
    discarding = $state(false),
    copy = $state<{ name: string; error: string }>();
  let area = $state<HTMLTextAreaElement>(),
    root = $state<HTMLElement>();

  const name = $derived(shown(lastName(file.path)));
  const dirty = $derived(text !== saved.text || newline !== saved.newline);
  const readonly = $derived(file.writable === false);
  const choose = 'Choose LF or CRLF line ends first.';
  $effect(() => {
    const now = dirty;
    untrack(() => ondirty(now));
  });
  let dead = false;
  onDestroy(() => {
    dead = true;
    ondirty(false);
  });
  onMount(() => void tick().then(() => area?.focus()));

  function fail(e: unknown) {
    if (dead) return;
    problem = failure(e);
    onfailed(problem);
  }
  const write = (path: string, draft: string, revision: string) =>
    call<{ revision: string }>(api, host, {
      action: 'saveText',
      path,
      text: draft,
      revision,
      newline,
      encoding: file.encoding,
    });
  function done(path: string, draft: string, revision: string) {
    file = { ...file, path, revision, writable: true };
    saved = { text: draft, newline };
    problem = undefined;
    onsaved(path);
  }
  async function save(revision = file.revision) {
    if (busy || !usable || readonly || newline === 'mixed') return;
    busy = true;
    conflict = false;
    const path = file.path,
      draft = text;
    try {
      const reply = await write(path, draft, revision);
      if (!dead) done(path, draft, reply.revision);
    } catch (e) {
      fail(e);
      conflict = !dead && failure(e).code === 'file-changed';
    } finally {
      busy = false;
    }
  }
  const read = () =>
    call<Opened>(api, host, { action: 'readText', path: file.path });
  async function reload() {
    if (busy) return;
    busy = true;
    conflict = false;
    try {
      const next = await read();
      if (dead) return;
      file = next;
      text = next.text;
      newline = next.newline;
      saved = { text: next.text, newline: next.newline };
      problem = undefined;
    } catch (e) {
      fail(e);
    } finally {
      busy = false;
    }
  }
  /** Over the version that is there now. */
  async function overwrite() {
    if (busy) return;
    busy = true;
    conflict = false;
    let revision: string | undefined;
    try {
      revision = (await read()).revision;
    } catch (e) {
      // Removed meanwhile: the save makes it anew.
      if (failure(e).code === 'not-found') revision = '';
      else fail(e);
    } finally {
      busy = false;
    }
    if (revision !== undefined && !dead) await save(revision);
  }

  async function copyText() {
    try {
      await navigator.clipboard.writeText(text);
      toast({ text: 'Text copied', tone: 'ok' });
    } catch {
      toast({
        text: 'Could not copy. Select the text and copy it.',
        tone: 'bad',
      });
    }
  }
  function askCopy() {
    conflict = false;
    const last = lastName(file.path);
    const dot = last.lastIndexOf('.');
    copy = {
      name:
        dot > 0
          ? `${last.slice(0, dot)} (copy)${last.slice(dot)}`
          : `${last} (copy)`,
      error: '',
    };
  }
  async function saveCopy() {
    if (!copy || busy || !usable || newline === 'mixed') return;
    copy.error = badName(copy.name) ?? '';
    if (copy.error) return;
    const path = join(parent(file.path), copy.name),
      draft = text;
    busy = true;
    try {
      const reply = await write(path, draft, '');
      if (dead) return;
      copy = undefined;
      done(path, draft, reply.revision);
    } catch (e) {
      if (dead || !copy) return;
      const error = failure(e);
      copy.error =
        error.code === 'exists'
          ? `A file named ${shown(copy.name)} already exists.`
          : error.message;
      onfailed(error);
    } finally {
      busy = false;
    }
  }

  function close() {
    if (busy) return;
    if (dirty) discarding = true;
    else onclose();
  }
  function keys(event: KeyboardEvent) {
    const save_ =
      (event.ctrlKey || event.metaKey) && event.key.toLowerCase() === 's';
    const at = document.activeElement;
    if (!save_ || !root?.offsetParent) return;
    if (at !== document.body && !root.contains(at)) return;
    // Never the browser's "Save page".
    event.preventDefault();
    if (!event.repeat && dirty && !copy && !conflict && !discarding)
      void save();
  }
</script>

<svelte:window onkeydown={keys} />

<div
  class="editor"
  role="region"
  aria-label="Editor"
  data-keys
  bind:this={root}
>
  <div class="bar">
    <code title={shownPath(file.path)}>{shownPath(file.path)}</code>
    <span class="note">
      {file.encoding === 'utf-8-bom' ? 'UTF-8 with BOM' : 'UTF-8'}
    </span>
    {#if file.newline === 'mixed'}
      <div class="ends">
        <Select
          size="sm"
          aria-label="Line ends"
          options={[
            ...(saved.newline === 'mixed'
              ? [{ value: 'mixed', label: 'Mixed line ends' }]
              : []),
            { value: 'lf', label: 'LF' },
            { value: 'crlf', label: 'CRLF' },
          ]}
          bind:value={() => newline, (value) => (newline = value as Newline)}
        />
      </div>
    {:else}
      <span class="note">{newline.toUpperCase()}</span>
    {/if}
    {#if dirty}<span class="note">Not saved</span>{/if}
    <Button
      size="sm"
      variant="primary"
      {busy}
      disabled={!dirty ||
        !usable ||
        readonly ||
        newline === 'mixed' ||
        undefined}
      reason={off ??
        (readonly
          ? 'This file cannot be changed.'
          : newline === 'mixed'
            ? choose
            : undefined)}
      onclick={() => void save()}
    >
      Save
    </Button>
    <Button size="sm" pressed={wrap} onclick={() => (wrap = !wrap)}>
      Wrap
    </Button>
    <Button size="sm" disabled={busy} onclick={close}>Close</Button>
  </div>
  {#if off}
    <Banner tone="warn">
      {off} Nothing can be saved until rs-termix is started with --enable-terminal.
      Your text stays here.
      {#snippet actions()}
        <Button size="sm" onclick={() => void copyText()}>Copy text</Button>
      {/snippet}
    </Banner>
  {:else if !usable}
    <Banner tone="bad">
      This profile changed or was removed. Copy your text before closing.
    </Banner>
  {/if}
  {#if readonly}
    <Banner tone="warn">
      You cannot change this file as {host.username}.
      {#snippet actions()}
        <Button size="sm" reason={off} onclick={askCopy}>Save a copy…</Button>
        {#if onterminal}
          <Button size="sm" onclick={() => onterminal(parent(file.path))}>
            Open terminal here
          </Button>
        {/if}
      {/snippet}
    </Banner>
  {/if}
  {#if problem}
    <Banner tone="bad" ondismiss={() => (problem = undefined)}>
      {problem.message}
      {#snippet actions()}
        <Button size="sm" reason={off} onclick={() => void save()}>
          Retry
        </Button>
        <Button size="sm" reason={off} onclick={askCopy}>Save a copy…</Button>
      {/snippet}
    </Banner>
  {/if}
  <div class="text">
    <TextArea
      bind:value={text}
      bind:ref={area}
      {wrap}
      {readonly}
      aria-label="File contents"
    />
  </div>
</div>

<Dialog
  open={conflict}
  title="This file changed on the server after you opened it."
  backdrop={false}
  guard
  onclose={() => (conflict = false)}
>
  <p>Saving would overwrite those changes.</p>
  {#snippet footer({ armed, deliberate })}
    <Button data-autofocus="" onclick={() => (conflict = false)}>Cancel</Button>
    <Button
      disabled={!armed || undefined}
      onclick={(event) => deliberate(event) && void reload()}
    >
      Reload
    </Button>
    <Button
      disabled={!armed || undefined}
      onclick={(event) => deliberate(event) && askCopy()}
    >
      Save as copy
    </Button>
    <Button
      variant="danger"
      disabled={!armed || undefined}
      onclick={(event) => deliberate(event) && void overwrite()}
    >
      Overwrite
    </Button>
  {/snippet}
</Dialog>

<Dialog
  open={!!copy}
  title="Save a copy"
  {busy}
  onclose={() => (copy = undefined)}
>
  {#if copy}
    <Field label="Name" error={copy.error}>
      {#snippet children(control)}
        <TextInput
          {...control}
          bind:value={
            () => copy?.name ?? '', (value) => copy && (copy.name = value)
          }
          onenter={() => void saveCopy()}
        />
      {/snippet}
    </Field>
  {/if}
  {#snippet footer()}
    <Button disabled={busy} onclick={() => (copy = undefined)}>Cancel</Button>
    <Button
      variant="primary"
      {busy}
      reason={off ?? (newline === 'mixed' ? choose : undefined)}
      onclick={() => void saveCopy()}
    >
      Save copy
    </Button>
  {/snippet}
</Dialog>

<ConfirmDialog
  open={discarding}
  title="Discard changes to {name}?"
  body="What you typed has not been saved."
  verb="Discard changes"
  cancel="Keep editing"
  onconfirm={onclose}
  oncancel={() => (discarding = false)}
/>

<style>
  .editor {
    display: flex;
    flex-direction: column;
    gap: var(--s-4);
    flex: 1;
    min-width: 0;
    min-height: 16rem;
  }
  .bar {
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    gap: var(--s-4);
  }
  .bar code {
    flex: 1 1 12rem;
    min-width: 0;
    overflow-wrap: anywhere;
  }
  .note {
    color: var(--c-text-2);
    font-size: var(--fs-caption);
  }
  .ends {
    width: 11rem;
  }
  p {
    margin: 0;
  }
  .text {
    flex: 1;
    min-height: 8rem;
  }
  .text :global(.ui-area.ui-area) {
    height: 100%;
    resize: none;
  }
</style>
