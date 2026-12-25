// Typing guard: a question can appear while the user is typing elsewhere, so
// keys reach it only a moment later. The rules are those of SshPrompt.svelte.
import { tick } from 'svelte';

export const ARM_DELAY = 700;
export const TYPING =
  'textarea, select, [contenteditable], input:not([type=checkbox], [type=radio], [type=button], [type=submit])';

export type GuardState = {
  /** Keys count now. */
  armed: boolean;
  /** The user was typing, and has to click or Tab into the question. */
  manual: boolean;
  /** A key pressed a dangerous button too soon after another key. */
  hurried: boolean;
};

const activates = (key: string) => key === 'Enter' || key === ' ';

/** Whether the element that has the focus takes text. */
export const isTyping = (element = document.activeElement) =>
  !!element?.matches(TYPING);

export function typingGuard(changed: (state: GuardState) => void) {
  let arming: ReturnType<typeof setTimeout> | undefined;
  let state: GuardState = { armed: true, manual: false, hurried: false };
  // When the last key arrived, whether a pause came before it, and the Enter
  // and Space presses that began here.
  let lastKey = -Infinity,
    rested = true;
  const pressed = new Set<string>();

  function set(next: Partial<GuardState>) {
    state = { ...state, ...next };
    changed(state);
  }
  function reset() {
    clearTimeout(arming);
    arming = undefined;
    lastKey = -Infinity;
    rested = true;
    pressed.clear();
    set({ armed: true, manual: false, hurried: false });
  }

  return {
    get armed() {
      return state.armed;
    },
    /** Stops waiting and forgets everything. Call it when the question goes. */
    reset,
    /**
     * Gives `element` itself the focus, so keys still being typed do nothing,
     * and calls `target` after the delay unless the user was `typing`.
     */
    start(element: HTMLElement, typing: boolean, target: () => void) {
      reset();
      set({ armed: false });
      element.focus();
      const mine = setTimeout(async () => {
        set({ armed: true });
        await tick();
        // Someone who was typing has to choose with the mouse or Tab.
        if (arming !== mine || document.activeElement !== element) return;
        if (typing) set({ manual: true });
        else target();
      }, ARM_DELAY);
      arming = mine;
    },
    keydown(event: KeyboardEvent) {
      if (!event.repeat) {
        rested = event.timeStamp - lastKey >= ARM_DELAY;
        lastKey = event.timeStamp;
      }
      // Escape cancels at any time. Whoever owns the question handles it.
      if (event.key === 'Escape') return;
      if (!state.armed) {
        // Tab included: a shell completion must not move into a field.
        event.preventDefault();
        event.stopPropagation();
      } else if (
        event.repeat &&
        (event.key === 'Enter' ||
          (event.key === ' ' && !(event.target as Element).matches(TYPING)))
      ) {
        // A key held from the page behind must not answer a question.
        event.preventDefault();
      } else if (!event.repeat && activates(event.key)) {
        pressed.add(event.key);
      }
    },
    /** Releasing Space presses a button, so its press has to begin here. */
    keyup(event: KeyboardEvent) {
      if (activates(event.key) && !pressed.delete(event.key))
        event.preventDefault();
    },
    /**
     * Keys typed for something else must not press a dangerous button: a
     * keyboard press counts only after a pause. A pointer click has a `detail`.
     */
    deliberate(event: MouseEvent) {
      const hurried = event.detail === 0 && !rested;
      set({ hurried });
      return !hurried;
    },
  };
}
