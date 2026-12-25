// Synthetic catalog and mocked tickets: no SSH connection is made.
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
  const host = {
    id: 'test',
    name: 'Scripts test',
    address: 'scripts.invalid',
    username: 'tester',
    port: 22,
    folder: '',
    tags: [],
    pinned: false,
  };
  let scripts = [],
    tickets = [],
    enabled = true;
  const errors = [];
  page.on('pageerror', (e) => errors.push(e.message));
  await page.route('**/api/**', async (route) => {
    if (new URL(route.request().url()).pathname === '/api/layouts')
      return route.fulfill({ json: { layouts: {} } });
    const path = new URL(route.request().url()).pathname;
    const input = route.request().postDataJSON();
    let body;
    if (path === '/api/hosts') body = [host];
    else if (path === '/api/runtime')
      body = {
        terminalEnabled: enabled,
        aiConfigured: false,
        version: 'test',
        uptimeSeconds: 0,
      };
    else if (path === '/api/bookmarks') {
      assert.deepEqual(input, {
        host_id: host.id,
        address: host.address,
        username: host.username,
        port: 22,
        action: 'list',
      });
      body = { paths: ['/srv/project'] };
    } else if (path === '/api/scripts') {
      assert.equal(input.hostId, host.id);
      assert.deepEqual(input.expected, {
        address: host.address,
        username: host.username,
        port: 22,
      });
      if (input.action === 'save')
        scripts = [
          {
            id: 'script',
            revision: crypto.randomUUID(),
            name: input.name,
            command: input.command,
            directory: input.directory,
            parameters: input.command.includes('RS_name') ? ['name'] : [],
          },
        ];
      if (input.action === 'remove') scripts = [];
      body =
        input.action === 'preview'
          ? {
              preview: `RS_name='${input.values[0]}'\ncd '/srv/project'\necho "$RS_name"`,
            }
          : { scripts };
    } else if (path === '/api/terminal-ticket') {
      tickets.push(input);
      return route.fulfill({
        status: 403,
        json: { error: 'Synthetic ticket failure' },
      });
    } else if (path === '/api/status') {
      body = { generation: 0, prompts: [], vpn: null };
    } else if (path === '/api/network') {
      // The top bar asks once whether there is a VPN.
      body = { rows: [] };
    } else throw new Error(`Unexpected endpoint ${path}`);
    await route.fulfill({ json: body });
  });
  async function open() {
    await page.goto(server.resolvedUrls.local[0]);
    await page
      .locator('.host-card')
      .first()
      .getByRole('button', { expanded: false })
      .first()
      .click();
    await page
      .getByRole('button', { name: 'Scripts for Scripts test', exact: true })
      .click();
  }
  await open();
  await page.getByRole('button', { name: 'New script', exact: true }).click();
  await page.getByLabel('Name', { exact: true }).fill('Deploy status');
  assert.equal(
    await page.locator('datalist option').first().getAttribute('value'),
    '/srv/project',
  );
  await page
    .getByLabel('Working directory', { exact: true })
    .fill('/srv/project');
  await page
    .getByLabel('Shell script', { exact: true })
    .fill('echo "$RS_name"');
  await page.getByRole('button', { name: 'Save script', exact: true }).click();
  await page.getByRole('button', { name: /Deploy status/ }).click();
  await page.getByLabel('name', { exact: true }).fill('hello world');
  await page
    .getByRole('button', { name: 'Preview script', exact: true })
    .click();
  await page.getByRole('region', { name: 'Script preview' }).waitFor();
  assert.equal(tickets.length, 0);
  await page
    .getByRole('button', { name: 'Cancel preview', exact: true })
    .click();
  assert.equal(tickets.length, 0);
  await page
    .getByRole('button', { name: 'Preview script', exact: true })
    .click();
  await page.getByRole('button', { name: 'Run script', exact: true }).click();
  await page.getByText('Synthetic ticket failure', { exact: true }).waitFor();
  assert.equal(tickets.length, 1);
  assert.equal(tickets[0].script.values[0], 'hello world');
  assert.ok(tickets[0].script.preview.includes("RS_name='hello world'"));
  await page.getByRole('button', { name: 'Reconnect', exact: true }).click();
  await page.waitForFunction(() =>
    document.body.textContent.includes('Synthetic ticket failure'),
  );
  await page.getByText('Synthetic ticket failure', { exact: true }).waitFor();
  assert.equal(tickets.length, 2);
  assert.equal(
    tickets[1].script,
    undefined,
    'Reconnect must not replay scripts',
  );
  enabled = false;
  await open();
  await page.getByRole('button', { name: /Deploy status/ }).click();
  assert.equal(
    await page
      .getByRole('button', { name: 'Preview script', exact: true })
      .isDisabled(),
    true,
  );
  await page.getByRole('button', { name: 'Edit script', exact: true }).click();
  await page.getByLabel('Name', { exact: true }).fill('Updated script');
  await page.getByRole('button', { name: 'Save script', exact: true }).click();
  await page.getByRole('button', { name: /Updated script/ }).click();
  await page.setViewportSize({ width: 390, height: 844 });
  await page
    .getByRole('button', { name: 'Close sidebar', exact: true })
    .click();
  assert.ok(
    await page.evaluate(
      () => document.documentElement.scrollWidth <= innerWidth,
    ),
  );
  await page
    .getByRole('button', { name: 'Remove script', exact: true })
    .click();
  await page
    .getByRole('button', { name: 'Cancel removal', exact: true })
    .click();
  assert.equal(scripts.length, 1);
  await page
    .getByRole('button', { name: 'Remove script', exact: true })
    .click();
  await page
    .getByRole('button', { name: 'Confirm remove script', exact: true })
    .click();
  await page
    .getByText('Your commands, ready to run', { exact: true })
    .waitFor();
  assert.deepEqual(errors, []);
  console.log('Scripts browser checks passed');
} finally {
  await browser.close();
  await server.close();
}
