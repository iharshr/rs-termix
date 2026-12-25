// Synthetic-only CRUD and navigation; every browser request stays on loopback.
import assert from 'node:assert/strict';
import { readFile } from 'node:fs/promises';
import { launchApp, until, assertNoOverflow } from './harness.mjs';
const app = await launchApp();
const { page, api, screenshot } = app;
const rail = page.getByRole('navigation', { name: 'Workspace navigation' });
const sidebar = page.locator('.host-sidebar');
async function testSidebar() {
  const panel = page.locator('#connection-sidebar');
  const main = page.locator('.main-workspace');
  const button = (name) => page.getByRole('button', { name, exact: true });
  const x = async () => (await main.boundingBox()).x;
  const width = async () => (await rail.boundingBox()).width;
  const original = await x();
  await page.mouse.move(19, 75);
  await until(
    async () => (await width()) === 210,
    'navigation labels on hover',
  );
  await rail.getByText('Quick Connect', { exact: true }).waitFor();
  assert.equal(
    await x(),
    original,
    'hover must leave the terminal width alone',
  );
  await page.mouse.move(850, 80);
  await until(async () => (await width()) === 40, 'compact navigation');
  await button('Collapse sidebar').click();
  await until(async () => (await x()) === 40, 'collapsed host list');
  assert.equal(await panel.isVisible(), false);
  await page.mouse.move(18, 70);
  await button('Keep sidebar open').waitFor();
  await page.mouse.move(280, 115, { steps: 8 });
  assert.equal(await x(), 40, 'preview leaves workspace at full width');
  assert.equal(await panel.isVisible(), true);
  await screenshot('sidebar-preview');
  await page.mouse.move(850, 80);
  await panel.waitFor({ state: 'hidden' });
  await page.mouse.move(20, 90);
  await button('Keep sidebar open').click();
  await page.mouse.move(850, 80);
  assert.equal(await x(), original);
  await button('Pin navigation').click();
  await page.mouse.move(850, 80);
  await until(async () => (await x()) === original + 170, 'pinned labels');
  await button('Unpin navigation').click();
  await page.mouse.move(850, 80);
  await until(async () => (await x()) === original, 'unpinned navigation');
  await button('Collapse sidebar').click();
  await page.keyboard.press('/');
  await until(
    async () => await page.locator('#host-search:focus').count(),
    'search reopens hosts',
  );
  assert.equal(await x(), original);
  await page.mouse.click(850, 80);
}
async function actions(name) {
  const button = sidebar.getByRole('button', {
    name: `Actions for ${name}`,
    exact: true,
  });
  if ((await button.getAttribute('aria-expanded')) !== 'true')
    await button.click();
}
try {
  assert.equal(
    (await app.context.request.get(app.base + '/api/hosts')).status(),
    401,
  );
  assert.equal(
    (await app.context.request.get(app.base + '/api/runtime')).status(),
    401,
  );
  await page.goto(app.url);
  await page.getByRole('tab', { name: 'Dashboard', exact: true }).waitFor();
  await sidebar.getByText('Your hosts, organized.', { exact: true }).waitFor();
  assert.equal(new URL(page.url()).hash, '');
  const runtime = await (await api('/api/runtime')).json();
  assert.equal(runtime.terminalEnabled, false);
  assert.equal(runtime.dockerEnabled, false);
  assert.equal(runtime.aiConfigured, false);
  assert.equal(typeof runtime.version, 'string');
  assert.equal(typeof runtime.uptimeSeconds, 'number');
  await screenshot('desktop-empty');
  await testSidebar();
  await rail.getByRole('button', { name: 'Add host', exact: true }).click();
  const form = page.getByRole('form', { name: 'Host details' });
  // Optional fields are collapsed for a new host.
  assert(!(await form.locator('#host-name').isVisible()));
  await form.getByText('Advanced · name, folder, tags, pin').click();
  await form.locator('#host-name').fill('Smoke host');
  await form.locator('#host-address').fill('smoke.example');
  await form.locator('#host-username').fill('tester');
  await form.locator('#host-folder').fill('Testing');
  await form.locator('#host-tags').fill('smoke, test');
  await screenshot('manage-host');
  await form.getByRole('button', { name: 'Save', exact: true }).click();
  await sidebar
    .getByRole('button', { name: 'Expand folder Testing', exact: true })
    .click();
  await actions('Smoke host');
  await sidebar
    .getByRole('button', { name: 'Edit Smoke host', exact: true })
    .click();
  await form.locator('#host-name').fill('Edited host');
  await form.getByRole('button', { name: 'Save', exact: true }).click();
  await actions('Edited host');
  await sidebar
    .getByRole('button', { name: 'Pin Edited host', exact: true })
    .click();
  await until(
    async () => (await (await api('/api/hosts')).json())[0]?.pinned === true,
    'pin persisted',
  );
  await sidebar
    .getByRole('button', { name: 'Unpin Edited host', exact: true })
    .click();
  await until(
    async () => (await (await api('/api/hosts')).json())[0]?.pinned === false,
    'unpin persisted',
  );
  await app.context.grantPermissions(['clipboard-read', 'clipboard-write'], {
    origin: app.base,
  });
  await sidebar
    .getByRole('button', {
      name: 'Copy SSH command for Edited host',
      exact: true,
    })
    .click();
  assert(
    (await page.evaluate(() => navigator.clipboard.readText())).includes(
      "'smoke.example'",
    ),
  );
  await page.locator('#host-search').fill('missing');
  await sidebar
    .getByRole('heading', { name: 'No matching hosts', exact: true })
    .waitFor();
  await sidebar
    .getByRole('button', { name: 'Clear search', exact: true })
    .click();
  await rail.getByRole('button', { name: 'Import', exact: true }).click();
  const importer = page.getByRole('tabpanel', { name: 'Import', exact: true });
  const file = importer.getByLabel('Choose Termix JSON export');
  await file.setInputFiles({
    name: 'bad.json',
    mimeType: 'application/json',
    buffer: Buffer.from('invalid'),
  });
  await importer.getByRole('alert').waitFor();
  const fixture = {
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
  };
  await file.setInputFiles(fixture);
  await importer
    .getByRole('heading', { name: '1 profile ready', exact: true })
    .waitFor();
  assert(
    !(await page.locator('body').innerText()).includes('SYNTHETIC_SECRET'),
  );
  assert.equal(
    (await (await api('/api/hosts')).json()).length,
    1,
    'Preview must not persist',
  );
  await importer
    .getByRole('button', { name: 'Cancel preview', exact: true })
    .click();
  assert.equal((await (await api('/api/hosts')).json()).length, 1);
  await file.setInputFiles(fixture);
  await importer
    .getByRole('button', { name: 'Import 1 profile', exact: true })
    .click();
  await until(
    async () => (await (await api('/api/hosts')).json()).length === 2,
    'import applied',
  );
  await rail
    .getByRole('button', { name: 'Ask assistant', exact: true })
    .click();
  const assistant = page.getByRole('complementary', {
    name: 'Assistant',
    exact: true,
  });
  await assistant
    .getByRole('heading', { name: 'Assistant is not configured' })
    .waitFor();
  await assistant
    .getByLabel('Your question for the assistant')
    .fill('Explain SSH aliases');
  await assistant
    .getByRole('button', { name: 'Send prompt', exact: true })
    .click();
  await assistant.getByRole('alert').waitFor();
  await page
    .getByRole('button', { name: 'Close assistant', exact: true })
    .click();
  await rail.getByRole('button', { name: 'Docker', exact: true }).click();
  await page.getByRole('heading', { name: 'Docker access is off' }).waitFor();
  await page
    .getByRole('button', { name: 'Close Docker tab', exact: true })
    .click();
  // A saved host connects with one click, from the sidebar and the palette.
  // Only a Quick Connect destination is reviewed first.
  let tickets = 0;
  page.on('request', (request) => {
    if (request.url().endsWith('/api/terminal-ticket')) tickets++;
  });
  const consent = page.getByRole('dialog', {
    name: 'Confirm connection',
    exact: true,
  });
  const pane = page.locator('.terminal-pane:not(.hidden)');
  async function assertRefused(count) {
    await pane.getByRole('alert').waitFor();
    assert((await pane.innerText()).includes('--enable-terminal'));
    assert.equal(tickets, count);
    assert.equal(await consent.count(), 0);
    // A session that never opened closes without a question.
    await page
      .getByRole('button', { name: 'Close Edited host tab', exact: true })
      .click();
    assert.equal(await page.locator('.terminal-pane').count(), 0);
  }
  await sidebar
    .getByRole('button', { name: 'Connect to Edited host', exact: true })
    .click();
  await assertRefused(1);
  await page.keyboard.press('Control+k');
  await page.locator('#palette-query').fill('Edited host');
  await page.locator('#palette-query').press('Enter');
  await assertRefused(2);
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
  assert.equal(tickets, 2, 'Quick Connect still waits for consent');
  assert.equal(await page.locator('.terminal-pane').count(), 0);
  await rail.getByRole('button', { name: 'Hosts', exact: true }).click();
  await page.getByRole('tab', { name: 'Dashboard', exact: true }).click();
  // Populate a denser synthetic workspace for the optional visual comparison.
  for (const [name, address, folder, pinned] of [
    ['Production API', 'api.example', 'Production', true],
    ['Production Database', 'db.example', 'Production', false],
    ['Staging Worker', 'worker.example', 'Staging', false],
    ['Home Server', 'home.example', '', true],
  ]) {
    const response = await api('/api/hosts', 'POST', {
      name,
      address,
      port: 22,
      username: 'deploy',
      folder,
      tags: ['synthetic'],
      pinned,
    });
    assert.equal(response.status(), 201);
  }
  await page.reload();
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
    await form.locator('#host-address').inputValue(),
    'quick.example',
  );
  assert.equal(await form.locator('#host-username').inputValue(), 'guest');
  assert.equal(await form.locator('#host-port').inputValue(), '2200');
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
  await screenshot('mobile-dashboard');
  await assertNoOverflow(page);
  const dashboard = page.getByRole('tabpanel', { name: 'Dashboard' });
  assert(
    await dashboard
      .locator('.host-row')
      .first()
      .evaluate((row) => {
        const name = row.querySelector('.host-name').getBoundingClientRect();
        const destination = row
          .querySelector('.host-address')
          .getBoundingClientRect();
        return (
          Math.abs(name.left - destination.left) < 1 &&
          name.bottom <= destination.top + 1
        );
      }),
    'The mobile destination belongs directly below the host name',
  );
  const previousTickets = tickets;
  for (const [action, tab] of [
    ['Browse files on Production Database', 'Files · Production Database'],
    ['View scripts on Production Database', 'Scripts · Production Database'],
  ]) {
    await dashboard.getByRole('button', { name: action, exact: true }).click();
    await page.getByRole('tabpanel', { name: tab, exact: true }).waitFor();
    const selected = page.getByRole('tab', { name: tab, exact: true });
    assert.equal(await selected.getAttribute('aria-selected'), 'true');
    assert(
      await selected.evaluate((node) => {
        const strip = node.closest('.tab-scroll').getBoundingClientRect();
        const rect = node.closest('.workspace-tab').getBoundingClientRect();
        return rect.x >= strip.x - 1 && rect.right <= strip.right + 1;
      }),
      'A new tab and its close control must be visible on a phone',
    );
    await page.getByRole('button', { name: 'All tabs', exact: true }).click();
    const picker = page.getByRole('group', { name: 'Open tabs' });
    await picker
      .getByRole('button', { name: 'Dashboard', exact: true })
      .click();
    await picker.waitFor({ state: 'hidden' });
  }
  assert.equal(
    tickets,
    previousTickets,
    'Browsing host tools must not open a terminal',
  );
  for (const width of [390, 768, 1280]) {
    await page.setViewportSize({ width, height: 800 });
    assert(
      await dashboard.evaluate((node) =>
        [
          node,
          ...node.querySelectorAll('.host-row, .host-toolbar, .metric'),
        ].every((element) => element.scrollWidth <= element.clientWidth + 1),
      ),
      `Dashboard controls fit at ${width}px`,
    );
  }
  await page.setViewportSize({ width: 1280, height: 900 });
  await rail.getByRole('button', { name: 'Hosts', exact: true }).click();
  await sidebar
    .getByRole('button', { name: 'Expand folder Testing', exact: true })
    .click();
  await actions('Edited host');
  await sidebar
    .getByRole('button', { name: 'Delete Edited host', exact: true })
    .click();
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
  await sidebar
    .getByRole('button', { name: 'Delete Edited host', exact: true })
    .click();
  await deletion
    .getByRole('button', { name: 'Delete host', exact: true })
    .click();
  await until(
    async () =>
      !(await (await api('/api/hosts')).json()).some(
        (h) => h.name === 'Edited host',
      ),
    'profile deleted',
  );
  await rail
    .getByRole('button', { name: 'GitHub account & sync', exact: true })
    .click();
  const downloading = page.waitForEvent('download', { timeout: 8000 });
  await page.getByRole('button', { name: 'Download diagnostics' }).click();
  const report = await downloading;
  assert.equal(report.suggestedFilename(), 'rs-termix-diagnostics.txt');
  const text = await readFile(await report.path(), 'utf8');
  assert(text.includes(runtime.version), 'Diagnostics name the version');
  assert(!text.includes(app.token), 'Diagnostics omit the runtime token');
  app.assertClean();
  console.log(
    'Browser smoke passed: CRUD, pin, copy, tree/search, import preview/apply, authenticated runtime, diagnostics download, disabled AI/terminal consent, responsive shell, no external requests.',
  );
} finally {
  await app.close();
}
