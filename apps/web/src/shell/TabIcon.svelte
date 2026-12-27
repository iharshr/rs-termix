<script lang="ts">
  import {
    Bot,
    Container,
    FolderGit2,
    FolderOpen,
    Import,
    LayoutGrid,
    Network,
    Settings2,
    ShieldCheck,
    Terminal,
  } from '@lucide/svelte';
  import type { Tab } from '../state/types';

  let { kind }: { kind: Tab['kind'] } = $props();
  const Icon = $derived(
    {
      dashboard: LayoutGrid,
      terminal: Terminal,
      scripts: Terminal,
      manage: Settings2,
      import: Import,
      network: Network,
      docker: Container,
      projects: FolderGit2,
      account: ShieldCheck,
      files: FolderOpen,
    }[kind] ?? Bot,
  );
</script>

<Icon aria-hidden="true" />
