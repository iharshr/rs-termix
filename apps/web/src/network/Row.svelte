<script lang="ts">
  import type { Snippet } from 'svelte';
  import { EllipsisVertical } from '@lucide/svelte';
  import { Button, Menu, StatusDot, Switch, type MenuItem } from '../lib';
  // One VPN or tunnel: what it is, how it is, and one switch.
  let {
    name,
    caption,
    dot,
    text,
    word,
    alert = false,
    notice,
    failure,
    on,
    busy,
    reason,
    menu,
    ontoggle,
    actions,
  }: {
    name: string;
    caption?: string;
    dot: 'on' | 'busy' | 'warn' | 'bad' | 'off';
    /** The second line. Wrapped, never cut. */
    text: string;
    /** The state to read out when it changes. */
    word: string;
    /** `text` is an error. */
    alert?: boolean;
    notice?: string;
    /** Why the last action on this row did not work. */
    failure?: string;
    on: boolean;
    busy: boolean;
    /** Why it cannot be switched on. */
    reason?: string;
    menu: () => MenuItem[];
    ontoggle: (next: boolean) => void;
    actions?: Snippet;
  } = $props();
</script>

<li class="network-row" aria-label={name} data-state={dot}>
  <StatusDot state={dot} label={word || 'Needs attention'} hideLabel />
  <div class="what">
    <h3>{name}</h3>
    {#if caption}<p class="caption">{caption}</p>{/if}
    <p
      class="state"
      data-bad={alert || undefined}
      role={alert ? 'alert' : null}
    >
      {text}
    </p>
    {#if notice}<p class="notice" role="status">{notice}</p>{/if}
    {#if failure}<p class="state" data-bad role="alert">{failure}</p>{/if}
    {#if actions}<div class="actions">{@render actions()}</div>{/if}
  </div>
  <Switch
    checked={on}
    {busy}
    label={on || busy ? `Disconnect ${name}` : `Connect ${name}`}
    about={name}
    stateText={word}
    {reason}
    disabled={reason && !on && !busy ? undefined : false}
    onchange={ontoggle}
  />
  <Menu items={menu} label={name} placement="bottom-end">
    {#snippet trigger(props)}
      <Button
        {...props}
        variant="ghost"
        iconOnly
        icon={EllipsisVertical}
        label={`More for ${name}`}
      />
    {/snippet}
  </Menu>
</li>

<style>
  .network-row {
    display: grid;
    grid-template-columns: auto minmax(0, 1fr) auto auto;
    align-items: start;
    gap: var(--s-4);
    padding: var(--s-4) var(--s-5);
    border-top: var(--border-width) solid var(--c-line);
  }
  .network-row:first-child {
    border-top: 0;
  }
  /* In line with the name beside a taller switch. */
  .network-row > :global(.ui-dot) {
    height: var(--hit);
  }
  .what {
    display: flex;
    flex-direction: column;
    gap: var(--s-1);
    min-width: 0;
    padding: calc((var(--hit) - var(--lh-strong)) / 2) 0;
  }
  h3,
  p {
    margin: 0;
    overflow-wrap: anywhere;
  }
  h3 {
    font: var(--fw-strong) var(--fs-strong) / var(--lh-strong) var(--font-mono);
  }
  .caption,
  .notice {
    color: var(--c-text-2);
    font: var(--fw-caption) var(--fs-caption) / var(--lh-caption)
      var(--font-mono);
  }
  .notice {
    color: var(--c-warn);
    font-family: var(--font-prose);
  }
  .state {
    font: var(--fw-body) var(--fs-body) / var(--lh-body) var(--font-prose);
  }
  .state[data-bad] {
    color: var(--c-bad);
  }
  .actions {
    display: flex;
    flex-wrap: wrap;
    gap: var(--s-4);
    margin-top: var(--s-2);
  }
  .actions:not(:has(*)) {
    display: none;
  }
</style>
