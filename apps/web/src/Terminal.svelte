<script lang="ts">
  import { onMount } from 'svelte';
  import '@xterm/xterm/css/xterm.css';
  let {
    hostId,
    token,
    visible = true,
  }: { hostId: string; token: string; visible?: boolean } = $props();
  let resizeVisible = () => {};
  $effect(() => {
    if (visible) requestAnimationFrame(() => resizeVisible());
  });
  let element: HTMLDivElement;
  let status = $state('Requesting a secure session…');
  let error = $state('');
  let disconnect = () => {};
  onMount(() => {
    let disposed = false;
    let socket: WebSocket | undefined;
    let cleanup = () => {};
    (async () => {
      try {
        const response = await fetch('/api/terminal-ticket', {
          method: 'POST',
          headers: {
            'Content-Type': 'application/json',
            ...(token ? { Authorization: `Bearer ${token}` } : {}),
          },
          body: JSON.stringify({ hostId }),
        });
        const result = await response.json();
        if (!response.ok)
          throw new Error(result.error || 'Terminal unavailable.');
        const [{ Terminal }, { FitAddon }] = await Promise.all([
          import('@xterm/xterm'),
          import('@xterm/addon-fit'),
        ]);
        if (disposed) return;
        const terminal = new Terminal({
          cursorBlink: true,
          fontSize: 13,
          fontFamily: 'monospace',
          theme: { background: '#0b110d', foreground: '#d7e6cd' },
        });
        const fit = new FitAddon();
        terminal.loadAddon(fit);
        terminal.open(element);
        fit.fit();
        socket = new WebSocket(
          `${location.protocol === 'https:' ? 'wss:' : 'ws:'}//${location.host}/api/terminal/${encodeURIComponent(hostId)}`,
        );
        socket.binaryType = 'arraybuffer';
        const sendSize = () => {
          if (!visible || element.clientWidth === 0) return;
          fit.fit();
          if (socket?.readyState === WebSocket.OPEN)
            socket.send(
              JSON.stringify({ cols: terminal.cols, rows: terminal.rows }),
            );
        };
        resizeVisible = sendSize;
        socket.onopen = () => {
          socket!.send(result.ticket);
          sendSize();
          status = 'Terminal open';
          terminal.focus();
        };
        socket.onmessage = (event) => {
          if (event.data instanceof ArrayBuffer)
            terminal.write(new Uint8Array(event.data));
          else terminal.write(event.data);
        };
        socket.onclose = () => (status = 'Disconnected');
        socket.onerror = () => {
          error =
            'The terminal connection failed. Check the server and try again.';
        };
        const data = terminal.onData((value) => {
          if (socket?.readyState === WebSocket.OPEN)
            socket.send(new TextEncoder().encode(value));
        });
        const resize = new ResizeObserver(sendSize);
        resize.observe(element);
        disconnect = () => {
          socket?.close();
          status = 'Disconnected';
        };
        cleanup = () => {
          resize.disconnect();
          data.dispose();
          socket?.close();
          terminal.dispose();
        };
      } catch (e) {
        if (!disposed) {
          error = e instanceof Error ? e.message : 'Terminal unavailable';
          status = 'Unavailable';
        }
      }
    })();
    return () => {
      disposed = true;
      cleanup();
      socket?.close();
    };
  });
</script>

<div class="terminal-status">
  <span>{status}</span><button
    disabled={status !== 'Terminal open'}
    onclick={() => disconnect()}
  >
    Disconnect
  </button>
</div>
{#if error}<div class="error" role="alert">
    {error}
    <p>
      Terminal access requires starting the server with <code>
        --enable-terminal
      </code> and opening its token link. Your token stays in this browser session.
    </p>
  </div>{/if}
<div class="terminal-surface" bind:this={element}></div>

<style>
  .terminal-surface {
    height: 360px;
    background: #0b110d;
    padding: 8px;
    min-width: 0;
    width: 100%;
    /* xterm owns scrolling inside this viewport. Its pixel-sized renderer may
       retain the previous grid until ResizeObserver fits the new columns. */
    overflow: hidden;
  }
  .terminal-status {
    display: flex;
    justify-content: space-between;
    padding: 12px 4px;
    font-size: 11px;
    color: #a4b898;
  }
  .terminal-status button {
    border: 1px solid #47593e;
    border-radius: 4px;
    padding: 5px 8px;
  }
</style>
