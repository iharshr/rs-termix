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
  } = $props();
  let focusVisible = () => {};
  let element: HTMLDivElement;
  let status = $state('Requesting session…'),
    error = $state(''),
    copied = $state(false);
  let disconnect = () => {},
    reconnect = () => {},
    resizeVisible = () => {};
  const pending = $derived(
    status === 'Requesting session…' || status === 'Opening terminal…',
  );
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
          update('Terminal open');
          if (visible && focused) terminal.focus();
        };
        socket.onmessage = (event) =>
          terminal.write(
            event.data instanceof ArrayBuffer
              ? new Uint8Array(event.data)
              : event.data,
          );
        socket.onclose = () => {
          if (!disposed && generation === current) update('Disconnected');
        };
        socket.onerror = () => {
          if (!disposed && generation === current)
            error =
              'Terminal transport failed. Check the server, then reconnect.';
        };
        const input = terminal.onData((value) => {
          if (socket.readyState === WebSocket.OPEN)
            socket.send(new TextEncoder().encode(value));
        });
        const observer = new ResizeObserver(sendSize);
        observer.observe(element);
        sendSize();
        document.fonts.ready.then(() => {
          if (!disposed && generation === current) sendSize();
        });
        disconnect = () => {
          socket.close();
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
      class={['terminal-state', { open: status === 'Terminal open' }]}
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
    </button>{#if status === 'Terminal open'}<button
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
        onclick={() => reconnect()}
      >
        <RotateCw />
      </button>{/if}
  </div>
</div>
{#if error}<div class="terminal-error error" role="alert">
    <strong>{error}</strong>
    <p>
      Terminal access requires --enable-terminal and the current startup link.
      Reconnect starts a fresh session without replaying input.
    </p>
  </div>{/if}
{#if takeScript && !pending && status !== 'Terminal open'}<p
    class="terminal-error"
    role="status"
  >
    Script session ended. Reconnect opens a plain shell and does not run the
    script again.
  </p>{/if}
<div class="terminal-surface" bind:this={element}></div>
