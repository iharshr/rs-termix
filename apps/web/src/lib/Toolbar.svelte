<script lang="ts">
  import type { Snippet } from 'svelte';
  import type { HTMLAttributes } from 'svelte/elements';
  import type { Attachment } from 'svelte/attachments';
  import { TYPING } from './guard';
  import { focusables } from './overlays';
  let {
    label,
    start,
    children,
    end,
    class: className,
    ...rest
  }: {
    label: string;
    start?: Snippet;
    children: Snippet;
    end?: Snippet;
  } & Omit<HTMLAttributes<HTMLDivElement>, 'children'> = $props();

  // One stop for Tab, arrows inside. A text field keeps its own stop, because
  // arrows belong to its text.
  const FIELD = `${TYPING}, input`;
  const oneStop: Attachment<HTMLElement> = (bar) => {
    let current: HTMLElement | undefined;
    const controls = () =>
      focusables(bar).filter((element) => !element.closest('[popover]'));
    function update() {
      const buttons = controls().filter((element) => !element.matches(FIELD));
      if (!current || !buttons.includes(current)) current = buttons[0];
      for (const button of buttons) {
        const index = button === current ? 0 : -1;
        if (button.tabIndex !== index) button.tabIndex = index;
      }
    }
    function focusin(event: FocusEvent) {
      const target = event.target as HTMLElement;
      if (target.matches(FIELD) || !controls().includes(target)) return;
      current = target;
      update();
    }
    function keydown(event: KeyboardEvent) {
      const from = event.target as HTMLElement;
      if (event.defaultPrevented || from.matches(FIELD)) return;
      if (event.altKey || event.ctrlKey || event.metaKey || event.shiftKey)
        return;
      const all = controls(),
        index = all.indexOf(from);
      const next = {
        ArrowRight: index + 1,
        ArrowLeft: index - 1,
        Home: 0,
        End: all.length - 1,
      }[event.key];
      if (index < 0 || next === undefined) return;
      event.preventDefault();
      all[(next + all.length) % all.length].focus();
    }
    update();
    const observer = new MutationObserver(update);
    observer.observe(bar, {
      subtree: true,
      childList: true,
      // A link of Button changes the last three when it becomes busy or blocked.
      attributeFilter: [
        ...['disabled', 'hidden', 'class'],
        ...['tabindex', 'href', 'aria-disabled'],
      ],
    });
    bar.addEventListener('focusin', focusin);
    bar.addEventListener('keydown', keydown);
    return () => {
      observer.disconnect();
      bar.removeEventListener('focusin', focusin);
      bar.removeEventListener('keydown', keydown);
    };
  };
</script>

<div
  {...rest}
  class={['ui-toolbar', className]}
  role="toolbar"
  aria-label={label}
  {@attach oneStop}
>
  {#if start}<div class="part">{@render start()}</div>{/if}
  <div class="part main">{@render children()}</div>
  {#if end}<div class="part">{@render end()}</div>{/if}
</div>

<style>
  .ui-toolbar.ui-toolbar {
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    gap: var(--s-4);
    min-width: 0;
    padding: var(--s-2) var(--inset);
  }
  .part {
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    gap: var(--s-4);
    min-width: 0;
  }
  .main {
    flex: 1 1 auto;
  }
  /* A text field alone has no width of its own. */
  .main:has(> :global(:is(.ui-input, .ui-select, .ui-field))) {
    min-width: min(10rem, 100%);
  }
  .main > :global(:is(.ui-input, .ui-select, .ui-field)) {
    flex: 1 1 10rem;
    width: auto;
    max-width: 20rem;
  }
</style>
