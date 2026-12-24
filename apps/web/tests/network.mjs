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
    vpnPasswordAvailable = false,
    vpnOsLogin = true,
    keyringLabel = 'OS keyring',
    vpnNote = 'Linux NetworkManager required.',
    hosts = [host],
    failStart = false;
  let holdList = false,
    heldList;
  const listing = () => ({
    rows,
    vpnAvailable,
    vpnPasswordAvailable,
    vpnOsLogin,
    keyringLabel,
    keyringAvailable: vpnPasswordAvailable,
    tunnelsEnabled: true,
    vpnNote,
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
      if (input.action === 'save' || input.action === 'connectVpn') {
        assert.equal(input.spec.password, undefined);
        if (input.action === 'save') assert.equal(input.password, undefined);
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
          id: input.id || crypto.randomUUID(),
          revision: crypto.randomUUID(),
          spec: {
            protocol: '',
            listenPort: 0,
            targetPort: 0,
            ...input.spec,
            name: input.spec.name || input.spec.gateway,
          },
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
        if (input.action === 'connectVpn') {
          assert.equal(input.password, 'fixture-password');
          Object.assign(rows.at(-1), {
            running: true,
            rememberPassword: input.remember,
            state: 'verify',
            certificate: {
              token: 'one-use',
              server: 'gateway.invalid',
              port: 443,
              changed: false,
              reason: 'The certificate does not match the server name.',
              fingerprint: 'pin-sha256:' + 'A'.repeat(43) + '=',
            },
          });
        }
      }
      if (input.action === 'trust') {
        const row = rows.find((r) => r.profile.id === input.id);
        assert.equal(input.challenge, row.certificate.token);
        assert.equal(input.revision, row.profile.revision);
        delete row.certificate;
        row.savedPassword = row.rememberPassword;
        row.savedPins = input.remember ? 1 : 0;
        row.state = 'running';
      }
      if (['connectSavedVpn', 'forgetVpn'].includes(input.action)) {
        const row = rows.find((r) => r.profile.id === input.id);
        assert.deepEqual(input, {
          action: input.action,
          id: row.profile.id,
          revision: row.profile.revision,
        });
        assert.ok(row.savedPassword && row.savedPins === 1 && !row.running);
        if (input.action === 'connectSavedVpn') {
          row.running = true;
          row.state = 'running';
        } else {
          row.savedPassword = false;
          row.savedPins = 0;
        }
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
        delete row.certificate;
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
  vpnPasswordAvailable = true;
  await page.reload();
  await page.getByRole('button', { name: 'Network', exact: true }).click();
  await view.getByRole('button', { name: 'New profile', exact: true }).click();
  await view.getByLabel('Connection type').selectOption('openconnect');
  assert.equal(await view.getByLabel('VPN gateway').count(), 1);
  assert.equal(await view.getByLabel('Saved SSH host').count(), 0);
  const button = (name) => view.getByRole('button', { name, exact: true });
  await button('VPN').click();
  assert.equal(await view.getByLabel('VPN protocol').inputValue(), 'gp');
  const password = view.getByLabel('VPN password');
  assert.equal(await password.getAttribute('type'), 'password');
  await view.getByLabel('VPN gateway').fill('portal.invalid');
  await view.getByLabel('Username', { exact: true }).fill('fixture');
  await password.fill('throw-away');
  await button('Save profile').click();
  await button('Connect VPN').waitFor();
  assert.equal(await password.inputValue(), '');
  assert.equal(calls.filter((c) => c.action === 'connectVpn').length, 0);
  await password.fill('fixture-password');
  await button('Connect VPN').click();
  const certificate = view.getByRole('region', {
    name: 'Verify VPN certificate',
  });
  await certificate.waitFor();
  assert.match(await certificate.innerText(), /gateway.invalid/);
  assert.match(await certificate.innerText(), /does not match/);
  await button('Cancel connection').click();
  await button('Connect VPN').waitFor();
  assert.equal(calls.filter((c) => c.action === 'trust').length, 0);
  await button('VPN').click();
  await view.getByLabel('VPN gateway').fill('other.invalid');
  await view.getByLabel('Username', { exact: true }).fill('fixture');
  await password.fill('fixture-password');
  await button('Save & connect').click();
  await certificate.waitFor();
  assert.equal(
    await page.evaluate(
      () => document.documentElement.scrollWidth <= innerWidth,
    ),
    true,
  );
  assert.equal(await view.getByText('fixture-password').count(), 0);
  await button('Trust once').click();
  await button('Disconnect').click();
  await button('Connect VPN').waitFor();
  assert.equal(await password.inputValue(), '');
  assert.equal(
    calls
      .filter((c) => JSON.stringify(c).includes('fixture-password'))
      .every((c) => c.action === 'connectVpn'),
    true,
  );
  await password.fill('unsent');
  await page.getByRole('tab', { name: 'Dashboard', exact: true }).click();
  await page.getByRole('tab', { name: 'Network', exact: true }).click();
  assert.equal(await password.inputValue(), '');
  await button('OS sign-in').click();
  await button('Cancel review').click();
  const remember = view.getByRole('checkbox', { name: /Remember password/ });
  assert.equal(await remember.isChecked(), false);
  await remember.check();
  await password.fill('fixture-password');
  await button('Connect VPN').click();
  await button('Trust & remember').click();
  await button('Disconnect').click();
  await button('Connect').waitFor();
  assert.equal(await password.count(), 0);
  await button('Connect').click();
  await button('Disconnect').click();
  await button('Forget login').click();
  await button('Confirm forget login').click();
  await button('Connect VPN').waitFor();
  assert.equal(await password.inputValue(), '');
  assert.equal(await remember.isChecked(), false);
  assert.equal(calls.filter((c) => c.action === 'connectSavedVpn').length, 1);
  // The runtime platform controls sign-in and storage, regardless of browser OS.
  for (const [label, note] of [
    [
      'Windows Credential Manager',
      'Windows VPN requires administrator permission.',
    ],
    ['macOS Keychain', 'macOS VPN requires administrator permission.'],
  ]) {
    vpnOsLogin = false;
    keyringLabel = label;
    vpnNote = note;
    await button('Refresh status').click();
    await view.getByText(note, { exact: true }).waitFor();
    assert.equal(await button('OS sign-in').count(), 0);
    assert.ok((await view.innerText()).includes(note));
    assert.ok(
      (
        await view
          .getByText('Remember password in ' + label, { exact: false })
          .innerText()
      ).includes(label),
    );
    await remember.check();
    await password.fill('fixture-password');
    await button('Connect VPN').click();
    await button('Trust & remember').click();
    await button('Disconnect').click();
    assert.ok((await view.innerText()).includes('Password in ' + label));
    await button('Connect').click();
    await button('Disconnect').click();
    await button('Forget login').click();
    await button('Confirm forget login').click();
    await button('Connect VPN').waitFor();
    assert.equal(await password.inputValue(), '');
    assert.equal(await remember.isChecked(), false);
    assert.equal(await button('OS sign-in').count(), 0);
    vpnAvailable = false;
    vpnPasswordAvailable = false;
    await button('Refresh status').click();
    assert.ok((await view.innerText()).includes(note));
    assert.equal(await button('OS sign-in').count(), 0);
    vpnAvailable = true;
    vpnPasswordAvailable = true;
  }
  assert.deepEqual(errors, []);
  console.log(
    'Network UI passed for forwarding, OS sign-in, GlobalProtect, certificate decisions, disconnect and mobile.',
  );
} finally {
  await browser.close();
  await server.close();
}
