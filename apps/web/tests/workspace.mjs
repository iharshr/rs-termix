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
  await tab('Assistant').click({ modifiers: ['Shift'] });
  await tab('Account & sync').click({ modifiers: ['Shift'] });
  assert.equal(await page.getByRole('tab', { selected: true }).count(), 3);
  await page
    .getByRole('button', { name: 'Split selected tabs', exact: true })
    .click();
  assert.equal(
    await page.locator('.workspace-content > .workspace-panel:visible').count(),
    3,
  );
  const dimensions = await page.locator('#panel-dashboard').boundingBox();
  const ai = await page.locator('#panel-ai').boundingBox();
  assert.ok(ai.x > dimensions.x);
  await page.getByRole('button', { name: 'Stack panes', exact: true }).click();
  const stacked = await page.locator('#panel-ai').boundingBox();
  assert.ok(stacked.y > dimensions.y);
  await page
    .getByRole('button', { name: 'Close Account & sync tab', exact: true })
    .click();
  assert.equal(
    await page.locator('.workspace-content > .workspace-panel:visible').count(),
    2,
  );
  await page
    .getByRole('button', { name: 'Exit split view', exact: true })
    .click();
  assert.equal(
    await page.locator('.workspace-content > .workspace-panel:visible').count(),
    1,
  );
  await page.setViewportSize({ width: 390, height: 844 });
  await page
    .getByRole('button', { name: 'Collapse sidebar', exact: true })
    .click();
  await page
    .getByRole('button', { name: 'Select multiple tabs', exact: true })
    .click();
  await tab('Assistant').click();
  await page
    .getByRole('button', { name: 'Split selected tabs', exact: true })
    .click();
  assert.equal(
    await page.locator('.workspace-content > .workspace-panel:visible').count(),
    2,
  );
  console.log(
    'Mixed workspace selection, splits, close, unsplit and touch selection passed',
  );
} finally {
  await browser.close();
  await server.close();
}
