<script lang="ts">
  import { tick } from 'svelte';
  import Button from './Button.svelte';
  import ToastRow from './ToastRow.svelte';
  import { isModalOpen, onOverlays, restoreFocus } from './overlays';
  import { region, type ToastItem } from './toast.svelte';

  const VISIBLE = 3;
  let element: HTMLElement;
  let modal = $state(false),
    all = $state(false),
    hovered = $state(false),
    focused = $state(false),
    hidden = $state(false);
  let before: Element | null = null;

  const items = $derived(region.items);
  // Behind a modal nobody can read or reach a new toast, so it waits.
  let raised: ToastItem[] = [];
  const visible = $derived.by(() => {
    const ready = modal ? items.filter((item) => raised.includes(item)) : items;
    return all ? ready : ready.slice(0, VISIBLE);
  });
  const more = $derived(modal ? 0 : items.length - visible.length);
  const paused = $derived(modal || hovered || focused || hidden);
  $effect(() => {
    raised = visible;
    if (!items.length) all = false;
    // A toast with the same key can replace the one that has the focus.
    if (focused && !element.contains(document.activeElement)) {
      focused = false;
      if (document.activeElement === document.body) restoreFocus(before);
    }
  });

  const waiting = $derived(items.length > 0 || region.news.length > 0);
  $effect.pre(() => {
    if (!waiting) return;
    const check = () => (modal = isModalOpen());
    check();
    // The old dialogs are not in the stack of overlays.
    const observer = new MutationObserver(check);
    observer.observe(document.documentElement, {
      subtree: true,
      childList: true,
      attributeFilter: ['open', 'aria-modal'],
    });
    const stop = onOverlays(check);
    return () => {
      observer.disconnect();
      stop();
    };
  });

  // A live region reads what is added to it. What was read goes later, so it
  // is not found by someone who walks through the page.
  $effect(() => {
    if (modal) return;
    const ids = region.news.map((item) => item.id);
    if (!ids.length) return;
    const timer = setTimeout(() => ids.forEach(region.announced), 5000);
    return () => clearTimeout(timer);
  });

  $effect(() =>
    region.connect(() => {
      const newest = [...element.querySelectorAll<HTMLElement>('.ui-toast')].at(
        -1,
      );
      newest?.focus();
      return !!newest && document.activeElement === newest;
    }),
  );

  async function dismiss(item: ToastItem) {
    const own = element.contains(document.activeElement);
    // First, because the action may open something that takes the focus.
    if (own) restoreFocus(before);
    region.dismiss(item.id);
    await tick();
    if (!visible.length) hovered = false;
  }
  async function showAll(event: MouseEvent) {
    const rows = () => element.querySelectorAll<HTMLElement>('.ui-toast');
    const shown = rows().length;
    // The button goes. From the keyboard, the focus goes on to what it showed;
    // first to a toast that stays, or it would leave the region.
    const keyboard = event.detail === 0;
    if (keyboard) rows()[shown - 1]?.focus();
    all = true;
    await tick();
    if (keyboard) rows()[shown]?.focus();
  }
</script>

<!-- The focus can be moved while the window does not have it, without events. -->
<svelte:window
  onfocus={() => (focused &&= element.contains(document.activeElement))}
/>
<svelte:document
  onvisibilitychange={() => (hidden = document.visibilityState === 'hidden')}
/>

<!-- svelte-ignore a11y_no_noninteractive_element_interactions -->
<section
  bind:this={element}
  class="ui-toasts"
  aria-label="Messages"
  aria-hidden={visible.length ? undefined : 'true'}
  data-testid="toast-region"
  data-all={all || undefined}
  onpointerover={() => (hovered = true)}
  onpointerleave={() => (hovered = false)}
  onfocusin={(event) => {
    const from = event.relatedTarget;
    // From nowhere: also when the window gets the focus back.
    if (from instanceof Element) {
      if (!element.contains(from)) before = from;
    } else if (!focused) before = null;
    focused = true;
  }}
  onfocusout={(event) => {
    // A window that loses the focus keeps its active element.
    focused = element.contains(
      (event.relatedTarget as Node | null) ?? document.activeElement,
    );
  }}
>
  {#each visible as item (item.id)}
    <ToastRow {item} {paused} ondismiss={() => void dismiss(item)} />
  {/each}
  {#if more > 0}
    <div class="more">
      <Button size="sm" onclick={showAll}>+{more} more</Button>
    </div>
  {/if}
</section>
<div class="live" aria-live="polite">
  {#if !modal}{#each region.news.filter((item) => !item.assertive) as item (item.id)}
      <p>{item.text}</p>
    {/each}{/if}
</div>
<div class="live" aria-live="assertive">
  {#if !modal}{#each region.news.filter((item) => item.assertive) as item (item.id)}
      <p>{item.text}</p>
    {/each}{/if}
</div>

<style>
  .ui-toasts.ui-toasts {
    position: fixed;
    right: var(--s-5);
    /* Of a fixed height: a box that grows upwards would count as a shift. */
    top: calc(var(--bar-tabs) + var(--s-4));
    bottom: calc(var(--bar-status) + var(--s-5));
    z-index: var(--z-toast);
    display: flex;
    /* A new one goes on top, so those on screen stay where they are. */
    flex-direction: column-reverse;
    align-items: flex-end;
    gap: var(--s-4);
    width: min(22.5rem, calc(100vw - 2 * var(--s-5)));
    /* The gaps between toasts belong to the page. */
    pointer-events: none;
    overflow: visible;
  }
  .ui-toasts.ui-toasts[data-all] {
    overflow: auto;
  }
  .more {
    pointer-events: auto;
  }
  .live {
    position: absolute;
    width: 1px;
    height: 1px;
    overflow: hidden;
    clip-path: inset(50%);
  }
  @media (width < 700px) {
    .ui-toasts.ui-toasts {
      inset: calc(var(--bar-tabs) + var(--s-4)) var(--s-4) auto;
      flex-direction: column;
      width: auto;
      max-height: calc(100dvh - var(--bar-tabs) - var(--s-8));
      align-items: stretch;
    }
    .more {
      align-self: flex-end;
    }
  }
</style>
