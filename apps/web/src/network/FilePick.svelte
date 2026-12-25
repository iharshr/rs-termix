<script lang="ts">
  import { Button } from '../lib';
  let {
    id,
    label,
    name,
    accept,
    describedby,
    invalid = false,
    disabled = false,
    onpick,
    onremove,
  }: {
    id?: string;
    /** For screen readers, and how tests find the input. */
    label: string;
    /** The chosen file. */
    name?: string;
    accept?: string;
    describedby?: string;
    invalid?: boolean;
    disabled?: boolean;
    onpick: (file: File) => void;
    onremove?: () => void;
  } = $props();
  const uid = $props.id();
  let input: HTMLInputElement;
</script>

<span class="pick" data-invalid={invalid || undefined}>
  <Button
    {id}
    size="sm"
    {disabled}
    aria-label={`${label}: choose file`}
    aria-describedby={[describedby, name && `${uid}-name`]
      .filter(Boolean)
      .join(' ') || undefined}
    onclick={() => input.click()}
  >
    {name ? 'Change file…' : 'Choose file…'}
  </Button>
  <input
    bind:this={input}
    type="file"
    hidden
    {accept}
    aria-label={label}
    onchange={() => {
      const file = input.files?.[0];
      // The same file can be chosen again.
      input.value = '';
      if (file) onpick(file);
    }}
  />
  {#if name}<span id="{uid}-name" class="name">{name}</span>{/if}
  {#if name && onremove}
    <Button
      size="sm"
      variant="ghost"
      {disabled}
      aria-label={`Remove ${name}`}
      onclick={() => onremove()}
    >
      Remove
    </Button>
  {/if}
</span>

<style>
  .pick {
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    gap: var(--s-4);
    min-width: 0;
  }
  .name {
    min-width: 0;
    overflow-wrap: anywhere;
    font: var(--fw-body) var(--fs-body) / var(--lh-body) var(--font-mono);
  }
</style>
