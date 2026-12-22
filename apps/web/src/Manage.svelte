<script lang="ts">
  import { flushSync, untrack } from 'svelte';
  import { Search, Server, Terminal, Settings2, Pin, X } from '@lucide/svelte';
  import type { NewHost } from './types';
  let {
    draft,
    editing,
    busy,
    onsave,
    oncancel,
  }: {
    draft: NewHost;
    editing: boolean;
    busy: boolean;
    onsave: (h: NewHost) => void;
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
  let general: HTMLElement, ssh: HTMLElement;
  let showGeneral = $derived(
    !search ||
      'connection details address ip friendly name folder group tags pinned'.includes(
        search.toLowerCase(),
      ),
  );
  let showSsh = $derived(
    !search ||
      'ssh connection protocol port username authentication'.includes(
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
    if (busy) return;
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
    <nav class="section-nav" aria-label="Host settings sections">
      <div class="nav-heading">HOST</div>
      <button
        class={{ current: active === 'general' }}
        onclick={() => jump('general')}
      >
        <Settings2 size={14} />General
      </button>
      <div class="nav-heading ssh-label">SSH</div>
      <button class={{ current: active === 'ssh' }} onclick={() => jump('ssh')}>
        <Terminal size={14} />SSH connection
      </button>
    </nav>
    <form aria-label="Host details" novalidate onsubmit={submit}>
      <div class="editor-scroll">
        <div class="editor-content">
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
          <section
            class={{ hidden: !showGeneral }}
            bind:this={general}
            aria-labelledby="general-heading"
          >
            <h2 id="general-heading"><Server size={13} />CONNECTION DETAILS</h2>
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
            <p class="hint">The user account used to connect to this server.</p>
            <div class="authentication">
              <Terminal size={15} />
              <div>
                <strong>System OpenSSH authentication</strong>
                <p>
                  Your default SSH identity files and interactive authentication
                  prompts are available when you connect. No credentials are
                  stored in this host profile.
                </p>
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
          onclick={oncancel}
        >
          Cancel
        </button><button class="save" type="submit" disabled={busy}>
          {busy ? 'Saving…' : editing ? 'Save Changes' : 'Add Host'}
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
  }
  .manage-heading {
    height: 45px;
    min-height: 45px;
    display: flex;
    align-items: center;
    gap: 10px;
    border-bottom: 1px solid var(--line, #2b2c29);
    padding: 0 19px;
  }
  .manage-heading :global(svg) {
    color: var(--accent, #f59145);
  }
  h1 {
    font-size: 14px;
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
    font-size: 10px;
    color: #9b9e92;
    letter-spacing: 1.3px;
  }
  .manage-body {
    display: flex;
    flex: 1;
    min-height: 0;
  }
  .section-nav {
    width: 183px;
    flex-shrink: 0;
    border-right: 1px solid var(--line);
    padding: 22px 0;
    background: #10110e;
  }
  .nav-heading {
    font-size: 9px;
    letter-spacing: 1.4px;
    color: #72766b;
    margin: 0 17px 9px;
    font-weight: 600;
  }
  .ssh-label {
    margin-top: 26px;
  }
  .section-nav button {
    height: 34px;
    width: 100%;
    padding: 0 17px;
    display: flex;
    align-items: center;
    gap: 9px;
    border: 0;
    border-left: 2px solid transparent;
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
    border-left-color: var(--accent);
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
    max-width: 820px;
    padding: 23px 32px 42px;
  }
  .settings-search {
    display: flex;
    align-items: center;
    gap: 9px;
    height: 32px;
    background: var(--field, #1d1e1c);
    border: 1px solid var(--line);
    color: #969a8c;
    margin-bottom: 30px;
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
    margin-top: 33px;
  }
  h2 {
    font-size: 10px;
    font-weight: 600;
    letter-spacing: 1.25px;
    color: #b8bcad;
    display: flex;
    align-items: center;
    gap: 8px;
    margin: 0 0 23px;
    padding-bottom: 12px;
    border-bottom: 1px solid var(--line);
  }
  label {
    font-size: 9px;
    letter-spacing: 1px;
    font-weight: 500;
    color: #b7bbad;
    display: block;
    margin-bottom: 8px;
  }
  .required {
    color: var(--accent);
    font-size: 11px;
  }
  .optional {
    font-size: 8px;
    color: #62685b;
    letter-spacing: 0.8px;
    margin-left: 8px;
  }
  input {
    box-sizing: border-box;
    width: 100%;
    height: 36px;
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
    font-size: 10px;
    color: #7b8172;
    margin: 7px 0 22px;
    line-height: 1.6;
  }
  .field-grid {
    display: grid;
    grid-template-columns: 1fr 1fr;
    gap: 18px;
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
    padding: 12px;
    margin-top: 3px;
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
    flex-direction: column;
    gap: 5px;
  }
  .pin-copy strong {
    font-size: 11px;
    font-weight: 500;
    color: #c6cbbd;
  }
  .pin-copy small {
    font-size: 9px;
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
    grid-template-columns: 1fr 132px;
    margin-bottom: 23px;
  }
  .protocol-field {
    display: flex;
    align-items: center;
    gap: 9px;
    height: 36px;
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
    padding: 14px;
    background: #141610;
    color: #a4ad95;
    margin-top: 25px;
  }
  .authentication :global(svg) {
    flex-shrink: 0;
    margin-top: 1px;
    color: #b49975;
  }
  .authentication strong {
    font-size: 10px;
    font-weight: 500;
  }
  .authentication p {
    font-size: 10px;
    line-height: 1.8;
    margin: 7px 0 0;
    color: #79846b;
  }
  .editor-footer {
    min-height: 62px;
    border-top: 1px solid var(--line);
    display: flex;
    align-items: center;
    justify-content: flex-end;
    gap: 10px;
    padding: 12px 26px;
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
    font-size: 9px;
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
  @media (max-width: 800px) {
    .section-nav {
      width: 145px;
    }
    .section-nav button {
      padding: 0 11px;
      font-size: 10px;
    }
    .editor-content {
      padding: 22px 22px 35px;
    }
    .field-grid.organization {
      grid-template-columns: 1fr;
      gap: 0;
    }
  }
  @media (max-width: 620px) {
    .section-nav {
      display: none;
    }
    .editor-content {
      padding: 20px 18px 30px;
    }
    .manage-heading {
      padding-left: 18px;
    }
    .editor-footer {
      padding: 12px 16px;
      gap: 8px;
    }
    .editor-footer button {
      padding: 0 13px;
    }
    .required-note {
      font-size: 8px;
    }
    .protocol-grid {
      grid-template-columns: 1fr 95px;
      gap: 12px;
    }
  }
</style>
