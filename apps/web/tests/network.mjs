// The Network page: its two lists and the tunnels. The VPNs are in vpn.mjs.
// Synthetic profiles only; this suite opens no SSH or VPN connections.
import assert from 'node:assert/strict';
import { assertNoOverflow, until } from './harness.mjs';
import { host, launchNetwork, tunnel, vpnRow } from './network-mock.mjs';

const app = await launchNetwork();
try {
  const { page, view, state, calls, row, toggle, button, dialog, menu, of } =
    app;
  await app.open();

  // Two lists, three ways to add, and nothing to refresh by hand.
  assert.deepEqual(await view.getByRole('heading').allInnerTexts(), [
    'Network',
    'VPN',
    'Tunnels',
  ]);
  await view.getByText('No tunnels yet.').waitFor();
  for (const name of ['Add VPN', 'Import .ovpn', 'Add tunnel'])
    await button(view, name).waitFor();
  assert.equal(await view.getByRole('button', { name: /refresh/i }).count(), 0);

  // The form names what is wrong and keeps what was typed.
  await button(view, 'Add tunnel').click();
  let form = dialog('Add tunnel');
  await button(form, 'Save').click();
  await form.getByText('Enter a name.').waitFor();
  await form.getByText(/Enter the host name or IP address/).waitFor();
  await form.getByLabel('Name', { exact: true }).fill('Database');
  await form.getByLabel('Listening port').fill('70000');
  await form.getByLabel('Target host').fill('db.internal');
  await form.getByLabel('Target port').fill('5432');
  await form.getByText('Use a port from 1 to 65535.').waitFor();
  assert.equal(of('save').length, 0);
  await form.getByLabel('Listening port').fill('15432');
  state.next.save = [
    { json: { error: 'A network profile already uses that name' } },
  ];
  await form.getByLabel('Target port').press('Enter');
  await form.getByText('Another profile already uses this name.').waitFor();
  assert.equal(await form.getByLabel('Target port').inputValue(), '5432');
  await form.getByLabel('Target port').press('Enter');
  await form.waitFor({ state: 'detached' });
  assert.deepEqual(of('save').at(-1).spec, {
    name: 'Database',
    kind: 'local',
    host: {
      id: host.id,
      address: host.address,
      username: host.username,
      port: host.port,
    },
    listenPort: 15432,
    target: 'db.internal',
    targetPort: 5432,
  });
  const database = row('Database').locator('.what');
  await database
    .getByText('127.0.0.1:15432 → db.internal:5432 through web-1')
    .waitFor();
  await database.getByText('Stopped', { exact: true }).waitFor();

  // The first start is reviewed once; the text is shown as it is.
  const review = state.rows[0].review;
  const needed = {
    status: 409,
    json: { error: 'Review it.', code: 'review-needed', review },
  };
  state.next.start = [needed, needed];
  await toggle('Database').click();
  const check = dialog('Review Database');
  assert.equal(await check.locator('pre').textContent(), review);
  await button(check, 'Cancel').click();
  await until(async () => (await check.count()) === 0, 'review closed');
  assert.equal(state.rows[0].running, false);
  await toggle('Database').click();
  await button(check, 'Start tunnel').click();
  await database.getByText('Connecting…').waitFor();
  assert.equal(of('start').at(-1).review, review);
  assert.equal(of('start').at(-2).review, undefined);

  // A click on a busy switch cancels.
  assert.equal(await toggle('Database').getAttribute('aria-busy'), 'true');
  await toggle('Database').click();
  await database.getByText('Stopped', { exact: true }).waitFor();
  assert.equal(of('stop').length, 1);

  // Now without a review. State and traffic come by themselves.
  await toggle('Database').click();
  await until(() => state.rows[0].running, 'started');
  assert.equal(await check.count(), 0);
  Object.assign(state.rows[0], {
    state: 'running',
    traffic: { connections: 1, total: 2, sent: 2048, received: 1048576 },
  });
  await database.getByText('Running · ↓ 1 MiB ↑ 2 KiB').waitFor();
  assert.equal(await toggle('Database').getAttribute('aria-checked'), 'true');
  assert.equal(
    await toggle('Database').getAttribute('aria-label'),
    'Disconnect Database',
  );
  const items = await menu('Database');
  assert.equal(
    await items
      .getByRole('menuitem', { name: 'Edit' })
      .getAttribute('aria-disabled'),
    'true',
  );
  await page.keyboard.press('Escape');

  // Nothing is asked while the page is not shown.
  await page.getByRole('tab', { name: 'Dashboard', exact: true }).click();
  await page.waitForTimeout(150);
  const quiet = calls.length;
  await page.waitForTimeout(2300);
  assert.equal(calls.length, quiet, 'hidden Network page does not poll');
  await page.getByRole('tab', { name: 'Network', exact: true }).click();
  await until(() => calls.length > quiet, 'opening the page refreshes');
  assert.equal(calls[quiet].action, 'refresh');
  await toggle('Database').click();
  await database.getByText('Stopped', { exact: true }).waitFor();

  // A failure is an alert on its row, and a late list does not undo a change.
  state.rows = [
    ...state.rows,
    tunnel('Proxy', {}, { kind: 'dynamic', listenPort: 1080 }),
    tunnel('Back', {}, { kind: 'remote', listenPort: 9000 }),
    tunnel('Broken', {
      state: 'failed',
      code: 'refused',
      detail: 'Synthetic refusal',
    }),
    tunnel('Moved', {
      canStart: false,
      detail:
        'SSH destination changed. Edit the profile and select a saved host.',
    }),
  ];
  await page.getByRole('tab', { name: 'Dashboard', exact: true }).click();
  await page.getByRole('tab', { name: 'Network', exact: true }).click();
  await row('Proxy')
    .getByText('127.0.0.1:1080 → SOCKS proxy through web-1')
    .waitFor();
  await row('Back')
    .getByText('web-1 port 9000 → db.internal:5432 from this device')
    .waitFor();
  await row('Broken')
    .getByRole('alert')
    .filter({ hasText: 'Failed · Synthetic refusal' })
    .waitFor();
  assert.equal(await toggle('Moved').getAttribute('aria-disabled'), 'true');
  state.next.start = [{ json: { error: 'This listener is already active.' } }];
  await button(row('Broken'), 'Retry').click();
  await row('Broken')
    .getByRole('alert')
    .filter({ hasText: 'already active' })
    .waitFor();

  let release;
  state.hold = {
    action: 'refresh',
    wait: new Promise((done) => (release = done)),
  };
  await page.getByRole('tab', { name: 'Dashboard', exact: true }).click();
  await page.getByRole('tab', { name: 'Network', exact: true }).click();
  await until(() => state.hold === null, 'held list');
  await menu('Proxy', 'Edit');
  form = dialog('Edit Proxy');
  assert.equal(await form.getByLabel('Target host').count(), 0);
  await form.getByLabel('Name', { exact: true }).fill('Renamed');
  await button(form, 'Save').click();
  await row('Renamed').waitFor();
  release();
  await page.waitForTimeout(150);
  assert.equal(await row('Renamed').count(), 1, 'a late list is ignored');
  assert.equal(await row('Proxy').count(), 0);

  // Removing asks once.
  await menu('Renamed', 'Remove…');
  const confirm = dialog('Remove Renamed?');
  await button(confirm, 'Cancel').click();
  assert.equal(of('remove').length, 0);
  await menu('Renamed', 'Remove…');
  await button(confirm, 'Remove').click();
  await row('Renamed').waitFor({ state: 'detached' });

  // Without a VPN there is no chip. Profiles of a newer version are counted.
  assert.equal(await page.locator('.vpn-chip').count(), 0);
  state.unreadable = 1;
  state.rows = [...state.rows, vpnRow('Office')];
  await page.reload();
  await page.locator('.vpn-chip').getByText('VPN off').waitFor();
  await page.locator('.vpn-chip').click();
  await view
    .getByText('1 profile needs a newer version of rs-termix.')
    .waitFor();
  state.unreadable = 3;
  await page.reload();
  await page.locator('.vpn-chip').click();
  await view
    .getByText('3 profiles need a newer version of rs-termix.')
    .waitFor();

  // The lists fit a phone and a narrow pane beside the assistant.
  await app.screenshot('desktop');
  await page.getByRole('button', { name: 'Open AI assistant' }).click();
  await app.screenshot('assistant');
  await page.getByRole('button', { name: 'Open AI assistant' }).click();
  await page.setViewportSize({ width: 390, height: 844 });
  // The connections drawer was open beside the page and now covers it.
  await page.getByRole('button', { name: 'Collapse sidebar' }).click();
  await assertNoOverflow(page);
  assert(
    await view.evaluate((node) => node.scrollWidth <= node.clientWidth),
    'The page does not scroll sideways',
  );
  await app.screenshot('phone');

  // A VPN can be added without any SSH host; a tunnel says what is missing.
  state.hosts = [];
  await page.setViewportSize({ width: 1280, height: 850 });
  await page.reload();
  await page.locator('.vpn-chip').click();
  await button(view, 'Add tunnel').click();
  await button(dialog('Add tunnel'), 'Save').click();
  await dialog('Add tunnel').getByText('Save an SSH host first.').waitFor();
  app.assertClean();
  console.log(
    'Network page passed: lists, tunnel form, review once, switch, traffic, hidden page, late replies, removal, unreadable profiles, phone.',
  );
} finally {
  await app.close();
}
