// Run only from scripts/test-network.py with ephemeral SSH keys and a loopback echo server.
import { chromium } from 'playwright-core';
import { readFileSync } from 'node:fs';
import { join } from 'node:path';
import { createConnection } from 'node:net';
import assert from 'node:assert/strict';

const { url, listen, target, screens } = JSON.parse(readFileSync(0, 'utf8'));
const { origin, hostname } = new URL(url);
assert.equal(hostname, '127.0.0.1');

async function roundTrip() {
  await new Promise((resolve, reject) => {
    const client = createConnection({ host: '127.0.0.1', port: listen });
    const marker = 'browser-forward-ok';
    let data = '';
    client.setTimeout(4000, () =>
      client.destroy(new Error('Timed out waiting for echo')),
    );
    client.once('connect', () => client.write(marker));
    client.on('data', (chunk) => {
      data += chunk;
    });
    client.once('error', reject);
    client.once('end', () =>
      data === marker ? resolve() : reject(new Error('Unexpected echo')),
    );
  });
}

const browser = await chromium.launch({
  executablePath: process.env.CHROME_PATH || '/usr/bin/google-chrome',
  headless: true,
  args: ['--disable-dev-shm-usage', '--no-sandbox'],
});
try {
  const page = await browser.newPage({
    viewport: { width: 1280, height: 800 },
  });
  page.setDefaultTimeout(12000);
  await page.route('**/*', (route) =>
    new URL(route.request().url()).origin === origin
      ? route.continue()
      : route.abort(),
  );
  const errors = [];
  page.on('pageerror', (e) => errors.push(e.name));
  await page.goto(url);
  await page.getByRole('button', { name: 'Network', exact: true }).click();
  const view = page.locator('.network-view');
  const button = (scope, name) =>
    scope.getByRole('button', { name, exact: true });
  const dialog = (name) => page.getByRole('dialog', { name, exact: true });
  const row = (name) => view.getByRole('listitem', { name, exact: true });
  const toggle = (name) => row(name).getByRole('switch');
  // The visible state line; the switch repeats it for screen readers.
  const shows = (item, text) =>
    item.getByRole('paragraph').filter({ hasText: text }).waitFor();

  await button(view, 'Add tunnel').click();
  let form = dialog('Add tunnel');
  await form.getByLabel('Name', { exact: true }).fill('Browser echo');
  await form.getByLabel('Type').selectOption('local');
  await form.getByLabel('Listening port').fill(String(listen));
  await form.getByLabel('Target host').fill('127.0.0.1');
  await form.getByLabel('Target port').fill(String(target));
  await button(form, 'Save').click();
  await form.waitFor({ state: 'detached' });
  const echo = row('Browser echo');
  await shows(echo, /^Stopped$/);

  // The row names both ends of the forward.
  await echo
    .getByText(`127.0.0.1:${listen} → 127.0.0.1:${target} through`)
    .waitFor();

  // Saving on this device counts as the review, so one click starts it.
  await toggle('Browser echo').click();
  await shows(echo, /^Running( · |$)/);
  assert.equal(await page.getByRole('dialog').count(), 0);
  assert.equal(
    await toggle('Browser echo').getAttribute('aria-checked'),
    'true',
  );
  if (screens)
    await page.screenshot({ path: join(screens, 'web-network.png') });
  await roundTrip();
  await toggle('Browser echo').click();
  await shows(echo, /^Stopped$/);
  assert.equal(
    await toggle('Browser echo').getAttribute('aria-checked'),
    'false',
  );

  // This server runs without --enable-vpn: a VPN is saved but stays inactive.
  await button(view, 'Add VPN').click();
  form = dialog('Add VPN');
  await form.getByLabel('Server').fill('https://vpn.example.invalid/team');
  await form.getByLabel('Type').selectOption('anyconnect');
  await form.getByText('Advanced', { exact: true }).click();
  await form.getByLabel(/^Name/).fill('Office VPN');
  assert.equal(
    await button(form, 'Save & Connect').getAttribute('aria-disabled'),
    'true',
  );
  await button(form, 'Save').click();
  await form.waitFor({ state: 'detached' });
  await view
    .getByRole('heading', { name: 'Office VPN', exact: true })
    .waitFor();
  await view
    .getByText('VPN is off for this server. Start it with serve --enable-vpn.')
    .first()
    .waitFor();
  await shows(row('Office VPN'), /^Not connected$/);
  const vpn = toggle('Office VPN');
  assert.equal(await vpn.getAttribute('aria-disabled'), 'true');
  assert.equal(await vpn.getAttribute('aria-checked'), 'false');
  for (const name of ['Connect', 'Desktop sign-in']) {
    assert.equal(await button(view, name).count(), 0);
  }
  await button(view, 'More for Office VPN').click();
  await page.getByRole('menuitem', { name: 'Edit' }).waitFor();
  assert.equal(
    await page.getByRole('menuitem', { name: 'Desktop sign-in' }).count(),
    0,
  );
  await page.keyboard.press('Escape');
  assert.deepEqual(errors, []);
  console.log(
    'Embedded browser forwarded loopback echo and saved an inactive VPN.',
  );
} finally {
  await browser.close();
}
