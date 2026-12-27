// Synthetic account transport only: no GitHub, credentials, repositories or keychain.
import { chromium } from 'playwright-core';
import { createServer } from 'vite';
import assert from 'node:assert/strict';
import { readFile } from 'node:fs/promises';
import { assertNoOverflow, until } from './harness.mjs';
const server = await createServer({ server: { host: '127.0.0.1', port: 0 } });
await server.listen();
let browser;
try {
  browser = await chromium.launch({
    executablePath: process.env.CHROME_PATH || '/usr/bin/google-chrome',
    headless: true,
    args: ['--no-sandbox', '--disable-dev-shm-usage'],
  });
  const page = await browser.newPage({
    viewport: { width: 1440, height: 1100 },
  });
  const calls = [],
    errors = [],
    external = [];
  let enabled = true,
    // The action whose next request fails. Named, so that a status poll cannot
    // take the failure meant for a click.
    failNext = '',
    // Set to a promise to keep the next status poll in flight.
    holdStatus,
    // The same for the next "Sync now".
    holdSync,
    held = 0,
    stale = false,
    diagnosticsFail = false,
    diagnosticsAuth,
    hostLoads = 0;
  const defaults = {
    railPinned: false,
    sidebarOpen: true,
    splitStacked: false,
    sidebarWidth: 290,
  };
  let state = {
    configured: true,
    managed: true,
    oauth: false,
    cliAvailable: true,
    needsSetup: false,
    login: '',
    code: '',
    repo: '',
    detail: '',
    automatic: false,
    remembered: false,
    busy: false,
    ticket: '',
    generation: 0,
    lastSync: 0,
    settings: { ...defaults },
  };
  const base = server.resolvedUrls.local[0];
  const opened = [];
  await page.context().grantPermissions(['clipboard-read', 'clipboard-write'], {
    origin: new URL(base).origin,
  });
  await page.context().route('**/*', async (route) => {
    const r = route.request();
    if (new URL(r.url()).origin === new URL(base).origin)
      return route.continue();
    opened.push({ url: r.url(), referrer: r.headers().referer });
    return route.fulfill({
      contentType: 'text/html',
      body: '<p>Simulated GitHub</p>',
    });
  });
  page.on('pageerror', (e) => errors.push(e.message));
  await page.route('**/*', async (route) => {
    const url = new URL(route.request().url());
    if (url.origin !== new URL(base).origin) {
      external.push(url.href);
      return route.abort();
    }
    if (!url.pathname.startsWith('/api/')) return route.continue();
    if (url.pathname === '/api/layouts')
      return route.fulfill({ json: { layouts: {} } });
    let body = [];
    if (url.pathname === '/api/runtime')
      body = {
        version: 'fixture',
        uptimeSeconds: 0,
        syncEnabled: enabled,
        terminalEnabled: false,
        aiConfigured: false,
        command: enabled ? null : 'rs-termix serve',
      };
    if (url.pathname === '/api/hosts') {
      hostLoads++;
      body = [];
    }
    if (url.pathname === '/api/diagnostics') {
      diagnosticsAuth = route.request().headers().authorization;
      return diagnosticsFail
        ? route.fulfill({ status: 500, json: { error: 'Synthetic failure' } })
        : route.fulfill({
            contentType: 'text/plain; charset=utf-8',
            body: 'synthetic diagnostics report',
          });
    }
    if (url.pathname === '/api/sync') {
      const op = route.request().postDataJSON();
      calls.push(op);
      assert.equal(route.request().headers()['x-rs-termix-request'], '1');
      if (holdStatus && op.action === 'status') {
        const wait = holdStatus;
        holdStatus = undefined;
        held++;
        await wait;
      }
      if (holdSync && op.action === 'sync') {
        const wait = holdSync;
        holdSync = undefined;
        await wait;
      }
      if (failNext === op.action) {
        failNext = '';
        return route.fulfill({
          status: 400,
          json: { error: 'Synthetic conflict; refresh and preview again.' },
        });
      }
      if (op.action === 'login' || op.action === 'login-oauth') {
        state.configured = true;
        state.oauth = op.action === 'login-oauth';
        state.code = 'TEST-CODE';
      }
      if (op.action === 'setup') {
        assert.deepEqual(op, { action: 'setup' });
        state.needsSetup = false;
        state.detail = 'Created private repository fixture/rs-termix-config.';
      }
      if (op.action === 'check-install') {
        assert.deepEqual(op, { action: 'check-install' });
        state.needsSetup = false;
        state.detail = 'Found private repository fixture/rs-termix-config.';
      }
      if (op.action === 'token') {
        state.login = 'fixture';
        state.code = '';
      }
      if (op.action === 'preview') {
        state.ticket = 'review-fixture';
        state.repo = op.repo;
        state.detail =
          'Preview: settings, profiles, scripts, bookmarks, tunnels and VPN. No writes.';
      }
      if (op.action === 'enable') {
        assert.equal(op.ticket, state.ticket);
        state.automatic = true;
        state.remembered = op.remember;
        state.ticket = '';
      }
      if (op.action === 'pause') {
        state.automatic = false;
        state.remembered = false;
        state.ticket = '';
      }
      if (op.action === 'settings') state.settings = op.settings;
      if (op.action === 'keep-mine' || op.action === 'accept-theirs') {
        if (stale) {
          state.held =
            stale === 'gone'
              ? state.held.filter((h) => h.review !== op.hold)
              : state.held.map((h) =>
                  h.review === op.hold
                    ? { ...h, review: `${h.review}-new`, scripts: 3 }
                    : h,
                );
          stale = false;
          // The engine also keeps the error as the status detail.
          state.detail =
            'That change is different now. Review the held changes again.';
          return route.fulfill({
            status: 400,
            json: { error: state.detail },
          });
        }
        assert(state.held.some((h) => h.review === op.hold));
        state.held = state.held.filter((h) => h.review !== op.hold);
      }
      if (op.action === 'logout')
        state = {
          ...state,
          oauth: false,
          needsSetup: false,
          login: '',
          code: '',
          automatic: false,
          remembered: false,
          ticket: '',
        };
      body = state;
    }
    return route.fulfill({ json: body });
  });
  await page.goto(base);
  await until(() => calls.some((c) => c.action === 'status'));
  assert(
    !calls.some((c) => c.action === 'settings'),
    'Startup must not persist settings',
  );
  await page
    .getByRole('button', { name: 'GitHub account & sync', exact: true })
    .click();
  await page.getByText('rs-termix-config', { exact: true }).waitFor();
  assert.equal(
    await page
      .locator('.account-panel')
      .evaluate((node) => getComputedStyle(node).paddingLeft),
    '16px',
  );
  assert.equal(await page.getByLabel('GitHub App client ID').count(), 0);
  assert.equal(await page.getByText(/GitHub CLI/).count(), 0);
  const deviceTab = page.waitForEvent('popup', { timeout: 6000 });
  await page
    .getByRole('button', { name: 'Sign in with GitHub', exact: true })
    .click();
  await page.getByText('TEST-CODE', { exact: true }).waitFor();
  const device = await deviceTab;
  await device.getByText('Simulated GitHub').waitFor({ timeout: 6000 });
  assert.equal(await device.evaluate(() => window.opener === null), true);
  assert.deepEqual(opened, [
    { url: 'https://github.com/login/device', referrer: undefined },
  ]);
  await device.close();
  await page.bringToFront();
  assert.equal(
    await page.evaluate(() => navigator.clipboard.readText()),
    'TEST-CODE',
  );
  assert.equal(
    await page
      .getByRole('link', { name: 'github.com/login/device', exact: true })
      .getAttribute('href'),
    'https://github.com/login/device',
  );
  assert.deepEqual(
    calls.find((c) => c.action === 'login'),
    { action: 'login' },
  );
  state.login = 'fixture';
  state.code = '';
  state.repo = 'fixture/rs-termix-config';
  state.needsSetup = true;
  await page.getByRole('button', { name: 'Refresh status' }).click();
  const install = page.getByRole('link', {
    name: 'Install or configure rs-termix-sync',
  });
  assert.equal(
    await install.getAttribute('href'),
    'https://github.com/apps/rs-termix-sync/installations/new',
  );
  await page.setViewportSize({ width: 390, height: 880 });
  await assertNoOverflow(page);
  const installTab = page.waitForEvent('popup', { timeout: 6000 });
  await install.click();
  const installation = await installTab;
  await installation.getByText('Simulated GitHub').waitFor({ timeout: 6000 });
  await installation.close();
  await page.bringToFront();
  await page.evaluate(() => window.dispatchEvent(new Event('focus')));
  await page
    .getByText('Found private repository fixture/rs-termix-config.')
    .waitFor({ timeout: 6500 });
  assert(!calls.some((c) => c.action === 'setup' || c.useCli));
  state.needsSetup = true;
  await page.getByRole('button', { name: 'Refresh status' }).click();
  const retrySetup = page.getByRole('button', {
    name: 'Retry private repository setup',
  });
  await retrySetup.waitFor();
  // One primary action, so the preview steps back until setup is done.
  assert.equal(await retrySetup.getAttribute('data-variant'), 'primary');
  assert.equal(
    await page
      .getByRole('button', { name: 'Preview encrypted sync' })
      .getAttribute('data-variant'),
    'secondary',
  );
  // A failed automatic check is ended by a status poll, not only by another
  // check.
  const checks = () => calls.filter((c) => c.action === 'check-install').length;
  failNext = 'check-install';
  const checkFailed = page
    .getByRole('alert')
    .filter({ hasText: 'Synthetic conflict' });
  await checkFailed.waitFor();
  const checked = checks();
  await checkFailed.waitFor({ state: 'detached' });
  assert.equal(checks(), checked);
  await retrySetup.click();
  await page
    .getByText('Created private repository fixture/rs-termix-config.')
    .waitFor();
  assert.equal(
    await page
      .getByLabel('Configuration repository')
      .getAttribute('placeholder'),
    state.repo,
  );
  assert(!calls.some((c) => c.action === 'preview' || c.action === 'enable'));
  await page.getByRole('button', { name: 'Sign out & forget device' }).click();
  const restricted = page.getByRole('button', {
    name: 'Restricted · GitHub App',
  });
  const oauth = page.getByRole('button', { name: 'Automatic setup · OAuth' });
  await oauth.waitFor();
  assert.equal(await restricted.getAttribute('aria-pressed'), 'true');
  await oauth.click();
  assert.equal(await oauth.getAttribute('aria-pressed'), 'true');
  await page
    .getByText(/all accessible public and private repositories/)
    .waitFor();
  await assertNoOverflow(page);
  const oauthTab = page.waitForEvent('popup', { timeout: 6000 });
  await page
    .getByRole('button', { name: 'Sign in with GitHub OAuth', exact: true })
    .click();
  const confirm = await oauthTab;
  await confirm.getByText('Simulated GitHub').waitFor({ timeout: 6000 });
  await confirm.close();
  await page.bringToFront();
  assert.deepEqual(
    calls.find((c) => c.action === 'login-oauth'),
    { action: 'login-oauth' },
  );
  assert.equal(await oauth.count(), 0);
  await page.getByText(/Authorize rs-termix Automatic Sync/).waitFor();
  const before = calls.length;
  state.login = 'fixture';
  state.code = '';
  state.needsSetup = true;
  state.detail = 'OAuth could not provision the repository.';
  await page.getByRole('button', { name: 'Refresh status' }).click();
  const retry = page.getByRole('button', { name: 'Retry OAuth setup' });
  await retry.waitFor();
  assert.equal(await install.count(), 0);
  assert.equal(await page.getByText(/GitHub CLI/).count(), 0);
  assert.equal(await page.getByLabel('Sync passphrase').count(), 0);
  await retry.click();
  await page.getByText(/OAuth sync repository/).waitFor();
  assert.equal(
    await page
      .getByRole('link', { name: 'Authorized OAuth Apps on GitHub' })
      .getAttribute('href'),
    'https://github.com/settings/applications',
  );
  const passphrase = page.getByLabel('Sync passphrase', { exact: true });
  await passphrase.waitFor();
  assert.equal(await page.getByLabel('Configuration repository').count(), 0);
  assert(
    !calls
      .slice(before)
      .some(
        (c) =>
          c.action === 'check-install' ||
          c.useCli ||
          c.action === 'preview' ||
          c.action === 'enable',
      ),
  );
  await passphrase.fill('temporary fixture only');
  await page.getByRole('button', { name: 'Preview encrypted sync' }).click();
  await page.getByText('Review before enabling', { exact: true }).waitFor();
  assert.equal(
    calls.find((c) => c.action === 'preview').repo,
    'fixture/rs-termix-config',
  );
  await page.getByRole('button', { name: 'Sign out & forget device' }).click();
  await restricted.waitFor();
  assert.equal(await restricted.getAttribute('aria-pressed'), 'true');
  await page.setViewportSize({ width: 1440, height: 1100 });
  state.managed = false;
  state.configured = false;
  state.repo = '';
  state.detail = '';
  await page.getByRole('button', { name: 'Refresh status' }).click();
  await page.getByLabel('GitHub App client ID').fill('public-fixture-id');
  assert.equal(await oauth.count(), 0);
  await page.evaluate(() => {
    window.open = () => null;
  });
  await page
    .getByRole('button', { name: 'Sign in with GitHub', exact: true })
    .click();
  await page.getByText('TEST-CODE', { exact: true }).waitFor();
  await page.getByText(/GitHub did not open/).waitFor();
  await page
    .getByText('Use a fine-grained access token', { exact: true })
    .click();
  await page
    .getByLabel('GitHub access token', { exact: true })
    .fill('synthetic-token');
  await page
    .getByRole('button', { name: 'Connect with token', exact: true })
    .click();
  await page.getByRole('heading', { name: 'Signed in as fixture' }).waitFor();
  await page
    .getByLabel('Configuration repository', { exact: true })
    .fill('fixture/private-config');
  await page
    .getByLabel('Sync passphrase', { exact: true })
    .fill('synthetic-passphrase');
  await page
    .getByRole('button', { name: 'Preview encrypted sync', exact: true })
    .click();
  await page.getByRole('heading', { name: 'Review before enabling' }).waitFor();
  assert.equal(
    await page.getByLabel('Sync passphrase', { exact: true }).inputValue(),
    '',
  );
  assert(!calls.some((c) => c.action === 'enable'), 'Preview never applies');
  await page
    .getByLabel('Configuration repository', { exact: true })
    .fill('fixture/changed-config');
  assert.equal(
    await page.getByRole('heading', { name: 'Review before enabling' }).count(),
    0,
  );
  await page
    .getByLabel('Sync passphrase', { exact: true })
    .fill('synthetic-passphrase');
  await page
    .getByRole('button', { name: 'Preview encrypted sync', exact: true })
    .click();
  await page.getByRole('heading', { name: 'Review before enabling' }).waitFor();
  await page.getByRole('checkbox').check();
  await page
    .getByRole('button', {
      name: 'Apply reviewed changes & enable automatic sync',
      exact: true,
    })
    .click();
  await page.getByRole('button', { name: 'Sync now', exact: true }).waitFor();
  const previousLoads = hostLoads;
  state.generation++;
  state.settings = { ...defaults, sidebarWidth: 330 };
  await page
    .getByRole('button', { name: 'Refresh status', exact: true })
    .click();
  await until(() => hostLoads > previousLoads);
  assert.equal(
    await page
      .getByRole('slider', { name: 'Resize sidebar', exact: true })
      .getAttribute('aria-valuenow'),
    '330',
  );
  await page
    .getByRole('slider', { name: 'Resize sidebar', exact: true })
    .press('ArrowRight');
  await until(() =>
    calls.some(
      (c) => c.action === 'settings' && c.settings.sidebarWidth === 340,
    ),
  );
  const mine = { address: 'old.example', port: 22, username: 'demo' };
  const profile = {
    address: 'new.example',
    port: 2200,
    username: 'deploy',
  };
  const hold = (review, label, extra) => ({
    review,
    label,
    deleted: false,
    edited: false,
    local: mine,
    remote: profile,
    key: false,
    scripts: 0,
    folders: 0,
    remoteScripts: 0,
    remoteFolders: 0,
    ...extra,
  });
  const refresh = page.getByRole('button', {
    name: 'Refresh status',
    exact: true,
  });
  const heldSection = page.getByRole('region', {
    name: 'Changes waiting for your decision',
  });
  assert.equal(await heldSection.count(), 0);
  state.held = [
    hold('hold-keep', 'Build box', { remoteScripts: 2 }),
    hold('hold-accept', '<b>Database</b>', {
      deleted: true,
      edited: true,
      remote: null,
      key: true,
      scripts: 2,
      folders: 1,
    }),
    hold('hold-gone', 'Old server', { local: null }),
    // Both devices moved it to the same destination, so the key stays.
    hold('hold-stale', 'Worker', {
      edited: true,
      local: profile,
      key: true,
      scripts: 1,
    }),
  ];
  state.detail =
    'Encrypted workspace is up to date. 4 change(s) from another device are on hold because of SYNTHETIC-NOTICE.';
  await refresh.click();
  const badge = page.getByRole('button', { name: '4 changes waiting' });
  await badge.click();
  const focused = (locator) =>
    until(() => locator.evaluate((node) => node === document.activeElement));
  await focused(heldSection);
  await page
    .getByText('Encrypted workspace is up to date.', { exact: true })
    .waitFor();
  assert.equal(await page.getByText(/SYNTHETIC-NOTICE/).count(), 0);
  const entry = (name) => heldSection.getByRole('listitem', { name });
  const button = (name, action) =>
    entry(name).getByRole('button', { name: action, exact: true });
  const decisions = () =>
    calls.filter((c) => ['keep-mine', 'accept-theirs'].includes(c.action));
  await entry('Build box')
    .getByText(
      'Another device changed where this host connects, to deploy@new.example port 2200.',
    )
    .waitFor();
  await entry('Build box')
    .getByText('This device connects to demo@old.example port 22.')
    .waitFor();
  await entry('Build box')
    .getByText('Keeping yours removes 2 saved scripts from your other devices.')
    .waitFor();
  const database = entry('<b>Database</b>');
  await database.getByText('Another device deleted this host.').waitFor();
  await database
    .getByText(
      'This device connects to demo@old.example port 22 (edited here).',
    )
    .waitFor();
  await database
    .getByText(
      'Accepting removes this host, its private key, 2 saved scripts and 1 saved folder from this device.',
    )
    .waitFor();
  await entry('Old server')
    .getByText('You deleted it on this device.')
    .waitFor();
  await entry('Old server')
    .getByText('Keeping yours removes this host from your other devices.')
    .waitFor();
  await entry('Worker')
    .getByText(
      "Accepting replaces this host's details, including your edits, and removes 1 saved script from this device.",
    )
    .waitFor();
  for (const width of [390, 1280]) {
    await page.setViewportSize({ width, height: 900 });
    await assertNoOverflow(page);
  }
  // Keeping mine asks first when it removes something elsewhere.
  const dialog = page.getByRole('dialog');
  const answer = (name) => dialog.getByRole('button', { name, exact: true });
  await button('Build box', 'Keep mine').click();
  await dialog
    .getByText('Remove 2 saved scripts from your other devices?')
    .waitFor();
  await focused(answer('Cancel'));
  await page.keyboard.press('Escape');
  await focused(button('Build box', 'Keep mine'));
  assert.equal(decisions().length, 0);
  await button('Build box', 'Keep mine').click();
  await answer('Remove and keep mine').click();
  await entry('Build box').waitFor({ state: 'detached' });
  await focused(heldSection);
  assert.deepEqual(decisions(), [{ action: 'keep-mine', hold: 'hold-keep' }]);
  const accept = button('<b>Database</b>', 'Accept theirs');
  await accept.click();
  await dialog
    .getByText(
      'Remove this host, its private key, 2 saved scripts and 1 saved folder from this device?',
    )
    .waitFor();
  await page.keyboard.press('Escape');
  await focused(accept);
  assert.equal(decisions().length, 1);
  await accept.press('Enter');
  await answer('Remove and accept').click();
  await database.waitFor({ state: 'detached' });
  await focused(heldSection);
  assert.deepEqual(decisions().at(-1), {
    action: 'accept-theirs',
    hold: 'hold-accept',
  });
  await button('Old server', 'Keep mine').click();
  await dialog.getByText('Remove this host from your other devices?').waitFor();
  assert.equal(decisions().length, 2, 'No deletion before the confirmation');
  await answer('Remove and keep mine').click();
  await entry('Old server').waitFor({ state: 'detached' });
  assert.equal(decisions().at(-1).hold, 'hold-gone');
  stale = true;
  await button('Worker', 'Keep mine').click();
  await page.getByText(/so nothing was applied/).waitFor();
  await entry('Worker')
    .getByText(
      "Accepting replaces this host's details, including your edits, and removes 3 saved scripts from this device.",
    )
    .waitFor();
  assert.equal(calls.at(-1).action, 'status');
  assert.equal(
    await page.getByText(/That change is different now/).count(),
    0,
    'One explanation only',
  );
  await button('Worker', 'Keep mine').click();
  await heldSection.waitFor({ state: 'detached' });
  await focused(page.getByRole('heading', { name: 'Signed in as fixture' }));
  assert.equal(decisions().at(-1).hold, 'hold-stale-new');
  assert.equal(await page.getByText(/so nothing was applied/).count(), 0);
  assert.equal(await page.getByRole('button', { name: /waiting$/ }).count(), 0);

  // The other device undid its change before the decision arrived.
  state.held = [hold('hold-undone', 'Cache', {})];
  await refresh.click();
  stale = 'gone';
  await button('Cache', 'Keep mine').click();
  const gone = page.getByText(
    'That change is no longer waiting. Nothing was applied.',
  );
  await gone.waitFor();
  assert.equal(await heldSection.count(), 0);
  await refresh.click();
  await gone.waitFor({ state: 'detached' });
  assert.equal(await page.getByText(/That change is different now/).count(), 0);

  // A question whose change vanished does not come back with it.
  const returning = [hold('hold-returns', 'Cache', {})];
  state.held = returning;
  await refresh.click();
  await button('Cache', 'Accept theirs').click();
  await dialog.waitFor();
  state.held = [];
  await dialog.waitFor({ state: 'hidden' });
  state.held = returning;
  await refresh.click();
  await entry('Cache').waitFor();
  assert.equal(await dialog.count(), 0);
  state.held = [];
  await refresh.click();
  await heldSection.waitFor({ state: 'detached' });

  await page.evaluate(() =>
    sessionStorage.setItem('termix-token', 'fixture-token'),
  );
  const diagnostics = page.getByRole('button', {
    name: 'Download diagnostics',
  });
  const downloading = page.waitForEvent('download', { timeout: 6000 });
  await diagnostics.click();
  const download = await downloading;
  assert.equal(download.suggestedFilename(), 'rs-termix-diagnostics.txt');
  assert.equal(
    await readFile(await download.path(), 'utf8'),
    'synthetic diagnostics report',
  );
  assert.equal(diagnosticsAuth, 'Bearer fixture-token');
  await page.getByText('Diagnostics saved to your downloads.').waitFor();
  await page.getByText(/so read it before sharing/).waitFor();
  diagnosticsFail = true;
  await diagnostics.click();
  await page
    .getByRole('alert')
    .filter({ hasText: 'Could not get diagnostics' })
    .waitFor();
  await page.evaluate(() => sessionStorage.removeItem('termix-token'));

  // A click during a status poll waits for it and is not dropped.
  let releaseStatus;
  holdStatus = new Promise((done) => (releaseStatus = done));
  await until(() => held === 1, 'a status poll held open');
  const syncs = () => calls.filter((c) => c.action === 'sync').length;
  const synced = syncs();
  await page.getByRole('button', { name: 'Sync now', exact: true }).click();
  await page.getByText('Working…').waitFor();
  assert.equal(syncs(), synced);
  releaseStatus();
  await until(() => syncs() === synced + 1, 'the waiting sync request');
  await page.getByText('Working…').waitFor({ state: 'detached' });

  failNext = 'sync';
  await page.getByRole('button', { name: 'Sync now', exact: true }).click();
  const conflict = page
    .getByRole('alert')
    .filter({ hasText: 'Synthetic conflict' });
  await conflict.waitFor();
  // The next status poll does not take the explanation away.
  const polled = calls.length;
  await until(() => calls.slice(polled).some((c) => c.action === 'status'));
  await page.getByText('Working…').waitFor({ state: 'detached' });
  assert.equal(await conflict.count(), 1);
  await page
    .getByRole('button', { name: 'Refresh status', exact: true })
    .click();
  await conflict.waitFor({ state: 'detached' });
  // A setting saved behind a failing request does not take its explanation.
  let releaseSync;
  holdSync = new Promise((done) => (releaseSync = done));
  failNext = 'sync';
  await page.getByRole('button', { name: 'Sync now', exact: true }).click();
  await until(() => !holdSync, 'a sync held open');
  const saves = () => calls.filter((c) => c.action === 'settings').length;
  const saved = saves();
  await page
    .getByRole('button', { name: 'Collapse sidebar', exact: true })
    .click();
  releaseSync();
  await until(() => saves() === saved + 1, 'the queued settings save');
  await page.getByText('Working…').waitFor({ state: 'detached' });
  await conflict.waitFor();
  // The same message again is a new failure, also after an action of the user
  // has put the first one behind it.
  const refreshStatus = page.getByRole('button', {
    name: 'Refresh status',
    exact: true,
  });
  await refreshStatus.click();
  await conflict.waitFor({ state: 'detached' });
  failNext = 'status';
  await conflict.waitFor();
  // A status poll that works ends what a failed one reported.
  await conflict.waitFor({ state: 'detached' });
  failNext = 'status';
  await conflict.waitFor();
  await page.getByRole('button', { name: 'Sync now', exact: true }).click();
  await conflict.waitFor({ state: 'detached' });
  await page.getByText('Working…').waitFor({ state: 'detached' });
  failNext = 'status';
  await conflict.waitFor();
  await page.getByRole('button', { name: 'Pause sync', exact: true }).click();
  await page
    .getByRole('button', { name: 'Preview encrypted sync', exact: true })
    .waitFor();
  assert.equal(state.remembered, false);
  for (const width of [390, 700, 1280]) {
    await page.setViewportSize({ width, height: 900 });
    await assertNoOverflow(page);
  }
  assert(
    !(
      await page.evaluate(() =>
        JSON.stringify({ ...localStorage, ...sessionStorage }),
      )
    ).includes('synthetic-'),
  );
  await page
    .getByRole('button', { name: 'Sign out & forget device', exact: true })
    .click();
  await page
    .getByRole('button', { name: 'Sign in with GitHub', exact: true })
    .waitFor();
  enabled = false;
  calls.length = 0;
  await page.reload();
  await page
    .getByRole('button', { name: 'GitHub account & sync', exact: true })
    .click();
  await page
    .getByRole('heading', { name: 'Sync is off', exact: true })
    .waitFor();
  const off = page.locator('.account-panel .access-card');
  await off.getByText('rs-termix serve --enable-sync').waitFor();
  await off.getByRole('button', { name: 'Copy', exact: true }).click();
  await off.getByRole('button', { name: 'Copied', exact: true }).waitFor();
  assert.equal(
    await page.evaluate(() => navigator.clipboard.readText()),
    'rs-termix serve --enable-sync',
  );
  assert.equal(calls.length, 0, 'Disabled sync must never request account API');
  assert.deepEqual(external, []);
  assert.deepEqual(
    opened.map((o) => o.url),
    [
      'https://github.com/login/device',
      'https://github.com/apps/rs-termix-sync/installations/new',
      'https://github.com/login/device',
    ],
  );
  assert.deepEqual(errors, []);
  console.log(
    'Account: mocked login, review, auto sync, settings, conflict, held changes, diagnostics, pause, logout and responsive views passed.',
  );
} finally {
  await browser?.close();
  await server.close();
}
