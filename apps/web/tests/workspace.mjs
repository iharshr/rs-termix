import { chromium } from 'playwright-core';
import { createServer } from 'vite';
import assert from 'node:assert/strict';
import { closeButton, until } from './harness.mjs';
const server = await createServer({ server: { host: '127.0.0.1', port: 0 } });
await server.listen();
const browser = await chromium.launch({
  executablePath: process.env.CHROME_PATH || '/usr/bin/google-chrome',
  headless: true,
  args: ['--no-sandbox'],
});
try {
  const page = await browser.newPage();
  let savedLayouts = Object.create(null);
  const layoutRoute = (route) => {
    if (route.request().method() === 'POST') {
      const body = route.request().postDataJSON();
      if (body.action === 'delete') delete savedLayouts[body.name];
      else if (
        body.action !== 'import' ||
        !Object.hasOwn(savedLayouts, body.name)
      )
        savedLayouts[body.name] = body.layout;
    }
    return route.fulfill({ json: { layouts: savedLayouts } });
  };
  await page.route('**/api/**', (route) =>
    route.request().url().endsWith('/layouts')
      ? layoutRoute(route)
      : route.fulfill({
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
  await closeButton(page, 'Account & sync').click();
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
  await page
    .getByRole('button', { name: 'Restore Synthetic workspace', exact: true })
    .waitFor();
  assert.ok(Object.hasOwn(savedLayouts, 'Synthetic workspace'));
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
  // Opening Files connects; restoring a layout never does.
  let filesCalls = 0;
  await page.route('**/api/**', (route) => {
    const path = new URL(route.request().url()).pathname;
    if (path === '/api/layouts') return layoutRoute(route);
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
    if (path === '/api/files/v2') {
      // An answer: an aborted request would mark the runtime as lost.
      filesCalls++;
      return route.fulfill({
        status: 400,
        json: { error: 'Synthetic', code: 'other' },
      });
    }
    if (path === '/api/terminal-ticket') {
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
      .getByLabel('Filter this folder')
      .fill('/preview-' + name);
    await tab('Dashboard').click();
    await button('View scripts on ' + name).click();
    await button('New script').click();
    await page
      .locator('#panel-scripts-' + name)
      .getByLabel('Name', { exact: true })
      .fill('draft-' + name);
  }
  await until(() => filesCalls === hosts.length, 'the opened Files connect');
  const opened = filesCalls;
  await tab('Files · east').click();
  for (const title of ['Scripts · east', 'Files · west', 'Scripts · west']) {
    await tab(title).click({ modifiers: ['Shift'] });
  }
  await button('Split selected tabs').click();
  await button('All tabs').click();
  await page.getByLabel('Layout name', { exact: true }).fill('Two hosts');
  await button('Save layout').click();
  await button('Restore Two hosts').waitFor();
  const saved = JSON.stringify(savedLayouts);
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
        .getByLabel('Filter this folder')
        .inputValue(),
      '/preview-' + name,
    );
  }
  assert.equal(filesCalls, opened);
  await page.reload();
  await button('Browse files on east').waitFor();
  await button('All tabs').click();
  await button('Restore Two hosts').click();
  assert.equal(await page.getByRole('tabpanel').count(), 4);
  await page.locator('#panel-files-east').getByText('Not connected').waitFor();
  assert.equal(filesCalls, opened);
  hosts[1].address = 'replacement.invalid';
  await page.reload();
  await button('Browse files on east').waitFor();
  await button('All tabs').click();
  await button('Restore Two hosts').click();
  assert.equal(await page.getByRole('tabpanel').count(), 2);
  assert.equal(await tab('Scripts · west').count(), 0);
  assert.equal(filesCalls, opened);
  await button('All tabs').click();
  await page
    .getByRole('checkbox', { name: 'Restore last workspace on startup' })
    .check();
  await page.reload();
  await tab('Files · east').waitFor();
  assert.equal(await tab('Scripts · west').count(), 0);
  assert.equal(filesCalls, opened);
  const last = await page.evaluate(() =>
    JSON.parse(localStorage.getItem('termix-last-workspace')),
  );
  assert.ok(last.tabs.some((t) => typeof t === 'object' && t.files));
  assert.ok(
    !JSON.stringify(last).includes('draft-') &&
      !JSON.stringify(last).includes('/preview-'),
  );
  await button('All tabs').click();
  await page
    .getByRole('checkbox', { name: 'Restore last workspace on startup' })
    .uncheck();
  await page.reload();
  await button('Browse files on east').waitFor();
  assert.equal(await tab('Files · east').count(), 0);
  assert.equal(filesCalls, opened);
  await page.evaluate(() =>
    localStorage.setItem(
      'termix-workspace-layouts',
      JSON.stringify([
        {
          name: 'Old browser layout',
          tabs: [
            { id: 'dashboard', kind: 'dashboard', title: 'Dashboard' },
            { id: 'import', kind: 'import', title: 'Import' },
          ],
          active: 'import',
          panes: [],
          stacked: false,
          size: 45,
          assistant: false,
        },
        {
          name: 'Two hosts',
          tabs: [{ id: 'dashboard', kind: 'dashboard', title: 'Dashboard' }],
          active: 'dashboard',
          panes: [],
          stacked: false,
          size: 50,
          assistant: false,
        },
      ]),
    ),
  );
  await page.reload();
  await button('All tabs').click();
  await button('Restore Two hosts').waitFor();
  assert.ok(
    await page.evaluate(
      () => !!localStorage.getItem('termix-legacy-layout-backup'),
    ),
  );
  assert.equal(savedLayouts['Two hosts'].tabs.length, 5);
  await button('Restore Old browser layout').waitFor();
  assert.deepEqual(savedLayouts['Old browser layout'].visible, [1]);
  assert.equal(savedLayouts['Old browser layout'].split, 0.45);
  await button('More for Old browser layout').click();
  await page.getByRole('menuitem', { name: 'Delete layout…' }).click();
  const deleting = page.getByRole('dialog', {
    name: 'Delete layout Old browser layout?',
  });
  await deleting.waitFor();
  assert.ok(Object.hasOwn(savedLayouts, 'Old browser layout'));
  // A confirmation is modal: no palette and no host search over it.
  await page.keyboard.press('Control+k');
  await page.keyboard.press('/');
  assert.equal(await page.locator('#palette-query').count(), 0);
  assert.equal(await page.locator('#host-search:focus').count(), 0);
  await deleting
    .getByRole('button', { name: 'Delete layout', exact: true })
    .click();
  await button('Restore Old browser layout').waitFor({ state: 'hidden' });
  assert.ok(!Object.hasOwn(savedLayouts, 'Old browser layout'));
  assert.deepEqual(connections, []);
  assert.equal(filesCalls, opened);
  // Desktop ratios use split on the primary axis and cross on the secondary axis.
  await page.setViewportSize({ width: 1440, height: 900 });
  for (const count of [3, 4]) {
    for (const stacked of [false, true]) {
      savedLayouts['Desktop ratios'] = {
        tabs: ['dashboard', 'import', 'network', 'docker'].slice(0, count),
        visible: Array.from({ length: count }, (_, i) => i),
        stacked,
        split: 0.6,
        cross: 0.35,
        assistant: false,
      };
      if (
        !(await button('All tabs')
          .getAttribute('aria-expanded')
          .then((v) => v === 'true'))
      )
        await button('All tabs').click();
      // Opening the picker refreshes the runtime list.
      await button('All tabs').click();
      await button('All tabs').click();
      await button('Restore Desktop ratios').click();
      const workspace = page.locator('.workspace-content');
      const bounds = await workspace.boundingBox();
      const lead = await page.locator('#panel-dashboard').boundingBox();
      const second = await page.locator('#panel-import').boundingBox();
      assert.ok(
        Math.abs(
          (stacked ? lead.height / bounds.height : lead.width / bounds.width) -
            0.6,
        ) < 0.02,
      );
      assert.ok(
        Math.abs(
          (stacked
            ? second.width / bounds.width
            : second.height / bounds.height) - 0.35,
        ) < 0.02,
      );
      const cross = page.getByRole('slider', {
        name: 'Resize cross split panes',
        exact: true,
      });
      await cross.focus();
      await page.keyboard.press('ArrowRight');
      assert.equal(await cross.getAttribute('aria-valuenow'), '40');
      await button('All tabs').click();
      await page
        .getByLabel('Layout name', { exact: true })
        .fill('Browser ratios');
      await button('Save layout').click();
      await button('Restore Browser ratios').waitFor();
      assert.equal(savedLayouts['Browser ratios'].cross, 0.4);
      assert.equal(savedLayouts['Browser ratios'].split, 0.6);
    }
  }
  await page
    .getByRole('checkbox', { name: 'Restore last workspace on startup' })
    .check();
  await page.reload();
  await page
    .getByRole('slider', { name: 'Resize cross split panes', exact: true })
    .waitFor();
  assert.equal(
    await page
      .getByRole('slider', { name: 'Resize cross split panes', exact: true })
      .getAttribute('aria-valuenow'),
    '40',
  );
  assert.ok(
    Math.abs(
      (await page.locator('#panel-dashboard').boundingBox()).height /
        (await page.locator('.workspace-content').boundingBox()).height -
        0.6,
    ) < 0.02,
  );
  // After a restart, changes must still update the next startup copy.
  const afterRestart = page.getByRole('slider', {
    name: 'Resize cross split panes',
    exact: true,
  });
  await afterRestart.press('ArrowRight');
  assert.equal(await afterRestart.getAttribute('aria-valuenow'), '45');
  await page.reload();
  await afterRestart.waitFor();
  assert.equal(await afterRestart.getAttribute('aria-valuenow'), '45');
  assert.deepEqual(connections, []);
  assert.equal(filesCalls, opened);
  console.log(
    'Mixed workspace selection, splits, close, unsplit and touch selection passed',
  );
} finally {
  await browser.close();
  await server.close();
}
