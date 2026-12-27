<script module lang="ts">
  // A container's ticket works once, also when the pane is mounted again.
  const spent = new WeakSet<object>();
</script>

<script lang="ts">
  import { onMount, untrack } from 'svelte';
  import {
    Terminal as TerminalIcon,
    Unplug,
    RotateCw,
    FolderOpen,
    Copy,
    X,
    ChevronUp,
    ChevronDown,
    ArrowLeft,
    ArrowDown,
    ArrowUp,
    ArrowRight,
    ExternalLink,
  } from '@lucide/svelte';
  import '@xterm/xterm/css/xterm.css';
  import type { Terminal as Xterm } from '@xterm/xterm';
  import type { SearchAddon } from '@xterm/addon-search';
  import Button from './lib/Button.svelte';
  import Dialog from './lib/Dialog.svelte';
  import {
    searchDecorations,
    terminalFont,
    terminalTheme,
  } from './lib/terminal-theme';
  import { toast } from './lib/toast.svelte';
  import { label } from './lib/keys';
  import { pushOverlay } from './lib/overlays';
  import { terminalKeys } from './shell/terminal-keys';
  import { linkFetch } from './state/link.svelte';
  import { disconnectors } from './state/sessions.svelte';
  import { plain } from './lib/format';
  import type { Host, ScriptRun, StreamTicket } from './types';
  import {
    holdPrompts,
    isChangedKey,
    isKeyRefusal,
    onKeyForgotten,
    pollPrompts,
    reportChangedKey,
    sameStoredKey,
    type ChangedKey,
    usesFileTrust,
    FILE_TRUST_HELP,
  } from './ssh';
  let {
    host,
    quick = false,
    directory,
    takeScript,
    onfiles,
    token,
    visible = true,
    focused = true,
    onstatus = () => {},
    onclose = () => {},
    onoutput = () => {},
    onattention = () => {},
    paneClose,
    container,
  }: {
    host: Host;
    quick?: boolean;
    directory?: string;
    takeScript?: () => ScriptRun | undefined;
    onfiles: () => void;
    token: string;
    visible?: boolean;
    focused?: boolean;
    onstatus?: (status: string) => void;
    onclose?: () => void;
    onoutput?: () => void;
    /** It failed, or waits for a decision about a host key. */
    onattention?: (failed: boolean, question: boolean) => void;
    /** In a split the header closes the pane. */
    paneClose?: () => void;
    /** A shell in a container: its ticket, and how the user asks for another. */
    container?: {
      ticket: StreamTicket;
      title: string;
      again: () => Promise<StreamTicket>;
    };
  } = $props();
  const name = $derived(
    container ? plain(container.title, 120) : host.name || host.address,
  );
  // What the server last said about this session.
  type Link = {
    state: 'connecting' | 'open' | 'reconnecting' | 'lost' | 'ended' | 'failed';
    attempt?: number;
    delayMs?: number;
    code?: string;
    message?: string;
    hostKey?: ChangedKey;
  };
  let link = $state<Link | null>(null);
  // Larger pastes travel in pieces, so the server can hold them back.
  const FRAME = 16 * 1024;
  const SCROLLBACK = 10_000;
  // The program hears of a new size once it stops changing.
  const RESIZE_DELAY = 60;
  let focusVisible = () => {};
  let terminalNow: Xterm | undefined;
  let searcher: SearchAddon | undefined;
  const leaveHint = `${label('leave-terminal')} leaves the terminal`;
  const hint = $props.id();
  let finding = $state(false),
    needle = $state(''),
    results = $state<{ resultIndex: number; resultCount: number }>(),
    findField = $state<HTMLInputElement>();
  const found = $derived(
    !needle || !results
      ? ''
      : !results.resultCount
        ? 'No matches'
        : results.resultIndex < 0
          ? // The add-on stops counting the position past its limit.
            `${results.resultCount}+ matches`
          : `${results.resultIndex + 1} of ${results.resultCount}`,
  );
  function find(older: boolean) {
    if (!needle) {
      searcher?.clearDecorations();
      terminalNow?.clearSelection();
      results = undefined;
    } else if (older)
      searcher?.findPrevious(needle, { decorations: searchDecorations });
    else searcher?.findNext(needle, { decorations: searchDecorations });
  }
  function openFind() {
    finding = true;
    requestAnimationFrame(() => findField?.select());
  }
  function closeFind() {
    finding = false;
    searcher?.clearDecorations();
    results = undefined;
    focusVisible();
  }
  // An address that a server printed: nothing opens before it is confirmed.
  let address = $state<URL>();
  function askLink(event: MouseEvent, text: string) {
    // As on the desktop. A finger has no Ctrl.
    if (
      !event.ctrlKey &&
      !event.metaKey &&
      !matchMedia('(pointer: coarse)').matches
    )
      return;
    let url;
    try {
      url = new URL(text);
    } catch {
      return;
    }
    if (url.protocol === 'http:' || url.protocol === 'https:') address = url;
  }
  function openLink() {
    if (address) window.open(address.href, '_blank', 'noopener,noreferrer');
    address = undefined;
  }
  async function copyLink() {
    const href = address?.href;
    address = undefined;
    if (!href) return;
    try {
      await navigator.clipboard.writeText(href);
      toast({ text: 'Link copied', tone: 'ok' });
    } catch {
      toast({ text: 'Could not copy. Clipboard unavailable.', tone: 'bad' });
    }
  }
  // Keys that a touch keyboard does not have. Ctrl holds for the next key.
  let ctrl = $state(false);
  function press(data: string) {
    ctrl = false;
    terminalNow?.input(data);
  }
  function arrow(final: 'A' | 'B' | 'C' | 'D') {
    const application = terminalNow?.modes.applicationCursorKeysMode;
    press(ctrl ? `\x1b[1;5${final}` : `\x1b${application ? 'O' : '['}${final}`);
  }
  function withCtrl(key: string) {
    if (key === ' ') return '\0';
    if (key === '?') return '\x7f';
    return /^[@-_a-z]$/.test(key)
      ? String.fromCharCode(key.charCodeAt(0) & 0x1f)
      : key;
  }
  /** A ticket, which works once, and the socket it is for. */
  async function issue(run: ScriptRun | undefined, asked = false) {
    const scheme = location.protocol === 'https:' ? 'wss:' : 'ws:';
    if (container) {
      let shell = container.ticket;
      if (spent.has(shell)) {
        // Never by itself.
        if (!asked) throw new Error('This shell has ended. Open a new one.');
        try {
          shell = await container.again();
        } catch (e) {
          denied = [401, 403].includes((e as { status?: number }).status ?? 0);
          throw new Error(plain((e as Error).message, 500));
        }
      }
      spent.add(container.ticket);
      return {
        ticket: shell.ticket,
        url: `${scheme}//${location.host}/api/terminal/${encodeURIComponent(shell.id)}`,
      };
    }
    const response = await linkFetch('/api/terminal-ticket', {
      method: 'POST',
      headers: {
        'Content-Type': 'application/json',
        ...(token ? { Authorization: `Bearer ${token}` } : {}),
      },
      body: JSON.stringify(
        quick
          ? {
              quick: {
                address: host.address,
                port: host.port,
                username: host.username,
              },
            }
          : {
              hostId: host.id,
              ...(run
                ? { script: run }
                : directory === undefined
                  ? {}
                  : { directory }),
              expected: {
                address: host.address,
                port: host.port,
                username: host.username,
              },
            },
      ),
    });
    // Only a refusal of access is helped by the startup flag.
    denied = response.status === 401 || response.status === 403;
    const result = await response.json().catch(() => ({}));
    if (!response.ok) throw new Error(result.error || 'Terminal unavailable.');
    const id = encodeURIComponent(result.hostId || host.id);
    return {
      ticket: result.ticket as string,
      url: `${scheme}//${location.host}/api/terminal/${id}`,
    };
  }
  $effect(() => {
    if (finding && visible)
      return pushOverlay({
        element: () => findField?.parentElement,
        escape: closeFind,
      });
  });
  let element: HTMLDivElement;
  let status = $state('Requesting session…'),
    error = $state(''),
    denied = $state(false),
    copied = $state(false);
  let disconnect = () => {},
    reconnect = () => {},
    resume = () => {},
    resizeVisible = () => {};
  const pending = $derived(
    status === 'Requesting session…' || status === 'Opening terminal…',
  );
  const live = $derived(
    status === 'Terminal open' || status === 'Reconnecting…',
  );
  const banner = $derived(
    link &&
      (link.state === 'reconnecting' ||
        link.state === 'lost' ||
        link.state === 'failed')
      ? link
      : null,
  );
  const labels = {
    connecting: 'Opening terminal…',
    open: 'Terminal open',
    reconnecting: 'Reconnecting…',
    lost: 'Connection lost',
    ended: 'Disconnected',
    failed: 'Disconnected',
  };
  $effect(() =>
    onKeyForgotten((key) => {
      if (!link || !sameStoredKey(link.hostKey, key)) return;
      const { hostKey: _, code: __, ...rest } = link;
      link = {
        ...rest,
        message: 'Old host key forgotten. Connect again to check the new one.',
      };
    }),
  );
  $effect(() => {
    if (pending || status === 'Reconnecting…') return holdPrompts();
  });
  $effect(() => {
    if (visible) {
      const shouldFocus = focused;
      requestAnimationFrame(() => {
        resizeVisible();
        if (shouldFocus) focusVisible();
      });
    }
  });
  const failed = $derived(
    status === 'Unavailable' ||
      status === 'Connection lost' ||
      link?.state === 'failed',
  );
  const question = $derived(!!link?.hostKey);
  $effect(() => {
    const now = [failed, question] as const;
    untrack(() => onattention(...now));
  });
  function update(next: string) {
    if (status === next) return;
    status = next;
    onstatus(next);
  }
  async function copy() {
    const quote = (value: string) => "'" + value.replace(/'/g, "'\\''") + "'";
    try {
      await navigator.clipboard.writeText(
        `ssh -p ${host.port} -l ${quote(host.username)} -- ${quote(host.address)}`,
      );
      copied = true;
      setTimeout(() => (copied = false), 1800);
      focusVisible();
    } catch {
      error =
        'Clipboard unavailable. Use a terminal with SSH to connect to the destination shown above.';
    }
  }
  onMount(() => {
    let disposed = false,
      generation = 0,
      cleanup = () => {};
    async function start(asked = false) {
      const current = ++generation;
      const run = takeScript?.();
      cleanup();
      cleanup = () => {};
      error = '';
      denied = false;
      link = null;
      ctrl = false;
      update('Requesting session…');
      try {
        const { ticket, url } = await issue(run, asked);
        const [
          { Terminal },
          { FitAddon },
          { SearchAddon },
          { WebLinksAddon },
          { WebglAddon },
        ] = await Promise.all([
          import('@xterm/xterm'),
          import('@xterm/addon-fit'),
          import('@xterm/addon-search'),
          import('@xterm/addon-web-links'),
          import('@xterm/addon-webgl'),
          // Cells are measured, and glyphs kept, from the first paint on.
          document.fonts
            .load(`${terminalFont.fontSize}px ${terminalFont.fontFamily}`)
            .catch(() => {}),
        ]);
        if (disposed || generation !== current) return;
        element.replaceChildren();
        const terminal = new Terminal({
          ...terminalFont,
          theme: terminalTheme,
          cursorBlink: true,
          scrollback: SCROLLBACK,
          // The search add-on marks its matches with decorations.
          allowProposedApi: true,
          // Links that a program names itself (OSC 8).
          linkHandler: { activate: askLink },
        });
        const fit = new FitAddon();
        terminal.loadAddon(fit);
        const search = new SearchAddon();
        terminal.loadAddon(search);
        search.onDidChangeResults((next) => (results = next));
        terminal.loadAddon(new WebLinksAddon(askLink));
        terminal.open(element);
        try {
          const webgl = new WebglAddon();
          // Browsers limit the contexts; the DOM renderer takes over.
          webgl.onContextLoss(() => webgl.dispose());
          terminal.loadAddon(webgl);
        } catch {
          // No WebGL here: the DOM renderer stays.
        }
        terminal.textarea?.setAttribute('aria-describedby', hint);
        terminalKeys(terminal, openFind);
        terminalNow = terminal;
        searcher = search;
        results = undefined;
        const socket = new WebSocket(url);
        socket.binaryType = 'arraybuffer';
        let resizing: ReturnType<typeof setTimeout> | undefined;
        // The runtime keeps the size it was told, across reconnects too.
        let told = '';
        const sendSize = () => {
          if (!visible || !element.clientWidth) return;
          fit.fit();
          clearTimeout(resizing);
          resizing = setTimeout(() => {
            const { cols, rows } = terminal;
            const size = JSON.stringify({ cols, rows });
            if (socket.readyState === WebSocket.OPEN && size !== told)
              socket.send((told = size));
          }, RESIZE_DELAY);
        };
        resizeVisible = sendSize;
        focusVisible = () => terminal.focus();
        update('Opening terminal…');
        socket.onopen = () => {
          socket.send(ticket);
          sendSize();
          if (visible && focused) terminal.focus();
        };
        const control = (text: string) => {
          let message;
          try {
            message = JSON.parse(text);
          } catch {
            return;
          }
          if (message?.type === 'prompt') return pollPrompts();
          if (
            message?.type !== 'state' ||
            !Object.hasOwn(labels, message.state)
          )
            return;
          const next = message as Link;
          if (!isChangedKey(next.hostKey)) delete next.hostKey;
          link = next;
          update(labels[next.state]);
          if (next.hostKey) reportChangedKey(next.hostKey);
          if (next.state === 'open') {
            sendSize();
            if (visible && focused) terminal.focus();
          }
        };
        socket.onmessage = (event) => {
          if (event.data instanceof ArrayBuffer) {
            terminal.write(new Uint8Array(event.data));
            onoutput();
          } else control(event.data);
        };
        socket.onclose = () => {
          if (disposed || generation !== current) return;
          // After a final state the server closes; keep what it reported.
          if (link?.state !== 'failed') link = null;
          update('Disconnected');
        };
        socket.onerror = () => {
          if (!disposed && generation === current)
            error =
              'Terminal transport failed. Check the server, then reconnect.';
        };
        const encoder = new TextEncoder();
        const input = terminal.onData((value) => {
          if (socket.readyState !== WebSocket.OPEN) return;
          // Offline, only Enter means something: nothing typed is replayed.
          const offline =
            link?.state === 'reconnecting' || link?.state === 'lost';
          if (offline && value !== '\r') return;
          if (ctrl && value.length === 1) {
            ctrl = false;
            value = withCtrl(value);
          }
          const bytes = encoder.encode(value);
          for (let at = 0; at < bytes.length;) {
            let end = Math.min(at + FRAME, bytes.length);
            // No tiny last piece: a lone newline would mean "reconnect".
            if (bytes.length > end && bytes.length - end < 3) end -= 3;
            socket.send(bytes.subarray(at, end));
            at = end;
          }
        });
        resume = () => {
          if (socket.readyState === WebSocket.OPEN)
            socket.send(encoder.encode('\r'));
          terminal.focus();
        };
        const observer = new ResizeObserver(sendSize);
        observer.observe(element);
        sendSize();
        document.fonts.ready.then(() => {
          if (!disposed && generation === current) sendSize();
        });
        disconnect = () => {
          clearTimeout(resizing);
          socket.close();
          link = null;
          update('Disconnected');
        };
        cleanup = () => {
          clearTimeout(resizing);
          terminalNow = searcher = undefined;
          observer.disconnect();
          input.dispose();
          socket.onclose = null;
          socket.onmessage = null;
          socket.onerror = null;
          socket.onopen = null;
          socket.close();
          terminal.dispose();
        };
      } catch (e) {
        if (!disposed && generation === current) {
          error = e instanceof Error ? e.message : 'Terminal unavailable';
          update('Unavailable');
        }
      }
    }
    reconnect = () => start(true);
    start();
    // The side panel ends a session by the id of its pane.
    const session =
      element.closest<HTMLElement>('[data-session]')?.dataset.session;
    if (session) disconnectors.set(session, () => disconnect());
    return () => {
      if (session) disconnectors.delete(session);
      disposed = true;
      generation++;
      cleanup();
    };
  });
</script>

{#if banner}
  <div
    class={['terminal-banner', banner.state]}
    role="group"
    aria-label="Connection status"
  >
    <p role={banner.state === 'failed' ? 'alert' : 'status'}>
      {#if banner.state === 'reconnecting'}
        <strong>Connection lost. Reconnecting…</strong>
        Attempt {banner.attempt}{banner.delayMs
          ? `, after ${Math.ceil(banner.delayMs / 1000)} s`
          : ''}
      {:else if banner.state === 'lost'}
        <strong>Connection lost. Press Enter to reconnect.</strong>
        <!-- The heading already says what `closed` means. -->
        {banner.code === 'closed' ? '' : banner.message}
      {:else}
        <strong>{banner.message}</strong>
        {#if isKeyRefusal(banner.code) && usesFileTrust()}
          {FILE_TRUST_HELP}
        {/if}
      {/if}
    </p>
    <div>
      {#if banner.hostKey && !usesFileTrust()}<button
          class="secondary"
          onclick={() => reportChangedKey(banner.hostKey)}
        >
          Forget old key…
        </button>{/if}<!-- A new session would be a plain shell, not the script. -->{#if banner.code !== 'script-changed'}<button
          class="primary"
          onclick={() =>
            container || banner.state === 'failed' ? reconnect() : resume()}
        >
          {container
            ? 'Open a new shell'
            : banner.code === 'auth-needed'
              ? 'Sign in'
              : banner.state === 'failed'
                ? 'Try again'
                : 'Reconnect now'}
        </button>{/if}<button class="secondary" onclick={() => onclose()}>
        Close
      </button>
    </div>
  </div>
{/if}
<span id={hint} hidden>{leaveHint}.</span>
<div class="terminal-header" title={leaveHint}>
  <div class="terminal-name">
    <TerminalIcon /><strong title={name}>
      {name}
    </strong>{#if !container}<span
        title={`${host.username}@${host.address}:${host.port}${directory ? ' · ' + directory : ''}`}
      >
        {host.username}@{host.address}:{host.port}{directory
          ? ` · ${directory}`
          : ''}
      </span>{/if}
  </div>
  <div class="terminal-actions">
    <span
      class={[
        'terminal-state',
        {
          open: status === 'Terminal open',
          waiting: status === 'Reconnecting…',
        },
      ]}
      title={status}
      aria-label={status}
      role="status"
    >
      {status}
    </span>
    {#if !quick && !container}
      <button
        class="icon-button"
        title="Open session files"
        aria-label="Open session files"
        onclick={onfiles}
      >
        <FolderOpen />
      </button>
    {/if}
    {#if !container}<button
        class="icon-button"
        title={copied ? 'Copied' : 'Copy SSH command'}
        aria-label="Copy SSH command"
        onclick={copy}
      >
        <Copy />
      </button>{/if}{#if live}<button
        class="icon-button"
        title="Disconnect"
        aria-label="Disconnect"
        onclick={() => disconnect()}
      >
        <Unplug />
      </button>{:else}<button
        class="icon-button"
        title={container ? 'Open a new shell' : 'Reconnect'}
        aria-label={container ? 'Open a new shell' : 'Reconnect'}
        disabled={pending}
        onclick={() =>
          !container && link?.state === 'lost' ? resume() : reconnect()}
      >
        <RotateCw />
      </button>{/if}{#if paneClose}<button
        class="icon-button pane-close"
        title={`Close ${name} pane`}
        aria-label={`Close ${name} pane`}
        onclick={paneClose}
      >
        <X />
      </button>{/if}
  </div>
</div>
{#if error}<div class="terminal-error error" role="alert">
    <strong>{error}</strong>
    <p>
      {denied
        ? `${container ? 'Container shells require --enable-docker' : 'Terminal access requires --enable-terminal'} and the current startup link. `
        : ''}{container
        ? 'A new shell starts fresh.'
        : 'Reconnect starts a fresh session without replaying input.'}
    </p>
  </div>{/if}
{#if takeScript && !pending && !live}<p class="terminal-error" role="status">
    Script session ended. Reconnect opens a plain shell and does not run the
    script again.
  </p>{/if}
<div class="terminal-body">
  <div class="terminal-surface" bind:this={element}></div>
  {#if finding}<div class="terminal-find" role="search">
      <input
        bind:this={findField}
        bind:value={needle}
        aria-label="Find in terminal"
        placeholder="Find…"
        oninput={() => find(true)}
        onkeydown={(event) => {
          if (event.key !== 'Enter' || event.isComposing) return;
          event.preventDefault();
          find(!event.shiftKey);
        }}
      />
      <span role="status">{found}</span>
      <button
        class="icon-button"
        aria-label="Previous match"
        title="Previous match (Enter)"
        onclick={() => find(true)}
      >
        <ChevronUp />
      </button><button
        class="icon-button"
        aria-label="Next match"
        title="Next match (Shift+Enter)"
        onclick={() => find(false)}
      >
        <ChevronDown />
      </button><button
        class="icon-button"
        aria-label="Close find"
        title="Close find"
        onclick={closeFind}
      >
        <X />
      </button>
    </div>{/if}
</div>
<!-- Stays while the link is down: the screen must not change size. -->
{#if live || status === 'Connection lost'}<div
    class="touch-keys"
    role="toolbar"
    aria-label="Terminal keys"
    tabindex="-1"
    onpointerdown={(event) => event.preventDefault()}
  >
    <Button size="sm" onclick={() => press('\x1b')}>Esc</Button>
    <Button size="sm" onclick={() => press('\t')}>Tab</Button>
    <Button size="sm" pressed={ctrl} onclick={() => (ctrl = !ctrl)}>
      Ctrl
    </Button>
    <Button
      size="sm"
      iconOnly
      icon={ArrowLeft}
      label="Left arrow"
      onclick={() => arrow('D')}
    />
    <Button
      size="sm"
      iconOnly
      icon={ArrowDown}
      label="Down arrow"
      onclick={() => arrow('B')}
    />
    <Button
      size="sm"
      iconOnly
      icon={ArrowUp}
      label="Up arrow"
      onclick={() => arrow('A')}
    />
    <Button
      size="sm"
      iconOnly
      icon={ArrowRight}
      label="Right arrow"
      onclick={() => arrow('C')}
    />
  </div>{/if}
<Dialog
  open={!!address}
  title="Open this link?"
  icon={ExternalLink}
  onclose={() => (address = undefined)}
>
  {#if address}
    <p class="link-host"><strong>{address.host}</strong></p>
    <p class="link-address">{address.href}</p>
  {/if}
  {#snippet footer()}
    <Button data-autofocus="" onclick={() => (address = undefined)}>
      Cancel
    </Button>
    <Button onclick={copyLink}>Copy link</Button>
    <Button variant="primary" onclick={openLink}>Open</Button>
  {/snippet}
</Dialog>

<style>
  .touch-keys {
    display: none;
    flex: none;
    gap: var(--s-3);
    padding: var(--s-2) var(--s-3);
    border-top: var(--border-width) solid var(--c-line);
    background: var(--c-bar);
    overflow-x: auto;
  }
  @media (pointer: coarse) {
    .touch-keys {
      display: flex;
    }
  }
  .link-host,
  .link-address {
    margin: 0 0 var(--s-3);
    font-family: var(--font-mono);
    overflow-wrap: anywhere;
  }
</style>
