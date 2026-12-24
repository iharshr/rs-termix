<script lang="ts">
  import { flushSync, onDestroy, untrack } from 'svelte';
  import { Search, Server, Terminal, Settings2, Pin, X } from '@lucide/svelte';
  import type { HostWrite, NewHost } from './types';
  let {
    draft,
    editing,
    busy,
    onsave,
    oncancel,
  }: {
    draft: NewHost & { hasPrivateKey?: boolean };
    editing: boolean;
    busy: boolean;
    onsave: (h: HostWrite) => void;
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
  let privateKey = $state('');
  let removePrivateKey = $state(false);
  let keyError = $state('');
  let keyReading = $state(false);
  let keyInput: HTMLInputElement;
  let keyRead = 0;
  function resetKey() {
    keyRead++;
    keyReading = false;
    privateKey = '';
    removePrivateKey = false;
    keyError = '';
    if (keyInput) keyInput.value = '';
  }
  onDestroy(resetKey);
  function acceptKey(value: string) {
    keyReading = false;
    if (!value.trim() || new TextEncoder().encode(value).length > 65536) {
      keyError = 'Choose a private key up to 64 KiB.';
      return;
    }
    privateKey = value;
    removePrivateKey = false;
    keyError = '';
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
  let general: HTMLElement, ssh: HTMLElement;
  let showGeneral = $derived(
    !search ||
      'connection details address ip friendly name folder group tags pinned'.includes(
        search.toLowerCase(),
      ),
  );
  let showSsh = $derived(
    !search ||
      'ssh connection protocol port username authentication private key identity'.includes(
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
  function submit(e: SubmitEvent) {
    e.preventDefault();
    if (busy || keyReading || keyError) return;
    // Reveal required controls before the browser focuses a validation error.
    flushSync(() => {
      search = '';
    });
    if (!(e.currentTarget as HTMLFormElement).reportValidity()) return;
    onsave({
      name: name.trim() || address.trim(),
      address: address.trim(),
      username: username.trim(),
      port: Number(port),
      folder: folder.trim(),
      tags: [
        ...new Set(
          tags
            .split(',')
            .map((t) => t.trim())
            .filter(Boolean),
        ),
      ],
      pinned,
      ...(privateKey
        ? { privateKey }
        : removePrivateKey
          ? { removePrivateKey: true }
          : {}),
    });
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
    <form aria-label="Host details" novalidate onsubmit={submit}>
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
            <div class="field-grid identity-grid">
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
                  bind:value={address}
                />
                <p class="hint">The hostname or IP address of your server.</p>
              </div>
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
                  A recognizable name for this host. Uses the address when left
                  blank.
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
                  bind:value={username}
                />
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
                  bind:value={port}
                />
              </div>
            </div>
            <p class="hint">The user account used to connect to this server.</p>
            <div class="authentication">
              <Terminal size={15} />
              <div class="key-controls">
                <strong>SSH private key</strong>
                <p>
                  Choose a PEM or OpenSSH key up to 64 KiB. Keys stay on the
                  machine running rs-termix and are excluded from sync.
                  Encrypted keys can prompt in a terminal.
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
                            : 'Uses SSH agent and default identities'}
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
                      {draft.hasPrivateKey ? 'Keep existing key' : 'Clear key'}
                    </button>{/if}
                </div>
                <label for="private-key-paste">
                  Paste private key (hidden after paste)
                </label>
                <input
                  id="private-key-paste"
                  aria-label="Paste private key"
                  type="password"
                  autocomplete="new-password"
                  placeholder="Paste key here"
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
                {#if keyError}<p role="alert">{keyError}</p>{/if}
              </div>
            </div>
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
        {#if editing && (address.trim() !== draft.address || username.trim() !== draft.username || Number(port) !== draft.port)}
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
            resetKey();
            oncancel();
          }}
        >
          Cancel
        </button><button
          class="save"
          type="submit"
          disabled={busy || keyReading || !!keyError}
        >
          {keyReading
            ? 'Reading key…'
            : busy
              ? 'Saving…'
              : editing
                ? 'Save Changes'
                : 'Add Host'}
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
    display: flex;
    gap: 11px;
    align-items: flex-start;
    border: 1px solid var(--line);
    border-left: 2px solid #786344;
    padding: 10px;
    background: #141610;
    color: #a4ad95;
    margin-top: 12px;
  }
  .authentication :global(svg) {
    flex-shrink: 0;
    margin-top: 1px;
    color: #b49975;
  }
  .key-controls {
    min-width: 0;
    flex: 1;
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
  .authentication strong {
    font-size: 11px;
    font-weight: 500;
  }
  .authentication p {
    font-size: 11px;
    line-height: 1.6;
    margin: 7px 0 0;
    color: #a0a599;
  }
  .editor-footer {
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
    .identity-grid {
      grid-template-columns: 1fr;
      gap: 0;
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
