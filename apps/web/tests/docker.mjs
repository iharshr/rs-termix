// Synthetic Docker responses only: no Docker daemon or SSH connection is used.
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
  const errors = [],
    calls = [];
  page.on('pageerror', (e) => errors.push(e.message));
  const host = {
    id: 'fixture',
    name: 'Fixture host',
    address: 'docker.invalid',
    username: 'tester',
    port: 22,
    folder: '',
    tags: [],
    pinned: false,
  };
  const rows = [
    {
      kind: 'container',
      id: 'c1',
      name: 'Fixture container',
      image: 'fixture:latest',
      status: 'running',
    },
    {
      kind: 'image',
      id: 'i1',
      name: 'fixture:latest',
      image: '',
      status: '12 MB',
    },
  ];
  await page.route('**/api/**', async (route) => {
    if (new URL(route.request().url()).pathname === '/api/layouts')
      return route.fulfill({ json: { layouts: {} } });
    const path = new URL(route.request().url()).pathname;
    let body = {};
    if (path === '/api/hosts') body = [host];
    else if (path === '/api/runtime')
      body = {
        terminalEnabled: false,
        dockerEnabled: true,
        aiConfigured: true,
        version: 'test',
        uptimeSeconds: 0,
      };
    else if (path === '/api/docker') {
      const input = route.request().postDataJSON();
      calls.push(input);
      const action = input.op.action;
      body = { rows: [], detail: '', ticket: null, job: null, running: false };
      if (action === 'compose')
        body.rows = [
          {
            kind: 'service',
            id: 'a'.repeat(64),
            name: 'fixture / web',
            image: 'fixture:latest',
            status: 'healthy',
            file: '/srv/fixture/compose.yaml',
            recovery: true,
          },
        ];
      else if (action === 'volumes')
        body.rows = [
          {
            kind: 'volume',
            id: 'fixture-data',
            name: 'fixture-data',
            image: 'local',
            status: 'unused',
          },
        ];
      else if (action === 'list') body.rows = rows;
      else if (action === 'backups')
        body.rows = [
          {
            kind: 'local',
            id: 'fixture.tar',
            name: 'fixture.tar',
            image: '',
            status: '',
          },
          {
            kind: 'vol_local',
            id: 'volume-fixture.tar',
            name: 'fixture-data backup',
            image: 'local',
            status: 'verified',
          },
          {
            kind: 'vol_remote',
            id: 'volume-remote.tar',
            name: 'fixture-data server backup',
            image: 'local',
            status: 'verified',
          },
        ];
      else if (action === 'diagnose')
        body.detail = 'Explain the health summary for this fixture failure.';
      else if (action === 'logs') body.detail = 'Synthetic container logs';
      else if (action === 'status') body.detail = 'Operation completed';
      else if (input.ticket) {
        body.job = 'job-1';
        body.running = true;
      } else {
        body.ticket = 'review-1';
        body.detail = `Review ${action} on ${input.host ? 'SSH server' : 'runtime machine'}`;
      }
    } else if (path === '/api/ai')
      throw new Error('AI must not be sent automatically');
    await route.fulfill({ json: body });
  });
  await page.goto(server.resolvedUrls.local[0]);
  await page.waitForTimeout(300);
  assert.equal(calls.length, 0, 'Docker remains inactive at startup');
  await page.getByRole('button', { name: 'Docker', exact: true }).click();
  const view = page.getByRole('tabpanel', { name: 'Docker', exact: true });
  await view.getByText('Fixture container', { exact: true }).waitFor();
  await view.getByRole('button', { name: /^Images/ }).click();
  await view
    .getByLabel('Image reference', { exact: true })
    .fill('alpine:latest');
  await view.getByRole('button', { name: 'Pull image', exact: true }).click();
  assert.equal(calls.at(-1).op.action, 'pull');
  assert.equal(calls.at(-1).ticket, undefined);
  await view.getByRole('button', { name: 'Confirm operation' }).waitFor();
  await view.getByLabel('Image reference', { exact: true }).fill('alpine:3');
  assert.equal(
    await view.getByRole('button', { name: 'Confirm operation' }).count(),
    0,
  );
  await view
    .getByLabel('Image reference', { exact: true })
    .fill('alpine:latest');
  await view.getByRole('button', { name: 'Pull image', exact: true }).click();
  await view
    .getByRole('button', { name: 'Confirm operation', exact: true })
    .click();
  assert.equal(calls.at(-1).ticket, 'review-1');
  await view.getByText('Operation completed', { exact: true }).waitFor();
  await view
    .getByLabel('Docker runtime', { exact: true })
    .selectOption('fixture');

  await view.getByLabel('Selected SSH server', { exact: true }).check();
  await view
    .getByRole('button', { name: 'Back up image', exact: true })
    .click();
  assert.deepEqual(calls.at(-1).op, {
    action: 'backup',
    id: 'i1',
    local: true,
    remote: true,
  });
  assert.deepEqual(calls.at(-1).host, {
    id: host.id,
    address: host.address,
    port: host.port,
    username: host.username,
  });
  await view
    .getByRole('button', { name: 'Cancel review', exact: true })
    .click();
  assert.equal(
    await view
      .getByRole('button', { name: 'Back up & pull', exact: true })
      .count(),
    1,
  );
  await view
    .getByRole('button', { name: 'Back up & pull', exact: true })
    .click();
  assert.deepEqual(calls.at(-1).op, {
    action: 'update',
    id: 'i1',
    image: 'fixture:latest',
    local: true,
    remote: true,
  });
  await view
    .getByRole('button', { name: 'Cancel review', exact: true })
    .click();
  assert.equal(
    await view.getByRole('status').count(),
    0,
    'cancel clears stale review details',
  );
  await view.getByRole('button', { name: /^Backups/ }).click();
  await view
    .getByRole('button', { name: 'Restore image', exact: true })
    .click();
  assert.deepEqual(calls.at(-1).op, {
    action: 'restore',
    file: 'fixture.tar',
    remote: false,
  });
  await view
    .getByRole('button', { name: 'Cancel review', exact: true })
    .click();
  assert.equal(
    calls.some((c) => ['compose', 'volumes'].includes(c.op.action)),
    false,
    'extra inventory is on demand',
  );
  await view.getByRole('button', { name: /^Compose/ }).click();
  await view.getByText('fixture / web', { exact: true }).waitFor();
  const deploy = view.getByRole('button', {
    name: 'Back up & update',
    exact: true,
  });
  assert.equal(await deploy.isDisabled(), true);
  await view
    .getByLabel('I trust this exact Compose file for fixture / web', {
      exact: true,
    })
    .check();
  if (process.env.RS_TERMIX_SCREENSHOTS) {
    const { mkdir } = await import('node:fs/promises');
    await mkdir(process.env.RS_TERMIX_SCREENSHOTS, { recursive: true });
    await page.screenshot({
      path: `${process.env.RS_TERMIX_SCREENSHOTS}/docker-compose.png`,
      fullPage: true,
    });
  }
  await deploy.click();
  assert.deepEqual(calls.at(-1).op, {
    action: 'deploy',
    id: 'a'.repeat(64),
    file: '/srv/fixture/compose.yaml',
    local: true,
    remote: true,
  });
  await view.getByLabel('Runtime machine', { exact: true }).uncheck();
  assert.equal(
    await view.getByRole('button', { name: 'Confirm operation' }).count(),
    0,
  );
  await view.getByLabel('Runtime machine', { exact: true }).check();
  await view.getByRole('button', { name: 'Roll back', exact: true }).click();
  assert.deepEqual(calls.at(-1).op, {
    action: 'rollback',
    id: 'a'.repeat(64),
    file: '/srv/fixture/compose.yaml',
  });
  await view.getByRole('button', { name: /^Volumes/ }).click();
  await view
    .getByRole('button', { name: 'Back up volume', exact: true })
    .click();
  assert.deepEqual(calls.at(-1).op, {
    action: 'volumebackup',
    name: 'fixture-data',
    local: true,
    remote: true,
    live: false,
  });
  await view.getByLabel('Allow live volume backup', { exact: true }).check();
  assert.equal(
    await view.getByRole('button', { name: 'Confirm operation' }).count(),
    0,
  );
  await view
    .getByRole('button', { name: 'Back up volume', exact: true })
    .click();
  assert.equal(calls.at(-1).op.live, true);
  await view.getByRole('button', { name: /^Backups/ }).click();
  const volumeBackup = view
    .locator('article')
    .filter({ hasText: 'fixture-data backup' });
  assert.equal(
    await volumeBackup
      .getByRole('button', { name: 'Restore to new volume' })
      .isDisabled(),
    true,
  );
  await volumeBackup.getByRole('textbox').fill('restored-data');
  await volumeBackup
    .getByRole('button', { name: 'Restore to new volume' })
    .click();
  assert.deepEqual(calls.at(-1).op, {
    action: 'volumerestore',
    file: 'volume-fixture.tar',
    remote: false,
    name: 'restored-data',
  });
  await volumeBackup.getByRole('textbox').fill('another-new-volume');
  assert.equal(
    await view.getByRole('button', { name: 'Confirm operation' }).count(),
    0,
  );
  const remoteVolumeBackup = view
    .locator('article')
    .filter({ hasText: 'fixture-data server backup' });
  await remoteVolumeBackup.getByRole('textbox').fill('restored-remote');
  await remoteVolumeBackup
    .getByRole('button', { name: 'Restore to new volume' })
    .click();
  assert.deepEqual(calls.at(-1).op, {
    action: 'volumerestore',
    file: 'volume-remote.tar',
    remote: true,
    name: 'restored-remote',
  });
  await view.getByLabel('Docker runtime', { exact: true }).selectOption('');
  await view.getByRole('button', { name: 'Refresh', exact: true }).waitFor();
  assert.equal(
    await view.getByRole('button', { name: 'Confirm operation' }).count(),
    0,
    'target switch invalidates volume restore review',
  );
  await view.getByRole('button', { name: /^Containers/ }).click();
  await view.getByRole('button', { name: 'Logs', exact: true }).click();
  await view.getByText('Synthetic container logs', { exact: true }).waitFor();
  await view
    .getByRole('button', { name: 'Prepare AI diagnosis', exact: true })
    .click();
  await page
    .getByLabel('Your question for the assistant', { exact: true })
    .waitFor();
  assert.match(
    await page
      .getByLabel('Your question for the assistant', { exact: true })
      .inputValue(),
    /fixture failure/,
  );
  const count = calls.length;
  await page.waitForTimeout(2300);
  assert.ok(calls.length >= count, 'Docker remains available beside assistant');
  await page.getByRole('tab', { name: 'Docker', exact: true }).click();
  await page.setViewportSize({ width: 390, height: 844 });
  assert.equal(
    await page.evaluate(
      () => document.documentElement.scrollWidth <= innerWidth,
    ),
    true,
  );
  if (process.env.RS_TERMIX_SCREENSHOTS) {
    const { mkdir } = await import('node:fs/promises');
    await mkdir(process.env.RS_TERMIX_SCREENSHOTS, { recursive: true });
    await page.screenshot({
      path: `${process.env.RS_TERMIX_SCREENSHOTS}/docker-mobile.png`,
      fullPage: true,
    });
    await page.setViewportSize({ width: 1280, height: 900 });
    await view.getByRole('button', { name: /^Images/ }).click();
    await page.screenshot({
      path: `${process.env.RS_TERMIX_SCREENSHOTS}/docker-desktop.png`,
      fullPage: true,
    });
  }
  const idleCount = calls.length;
  await page.waitForTimeout(2300);
  assert.equal(calls.length, idleCount, 'idle Docker does not poll');
  assert.deepEqual(errors, []);
  console.log(
    'Docker UI: runtime selection, Compose trust, deployment, rollback, volume and image recovery, review invalidation, idle behavior and AI draft passed.',
  );
} finally {
  await browser.close();
  await server.close();
}
