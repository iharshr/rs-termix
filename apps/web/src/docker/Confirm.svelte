<script lang="ts">
  // The question before a reviewed action, with the words of each one.
  import { untrack } from 'svelte';
  import ConfirmDialog from '../lib/ConfirmDialog.svelte';
  import { plain } from '../lib/format';
  import { count, type Op, type Review } from './api';
  import type { DockerPage } from './page.svelte';

  let { page }: { page: DockerPage } = $props();

  const review = $derived(
    page.review?.op.action === 'prune' ? undefined : page.review,
  );
  let checkbox = $state<{
    label: string;
    checked: boolean;
    disabled?: boolean;
  }>();
  /** The project whose review with volumes named none. */
  let bare: string | undefined;
  const down = (op?: Op) => op?.action === 'stack' && op.verb === 'down';
  /** The lines of a Down that name what goes. */
  const named = (made: Review, what: string) =>
    made.lines.filter((line) => line.startsWith(what));
  // A new question starts unticked. A Down shows the choice it reviewed.
  $effect.pre(() => {
    const op = review?.op;
    if (down(op)) {
      const volumes = named(review!.review, 'Delete volume ').length;
      if (op!.volumes && !volumes) bare = op!.project;
      // Unticked, so what is approved is a review that keeps volumes.
      checkbox =
        bare === op!.project
          ? {
              label: 'This project has no volumes.',
              checked: false,
              disabled: true,
            }
          : {
              label: op!.volumes
                ? `Also delete ${count(volumes, 'volume')} and their data`
                : 'Also delete its volumes and their data',
              checked: !!op!.volumes,
            };
    } else {
      bare = undefined;
      checkbox =
        op?.action === 'remove' && op.kind === 'container'
          ? { label: 'Also delete its anonymous volumes', checked: false }
          : undefined;
    }
  });
  // The volumes are named before they can be approved.
  $effect(() => {
    const op = review?.op;
    const checked = checkbox?.checked;
    if (down(op) && checked !== undefined && checked !== !!op!.volumes)
      untrack(
        () =>
          void page.rereview({ volumes: checked }).then(() => {
            // Not reviewed: show the choice that was.
            const now = page.review;
            if (checkbox && !checkbox.disabled && now?.error && down(now.op))
              checkbox = { ...checkbox, checked: !!now.op.volumes };
          }),
      );
  });

  /** The older actions show the engine's own review. */
  const titles: Record<string, [string, string]> = {
    backup: ['Back up image?', 'Back up image'],
    update: ['Back up and pull?', 'Back up & pull'],
    deploy: ['Back up and update this service?', 'Back up & update'],
    rollback: ['Roll back this service?', 'Roll back'],
    volumebackup: ['Back up volume?', 'Back up volume'],
    volumerestore: ['Restore to a new volume?', 'Restore volume'],
    backupdelete: ['Delete this archive?', 'Delete archive'],
    restore: ['Restore image?', 'Restore image'],
  };
  const text = $derived.by(() => {
    if (!review) return;
    const { op, name, running, review: made } = review;
    const warnings = made.warnings.map((w) => plain(w, 2000));
    if (op.action === 'stack' && op.verb === 'up')
      return {
        title: `Start ${name} from its Compose files?`,
        body: 'Containers whose settings changed are recreated, which interrupts them. Only continue if you trust these files:',
        verb: 'Start project',
        lines: made.lines.map((line) => plain(line, 2000)),
        tone: 'default' as const,
      };
    if (down(op)) {
      const containers = named(made, 'Remove container ').length;
      const networks = named(made, 'Remove network ').length;
      const volumes = named(made, 'Delete volume ').length;
      const restart = warnings.some((w) => w.includes('Compose file'))
        ? 'You need its Compose file to start it again.'
        : 'You can start it again from here.';
      return {
        title: `Take down ${name}?`,
        body: `Stops and removes ${count(containers, 'container')} and ${count(networks, 'network')}. ${
          op.volumes && volumes
            ? `${count(volumes, 'volume')} with their data ${volumes === 1 ? 'is' : 'are'} permanently deleted.`
            : 'Volumes are kept.'
        } ${restart}`,
        verb: 'Take down',
        lines: [
          ...made.lines.filter((line) => /^(Remove|Delete) /.test(line)),
          ...made.warnings,
        ]
          .filter((line, i, all) => all.indexOf(line) === i)
          .map((line) => plain(line, 2000)),
      };
    }
    if (op.action === 'partial')
      return {
        title: `Remove the partial volume ${plain(op.volume ?? '', 255)}?`,
        body: 'The failed restore created it. All data in it is permanently deleted.',
        verb: 'Remove volume',
      };
    if (op.action === 'kill')
      return {
        title: `Kill ${name}?`,
        body: 'The container stops at once without shutting down cleanly. Unsaved data can be lost.',
        verb: 'Kill container',
      };
    if (op.action !== 'remove') {
      const [title, verb] = titles[op.action] ?? ['Continue?', 'Continue'];
      return {
        title,
        verb,
        body: op.action === 'backupdelete' ? 'It cannot be undone.' : '',
        lines: made.lines.map((line) => plain(line, 2000)),
        tone:
          op.action === 'backupdelete'
            ? ('danger' as const)
            : ('default' as const),
      };
    }
    const many = op.ids?.length ?? 1;
    if (op.kind === 'container')
      return many > 1
        ? {
            title: `Remove ${many} containers?`,
            body: `Files written inside the containers are deleted. Named volumes and the images are kept.${running ? ' The running ones will be stopped first.' : ''}`,
            verb: `Remove ${many} containers`,
            lines: made.lines
              .filter((line) => line.startsWith('Remove container '))
              .map((line) => plain(line.slice(17), 128)),
          }
        : {
            title: `Remove ${name}?`,
            body: `Files written inside the container are deleted. Named volumes and the image are kept.${running ? ' It is running and will be stopped first.' : ''}`,
            verb: 'Remove container',
          };
    if (op.kind === 'image')
      return {
        title: `Remove ${name.split(', ')[0]}?`,
        body: 'You need to pull or build it again to use it.',
        verb: 'Remove image',
        lines: [...(name.includes(', ') ? name.split(', ') : []), ...warnings],
      };
    if (op.kind === 'volume')
      return {
        title: `Delete volume ${name}?`,
        body: 'All data in it is permanently deleted. It cannot be undone.',
        verb: 'Delete volume',
        type: name,
      };
    return {
      title: `Remove network ${name}?`,
      body: '',
      verb: 'Remove network',
    };
  });

  function confirm() {
    const op = review?.op;
    if (!op) return;
    // Ticked or unticked, but not reviewed like that.
    if (down(op) && !!checkbox?.checked !== !!op.volumes) {
      // A box that cannot be ticked cannot ask for that review again.
      if (checkbox?.disabled) void page.rereview({ volumes: false });
      return;
    }
    void page.approve(
      op.kind === 'volume'
        ? { typed: op.ids![0] }
        : op.kind === 'container'
          ? { volumes: !!checkbox?.checked }
          : {},
    );
  }
</script>

<ConfirmDialog
  open={!!text}
  title={text?.title ?? ''}
  body={text?.body ?? ''}
  verb={text?.verb ?? ''}
  items={text?.lines}
  tone={text?.tone ?? 'danger'}
  typeToConfirm={text?.type}
  bind:checkbox
  busy={review?.busy}
  guard={review?.again}
  subject={review?.ticket}
  error={review?.error || undefined}
  onconfirm={confirm}
  oncancel={() => (page.review = undefined)}
/>
