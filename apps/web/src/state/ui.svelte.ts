// State of the shell itself: side panel, rail, messages, what is open over the
// workspace and the assistant drawer.
import type { Host, SidebarMode } from '../types';

export const narrow = matchMedia('(max-width: 700px)');
// A phone: the rail is a drawer behind a menu button.
const phone = matchMedia('(max-width: 700px) and (pointer: coarse)');
const HOVER_DELAY = 250;

class Ui {
  // For what renders by the width; `narrow.matches` alone is not reactive.
  narrow = $state(narrow.matches);
  railHover = $state(false);
  compact = $state(phone.matches);
  navOpen = $state(false);
  dockerJob = $state<string | null>(null);
  layoutRemoving = $state<string | null>(null);
  railPinned = $state(false);
  mode = $state<SidebarMode>('hosts');
  sidebarOpen = $state(!narrow.matches);
  sidebarWidth = $state(290);
  sidebarPreview = $derived(!this.sidebarOpen && this.railHover);
  sidebarVisible = $derived(this.sidebarOpen || this.sidebarPreview);
  busy = $state(false);
  loading = $state(true);
  allTabs = $state(false);
  palette = $state(false);
  query = $state('');
  help = $state(false);
  confirmation = $state<{
    host: Host;
    quick: boolean;
    directory?: string;
    restoredId?: string;
  } | null>(null);
  deleting = $state<Host | null>(null);
  deleteError = $state('');
  prompt = $state('');
  assistantOpen = $state(false);
  assistantWide = $state(false);
}
export const ui = new Ui();

narrow.addEventListener('change', () => (ui.narrow = narrow.matches));
phone.addEventListener('change', () => {
  ui.compact = phone.matches;
  ui.navOpen = false;
});

let hovering: ReturnType<typeof setTimeout> | undefined;
export function cancelRailHover() {
  clearTimeout(hovering);
  ui.railHover = false;
}
export function enterRail(event: PointerEvent) {
  if (narrow.matches || event.pointerType !== 'mouse') return;
  clearTimeout(hovering);
  hovering = setTimeout(() => (ui.railHover = true), HOVER_DELAY);
}
export function leaveRail(event: PointerEvent) {
  const next = event.relatedTarget;
  if (
    !ui.sidebarOpen &&
    next instanceof Element &&
    next.closest('.rail, .sidebar.preview')
  )
    return;
  cancelRailHover();
}
export function openPalette() {
  ui.palette = true;
  ui.query = '';
}
export function closeDrawer() {
  cancelRailHover();
  if (narrow.matches) ui.sidebarOpen = false;
}
// Hands a draft to the assistant, after what is already written there.
export function askAssistant(draft: string) {
  ui.prompt = ui.prompt ? ui.prompt + '\n\n' + draft : draft;
  ui.assistantOpen = true;
}
