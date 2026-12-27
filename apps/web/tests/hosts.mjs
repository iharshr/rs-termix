// The hosts panel, Quick Connect and the host editor, with synthetic profiles.
import assert from 'node:assert/strict';
import {
  actions,
  assertNoOverflow,
  assertRefused,
  closeTab,
  denseHosts,
  hostAction,
  launchApp,
  seedHosts,
  terminalTickets,
  until,
} from './harness.mjs';
const app = await launchApp();
const { page, api, screenshot } = app;
const rail = page.getByRole('navigation', { name: 'Main' });
const sidebar = page.locator('.host-sidebar');
try {
  await page.goto(app.url);
  await page.getByRole('tab', { name: 'Dashboard', exact: true }).waitFor();
  await rail.getByRole('button', { name: 'Add host', exact: true }).click();
  const form = page.getByRole('form', { name: 'Host details' });
  // Optional fields are collapsed for a new host.
  assert(!(await form.locator('[id$="-host-name"]').isVisible()));
  await form.getByText('Organize · name, folder, tags, pin').click();
  await form.locator('[id$="-host-name"]').fill('Smoke host');
  await form.locator('[id$="-host-address"]').fill('smoke.example');
  await form.locator('[id$="-host-username"]').fill('tester');
  await form.locator('[id$="-host-folder"]').fill('Testing');
  await form.locator('[id$="-host-tags"]').fill('smoke, test');
  await screenshot('manage-host');
  await form.getByRole('button', { name: 'Save', exact: true }).click();
  await sidebar
    .getByRole('button', { name: 'Expand folder Testing', exact: true })
    .click();
  await hostAction(page, 'Smoke host', 'Edit');
  await form.locator('[id$="-host-name"]').fill('Edited host');
  await form.getByRole('button', { name: 'Save', exact: true }).click();
  // Closing with changes asks first; nothing is lost by saying no.
  await hostAction(page, 'Edited host', 'Edit');
  await form.locator('[id$="-host-name"]').fill('Unsaved name');
  const cancel = form.getByRole('button', { name: 'Cancel', exact: true });
  const discardAsk = page.getByRole('dialog', {
    name: 'Discard changes to Edited host?',
  });
  await cancel.click();
  await discardAsk.getByRole('button', { name: 'Cancel', exact: true }).click();
  assert.equal(
    await form.locator('[id$="-host-name"]').inputValue(),
    'Unsaved name',
  );
  await cancel.click();
  await discardAsk
    .getByRole('button', { name: 'Discard changes', exact: true })
    .click();
  await form.waitFor({ state: 'detached' });
  // Nothing else that closes or replaces the editor loses a pasted key.
  const addHost = rail.getByRole('button', { name: 'Add host', exact: true });
  await addHost.click();
  await form.locator('[id$="-host-address"]').fill('key.example');
  await form.getByRole('radio', { name: 'Private key', exact: true }).check();
  const pasteKey = () =>
    form.getByLabel('Paste private key', { exact: true }).evaluate((input) => {
      const clipboardData = new DataTransfer();
      clipboardData.setData('text/plain', 'SYNTHETIC REPLACEMENT');
      input.dispatchEvent(
        new ClipboardEvent('paste', {
          bubbles: true,
          cancelable: true,
          clipboardData,
        }),
      );
    });
  await pasteKey();
  const attached = form
    .getByRole('status')
    .filter({ hasText: 'New private key attached' });
  await attached.waitFor();
  const keyAsk = page.getByRole('dialog', {
    name: 'Discard changes to key.example?',
  });
  const keep = keyAsk.getByRole('button', { name: 'Cancel', exact: true });
  const dashboard = page.getByRole('tab', { name: 'Dashboard', exact: true });
  const editorTab = page.getByRole('tab', { name: 'Add host', exact: true });
  const ways = {
    'the close button of the tab': () => closeTab(page, 'Add host'),
    'the close key': () => editorTab.press('Delete'),
    'Close others': async () => {
      await dashboard.click({ button: 'right' });
      await page.getByRole('menuitem', { name: 'Close others' }).click();
    },
  };
  for (const [way, leave] of Object.entries(ways)) {
    // From another tab, so the editor has to be shown for its question.
    if (way !== 'the close key') await dashboard.click();
    await leave();
    await keyAsk.waitFor();
    await until(
      () => keep.evaluate((button) => button === document.activeElement),
      `Cancel focused after ${way}`,
    );
    await keep.click();
    await keyAsk.waitFor({ state: 'hidden' });
    await attached.waitFor();
    // The next Enter must not leave the editor.
    await until(
      () =>
        page.evaluate(
          () =>
            !document.activeElement.matches(
              'body, [role="tab"][aria-selected="false"]',
            ),
        ),
      `focus stays with the editor after ${way}`,
    );
    assert.equal(
      await form.locator('[id$="-host-address"]').inputValue(),
      'key.example',
      way,
    );
  }
  const leavingAsks = () =>
    page.evaluate(() => {
      const event = new Event('beforeunload', { cancelable: true });
      window.dispatchEvent(event);
      return event.defaultPrevented;
    });
  assert(await leavingAsks(), 'Leaving the page asks');
  // Another host has its own tab and its own values.
  const editTab = page.getByRole('tab', {
    name: 'Edit Edited host',
    exact: true,
  });
  const tags = form.locator('[id$="-host-tags"]');
  const address = form.locator('[id$="-host-address"]');
  await hostAction(page, 'Edited host', 'Edit');
  await editTab.waitFor();
  assert.equal(await address.inputValue(), 'smoke.example');
  assert.equal(await attached.count(), 0, 'The key stays in its own tab');
  assert.equal(await keyAsk.count(), 0);
  await tags.fill('smoke, test, unsaved');
  await editorTab.click();
  assert.equal(await address.inputValue(), 'key.example');
  await attached.waitFor();
  // "+" and "Edit" go to the open tab and keep what is in it.
  await dashboard.click();
  await addHost.click();
  await attached.waitFor();
  assert.equal(await address.inputValue(), 'key.example');
  await hostAction(page, 'Edited host', 'Edit');
  assert.equal(await editTab.count(), 1);
  assert.equal(await tags.inputValue(), 'smoke, test, unsaved');
  assert.equal(await page.getByRole('dialog').count(), 0);
  // Closing one asks about its own changes only.
  const discard = page
    .getByRole('dialog')
    .getByRole('button', { name: 'Discard changes', exact: true });
  await closeTab(page, 'Edit Edited host');
  await discardAsk.waitFor();
  await discard.click();
  await editTab.waitFor({ state: 'detached' });
  await editorTab.click();
  await attached.waitFor();
  // "Close others" asks once for each changed editor. Cancel stops the rest.
  const closeOthers = async () => {
    await dashboard.click({ button: 'right' });
    await page.getByRole('menuitem', { name: 'Close others' }).click();
  };
  const changeSaved = async () => {
    await hostAction(page, 'Edited host', 'Edit');
    await tags.fill('smoke, test, unsaved');
  };
  await changeSaved();
  await closeOthers();
  await keyAsk.waitFor();
  await discard.click();
  await discardAsk.waitFor();
  await discardAsk.getByRole('button', { name: 'Cancel', exact: true }).click();
  await editorTab.waitFor({ state: 'detached' });
  assert.equal(await tags.inputValue(), 'smoke, test, unsaved');
  // A new host that is seeded differently replaces the draft, after asking.
  await addHost.click();
  await address.fill('key.example');
  const saveAsHost = async () => {
    await rail
      .getByRole('button', { name: 'Quick Connect', exact: true })
      .click();
    await sidebar.locator('#quick-address').fill('seeded.example');
    await sidebar.locator('#quick-username').fill('guest');
    await sidebar
      .getByRole('button', { name: 'Save as Host', exact: true })
      .click();
  };
  await saveAsHost();
  await keyAsk.waitFor();
  await discard.click();
  await until(
    async () => (await address.inputValue()) === 'seeded.example',
    'the seeded form',
  );
  await rail.getByRole('button', { name: 'Hosts', exact: true }).click();
  await address.fill('seeded.changed');
  await closeOthers();
  await discardAsk.waitFor();
  await discard.click();
  await page
    .getByRole('dialog', { name: 'Discard changes to seeded.example?' })
    .waitFor();
  await discard.click();
  await form.waitFor({ state: 'detached' });
  assert(!(await leavingAsks()), 'A closed editor does not ask');
  // A reload brings back no editor and no pasted key.
  await page.evaluate(() =>
    localStorage.setItem('termix-restore-workspace', 'true'),
  );
  await page.reload();
  await addHost.click();
  await form.locator('[id$="-host-address"]').fill('key.example');
  await form.getByRole('radio', { name: 'Private key', exact: true }).check();
  await pasteKey();
  await attached.waitFor();
  page.once('dialog', (dialog) => dialog.accept());
  await page.reload();
  await dashboard.waitFor();
  assert.equal(await editorTab.count(), 0);
  assert.equal(await form.count(), 0);
  const stored = await page.evaluate(() =>
    JSON.stringify([{ ...localStorage }, { ...sessionStorage }]),
  );
  assert(!stored.includes('SYNTHETIC REPLACEMENT'));
  assert(!stored.includes('key.example'));
  await addHost.click();
  assert.equal(await address.inputValue(), '');
  await closeTab(page, 'Add host');
  await page.evaluate(() =>
    localStorage.removeItem('termix-restore-workspace'),
  );
  // After a save nothing asks.
  await hostAction(page, 'Edited host', 'Edit');
  await form.locator('[id$="-host-tags"]').fill('smoke, test, saved');
  await form.getByRole('button', { name: 'Save', exact: true }).click();
  await form.waitFor({ state: 'detached' });
  assert(!(await leavingAsks()));
  await hostAction(page, 'Edited host', 'Edit');
  await closeTab(page, 'Edit Edited host');
  await form.waitFor({ state: 'detached' });
  // The test signs in with the built-in engine, so not for a System OpenSSH
  // host: neither from the footer nor from the menu of a narrow window.
  let sshCalls = 0;
  const countSsh = (request) => {
    if (new URL(request.url()).pathname === '/api/ssh') sshCalls++;
  };
  page.on('request', countSsh);
  await hostAction(page, 'Edited host', 'Edit');
  await form.getByText('Advanced', { exact: true }).click();
  await form.locator('[id$="-host-engine"]').selectOption('system');
  const testButton = form.getByRole('button', {
    name: 'Test connection',
    exact: true,
  });
  assert.equal(await testButton.getAttribute('aria-disabled'), 'true');
  await testButton.click({ force: true });
  await page.setViewportSize({ width: 390, height: 844 });
  // At this width the side panel lies over the editor.
  await page
    .getByRole('button', { name: 'Collapse sidebar', exact: true })
    .click();
  await form.getByRole('button', { name: 'More actions' }).click();
  const testItem = page.getByRole('menuitem', { name: 'Test connection' });
  assert.equal(await testItem.getAttribute('aria-disabled'), 'true');
  await testItem.click({ force: true });
  await page.keyboard.press('Escape');
  await page.setViewportSize({ width: 1280, height: 900 });
  await rail.getByRole('button', { name: 'Hosts', exact: true }).click();
  assert.equal(sshCalls, 0, 'No test for a System OpenSSH host');
  page.off('request', countSsh);
  // A typed password alone is a change worth asking about.
  await form.locator('[id$="-host-engine"]').selectOption('builtin');
  await form.getByRole('radio', { name: 'Password', exact: true }).check();
  await form.getByRole('button', { name: 'Save', exact: true }).click();
  await form.waitFor({ state: 'detached' });
  await hostAction(page, 'Edited host', 'Edit');
  await form.locator('[id$="-host-password"]').fill('synthetic-password');
  await cancel.click();
  await discardAsk
    .getByRole('button', { name: 'Discard changes', exact: true })
    .click();
  await form.waitFor({ state: 'detached' });
  // The saved host changes under an open editor. An unchanged form follows it,
  // a changed one says so and keeps what was typed.
  const changedNote = page.getByText('This host was changed elsewhere.');
  const pinBox = form.locator('[id$="-host-pinned"]');
  await hostAction(page, 'Edited host', 'Edit');
  await hostAction(page, 'Edited host', 'Pin');
  await until(() => pinBox.isChecked(), 'the form follows the saved host');
  assert.equal(await changedNote.count(), 0);
  await form.locator('[id$="-host-tags"]').fill('typed here');
  await hostAction(page, 'Edited host', 'Unpin');
  await changedNote.waitFor();
  assert.equal(
    await form.locator('[id$="-host-tags"]').inputValue(),
    'typed here',
  );
  await page.getByRole('button', { name: 'Load saved host' }).click();
  await discardAsk
    .getByRole('button', { name: 'Discard changes', exact: true })
    .click();
  await changedNote.waitFor({ state: 'detached' });
  assert(!(await pinBox.isChecked()));
  await closeTab(page, 'Edit Edited host');
  await form.waitFor({ state: 'detached' });
  await hostAction(page, 'Edited host', 'Pin');
  await until(
    async () => (await (await api('/api/hosts')).json())[0]?.pinned === true,
    'pin persisted',
  );
  await hostAction(page, 'Edited host', 'Unpin');
  await until(
    async () => (await (await api('/api/hosts')).json())[0]?.pinned === false,
    'unpin persisted',
  );
  await app.context.grantPermissions(['clipboard-read', 'clipboard-write'], {
    origin: app.base,
  });
  await actions(page, 'Edited host');
  assert.equal(
    await sidebar.getByRole('menu').count(),
    0,
    'The menu is outside the panel',
  );
  await page.keyboard.press('Escape');
  await hostAction(page, 'Edited host', 'Copy SSH command');
  assert(
    (await page.evaluate(() => navigator.clipboard.readText())).includes(
      "'smoke.example'",
    ),
  );
  await page.locator('#host-search').fill('missing');
  await sidebar.getByText('No matching hosts', { exact: true }).waitFor();
  await sidebar.getByRole('button', { name: 'Clear', exact: true }).click();
  // The tree is one stop for Tab, with arrows inside and Right into a row.
  const focused = () =>
    page.evaluate(
      () =>
        document.activeElement.getAttribute('aria-label') ??
        document.activeElement.querySelector('button').ariaLabel,
    );
  await sidebar.getByRole('row').first().focus();
  assert.equal(await focused(), 'Collapse folder Testing');
  await page.keyboard.press('ArrowDown');
  assert.equal(await focused(), 'Connect to Edited host');
  await page.keyboard.press('ArrowRight');
  await page.keyboard.press('ArrowRight');
  assert.equal(await focused(), 'Actions for Edited host');
  await page.keyboard.press('Escape');
  await page.keyboard.press('ContextMenu');
  await page.getByRole('menuitem', { name: 'Edit', exact: true }).waitFor();
  await page.keyboard.press('Escape');
  // A saved host connects with one click from the side panel. Only a Quick
  // Connect destination is reviewed first.
  const tickets = terminalTickets(page);
  const consent = page.getByRole('dialog', {
    name: 'Confirm connection',
    exact: true,
  });
  await sidebar
    .getByRole('button', { name: 'Connect to Edited host', exact: true })
    .click();
  await assertRefused(page, 'Edited host', tickets, 1);
  await rail
    .getByRole('button', { name: 'Quick Connect', exact: true })
    .click();
  await sidebar.locator('#quick-address').fill('quick.example');
  await sidebar.locator('#quick-username').fill('guest');
  await sidebar
    .getByRole('button', { name: 'Connect to Terminal', exact: true })
    .click();
  await consent.waitFor();
  await page.keyboard.press('Escape');
  await consent.waitFor({ state: 'hidden' });
  assert.equal(tickets(), 1, 'Quick Connect still waits for consent');
  assert.equal(await page.locator('.terminal-pane').count(), 0);
  // One field takes all of it, and the other fields show what it names.
  await sidebar.locator('#quick-address').fill('root@[2001:db8::1]:2222');
  assert.equal(await sidebar.locator('#quick-username').inputValue(), 'root');
  assert.equal(await sidebar.locator('#quick-port').inputValue(), '2222');
  await sidebar.locator('#quick-address').fill('quick.example');
  assert.equal(await sidebar.locator('#quick-username').inputValue(), 'guest');
  assert.equal(await sidebar.locator('#quick-port').inputValue(), '22');
  await rail.getByRole('button', { name: 'Hosts', exact: true }).click();
  await page.getByRole('tab', { name: 'Dashboard', exact: true }).click();
  // A denser workspace.
  await seedHosts(api, denseHosts);
  await page.reload();
  // Open folders are remembered on this device.
  await sidebar
    .getByRole('button', { name: 'Collapse folder Testing', exact: true })
    .waitFor();
  await sidebar
    .getByRole('button', { name: 'Expand folder Production', exact: true })
    .click();
  await sidebar
    .getByRole('button', { name: 'Expand folder Staging', exact: true })
    .click();
  await screenshot('desktop-populated-1280');
  await assertNoOverflow(page);
  await rail
    .getByRole('button', { name: 'Quick Connect', exact: true })
    .click();
  await sidebar.locator('#quick-address').fill('quick.example');
  await sidebar.locator('#quick-username').fill('guest');
  await screenshot('quick-connect');
  const savedBefore = (await (await api('/api/hosts')).json()).length;
  await sidebar.locator('#quick-port').fill('2200');
  await sidebar
    .getByRole('button', { name: 'Save as Host', exact: true })
    .click();
  assert.equal(
    await form.locator('[id$="-host-address"]').inputValue(),
    'quick.example',
  );
  assert.equal(
    await form.locator('[id$="-host-username"]').inputValue(),
    'guest',
  );
  assert.equal(await form.locator('[id$="-host-port"]').inputValue(), '2200');
  assert.equal(
    (await (await api('/api/hosts')).json()).length,
    savedBefore,
    'Save as Host must only prefill the form',
  );
  await form.getByRole('button', { name: 'Cancel', exact: true }).click();

  await page.setViewportSize({ width: 390, height: 844 });
  await assertNoOverflow(page);
  await screenshot('mobile-quick-connect');
  await page
    .getByRole('button', { name: 'Collapse sidebar', exact: true })
    .click();
  await page.getByRole('button', { name: 'Open sidebar', exact: true }).click();
  await sidebar.locator('#quick-address').waitFor();
  await page
    .getByRole('button', { name: 'Collapse sidebar', exact: true })
    .click();
  await page.setViewportSize({ width: 1280, height: 900 });
  await rail.getByRole('button', { name: 'Hosts', exact: true }).click();
  await hostAction(page, 'Edited host', 'Delete…');
  const deletion = page.getByRole('dialog', {
    name: 'Delete host?',
    exact: true,
  });
  await deletion.getByRole('button', { name: 'Cancel', exact: true }).click();
  assert(
    (await (await api('/api/hosts')).json()).some(
      (h) => h.name === 'Edited host',
    ),
  );
  await hostAction(page, 'Edited host', 'Edit');
  await hostAction(page, 'Edited host', 'Delete…');
  await deletion
    .getByRole('button', { name: 'Delete host', exact: true })
    .click();
  await page.getByText('This host was deleted.').waitFor();
  await closeTab(page, 'Edit Edited host');
  await until(
    async () =>
      !(await (await api('/api/hosts')).json()).some(
        (h) => h.name === 'Edited host',
      ),
    'profile deleted',
  );
  // A double click on the edge resets the width.
  const edge = page.getByRole('slider', { name: 'Resize sidebar' });
  await edge.press('ArrowRight');
  assert.equal(await edge.getAttribute('aria-valuenow'), '300');
  await edge.dblclick();
  assert.equal(await edge.getAttribute('aria-valuenow'), '290');

  // Connections: disconnecting keeps the tab, closing asks like the tab.
  await page.route('**/api/terminal-ticket', (route) =>
    route.fulfill({ json: { ticket: 'synthetic' } }),
  );
  await page.routeWebSocket(/\/api\/terminal\//, (socket) =>
    socket.onMessage((message) => {
      if (message === 'synthetic')
        socket.send(JSON.stringify({ type: 'state', state: 'open' }));
    }),
  );
  await page.reload();
  await sidebar
    .getByRole('button', { name: 'Connect to Home Server', exact: true })
    .click();
  await sidebar.getByRole('img', { name: 'Connected', exact: true }).waitFor();
  // Hosts without a session show no status.
  assert.equal(await sidebar.locator('.ui-dot:visible').count(), 1);
  await rail.getByRole('button', { name: 'Connections', exact: true }).click();
  const close = sidebar.getByRole('button', {
    name: 'Close connection Home Server',
    exact: true,
  });
  const question = page.getByRole('dialog', { name: 'Close this session?' });
  await close.click();
  await question.getByRole('button', { name: 'Keep open' }).click();
  await sidebar
    .getByRole('button', { name: 'Disconnect Home Server', exact: true })
    .click();
  await sidebar.getByText('Disconnected', { exact: true }).waitFor();
  assert.equal(await page.locator('.terminal-pane').count(), 1);
  await close.click();
  await until(
    async () => !(await page.locator('.terminal-pane').count()),
    'closed without a question',
  );

  // A list that was asked while a VPN disconnects, and answers later, must not
  // show it as connected again.
  const vpnRow = (stage) => ({
    profile: { id: 'vpn-1', revision: '1', spec: { name: 'Office' } },
    state: 'off',
    running: false,
    vpn: { id: 'vpn-1', name: 'Office', stage },
  });
  const tunnelRow = (state) => ({
    profile: { id: 'tunnel-1', revision: '7', spec: { name: 'Database' } },
    state,
    running: state === 'running',
  });
  const up = [vpnRow('connected'), tunnelRow('running')];
  let holdList = false,
    lateList,
    lateAction;
  await page.route('**/api/network', (route) => {
    const { action } = route.request().postDataJSON();
    if (action === 'disconnect' || action === 'stop') lateAction = route;
    else if (holdList) lateList ??= route;
    else return route.fulfill({ json: { rows: up } });
  });
  await page.reload();
  await rail.getByRole('button', { name: 'Connections', exact: true }).click();
  const vpnOff = sidebar.getByRole('button', {
    name: 'Disconnect VPN Office',
    exact: true,
  });
  const tunnelOff = sidebar.getByRole('button', {
    name: 'Stop tunnel Database',
    exact: true,
  });
  await tunnelOff.waitFor();
  for (const [button, request, after] of [
    [
      vpnOff,
      { action: 'disconnect', id: 'vpn-1' },
      [vpnRow('off'), tunnelRow('running')],
    ],
    [
      tunnelOff,
      { action: 'stop', id: 'tunnel-1', revision: '7' },
      [vpnRow('off'), tunnelRow('off')],
    ],
  ]) {
    holdList = false;
    lateList = lateAction = undefined;
    await button.click();
    await until(() => !!lateAction, `${request.action} sent`);
    assert.deepEqual(lateAction.request().postDataJSON(), request);
    holdList = true;
    await until(() => !!lateList, `list asked during ${request.action}`);
    await lateAction.fulfill({ json: { rows: after } });
    await button.waitFor({ state: 'detached' });
    const stale = page.waitForResponse('**/api/network');
    await lateList.fulfill({ json: { rows: up } });
    await (await stale).finished();
    await page.evaluate(() => new Promise((done) => setTimeout(done, 100)));
    assert.equal(await button.count(), 0, 'A stale list is dropped');
    // The next list is current again.
    up.splice(0, up.length, ...after);
  }
  await page.unroute('**/api/network');

  // Two open editors each save their own host.
  await page.reload();
  await seedHosts(api, [
    { name: 'Alpha one', address: 'alpha.example' },
    { name: 'Beta two', address: 'beta.example' },
  ]);
  await page.reload();
  const storedHost = async (name) =>
    (await (await api('/api/hosts')).json()).find((h) => h.name === name);
  const panel = (name) =>
    page.getByRole('tabpanel', { name: `Edit ${name}`, exact: true });
  const tagsOf = (name) => panel(name).locator('[id$="-host-tags"]');
  const saveIn = (name) =>
    panel(name).getByRole('button', { name: 'Save', exact: true }).click();
  const openBoth = async (alpha, beta) => {
    await hostAction(page, 'Alpha one', 'Edit');
    await tagsOf('Alpha one').fill(alpha);
    await hostAction(page, 'Beta two', 'Edit');
    await tagsOf('Beta two').fill(beta);
  };
  await openBoth('alpha saved', 'beta typed');
  await page.getByRole('tab', { name: 'Edit Alpha one', exact: true }).click();
  await saveIn('Alpha one');
  await panel('Alpha one').waitFor({ state: 'detached' });
  assert.deepEqual((await storedHost('Alpha one')).tags, ['alpha saved']);
  assert.deepEqual((await storedHost('Beta two')).tags, ['synthetic']);
  await page.getByRole('tab', { name: 'Edit Beta two', exact: true }).click();
  assert.equal(await tagsOf('Beta two').inputValue(), 'beta typed');
  await saveIn('Beta two');
  await panel('Beta two').waitFor({ state: 'detached' });
  assert.deepEqual((await storedHost('Beta two')).tags, ['beta typed']);
  assert.deepEqual((await storedHost('Alpha one')).tags, ['alpha saved']);

  // In a split, the close button of a pane asks about that editor only.
  await openBoth('alpha split', 'beta split');
  await page
    .getByRole('tab', { name: 'Edit Alpha one', exact: true })
    .click({ button: 'right' });
  await page.getByRole('menuitem', { name: 'Split right' }).click();
  await panel('Alpha one').waitFor();
  await panel('Beta two').waitFor();
  await page
    .getByRole('button', { name: 'Close Edit Beta two pane', exact: true })
    .click();
  await page
    .getByRole('dialog', { name: 'Discard changes to Beta two?' })
    .getByRole('button', { name: 'Discard changes', exact: true })
    .click();
  await panel('Beta two').waitFor({ state: 'detached' });
  assert.equal(await tagsOf('Alpha one').inputValue(), 'alpha split');

  // A double click on "Discard changes" does not answer the next question.
  await hostAction(page, 'Beta two', 'Edit');
  await tagsOf('Beta two').fill('beta kept');
  await closeOthers();
  const first = page.getByRole('dialog', {
    name: 'Discard changes to Alpha one?',
  });
  await until(
    () =>
      first
        .getByRole('button', { name: 'Cancel', exact: true })
        .evaluate((button) => button === document.activeElement),
    'the first question',
  );
  const box = await first
    .getByRole('button', { name: 'Discard changes', exact: true })
    .boundingBox();
  const point = [box.x + box.width / 2, box.y + box.height / 2];
  await page.mouse.click(...point);
  await page.waitForTimeout(120);
  await page.mouse.click(...point);
  const second = page.getByRole('dialog', {
    name: 'Discard changes to Beta two?',
  });
  // Long enough for the guard to let go, so a late answer would show.
  await page.waitForTimeout(900);
  assert.equal(await second.count(), 1, 'The second question is still open');
  await second.getByRole('button', { name: 'Cancel', exact: true }).click();
  assert.equal(await tagsOf('Beta two').inputValue(), 'beta kept');
  await closeTab(page, 'Edit Beta two');
  await second
    .getByRole('button', { name: 'Discard changes', exact: true })
    .click();
  await panel('Beta two').waitFor({ state: 'detached' });

  // A new host that was tested is saved, and its tab is that host's tab.
  await page.route('**/api/ssh', (route) =>
    route.fulfill({
      json: { elapsedMs: 1, method: 'password', reused: false },
    }),
  );
  await addHost.click();
  await address.fill('tested.example');
  await form.locator('[id$="-host-username"]').fill('tester');
  await form
    .getByRole('button', { name: 'Test connection', exact: true })
    .click();
  await panel('tested.example').waitFor();
  await hostAction(page, 'tested.example', 'Edit');
  assert.equal(
    await page
      .getByRole('tab', { name: 'Edit tested.example', exact: true })
      .count(),
    1,
  );
  await panel('tested.example')
    .getByText('Organize · name, folder, tags, pin')
    .click();
  await tagsOf('tested.example').fill('tested twice');
  await saveIn('tested.example');
  await panel('tested.example').waitFor({ state: 'detached' });
  const tested = (await (await api('/api/hosts')).json()).filter(
    (h) => h.address === 'tested.example',
  );
  assert.equal(tested.length, 1);
  assert.deepEqual(tested[0].tags, ['tested twice']);
  await page.unroute('**/api/ssh');

  // A save that answers after its form was discarded touches nothing else.
  let held;
  const hold = (route) => {
    if (['POST', 'PUT'].includes(route.request().method())) held = route;
    else return route.fallback();
  };
  await page.route('**/api/hosts', hold);
  await page.route('**/api/hosts/*', hold);
  // Quick Connect cannot seed a form during a save; the rail "+" can.
  await saveAsHost();
  await rail.getByRole('button', { name: 'Hosts', exact: true }).click();
  await address.fill('slow.example');
  await form.getByRole('button', { name: 'Save', exact: true }).click();
  await until(() => !!held, 'the save of a new host');
  await addHost.click();
  await discard.click();
  await until(
    async () => (await address.inputValue()) === '',
    'the form that replaced it',
  );
  await held.fallback();
  await page.getByText('Host added.').first().waitFor();
  await page.waitForTimeout(100);
  assert.equal(await editorTab.count(), 1, 'The new form stays');
  assert.equal(await address.inputValue(), '');
  await closeTab(page, 'Add host');
  held = undefined;
  await hostAction(page, 'Alpha one', 'Edit');
  await tagsOf('Alpha one').fill('discarded');
  await panel('Alpha one')
    .getByRole('button', { name: 'Save & Connect', exact: true })
    .click();
  await until(() => !!held, 'the save of Save & Connect');
  await closeTab(page, 'Edit Alpha one');
  await discard.click();
  await panel('Alpha one').waitFor({ state: 'detached' });
  await held.fallback();
  await page.getByText('Host updated.').first().waitFor();
  await page.waitForTimeout(100);
  assert.equal(await page.locator('.terminal-pane').count(), 0, 'No connect');
  await page.unroute('**/api/hosts', hold);
  await page.unroute('**/api/hosts/*', hold);

  // 10,000 hosts: few rows in the DOM, and typing filters without delay.
  const many = Array.from({ length: 10000 }, (_, i) => ({
    id: `many-${i}`,
    name: `host-${String(i).padStart(5, '0')}`,
    address: `10.0.${i >> 8}.${i & 255}`,
    port: 22,
    username: 'deploy',
    folder: `Rack ${i % 40}`,
    tags: ['synthetic'],
    pinned: false,
  }));
  await page.route('**/api/hosts', (route) => route.fulfill({ json: many }));
  await page.reload();
  await rail.getByRole('button', { name: 'Hosts', exact: true }).waitFor();
  await sidebar
    .getByText('10000 hosts', { exact: true })
    .waitFor({ timeout: 90000 });
  // The dashboard is measured by its own budget.
  await rail.getByRole('button', { name: 'Import', exact: true }).click();
  await sidebar
    .getByRole('button', { name: 'More host actions', exact: true })
    .click();
  await page.getByRole('menuitem', { name: 'Expand all folders' }).click();
  assert((await sidebar.locator('.ui-row').count()) <= 100);
  const time = await page.evaluate(async () => {
    const input = document.querySelector('#host-search');
    const times = [];
    for (const value of ['h', 'ho', 'host-0', 'host-00', 'host-001', '']) {
      const start = performance.now();
      input.value = value;
      input.dispatchEvent(new Event('input', { bubbles: true }));
      // The frame after the change is painted before this timer runs.
      await new Promise((done) =>
        requestAnimationFrame(() => setTimeout(done)),
      );
      times.push(performance.now() - start);
    }
    return times.sort((a, b) => a - b)[3];
  });
  console.log(`Filter key with 10,000 hosts: ${time.toFixed(0)} ms`);
  // Twice the budget of 80 ms, so a busy machine does not fail it.
  assert(time <= 160, `Filter key took ${time} ms`);
  assert((await sidebar.locator('.ui-row').count()) <= 100);
  app.assertClean();
  console.log(
    'Hosts browser passed: CRUD, pin, copy, tree and search, one-click connect, Quick Connect consent and Save as Host.',
  );
} finally {
  await app.close();
}
