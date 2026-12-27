<script lang="ts">
  import { remove } from '../state/hosts.svelte';
  import { ui } from '../state/ui.svelte';
  import { focusDialog } from './focus-dialog';

  // Each question starts without the failure of an earlier one.
  $effect(() => {
    if (!ui.deleting) ui.deleteError = '';
  });
</script>

{#if ui.deleting}<div class="overlay">
    <div
      class="dialog"
      role="dialog"
      aria-modal="true"
      aria-labelledby="delete-title"
      tabindex="-1"
      {@attach focusDialog(() => (ui.deleting = null))}
    >
      <h2 id="delete-title">Delete host?</h2>
      <p>
        Delete “{ui.deleting.name}” and its saved folders and scripts? The
        remote host is unaffected.
      </p>
      {#if ui.deleteError}<p class="warning" role="alert">
          {ui.deleteError}
        </p>{/if}
      <div class="dialog-actions">
        <button class="secondary" onclick={() => (ui.deleting = null)}>
          Cancel
        </button><button class="danger" disabled={ui.busy} onclick={remove}>
          Delete host
        </button>
      </div>
    </div>
  </div>{/if}
