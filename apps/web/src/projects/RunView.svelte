<script lang="ts">
  // One job, in the editor's place: what it does, then what it did.
  import { ArrowLeft, Square } from '@lucide/svelte';
  import Banner from '../lib/Banner.svelte';
  import Button from '../lib/Button.svelte';
  import { plain } from '../lib/format';
  import ProjectOutput from '../ProjectOutput.svelte';
  import PlanResources from './PlanResources.svelte';
  import { actionName, hasChanges, seconds, totals, type Run } from './api';

  let {
    run,
    now,
    error,
    cancelling,
    busy,
    onback,
    oncancel,
    onapply,
  }: {
    run: Run;
    now: number;
    /** Why the last poll gave no status. */
    error: string;
    cancelling: boolean;
    busy: boolean;
    onback: () => void;
    oncancel: () => void;
    onapply: () => void;
  } = $props();

  const terraform = $derived(/\.(tf|tfvars)$/.test(run.file));
  const title = $derived(`${actionName(run.action)} ${plain(run.file, 300)}`);
  const unsuccessful = $derived(/^(Failed|Cancelled)\./.test(run.detail));
  const offered = $derived(
    !run.running &&
      !unsuccessful &&
      ['preview', 'plan'].includes(run.action) &&
      !!run.plan &&
      hasChanges(run.plan),
  );
  const left = $derived(Math.max(0, Math.floor((run.validUntil - now) / 1000)));
  const expired = $derived(
    left > 0
      ? undefined
      : 'This plan expired or was used. Plan again to apply.',
  );
</script>

<section class={['run', { unsuccessful }]} aria-label="Project results">
  <div class="head">
    <h2>
      {run.running ? plain(run.phase || 'Running', 60) : title}
    </h2>
    {#if run.running}
      <span class="elapsed">{title} · {seconds(run.elapsed)}</span>
      <Button
        variant="danger"
        icon={Square}
        busy={cancelling}
        busyLabel="Cancelling…"
        onclick={oncancel}
      >
        Cancel run
      </Button>
    {:else}
      <Button variant="ghost" icon={ArrowLeft} onclick={onback}>
        Back to editor
      </Button>
    {/if}
  </div>
  {#if error}<Banner tone="bad">{error}</Banner>{/if}
  <p class="detail" role="status">{plain(run.detail, 2000)}</p>

  {#if !run.running && run.plan}
    {#if hasChanges(run.plan)}
      <div class="totals" role="group" aria-label="Terraform plan totals">
        {#each totals(run.plan) as [action, count, words] (action)}
          <span class="total" data-action={action}>
            <strong>{count}</strong>
            {words}
          </span>
        {/each}
      </div>
      <PlanResources resources={run.plan.resources} />
    {:else if !unsuccessful}
      <p>No changes. Your infrastructure matches the configuration.</p>
    {/if}
  {:else if !run.running && !terraform && run.changes.length}
    <div class="totals" role="group" aria-label="Ansible recap">
      {#each run.changes as row, index (index)}
        <span class="total" data-action={row.name}>
          <strong>{row.action}</strong>
          {plain(row.name, 40)}
        </span>
      {/each}
    </div>
  {/if}

  {#if offered}
    <div class="apply">
      <Button variant="primary" {busy} reason={expired} onclick={onapply}>
        Apply this plan…
      </Button>
      <span class="validity">
        {expired ??
          (left < 60
            ? 'Valid for less than 1 min'
            : `Valid for ${Math.floor(left / 60)} min`)}
      </span>
    </div>
  {/if}

  {#key run.job}
    <ProjectOutput
      title={`Output · ${title}`}
      output={run.output}
      open={run.running || unsuccessful || !run.plan}
    />
  {/key}
</section>

<style>
  .run {
    padding: var(--s-5) var(--s-6);
    min-width: 0;
  }
  .unsuccessful {
    box-shadow: inset 3px 0 0 var(--c-bad);
  }
  .head {
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    gap: var(--s-5);
  }
  h2 {
    margin: 0 auto 0 0;
    font: var(--fw-title) var(--fs-body) / var(--lh-body) var(--font-mono);
    overflow-wrap: anywhere;
  }
  .elapsed,
  .validity {
    color: var(--c-text-2);
    font-size: var(--fs-caption);
    overflow-wrap: anywhere;
  }
  .detail {
    overflow-wrap: anywhere;
  }
  .totals {
    display: flex;
    flex-wrap: wrap;
    gap: var(--s-4);
  }
  .total {
    border: var(--border-width) solid var(--c-line-strong);
    border-radius: var(--r-2);
    padding: var(--s-2) var(--s-4);
  }
  [data-action='delete'] strong,
  [data-action='failed'] strong,
  [data-action='unreachable'] strong {
    color: var(--c-bad);
  }
  [data-action='replace'] strong,
  [data-action='changed'] strong {
    color: var(--c-warn);
  }
  .apply {
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    gap: var(--s-5);
    margin-top: var(--s-5);
  }
</style>
