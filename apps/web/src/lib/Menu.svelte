<script lang="ts">
  import type { Snippet } from 'svelte';
  import MenuPanel from './MenuPanel.svelte';
  import type { MenuItem } from './menu-state.svelte';

  /** Spread these on the button that opens the menu. */
  type TriggerProps = {
    'aria-haspopup': 'menu';
    'aria-expanded': boolean;
    'aria-controls': string | undefined;
    onclick: (event: MouseEvent) => void;
    onkeydown: (event: KeyboardEvent) => void;
  };
  let {
    items,
    label,
    trigger,
    placement = 'bottom-start',
  }: {
    /** A function is called each time the menu opens. */
    items: MenuItem[] | (() => MenuItem[]);
    label: string;
    trigger?: Snippet<[TriggerProps]>;
    placement?: 'bottom-start' | 'bottom-end';
  } = $props();

  const uid = $props.id();
  let shown = $state.raw<{
    at: HTMLElement;
    items: MenuItem[];
    first: 'first' | 'last';
  }>();
  function open(at: HTMLElement, first: 'first' | 'last') {
    shown = { at, first, items: typeof items === 'function' ? items() : items };
  }
  const button = $derived<TriggerProps>({
    'aria-haspopup': 'menu',
    'aria-expanded': !!shown,
    'aria-controls': shown && uid,
    onclick(event) {
      const element = event.currentTarget as HTMLElement;
      if (shown) {
        shown = undefined;
        element.focus();
      } else open(element, 'first');
    },
    onkeydown(event) {
      if (shown || (event.key !== 'ArrowDown' && event.key !== 'ArrowUp'))
        return;
      event.preventDefault();
      open(
        event.currentTarget as HTMLElement,
        event.key === 'ArrowUp' ? 'last' : 'first',
      );
    },
  });
</script>

{@render trigger?.(button)}
{#if shown}
  <MenuPanel
    id={uid}
    items={shown.items}
    at={shown.at}
    opener={shown.at}
    first={shown.first}
    {label}
    {placement}
    onclose={() => (shown = undefined)}
  />
{/if}
