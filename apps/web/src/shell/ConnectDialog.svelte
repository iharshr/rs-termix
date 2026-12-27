<svelte:options runes />

<script lang="ts">
  import { Terminal as TerminalIcon, X } from '@lucide/svelte';
  import { link } from '../state/link.svelte';
  import { confirmConnect } from '../state/sessions.svelte';
  import { ui } from '../state/ui.svelte';
  import { focusDialog } from './focus-dialog';
</script>

{#if ui.confirmation}<div class="overlay">
    <div
      class="dialog"
      role="dialog"
      aria-modal="true"
      aria-labelledby="confirm-title"
      tabindex="-1"
      {@attach focusDialog(() => (ui.confirmation = null))}
    >
      <div class="dialog-heading">
        <TerminalIcon />
        <h2 id="confirm-title">Confirm connection</h2>
        <button
          class="icon-button"
          onclick={() => (ui.confirmation = null)}
          aria-label="Cancel connection"
        >
          <X />
        </button>
      </div>
      <p>
        {ui.confirmation.quick
          ? 'Open a terminal to this destination.'
          : 'This host’s destination changed since you last connected. Check it before continuing.'}
      </p>
      <dl class="destination">
        <div>
          <dt>Host</dt>
          <dd>{ui.confirmation.host.address}</dd>
        </div>
        <div>
          <dt>Port</dt>
          <dd>{ui.confirmation.host.port}</dd>
        </div>
        <div>
          <dt>Username</dt>
          <dd>{ui.confirmation.host.username}</dd>
        </div>
        {#if ui.confirmation.directory !== undefined}<div>
            <dt>Starting folder</dt>
            <dd style="white-space: pre-wrap; overflow-wrap: anywhere">
              {ui.confirmation.directory}
            </dd>
          </div>{/if}
      </dl>
      <p class="muted">
        Verify host fingerprints independently. Local SSH config is bypassed.
        Default identity files may be used.
      </p>
      {#if link.runtime && !link.runtime.terminalEnabled}<p class="warning">
          Terminal access is disabled. Restart rs-termix with --enable-terminal
          and open its new startup link.
        </p>{/if}
      <div class="dialog-actions">
        <button class="secondary" onclick={() => (ui.confirmation = null)}>
          Cancel
        </button><button class="primary" onclick={confirmConnect}>
          Connect
        </button>
      </div>
    </div>
  </div>{/if}
