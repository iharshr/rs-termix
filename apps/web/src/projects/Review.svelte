<script lang="ts">
  // The question before a reviewed action.
  import ConfirmDialog from '../lib/ConfirmDialog.svelte';
  import { plain } from '../lib/format';
  import {
    applySentence,
    clean,
    resourceName,
    sorted,
    type Question,
  } from './api';

  let {
    question,
    root,
    saved,
    text,
    onconfirm,
    oncancel,
  }: {
    question: Question | null;
    /** The project's folder. */
    root: string;
    saved: string;
    text: string;
    onconfirm: () => void;
    oncancel: () => void;
  } = $props();

  const action = $derived(String(question?.op.action ?? ''));
  const file = $derived(plain(String(question?.op.file ?? ''), 300));
  const folder = $derived.by(() => {
    const name = String(question?.op.file ?? '');
    const at = name.lastIndexOf('/');
    return plain(at < 0 ? root : `${root}/${name.slice(0, at)}`, 600);
  });
  const words = $derived.by((): [string, string] => {
    switch (action) {
      case 'save':
        return [`Save changes to ${file}?`, 'Save file'];
      case 'apply':
        return [`Apply this plan to ${folder}?`, 'Apply plan'];
      case 'run':
        return [`Run the playbook ${file}?`, 'Run playbook'];
      case 'check':
        return [`Check the playbook ${file}?`, 'Run check'];
      case 'syntax':
        return [`Check the syntax of ${file}?`, 'Run syntax check'];
      default:
        return [`Run terraform ${action}?`, `Run ${action}`];
    }
  });
  // The destroyed and the replaced, each with its word.
  const gone = $derived(
    action === 'apply' && question?.plan
      ? sorted(question.plan.resources)
          .filter((row) => ['delete', 'replace'].includes(row.action))
          .slice(0, 200)
          .map(
            (row) =>
              `${row.action === 'delete' ? 'destroy' : 'replace'} ${resourceName(row)}`,
          )
      : undefined,
  );
</script>

{#snippet body()}
  {#if question}
    {#if question.note}<p role="status">{question.note}</p>{/if}
    {#if action === 'apply' && question.plan}
      <p>
        {applySentence(question.plan)} This changes real infrastructure and cannot
        be undone automatically.
      </p>
    {:else}
      <p class="detail">{clean(question.detail)}</p>
    {/if}
    {#if action === 'run' && question.changes.length}
      <p role="group" aria-label="Ansible recap">
        From the last check:
        {question.changes
          .map((row) => `${row.action} ${plain(row.name, 40)}`)
          .join(', ')}.
      </p>
    {/if}
    {#if action === 'save'}
      <div class="diff">
        <div>
          <h3>Before</h3>
          <pre>{clean(saved)}</pre>
        </div>
        <div>
          <h3>After</h3>
          <pre>{clean(text)}</pre>
        </div>
      </div>
    {/if}
  {/if}
{/snippet}

<ConfirmDialog
  open={!!question}
  title={words[0]}
  verb={words[1]}
  {body}
  items={gone?.length ? gone : undefined}
  size={action === 'save' ? 'lg' : 'md'}
  tone={['apply', 'run'].includes(action) ? 'danger' : 'default'}
  busy={question?.busy}
  guard={question?.again}
  subject={question?.ticket}
  backdrop={false}
  {onconfirm}
  {oncancel}
/>

<style>
  .detail {
    white-space: pre-wrap;
    margin: 0;
  }
  p {
    overflow-wrap: anywhere;
  }
  .diff {
    display: grid;
    grid-template-columns: repeat(auto-fit, minmax(14rem, 1fr));
    gap: var(--s-4);
  }
  .diff > div {
    min-width: 0;
  }
  h3 {
    margin: 0;
    font-size: var(--fs-caption);
    color: var(--c-text-2);
  }
  pre {
    max-height: 14rem;
    overflow: auto;
    white-space: pre-wrap;
    overflow-wrap: anywhere;
    font-size: var(--fs-caption);
    background: var(--c-raised);
    border: var(--border-width) solid var(--c-line);
    border-radius: var(--r-2);
    padding: var(--s-4);
  }
</style>
