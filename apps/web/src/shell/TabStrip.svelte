<script lang="ts">
  import { ChevronLeft, ChevronRight, X } from '@lucide/svelte';
  import { tick, untrack } from 'svelte';
  import { match } from '../lib/keys';
  import {
    contextTarget,
    openMenu,
    type MenuItem,
  } from '../lib/menu-state.svelte';
  import { pushOverlay } from '../lib/overlays';
  import { tabMark } from '../state/marks';
  import {
    connect,
    markSession,
    requestClose,
    sessions,
  } from '../state/sessions.svelte';
  import {
    isVisible,
    moveTab,
    selectTab,
    splitBeside,
    workspace,
  } from '../state/tabs.svelte';
  import TabIcon from './TabIcon.svelte';

  const SLOP = 6,
    EDGE = 32,
    LONG_PRESS = 500;
  let strip: HTMLDivElement;
  let scroller: HTMLDivElement;
  let overflow = $state(false),
    more = $state({ left: false, right: false });

  function measure() {
    overflow = scroller.scrollWidth > strip.clientWidth + 1;
    more = {
      left: scroller.scrollLeft > 1,
      right:
        scroller.scrollLeft + scroller.clientWidth < scroller.scrollWidth - 1,
    };
  }
  // The active tab is in full view, without taking the focus from the panel.
  function reveal() {
    scroller.querySelector('.selected')?.scrollIntoView({
      block: 'nearest',
      inline: 'nearest',
    });
    measure();
  }
  $effect(() => {
    const observer = new ResizeObserver(() => reveal());
    observer.observe(strip);
    observer.observe(scroller);
    return () => observer.disconnect();
  });
  $effect(() => {
    workspace.active;
    workspace.tabs.map((tab) => tab.title);
    void tick().then(() => untrack(reveal));
  });
  $effect(() => {
    // What is shown has been seen.
    for (const id of workspace.visibleTabs)
      untrack(() => markSession(id, { unseen: false }));
  });

  function scrollBy(direction: number) {
    scroller.scrollLeft += direction * 120;
  }
  function hold(direction: number) {
    return (node: HTMLElement) => {
      let timer: ReturnType<typeof setTimeout> | undefined;
      const stop = () => clearTimeout(timer);
      const repeat = (delay: number) => {
        scrollBy(direction);
        timer = setTimeout(() => repeat(100), delay);
      };
      const down = (event: PointerEvent) => {
        if (event.button === 0) repeat(400);
      };
      // A click without a pointer, as from a screen reader.
      const click = (event: MouseEvent) => {
        if (event.detail === 0) scrollBy(direction);
      };
      node.addEventListener('pointerdown', down);
      node.addEventListener('click', click);
      for (const name of ['pointerup', 'pointerleave', 'pointercancel'])
        node.addEventListener(name, stop);
      return () => {
        stop();
        node.removeEventListener('pointerdown', down);
        node.removeEventListener('click', click);
        for (const name of ['pointerup', 'pointerleave', 'pointercancel'])
          node.removeEventListener(name, stop);
      };
    };
  }
  function wheel(event: WheelEvent) {
    if (!event.shiftKey && Math.abs(event.deltaY) > Math.abs(event.deltaX))
      scroller.scrollLeft += event.deltaY;
  }

  // ---- Closing and the keyboard ----

  const focusActive = () =>
    scroller
      .querySelector<HTMLElement>(
        `[data-tab="${workspace.active}"] [role="tab"]`,
      )
      ?.focus();
  async function closeTabs(ids: string[], refocus: boolean) {
    requestClose(...ids);
    await tick();
    // A question takes the focus itself.
    if (
      !sessions.closing &&
      !workspace.discarding &&
      (refocus || document.activeElement === document.body)
    )
      focusActive();
  }
  async function keydown(event: KeyboardEvent, id: string) {
    const action = match(event, 'tabs');
    if (action === 'move-tab-left' || action === 'move-tab-right') {
      event.preventDefault();
      moveTab(id, action === 'move-tab-left' ? -1 : 1);
      await tick();
      scroller
        .querySelector<HTMLElement>(`[data-tab="${id}"] [role="tab"]`)
        ?.focus();
    } else if (action === 'close-tab') {
      event.preventDefault();
      if (id !== 'dashboard') void closeTabs([id], true);
    } else if (['ArrowLeft', 'ArrowRight', 'Home', 'End'].includes(event.key)) {
      event.preventDefault();
      const count = workspace.tabs.length;
      const index = workspace.tabs.findIndex((t) => t.id === id);
      const next =
        event.key === 'Home'
          ? 0
          : event.key === 'End'
            ? count - 1
            : (index + (event.key === 'ArrowRight' ? 1 : -1) + count) % count;
      selectTab(workspace.tabs[next].id, event.shiftKey);
      await tick();
      focusActive();
    }
  }
  function menu(id: string): MenuItem[] {
    const index = workspace.tabs.findIndex((t) => t.id === id);
    const closable = (from: number) =>
      workspace.tabs
        .slice(from)
        .map((t) => t.id)
        .filter((other) => other !== 'dashboard' && other !== id);
    const session = sessions.list.find((s) => s.id === id);
    const alone = workspace.tabs.length < 2;
    return [
      {
        label: 'Close',
        keys: 'close-tab',
        disabled: id === 'dashboard',
        run: () => void closeTabs([id], true),
      },
      {
        label: 'Close others',
        disabled: !closable(0).length,
        run: () => void closeTabs(closable(0), true),
      },
      {
        label: 'Close to the right',
        disabled: !closable(index + 1).length,
        run: () => void closeTabs(closable(index + 1), true),
      },
      'separator',
      {
        label: 'Split right',
        disabled: alone,
        run: () => splitBeside(id, false),
      },
      {
        label: 'Split down',
        disabled: alone,
        run: () => splitBeside(id, true),
      },
      ...(session && !session.shell
        ? [
            {
              label: 'Duplicate',
              run: () =>
                connect(session.host, session.quick, session.directory),
            },
          ]
        : []),
      'separator',
      {
        label: 'Move left',
        keys: 'move-tab-left',
        disabled: index === 0,
        run: () => moveTab(id, -1),
      },
      {
        label: 'Move right',
        keys: 'move-tab-right',
        disabled: index === workspace.tabs.length - 1,
        run: () => moveTab(id, 1),
      },
    ];
  }

  // ---- Reordering with the pointer ----

  type Press = {
    id: string;
    pointer: number;
    touch: boolean;
    x: number;
    y: number;
    at: number;
    /** The long press opened the menu. */
    held: boolean;
    moved: boolean;
    index: number;
  };
  let press: Press | null = null;
  let dragged = $state(''),
    line = $state<number | null>(null);
  let suppressClick = false,
    end = () => {};

  function contextMenuOf(id: string, title: string) {
    return contextTarget((at) => {
      if (press?.touch) press.held = true;
      openMenu(at, menu(id), `${title} tab`);
    });
  }
  function place(x: number) {
    if (!press) return;
    const tabs = [...scroller.querySelectorAll<HTMLElement>('.workspace-tab')];
    const boxes = tabs.map((tab) => tab.getBoundingClientRect());
    let index = boxes.findIndex((box) => x <= box.left + box.width / 2);
    if (index < 0) index = boxes.length;
    press.index = index;
    const edge =
      index < boxes.length ? boxes[index].left - 2 : boxes.at(-1)!.right + 2;
    const bounds = strip.getBoundingClientRect();
    line = Math.max(0, Math.min(bounds.width - 2, edge - bounds.left - 1));
  }
  function pointerdown(event: PointerEvent, id: string) {
    if (
      event.button !== 0 ||
      !event.isPrimary ||
      (event.target as Element).closest('.close-tab')
    )
      return;
    end();
    press = {
      id,
      pointer: event.pointerId,
      touch: event.pointerType === 'touch',
      x: event.clientX,
      y: event.clientY,
      at: performance.now(),
      held: false,
      moved: false,
      index: 0,
    };
    let x = event.clientX,
      pop = () => {},
      auto: ReturnType<typeof setInterval> | undefined;
    const move = (event: PointerEvent) => {
      if (!press || event.pointerId !== press.pointer) return;
      x = event.clientX;
      if (!press.moved) {
        if (Math.hypot(x - press.x, event.clientY - press.y) <= SLOP) return;
        if (press.touch) {
          // Without a long press the finger scrolls the strip.
          if (!press.held && performance.now() - press.at < LONG_PRESS)
            return end();
          openMenu(document.body, [], '');
        }
        press.moved = true;
        dragged = press.id;
        pop = pushOverlay({ element: () => strip, escape: () => end() });
        auto = setInterval(() => {
          const bounds = scroller.getBoundingClientRect();
          if (x < bounds.left + EDGE) scroller.scrollLeft -= 8;
          else if (x > bounds.right - EDGE) scroller.scrollLeft += 8;
          else return;
          place(x);
        }, 30);
      }
      place(x);
    };
    const up = (event: PointerEvent) => {
      if (!press || event.pointerId !== press.pointer) return;
      if (press.moved) {
        const from = workspace.tabs.findIndex((t) => t.id === press!.id);
        const to = press.index > from ? press.index - 1 : press.index;
        moveTab(press.id, to - from);
        suppressClick = true;
        setTimeout(() => (suppressClick = false));
      }
      end();
    };
    // A held finger must not start to scroll the strip.
    const touch = (event: TouchEvent) => {
      if (press && (press.held || press.moved)) event.preventDefault();
    };
    const cancel = () => end();
    window.addEventListener('pointermove', move);
    window.addEventListener('pointerup', up);
    window.addEventListener('pointercancel', cancel);
    window.addEventListener('touchmove', touch, { passive: false });
    end = () => {
      window.removeEventListener('pointermove', move);
      window.removeEventListener('pointerup', up);
      window.removeEventListener('pointercancel', cancel);
      window.removeEventListener('touchmove', touch);
      clearInterval(auto);
      pop();
      press = null;
      dragged = '';
      line = null;
      end = () => {};
    };
  }
  $effect(() => () => end());
</script>

<div class="tab-strip" bind:this={strip}>
  {#if overflow}<button
      class="tab-arrow"
      aria-label="Scroll tabs left"
      title="Scroll tabs left"
      tabindex="-1"
      style:visibility={more.left ? 'visible' : 'hidden'}
      {@attach hold(-1)}
    >
      <ChevronLeft />
    </button>{/if}
  <div
    class="tab-scroll"
    role="tablist"
    aria-multiselectable="true"
    aria-label="Workspace tabs"
    data-more-left={more.left || undefined}
    data-more-right={more.right || undefined}
    bind:this={scroller}
    onscroll={measure}
    onwheel={wheel}
  >
    {#each workspace.tabs as tab (tab.id)}
      {const mark = $derived(tabMark(tab.id))}
      <!-- svelte-ignore a11y_click_events_have_key_events -->
      <div
        class={[
          'workspace-tab',
          {
            selected: workspace.active === tab.id,
            'multi-selected':
              workspace.selectedTabs.includes(tab.id) ||
              (workspace.inSplit && isVisible(tab.id)),
            dragged: dragged === tab.id,
          },
        ]}
        style={`--chars:${tab.title.length}`}
        data-tab={tab.id}
        role="presentation"
        onpointerdown={(event) => pointerdown(event, tab.id)}
        onclick={(event) => {
          if (event.target === event.currentTarget)
            selectTab(tab.id, event.shiftKey);
        }}
        onmousedown={(event) => {
          // No automatic scrolling with the middle button.
          if (event.button === 1) event.preventDefault();
        }}
        onauxclick={(event) => {
          if (event.button !== 1 || tab.id === 'dashboard') return;
          event.preventDefault();
          void closeTabs([tab.id], false);
        }}
        {@attach contextMenuOf(tab.id, tab.title)}
      >
        <button
          role="tab"
          title={mark ? `${tab.title} · ${mark.text}` : tab.title}
          aria-label={tab.title}
          aria-describedby={`tab-about-${tab.id}`}
          aria-selected={isVisible(tab.id) ||
            workspace.selectedTabs.includes(tab.id)}
          aria-controls={`panel-${tab.id}`}
          tabindex={workspace.active === tab.id ? 0 : -1}
          onkeydown={(event) => void keydown(event, tab.id)}
          onclick={(event) => {
            if (!suppressClick) selectTab(tab.id, event.shiftKey);
          }}
        >
          <TabIcon kind={tab.kind} /><span class="tab-title">{tab.title}</span>
          {#if mark}<i
              class="tab-state"
              data-state={mark.state}
              aria-hidden="true"
            ></i>{/if}
          <span id={`tab-about-${tab.id}`} hidden>
            {mark ? `${mark.text}. ` : ''}{tab.id === 'dashboard'
              ? ''
              : 'Delete closes this tab.'}
          </span>
        </button>{#if tab.id !== 'dashboard'}<button
            class="close-tab"
            title={`Close ${tab.title}`}
            tabindex="-1"
            aria-hidden="true"
            onmousedown={(event) => event.preventDefault()}
            onclick={() => void closeTabs([tab.id], false)}
          >
            <X />
          </button>{/if}
      </div>{/each}
  </div>
  {#if overflow}<button
      class="tab-arrow"
      aria-label="Scroll tabs right"
      title="Scroll tabs right"
      tabindex="-1"
      style:visibility={more.right ? 'visible' : 'hidden'}
      {@attach hold(1)}
    >
      <ChevronRight />
    </button>{/if}
  {#if line !== null}<div
      class="tab-insert"
      style:left={`${line}px`}
    ></div>{/if}
</div>
