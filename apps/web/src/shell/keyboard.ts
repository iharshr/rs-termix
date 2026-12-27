// The shortcuts that work all over the app. The table is in lib/keys.ts.
import { match, type Place } from '../lib/keys';
import { isModalOpen } from '../lib/overlays';
import { focusToast } from '../lib/toast.svelte';
import { clearImport } from '../Import.svelte';
import { searchHosts } from '../state/account.svelte';
import { workspace } from '../state/tabs.svelte';
import { closeDrawer, openPalette, ui } from '../state/ui.svelte';
import { leaveTerminal, nextArea } from './areas';

const FIELD =
  'textarea, select, [contenteditable="true"], input:not([type=checkbox], [type=radio], [type=button], [type=submit])';

function placeOf(target: Element | null): Place {
  if (target?.closest('.xterm')) return 'terminal';
  if (target?.matches(FIELD)) return 'field';
  return target?.closest('[role="tablist"]') ? 'tabs' : 'page';
}

/** Listens for the global shortcuts. Returns the function that stops it. */
export function globalKeys() {
  // The last Shift, for the double Shift that opens the palette.
  let shift = 0;
  function keydown(event: KeyboardEvent) {
    // Two Shifts with another key between them are two chords.
    if (event.key !== 'Shift' || event.ctrlKey || event.metaKey) shift = 0;
    if (event.defaultPrevented) return;
    const target = event.target instanceof Element ? event.target : null;
    const place = placeOf(target);
    const action = match(event, place);
    // Only its own chord works while a modal is open: it closes the palette.
    if (isModalOpen()) {
      if (ui.palette && action === 'palette') {
        event.preventDefault();
        ui.palette = false;
      }
      return;
    }
    // A terminal's keys, Escape too, belong to the program. Open overlays
    // take their Escape before it gets here (lib/overlays).
    if (
      place === 'terminal' &&
      action !== 'palette' &&
      action !== 'leave-terminal'
    )
      return;
    // A pane can keep "/" and Escape for itself.
    if (
      (event.key === '/' || event.key === 'Escape') &&
      target?.closest('[data-keys]')
    )
      return;
    if (event.key === 'Escape') {
      ui.railHover = false;
      workspace.selecting = false;
      workspace.selectedTabs = [];
      if (workspace.active === 'import') clearImport();
      closeDrawer();
      return;
    }
    if (event.key === 'Shift' && place !== 'field') {
      if (event.repeat) return;
      if (Date.now() - shift < 350) openPalette();
      shift = Date.now();
      return;
    }
    if (action === 'palette') openPalette();
    else if (action === 'leave-terminal') leaveTerminal(workspace.active);
    else if (action === 'next-area') nextArea(workspace.active);
    else if (action === 'previous-area') nextArea(workspace.active, true);
    else if (action === 'message') {
      if (!focusToast()) return;
    } else if (action === 'search') searchHosts();
    else if (action === 'help') ui.help = true;
    else return;
    event.preventDefault();
  }
  // Shift+click is not a double-Shift.
  const pointerdown = () => (shift = 0);
  window.addEventListener('keydown', keydown);
  window.addEventListener('pointerdown', pointerdown);
  return () => {
    window.removeEventListener('keydown', keydown);
    window.removeEventListener('pointerdown', pointerdown);
  };
}
