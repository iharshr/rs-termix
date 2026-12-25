<script lang="ts">
  // The next step that fits an SSH failure, shown beside its message.
  import {
    isChangedKey,
    isKeyRefusal,
    isRetryable,
    onKeyForgotten,
    reportChangedKey,
    sameStoredKey,
    usesFileTrust,
    FILE_TRUST_HELP,
  } from './ssh';
  let {
    code,
    hostKey,
    onsignin,
    onretry,
    disabled = false,
  }: {
    code?: string;
    hostKey?: unknown;
    onsignin?: () => void;
    onretry?: () => void;
    disabled?: boolean;
  } = $props();
  // The refusal whose old key is gone. A later one is another object.
  let forgotten = $state.raw<unknown>();
  $effect(() =>
    onKeyForgotten((key) => {
      if (sameStoredKey(hostKey, key)) forgotten = hostKey;
    }),
  );
</script>

{#if isKeyRefusal(code) && usesFileTrust()}
  <p>{FILE_TRUST_HELP}</p>
{:else if code === 'host-key-changed' && isChangedKey(hostKey)}
  {#if hostKey === forgotten}
    <p role="status">Old host key forgotten. Try again to check the new one.</p>
  {:else}
    <div class="ssh-actions">
      <button
        type="button"
        class="secondary"
        onclick={() => reportChangedKey(hostKey)}
      >
        Forget old key…
      </button>
    </div>
  {/if}
{:else if code === 'auth-needed' && onsignin}
  <div class="ssh-actions">
    <button type="button" class="secondary" {disabled} onclick={onsignin}>
      Sign in
    </button>
  </div>
{:else if isRetryable(code) && onretry}
  <div class="ssh-actions">
    <button type="button" class="secondary" {disabled} onclick={onretry}>
      Retry
    </button>
  </div>
{/if}

<style>
  .ssh-actions {
    margin: 8px 0;
  }
</style>
