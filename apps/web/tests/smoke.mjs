// Run after `npm run build && cargo build --manifest-path ../../Cargo.toml`.
// CHROME_PATH=/usr/bin/google-chrome npm run test:smoke
import { chromium } from 'playwright-core';
import { spawn } from 'node:child_process';
import { mkdtemp, rm, mkdir } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import { join, resolve } from 'node:path';
import assert from 'node:assert/strict';
const scratch = await mkdtemp(join(tmpdir(), 'rs-termix-smoke-'));
const output = process.env.RS_TERMIX_SCREENSHOTS || scratch;
await mkdir(output, { recursive: true });
const server = spawn(
  process.env.RS_TERMIX_BINARY || resolve('../../target/debug/rs-termix'),
  ['--db', join(scratch, 'test.db'), 'serve', '--port', '0'],
  {
    env: { ...process.env, RS_TERMIX_AI_API_KEY: '' },
    stdio: ['ignore', 'pipe', 'pipe'],
  },
);
let browser;
try {
  const url = await new Promise((resolve, reject) => {
    let logs = '';
    const timer = setTimeout(
      () => reject(new Error('Server did not start')),
      10000,
    );
    server.stderr.on('data', (chunk) => {
      logs += chunk;
      const match = logs.match(/http:\/\/127\.0\.0\.1:\d+(?:#token=[^\s]+)?/);
      if (match) {
        clearTimeout(timer);
        resolve(match[0]);
      }
    });
    server.on('exit', () => reject(new Error('Server exited before startup')));
  });
  assert(
    new URL(url).hash.startsWith('#token='),
    'Server must issue a token on startup',
  );
  const base = new URL(url).origin;
  browser = await chromium.launch({
    executablePath: process.env.CHROME_PATH || '/usr/bin/google-chrome',
    headless: true,
    args: ['--no-sandbox', '--disable-dev-shm-usage'],
  });
  const context = await browser.newContext({
    viewport: { width: 1440, height: 1000 },
  });
  const external = [];
  await context.route('**/*', (route) => {
    if (!route.request().url().startsWith(base)) {
      external.push(route.request().url());
      return route.abort();
    }
    return route.continue();
  });
  const page = await context.newPage();
  const errors = [];
  page.on('pageerror', (e) => errors.push(e.message));
  const unauthenticated = await context.request.get(base + '/api/hosts');
  assert(
    [401, 403].includes(unauthenticated.status()),
    'Host catalog requires a token',
  );
  await page.goto(url);
  await page
    .getByRole('heading', { name: 'Your next connection starts here' })
    .waitFor();
  assert.equal(new URL(page.url()).hash, '');
  await page.screenshot({
    path: join(output, 'desktop-empty.png'),
    fullPage: true,
  });
  await page.setViewportSize({ width: 390, height: 844 });
  await page.screenshot({
    path: join(output, 'mobile-empty.png'),
    fullPage: true,
  });
  const noOverflow = () =>
    page.evaluate(() => document.documentElement.scrollWidth <= innerWidth);
  assert(await noOverflow());
  await page.getByRole('button', { name: '+ New host', exact: true }).click();
  await page.getByLabel('Profile name').fill('Smoke host');
  await page.getByLabel('Address', { exact: true }).fill('smoke.example');
  await page.getByLabel('Username', { exact: true }).fill('tester');
  await page.getByLabel('Folder optional').fill('Testing');
  await page.getByRole('button', { name: 'Create host ↗' }).click();
  await page
    .getByRole('heading', { name: 'Smoke host', exact: true })
    .waitFor();
  await page.getByRole('button', { name: 'Edit', exact: true }).click();
  await page.getByLabel('Profile name').fill('Edited host');
  await page.getByRole('button', { name: 'Save changes ↗' }).click();
  await page
    .getByRole('heading', { name: 'Edited host', exact: true })
    .waitFor();
  assert(
    (await page.locator('#ssh-command').inputValue()).includes(
      "'smoke.example'",
    ),
  );
  await page.getByRole('button', { name: 'Close host details' }).click();
  await page.screenshot({
    path: join(output, 'mobile-populated.png'),
    fullPage: true,
  });
  assert(await noOverflow());
  await page.setViewportSize({ width: 1440, height: 1000 });
  await page.screenshot({
    path: join(output, 'desktop-populated.png'),
    fullPage: true,
  });
  await page
    .getByLabel('Search hosts, addresses, folders or tags')
    .fill('missing');
  await page
    .getByRole('heading', { name: 'No matching connections' })
    .waitFor();
  await page.getByRole('button', { name: 'Clear search' }).click();
  await page.getByRole('button', { name: '↓ Import', exact: true }).click();
  const file = page.getByLabel('Choose Termix JSON export');
  await file.setInputFiles({
    name: 'bad.json',
    mimeType: 'application/json',
    buffer: Buffer.from('invalid'),
  });
  await page.getByRole('alert').waitFor();
  await file.setInputFiles({
    name: 'hosts.json',
    mimeType: 'application/json',
    buffer: Buffer.from(
      JSON.stringify([
        {
          name: 'Imported host',
          ip: 'import.example',
          port: 22,
          username: 'deploy',
          password: 'SYNTHETIC_SECRET',
        },
      ]),
    ),
  });
  await page.getByText('1 profile ready', { exact: true }).waitFor();
  assert(
    !(await page.locator('body').innerText()).includes('SYNTHETIC_SECRET'),
  );
  await page.getByRole('button', { name: 'Import 1 profile ↗' }).click();
  await page.getByRole('button').filter({ hasText: 'Imported host' }).waitFor();
  await page.getByRole('button', { name: 'Ask assistant' }).click();
  await page
    .getByLabel('Your question for the assistant')
    .fill('Explain SSH aliases');
  await page.getByRole('button', { name: 'Send prompt ↗' }).click();
  await page.locator('.ai-panel .error').waitFor();
  await page.getByRole('button', { name: 'Close assistant' }).click();
  await page.getByRole('button').filter({ hasText: 'Edited host' }).click();
  page.once('dialog', (d) => d.accept());
  await page.getByRole('button', { name: 'Connect ↗', exact: true }).click();
  await page.locator('.terminal-workspace .error').waitFor();
  assert(
    (await page.locator('.terminal-workspace .error').innerText()).includes(
      '--enable-terminal',
    ),
  );
  await page
    .getByRole('button')
    .filter({ hasText: 'Edited host' })
    .first()
    .click();
  page.once('dialog', (d) => d.accept());
  const deleted = page.waitForResponse(
    (r) => r.request().method() === 'DELETE',
  );
  await page.getByRole('button', { name: 'Delete', exact: true }).click();
  const deletedResponse = await deleted;
  assert.equal(deletedResponse.status(), 204, await deletedResponse.text());
  await page
    .getByRole('status')
    .filter({ hasText: 'Profile deleted' })
    .waitFor();
  assert.deepEqual(external, []);
  assert.deepEqual(errors, []);
  console.log(
    'Browser smoke passed: CRUD, import preview/apply, search, AI/terminal errors, mobile, token removal, no external requests.',
  );
} finally {
  await browser?.close();
  server.kill('SIGTERM');
  await rm(scratch, { recursive: true, force: true });
}
