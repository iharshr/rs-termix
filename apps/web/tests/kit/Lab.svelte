<script lang="ts">
  // Behaviour that needs more than one component. The test reads `log`.
  import { Trash2 } from '@lucide/svelte';
  import {
    announce,
    Button,
    ConfirmDialog,
    contextMenu,
    Dialog,
    Field,
    Menu,
    optimistic,
    Select,
    slow,
    StatusDot,
    Switch,
    TextArea,
    TextInput,
    tip,
    toast,
    Toolbar,
    VirtualList,
  } from '../../src/lib';

  type Host = {
    name: string;
    folder?: boolean;
    depth: number;
    open?: boolean;
  };
  const params = new URLSearchParams(location.search);
  const count = Number(params.get('rows') ?? 10000);

  let log = $state<string[]>([]);
  let added = 0;
  const note = (text: string) => log.push(text);

  let dialog = $state(''),
    name = $state('web-1'),
    empty = $state(''),
    openerHere = $state(true),
    typed = $state(''),
    fieldError = $state<string>(),
    area = $state(''),
    choice = $state('');
  let answer = $state({ label: 'Also delete its volumes', checked: false });
  let besideCloses = $state(true);
  let vpn = $state<'off' | 'busy' | 'on'>('off');
  let pending = $state(false);
  // Raised by effects, as a lost connection is.
  let lost = $state(''),
    lostKeyed = $state(''),
    heard = $state('');
  $effect(() => {
    if (heard) announce(heard);
  });
  $effect(() => {
    if (lost) toast({ text: lost, tone: 'bad' });
  });
  $effect(() => {
    if (lostKeyed) toast({ text: lostKeyed, tone: 'bad', key: 'lost' });
  });
  // One dialog for a question after another.
  let question = $state(1),
    reply = $state(''),
    host = $state('web-1');
  function answered() {
    note(`${question}:${reply}`);
    reply = '';
    if (question === 2) dialog = '';
    else question = 2;
  }
  let linksBusy = $state(false),
    plainStop = $state(false);
  const wait = slow(() => pending);

  // Ten thousand rows of each kind of list.
  let hosts = $state.raw(
    Array.from({ length: count }, (_, i) => ({ name: `host-${i}` })),
  );
  let selected = $state(new Set<string>()),
    active = $state<string>(),
    gridActive = $state<string>();
  let list = $state<ReturnType<typeof VirtualList>>();
  let measuredList = $state<ReturnType<typeof VirtualList>>();

  let folders = $state<Record<string, boolean>>({ alpha: true, beta: false });
  const tree = $derived.by(() => {
    const rows: Host[] = [];
    for (const folder of ['alpha', 'beta']) {
      rows.push({
        name: folder,
        folder: true,
        depth: 1,
        open: folders[folder],
      });
      if (folders[folder])
        for (const n of [1, 2]) rows.push({ name: `${folder}-${n}`, depth: 2 });
    }
    return rows;
  });

  let pinned = $state('none');
  function pin(value: string, ok: boolean, ms: number) {
    const before = pinned;
    void optimistic(
      () => (pinned = value),
      () =>
        new Promise((done, fail) =>
          setTimeout(() => {
            note(`sent ${value}`);
            (ok ? done : fail)(undefined);
          }, ms),
        ),
      () => (pinned = before),
      { key: 'pin', failed: 'Could not pin web-1.' },
    ).then((result) => note(`pin ${value} ${result}`));
  }
  Object.assign(window, {
    lab: {
      toast,
      announce,
      pin,
      open: (which: string) => (dialog = which),
      insert: (n: number) =>
        (hosts = [
          ...Array.from({ length: n }, () => ({ name: `new-${++added}` })),
          ...hosts,
        ]),
      remove: (gone: string) =>
        (hosts = hosts.filter((host) => host.name !== gone)),
      reset: (n: number) =>
        (hosts = Array.from({ length: n }, (_, i) => ({ name: `host-${i}` }))),
      scrollTo: (key: string, block?: 'center') =>
        list?.scrollToKey(key, block),
      scrollMeasured: (key: string) => measuredList?.scrollToKey(key),
      lose: (text: string) => (lost = text),
      loseKeyed: (text: string) => (lostKeyed = text),
      hear: (text: string) => (heard = text),
      ask: (n: number) => ((question = n), (reply = '')),
      beside: (closes: boolean) => (besideCloses = closes),
      host: (name: string) => (host = name),
      links: (busy: boolean) => (linksBusy = busy),
      stop: (on: boolean) => (plainStop = on),
      pending: (value: boolean) => (pending = value),
    },
  });
</script>

<section aria-labelledby="lab-dialogs">
  <h2 id="lab-dialogs">Dialogs</h2>
  <div class="line">
    <Button onclick={() => (dialog = 'form')}>Edit form…</Button>
    {#if openerHere}
      <Button onclick={() => (dialog = 'vanish')}>Delete me…</Button>
    {/if}
    <Button onclick={() => (dialog = 'typed')}>Delete volume…</Button>
    <Button
      onclick={() => (dialog = 'form')}
      {@attach tip('Opens the form again')}
    >
      Tipped opener…
    </Button>
    <Button onclick={() => (dialog = 'outer')}>Open two…</Button>
    <input aria-label="Page field" bind:value={typed} />
    <button
      type="button"
      aria-label="Plain opener"
      onclick={() => (dialog = 'form')}
    >
      Plain
    </button>
    <div class="workspace-tab">
      <button type="button" role="tab" aria-selected="true">Active tab</button>
    </div>
  </div>
  <Dialog
    open={dialog === 'form'}
    title="Edit host"
    size="md"
    closeButton
    onclose={(why) => {
      note(`close ${why}`);
      dialog = '';
    }}
  >
    <Field label="Name" error={fieldError}>
      {#snippet children(control)}
        <TextInput
          {...control}
          bind:value={name}
          onenter={() => note('enter')}
          oninput={() => (fieldError = name ? undefined : 'Enter a name.')}
        />
      {/snippet}
    </Field>
    <Field label="Group">
      {#snippet children(control)}
        <Select
          {...control}
          bind:value={choice}
          placeholder="Choose a group"
          options={[{ value: 'a', label: 'Alpha' }]}
        />
      {/snippet}
    </Field>
    {#snippet footer()}
      <Menu
        label="More"
        items={[
          { label: 'Duplicate', run: () => note('duplicate') },
          { label: 'Export', run: () => note('export') },
        ]}
      >
        {#snippet trigger(props)}<Button {...props}>More</Button>{/snippet}
      </Menu>
      <Button onclick={() => (dialog = '')}>Cancel</Button>
      <Button variant="primary" onclick={() => note('saved')}>Save</Button>
    {/snippet}
  </Dialog>
  <ConfirmDialog
    open={dialog === 'vanish'}
    title="Delete the opener?"
    body="The button that opened this goes away."
    verb="Delete button"
    onconfirm={() => {
      openerHere = false;
      dialog = '';
    }}
    oncancel={() => (dialog = '')}
  />
  <ConfirmDialog
    open={dialog === 'typed'}
    title="Delete volume db-data?"
    body="All data in it is permanently deleted. It cannot be undone."
    items={['db-data', 'db-data-old']}
    typeToConfirm="db-data"
    bind:checkbox={answer}
    verb="Delete volume"
    onconfirm={() => {
      note(`deleted ${answer.checked}`);
      dialog = '';
    }}
    oncancel={() => (dialog = '')}
  />
  <Dialog
    open={dialog === 'outer' || dialog === 'inner'}
    title="Outer"
    onclose={() => (dialog = '')}
  >
    <Button onclick={() => (dialog = 'inner')}>Open inner…</Button>
  </Dialog>
  <ConfirmDialog
    open={dialog === 'inner'}
    title="Inner?"
    body="Escape closes this one only."
    tone="default"
    verb="Go on"
    onconfirm={() => note('inner')}
    oncancel={() => (dialog = 'outer')}
  />
  <Dialog
    open={dialog === 'guarded'}
    title="Password required"
    guard
    onclose={(why) => {
      note(`guard ${why}`);
      dialog = '';
    }}
  >
    <p>demo@demo.invalid:22</p>
    <Field label="Password">
      {#snippet children(control)}
        <TextInput
          {...control}
          type="password"
          reveal={false}
          bind:value={empty}
          onenter={() => note(`answer ${empty}`)}
        />
      {/snippet}
    </Field>
    {#snippet footer({ armed, deliberate })}
      <Button onclick={() => (dialog = '')}>Cancel</Button>
      <Button
        variant="danger"
        disabled={!armed}
        onclick={(event) => {
          if (deliberate(event)) note('forgot');
        }}
      >
        Forget old key
      </Button>
    {/snippet}
  </Dialog>
  <Dialog
    open={dialog === 'questions'}
    title="Question {question}"
    guard
    backdrop={besideCloses}
    subject={String(question)}
    onclose={() => (dialog = '')}
  >
    <Field label="Answer">
      {#snippet children(control)}
        <TextInput {...control} bind:value={reply} onenter={answered} />
      {/snippet}
    </Field>
  </Dialog>
  <ConfirmDialog
    open={dialog === 'forget' || dialog === 'forget-typed'}
    title="Forget the key of {host}?"
    body="The next connection asks about the new key."
    verb="Forget key"
    guard
    subject={host}
    typeToConfirm={dialog === 'forget-typed' ? host : undefined}
    onconfirm={() => {
      note(`forget ${host}`);
      dialog = '';
    }}
    oncancel={() => (dialog = '')}
  />
</section>

<section aria-labelledby="lab-controls">
  <h2 id="lab-controls">Controls</h2>
  <div class="line">
    <Button
      onclick={() => note('click')}
      {@attach tip('Opens a terminal', { keys: 'help' })}
    >
      With tooltip
    </Button>
    <Switch
      label="Lab VPN"
      checked={vpn === 'on'}
      busy={vpn === 'busy'}
      stateText={{ off: 'Off', busy: 'Connecting', on: 'Connected' }[vpn]}
      onchange={(next) => {
        note(`switch ${next}`);
        vpn = next ? 'busy' : 'off';
      }}
    />
    <Button onclick={() => (vpn = 'on')}>Finish connecting</Button>
    <Menu
      label="Host actions"
      placement="bottom-end"
      items={() => [
        { label: 'Files', run: () => note('files') },
        { label: 'Scripts', run: () => note('scripts') },
        {
          label: 'Docker',
          reason: 'Turn on SSH first.',
          run: () => note('no'),
        },
        {
          label: 'Logs',
          disabled: false,
          reason: 'Choose a host first.',
          run: () => note('logs'),
        },
        'separator',
        {
          label: 'Delete…',
          icon: Trash2,
          danger: true,
          run: () => (dialog = 'typed'),
        },
      ]}
    >
      {#snippet trigger(props)}
        <Button {...props}>Actions for web-1</Button>
      {/snippet}
    </Menu>
    <div
      class="target"
      role="button"
      tabindex="0"
      {@attach contextMenu(
        () => [{ label: 'Paste', run: () => note('paste') }],
        'Pane menu',
      )}
    >
      Context area
    </div>
  </div>
  <Toolbar label="Lab tools">
    <Button>Refresh</Button>
    <Button href="#manual" busy={linksBusy}>Manual</Button>
    <a class="notes" href="#notes" tabindex={plainStop ? 0 : undefined}>
      Notes
    </a>
  </Toolbar>
  <Field label="Search" hint="Escape clears it." hideLabel>
    {#snippet children(control)}
      <TextInput {...control} type="search" clearable bind:value={typed} />
    {/snippet}
  </Field>
  <Field label="Secret" optional>
    {#snippet children(control)}
      <TextInput {...control} type="password" bind:value={empty} />
    {/snippet}
  </Field>
  <Field label="Script">
    {#snippet children(control)}
      <TextArea
        {...control}
        wrap={false}
        bind:value={area}
        onenter={() => note('run')}
      />
    {/snippet}
  </Field>
</section>

<section aria-labelledby="lab-lists">
  <h2 id="lab-lists">Lists</h2>
  <div class="lists">
    <div class="frame" data-list="listbox">
      <VirtualList
        bind:this={list}
        bind:active
        items={hosts}
        key={(host) => host.name}
        as="listbox"
        label="Many hosts"
        height={36}
        {selected}
        onselect={(keys) => (selected = keys)}
        onactivate={(host) => note(`open ${host.name}`)}
        oncontext={(host) => note(`context ${host.name}`)}
      >
        {#snippet header()}<div class="row">Name</div>{/snippet}
        {#snippet empty()}<div class="row">No hosts yet.</div>{/snippet}
        {#snippet row(host, index)}
          <div class="row">{host.name} <span>{index}</span></div>
        {/snippet}
      </VirtualList>
    </div>
    <div class="frame" data-list="grid">
      <VirtualList
        bind:active={gridActive}
        items={hosts}
        key={(host) => host.name}
        as="grid"
        label="Hosts with controls"
        height={52}
        {selected}
        onselect={(keys) => (selected = keys)}
      >
        {#snippet header()}<div class="row">Name</div>{/snippet}
        {#snippet row(host, index)}
          <div class="row">
            {host.name}
            <Button size="sm" onclick={() => note(`files ${host.name}`)}>
              Files
            </Button>
            <Button size="sm">Docker</Button>
            <!-- Not in all rows: the test measures scrolling here. -->
            {#if index < 30}<Button size="sm" href="#open" busy={linksBusy}>
                Open
              </Button>{/if}
          </div>
        {/snippet}
      </VirtualList>
    </div>
    <div class="frame" data-list="measured">
      <VirtualList
        bind:this={measuredList}
        items={hosts}
        key={(host) => host.name}
        as="listbox"
        label="Measured hosts"
        height={() => undefined}
      >
        {#snippet row(host, index)}
          <div class="tall" style:height="{30 + (index % 5) * 12}px">
            {host.name}
          </div>
        {/snippet}
      </VirtualList>
    </div>
    <div class="frame" data-list="tree">
      <VirtualList
        items={tree}
        key={(item) => item.name}
        as="tree"
        label="Folders"
        height={(item) => (item.folder ? 28 : 36)}
        level={(item) => item.depth}
        expanded={(item) => item.open}
        ontoggle={(item, open) => (folders[item.name] = open)}
      >
        {#snippet row(item)}<div class="row">{item.name}</div>{/snippet}
      </VirtualList>
    </div>
    <div class="frame" data-list="list">
      <VirtualList
        items={hosts}
        key={(host) => host.name}
        as="list"
        label="Activity"
        height={28}
      >
        {#snippet row(host)}<div class="row">{host.name}</div>{/snippet}
      </VirtualList>
    </div>
  </div>
</section>

<StatusDot state="on" label="Connected" hideLabel />
<output id="log">{log.join('\n')}</output>
<output id="pinned">{pinned}</output>
<output id="slow">{wait.current}</output>

<style>
  section {
    display: grid;
    gap: var(--s-4);
    margin-top: var(--s-7);
  }
  .line {
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    gap: var(--s-4);
  }
  .lists {
    display: flex;
    flex-wrap: wrap;
    gap: var(--s-4);
  }
  .frame {
    width: 20rem;
    height: 20rem;
    border: 1px solid var(--c-line);
  }
  .row {
    display: flex;
    align-items: center;
    gap: var(--s-4);
    height: 100%;
    padding: 0 var(--s-5);
  }
  .notes {
    display: inline-flex;
    align-items: center;
    min-width: 44px;
    min-height: 44px;
  }
  .target {
    padding: var(--s-4);
    border: 1px dashed var(--c-line-strong);
  }
</style>
