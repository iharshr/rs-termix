<svelte:options runes />

<script lang="ts">
  import ConfirmDialog from '../lib/ConfirmDialog.svelte';
  import {
    cancelClose,
    confirmClose,
    sessions,
  } from '../state/sessions.svelte';
  import { discardDraft, workspace } from '../state/tabs.svelte';
</script>

<!-- A question that takes the place of another one is guarded, so the second
     click of a double click cannot answer it unseen. -->
{#if sessions.closing}<ConfirmDialog
    open
    title="Close this session?"
    body={sessions.closing.shell
      ? `The container shell ${sessions.closing.shell.title} is still open. Closing it ends what runs there.`
      : `The terminal to ${sessions.closing.host.username}@${sessions.closing.host.address} is still connected. Closing it ends what runs there.`}
    cancel="Keep open"
    verb="Close session"
    guard={sessions.follows}
    subject={sessions.closing.id}
    onconfirm={confirmClose}
    oncancel={cancelClose}
  />{/if}
{#if workspace.discarding}<ConfirmDialog
    open
    title="Discard unsaved changes?"
    body={`${workspace.tabs.find((t) => t.id === workspace.discarding?.id)?.title ?? 'This tab'} has a file that is not saved. Closing the tab throws the changes away.`}
    cancel="Keep editing"
    verb="Discard changes"
    guard={workspace.discarding.follows}
    subject={workspace.discarding.id}
    onconfirm={discardDraft}
    oncancel={() => (workspace.discarding = undefined)}
  />{/if}
