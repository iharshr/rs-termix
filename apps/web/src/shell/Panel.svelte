<script lang="ts">
  // One page in the workspace. In a split it has the header all panes share.
  import { X } from '@lucide/svelte';
  import type { Snippet } from 'svelte';
  import { tabMark } from '../state/marks';
  import { requestClose } from '../state/sessions.svelte';
  import { isVisible, workspace } from '../state/tabs.svelte';
  import TabIcon from './TabIcon.svelte';

  let {
    id,
    label,
    flow = false,
    children,
  }: {
    id: string;
    label: string;
    flow?: boolean;
    children: Snippet;
  } = $props();
  const tab = $derived(workspace.tabs.find((t) => t.id === id));
  const split = $derived(workspace.inSplit && isVisible(id));
  const mark = $derived(split ? tabMark(id) : undefined);
  // The pane that is used is the focused one.
  function focus() {
    if (split && workspace.active !== id) workspace.active = id;
  }
</script>

<!-- svelte-ignore a11y_interactive_supports_focus -->
<div
  id={`panel-${id}`}
  style:order={workspace.visibleTabs.indexOf(id)}
  data-lead={workspace.visibleTabs[0] === id}
  data-focused={(split && workspace.active === id) || undefined}
  class={[
    'workspace-panel',
    { 'flow-panel': flow, 'in-split': split, hidden: !isVisible(id) },
  ]}
  role="tabpanel"
  aria-label={label}
  onfocusin={focus}
  onpointerdown={focus}
>
  {#if split && tab}<div class="pane-header">
      <TabIcon kind={tab.kind} />
      <span class="pane-title" title={tab.title}>{tab.title}</span>
      {#if mark}<span class="pane-state">{mark.text}</span>{/if}
      {#if id !== 'dashboard'}<button
          class="icon-button pane-close"
          aria-label={`Close ${tab.title} pane`}
          title={`Close ${tab.title} pane`}
          onclick={() => requestClose(id)}
        >
          <X />
        </button>{/if}
    </div>{/if}
  <div class="pane-body">{@render children()}</div>
</div>
