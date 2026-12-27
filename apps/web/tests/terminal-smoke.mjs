// Local OpenSSH identification only: no authentication or real SSH destination.
import { createServer } from 'node:net';
import assert from 'node:assert/strict';
import { launchApp, until, assertNoOverflow, closeButton } from './harness.mjs';
const sockets = new Set();
let identifications = 0;
const listener = createServer((socket) => {
  sockets.add(socket);
  let received = '',
    identified = false;
  socket.on('data', (chunk) => {
    received += chunk.toString();
    if (!identified && received.includes('\n')) {
      assert.match(received, /^SSH-2\.0-OpenSSH_/);
      identified = true;
      identifications++;
    }
  });
  socket.on('error', () => {});
  socket.on('close', () => sockets.delete(socket));
});
await new Promise((done) => listener.listen(0, '127.0.0.1', done));
const port = listener.address().port;
let app;
try {
  // This part checks the system OpenSSH fallback: the listener expects its
  // identification. The built-in engine is checked below.
  app = await launchApp({ terminal: true, engine: 'system' });
  const { page, api, screenshot } = app;
  const rail = page.getByRole('navigation', { name: 'Main' }),
    sidebar = page.locator('.host-sidebar');
  assert.equal(
    (await (await api('/api/runtime')).json()).terminalEnabled,
    true,
  );
  for (const username of ['smokeone', 'smoketwo']) {
    const response = await api('/api/hosts', 'POST', {
      name: username,
      address: '127.0.0.1',
      port,
      username,
      folder: 'Local smoke',
      tags: [],
      pinned: false,
    });
    assert.equal(response.status(), 201, await response.text());
  }
  // What the terminals send to their programs.
  const sent = [];
  page.on('websocket', (socket) =>
    socket.on('framesent', (frame) => sent.push(String(frame.payload))),
  );
  await page.goto(app.url);
  await sidebar
    .getByRole('button', { name: 'Expand folder Local smoke', exact: true })
    .click();
  const consent = page.getByRole('dialog', {
    name: 'Confirm connection',
    exact: true,
  });
  for (const username of ['smokeone', 'smoketwo']) {
    await sidebar
      .getByRole('button', { name: `Connect to ${username}`, exact: true })
      .click();
    assert.equal(await consent.count(), 0, 'One click connects a saved host');
    await page
      .locator('.terminal-pane:not(.hidden)')
      .getByText('Terminal open', { exact: true })
      .waitFor();
    await until(
      () => identifications === (username === 'smokeone' ? 1 : 2),
      'OpenSSH identification',
    );
  }
  await page.getByRole('tab', { name: 'Dashboard', exact: true }).click();
  assert.equal(await page.locator('.terminal-pane').count(), 2);
  assert.equal(sockets.size, 2);
  assert.equal(
    await page.locator('.tab-state[data-state=connected]').count(),
    2,
  );
  const leaving = () =>
    page.evaluate(() => {
      const event = new Event('beforeunload', { cancelable: true });
      window.dispatchEvent(event);
      return event.defaultPrevented;
    });
  assert.equal(await leaving(), true, 'Leaving with live sessions warns');
  await rail.getByRole('button', { name: 'Add host', exact: true }).click();
  await page.getByRole('form', { name: 'Host details' }).waitFor();
  assert.equal(sockets.size, 2);
  await page.getByRole('tab', { name: 'smokeone', exact: true }).click();
  await page
    .locator('.terminal-pane:not(.hidden)')
    .getByText('Terminal open', { exact: true })
    .waitFor();
  assert.equal(identifications, 2);
  // Escape in a terminal is the program's, and the app does nothing with it.
  const input = page.locator(
    '.terminal-pane:not(.hidden) .xterm-helper-textarea',
  );
  const escapes = () => sent.filter((data) => data === '\x1b').length;
  const selecting = page.getByRole('button', {
    name: 'Select multiple tabs',
    exact: true,
  });
  await selecting.click();
  await input.focus();
  await page.keyboard.press('Escape');
  await until(() => escapes() === 1, 'Escape reaches the program');
  assert.equal(await selecting.getAttribute('aria-pressed'), 'true');
  await selecting.click();
  // With a dialog open it closes the dialog, and the program hears nothing,
  // even if the focus is in the terminal.
  await closeButton(page, 'smokeone').click();
  const question = page.getByRole('dialog', { name: 'Close this session?' });
  await question.waitFor();
  await input.focus();
  await page.keyboard.press('Escape');
  await question.waitFor({ state: 'hidden' });
  await input.focus();
  await page.keyboard.press('x');
  await until(() => sent.includes('x'), 'typing reaches the program');
  assert.equal(escapes(), 1);
  // A narrowed window floats the sidebar, and Escape closes it. Widened again,
  // the docked sidebar leaves Escape to the program.
  const resize = async (width) => {
    await page.setViewportSize({ width, height: 900 });
    await page.evaluate(
      () =>
        new Promise((done) =>
          requestAnimationFrame(() => requestAnimationFrame(done)),
        ),
    );
  };
  const panel = page.locator('#connection-sidebar');
  await resize(600);
  await input.focus();
  await page.keyboard.press('Escape');
  await panel.waitFor({ state: 'hidden' });
  assert.equal(escapes(), 1);
  await rail.getByRole('button', { name: 'Hosts', exact: true }).click();
  await panel.waitFor();
  await resize(1280);
  await input.focus();
  await page.keyboard.press('Escape');
  await until(() => escapes() === 2, 'Escape reaches the program again');
  assert.equal(await panel.isVisible(), true);
  // Dock the assistant alongside an existing PTY. Both sessions stay mounted.
  await page
    .getByRole('button', { name: 'Open AI assistant', exact: true })
    .click();
  const mixed = page.locator('.terminal-pane:not(.hidden)');
  assert.equal(await mixed.count(), 1);
  const assistant = await page.locator('.assistant-drawer').boundingBox();
  const terminal = await mixed.boundingBox();
  assert(assistant.x >= terminal.x + terminal.width - 1);
  assert.equal(sockets.size, 2);
  assert.equal(identifications, 2);
  await screenshot('terminal-assistant');
  await page
    .getByRole('button', { name: 'Close assistant', exact: true })
    .click();
  assert.equal(await mixed.count(), 1);
  await page
    .getByRole('button', { name: 'Split two sessions', exact: true })
    .click();
  assert.equal(await page.locator('.terminal-pane:not(.hidden)').count(), 2);
  await screenshot('terminal-split-1280');
  const layouts = page.getByRole('button', { name: 'All tabs', exact: true });
  await layouts.click();
  await page.getByLabel('Layout name', { exact: true }).fill('SSH pair');
  await page.getByRole('button', { name: 'Save layout', exact: true }).click();
  await page
    .getByRole('button', { name: 'Restore SSH pair', exact: true })
    .waitFor();
  await screenshot('terminal-layouts');
  const storedLayouts = await page.evaluate(async () => {
    const token = sessionStorage.getItem('termix-token');
    return (
      await fetch('/api/layouts', {
        headers: token ? { Authorization: `Bearer ${token}` } : {},
      })
    ).json();
  });
  assert.equal(
    storedLayouts.layouts['SSH pair'].tabs.filter(
      (t) => typeof t === 'object' && t.terminal,
    ).length,
    2,
  );
  await page
    .getByRole('button', { name: 'Restore SSH pair', exact: true })
    .click();
  assert.equal(sockets.size, 2);
  assert.equal(identifications, 2);
  async function assertFitted() {
    const layout = await page.evaluate(async () => {
      await new Promise((done) =>
        requestAnimationFrame(() =>
          requestAnimationFrame(() => requestAnimationFrame(done)),
        ),
      );
      return {
        width: innerWidth,
        scroll: document.documentElement.scrollWidth,
        grids: [
          ...document.querySelectorAll(
            '.terminal-pane:not(.hidden) .terminal-surface',
          ),
        ].map((surface) => ({
          available:
            surface.clientWidth -
            parseFloat(getComputedStyle(surface).paddingLeft) -
            parseFloat(getComputedStyle(surface).paddingRight),
          rendered:
            surface.querySelector('.xterm-screen')?.getBoundingClientRect()
              .width || 0,
        })),
      };
    });
    assert(layout.scroll <= layout.width, JSON.stringify(layout));
    assert.equal(layout.grids.length, 2);
    for (const grid of layout.grids) {
      assert(
        grid.rendered > 0 && grid.rendered <= grid.available,
        JSON.stringify(layout),
      );
      assert(grid.available - grid.rendered < 35, JSON.stringify(layout));
    }
  }
  const panes = page.locator('.terminal-pane:not(.hidden)');
  const before = (await panes.nth(0).boundingBox()).width;
  const divider = page.getByRole('slider', {
    name: 'Resize terminal split',
    exact: true,
  });
  const initial = Number(await divider.getAttribute('aria-valuenow'));
  await divider.focus();
  await divider.press('ArrowRight');
  assert.equal(
    Number(await divider.getAttribute('aria-valuenow')),
    initial + 5,
  );
  await assertFitted();
  assert(
    (await panes.nth(0).boundingBox()).width > before,
    'ArrowRight must resize actual terminal panes',
  );
  await page
    .getByRole('button', { name: 'Stack terminals', exact: true })
    .click();
  await assertFitted();
  const stackedFirst = await panes.nth(0).boundingBox(),
    stackedSecond = await panes.nth(1).boundingBox();
  assert(
    stackedSecond.y >= stackedFirst.y + stackedFirst.height - 1,
    'Stacked second terminal must be below first',
  );
  await screenshot('terminal-stacked-1280');
  await page
    .getByRole('button', {
      name: 'Arrange terminals side by side',
      exact: true,
    })
    .click();
  await assertFitted();
  const sideFirst = await panes.nth(0).boundingBox(),
    sideSecond = await panes.nth(1).boundingBox();
  await page.mouse.move(20, 72);
  await rail.getByText('Quick Connect', { exact: true }).waitFor();
  assert.deepEqual(await panes.nth(0).boundingBox(), sideFirst);
  assert.deepEqual(await panes.nth(1).boundingBox(), sideSecond);
  await page.mouse.move(900, 80);
  await page
    .getByRole('button', { name: 'Collapse sidebar', exact: true })
    .click();
  await assertFitted();
  const wide = await panes.nth(0).boundingBox();
  assert(
    wide.width > sideFirst.width,
    'collapsed sidebar gives space to split terminals',
  );
  await page.mouse.move(20, 72);
  await page
    .getByRole('button', { name: 'Keep sidebar open', exact: true })
    .click();
  await assertFitted();
  assert.deepEqual(await panes.nth(0).boundingBox(), sideFirst);
  assert(
    sideSecond.x >= sideFirst.x + sideFirst.width - 1,
    'Side-by-side second terminal must be beside first',
  );
  assert.equal(
    identifications,
    2,
    'Resizing and orientation must retain sessions',
  );
  assert.equal(sockets.size, 2);
  await page.setViewportSize({ width: 390, height: 844 });
  if (
    await page
      .getByRole('button', { name: 'Collapse sidebar', exact: true })
      .isVisible()
  )
    await page
      .getByRole('button', { name: 'Collapse sidebar', exact: true })
      .click();
  await assertNoOverflow(page);
  await assertFitted();
  await screenshot('terminal-split-mobile');
  await page.setViewportSize({ width: 1280, height: 900 });
  await assertFitted();
  const closing = page.getByRole('dialog', {
    name: 'Close this session?',
    exact: true,
  });
  const closeLive = async (name) => {
    await closeButton(page, name).click();
    await closing
      .getByRole('button', { name: 'Close session', exact: true })
      .click();
  };
  await closeButton(page, 'smokeone').click();
  await closing.waitFor();
  await page.keyboard.press('Escape');
  await closing.waitFor({ state: 'hidden' });
  assert.equal(sockets.size, 2, 'Cancelling keeps the session');
  // Two live sessions are asked about one after the other, and each question
  // starts on "Keep open": a second Enter closes nothing.
  await page
    .getByRole('tab', { name: 'Dashboard', exact: true })
    .click({ button: 'right' });
  await page.getByRole('menuitem', { name: 'Close others' }).click();
  const closeSession = closing.getByRole('button', {
    name: 'Close session',
    exact: true,
  });
  await closeSession.press('Enter');
  await until(() => sockets.size === 1, 'closed tab socket cleanup');
  // Nor does the second click of a double click: the question that took the
  // place of the first one holds its button back.
  await closeSession.click({ force: true });
  await closing.locator('button:focus', { hasText: 'Keep open' }).waitFor();
  await page.keyboard.press('Enter');
  await closing.waitFor({ state: 'hidden' });
  assert.equal(sockets.size, 1);
  assert.equal(await page.locator('.terminal-pane').count(), 1);
  await page.getByRole('tab', { name: 'smoketwo', exact: true }).click();
  await page
    .locator('.terminal-pane:not(.hidden)')
    .getByRole('button', { name: 'Disconnect', exact: true })
    .click();
  await until(() => sockets.size === 0, 'disconnect socket cleanup');
  await page
    .locator('.terminal-pane:not(.hidden)')
    .getByText('Disconnected', { exact: true })
    .waitFor();
  const savedTwo = (await (await api('/api/hosts')).json()).find(
    (host) => host.name === 'smoketwo',
  );
  const updated = await api(`/api/hosts/${savedTwo.id}`, 'PUT', {
    ...savedTwo,
    address: '127.0.0.2',
  });
  assert.equal(updated.status(), 200);
  await page
    .locator('.terminal-pane:not(.hidden)')
    .getByRole('button', { name: 'Reconnect', exact: true })
    .click();
  await page
    .locator('.terminal-pane:not(.hidden)')
    .getByText(
      'Host changed. Reopen it from Hosts to review the destination.',
      { exact: true },
    )
    .waitFor();
  assert.equal(sockets.size, 0);
  assert.equal(
    identifications,
    2,
    'Stale reconnect must not open another socket',
  );
  await closeButton(page, 'smoketwo').click();
  assert.equal(await page.locator('.terminal-pane').count(), 0);
  await rail
    .getByRole('button', { name: 'Quick Connect', exact: true })
    .click();
  await sidebar.locator('#quick-address').fill('127.0.0.1');
  await sidebar.locator('#quick-username').fill('quicksmoke');
  await sidebar.locator('#quick-port').fill(String(port));
  await screenshot('terminal-quick-connect');
  await sidebar
    .getByRole('button', { name: 'Connect to Terminal', exact: true })
    .click();
  await consent.getByRole('button', { name: 'Cancel', exact: true }).click();
  assert.equal(sockets.size, 0);
  await sidebar
    .getByRole('button', { name: 'Connect to Terminal', exact: true })
    .click();
  await consent.getByRole('button', { name: 'Connect', exact: true }).click();
  await page
    .locator('.terminal-pane:not(.hidden)')
    .getByText('Terminal open', { exact: true })
    .waitFor();
  await until(
    () => identifications === 3 && sockets.size === 1,
    'ephemeral OpenSSH connection',
  );
  assert.equal(
    (await (await api('/api/hosts')).json()).length,
    2,
    'Quick Connect must never persist',
  );
  await page.getByRole('tab', { name: 'Dashboard', exact: true }).click();
  assert.equal(sockets.size, 1);
  await closeLive('127.0.0.1');
  await until(() => sockets.size === 0, 'Quick Connect cleanup');
  assert.equal((await (await api('/api/hosts')).json()).length, 2);
  assert.equal(await leaving(), false);
  // The second host changed after the save. Only one disconnected tab
  // should come back, and its Connect button must reuse the existing tab.
  await page.reload();
  await page
    .getByRole('button', { name: 'Connect to smokeone', exact: true })
    .last()
    .waitFor();
  await layouts.click();
  await page
    .getByRole('button', { name: 'Restore SSH pair', exact: true })
    .click();
  const parked = page.getByRole('tabpanel', { name: 'smokeone', exact: true });
  await parked.getByText('Not connected').waitFor();
  assert.equal(
    await page.getByRole('tab', { name: 'smoketwo', exact: true }).count(),
    0,
  );
  assert.equal(sockets.size, 0);
  await layouts.click();
  await page
    .getByRole('checkbox', { name: 'Restore last workspace on startup' })
    .check();
  await page.reload();
  await parked.getByText('Not connected').waitFor();
  assert.equal(sockets.size, 0);
  assert.equal(identifications, 3);
  await parked
    .getByRole('button', { name: 'Connect to smokeone', exact: true })
    .click();
  await until(
    () => sockets.size === 1 && identifications === 4,
    'explicit restored connection',
  );
  assert.equal(
    await page.getByRole('tab', { name: 'smokeone', exact: true }).count(),
    1,
  );
  await page
    .locator('.terminal-pane:not(.hidden)')
    .getByText('Terminal open', { exact: true })
    .waitFor();
  await closeLive('smokeone');
  await until(() => sockets.size === 0, 'restored terminal cleanup');
  // A destination that changed since the last connection is reviewed again.
  const savedOne = (await (await api('/api/hosts')).json()).find(
    (host) => host.name === 'smokeone',
  );
  assert.equal(
    (
      await api(`/api/hosts/${savedOne.id}`, 'PUT', {
        ...savedOne,
        address: '127.0.0.3',
      })
    ).status(),
    200,
  );
  await page.reload();
  await page
    .getByRole('button', { name: 'Connect to smokeone', exact: true })
    .last()
    .click();
  await consent.getByText(/destination changed/).waitFor();
  await consent.getByRole('button', { name: 'Cancel', exact: true }).click();
  assert.equal(await page.locator('.terminal-pane').count(), 0);
  app.assertClean();
  console.log(
    'Terminal smoke passed: local OpenSSH, consent, retained tabs, split/mobile fitting, close/disconnect cleanup, ephemeral Quick Connect, no external requests.',
  );
  await app.close();
  app = undefined;

  // The built-in engine through the real routes: a port with no listener.
  app = await launchApp({ terminal: true, isolatedHome: true });
  const closed = createServer();
  await new Promise((done) => closed.listen(0, '127.0.0.1', done));
  const unused = closed.address().port;
  await new Promise((done) => closed.close(done));
  await app.page.goto(app.url);
  await app.page
    .getByRole('navigation', { name: 'Main' })
    .getByRole('button', { name: 'Add host', exact: true })
    .click();
  const form = app.page.getByRole('form', { name: 'Host details' });
  await form.locator('[id$="-host-address"]').fill('127.0.0.1');
  await form.locator('[id$="-host-port"]').fill(String(unused));
  await form.locator('[id$="-host-username"]').fill('nobody');
  await form
    .getByRole('button', { name: 'Test connection', exact: true })
    .click();
  await form.getByRole('alert').filter({ hasText: 'refused' }).waitFor();
  assert.equal((await (await app.api('/api/hosts')).json()).length, 1);
  await form.locator('[id$="-host-username"]').press('Enter');
  const built = app.page.locator('.terminal-pane:not(.hidden)');
  await built.getByRole('alert').filter({ hasText: 'refused' }).waitFor();
  await built.getByRole('status', { name: 'Disconnected' }).waitFor();
  assert.equal(await app.page.getByRole('dialog').count(), 0);
  app.assertClean();
} finally {
  await app?.close();
  for (const socket of sockets) socket.destroy();
  await new Promise((done) => listener.close(done));
}
// Sign-in questions, saving and reconnecting, against mocked routes.
await import('./ssh.mjs');
