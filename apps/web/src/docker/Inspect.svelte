<script lang="ts">
  import { untrack } from 'svelte';
  import Button from '../lib/Button.svelte';
  import Skeleton from '../lib/Skeleton.svelte';
  import { bytes, plain } from '../lib/format';
  import { slow } from '../lib/slow.svelte';
  import { toast } from '../lib/toast.svelte';
  import SshActions from '../SshActions.svelte';
  import { lines, type Inspection } from './api';
  import { failure, type DockerPage, type Failure } from './page.svelte';

  let { page, id }: { page: DockerPage; id: string } = $props();

  let data = $state.raw<Inspection>();
  let failed = $state.raw<Failure>();
  let reveal = $state(false),
    pending = $state(false),
    asked = 0;
  async function load(show: boolean) {
    const mine = ++asked;
    // Hiding must not depend on the server.
    if (!show && reveal) {
      data = undefined;
      reveal = false;
    }
    pending = true;
    failed = undefined;
    try {
      const reply = await page.call({ action: 'inspect', id, reveal: show });
      if (mine !== asked) return;
      if (!reply.inspect) throw new Error('The runtime sent no details.');
      data = reply.inspect;
      reveal = show;
    } catch (error) {
      if (mine === asked)
        failed = failure(error, 'Could not inspect the container.');
    } finally {
      if (mine === asked) pending = false;
    }
  }
  untrack(() => void load(false));
  const waiting = slow(() => pending && !data);

  const all = (values: string[]) =>
    values.map((v) => plain(v, 500)).join(', ') || 'None';
  const facts = $derived.by((): [string, string][] => {
    const s = data?.summary;
    if (!s) return [];
    return [
      ['Image', plain(s.image, 300)],
      [
        'Command',
        s.command.map((part) => plain(part, 500)).join(' ') || 'None',
      ],
      ['Created', plain(s.created, 60)],
      [
        'State',
        `${plain(s.state, 20)}${s.health ? `, ${plain(s.health, 20)}` : ''}${s.exitCode != null ? `, exit code ${s.exitCode}` : ''}`,
      ],
      ['Restart policy', plain(s.restart, 60) || 'no'],
      [
        'Ports',
        all(
          s.ports.map((p) =>
            p.host ? `${p.host}→${p.container}` : p.container,
          ),
        ),
      ],
      [
        'Mounts',
        all(
          s.mounts.map(
            (m) =>
              `${m.source} → ${m.target}${m.readOnly ? ' (read only)' : ''}`,
          ),
        ),
      ],
      [
        'Networks',
        all(s.networks.map((n) => `${n.network} ${n.addresses.join(' ')}`)),
      ],
      [
        'Limits',
        [
          s.limits.cpus == null ? 'CPU unlimited' : `${s.limits.cpus} CPUs`,
          s.limits.memory == null
            ? 'memory unlimited'
            : `${bytes(s.limits.memory)} memory`,
        ].join(', '),
      ],
      ['Labels', all(Object.entries(s.labels).map(([k, v]) => `${k}=${v}`))],
      ['Environment', all(s.environment)],
    ];
  });
  async function copy() {
    try {
      await navigator.clipboard.writeText(data?.raw ?? '');
      toast({ text: 'Copied', tone: 'ok' });
    } catch {
      toast({ text: 'Could not copy. Clipboard unavailable.', tone: 'bad' });
    }
  }
</script>

{#if failed}
  <p class="note" role="alert">{failed.message}</p>
  <SshActions
    code={failed.code}
    hostKey={failed.hostKey}
    onsignin={() => load(reveal)}
    onretry={() => load(reveal)}
  />
  <Button size="sm" onclick={() => load(reveal)}>Retry</Button>
{/if}
{#if data}
  <div class="tools">
    <Button size="sm" busy={pending} onclick={() => load(!reveal)}>
      {reveal ? 'Hide values' : 'Show values'}
    </Button>
    <Button size="sm" onclick={copy}>Copy JSON</Button>
    {#if !reveal}<span class="note">Environment values are masked.</span>{/if}
  </div>
  <dl>
    {#each facts as [term, value] (term)}
      <dt>{term}</dt>
      <dd>{value}</dd>
    {/each}
  </dl>
  <details>
    <summary>Raw JSON</summary>
    <pre>{lines(data.raw, 1_000_000)}</pre>
  </details>
{:else if waiting.current !== 'none'}
  <Skeleton rows={6} label="Loading details" />
  {#if waiting.current === 'message'}<p class="note" role="status">
      Still working…
    </p>{/if}
{/if}

<style>
  .tools {
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    gap: var(--s-3);
  }
  dl {
    display: grid;
    grid-template-columns: max-content minmax(0, 1fr);
    gap: var(--s-2) var(--s-4);
    margin: 0;
  }
  dt {
    color: var(--c-text-2);
  }
  dd {
    margin: 0;
    overflow-wrap: anywhere;
  }
  pre {
    margin: 0;
    max-height: 50vh;
    overflow: auto;
    white-space: pre-wrap;
    overflow-wrap: anywhere;
  }
  .note {
    margin: 0;
    color: var(--c-text-2);
  }
</style>
