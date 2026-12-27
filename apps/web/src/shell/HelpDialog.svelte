<svelte:options runes />

<script lang="ts">
  import { CircleHelp, X } from '@lucide/svelte';
  import { actionIds, label, shortcuts } from '../lib/keys';
  import { ui } from '../state/ui.svelte';
  import { focusDialog } from './focus-dialog';

  // The sheet is the table of lib/keys. A chord that differs in a terminal is
  // listed with both.
  const WHERE: Record<string, string> = {
    terminal: ' (terminal)',
    tabs: ' (tab strip)',
    lists: ' (lists)',
  };
  const rows = actionIds.map((id) => ({
    text: shortcuts[id].text + (WHERE[shortcuts[id].scope] ?? ''),
    keys: [
      ...new Set(
        id === 'palette'
          ? [label(id, 'page'), label(id, 'terminal')]
          : [label(id)],
      ),
    ],
  }));
</script>

{#if ui.help}<div class="overlay">
    <div
      class="dialog"
      role="dialog"
      aria-modal="true"
      aria-labelledby="help-title"
      tabindex="-1"
      {@attach focusDialog(() => (ui.help = false))}
    >
      <div class="dialog-heading">
        <CircleHelp />
        <h2 id="help-title">rs-termix</h2>
        <button
          class="icon-button"
          aria-label="Close help"
          onclick={() => (ui.help = false)}
        >
          <X />
        </button>
      </div>
      <p>Local SSH profiles and terminal sessions.</p>
      <dl class="shortcuts">
        {#each rows as row}<div>
            <dt>{row.text}</dt>
            <dd>
              {#each row.keys as keys, index}{index ? ' or ' : ''}<kbd>
                  {keys}
                </kbd>{/each}
            </dd>
          </div>{/each}
        <div>
          <dt>Command palette, outside terminals</dt>
          <dd>double <kbd>Shift</kbd></dd>
        </div>
        <div>
          <dt>Dismiss dialog</dt>
          <dd><kbd>Escape</kbd></dd>
        </div>
      </dl>
      <p class="muted">In a terminal every other key goes to the program.</p>
      <p class="muted">
        Open connections stay in their tabs while you navigate. Shift+click two
        to four tabs, then choose Split selected tabs. Use Select multiple tabs
        on touch screens. Close a tab to end its session.
      </p>
      <p class="muted">The assistant receives only what you type.</p>
    </div>
  </div>{/if}
