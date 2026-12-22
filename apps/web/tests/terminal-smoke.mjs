// Only localhost test listeners are contacted. No authentication or real SSH host.
import { chromium } from 'playwright-core';
import { createServer } from 'node:net';
import { spawn } from 'node:child_process';
import { mkdtemp, rm } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import { join, resolve } from 'node:path';
import assert from 'node:assert/strict';
const scratch = await mkdtemp(join(tmpdir(), 'rs-termix-terminal-'));
const sockets = new Set();
let identifications = 0;
const listener = createServer((socket) => {
  sockets.add(socket);
  let received = '';
  let identified = false;
  socket.on('data', (chunk) => {
    received += chunk.toString();
    if (!identified && received.includes('\n')) {
      assert.match(received, /^SSH-2\.0-OpenSSH_/);
      identified = true;
      identifications++;
    }
  });
  socket.on('close', () => sockets.delete(socket));
});
await new Promise((resolve) => listener.listen(0, '127.0.0.1', resolve));
const port = listener.address().port;
const server = spawn(
  process.env.RS_TERMIX_BINARY || resolve('../../target/debug/rs-termix'),
  [
    '--db',
    join(scratch, 'test.db'),
    'serve',
    '--port',
    '0',
    '--enable-terminal',
  ],
  {
    env: { ...process.env, RS_TERMIX_AI_API_KEY: '' },
    stdio: ['ignore', 'ignore', 'pipe'],
  },
);
let browser;
try {
  const url = await new Promise((resolve, reject) => {
    let log = '';
    const timeout = setTimeout(
      () => reject(new Error('Startup timed out')),
      10000,
    );
    server.stderr.on('data', (chunk) => {
      log += chunk;
      const match = log.match(/http:\/\/127\.0\.0\.1:\d+#token=[^\s]+/);
      if (match) {
        clearTimeout(timeout);
        resolve(match[0]);
      }
    });
    server.on('exit', () => reject(new Error('Server exited')));
  });
  const base = new URL(url).origin;
  const token = new URLSearchParams(new URL(url).hash.slice(1)).get('token');
  browser = await chromium.launch({
    executablePath: process.env.CHROME_PATH || '/usr/bin/google-chrome',
    headless: true,
    args: ['--no-sandbox', '--disable-dev-shm-usage'],
  });
  const context = await browser.newContext({
    viewport: { width: 1440, height: 1000 },
  });
  await context.route('**/*', (route) =>
    route.request().url().startsWith(base) ? route.continue() : route.abort(),
  );
  const page = await context.newPage();
  await page.goto(url);
  for (const username of ['smokeone', 'smoketwo']) {
    const response = await context.request.post(base + '/api/hosts', {
      headers: { Authorization: `Bearer ${token}`, Origin: base },
      data: {
        name: username,
        address: '127.0.0.1',
        port,
        username,
        folder: 'Local smoke',
        tags: [],
        pinned: false,
      },
    });
    assert.equal(response.status(), 201, await response.text());
  }
  await page.reload();
  for (const username of ['smokeone', 'smoketwo']) {
    await page.locator('.host-row').filter({ hasText: username }).click();
    page.once('dialog', (dialog) => dialog.accept());
    await page.getByRole('button', { name: 'Connect ↗', exact: true }).click();
    await page
      .locator('.terminal-pane:not(.hidden)')
      .getByText('Terminal open', { exact: true })
      .waitFor();
  }
  await page.getByRole('button', { name: 'Split two sessions' }).click();
  assert.equal(await page.locator('.terminal-pane:not(.hidden)').count(), 2);
  const until = async (check) => {
    const end = Date.now() + 5000;
    while (!check()) {
      if (Date.now() > end)
        throw new Error('Local SSH lifecycle assertion timed out');
      await new Promise((resolve) => setTimeout(resolve, 25));
    }
  };
  await until(() => identifications === 2);
  assert.equal(sockets.size, 2);
  await page.setViewportSize({ width: 390, height: 844 });
  assert(
    await page.evaluate(
      () => document.documentElement.scrollWidth <= innerWidth,
    ),
    'Terminal viewport must contain the previous pixel grid during resize',
  );
  async function settledTerminalLayout() {
    return page.evaluate(async () => {
      // ResizeObserver fits the grid, then xterm paints its resized renderer.
      await new Promise((resolve) =>
        requestAnimationFrame(() =>
          requestAnimationFrame(() => requestAnimationFrame(resolve)),
        ),
      );
      return {
        width: innerWidth,
        scroll: document.documentElement.scrollWidth,
        grids: [
          ...document.querySelectorAll(
            '.terminal-pane:not(.hidden) .terminal-surface',
          ),
        ].map((surface) => {
          const grid = surface.querySelector('.xterm-screen');
          const padding =
            parseFloat(getComputedStyle(surface).paddingLeft) +
            parseFloat(getComputedStyle(surface).paddingRight);
          return {
            available: surface.clientWidth - padding,
            rendered: grid?.getBoundingClientRect().width || 0,
          };
        }),
      };
    });
  }
  function assertFitted(layout) {
    assert(layout.scroll <= layout.width, JSON.stringify(layout));
    assert.equal(layout.grids.length, 2);
    for (const grid of layout.grids) {
      assert(
        grid.rendered > 0 && grid.rendered <= grid.available,
        JSON.stringify(layout),
      );
      // A fitted grid uses all but scrollbar and one partial character cell.
      assert(grid.available - grid.rendered < 35, JSON.stringify(layout));
    }
  }
  assertFitted(await settledTerminalLayout());
  await page.setViewportSize({ width: 1440, height: 1000 });
  assertFitted(await settledTerminalLayout());
  for (const button of await page
    .getByRole('button', { name: 'Disconnect', exact: true })
    .all())
    await button.click();
  await until(() => sockets.size === 0);
  assert.equal(
    await page.getByText('Disconnected', { exact: true }).count(),
    2,
  );
  await page.getByRole('button', { name: 'Close smokeone session' }).click();
  await page.getByRole('button', { name: 'Close smoketwo session' }).click();
  assert.equal(await page.locator('.terminal-workspace').count(), 0);
  console.log(
    'Terminal smoke passed: two actual local OpenSSH identification lines, retained tabs, split/mobile layout, disconnect closes both TCP sockets, tabs dispose.',
  );
} finally {
  await browser?.close();
  server.kill('SIGTERM');
  for (const socket of sockets) socket.destroy();
  await new Promise((resolve) => listener.close(resolve));
  await rm(scratch, { recursive: true, force: true });
}
