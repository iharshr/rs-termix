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
  const button = (name) => view.getByRole('button', { name, exact: true });
  const status = (name) =>
    view.getByRole('status').filter({ hasText: name }).waitFor();
  await button('New profile').click();
  await view.getByLabel('Profile name').fill('Browser echo');
  await view.getByLabel('Connection type').selectOption('local');
  await view.getByLabel('Listening port').fill(String(listen));
  await view.getByLabel('Target hostname or IP').fill('127.0.0.1');
  await view.getByLabel('Target port').fill(String(target));
  await button('Save profile').click();
  await status('stopped');
  await button('Review connection').click();
  const review = await view
    .getByRole('region', { name: 'Connection review' })
    .locator('pre')
    .innerText();
  assert.ok(
    review.includes('127.0.0.1:' + listen) &&
      review.includes('127.0.0.1:' + target),
  );
  if (screens)
    await page.screenshot({ path: join(screens, 'web-network.png') });
  await button('Confirm and start').click();
  await status('running');
  await roundTrip();
  await button('Stop connection').click();
  await status('stopped');
  await button('New profile').click();
  await view.getByLabel('Profile name').fill('Office VPN');
  await view.getByLabel('Connection type').selectOption('openconnect');
  await view.getByLabel('VPN gateway').fill('https://vpn.example.invalid/team');
  await button('Save profile').click();
  await view
    .getByRole('heading', { name: 'Office VPN', exact: true })
    .waitFor();
  await view
    .getByText(/VPN activation is disabled.*--enable-vpn/)
    .first()
    .waitFor();
  for (const name of [
    'Review connection',
    'OS sign-in',
    'Connect',
    'Connect VPN',
  ]) {
    assert.equal(await button(name).count(), 0);
  }
  assert.deepEqual(errors, []);
  console.log(
    'Embedded browser forwarded loopback echo and saved an inactive VPN.',
  );
} finally {
  await browser.close();
}
