// Use the embedded UI and real SQLite settings, with no GitHub requests or credentials.
import assert from 'node:assert/strict';
import { launchApp, until } from './harness.mjs';

const app = await launchApp({ sync: true });
const { api, page } = app;
const read = async () => {
  const r = await api('/api/sync', 'POST', { action: 'status' });
  assert.equal(r.status(), 200);
  return r.json();
};
try {
  const info = await (await api('/api/runtime')).json();
  assert(info.syncEnabled && !info.terminalEnabled && !info.projectsEnabled);
  await page.goto(app.url);
  const account = page.getByRole('button', { name: 'GitHub account & sync' });
  await account.click();
  await page.getByRole('heading', { name: 'Connect GitHub' }).waitFor();
  await app.screenshot('account-web');
  const baseline = await read();
  assert.equal(baseline.configured, true);
  assert.equal(baseline.managed, true);
  assert.equal(baseline.oauth, false);
  assert.equal(baseline.needsSetup, false);
  assert.equal(await page.getByLabel('GitHub App client ID').count(), 0);
  await page.getByText('rs-termix-config', { exact: true }).waitFor();
  assert(
    await page.getByRole('button', { name: 'Sign in with GitHub' }).isEnabled(),
  );
  assert.equal(baseline.login, '');
  assert.equal(baseline.automatic, false);
  await page.getByRole('button', { name: 'Automatic setup · OAuth' }).click();
  await page
    .getByRole('button', { name: 'Sign in with GitHub OAuth', exact: true })
    .waitFor();
  await app.screenshot('account-oauth-web');
  const rejected = await api('/api/sync', 'POST', {
    action: 'login-oauth',
    repo: 'other/target',
  });
  assert.equal(rejected.status(), 400);
  assert.equal((await read()).code, '');
  await page.getByRole('button', { name: 'Restricted · GitHub App' }).click();
  const resize = page.getByRole('slider', { name: 'Resize sidebar' });
  await resize.press('ArrowRight');
  const width = baseline.settings.sidebarWidth + 10;
  await until(
    async () => (await read()).settings.sidebarWidth === width,
    'settings saved',
  );
  await page.reload();
  await until(
    async () => (await resize.getAttribute('aria-valuenow')) === String(width),
    'stored width restored',
  );
  const bad = await api('/api/sync', 'POST', {
    action: 'settings',
    settings: { ...baseline.settings, unknown: 'private-fixture' },
  });
  assert.equal(bad.status(), 400);
  assert.doesNotMatch(await bad.text(), /private-fixture/);
  assert.equal((await read()).settings.sidebarWidth, width);
  app.assertClean();
  console.log(
    'Embedded Account passed runtime gates, preference persistence, reload and schema checks.',
  );
} finally {
  await app.close();
}
