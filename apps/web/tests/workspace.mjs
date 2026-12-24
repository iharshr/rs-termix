import { chromium } from 'playwright-core';
import { createServer } from 'vite';
import assert from 'node:assert/strict';
const server = await createServer({ server: { host: '127.0.0.1', port: 0 } });
await server.listen();
const browser = await chromium.launch({
  executablePath: process.env.CHROME_PATH || '/usr/bin/google-chrome',
  headless: true,
  args: ['--no-sandbox'],
});
try {
  const page = await browser.newPage();
  await page.route('**/api/**', (route) =>
    route.fulfill({
      json: route.request().url().endsWith('/hosts')
        ? []
        : {
            version: 'test',
            terminalEnabled: false,
            aiConfigured: false,
            syncEnabled: false,
          },
    }),
  );
  await page.goto(server.resolvedUrls.local[0]);
  const header = page.locator('.header-shortcut span');
  await header.last().waitFor();
  assert.deepEqual(await header.allTextContents(), ['AI', 'Sign in']);
  assert.ok(
    await header.evaluateAll(
      (items) =>
        items.length === 2 &&
        items.every(
          (item) =>
            item.clientWidth >= item.scrollWidth && item.clientWidth > 0,
        ),
    ),
    'Wide screens show both header labels without clipping',
  );
  await page
    .getByRole('button', { name: 'Open AI assistant', exact: true })
    .click();
  await page
    .getByRole('button', { name: 'Open account and login', exact: true })
    .click();
  const tab = (name) => page.getByRole('tab', { name, exact: true });
  await tab('Dashboard').click();
  await page
    .getByRole('button', { name: 'Close assistant', exact: true })
    .click();
  await page.getByRole('button', { name: 'Import', exact: true }).click();
  await page
    .locator('.rail')
    .getByRole('button', { name: 'Network', exact: true })
    .click();
  await tab('Dashboard').click();
  await tab('Network').click({ modifiers: ['Shift'] });
  await tab('Import').click({ modifiers: ['Shift'] });
  await tab('Account & sync').click({ modifiers: ['Shift'] });
  assert.equal(await page.getByRole('tab', { selected: true }).count(), 4);
  await page
    .getByRole('button', { name: 'Split selected tabs', exact: true })
    .click();
  assert.equal(
    await page.locator('.workspace-content > .workspace-panel:visible').count(),
    4,
  );
  const dimensions = await page.locator('#panel-dashboard').boundingBox();
  const side = await page.locator('#panel-network').boundingBox();
  assert.ok(side.x > dimensions.x && side.y === dimensions.y);
  const bottom = await page.locator('#panel-import').boundingBox();
  assert.ok(bottom.y > dimensions.y && bottom.x === dimensions.x);
  await page.getByRole('button', { name: 'Stack panes', exact: true }).click();
  const stacked = await page.locator('#panel-network').boundingBox();
  assert.ok(stacked.y > dimensions.y);
  await page
    .getByRole('button', { name: 'Close Account & sync tab', exact: true })
    .click();
  assert.equal(
    await page.locator('.workspace-content > .workspace-panel:visible').count(),
    3,
  );
  await page
    .getByRole('button', { name: 'Exit split view', exact: true })
    .click();
  assert.equal(
    await page.locator('.workspace-content > .workspace-panel:visible').count(),
    1,
  );
  await tab('Import').focus();
  await page.keyboard.press('Alt+ArrowLeft');
  await tab('Network').dragTo(tab('Import'));
  assert.equal(
    await page.locator('.workspace-tab').first().getAttribute('data-tab'),
    'network',
  );
  const order = await page
    .locator('.workspace-tab')
    .evaluateAll((items) => items.map((item) => item.dataset.tab));
  await page.getByRole('button', { name: 'All tabs', exact: true }).click();
  await page
    .getByLabel('Layout name', { exact: true })
    .fill('Synthetic workspace');
  await page.getByRole('button', { name: 'Save layout', exact: true }).click();
  assert.equal(
    await page.evaluate(
      () =>
        JSON.parse(localStorage.getItem('termix-workspace-layouts'))[0].name,
    ),
    'Synthetic workspace',
  );
  await page
    .getByRole('button', { name: 'Restore Synthetic workspace', exact: true })
    .click();
  assert.deepEqual(
    await page
      .locator('.workspace-tab')
      .evaluateAll((items) => items.map((item) => item.dataset.tab)),
    order,
  );
  await page
    .getByRole('button', { name: 'Open AI assistant', exact: true })
    .click();
  await page
    .getByLabel('Your question for the assistant')
    .fill('Retained draft');
  const original = (await page.locator('.assistant-drawer').boundingBox())
    .width;
  await page.getByRole('button', { name: 'Expand assistant' }).click();
  assert.ok(
    (await page.locator('.assistant-drawer').boundingBox()).width > original,
  );
  await page.getByRole('button', { name: 'Shrink assistant' }).click();
  await page
    .getByRole('button', { name: 'Close assistant', exact: true })
    .click();
  await tab('Dashboard').click();
  await page
    .getByRole('button', { name: 'Open AI assistant', exact: true })
    .click();
  assert.equal(
    await page.getByLabel('Your question for the assistant').inputValue(),
    'Retained draft',
  );
  assert.equal(await tab('Assistant').count(), 0);
  await page
    .getByRole('button', { name: 'Close assistant', exact: true })
    .click();
  await page.setViewportSize({ width: 390, height: 844 });
  await page
    .getByRole('button', { name: 'Collapse sidebar', exact: true })
    .click();
  await page
    .getByRole('button', { name: 'Select multiple tabs', exact: true })
    .click();
  await tab('Import').click();
  await page
    .getByRole('button', { name: 'Split selected tabs', exact: true })
    .click();
  assert.equal(
    await page.locator('.workspace-content > .workspace-panel:visible').count(),
    2,
  );
  await page
    .getByRole('button', { name: 'Exit split view', exact: true })
    .click();
  await tab('Import').click();
  const imports = [];
  await page.route('**/api/import/termix?**', (route) => {
    imports.push(new URL(route.request().url()));
    return route.fulfill({
      json: {
        hosts: [],
        skipped: 1,
        warnings: ['Edit Host to attach unavailable keys.'],
        applied: route.request().url().includes('apply=true'),
        keys_new: 0,
        keys_matching: 1,
        keys_unavailable: 0,
        keys_existing: 0,
      },
    });
  });
  await page.getByRole('checkbox', { name: /Include supported SSH/ }).check();
  await page.getByLabel('Choose Termix JSON export').setInputFiles({
    name: 'synthetic.json',
    mimeType: 'application/json',
    buffer: Buffer.from('{}'),
  });
  await page.getByText(/1 missing keys for existing hosts/).waitFor();
  await page
    .getByRole('button', { name: 'Attach missing SSH keys', exact: true })
    .click();
  assert.equal(imports.length, 2);
  assert.ok(
    imports.every((url) => url.searchParams.get('include_keys') === 'true'),
  );

  const hosts = ['east', 'west'].map((name) => ({
    id: name,
    name,
    address: name + '.invalid',
    username: 'tester',
    port: 22,
    folder: '',
    tags: [],
    pinned: false,
  }));
  const connections = [];
  await page.route('**/api/**', (route) => {
    const path = new URL(route.request().url()).pathname;
    if (path === '/api/hosts') return route.fulfill({ json: hosts });
    if (path === '/api/runtime')
      return route.fulfill({
        json: {
          version: 'test',
          terminalEnabled: true,
          aiConfigured: false,
          syncEnabled: false,
        },
      });
    if (path === '/api/scripts')
      return route.fulfill({ json: { scripts: [] } });
    if (path === '/api/bookmarks')
      return route.fulfill({ json: { paths: [] } });
    if (path === '/api/files' || path === '/api/terminal-ticket') {
      connections.push(path);
      return route.abort();
    }
    return route.fallback();
  });
  await page.setViewportSize({ width: 1440, height: 900 });
  await page.reload();
  const button = (name) => page.getByRole('button', { name, exact: true });
  for (const { name } of hosts) {
    await tab('Dashboard').click();
    await button('Browse files on ' + name).click();
    await page
      .locator('#panel-files-' + name)
      .getByLabel('Starting folder', { exact: true })
      .fill('/preview-' + name);
    await tab('Dashboard').click();
    await button('View scripts on ' + name).click();
    await button('New script').click();
    await page
      .locator('#panel-scripts-' + name)
      .getByLabel('Name', { exact: true })
      .fill('draft-' + name);
  }
  await tab('Files · east').click();
  for (const title of ['Scripts · east', 'Files · west', 'Scripts · west']) {
    await tab(title).click({ modifiers: ['Shift'] });
  }
  await button('Split selected tabs').click();
  await button('All tabs').click();
  await page.getByLabel('Layout name', { exact: true }).fill('Two hosts');
  await button('Save layout').click();
  const saved = await page.evaluate(() =>
    localStorage.getItem('termix-workspace-layouts'),
  );
  assert.ok(!saved.includes('draft-') && !saved.includes('/preview-'));
  await button('Restore Two hosts').click();
  for (const { name } of hosts) {
    assert.equal(
      await page
        .locator('#panel-scripts-' + name)
        .getByLabel('Name', { exact: true })
        .inputValue(),
      'draft-' + name,
    );
    assert.equal(
      await page
        .locator('#panel-files-' + name)
        .getByLabel('Starting folder', { exact: true })
        .inputValue(),
      '/preview-' + name,
    );
  }
  await page.reload();
  await button('Browse files on east').waitFor();
  await button('All tabs').click();
  await button('Restore Two hosts').click();
  assert.equal(await page.getByRole('tabpanel').count(), 4);
  hosts[1].address = 'replacement.invalid';
  await page.reload();
  await button('Browse files on east').waitFor();
  await button('All tabs').click();
  await button('Restore Two hosts').click();
  assert.equal(await page.getByRole('tabpanel').count(), 2);
  assert.equal(await tab('Scripts · west').count(), 0);
  assert.deepEqual(connections, []);
  console.log(
    'Mixed workspace selection, splits, close, unsplit and touch selection passed',
  );
} finally {
  await browser.close();
  await server.close();
}
