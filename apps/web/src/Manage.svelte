<script lang="ts">
  import { flushSync, onDestroy, untrack } from 'svelte';
  import { Search, Server, Terminal, Settings2, Pin, X } from '@lucide/svelte';
  import type {
    AuthPreference,
    Host,
    HostWrite,
    NewHost,
    SaveResult,
    SshEngine,
  } from './types';
  import { sshCause, type Request, type SshCause } from './ssh';
  import SshActions from './SshActions.svelte';
  let {
    draft,
    editing,
    busy,
    keyring,
    request,
    onsave,
    onsaved,
    onforget,
    oncancel,
  }: {
    draft: NewHost & Partial<Host>;
    editing: boolean;
    busy: boolean;
    keyring: boolean;
    request: Request;
    onsave: (h: HostWrite) => Promise<SaveResult>;
    onsaved: (host: Host, connect: boolean) => void;
    onforget: (kind: 'password' | 'passphrase') => Promise<void>;
    oncancel: () => void;
  } = $props();
  let name = $state(untrack(() => draft.name)),
    address = $state(untrack(() => draft.address)),
    username = $state(untrack(() => draft.username)),
    port = $state(untrack(() => draft.port)),
    folder = $state(untrack(() => draft.folder)),
    tags = $state(untrack(() => draft.tags.join(', '))),
    pinned = $state(untrack(() => draft.pinned));
  let search = $state(''),
    active = $state('general');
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
    working = $state(false),
    test = $state<({ ok: boolean; text: string } & SshCause) | null>(null);
  let privateKey = $state('');
  let removePrivateKey = $state(false);
  let keyError = $state('');
  let keyReading = $state(false);
  let keyInput = $state<HTMLInputElement>();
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
  onDestroy(clearSecrets);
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
  async function chooseKey(e: Event) {
    const file = (e.currentTarget as HTMLInputElement).files?.[0];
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
  // Opened for a host that already has one of these, or when searched for.
  // Decided once: a later save or "Forget saved password" must not close a
  // group the user opened. The editor is recreated for another host.
  let optionalOpen = $state(
    untrack(
      () =>
        !!(draft.folder || draft.tags.length || draft.pinned) ||
        (!!draft.name && draft.name !== draft.address),
    ),
  );
  $effect(() => {
    if (
      search &&
      'friendly name folder group tags pinned'.includes(search.toLowerCase())
    )
      optionalOpen = true;
  });
  let general: HTMLElement, ssh: HTMLElement;
  let showGeneral = $derived(
    !search ||
      'connection details address ip friendly name folder group tags pinned'.includes(
        search.toLowerCase(),
      ),
  );
  let showSsh = $derived(
    !search ||
      'ssh connection protocol port username authentication private key identity password passphrase remember agent engine advanced'.includes(
        search.toLowerCase(),
      ),
  );
  function jump(section: string) {
    search = '';
    active = section;
    requestAnimationFrame(() => {
      (section === 'general' ? general : ssh)?.scrollIntoView({
        block: 'start',
        behavior: 'smooth',
      });
    });
  }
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
  let form: HTMLFormElement;
  // Reveal the fields before focusing one that is wrong.
  function ready() {
    if (busy || working || keyReading || keyError) return false;
    flushSync(() => {
      search = '';
    });
    if (validate()) return true;
    const field = {
      address: '#host-address',
      username: '#host-username',
      port: '#host-port',
      key: '#private-key-paste',
    }[Object.keys(errors)[0]];
    form.querySelector<HTMLElement>(field!)?.focus();
    return false;
  }
  async function persist(value: HostWrite) {
    test = null;
    passphraseError = '';
    const result = await onsave(value);
    if (result.host) {
      clearSecrets();
      name = result.host.name;
      address = result.host.address;
      username = result.host.username;
      method = savedMethod();
      agentOnly = draft.auth === 'agent';
      keyOnly = draft.auth === 'key';
      return result.host;
    }
    if (result.code === 'bad-passphrase') {
      passphraseError = result.error;
      requestAnimationFrame(() =>
        document.getElementById('host-passphrase')?.focus(),
      );
    }
    return null;
  }
  async function save(connect: boolean) {
    if (!ready()) return;
    working = true;
    try {
      const host = await persist(write());
      if (host) onsaved(host, connect);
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
      if (!host) return;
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

<div class="manage">
  <header class="manage-heading">
    <Server size={16} />
    <h1>Manage</h1>
    <span class="divider"></span><span class="editing-label">
      {editing ? 'EDIT HOST' : 'NEW HOST'}
    </span>
  </header>
  <div class="manage-body">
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
        <div class="editor-content">
          <div class="editor-tools">
            <nav class="section-nav" aria-label="Host settings sections">
              <button
                type="button"
                class={{ current: active === 'general' }}
                onclick={() => jump('general')}
              >
                <Settings2 size={14} />General
              </button>
              <button
                type="button"
                class={{ current: active === 'ssh' }}
                onclick={() => jump('ssh')}
              >
                <Terminal size={14} />SSH connection
              </button>
            </nav>
            <div class="settings-search">
              <Search size={14} /><input
                aria-label="Search settings"
                placeholder="Search settings…"
                bind:value={search}
                onkeydown={(event) => {
                  if (event.key === 'Enter') event.preventDefault();
                }}
              />{#if search}<button
                  type="button"
                  aria-label="Clear settings search"
                  onclick={() => (search = '')}
                >
                  <X size={13} />
                </button>{/if}
            </div>
          </div>
          <section
            class={{ hidden: !showGeneral }}
            bind:this={general}
            aria-labelledby="general-heading"
          >
            <h2 id="general-heading"><Server size={13} />CONNECTION DETAILS</h2>
            <div>
              <div>
                <label for="host-address">
                  ADDRESS / IP <span class="required">*</span>
                </label><input
                  id="host-address"
                  aria-label="Address / IP"
                  autocomplete="off"
                  placeholder="e.g. 192.168.1.100 or server.example.com"
                  required
                  maxlength="253"
                  aria-invalid={!!errors.address}
                  aria-describedby={errors.address
                    ? 'host-address-error'
                    : undefined}
                  oninput={() => delete errors.address}
                  bind:value={address}
                />
                {#if errors.address}<p
                    class="field-error"
                    id="host-address-error"
                    role="alert"
                  >
                    {errors.address}
                  </p>{/if}
                <p class="hint">The hostname or IP address of your server.</p>
              </div>
            </div>
            <details class="optional-fields" bind:open={optionalOpen}>
              <summary>Advanced · name, folder, tags, pin</summary>
              <div>
                <div>
                  <label for="host-name">
                    FRIENDLY NAME <span class="optional">OPTIONAL</span>
                  </label><input
                    id="host-name"
                    aria-label="Friendly name"
                    autocomplete="off"
                    placeholder="e.g. Production server"
                    maxlength="256"
                    bind:value={name}
                  />
                  <p class="hint">
                    A recognizable name for this host. Uses the address when
                    left blank.
                  </p>
                </div>
              </div>
              <div class="field-grid organization">
                <div>
                  <label for="host-folder">
                    FOLDER <span class="optional">OPTIONAL</span>
                  </label><input
                    id="host-folder"
                    aria-label="Folder"
                    autocomplete="off"
                    placeholder="e.g. Production"
                    maxlength="4096"
                    bind:value={folder}
                  />
                  <p class="hint">Use / to create nested folders.</p>
                </div>
                <div>
                  <label for="host-tags">
                    TAGS <span class="optional">OPTIONAL</span>
                  </label><input
                    id="host-tags"
                    aria-label="Tags"
                    autocomplete="off"
                    placeholder="linux, production"
                    bind:value={tags}
                  />
                  <p class="hint">Separate tags with commas.</p>
                </div>
              </div>
              <label class="pin-toggle" for="host-pinned">
                <span>
                  <Pin size={14} /><span class="pin-copy">
                    <strong>Pin host</strong><small>
                      Keep this host easy to find with the pinned filter.
                    </small>
                  </span>
                </span><input
                  id="host-pinned"
                  aria-label="Pin host"
                  type="checkbox"
                  bind:checked={pinned}
                />
              </label>
            </details>
          </section>
          <section
            class={{ hidden: !showSsh }}
            bind:this={ssh}
            aria-labelledby="ssh-heading"
          >
            <h2 id="ssh-heading"><Terminal size={13} />SSH CONNECTION</h2>
            <div class="field-grid protocol-grid">
              <div>
                <label for="host-username">
                  USERNAME <span class="required">*</span>
                </label><input
                  id="host-username"
                  aria-label="Username"
                  autocomplete="off"
                  placeholder="e.g. root"
                  required
                  maxlength="128"
                  aria-invalid={!!errors.username}
                  aria-describedby={errors.username
                    ? 'host-username-error'
                    : undefined}
                  oninput={() => delete errors.username}
                  bind:value={username}
                />
                {#if errors.username}<p
                    class="field-error"
                    id="host-username-error"
                    role="alert"
                  >
                    {errors.username}
                  </p>{/if}
              </div>
              <div>
                <label for="host-protocol">PROTOCOL</label>
                <div class="protocol-field" id="host-protocol">
                  <Terminal size={14} /><span>SSH</span>
                </div>
              </div>
              <div>
                <label for="host-port">
                  PORT <span class="required">*</span>
                </label><input
                  id="host-port"
                  aria-label="Port"
                  type="number"
                  min="1"
                  max="65535"
                  required
                  aria-invalid={!!errors.port}
                  aria-describedby={errors.port ? 'host-port-error' : undefined}
                  oninput={() => delete errors.port}
                  bind:value={port}
                />
                {#if errors.port}<p
                    class="field-error"
                    id="host-port-error"
                    role="alert"
                  >
                    {errors.port}
                  </p>{/if}
              </div>
            </div>
            <p class="hint">The user account used to connect to this server.</p>
            <fieldset class="authentication">
              <legend>Authentication</legend>
              <div class="methods">
                <label>
                  <input
                    type="radio"
                    name="authentication"
                    value="key"
                    bind:group={method}
                  />Private key
                </label>
                <label>
                  <input
                    type="radio"
                    name="authentication"
                    value="password"
                    bind:group={method}
                  />Password
                </label>
                <label>
                  <input
                    type="radio"
                    name="authentication"
                    value="ask"
                    bind:group={method}
                  />Ask every time / agent
                </label>
              </div>
              <div class="key-controls">
                {#if method === 'key'}
                  <p>
                    Choose a PEM or OpenSSH key up to 64 KiB. Keys stay on the
                    machine running rs-termix and are excluded from sync.
                  </p>
                  <p role="status">
                    {keyReading
                      ? 'Reading private key…'
                      : privateKey
                        ? 'New private key attached'
                        : removePrivateKey
                          ? 'Private key will be removed'
                          : draft.hasPrivateKey &&
                              (address.trim() !== draft.address ||
                                username.trim() !== draft.username ||
                                Number(port) !== draft.port)
                            ? 'Changing the server, username or port will remove the existing key'
                            : draft.hasPrivateKey
                              ? 'Private key attached'
                              : 'No private key attached'}
                  </p>
                  <div class="key-actions">
                    <label class="key-file">
                      Choose key file<input
                        bind:this={keyInput}
                        type="file"
                        aria-label="Choose private key file"
                        onchange={chooseKey}
                        disabled={busy}
                      />
                    </label>
                    <button
                      type="button"
                      disabled={busy}
                      onclick={() => {
                        keyRead++;
                        keyReading = false;
                        privateKey = '';
                        removePrivateKey = !!draft.hasPrivateKey;
                        keyError = '';
                      }}
                    >
                      Remove key
                    </button>
                    {#if privateKey || removePrivateKey}<button
                        type="button"
                        disabled={busy}
                        onclick={resetKey}
                      >
                        {draft.hasPrivateKey
                          ? 'Keep existing key'
                          : 'Clear key'}
                      </button>{/if}
                  </div>
                  <label for="private-key-paste">
                    Paste private key (hidden after paste)
                  </label>
                  <input
                    id="private-key-paste"
                    aria-label="Paste private key"
                    aria-invalid={!!(keyError || errors.key)}
                    aria-describedby={[
                      errors.key && 'private-key-error',
                      keyError && 'private-key-read-error',
                    ]
                      .filter(Boolean)
                      .join(' ') || undefined}
                    type="password"
                    autocomplete="new-password"
                    placeholder="Paste key here"
                    value=""
                    disabled={busy}
                    onpaste={(event) => {
                      event.preventDefault();
                      keyRead++;
                      acceptKey(
                        event.clipboardData?.getData('text/plain') ?? '',
                      );
                    }}
                    oninput={(event) => {
                      event.currentTarget.value = '';
                    }}
                  />
                  {#if keyError}<p id="private-key-read-error" role="alert">
                      {keyError}
                    </p>{/if}
                  {#if errors.key}<p
                      id="private-key-error"
                      class="field-error"
                      role="alert"
                    >
                      {errors.key}
                    </p>{/if}
                  {#if hasKey}
                    <label for="host-passphrase">
                      KEY PASSPHRASE <span class="optional">OPTIONAL</span>
                    </label>
                    <input
                      id="host-passphrase"
                      aria-label="Key passphrase"
                      type="password"
                      autocomplete="off"
                      maxlength="1024"
                      aria-invalid={!!passphraseError}
                      aria-describedby={passphraseError
                        ? 'host-passphrase-error'
                        : undefined}
                      oninput={() => (passphraseError = '')}
                      bind:value={passphrase}
                    />
                    {#if passphraseError}<p
                        id="host-passphrase-error"
                        class="field-error"
                        role="alert"
                      >
                        {passphraseError}
                      </p>{/if}
                  {/if}
                {:else if method === 'password'}
                  <label for="host-password">PASSWORD</label>
                  <input
                    id="host-password"
                    aria-label="Password"
                    type="password"
                    autocomplete="new-password"
                    maxlength="1024"
                    placeholder="Leave empty to be asked when connecting"
                    bind:value={password}
                  />
                {:else}
                  <p>
                    {agentOnly
                      ? 'Tries only the SSH agent, then shows any questions the server asks.'
                      : 'Tries the SSH agent, then id_ed25519, id_ecdsa and id_rsa in ~/.ssh on the computer running rs-termix, then asks for what the server needs. A passphrase for those keys is asked for only if the server offers no password sign-in.'}
                  </p>
                  {#if dropStored}<p class="warning">
                      Saving removes any attached private key, password and
                      passphrase held for this host on this device.
                    </p>{/if}
                {/if}
                {#if draft.savedPassword}<p>
                    A password is saved on this device.
                    <button
                      type="button"
                      class="secondary"
                      onclick={() => forget('password')}
                    >
                      Forget saved password
                    </button>
                  </p>{/if}
                {#if draft.savedPassphrase}<p>
                    A passphrase is saved on this device.
                    <button
                      type="button"
                      class="secondary"
                      onclick={() => forget('passphrase')}
                    >
                      Forget saved passphrase
                    </button>
                  </p>{/if}
                {#if method === 'password' || (method === 'key' && hasKey)}
                  {#if keyring}
                    <label class="check">
                      <input type="checkbox" bind:checked={remember} />
                      Remember on this device
                    </label>
                  {:else}
                    <p>
                      This computer has no system keyring, so it is kept only
                      until rs-termix stops.
                    </p>
                  {/if}
                {/if}
                <details>
                  <summary>Advanced</summary>
                  <label for="host-engine">SSH ENGINE</label>
                  <select id="host-engine" bind:value={sshEngine}>
                    <option value="builtin">Built in</option>
                    <option value="system">System OpenSSH</option>
                  </select>
                  {#if sshEngine === 'system'}<p>
                      System OpenSSH asks in the terminal and does not use saved
                      passwords.
                    </p>{/if}
                  {#if method === 'key'}<label class="check">
                      <input type="checkbox" bind:checked={keyOnly} />
                      Use only this key (never ask for a password or code)
                    </label>{/if}
                  {#if method === 'ask'}<label class="check">
                      <input type="checkbox" bind:checked={agentOnly} />
                      Use only the SSH agent
                    </label>{/if}
                </details>
              </div>
            </fieldset>
            {#if test}<p
                class={['test-result', { failed: !test.ok }]}
                role={test.ok ? 'status' : 'alert'}
              >
                {test.text}
              </p>
              {#if !test.ok}<SshActions
                  code={test.code}
                  hostKey={test.hostKey}
                  disabled={busy || working}
                  onsignin={testConnection}
                  onretry={testConnection}
                />{/if}{/if}
          </section>
          {#if !showGeneral && !showSsh}<div class="no-settings">
              <Search size={23} />
              <p>No settings match “{search}”.</p>
              <button type="button" onclick={() => (search = '')}>
                Clear search
              </button>
            </div>{/if}
        </div>
      </div>
      <footer class="editor-footer">
        {#if moved}
          <span role="alert" class="required-note">
            Changing this destination removes its saved folders and local
            scripts.
          </span>
        {:else}
          <span class="required-note">
            <span>*</span> Required fields
          </span>{/if}<button
          class="cancel"
          type="button"
          disabled={busy}
          onclick={() => {
            clearSecrets();
            oncancel();
          }}
        >
          Cancel
        </button><button
          class="cancel"
          type="button"
          title={sshEngine === 'system'
            ? 'The test uses the built-in engine'
            : 'Saves changes, then signs in without opening a terminal'}
          disabled={busy ||
            working ||
            keyReading ||
            !!keyError ||
            sshEngine === 'system'}
          onclick={testConnection}
        >
          Test connection
        </button><button
          class="cancel"
          type="button"
          disabled={busy || working || keyReading || !!keyError}
          onclick={() => save(false)}
        >
          Save
        </button><button
          class="save"
          type="submit"
          disabled={busy || working || keyReading || !!keyError}
        >
          {keyReading ? 'Reading key…' : busy ? 'Saving…' : 'Save & Connect'}
        </button>
      </footer>
    </form>
  </div>
</div>

<style>
  .manage {
    display: flex;
    flex-direction: column;
    min-height: 0;
    height: 100%;
    background: var(--bg, #0c0d0b);
    color: var(--text, #fafafa);
    font-size: 12px;
    container: host-editor / inline-size;
  }
  .manage-heading {
    height: 38px;
    min-height: 38px;
    display: flex;
    align-items: center;
    gap: 10px;
    border-bottom: 1px solid var(--line, #2b2c29);
    padding: 0 16px;
  }
  .manage-heading :global(svg) {
    color: var(--accent, #f59145);
  }
  h1 {
    font-size: 16px;
    font-weight: 600;
    margin: 0;
  }
  .divider {
    height: 14px;
    width: 1px;
    background: var(--line);
    margin: 0 2px;
  }
  .editing-label {
    font-size: 11px;
    color: #9b9e92;
    letter-spacing: 1.3px;
  }
  .manage-body {
    display: flex;
    flex: 1;
    min-height: 0;
  }
  .editor-tools {
    display: flex;
    gap: 12px;
    align-items: center;
    margin-bottom: 16px;
  }
  .section-nav {
    display: flex;
    flex-shrink: 0;
    gap: 2px;
  }
  .section-nav button {
    height: 32px;
    padding: 0 10px;
    display: flex;
    align-items: center;
    gap: 9px;
    border: 0;
    border-bottom: 2px solid transparent;
    background: none;
    color: #a5a99b;
    font: inherit;
    font-size: 11px;
    text-align: left;
    cursor: pointer;
    border-radius: 0;
  }
  .section-nav button.current {
    color: var(--accent);
    background: #a3602015;
    border-bottom-color: var(--accent);
  }
  .section-nav button:hover {
    background: #ffffff07;
  }
  form {
    flex: 1;
    min-width: 0;
    min-height: 0;
    display: flex;
    flex-direction: column;
  }
  .editor-scroll {
    overflow: auto;
    flex: 1;
    min-height: 0;
    scrollbar-width: thin;
    scrollbar-color: #3d3e39 transparent;
    scroll-behavior: smooth;
  }
  .editor-content {
    max-width: 1024px;
    padding: 16px 16px 24px;
  }
  .settings-search {
    display: flex;
    align-items: center;
    gap: 9px;
    height: 32px;
    background: var(--field, #1d1e1c);
    border: 1px solid var(--line);
    color: #969a8c;
    margin-bottom: 0;
    flex: 1;
    min-width: 100px;
    padding: 0 10px;
  }
  .settings-search input {
    border: 0;
    background: none;
    height: 29px;
    padding: 0;
    outline: none;
    font-size: 11px;
  }
  .settings-search button {
    border: 0;
    color: #a4a89a;
    background: none;
    padding: 3px;
    display: flex;
    cursor: pointer;
  }
  .settings-search input:focus-visible {
    outline: none;
  }
  section {
    scroll-margin: 22px;
  }
  section.hidden {
    display: none;
  }
  section + section {
    margin-top: 16px;
  }
  h2 {
    font-size: 11px;
    font-weight: 600;
    letter-spacing: 0.7px;
    color: #b8bcad;
    display: flex;
    align-items: center;
    gap: 8px;
    margin: 0 0 12px;
    padding-bottom: 9px;
    border-bottom: 1px solid var(--line);
  }
  label {
    font-size: 11px;
    letter-spacing: 0.5px;
    font-weight: 500;
    color: #b7bbad;
    display: block;
    margin-bottom: 6px;
  }
  .required {
    color: var(--accent);
    font-size: 11px;
  }
  .optional {
    font-size: 11px;
    color: #9da298;
    letter-spacing: 0.8px;
    margin-left: 8px;
  }
  input {
    box-sizing: border-box;
    width: 100%;
    height: 32px;
    min-width: 0;
    border: 1px solid var(--line);
    background: var(--field);
    color: var(--text);
    border-radius: 0;
    padding: 0 11px;
    font: inherit;
    font-size: 11px;
    letter-spacing: 0;
  }
  input::placeholder {
    color: #62685d;
  }
  input:focus-visible,
  button:focus-visible {
    outline: 1px solid var(--accent);
    outline-offset: 2px;
  }
  input:focus {
    border-color: #855b36;
  }
  .hint {
    font-size: 11px;
    color: #a0a599;
    margin: 5px 0 12px;
    line-height: 1.6;
  }
  .field-grid {
    display: grid;
    grid-template-columns: 1fr 1fr;
    gap: 12px;
  }
  .field-grid > div {
    min-width: 0;
  }
  .pin-toggle {
    display: flex;
    align-items: center;
    justify-content: space-between;
    gap: 15px;
    letter-spacing: 0;
    border: 1px solid var(--line);
    padding: 8px 10px;
    margin-top: 0;
    background: #151611;
  }
  .pin-toggle > span {
    display: flex;
    align-items: center;
    gap: 12px;
    color: #949b87;
  }
  .pin-copy {
    display: flex;
    flex-wrap: wrap;
    gap: 4px 10px;
  }
  .pin-copy strong {
    font-size: 11px;
    font-weight: 500;
    color: #c6cbbd;
  }
  .pin-copy small {
    font-size: 11px;
    font-weight: 400;
    color: #7f8775;
    line-height: 1.6;
  }
  .pin-toggle input {
    width: 14px;
    height: 14px;
    margin: 0;
    accent-color: var(--accent);
    flex-shrink: 0;
  }
  .protocol-grid {
    grid-template-columns: minmax(0, 1fr) 112px 100px;
  }
  .protocol-field {
    display: flex;
    align-items: center;
    gap: 9px;
    height: 32px;
    box-sizing: border-box;
    border: 1px solid var(--line);
    background: var(--field);
    padding: 0 11px;
    font-size: 11px;
    color: #c4cabb;
  }
  .authentication {
    min-width: 0;
    margin-inline: 0;
    border: 1px solid var(--line);
    border-left: 2px solid #786344;
    padding: 10px;
    background: #141610;
    color: #a4ad95;
    margin-top: 12px;
  }
  .key-controls {
    min-width: 0;
  }
  legend {
    padding: 0 4px;
    font-size: 11px;
    font-weight: 500;
  }
  .methods {
    display: flex;
    flex-wrap: wrap;
    gap: 8px 18px;
  }
  .methods label,
  label.check {
    display: flex;
    align-items: center;
    gap: 7px;
    margin: 0;
  }
  label.check {
    margin-top: 10px;
  }
  .methods input,
  .check input {
    width: 14px;
    height: 14px;
    margin: 0;
    flex: none;
    accent-color: var(--accent);
  }
  .key-controls > label:not(.check),
  details label:not(.check) {
    margin: 10px 0 6px;
  }
  details {
    margin-top: 10px;
  }
  .optional-fields {
    margin: 0;
  }
  .optional-fields[open] > summary {
    margin-bottom: 10px;
  }
  summary {
    cursor: pointer;
    font-size: 11px;
  }
  select {
    width: 100%;
    max-width: 260px;
  }
  .field-error,
  .authentication .field-error {
    color: #ff9c8a;
    font-size: 11px;
    margin: 5px 0 0;
  }
  input[aria-invalid='true'] {
    border-color: #d35443;
  }
  .test-result {
    margin: 10px 0 0;
    padding: 8px 10px;
    border: 1px solid #56713f;
    font-size: 11px;
    overflow-wrap: anywhere;
  }
  .test-result.failed {
    border-color: #d35443;
  }
  .key-actions {
    display: flex;
    flex-wrap: wrap;
    gap: 8px;
    margin: 10px 0;
  }
  .key-actions button,
  .key-file {
    border: 1px solid var(--line);
    background: var(--field);
    color: var(--text);
    padding: 7px;
    font: inherit;
    cursor: pointer;
    margin: 0;
  }
  .key-file input {
    display: block;
    max-width: 100%;
    height: auto;
    padding: 4px 0;
    border: 0;
  }
  .authentication p {
    font-size: 11px;
    line-height: 1.6;
    margin: 7px 0 0;
    color: #a0a599;
  }
  .editor-footer {
    flex-wrap: wrap;
    min-height: 52px;
    border-top: 1px solid var(--line);
    display: flex;
    align-items: center;
    justify-content: flex-end;
    gap: 10px;
    padding: 10px 16px;
    background: var(--sidebar, #151614);
    box-sizing: border-box;
  }
  .editor-footer button {
    height: 32px;
    padding: 0 18px;
    font: inherit;
    font-size: 11px;
    border-radius: 0;
    cursor: pointer;
  }
  .required-note {
    margin-right: auto;
    font-size: 11px;
    color: #7e8672;
  }
  .required-note span {
    color: var(--accent);
    margin-right: 5px;
  }
  .cancel {
    background: transparent;
    border: 1px solid #3a4031;
    color: #c2cbb5;
  }
  .save {
    color: #17150e;
    background: var(--accent);
    border: 1px solid var(--accent);
    font-weight: 600 !important;
  }
  .save:hover {
    background: #ffaa65;
  }
  .cancel:hover {
    background: #ffffff08;
  }
  .editor-footer button:disabled {
    opacity: 0.45;
    cursor: wait;
  }
  .no-settings {
    display: flex;
    flex-direction: column;
    align-items: center;
    padding: 55px 10px;
    color: #8c967e;
    font-size: 11px;
  }
  .no-settings button {
    color: var(--accent);
    background: none;
    border: 0;
    font: inherit;
    font-size: 11px;
    cursor: pointer;
  }
  @container host-editor (max-width: 600px) {
    .editor-content {
      padding: 12px;
    }
    .editor-tools {
      flex-wrap: wrap;
      gap: 8px;
      margin-bottom: 14px;
    }
    .section-nav {
      flex: 1 0 100%;
    }
    .settings-search {
      flex: 1 0 100%;
    }
    .protocol-grid {
      grid-template-columns: minmax(0, 1fr) 78px 70px;
      gap: 8px;
    }
    .manage-heading {
      padding: 0 12px;
    }
    .editor-footer {
      padding: 10px 12px;
      gap: 8px;
    }
    .editor-footer button {
      padding: 0 12px;
      flex-shrink: 0;
    }
    .optional {
      margin-left: 3px;
      letter-spacing: 0;
    }
    .pin-copy {
      flex-direction: column;
    }
  }
  @container host-editor (max-width: 390px) {
    .organization {
      grid-template-columns: 1fr;
      gap: 0;
    }
  }
</style>
