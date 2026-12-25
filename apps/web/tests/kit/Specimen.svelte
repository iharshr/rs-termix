<script lang="ts">
  // One component in one state of states.json.
  import { File, Folder, Pencil, RefreshCw, Search } from '@lucide/svelte';
  import {
    Badge,
    Banner,
    Button,
    Checkbox,
    ConfirmDialog,
    Dialog,
    EmptyState,
    Field,
    Menu,
    RadioGroup,
    Select,
    Skeleton,
    Spinner,
    SplitPane,
    StatusDot,
    Switch,
    Tabs,
    TextArea,
    TextInput,
    toast,
    Toolbar,
    VirtualList,
  } from '../../src/lib';
  let { component, state: current }: { component: string; state: string } =
    $props();

  const is = (name: string) => current === name;
  const init = () => ({
    text: current === 'invalid' ? 'no such host' : 'demo.invalid',
    choice: 'password',
    checked: current === 'checked',
    mixed: current === 'mixed',
    on: ['on', 'reason'].includes(current),
    tab: 'containers',
    size: 40,
  });
  let value = $state(init());
  let open = $state(false);
  const error = $derived(
    is('invalid') ? 'Enter a host name or an address.' : undefined,
  );
  const reason = $derived(is('reason') ? 'Choose a host first.' : undefined);
  const long =
    'This text is long enough to scroll inside the dialog, while the title and the buttons stay. ';
</script>

{#if component === 'Button'}
  {#each ['secondary', 'primary', 'ghost', 'danger'] as const as variant (variant)}
    <Button
      {variant}
      {reason}
      disabled={is('disabled') || undefined}
      busy={is('busy')}
      busyLabel={variant === 'primary' ? 'Connecting…' : undefined}
      pressed={is('toggled') || undefined}
      expanded={is('expanded') || undefined}
    >
      Connect
    </Button>
  {/each}
{:else if component === 'IconButton'}
  {#each ['sm', 'md'] as const as size (size)}
    <Button
      iconOnly
      icon={RefreshCw}
      label="Refresh"
      {size}
      {reason}
      disabled={is('disabled') || undefined}
      busy={is('busy')}
      pressed={is('toggled') || undefined}
      expanded={is('expanded') || undefined}
    />
  {/each}
{:else if component === 'TextInput'}
  <Field
    label="Address"
    hint="A name or an IP address."
    {error}
    required={is('required')}
  >
    {#snippet children(control)}
      <TextInput
        {...control}
        prefix={Search}
        disabled={is('disabled')}
        readonly={is('readonly')}
        bind:value={value.text}
      />
    {/snippet}
  </Field>
{:else if component === 'TextArea'}
  <Field label="Notes" {error} required={is('required')}>
    {#snippet children(control)}
      <TextArea
        {...control}
        rows={2}
        disabled={is('disabled')}
        readonly={is('readonly')}
        bind:value={value.text}
      />
    {/snippet}
  </Field>
{:else if component === 'Select'}
  <Field label="Authentication" {error}>
    {#snippet children(control)}
      <Select
        {...control}
        disabled={is('disabled')}
        bind:value={value.choice}
        options={[
          { value: 'password', label: 'Password' },
          { value: 'key', label: 'Private key', group: 'Keys' },
          { value: 'agent', label: 'SSH agent', group: 'Keys', disabled: true },
        ]}
      />
    {/snippet}
  </Field>
{:else if component === 'Checkbox'}
  <Checkbox
    label="Open at start"
    hint="The tab comes back without a connection."
    invalid={is('invalid')}
    disabled={is('disabled')}
    indeterminate={value.mixed}
    bind:checked={value.checked}
  />
{:else if component === 'RadioGroup'}
  {#each ['radio', 'segment'] as const as look (look)}
    <RadioGroup
      label={look === 'radio' ? 'Protocol' : 'View'}
      {look}
      layout="row"
      invalid={is('invalid')}
      disabled={is('disabled')}
      bind:value={value.choice}
      options={[
        { value: 'password', label: 'Password' },
        { value: 'key', label: 'Key', disabled: is('disabled-option') },
        { value: 'agent', label: 'Agent' },
      ]}
    />
  {/each}
{:else if component === 'Switch'}
  <Switch
    label="Office VPN"
    showLabel
    checked={value.on}
    busy={is('busy')}
    stateText={is('busy') ? 'Connecting' : undefined}
    error={is('error') ? 'The server refused the password.' : undefined}
    disabled={is('disabled') || undefined}
    {reason}
    onchange={(next) => (value.on = next)}
  />
{:else if component === 'Tabs'}
  <Tabs
    label="Docker"
    bind:active={value.tab}
    tabs={[
      { id: 'containers', label: 'Containers', count: 12 },
      { id: 'images', label: 'Images', busy: is('busy') },
      { id: 'volumes', label: 'Volumes', disabled: is('disabled') },
    ]}
  >
    {#snippet panel(id)}<p>The {id} are listed here.</p>{/snippet}
  </Tabs>
{:else if component === 'MenuItem'}
  <Menu
    label="File actions"
    items={[
      { label: 'Open', icon: File, run: () => {} },
      {
        label: 'Rename',
        icon: Pencil,
        keys: 'F2',
        disabled: is('disabled') || undefined,
        reason: is('reason') ? 'The folder is read-only.' : undefined,
        checked: is('checked') ? true : undefined,
        run: () => {},
      },
      'separator',
      { label: 'Delete…', danger: true, run: () => {} },
    ]}
  >
    {#snippet trigger(props)}<Button {...props}>Actions</Button>{/snippet}
  </Menu>
{:else if component === 'ListRow'}
  <div class="list">
    <VirtualList
      items={['web-1', 'web-2', 'db-1']}
      key={(item) => item}
      as="listbox"
      label="Hosts"
      height={36}
      busy={(item) => is('busy') && item === 'web-1'}
      active={is('active') ? 'web-1' : undefined}
      selected={new Set(
        is('selected') || is('selected-hover') ? ['web-1'] : [],
      )}
    >
      {#snippet row(item)}<div class="row">{item}</div>{/snippet}
    </VirtualList>
  </div>
{:else if component === 'Dialog'}
  <Button onclick={() => (open = true)}>Open dialog…</Button>
  <Dialog
    {open}
    title="Rename web-1"
    tone={is('danger') ? 'danger' : 'default'}
    guard={is('guard')}
    busy={is('busy')}
    closeButton
    onclose={() => (open = false)}
  >
    {#if is('long-text')}<p>{long.repeat(60)}</p>{/if}
    <Field label="Name">
      {#snippet children(control)}
        <TextInput {...control} bind:value={value.text} />
      {/snippet}
    </Field>
    {#snippet footer()}
      <Button disabled={is('busy')} onclick={() => (open = false)}>
        Cancel
      </Button>
      <Button
        variant="primary"
        busy={is('busy')}
        onclick={() => (open = false)}
      >
        Rename
      </Button>
    {/snippet}
  </Dialog>
{:else if component === 'ConfirmDialog'}
  <Button onclick={() => (open = true)}>Open confirmation…</Button>
  <ConfirmDialog
    {open}
    title="Delete notes.txt?"
    body={is('long-text')
      ? long.repeat(60)
      : 'This permanently deletes the file from server. It cannot be undone.'}
    verb="Delete file"
    tone={is('danger') ? 'danger' : 'default'}
    busy={is('busy')}
    error={is('error') ? 'The server refused to delete the file.' : undefined}
    onconfirm={() => (open = false)}
    oncancel={() => (open = false)}
  />
{:else if component === 'Banner'}
  <Banner
    tone={(['ok', 'warn', 'bad'] as const).find(is) ?? 'info'}
    title="Reconnecting to web-1"
    ondismiss={() => {}}
  >
    The connection was lost 5 seconds ago.
    {#snippet actions()}<Button size="sm">Reconnect</Button>{/snippet}
  </Banner>
{:else if component === 'StatusDot'}
  <StatusDot
    state={(['on', 'busy', 'warn', 'bad'] as const).find(is) ?? 'off'}
    label="State {current}"
  />
{:else if component === 'Badge'}
  <Badge
    tone={(['accent', 'ok', 'warn', 'bad', 'info'] as const).find(is) ??
      'neutral'}
  >
    {current}
  </Badge>
{:else if component === 'Toast'}
  <Button
    onclick={() =>
      toast({
        text: `Message ${current}`,
        tone: (['ok', 'bad'] as const).find(is) ?? 'info',
        sticky: true,
      })}
  >
    Show {current}
  </Button>
{:else if component === 'EmptyState'}
  <EmptyState icon={Folder} title="No tunnels yet." compact={is('compact')}>
    A tunnel makes a port of a server available on this device.
    {#snippet actions()}<Button variant="primary">Add tunnel</Button>{/snippet}
  </EmptyState>
{:else if component === 'Skeleton'}
  <Skeleton label="Loading hosts" rows={3} />
{:else if component === 'Spinner'}
  <Spinner size={24} label={is('labelled') ? 'Loading' : undefined} />
{:else if component === 'Toolbar'}
  <Toolbar label="File tools">
    {#snippet start()}<Button size="sm">Up</Button>{/snippet}
    <TextInput size="sm" aria-label="Filter" bind:value={value.text} />
    {#snippet end()}
      <Button size="sm">Upload</Button><Button size="sm">New</Button>
    {/snippet}
  </Toolbar>
{:else if component === 'SplitPane'}
  <div class="split">
    <SplitPane
      direction="row"
      label="Resize the list"
      bind:size={value.size}
      collapseBelow={240}
    >
      {#snippet first()}<p>First</p>{/snippet}
      {#snippet second()}<p>Second</p>{/snippet}
    </SplitPane>
  </div>
{:else}
  <p>There is no specimen of {component}.</p>
{/if}

<style>
  .list {
    width: 100%;
    height: 7.5rem;
  }
  .row {
    display: flex;
    align-items: center;
    height: 100%;
    padding: 0 var(--s-5);
  }
  .split {
    width: 100%;
    height: 6rem;
    border: 1px solid var(--c-line);
  }
</style>
