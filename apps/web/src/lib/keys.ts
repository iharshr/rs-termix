// The shortcuts of the web app. A browser keeps Ctrl+T, Ctrl+W, Ctrl+Tab and
// Ctrl+N, so everything else is a command of the palette without a chord.

/**
 * Where a chord is valid: `everywhere`, in a `terminal`, `outside` terminals,
 * outside terminals and text fields (`page`), on the `tabs` strip, in `lists`.
 */
export type Scope =
  'everywhere' | 'terminal' | 'outside' | 'page' | 'tabs' | 'lists';
export type Place = 'terminal' | 'field' | 'page' | 'tabs' | 'lists';
type Chord = {
  /** A letter, a named key, or the symbols that count. */
  key: string | string[];
  /** Ctrl, on a Mac Command. */
  mod?: boolean;
  /** Left out for a symbol: the layout decides whether it needs Shift. */
  shift?: boolean;
  alt?: boolean;
  scope?: Scope;
};
type Shortcut = {
  text: string;
  scope: Scope;
  keys: Chord[];
  mac?: Chord[];
  /** Handled inside a component; listed here for Help only. */
  inside?: true;
};

const letter = (key: string, shift = false, scope?: Scope): Chord => ({
  key,
  mod: true,
  shift,
  ...(scope && { scope }),
});
const named = (key: string, more: Partial<Chord> = {}): Chord => ({
  key,
  shift: false,
  ...more,
});

export const shortcuts = {
  'leave-terminal': {
    text: 'Leave the terminal, go to the next area',
    scope: 'everywhere',
    keys: [letter('l', true)],
  },
  'next-area': {
    text: 'Next area',
    scope: 'outside',
    keys: [named('F6')],
  },
  'previous-area': {
    text: 'Previous area',
    scope: 'outside',
    keys: [named('F6', { shift: true })],
  },
  message: { text: 'Go to message', scope: 'outside', keys: [named('F8')] },
  palette: {
    text: 'Command palette',
    scope: 'everywhere',
    keys: [letter('k', false, 'outside'), letter('k', true)],
    mac: [letter('k'), letter('k', true)],
  },
  search: { text: 'Search hosts', scope: 'page', keys: [{ key: ['/'] }] },
  copy: {
    text: 'Copy',
    scope: 'terminal',
    keys: [letter('c', true)],
    mac: [letter('c')],
  },
  paste: {
    text: 'Paste',
    scope: 'terminal',
    keys: [letter('v', true), named('Insert', { shift: true })],
    mac: [letter('v')],
  },
  'select-all': {
    text: 'Select all terminal text',
    scope: 'terminal',
    keys: [letter('a', true)],
    mac: [letter('a')],
  },
  find: {
    text: 'Find in terminal',
    scope: 'terminal',
    keys: [letter('f', true)],
    mac: [letter('f')],
  },
  menu: {
    text: 'Terminal or context menu',
    scope: 'everywhere',
    keys: [
      named('ContextMenu'),
      named('F10', { shift: true, scope: 'outside' }),
    ],
    inside: true,
  },
  help: { text: 'Keyboard shortcuts', scope: 'page', keys: [{ key: ['?'] }] },
  'move-tab-left': {
    text: 'Move the tab left',
    scope: 'tabs',
    keys: [named('ArrowLeft', { alt: true })],
  },
  'move-tab-right': {
    text: 'Move the tab right',
    scope: 'tabs',
    keys: [named('ArrowRight', { alt: true })],
  },
  'close-tab': {
    text: 'Close the tab',
    scope: 'tabs',
    keys: [named('Delete')],
    mac: [named('Delete'), named('Backspace')],
  },
  'list-open': {
    text: 'Open the row',
    scope: 'lists',
    keys: [named('Enter')],
    inside: true,
  },
  'list-select': {
    text: 'Select the row',
    scope: 'lists',
    keys: [named(' ')],
    inside: true,
  },
  'list-select-all': {
    text: 'Select all rows',
    scope: 'lists',
    keys: [letter('a')],
    inside: true,
  },
} satisfies Record<string, Shortcut>;

export type ActionId = keyof typeof shortcuts;
const table: Record<ActionId, Shortcut> = shortcuts;
export const actionIds = Object.keys(table) as ActionId[];

export const isMac = () =>
  typeof navigator !== 'undefined' &&
  /^(Mac|iPhone|iPad)/.test(navigator.platform);

const VALID: Record<Scope, Place[]> = {
  everywhere: ['terminal', 'field', 'page', 'tabs', 'lists'],
  terminal: ['terminal'],
  outside: ['field', 'page', 'tabs', 'lists'],
  page: ['page', 'tabs', 'lists'],
  tabs: ['tabs'],
  lists: ['lists'],
};

const chords = (id: ActionId, mac: boolean) =>
  (mac && table[id].mac) || table[id].keys;

type Keys = Pick<
  KeyboardEvent,
  'key' | 'ctrlKey' | 'metaKey' | 'altKey' | 'shiftKey'
> &
  Partial<Pick<KeyboardEvent, 'getModifierState' | 'isComposing'>>;

function fits(chord: Chord, event: Keys, mac: boolean) {
  const accepted = [chord.key].flat();
  const key = event.key.length === 1 ? event.key.toLowerCase() : event.key;
  if (!accepted.includes(key)) return false;
  const [mod, other] = mac
    ? [event.metaKey, event.ctrlKey]
    : [event.ctrlKey, event.metaKey];
  return (
    mod === !!chord.mod &&
    !other &&
    event.altKey === !!chord.alt &&
    (chord.shift === undefined || event.shiftKey === chord.shift)
  );
}

/** The action that this key press means at `place`, if any. */
export function match(
  event: Keys,
  place: Place,
  mac = isMac(),
): ActionId | undefined {
  // AltGr types a character, also where the browser reports it as Ctrl+Alt.
  if (event.isComposing || event.getModifierState?.('AltGraph')) return;
  return actionIds.find((id) =>
    chords(id, mac).some(
      (chord) =>
        VALID[chord.scope ?? table[id].scope].includes(place) &&
        fits(chord, event, mac),
    ),
  );
}

const NAMES: Record<string, string> = {
  ' ': 'Space',
  ArrowLeft: 'Left',
  ArrowRight: 'Right',
  ContextMenu: 'Menu',
};

/** The keys of an action as text, for tooltips and Help: "Ctrl+Shift+L". */
export function label(id: ActionId, place?: Place, mac = isMac()) {
  const chord =
    chords(id, mac).find(
      (chord) =>
        !place || VALID[chord.scope ?? table[id].scope].includes(place),
    ) ?? chords(id, mac)[0];
  const key = [chord.key].flat()[0];
  return [
    chord.mod && (mac ? 'Cmd' : 'Ctrl'),
    chord.alt && (mac ? 'Option' : 'Alt'),
    chord.shift && 'Shift',
    NAMES[key] ?? (key.length === 1 ? key.toUpperCase() : key),
  ]
    .filter(Boolean)
    .join('+');
}

/** A shortcut's keys for an action id; any other text as it is. */
export const keyText = (keys: string | undefined) =>
  keys && Object.hasOwn(table, keys) ? label(keys as ActionId) : keys;
