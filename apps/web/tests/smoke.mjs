// The shell, its tabs and the command palette. Synthetic-only; every browser
// request stays on loopback. hosts, import, dashboard and ai have the pages.
import assert from 'node:assert/strict';
import { readFile } from 'node:fs/promises';
import {
  actions,
  assertNoOverflow,
  assertRefused,
  denseHosts,
  hostAction,
  launchApp,
  seedHosts,
  terminalTickets,
  testHost,
  until,
} from './harness.mjs';
const app = await launchApp();
const { page, api, screenshot } = app;
const rail = page.getByRole('navigation', { name: 'Main' });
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
// One accent marker, a side panel that closes again, and the tab strip.
async function testShell() {
  const button = (name) => rail.getByRole('button', { name, exact: true });
  const tab = (name) => page.getByRole('tab', { name, exact: true });
  const marked = () => rail.locator('button.active').count();
  await button('Hosts').click();
  await page.locator('#connection-sidebar').waitFor({ state: 'hidden' });
  assert.equal(await button('Hosts').getAttribute('aria-pressed'), 'false');
  await button('Hosts').click();
  await page.locator('#connection-sidebar').waitFor();
  assert.equal(await button('Hosts').getAttribute('aria-pressed'), 'true');
  assert.equal(await marked(), 0, 'A dashboard marks no page');
  await button('Add host').click();
  await button('Import').click();
  await button('Network').click();
  assert.equal(await marked(), 1);

  // Too many tabs for a narrow window: they scroll, the active one in view.
  await page.setViewportSize({ width: 740, height: 800 });
  const left = page.getByRole('button', { name: 'Scroll tabs left' });
  await left.waitFor();
  const inView = () =>
    page.locator('.workspace-tab.selected').evaluate((node) => {
      const strip = node.closest('.tab-scroll').getBoundingClientRect();
      const box = node.getBoundingClientRect();
      return box.left >= strip.left - 1 && box.right <= strip.right + 1;
    });
  await until(inView, 'the active tab is in view');
  await tab('Network').focus();
  await page.keyboard.press('Home');
  await until(inView, 'the first tab is in view');
  await left.waitFor({ state: 'hidden' });
  await page.getByRole('button', { name: 'Scroll tabs right' }).click();
  await left.waitFor();
  await page.setViewportSize({ width: 1280, height: 900 });
  await left.waitFor({ state: 'detached' });

  // Delete closes the focused tab and the focus goes to its neighbour.
  await tab('Network').click();
  await page.keyboard.press('Delete');
  await tab('Network').waitFor({ state: 'detached' });
  await page.locator('[role="tab"]:focus').waitFor();
  await tab('Import').click({ button: 'middle' });
  await tab('Import').waitFor({ state: 'detached' });
  // The context menu, and a split with its pane header.
  await tab('Dashboard').click();
  await tab('Add host').click({ button: 'right' });
  await page.getByRole('menuitem', { name: 'Split right' }).click();
  await page
    .getByRole('button', { name: 'Close Add host pane', exact: true })
    .click();
  await tab('Add host').waitFor({ state: 'detached' });

  // On a phone the rail is a drawer.
  const phone = await app.context.browser().newContext({
    viewport: { width: 390, height: 844 },
    hasTouch: true,
    isMobile: true,
  });
  const small = await phone.newPage();
  await small.goto(app.url);
  const nav = small.getByRole('navigation', { name: 'Main' });
  const menu = small.getByRole('button', { name: 'Open navigation' });
  await menu.waitFor();
  assert.equal(await nav.isVisible(), false);
  await menu.click();
  await nav.getByRole('button', { name: 'Network', exact: true }).click();
  await nav.waitFor({ state: 'hidden' });
  await small
    .getByRole('tab', { name: 'Network', exact: true, selected: true })
    .waitFor();
  await phone.close();
}
// The page loses its runtime, gets it back, and is refused after a restart.
async function testRuntimeLink() {
  const screen = page.getByTestId('runtime-link');
  const heading = (name) => screen.getByRole('heading', { name, exact: true });
  await page.route('**/api/**', (route) => route.abort());
  await heading('rs-termix has stopped.').waitFor({ timeout: 15000 });
  await page.keyboard.press('Escape');
  await page.keyboard.press('Escape');
  await page.keyboard.press('Control+k');
  await until(() => screen.isVisible(), 'Escape keeps the screen');
  assert.equal(await page.locator('#palette-query').count(), 0);
  await page.unroute('**/api/**');
  await screen.getByRole('button', { name: 'Check now', exact: true }).click();
  await screen.waitFor({ state: 'detached' });
  await page
    .getByTestId('toast-region')
    .getByText('Connected again.', { exact: true })
    .waitFor();
  // A restarted runtime refuses this page's token.
  await page.route('**/api/**', (route) =>
    route.fulfill({ status: 401, json: { error: 'Unauthorized' } }),
  );
  await heading('This session has ended.').waitFor({ timeout: 15000 });
  assert.equal(await screen.getByRole('button').count(), 0, 'No reload');
  await page.unroute('**/api/**');
  // A tab that never had the link.
  const stranger = await app.context.newPage();
  await stranger.goto(app.base);
  await stranger
    .getByRole('heading', {
      name: 'Open the private link that rs-termix printed when it started.',
    })
    .waitFor();
  await stranger.close();
  await page.reload();
}
// A failed pin is undone and said in a toast, which moves nothing.
async function testToast() {
  const main = page.locator('.workspace-content');
  const before = await main.boundingBox();
  await page.route('**/api/hosts/*', (route) =>
    route.fulfill({ status: 500, json: { error: 'Synthetic failure' } }),
  );
  await hostAction(page, 'Home Server', 'Unpin');
  const toast = page.getByTestId('toast-region').locator('.ui-toast');
  await toast.getByText('Could not unpin Home Server.').waitFor();
  await toast.getByRole('button', { name: 'Try again', exact: true }).waitFor();
  await actions(page, 'Home Server');
  await page.getByRole('menuitem', { name: 'Unpin', exact: true }).waitFor();
  await page.keyboard.press('Escape');
  assert.deepEqual(await main.boundingBox(), before);
  await toast.getByRole('button', { name: 'Dismiss', exact: true }).click();
  await toast.waitFor({ state: 'detached' });
  await page.unroute('**/api/hosts/*');
}
// The palette, F6 between the areas, arrows inside one and the sheet.
async function testKeyboard() {
  const query = page.getByRole('combobox', {
    name: 'Search hosts and actions',
  });
  const option = (name) => page.getByRole('option', { name });
  const inside = (selector) =>
    page.evaluate(
      (selector) => !!document.activeElement.closest(selector),
      selector,
    );
  await page.getByRole('button', { name: 'Open command palette' }).click();
  await until(() => inside('.command-palette'), 'the field has the focus');
  await query.fill('someone@new.example:2200');
  await option('Connect to someone@new.example:2200').waitFor();
  await query.press('Enter');
  const review = page.getByRole('dialog', { name: 'Confirm connection' });
  await review.waitFor();
  await page.keyboard.press('Control+k');
  assert.equal(await query.count(), 0, 'No palette over a question');
  await review.getByRole('button', { name: 'Cancel', exact: true }).click();

  await page.keyboard.press('Control+k');
  await query.fill('Production');
  await page.getByRole('status').filter({ hasText: '2 results' }).waitFor();
  const first = await query.getAttribute('aria-activedescendant');
  await query.press('ArrowDown');
  assert.notEqual(await query.getAttribute('aria-activedescendant'), first);
  await query.press('Tab');
  await page.getByRole('menuitem', { name: 'Files', exact: true }).waitFor();
  await page.keyboard.press('Escape');
  await until(() => inside('.command-palette'), 'back in the palette');
  await query.fill('keyboard short');
  assert((await option('Keyboard shortcuts').innerText()).includes('?'));
  await page.keyboard.press('Escape');
  await query.waitFor({ state: 'detached' });

  await page.getByRole('tab', { name: 'Dashboard', exact: true }).focus();
  await page.keyboard.press('F6');
  assert(await inside('.tab-tools'));
  await page.keyboard.press('Shift+F6');
  assert(await inside('.tab-scroll'));
  await page.keyboard.press('Shift+F6');
  assert(await inside('#connection-sidebar'));
  await page.keyboard.press('Shift+F6');
  assert(await inside('.rail'));
  const label = () =>
    page.evaluate(() => document.activeElement.getAttribute('aria-label'));
  const from = await label();
  await page.keyboard.press('ArrowDown');
  assert.notEqual(await label(), from);
  await page.keyboard.press('Tab');
  assert(await inside('#connection-sidebar'), 'The rail is one stop');
  await page.getByRole('tab', { name: 'Dashboard', exact: true }).focus();
  await page.keyboard.press('?');
  const help = page.getByRole('dialog', { name: 'rs-termix' });
  await help.getByText('Ctrl+Shift+L').waitFor();
  await page.keyboard.press('Escape');
  await help.waitFor({ state: 'hidden' });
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
  await testShell();
  await app.context.grantPermissions(['clipboard-read', 'clipboard-write'], {
    origin: app.base,
  });
  await rail.getByRole('button', { name: 'Docker', exact: true }).click();
  await page.getByRole('heading', { name: 'Docker access is off' }).waitFor();
  const card = page.getByRole('tabpanel', { name: 'Docker', exact: true });
  const command = await card.locator('pre').innerText();
  assert.equal(command, `${runtime.command} --enable-docker`);
  await card.getByRole('button', { name: 'Copy', exact: true }).click();
  await card.getByRole('button', { name: 'Copied', exact: true }).waitFor();
  assert.equal(
    await page.evaluate(() => navigator.clipboard.readText()),
    command,
  );
  await testRuntimeLink();
  assert.equal(
    await page.evaluate(() => {
      const event = new Event('beforeunload', { cancelable: true });
      window.dispatchEvent(event);
      return event.defaultPrevented;
    }),
    false,
    'Nothing to lose, no warning',
  );
  // A saved host connects with one click from the palette.
  await seedHosts(api, [testHost, ...denseHosts]);
  await page.reload();
  const tickets = terminalTickets(page);
  await sidebar
    .getByRole('button', { name: 'Expand folder Production', exact: true })
    .click();
  await sidebar
    .getByRole('button', { name: 'Expand folder Staging', exact: true })
    .click();
  await page.keyboard.press('Control+k');
  await page.locator('#palette-query').fill('Edited host');
  await page.locator('#palette-query').press('Enter');
  await assertRefused(page, 'Edited host', tickets, 1);
  await screenshot('desktop-populated-1280');
  await assertNoOverflow(page);
  await testToast();
  await testKeyboard();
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
    'Browser smoke passed: authenticated runtime, rail and side panel, access card, lost and ended runtime, palette connect, toasts, diagnostics download, palette and keyboard areas, no external requests.',
  );
} finally {
  await app.close();
}
