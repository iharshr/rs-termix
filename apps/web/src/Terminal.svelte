<script lang="ts">
  import { onMount } from 'svelte';
  import {
    Terminal as TerminalIcon,
    Unplug,
    RotateCw,
    FolderOpen,
    Copy,
  } from '@lucide/svelte';
  import '@xterm/xterm/css/xterm.css';
  import type { Host, ScriptRun } from './types';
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
  } = $props();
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
  let focusVisible = () => {};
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
    } catch {
      error =
        'Clipboard unavailable. Use a terminal with SSH to connect to the destination shown above.';
    }
  }
  onMount(() => {
    let disposed = false,
      generation = 0,
      cleanup = () => {};
    async function start() {
      const current = ++generation;
      const run = takeScript?.();
      cleanup();
      cleanup = () => {};
      error = '';
      denied = false;
      link = null;
      update('Requesting session…');
      try {
        const response = await fetch('/api/terminal-ticket', {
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
        const result = await response.json();
        denied = response.status === 401 || response.status === 403;
        if (!response.ok)
          throw new Error(result.error || 'Terminal unavailable.');
        const [{ Terminal }, { FitAddon }] = await Promise.all([
          import('@xterm/xterm'),
          import('@xterm/addon-fit'),
        ]);
        if (disposed || generation !== current) return;
        element.replaceChildren();
        const terminal = new Terminal({
          cursorBlink: true,
          fontSize: 12,
          fontFamily: '"JetBrains Mono Variable", monospace',
          theme: {
            background: '#0c0d0b',
            foreground: '#fafafa',
            cursor: '#f59145',
            selectionBackground: '#f5914540',
          },
        });
        const fit = new FitAddon();
        terminal.loadAddon(fit);
        terminal.open(element);
        const socket = new WebSocket(
          `${location.protocol === 'https:' ? 'wss:' : 'ws:'}//${location.host}/api/terminal/${encodeURIComponent(result.hostId || host.id)}`,
        );
        socket.binaryType = 'arraybuffer';
        const sendSize = () => {
          if (!visible || !element.clientWidth) return;
          fit.fit();
          if (socket.readyState === WebSocket.OPEN)
            socket.send(
              JSON.stringify({ cols: terminal.cols, rows: terminal.rows }),
            );
        };
        resizeVisible = sendSize;
        focusVisible = () => terminal.focus();
        update('Opening terminal…');
        socket.onopen = () => {
          socket.send(result.ticket);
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
          if (event.data instanceof ArrayBuffer)
            terminal.write(new Uint8Array(event.data));
          else control(event.data);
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
          socket.close();
          link = null;
          update('Disconnected');
        };
        cleanup = () => {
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
    reconnect = start;
    start();
    return () => {
      disposed = true;
      generation++;
      cleanup();
    };
  });
</script>

<div class="terminal-header">
  <div class="terminal-name">
    <TerminalIcon /><strong title={host.name || host.address}>
      {host.name || host.address}
    </strong><span
      title={`${host.username}@${host.address}:${host.port}${directory ? ' · ' + directory : ''}`}
    >
      {host.username}@{host.address}:{host.port}{directory
        ? ` · ${directory}`
        : ''}
    </span>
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
    {#if !quick}
      <button
        class="icon-button"
        title="Open session files"
        aria-label="Open session files"
        onclick={onfiles}
      >
        <FolderOpen />
      </button>
    {/if}
    <button
      class="icon-button"
      title={copied ? 'Copied' : 'Copy SSH command'}
      aria-label="Copy SSH command"
      onclick={copy}
    >
      <Copy />
    </button>{#if live}<button
        class="icon-button"
        title="Disconnect"
        aria-label="Disconnect"
        onclick={() => disconnect()}
      >
        <Unplug />
      </button>{:else}<button
        class="icon-button"
        title="Reconnect"
        aria-label="Reconnect"
        disabled={pending}
        onclick={() => (link?.state === 'lost' ? resume() : reconnect())}
      >
        <RotateCw />
      </button>{/if}
  </div>
</div>
{#if error}<div class="terminal-error error" role="alert">
    <strong>{error}</strong>
    <p>
      {denied
        ? 'Terminal access requires --enable-terminal and the current startup link. '
        : ''}Reconnect starts a fresh session without replaying input.
    </p>
  </div>{/if}
{#if takeScript && !pending && !live}<p class="terminal-error" role="status">
    Script session ended. Reconnect opens a plain shell and does not run the
    script again.
  </p>{/if}
<div class="terminal-body">
  <div class="terminal-surface" bind:this={element}></div>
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
            onclick={() => (banner.state === 'failed' ? reconnect() : resume())}
          >
            {banner.code === 'auth-needed'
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
</div>
