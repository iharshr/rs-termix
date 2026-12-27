// Invoked only by scripts/test-loopback.py --browser with ephemeral fixture data.
import { chromium } from 'playwright-core';
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { join } from 'node:path';

const { url, folder, screens } = JSON.parse(readFileSync(0, 'utf8'));
const origin = new URL(url).origin;
assert.equal(new URL(url).hostname, '127.0.0.1');
const browser = await chromium.launch({
  executablePath: process.env.CHROME_PATH || '/usr/bin/google-chrome',
  headless: true,
  args: ['--disable-dev-shm-usage', '--no-sandbox'],
});
try {
  const page = await browser.newPage({
    viewport: { width: 1280, height: 800 },
  });
  page.setDefaultTimeout(8000);
  const errors = [];
  const launches = [];
  let authenticated = 0;
  page.on('pageerror', (e) => errors.push(e.name));
  await page.route('**/*', (route) =>
    new URL(route.request().url()).origin === origin
      ? route.continue()
      : route.abort(),
  );
  page.on('request', (request) => {
    if (request.url() === origin + '/api/terminal-ticket')
      launches.push(request.postDataJSON());
  });
  page.on('websocket', (socket) =>
    socket.on('framereceived', (frame) => {
      if (frame.payload.toString().includes('fixture-ready')) authenticated++;
    }),
  );
  async function waitForSSH(count) {
    for (let i = 0; i < 150 && authenticated < count; i++)
      await new Promise((resolve) => setTimeout(resolve, 50));
    assert.equal(authenticated, count);
  }
  const button = (name) => page.getByRole('button', { name, exact: true });
  await page.goto(url);
  await button('Actions for Authenticated loopback fixture').click();
  await page.getByRole('menuitem', { name: 'Scripts', exact: true }).click();
  await button('New script').click();
  await page.getByLabel('Name', { exact: true }).fill('Project status');
  await page.locator('datalist option').first().waitFor({ state: 'attached' });
  assert.equal(
    await page.locator('datalist option').first().getAttribute('value'),
    folder,
  );
  await page.getByLabel('Working directory', { exact: true }).fill(folder);
  await page
    .getByLabel('Shell script', { exact: true })
    .fill('printf "%s\\n" "$RS_label"\npwd');
  await button('Save script').click();
  await page.getByRole('button', { name: /Project status/ }).click();
  await page.getByLabel('label', { exact: true }).fill('Today’s report');
  await button('Preview script').click();
  await button('Run script').waitFor();
  const preview = page
    .getByRole('region', { name: 'Script preview' })
    .locator('pre');
  assert.ok((await preview.innerText()).includes("RS_label='Today’s report'"));
  if (screens)
    await page.screenshot({ path: join(screens, 'web-scripts.png') });
  assert.equal(launches.length, 0);
  await button('Run script').click();
  await waitForSSH(1);
  assert.equal(launches.length, 1);
  assert.deepEqual(launches[0].script.values, ['Today’s report']);
  await button('Disconnect').click();
  await button('Reconnect').click();
  await waitForSSH(2);
  assert.equal(launches.length, 2);
  assert.equal(launches[1].script, undefined);
  await page.getByRole('tab', { name: /Scripts · Authenticated/ }).click();
  await page.getByRole('button', { name: /System uptime/ }).click();
  // An input-free script opens directly to its review. Nothing runs on selection.
  await button('Run script').waitFor();
  assert.equal(await preview.innerText(), 'uptime');
  await button('Cancel preview').click();
  assert.equal(launches.length, 2);
  assert.deepEqual(errors, []);
} finally {
  await browser.close();
}
