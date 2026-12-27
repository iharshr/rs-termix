<script lang="ts">
  import { tick, untrack, type Snippet } from 'svelte';
  import type { HTMLDialogAttributes } from 'svelte/elements';
  import { X } from '@lucide/svelte';
  import Button from './Button.svelte';
  import { isTyping, typingGuard, type GuardState } from './guard';
  import { pushOverlay, restoreFocus, tabbables } from './overlays';
  import { ids, type Icon as IconType } from './types';

  type Why = 'escape' | 'backdrop' | 'button';
  /** What a guarded footer may use for its final button. */
  type Guarded = {
    armed: boolean;
    /** False for a key press that came too soon after another one. */
    deliberate: (event: MouseEvent) => boolean;
  };
  let {
    open,
    title,
    onclose,
    size = 'sm',
    tone = 'default',
    icon: Icon,
    closeButton = false,
    dismissable = true,
    backdrop = true,
    guard = false,
    subject,
    busy = false,
    describedby,
    children,
    footer,
    class: className,
    onkeydown,
    onkeyup,
    oninput,
    onchange,
    ...rest
  }: {
    open: boolean;
    title: string;
    /** Asks the parent to set `open` to false. */
    onclose: (why: Why) => void;
    size?: 'sm' | 'md' | 'lg';
    tone?: 'default' | 'danger';
    icon?: IconType;
    closeButton?: boolean;
    dismissable?: boolean;
    /**
     * False for a question that a click beside it must not answer. Do not
     * ignore 'backdrop' in `onclose` instead: the dialog would take it for an
     * answer, and the next question for one that nobody typed over.
     */
    backdrop?: boolean;
    /**
     * For a dialog that the program opens: keys count after 700 ms. If the
     * same dialog can ask one question after another, `subject` is needed too.
     */
    guard?: boolean;
    /**
     * Names the question, for example with the id of a prompt. A new value in
     * an open dialog is a new question: the guard starts again. Empty the
     * fields, or put them in `{#key subject}`.
     */
    subject?: string;
    busy?: boolean;
    describedby?: string;
    children: Snippet;
    footer?: Snippet<[Guarded]>;
  } & Omit<
    HTMLDialogAttributes,
    'open' | 'title' | 'onclose' | 'children' | 'aria-describedby'
  > = $props();

  const uid = $props.id();
  let dialog = $state<HTMLDialogElement>();
  // The content stays while the dialog fades out.
  let gone = $state(true);
  let guarded = $state<GuardState>({
    armed: true,
    manual: false,
    hurried: false,
  });
  const typing = typingGuard((next) => (guarded = next));
  let dirty = false,
    outside = false;
  // The question on screen, and whether the last thing done here was an answer
  // to it. Otherwise the next question came by itself, perhaps under a typist.
  let asked: string | undefined,
    engaged = false;

  $effect(() => {
    const element = dialog;
    if (open && element) return untrack(() => show(element));
  });

  $effect(() => {
    const next = subject;
    untrack(() => {
      if (dialog?.open && next !== asked) ask(dialog, !engaged);
    });
  });

  function ask(element: HTMLDialogElement, wasTyping: boolean) {
    asked = subject;
    dirty = outside = engaged = false;
    if (guard) typing.start(element, wasTyping, () => focusFirst(element));
    else focusFirst(element);
  }
  function showModal(element: HTMLDialogElement) {
    // Reopened just as its fade-out ends, a dialog in Chrome does not take
    // focus, unless its styles are brought up to date first.
    void getComputedStyle(element).getPropertyValue('overlay');
    element.showModal();
  }
  function show(element: HTMLDialogElement) {
    const opener = document.activeElement;
    const wasTyping = isTyping(opener);
    gone = false;
    // Modal: the rest of the page, terminals included, cannot take focus.
    showModal(element);
    const pop = pushOverlay({
      element: () => element,
      modal: true,
      escape(event) {
        if (guard) typing.keydown(event);
        close('escape');
      },
    });
    ask(element, wasTyping);
    return () => {
      typing.reset();
      pop();
      element.close();
      restoreFocus(opener);
      void Promise.allSettled(
        element.getAnimations().map((animation) => animation.finished),
      ).then(() => {
        if (!element.open) gone = true;
      });
    };
  }
  function focusFirst(element: HTMLElement) {
    const target =
      element.querySelector<HTMLElement>('[data-autofocus]:not(:disabled)') ??
      tabbables(element).find((field) =>
        field.matches('input, select, textarea'),
      ) ??
      element.querySelector<HTMLElement>(
        '.ui-btn[data-variant="primary"]:not(:disabled)',
      ) ??
      tabbables(element)[0];
    (target ?? element).focus();
  }
  function close(why: Why) {
    if (busy || (why !== 'button' && !dismissable)) return;
    engaged = true;
    onclose(why);
  }
  // The browser can close a modal by itself, on a repeated Escape or with the
  // back gesture of a phone.
  async function closed() {
    if (!open || !dialog || dialog.open) return;
    close('escape');
    await tick();
    if (open && dialog && !dialog.open) {
      showModal(dialog);
      focusFirst(dialog);
    }
  }
  // An id of the content is only good while there is content.
  const filled = $derived(open || !gone);
  const beyond = (event: MouseEvent) => {
    if (event.target !== dialog || !dialog) return false;
    const box = dialog.getBoundingClientRect();
    return (
      event.clientX < box.left ||
      event.clientX > box.right ||
      event.clientY < box.top ||
      event.clientY > box.bottom
    );
  };
  // Both before the handlers of the content, which can change the question.
  function keyed(event: KeyboardEvent) {
    if (event.repeat) return;
    if (event.key === 'Enter')
      engaged = typing.armed && !(event.target as Element).matches('textarea');
    else if (event.key.length === 1) engaged = false;
  }
  function clicked(event: MouseEvent) {
    engaged = !!(event.target as Element).closest('button, a[href]');
  }
  function deliberate(event: MouseEvent) {
    const yes = typing.deliberate(event);
    if (!yes) engaged = false;
    return yes;
  }
  function keydown(
    event: KeyboardEvent & { currentTarget: HTMLDialogElement },
  ) {
    if (guard) typing.keydown(event);
    if (!event.defaultPrevented) onkeydown?.(event);
    if (event.defaultPrevented || event.key !== 'Tab' || !dialog) return;
    // Without this Tab leaves for the browser's own controls.
    const stops = tabbables(dialog),
      from = document.activeElement;
    const [edge, next] = event.shiftKey
      ? [stops[0], stops.at(-1)]
      : [stops.at(-1), stops[0]];
    if (!next || from === edge || (event.shiftKey && from === dialog)) {
      event.preventDefault();
      next?.focus();
    }
  }
</script>

<dialog
  tabindex="-1"
  {...rest}
  bind:this={dialog}
  class={['ui-dialog', className]}
  data-size={size}
  data-variant={tone}
  data-state={busy ? 'busy' : undefined}
  aria-labelledby={filled ? `${uid}-title` : undefined}
  aria-describedby={filled
    ? ids(describedby, guard && !describedby && `${uid}-body`)
    : undefined}
  aria-busy={busy || undefined}
  onkeydowncapture={keyed}
  onclickcapture={clicked}
  onkeydown={keydown}
  onkeyup={(event) => {
    if (guard) typing.keyup(event);
    onkeyup?.(event);
  }}
  oninput={(event) => {
    dirty = true;
    oninput?.(event);
  }}
  onchange={(event) => {
    dirty = true;
    onchange?.(event);
  }}
  onpointerdown={(event) => (outside = beyond(event))}
  onclick={(event) => {
    // A press that began inside, a selection for example, is no wish to close.
    if (backdrop && outside && beyond(event) && !dirty) close('backdrop');
    outside = false;
  }}
  oncancel={(event) => {
    if (event.target !== dialog) return;
    event.preventDefault();
    close('escape');
  }}
  onclose={closed}
>
  {#if filled}
    <header>
      {#if Icon}<span class="icon"><Icon aria-hidden="true" /></span>{/if}
      <h2 id="{uid}-title">{title}</h2>
      {#if closeButton}
        <Button
          variant="ghost"
          size="sm"
          iconOnly
          icon={X}
          label="Close"
          disabled={busy}
          onclick={() => close('button')}
        />
      {/if}
    </header>
    <div class="body" id="{uid}-body">{@render children()}</div>
    {#if guarded.manual}
      <p class="note" role="status">
        You were typing. Click here or press Tab to answer.
      </p>
    {/if}
    {#if guarded.hurried}
      <p class="note" role="status">
        Keys came too quickly. Pause, then press again.
      </p>
    {/if}
    {#if footer}
      <footer>
        {@render footer({ armed: guarded.armed, deliberate })}
      </footer>
    {/if}
  {/if}
</dialog>

<style>
  .ui-dialog.ui-dialog {
    /* 420, 540 and 760. */
    --width: 26.25rem;
    display: none;
    flex-direction: column;
    width: min(var(--width), calc(100vw - 2 * var(--s-5)));
    max-width: none;
    max-height: calc(100dvh - 2 * var(--s-5));
    margin: auto;
    padding: 0;
    border: var(--border-width) solid var(--c-line-strong);
    border-radius: var(--r-3);
    background: var(--c-panel);
    color: var(--c-text);
    box-shadow: var(--shadow-dialog);
    overflow: hidden;
    opacity: 0;
    transform: translateY(var(--s-4));
    pointer-events: none;
    transition:
      opacity var(--t-exit) var(--ease-exit),
      transform var(--t-exit) var(--ease-exit),
      display var(--t-exit) allow-discrete,
      overlay var(--t-exit) allow-discrete;
  }
  .ui-dialog.ui-dialog[data-size='md'] {
    --width: 33.75rem;
  }
  .ui-dialog.ui-dialog[data-size='lg'] {
    --width: 47.5rem;
  }
  .ui-dialog.ui-dialog[open] {
    display: flex;
    opacity: 1;
    transform: none;
    pointer-events: auto;
    transition-duration: var(--t-base);
    transition-timing-function: var(--ease);
  }
  .ui-dialog.ui-dialog::backdrop {
    background: var(--c-scrim);
    opacity: 0;
    transition:
      opacity var(--t-exit) var(--ease-exit),
      display var(--t-exit) allow-discrete,
      overlay var(--t-exit) allow-discrete;
  }
  .ui-dialog.ui-dialog[open]::backdrop {
    opacity: 1;
    transition-duration: var(--t-base);
  }
  @starting-style {
    .ui-dialog.ui-dialog[open] {
      opacity: 0;
      transform: translateY(var(--s-4));
    }
    .ui-dialog.ui-dialog[open]::backdrop {
      opacity: 0;
    }
  }
  .ui-dialog.ui-dialog:focus-visible {
    outline: var(--ring-width) solid var(--c-ring);
    outline-offset: var(--ring-offset);
  }
  .ui-dialog.ui-dialog[data-variant='danger'] {
    border-top: 3px solid var(--c-bad);
  }
  header {
    display: flex;
    align-items: flex-start;
    gap: var(--s-4);
    flex: none;
    padding: var(--s-6) var(--s-6) 0;
  }
  .ui-dialog.ui-dialog h2 {
    flex: 1;
    min-width: 0;
    margin: 0;
    font: var(--fw-title) var(--fs-title) / var(--lh-title) var(--font-mono);
    overflow-wrap: anywhere;
  }
  .icon {
    display: inline-flex;
    align-items: center;
    height: var(--lh-title);
    color: var(--c-text-2);
  }
  [data-variant='danger'] .icon {
    color: var(--c-bad);
  }
  .ui-dialog.ui-dialog .icon :global(svg) {
    width: var(--icon-md);
    height: var(--icon-md);
    stroke-width: var(--icon-stroke);
  }
  .body {
    flex: 0 1 auto;
    min-height: 0;
    /* Room for the focus ring of a field at the edge. */
    padding: var(--s-4) var(--s-6);
    overflow: auto;
    font: var(--fw-body) var(--fs-body) / var(--lh-body) var(--font-prose);
    overflow-wrap: anywhere;
  }
  .body:last-child {
    padding-bottom: var(--s-6);
  }
  .ui-dialog.ui-dialog > .note {
    flex: none;
    margin: 0;
    padding: var(--s-2) var(--s-6);
    color: var(--c-warn);
    font: var(--fw-caption) var(--fs-caption) / var(--lh-caption)
      var(--font-prose);
  }
  footer {
    display: flex;
    flex-wrap: wrap;
    justify-content: flex-end;
    gap: var(--s-4);
    flex: none;
    padding: var(--s-4) var(--s-6) var(--s-6);
  }
  @media (width < 26.25rem) {
    footer {
      flex-direction: column-reverse;
      flex-wrap: nowrap;
    }
    footer > :global(.ui-btn) {
      width: 100%;
    }
  }
</style>
