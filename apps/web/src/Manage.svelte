<script lang="ts" module>
  // The open editors by tab id, so that the shell can ask one before it closes
  // its tab. Nothing that was typed is kept here.
  const guards = new Map<string, (proceed: () => void) => boolean>();
  // While one editor is discarded, which can bring up the next one's question.
  let answering = false;

  /**
   * True when unsaved changes in that tab hold up a close: the editor asks, and
   * calls `proceed` if they are to be discarded.
   */
  export function guardEditor(tabId: string, proceed: () => void) {
    return guards.get(tabId)?.(proceed) ?? false;
  }
</script>

<script lang="ts">
  import type { Api } from './transport';
  import { flushSync, onDestroy, tick, untrack } from 'svelte';
  import { Ellipsis } from '@lucide/svelte';
  import type {
    AuthPreference,
    Host,
    HostWrite,
    NewHost,
    PageState,
    SaveResult,
    SshEngine,
  } from './types';
  import { sshCause, type Request, type SshCause } from './ssh';
  import SshActions from './SshActions.svelte';
  import { focusPane } from './shell/areas';
  import { keyType } from './hosts/key-type';
  import {
    Banner,
    Button,
    Checkbox,
    ConfirmDialog,
    Field,
    Menu,
    RadioGroup,
    Select,
    TextInput,
    type MenuItem,
  } from './lib';
  let {
    tabId,
    draft,
    stored,
    onreload,
    editing,
    busy,
    keyring,
    api,
    onsave,
    onsaved,
    onforget,
    oncancel,
    onstate,
  }: {
    tabId: string;
    draft: NewHost & Partial<Host>;
    /** The saved host now. Missing if it was deleted. */
    stored?: Host;
    /** Makes the saved host the draft. */
    onreload: () => void;
    editing: boolean;
    busy: boolean;
    keyring: boolean;
    api: Api;
    onsave: (h: HostWrite) => Promise<SaveResult>;
    onsaved: (host: Host, connect: boolean) => void;
    onforget: (kind: 'password' | 'passphrase') => Promise<void>;
    oncancel: () => void;
    /** For the shell's question before the page is left. */
    onstate: (state: PageState) => void;
  } = $props();
  // Several editors are mounted at once, so their ids differ.
  const uid = $props.id();
  function request<T>(url: string, options?: RequestInit) {
    return api.request<T>(url, options);
  }
  let name = $state(untrack(() => draft.name)),
    address = $state(untrack(() => draft.address)),
    username = $state(untrack(() => draft.username)),
    port = $state(untrack(() => String(draft.port))),
    folder = $state(untrack(() => draft.folder)),
    tags = $state(untrack(() => draft.tags.join(', '))),
    pinned = $state(untrack(() => draft.pinned));
  type Method = 'key' | 'password' | 'ask';
  // What the saved settings mean in the three choices of this form.
  const savedMethod = (): Method =>
    draft.auth === 'key' || draft.auth === 'password'
      ? draft.auth
      : draft.auth !== 'agent' && draft.hasPrivateKey
        ? 'key'
        : 'ask';
  let method = $state<Method>(untrack(savedMethod)),
    agentOnly = $state(untrack(() => draft.auth === 'agent')),
    keyOnly = $state(untrack(() => draft.auth === 'key')),
    sshEngine = $state<SshEngine>(untrack(() => draft.sshEngine ?? 'builtin')),
    password = $state(''),
    passphrase = $state(''),
    remember = $state(false),
    passphraseError = $state(''),
    errors = $state<Record<string, string>>({}),
    saveError = $state(''),
    working = $state(false),
    test = $state<({ ok: boolean; text: string } & SshCause) | null>(null);
  let privateKey = $state('');
  let removePrivateKey = $state(false);
  let keyError = $state('');
  let keyReading = $state(false);
  let keyInput = $state<HTMLInputElement>();
  let dropping = $state(false);
  let keyRead = 0;
  function resetKey() {
    keyRead++;
    keyReading = false;
    privateKey = '';
    removePrivateKey = false;
    keyError = '';
    if (keyInput) keyInput.value = '';
  }
  function clearSecrets() {
    resetKey();
    password = '';
    passphrase = '';
    remember = false;
  }
  // The tab was closed or given another form.
  let gone = false;
  onDestroy(() => {
    gone = true;
    clearSecrets();
  });
  function acceptKey(value: string) {
    keyReading = false;
    if (!value.trim() || new TextEncoder().encode(value).length > 65536) {
      keyError = 'Choose a private key up to 64 KiB.';
      return;
    }
    privateKey = value;
    removePrivateKey = false;
    keyError = '';
    passphraseError = '';
    delete errors.key;
  }
  async function readKey(file: File | undefined) {
    const read = ++keyRead;
    if (!file) {
      keyReading = false;
      return;
    }
    keyReading = true;
    if (file.size > 65536) {
      keyError = 'Choose a private key up to 64 KiB.';
    } else {
      try {
        const value = await file.text();
        if (read === keyRead) acceptKey(value);
      } catch {
        if (read === keyRead) keyError = 'Could not read the private key file.';
      }
    }
    if (read === keyRead) {
      keyReading = false;
      if (keyInput) keyInput.value = '';
    }
  }
  function dropKey(event: DragEvent) {
    event.preventDefault();
    dropping = false;
    if (busy) return;
    const file = event.dataTransfer?.files[0];
    if (file) void readKey(file);
    else {
      keyRead++;
      acceptKey(event.dataTransfer?.getData('text/plain') ?? '');
    }
  }
  // A file dropped beside the key zone must not be opened by the browser.
  function keepFiles(element: HTMLElement) {
    const keep = (event: DragEvent) => {
      if (event.dataTransfer?.types.includes('Files')) event.preventDefault();
    };
    element.addEventListener('dragover', keep);
    element.addEventListener('drop', keep);
    return () => {
      element.removeEventListener('dragover', keep);
      element.removeEventListener('drop', keep);
    };
  }
  function removeKey() {
    keyRead++;
    keyReading = false;
    privateKey = '';
    removePrivateKey = !!draft.hasPrivateKey;
    keyError = '';
  }
  // "Organize" opens for a host that already has one of these.
  // Decided once: a later save or "Forget saved password" must not close a
  // group the user opened. The editor is recreated for another host.
  let optionalOpen = $state(
    untrack(
      () =>
        !!(draft.folder || draft.tags.length || draft.pinned) ||
        (!!draft.name && draft.name !== draft.address),
    ),
  );
  const hasKey = $derived(
    !!privateKey || (!!draft.hasPrivateKey && !removePrivateKey),
  );
  const moved = $derived(
    editing &&
      (address.trim() !== draft.address ||
        username.trim() !== draft.username ||
        Number(port) !== draft.port),
  );
  const tagList = () => [
    ...new Set(
      tags
        .split(',')
        .map((t) => t.trim())
        .filter(Boolean),
    ),
  ];
  // Switching to "Ask" means nothing stored may answer for the user.
  const dropStored = $derived(
    editing && method === 'ask' && !agentOnly && method !== savedMethod(),
  );
  function write(): HostWrite {
    // "Private key" stays `auto`, so a server can still ask for a code or a
    // password after the key. An attached key is tried first either way.
    const preference: AuthPreference =
      method === 'ask'
        ? agentOnly
          ? 'agent'
          : 'auto'
        : method === 'key'
          ? keyOnly
            ? 'key'
            : 'auto'
          : method;
    const chosen =
      method !== savedMethod() ||
      (method === 'ask' && agentOnly !== (draft.auth === 'agent')) ||
      (method === 'key' && keyOnly !== (draft.auth === 'key'));
    const secret = method === 'password' ? password : '';
    const unlock = method === 'key' && hasKey ? passphrase : '';
    return {
      name: name.trim() || address.trim(),
      address: address.trim(),
      username: username.trim(),
      port: Number(port),
      folder: folder.trim(),
      tags: tagList(),
      pinned,
      // An unchanged choice keeps the stored setting.
      ...(chosen && (editing || preference !== 'auto')
        ? { auth: preference }
        : {}),
      ...(sshEngine !== (draft.sshEngine ?? 'builtin') ? { sshEngine } : {}),
      ...(method === 'key' && privateKey
        ? { privateKey }
        : removePrivateKey || (dropStored && draft.hasPrivateKey)
          ? { removePrivateKey: true }
          : {}),
      ...(dropStored ? { forgetSaved: true } : {}),
      ...(secret ? { password: secret } : {}),
      ...(unlock ? { passphrase: unlock } : {}),
      ...((secret || unlock) && keyring ? { remember } : {}),
    };
  }
  // Whether the saved host already is what the form shows.
  function unchanged(value: HostWrite) {
    const fields = [
      'name',
      'address',
      'username',
      'port',
      'folder',
      'pinned',
    ] as const;
    const extra = Object.keys(value).filter(
      (key) => !(fields as readonly string[]).includes(key) && key !== 'tags',
    );
    return (
      !extra.length &&
      fields.every((key) => value[key] === draft[key]) &&
      value.tags.join('\n') === draft.tags.join('\n')
    );
  }
  function validate() {
    const next: Record<string, string> = {};
    if (!address.trim()) next.address = 'Enter the server address.';
    if (!username.trim()) next.username = 'Enter the username.';
    const number = Number(port);
    if (!Number.isInteger(number) || number < 1 || number > 65535)
      next.port = 'Use a port from 1 to 65535.';
    if (
      method === 'key' &&
      savedMethod() !== 'key' &&
      !hasKey &&
      !removePrivateKey
    )
      next.key = 'Paste or choose a private key, or pick another option.';
    errors = next;
    return !Object.keys(next).length;
  }
  // What the form shows, without its secrets: only whether there are any.
  const snapshot = () =>
    JSON.stringify([
      name,
      address,
      username,
      String(port),
      folder,
      tags,
      pinned,
      method,
      agentOnly,
      keyOnly,
      sshEngine,
      !!privateKey,
      removePrivateKey,
      !!password,
      !!passphrase,
    ]);
  let baseline = $state(untrack(snapshot));
  const dirty = $derived(snapshot() !== baseline);
  $effect(() => onstate({ uploading: false, dirty }));
  const hostName = $derived(
    draft.name || name.trim() || address.trim() || 'the new host',
  );
  // What to do if the changes may go.
  let discard = $state.raw<(() => void) | null>(null);
  let leaving = false;
  // A question that takes the place of another one is guarded, so the second
  // click of a double click cannot answer it unseen.
  let follows = $state(false);
  function ask(proceed: () => void) {
    if (leaving || !dirty) return false;
    follows = answering;
    discard = () => {
      discard = null;
      leaving = true;
      clearSecrets();
      answering = true;
      try {
        proceed();
      } finally {
        answering = false;
      }
    };
    return true;
  }
  const id = untrack(() => tabId);
  guards.set(id, ask);
  onDestroy(() => {
    if (guards.get(id) === ask) guards.delete(id);
  });
  // What this form would overwrite if the host changed somewhere else.
  const profile = (host: NewHost & Partial<Host>) =>
    JSON.stringify([
      host.name,
      host.address,
      host.port,
      host.username,
      host.folder,
      host.tags,
      host.pinned,
      host.auth ?? 'auto',
      host.sshEngine ?? 'builtin',
      !!host.hasPrivateKey,
    ]);
  const changed = $derived(!!stored && profile(stored) !== profile(draft));
  // Puts a saved host into the form.
  function adopt(host: NewHost & Partial<Host>) {
    clearSecrets();
    name = host.name;
    address = host.address;
    username = host.username;
    port = String(host.port);
    folder = host.folder;
    tags = host.tags.join(', ');
    pinned = host.pinned;
    sshEngine = host.sshEngine ?? 'builtin';
    method = savedMethod();
    agentOnly = draft.auth === 'agent';
    keyOnly = draft.auth === 'key';
    errors = {};
    passphraseError = '';
    saveError = '';
    test = null;
    baseline = snapshot();
  }
  function reload() {
    onreload();
    adopt(draft);
  }
  // Without changes of its own the form just follows the saved host.
  $effect(() => {
    if (changed && !dirty && !busy && !working && !keyReading) untrack(reload);
  });
  function askReload() {
    follows = false;
    discard = () => {
      discard = null;
      reload();
    };
  }
  // The dialog gives the focus back to what had it, which can be another tab.
  async function keep() {
    discard = null;
    await tick();
    if (document.activeElement?.matches('[role="tab"][aria-selected="false"]'))
      focusPane(id);
  }
  function cancel() {
    if (ask(oncancel)) return;
    clearSecrets();
    oncancel();
  }
  let form: HTMLFormElement;
  function ready() {
    if (busy || working || keyReading || badKey) return false;
    flushSync();
    if (validate()) return true;
    const field = {
      address: 'host-address',
      username: 'host-username',
      port: 'host-port',
      key: 'private-key-paste',
    }[Object.keys(errors)[0]];
    form.querySelector<HTMLElement>(`#${uid}-${field}`)?.focus();
    return false;
  }
  async function persist(value: HostWrite) {
    test = null;
    passphraseError = '';
    saveError = '';
    const result = await onsave(value);
    if (result.host) {
      adopt(result.host);
      return result.host;
    }
    if (result.code === 'bad-passphrase') {
      passphraseError = result.error;
      requestAnimationFrame(() =>
        document.getElementById(`${uid}-host-passphrase`)?.focus(),
      );
    } else saveError = result.error ?? '';
    return null;
  }
  async function save(connect: boolean) {
    if (!ready()) return;
    working = true;
    try {
      const host = await persist(write());
      // A form that was discarded meanwhile closes and connects nothing.
      if (host && !gone) onsaved(host, connect);
    } finally {
      working = false;
    }
  }
  async function testConnection() {
    if (!ready()) return;
    working = true;
    try {
      const value = write();
      // The test uses what is saved, so save any change first.
      const host =
        editing && draft.id && unchanged(value)
          ? (draft as Host)
          : await persist(value);
      if (!host || gone) return;
      test = null;
      const report = await request<{
        elapsedMs: number;
        method: string;
        reused: boolean;
      }>('/api/ssh', {
        method: 'POST',
        body: JSON.stringify({
          action: 'test',
          hostId: host.id,
          expected: {
            address: host.address,
            port: host.port,
            username: host.username,
          },
        }),
      });
      test = {
        ok: true,
        text: report.reused
          ? `Connection works. It is already open, signed in with ${report.method}.`
          : `Connected in ${report.elapsedMs} ms. Signed in with ${report.method}.`,
      };
    } catch (e) {
      test = {
        ok: false,
        text: e instanceof Error ? e.message : 'Could not test the connection.',
        ...sshCause(e),
      };
    } finally {
      working = false;
    }
  }
  // A rejected key only matters while a key is what signs in.
  const badKey = $derived(method === 'key' && !!keyError);
  const blocked = $derived(busy || working || keyReading || badKey);
  const testReason = $derived(
    sshEngine === 'system' ? 'The test uses the built-in engine' : undefined,
  );
  const more = (): MenuItem[] => [
    {
      label: 'Test connection',
      disabled: blocked || undefined,
      reason: testReason,
      run: testConnection,
    },
    { label: 'Save', disabled: blocked, run: () => void save(false) },
    { label: 'Cancel', disabled: busy, run: cancel },
  ];
  async function forget(kind: 'password' | 'passphrase') {
    test = null;
    try {
      await onforget(kind);
    } catch (e) {
      test = {
        ok: false,
        text: e instanceof Error ? e.message : 'Could not forget it.',
      };
    }
  }
</script>

<div class="manage" {@attach keepFiles}>
  <header class="heading">
    <h1>{editing ? 'Edit host' : 'Add host'}</h1>
  </header>
  {#if editing && !stored}
    <div class="stale">
      <Banner tone="warn">
        This host was deleted. Saving it here will fail.
      </Banner>
    </div>
  {:else if changed && dirty}
    <div class="stale">
      <Banner tone="warn">
        This host was changed elsewhere. Saving replaces those changes with what
        this form shows.
        <Button size="sm" disabled={blocked} onclick={askReload}>
          Load saved host
        </Button>
      </Banner>
    </div>
  {/if}
  <form
    bind:this={form}
    aria-label="Host details"
    novalidate
    onsubmit={(event) => {
      event.preventDefault();
      void save(true);
    }}
  >
    <div class="editor-scroll">
      <div class="content">
        <Field
          label="Address / IP"
          id="{uid}-host-address"
          required
          error={errors.address}
        >
          {#snippet children(control)}
            <TextInput
              {...control}
              aria-label="Address / IP"
              placeholder="192.168.1.100 or server.example.com"
              maxlength={253}
              oninput={() => delete errors.address}
              bind:value={address}
            />
          {/snippet}
        </Field>
        <div class="endpoint">
          <Field
            label="Username"
            id="{uid}-host-username"
            required
            error={errors.username}
          >
            {#snippet children(control)}
              <TextInput
                {...control}
                aria-label="Username"
                placeholder="root"
                maxlength={128}
                oninput={() => delete errors.username}
                bind:value={username}
              />
            {/snippet}
          </Field>
          <Field label="Port" id="{uid}-host-port" required error={errors.port}>
            {#snippet children(control)}
              <TextInput
                {...control}
                aria-label="Port"
                type="number"
                min="1"
                max="65535"
                oninput={() => delete errors.port}
                bind:value={port}
              />
            {/snippet}
          </Field>
        </div>

        <section aria-labelledby="{uid}-auth-heading">
          <h2 id="{uid}-auth-heading">Authentication</h2>
          <RadioGroup
            label="Authentication"
            layout="row"
            options={[
              { value: 'key', label: 'Private key' },
              { value: 'password', label: 'Password' },
              { value: 'ask', label: 'Ask every time / agent' },
            ]}
            bind:value={() => method, (value) => (method = value as Method)}
          />
          {#if method === 'key'}
            <!-- The file button and the paste field are the keyboard way. -->
            <div
              class={['key-zone', { dropping, bad: keyError || errors.key }]}
              role="group"
              aria-label="Private key"
              ondragover={(event) => {
                event.preventDefault();
                dropping = true;
              }}
              ondragleave={(event) => {
                if (!event.currentTarget.contains(event.relatedTarget as Node))
                  dropping = false;
              }}
              ondrop={dropKey}
            >
              <p class="key-state" role="status">
                {keyReading
                  ? 'Reading private key…'
                  : privateKey
                    ? 'New private key attached'
                    : removePrivateKey
                      ? 'Private key will be removed'
                      : draft.hasPrivateKey && moved
                        ? 'Changing the server, username or port will remove the existing key'
                        : draft.hasPrivateKey
                          ? 'Private key attached'
                          : 'No private key attached'}
              </p>
              {#if privateKey}<p class="muted">
                  Detected: {keyType(privateKey)}
                </p>{/if}
              <p class="muted">
                Drop a PEM or OpenSSH key here, up to 64 KiB. Keys stay on the
                machine running rs-termix and are excluded from sync.
              </p>
              <div class="key-actions">
                <label class="key-file">
                  Choose key file<input
                    bind:this={keyInput}
                    type="file"
                    aria-label="Choose private key file"
                    onchange={(event) =>
                      readKey(event.currentTarget.files?.[0])}
                    disabled={busy}
                  />
                </label>
                {#if hasKey}<Button disabled={busy} onclick={removeKey}>
                    Remove key
                  </Button>{/if}
                {#if privateKey || removePrivateKey || keyError}<Button
                    disabled={busy}
                    onclick={resetKey}
                  >
                    {draft.hasPrivateKey ? 'Keep existing key' : 'Clear key'}
                  </Button>{/if}
              </div>
              <!-- Not the kit's input: it must never hold what is typed. -->
              <input
                id="{uid}-private-key-paste"
                class="paste"
                aria-label="Paste private key"
                aria-invalid={!!(keyError || errors.key)}
                aria-describedby={[
                  errors.key && `${uid}-private-key-error`,
                  keyError && `${uid}-private-key-read-error`,
                ]
                  .filter(Boolean)
                  .join(' ') || undefined}
                type="password"
                autocomplete="new-password"
                placeholder="Or paste the key here. It is not shown."
                value=""
                disabled={busy}
                onpaste={(event) => {
                  event.preventDefault();
                  keyRead++;
                  acceptKey(event.clipboardData?.getData('text/plain') ?? '');
                }}
                oninput={(event) => {
                  event.currentTarget.value = '';
                }}
              />
              {#if keyError}<p
                  id="{uid}-private-key-read-error"
                  class="problem"
                  role="alert"
                >
                  {keyError}
                </p>{/if}
              {#if errors.key}<p
                  id="{uid}-private-key-error"
                  class="problem"
                  role="alert"
                >
                  {errors.key}
                </p>{/if}
            </div>
            {#if hasKey}
              <Field
                label="Key passphrase"
                id="{uid}-host-passphrase"
                optional
                error={passphraseError}
              >
                {#snippet children(control)}
                  <TextInput
                    {...control}
                    type="password"
                    reveal={false}
                    aria-label="Key passphrase"
                    maxlength={1024}
                    oninput={() => (passphraseError = '')}
                    bind:value={passphrase}
                  />
                {/snippet}
              </Field>
            {/if}
          {:else if method === 'password'}
            <Field label="Password" id="{uid}-host-password">
              {#snippet children(control)}
                <TextInput
                  {...control}
                  type="password"
                  reveal={false}
                  autocomplete="new-password"
                  maxlength={1024}
                  placeholder="Leave empty to be asked when connecting"
                  bind:value={password}
                />
              {/snippet}
            </Field>
          {:else}
            <p class="muted">
              {agentOnly
                ? 'Tries only the SSH agent, then shows any questions the server asks.'
                : 'Tries your SSH agent and the keys in ~/.ssh, then asks for what the server needs.'}
            </p>
            {#if dropStored}<Banner tone="warn">
                Saving removes any attached private key, password and passphrase
                held for this host on this device.
              </Banner>{/if}
          {/if}
          {#if draft.savedPassword}<div class="saved">
              <p>A password is saved on this device.</p>
              <Button size="sm" onclick={() => forget('password')}>
                Forget saved password
              </Button>
            </div>{/if}
          {#if draft.savedPassphrase}<div class="saved">
              <p>A passphrase is saved on this device.</p>
              <Button size="sm" onclick={() => forget('passphrase')}>
                Forget saved passphrase
              </Button>
            </div>{/if}
          {#if method === 'password' || (method === 'key' && hasKey)}
            {#if keyring}
              <Checkbox
                label="Remember on this device"
                bind:checked={remember}
              />
            {:else}
              <p class="muted">
                This computer has no system keyring, so it is kept only until
                rs-termix stops.
              </p>
            {/if}
          {/if}
          <details>
            <summary>Advanced</summary>
            <div class="group">
              <Field label="SSH engine" id="{uid}-host-engine">
                {#snippet children(control)}
                  <Select
                    {...control}
                    options={[
                      { value: 'builtin', label: 'Built in' },
                      { value: 'system', label: 'System OpenSSH' },
                    ]}
                    bind:value={
                      () => sshEngine,
                      (value) => (sshEngine = value as SshEngine)
                    }
                  />
                {/snippet}
              </Field>
              {#if sshEngine === 'system'}<p class="muted">
                  System OpenSSH asks in the terminal and does not use saved
                  passwords.
                </p>{/if}
              {#if method === 'key'}<Checkbox
                  label="Use only this key (never ask for a password or code)"
                  bind:checked={keyOnly}
                />{/if}
              {#if method === 'ask'}<Checkbox
                  label="Use only the SSH agent"
                  bind:checked={agentOnly}
                />{/if}
            </div>
          </details>
        </section>

        <details class="organize" bind:open={optionalOpen}>
          <summary>Organize · name, folder, tags, pin</summary>
          <div class="group">
            <Field
              label="Friendly name"
              id="{uid}-host-name"
              hint="Uses the address when left blank."
            >
              {#snippet children(control)}
                <TextInput
                  {...control}
                  placeholder="Production server"
                  maxlength={256}
                  bind:value={name}
                />
              {/snippet}
            </Field>
            <div class="pair">
              <Field
                label="Folder"
                id="{uid}-host-folder"
                hint="Use / to create nested folders."
              >
                {#snippet children(control)}
                  <TextInput
                    {...control}
                    placeholder="Production"
                    maxlength={4096}
                    bind:value={folder}
                  />
                {/snippet}
              </Field>
              <Field
                label="Tags"
                id="{uid}-host-tags"
                hint="Separate tags with commas."
              >
                {#snippet children(control)}
                  <TextInput
                    {...control}
                    placeholder="linux, production"
                    bind:value={tags}
                  />
                {/snippet}
              </Field>
            </div>
            <Checkbox
              id="{uid}-host-pinned"
              label="Pin host"
              hint="Keep this host easy to find with the pinned filter."
              bind:checked={pinned}
            />
          </div>
        </details>
      </div>
    </div>
    {#if saveError || test}
      <div class="results">
        {#if saveError}<Banner tone="bad" title="Could not save the host.">
            {saveError}
          </Banner>{/if}
        {#if test}<Banner tone={test.ok ? 'ok' : 'bad'}>
            {test.text}
            {#if !test.ok}<SshActions
                code={test.code}
                hostKey={test.hostKey}
                disabled={busy || working || !!testReason}
                onsignin={testConnection}
                onretry={testConnection}
              />{/if}
          </Banner>{/if}
      </div>
    {/if}
    <footer class="editor-footer">
      {#if moved}
        <p role="alert" class="moved">
          Changing this destination removes its saved folders and local scripts.
        </p>
      {/if}
      <span class="wide test">
        <Button
          title="Saves changes, then signs in without opening a terminal"
          disabled={blocked || undefined}
          reason={testReason}
          onclick={testConnection}
        >
          Test connection
        </Button>
      </span>
      <span class="wide">
        <Button disabled={busy} onclick={cancel}>Cancel</Button>
        <Button disabled={blocked} onclick={() => save(false)}>Save</Button>
      </span>
      <span class="narrow">
        <Menu label="More actions" items={more}>
          {#snippet trigger(props)}
            <Button {...props} iconOnly icon={Ellipsis} label="More actions" />
          {/snippet}
        </Menu>
      </span>
      <span class="primary-action">
        <Button
          type="submit"
          variant="primary"
          disabled={working || keyReading || badKey}
          {busy}
          busyLabel="Saving…"
        >
          {keyReading ? 'Reading key…' : 'Save & Connect'}
        </Button>
      </span>
    </footer>
  </form>
</div>

{#if discard}
  <ConfirmDialog
    open
    title={`Discard changes to ${hostName}?`}
    body="What you changed here has not been saved."
    verb="Discard changes"
    guard={follows}
    onconfirm={discard}
    oncancel={keep}
  />
{/if}

<style>
  .stale {
    padding: var(--s-4) var(--s-5) 0;
  }
  .manage {
    display: flex;
    flex-direction: column;
    height: 100%;
    min-height: 0;
    background: var(--c-bg);
    color: var(--c-text);
    font: var(--fw-body) var(--fs-body) / var(--lh-body) var(--font-mono);
    container: host-editor / inline-size;
  }
  .heading {
    display: flex;
    align-items: center;
    flex: none;
    min-height: var(--bar-tabs);
    padding: 0 var(--inset);
    border-bottom: var(--border-width) solid var(--c-line);
  }
  h1 {
    margin: 0;
    font: var(--fw-title) var(--fs-title) / var(--lh-title) var(--font-mono);
  }
  h2 {
    margin: 0;
    font: var(--fw-strong) var(--fs-strong) / var(--lh-strong) var(--font-mono);
  }
  form {
    display: flex;
    flex-direction: column;
    flex: 1;
    min-width: 0;
    min-height: 0;
  }
  .editor-scroll {
    flex: 1;
    min-height: 0;
    overflow: auto;
  }
  .content,
  section,
  .group {
    display: flex;
    flex-direction: column;
    gap: var(--s-5);
    min-width: 0;
  }
  .content {
    box-sizing: border-box;
    max-width: 40rem;
    padding: var(--inset);
    gap: var(--s-6);
  }
  .endpoint {
    display: grid;
    grid-template-columns: minmax(0, 1fr) 7rem;
    align-items: start;
    gap: var(--s-5);
  }
  .pair {
    display: grid;
    grid-template-columns: repeat(auto-fit, minmax(12rem, 1fr));
    align-items: start;
    gap: var(--s-5);
  }
  section {
    padding-top: var(--s-5);
    border-top: var(--border-width) solid var(--c-line);
  }
  summary {
    min-height: var(--hit);
    cursor: pointer;
    line-height: var(--hit);
  }
  summary:focus-visible {
    outline: var(--ring-width) solid var(--c-ring);
    outline-offset: var(--ring-offset);
  }
  .group {
    padding-top: var(--s-4);
  }
  .organize {
    border-top: var(--border-width) solid var(--c-line);
    padding-top: var(--s-4);
  }
  p {
    margin: 0;
    overflow-wrap: anywhere;
  }
  .muted {
    color: var(--c-text-2);
    font: var(--fw-caption) var(--fs-caption) / var(--lh-caption)
      var(--font-prose);
  }
  .problem {
    color: var(--c-bad);
    font: var(--fw-caption) var(--fs-caption) / var(--lh-caption)
      var(--font-prose);
  }
  .key-zone {
    display: flex;
    flex-direction: column;
    gap: var(--s-4);
    min-width: 0;
    padding: var(--s-5);
    border: var(--border-width) dashed var(--c-control);
    border-radius: var(--r-2);
    background: var(--c-panel);
  }
  .key-zone.dropping {
    border-color: var(--c-accent);
    background: var(--c-selected);
  }
  .key-zone.bad {
    border-color: var(--c-bad);
  }
  .key-actions,
  .saved {
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    gap: var(--s-4);
  }
  .key-file {
    position: relative;
    display: inline-flex;
    align-items: center;
    box-sizing: border-box;
    min-height: max(var(--h-md), var(--hit));
    margin: 0;
    padding: 0 var(--s-5);
    border: var(--border-width) solid var(--c-line-strong);
    border-radius: var(--r-2);
    background: var(--c-raised);
    color: var(--c-text);
    font: inherit;
    cursor: pointer;
  }
  .key-file:hover {
    background: var(--c-hover);
  }
  .key-file:focus-within {
    outline: var(--ring-width) solid var(--c-ring);
    outline-offset: var(--ring-offset);
  }
  .key-file input {
    position: absolute;
    inset: 0;
    width: 100%;
    height: 100%;
    opacity: 0;
    cursor: pointer;
  }
  .paste {
    box-sizing: border-box;
    width: 100%;
    min-width: 0;
    min-height: max(var(--h-md), var(--hit));
    margin: 0;
    padding: var(--s-2) var(--s-4);
    border: var(--border-width) solid var(--c-control);
    border-radius: var(--r-2);
    background: var(--c-raised);
    color: var(--c-text);
    font: var(--fw-body) var(--fs-input) / var(--lh-body) var(--font-mono);
  }
  .paste::placeholder {
    color: var(--c-text-3);
  }
  .paste:focus-visible {
    outline: var(--ring-width) solid var(--c-ring);
    outline-offset: var(--ring-offset);
  }
  .results {
    display: flex;
    flex-direction: column;
    flex: none;
    gap: var(--s-4);
    max-height: 40%;
    overflow: auto;
    padding: var(--s-4) var(--inset);
  }
  .editor-footer {
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    flex: none;
    gap: var(--s-4);
    padding: var(--s-4) var(--inset);
    border-top: var(--border-width) solid var(--c-line);
    background: var(--c-bar);
  }
  .moved {
    flex: 1 0 100%;
    color: var(--c-warn);
  }
  .wide {
    display: flex;
    gap: var(--s-4);
  }
  .test {
    margin-right: auto;
  }
  .narrow {
    display: none;
  }
  .primary-action {
    display: flex;
    flex-direction: column;
  }
  @container host-editor (max-width: 480px) {
    .wide {
      display: none;
    }
    .narrow {
      display: flex;
    }
    .primary-action {
      flex: 1;
    }
  }
</style>
