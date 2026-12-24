// Synthetic profiles only; this suite opens no SSH or VPN connections.
import { chromium } from 'playwright-core';
import { createServer } from 'vite';
import assert from 'node:assert/strict';
const server = await createServer({ server: { host: '127.0.0.1', port: 0 } });
await server.listen();
const browser = await chromium.launch({
  executablePath: process.env.CHROME_PATH || '/usr/bin/google-chrome',
  headless: true,
  args: ['--no-sandbox', '--disable-dev-shm-usage'],
});
try {
  const page = await browser.newPage();
  const errors = [];
  page.on('pageerror', (e) => errors.push(e.message));
  const host = {
    id: 'test',
    name: 'Fixture host',
    address: 'ssh.invalid',
    username: 'tester',
    port: 22,
    folder: '',
    tags: [],
    pinned: false,
  };
  let rows = [],
    calls = [],
    vpnAvailable = false,
    hosts = [host],
    failStart = false;
  let holdList = false,
    heldList;
  const listing = () => ({
    rows,
    vpnAvailable,
    tunnelsEnabled: true,
    vpnNote: 'Linux NetworkManager required.',
  });
  await page.route('**/api/**', async (route) => {
    if (new URL(route.request().url()).pathname === '/api/layouts')
      return route.fulfill({ json: { layouts: {} } });
    const path = new URL(route.request().url()).pathname,
      input = route.request().postDataJSON();
    let body;
    if (path === '/api/hosts') body = hosts;
    else if (path === '/api/runtime')
      body = {
        terminalEnabled: false,
        aiConfigured: false,
        version: 'test',
        uptimeSeconds: 0,
      };
    else if (path === '/api/network') {
      calls.push(input);
      if (input.action === 'save') {
        if (input.spec.kind === 'openconnect')
          assert.equal(input.spec.host, undefined);
        else
          assert.deepEqual(input.spec.host, {
            id: host.id,
            address: host.address,
            username: host.username,
            port: host.port,
          });
        const profile = {
          id: input.id || String(rows.length + 1),
          revision: crypto.randomUUID(),
          spec: { protocol: '', listenPort: 0, targetPort: 0, ...input.spec },
        };
        rows = rows
          .filter((r) => r.profile.id !== profile.id)
          .concat({
            profile,
            review:
              'Exact server review\n127.0.0.1 only; GatewayPorts warning <unsafe>',
            state: 'stopped',
            detail: '',
            canStart: input.spec.kind !== 'openconnect' || vpnAvailable,
            running: false,
          });
      }
      if (input.action === 'start') {
        const row = rows.find((r) => r.profile.id === input.id);
        assert.equal(input.revision, row.profile.revision);
        assert.equal(input.review, row.review);
        if (failStart)
          return route.fulfill({
            status: 409,
            json: { error: 'Profile changed. Review again.' },
          });
        row.state = 'starting';
        row.running = true;
      }
      if (input.action === 'stop') {
        const row = rows.find((r) => r.profile.id === input.id);
        row.state = 'stopped';
        row.running = false;
      }
      if (input.action === 'remove')
        rows = rows.filter((r) => r.profile.id !== input.id);
      body = listing();
    } else throw Error('Unexpected endpoint ' + path);
    if (path === '/api/network' && input.action === 'list' && holdList) {
      heldList = { route, body: structuredClone(body) };
      holdList = false;
      return;
    }
    await route.fulfill({ json: body });
  });
  await page.goto(server.resolvedUrls.local[0]);
  await page.getByRole('button', { name: 'Network', exact: true }).click();
  const view = page.locator('.network-view');
  for (const kind of ['local', 'remote', 'dynamic', 'openconnect']) {
    await view
      .getByRole('button', { name: 'New profile', exact: true })
      .click();
    await view.getByLabel('Profile name').fill(kind + ' fixture');
    await view.getByLabel('Connection type').selectOption(kind);
    if (kind === 'openconnect')
      await view.getByLabel('VPN gateway').fill('https://vpn.invalid/group');
    else if (kind !== 'dynamic')
      await view.getByLabel('Target hostname or IP').fill('target.invalid');
    await view
      .getByRole('button', { name: 'Save profile', exact: true })
      .click();
    await view
      .getByRole('heading', { name: kind + ' fixture', exact: true })
      .waitFor();
    await view
      .getByRole('button', { name: new RegExp('^' + kind + ' fixture') })
      .click();
    assert.equal(
      calls.filter((c) => c.action === 'start').length,
      kind === 'local' ? 0 : 1,
    );
    if (kind === 'openconnect') {
      assert.equal(
        await view
          .getByRole('button', { name: 'Review connection', exact: true })
          .isDisabled(),
        true,
      );
      continue;
    }
    if (kind !== 'local') continue;
    await view
      .getByRole('button', { name: 'Review connection', exact: true })
      .click();
    await view.getByRole('region', { name: 'Connection review' }).waitFor();
    assert.equal(await view.locator('pre').textContent(), rows[0].review);
    await view
      .getByRole('button', { name: 'Confirm and start', exact: true })
      .click();
    await view
      .getByRole('button', { name: 'Cancel connection', exact: true })
      .waitFor();
    assert.equal(
      await view
        .getByRole('button', { name: 'Edit profile', exact: true })
        .isDisabled(),
      true,
    );
    await view
      .getByRole('button', { name: 'Cancel connection', exact: true })
      .click();
    await view
      .getByRole('button', { name: 'Review connection', exact: true })
      .waitFor();
  }
  await view.getByRole('button', { name: /^remote fixture/ }).click();
  failStart = true;
  await view
    .getByRole('button', { name: 'Review connection', exact: true })
    .click();
  await view
    .getByRole('button', { name: 'Confirm and start', exact: true })
    .click();
  await view
    .getByRole('alert')
    .filter({ hasText: 'Profile changed' })
    .waitFor();
  assert.equal(await view.locator('pre').count(), 0);
  failStart = false;
  // Backend represents unused fields as empty strings and zeroes.
  await view.getByRole('button', { name: /^dynamic fixture/ }).click();
  await view.getByRole('button', { name: 'Edit profile', exact: true }).click();
  await view.getByLabel('Connection type').selectOption('openconnect');
  assert.equal(
    await view.getByLabel('VPN protocol').inputValue(),
    'anyconnect',
  );
  await view.getByRole('button', { name: 'Cancel', exact: true }).click();
  await view.getByRole('button', { name: /^openconnect fixture/ }).click();
  await view.getByRole('button', { name: 'Edit profile', exact: true }).click();
  await view.getByLabel('Connection type').selectOption('local');
  assert.equal(
    await view.getByLabel('Listening port (127.0.0.1)').inputValue(),
    '8080',
  );
  assert.equal(
    await view.getByLabel('Target port', { exact: true }).inputValue(),
    '80',
  );
  await view.getByRole('button', { name: 'Cancel', exact: true }).click();
  await view.getByRole('button', { name: /^remote fixture/ }).click();
  await view.getByRole('button', { name: 'Edit profile', exact: true }).click();
  holdList = true;
  await view
    .getByRole('button', { name: 'Refresh status', exact: true })
    .click();
  for (let attempt = 0; !heldList && attempt < 100; attempt++)
    await new Promise((resolve) => setTimeout(resolve, 10));
  assert.ok(heldList);
  await view.getByLabel('Profile name').fill('remote fixture updated');
  await view.getByRole('button', { name: 'Save profile', exact: true }).click();
  await view
    .getByRole('heading', { name: 'remote fixture updated', exact: true })
    .waitFor();
  await heldList.route.fulfill({ json: heldList.body });
  await page.waitForTimeout(100);
  assert.equal(
    await view
      .getByRole('heading', { name: 'remote fixture updated', exact: true })
      .count(),
    1,
    'stale list does not overwrite mutation',
  );
  await view.getByRole('button', { name: 'Edit profile', exact: true }).click();
  const originalRows = [...rows];
  rows = rows.filter((r) => r.profile.spec.kind !== 'remote');
  await view
    .getByRole('button', { name: 'Refresh status', exact: true })
    .click();
  await page.waitForTimeout(100);
  const savesBefore = calls.filter((c) => c.action === 'save').length;
  await view.getByRole('button', { name: 'Save profile', exact: true }).click();
  await view
    .getByRole('alert')
    .filter({ hasText: 'This profile was removed' })
    .waitFor();
  assert.equal(calls.filter((c) => c.action === 'save').length, savesBefore);
  rows = originalRows;
  await view.getByRole('button', { name: 'Cancel', exact: true }).click();
  await view
    .getByRole('button', { name: 'Refresh status', exact: true })
    .click();
  await view.getByRole('button', { name: /^remote fixture/ }).click();
  await view
    .getByRole('button', { name: 'Remove profile', exact: true })
    .click();
  assert.equal(rows.length, 4);
  await view
    .getByRole('button', { name: 'Confirm remove profile', exact: true })
    .click();
  await page.waitForFunction(
    () => document.querySelectorAll('.profile').length === 3,
  );
  vpnAvailable = true;
  const vpn = rows.find((r) => r.profile.spec.kind === 'openconnect');
  vpn.canStart = true;
  await view
    .getByRole('button', { name: 'Refresh status', exact: true })
    .click();
  await view.getByRole('button', { name: /^openconnect fixture/ }).click();
  await view
    .getByRole('button', { name: 'Review connection', exact: true })
    .click();
  await view
    .getByRole('button', { name: 'Confirm and start', exact: true })
    .click();
  await view
    .getByRole('button', { name: 'Cancel connection', exact: true })
    .waitFor();
  const activeCount = calls.length;
  await page.waitForTimeout(2300);
  assert.ok(calls.length > activeCount, 'active connections refresh');
  await page.getByRole('tab', { name: 'Dashboard', exact: true }).click();
  await page.waitForTimeout(100);
  const hiddenCount = calls.length;
  await page.waitForTimeout(2300);
  assert.equal(calls.length, hiddenCount, 'hidden network tab does not poll');
  vpn.state = 'failed';
  vpn.running = false;
  vpn.detail = 'Synthetic VPN failure';
  await page.getByRole('tab', { name: 'Network', exact: true }).click();
  await view
    .getByRole('status')
    .filter({ hasText: 'Synthetic VPN failure' })
    .waitFor();
  await page.setViewportSize({ width: 390, height: 844 });
  assert.equal(
    await page.evaluate(
      () => document.documentElement.scrollWidth <= innerWidth,
    ),
    true,
  );
  // VPN creation remains available without any saved SSH hosts.
  hosts = [];
  await page.reload();
  await page.getByRole('button', { name: 'Network', exact: true }).click();
  await view.getByRole('button', { name: 'New profile', exact: true }).click();
  await view.getByLabel('Connection type').selectOption('openconnect');
  assert.equal(await view.getByLabel('VPN gateway').count(), 1);
  assert.equal(await view.getByLabel('Saved SSH host').count(), 0);
  assert.deepEqual(errors, []);
  console.log(
    'Network UI: four kinds, exact review, explicit start, cancel, conflict, removal, mobile and hostless VPN passed.',
  );
} finally {
  await browser.close();
  await server.close();
}
