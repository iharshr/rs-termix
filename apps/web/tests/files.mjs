// All remote operations are intercepted; no SSH or FTP connection occurs.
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
    id: 'synthetic',
    name: 'Files test',
    address: 'files.invalid',
    port: 22,
    username: 'tester',
    folder: '',
    tags: [],
    pinned: false,
  };
  const calls = [];
  let conflict = true;
  let failFirstBrowse = true;
  let bookmarks = ["./deploy space/'雪"];
  const tickets = [];
  let uploadGate;
  async function destinationLocked(locked) {
    await page.waitForFunction((locked) => {
      const go = [...document.querySelectorAll('.file-manager button')].find(
        (button) => button.textContent.trim() === 'Go',
      );
      return go && go.disabled === locked;
    }, locked);
    const controls = [
      page
        .locator('.bookmark-row')
        .getByRole('button', { name: 'Files', exact: true }),
      page.getByRole('button', { name: 'Go', exact: true }),
      page.getByRole('button', { name: 'Up', exact: true }),
      page.getByRole('button', { name: 'Open scripts', exact: true }),
      page.getByLabel('Choose files', { exact: true }),
      page.getByLabel('Choose folder', { exact: true }),
    ];
    const crumbs = page
      .getByRole('navigation', { name: 'Remote folder breadcrumbs' })
      .getByRole('button');
    assert.ok(
      await crumbs.count(),
      'breadcrumbs exist for destination lock checks',
    );
    controls.push(...(await crumbs.all()));
    for (const control of controls)
      assert.equal(
        await control.isDisabled(),
        locked,
        `destination control lock: ${(await control.getAttribute('aria-label')) || (await control.textContent())}`,
      );
  }
  await page.route('**/api/**', async (route) => {
    if (new URL(route.request().url()).pathname === '/api/layouts')
      return route.fulfill({ json: { layouts: {} } });
    const url = new URL(route.request().url());
    let body;
    if (url.pathname === '/api/hosts') body = [host];
    else if (url.pathname === '/api/runtime')
      body = {
        terminalEnabled: true,
        aiConfigured: false,
        version: 'test',
        uptimeSeconds: 0,
      };
    else if (url.pathname === '/api/bookmarks') {
      const data = route.request().postDataJSON();
      assert.equal(data.host_id, host.id);
      assert.equal(data.password, undefined);
      if (data.action === 'save')
        bookmarks = [...new Set([...bookmarks, data.path])];
      if (data.action === 'remove')
        bookmarks = bookmarks.filter((p) => p !== data.path);
      body = { paths: bookmarks };
    } else if (url.pathname === '/api/status') {
      body = { generation: 0, prompts: [], vpn: null };
    } else if (url.pathname === '/api/network') {
      // The top bar asks once whether there is a VPN.
      body = { rows: [] };
    } else if (url.pathname === '/api/scripts') {
      const input = route.request().postDataJSON();
      assert.equal(input.action, 'list');
      assert.equal(input.hostId, host.id);
      body = { scripts: [] };
    } else if (url.pathname === '/api/terminal-ticket') {
      tickets.push(route.request().postDataJSON());
      await route.fulfill({
        status: 409,
        json: { error: 'Synthetic terminal stopped' },
      });
      return;
    } else if (url.pathname === '/api/files') {
      const data = route.request().postDataJSON();
      calls.push(data);
      if (data.action === 'upload' && uploadGate) await uploadGate;
      if (data.action === 'list' && failFirstBrowse) {
        failFirstBrowse = false;
        await route.fulfill({
          status: 404,
          json: { error: 'Synthetic folder unavailable' },
        });
        return;
      }
      assert.equal(data.address, 'files.invalid');
      assert.equal(data.host_id, 'synthetic');
      if (data.action === 'list' && data.path === './many') {
        const entries = Array.from({ length: 55 }, (_, i) => ({
          name: `report-${String(i).padStart(2, '0')}.txt`,
          directory: false,
          size: i,
        }));
        await route.fulfill({ json: { entries } });
        return;
      }
      if (data.action === 'upload' && conflict && !data.replace) {
        conflict = false;
        await route.fulfill({ status: 409, json: { error: 'File exists' } });
        return;
      }
      body =
        data.action === 'list'
          ? {
              entries: [
                { name: 'documents', directory: true, size: 0 },
                { name: 'hello.txt', directory: false, size: 4 },
              ],
            }
          : data.action === 'upload_copy'
            ? { saved_path: data.path.replace('hello.txt', 'hello (2).txt') }
            : data.action === 'download'
              ? { data: 'dGVzdA==' }
              : {};
    } else throw new Error('Unexpected API ' + url.pathname);
    await route.fulfill({ json: body });
  });
  await page.goto(server.resolvedUrls.local[0] + '#token=synthetic');
  await page
    .getByRole('button', { name: 'Actions for Files test', exact: true })
    .click();
  await page
    .getByRole('button', { name: 'Files for Files test', exact: true })
    .click();
  assert.equal(calls.length, 0, 'opening file tab must not connect');
  await page.getByRole('button', { name: 'Connect and browse' }).click();
  await page
    .getByText('Synthetic folder unavailable', { exact: true })
    .waitFor();
  assert.equal(
    await page
      .getByRole('button', { name: 'Open terminal here', exact: true })
      .isDisabled(),
    true,
  );
  assert.equal(
    await page
      .getByRole('button', { name: 'Save folder', exact: true })
      .isDisabled(),
    true,
  );
  await page.getByRole('button', { name: 'Go', exact: true }).click();
  await page.getByRole('button', { name: 'Download hello.txt' }).waitFor();
  await page.getByLabel('Choose files', { exact: true }).setInputFiles({
    name: 'hello.txt',
    mimeType: 'text/plain',
    buffer: Buffer.from('test'),
  });
  assert.equal(
    calls.filter((c) => c.action === 'upload').length,
    0,
    'selection must not upload',
  );
  await page
    .locator('.bookmark-row')
    .getByRole('button', { name: 'Files', exact: true })
    .click();
  await page
    .getByRole('heading', {
      name: "Review upload to ./deploy space/'雪",
      exact: true,
    })
    .waitFor();
  assert.equal(
    await page.getByRole('button', { name: 'Upload 1 entry' }).count(),
    1,
    'bookmark keeps queued files',
  );
  await destinationLocked(false);
  let releaseUpload;
  uploadGate = new Promise((resolve) => {
    releaseUpload = resolve;
  });
  await Promise.all([
    page.waitForRequest(
      (request) =>
        request.url().endsWith('/api/files') &&
        request.postDataJSON()?.action === 'upload',
    ),
    page.getByRole('button', { name: 'Upload 1 entry', exact: true }).click(),
  ]);
  await destinationLocked(true);
  releaseUpload();
  uploadGate = undefined;
  await page
    .getByRole('button', { name: 'Replace file', exact: true })
    .waitFor();
  await destinationLocked(true);
  await page.getByRole('button', { name: 'Replace file' }).click();
  await page.getByText('Upload complete', { exact: true }).waitFor();
  assert.deepEqual(
    calls.filter((c) => c.action === 'upload').map((c) => c.replace),
    [false, true],
  );
  await destinationLocked(false);
  conflict = true;
  await page.getByLabel('Choose files', { exact: true }).setInputFiles({
    name: 'cancel.txt',
    mimeType: 'text/plain',
    buffer: Buffer.from('cancel'),
  });
  await page
    .getByRole('button', { name: 'Upload 1 entry', exact: true })
    .click();
  await page.getByRole('button', { name: 'Keep both', exact: true }).waitFor();
  await destinationLocked(true);
  await page.getByRole('button', { name: 'Cancel queue', exact: true }).click();
  await destinationLocked(false);
  conflict = true;
  await page.getByLabel('Choose files', { exact: true }).setInputFiles({
    name: 'hello.txt',
    mimeType: 'text/plain',
    buffer: Buffer.from('copy'),
  });
  await page
    .getByRole('button', { name: 'Upload 1 entry', exact: true })
    .click();
  await page.getByRole('button', { name: 'Keep both', exact: true }).waitFor();
  await destinationLocked(true);
  await page.getByRole('button', { name: 'Keep both', exact: true }).click();
  await page
    .getByText("Saved copy: ./deploy space/'雪/hello (2).txt", { exact: true })
    .waitFor();
  assert.equal(calls.find((c) => c.action === 'upload_copy').replace, false);
  assert.equal(
    calls.find((c) => c.action === 'upload_copy').path,
    "./deploy space/'雪/hello.txt",
    'Keep both stays at the reviewed batch destination',
  );
  await destinationLocked(false);
  await page.getByRole('button', { name: 'Open scripts', exact: true }).click();
  await page.getByRole('button', { name: 'New script', exact: true }).click();
  assert.equal(
    await page.getByLabel('Working directory', { exact: true }).inputValue(),
    "./deploy space/'雪",
  );
  assert.equal(tickets.length, 0, 'handoff must not run scripts or connect');
  await page
    .getByRole('button', {
      name: 'Close Scripts · Files test tab',
      exact: true,
    })
    .click();
  await page
    .getByRole('tab', { name: 'Files · Files test', exact: true })
    .click();
  await page.getByRole('button', { name: 'documents', exact: true }).click();
  await page.waitForFunction(() =>
    [...document.querySelectorAll('input')].some(
      (el) => el.value === "./deploy space/'雪/documents",
    ),
  );
  await page
    .getByLabel('Remote folder', { exact: true })
    .evaluate((el) => el.value);
  await page
    .getByRole('button', { name: 'Open terminal here', exact: true })
    .click();
  // A saved host opens without a second confirmation.
  await page.getByText('Synthetic terminal stopped', { exact: true }).waitFor();
  assert.equal(tickets[0].directory, "./deploy space/'雪/documents");
  assert.equal(tickets[0].hostId, host.id);
  await Promise.all([
    page.waitForResponse('**/api/terminal-ticket'),
    page.getByRole('button', { name: 'Reconnect', exact: true }).click(),
  ]);
  assert.equal(tickets[1].directory, tickets[0].directory);
  await page
    .getByRole('button', { name: 'Open session files', exact: true })
    .click();
  await page.getByRole('button', { name: 'Save folder', exact: true }).click();
  await page
    .getByRole('button', { name: 'Folder saved', exact: true })
    .waitFor();
  assert.ok(bookmarks.includes("./deploy space/'雪/documents"));
  await page
    .getByRole('button', {
      name: "Remove saved folder ./deploy space/'雪/documents",
      exact: true,
    })
    .click();
  await page
    .getByRole('button', { name: 'Save folder', exact: true })
    .waitFor();
  await page.setViewportSize({ width: 390, height: 844 });
  const backdrop = page.getByRole('button', {
    name: 'Close sidebar',
    exact: true,
  });
  if (await backdrop.isVisible()) await backdrop.click();
  assert.equal(
    await backdrop.isVisible(),
    false,
    'mobile file view has no drawer overlay',
  );
  const manager = page.locator('.file-manager');
  assert.ok(await manager.isVisible(), 'file manager visible at phone width');
  assert.ok(
    await manager.evaluate((el) => el.scrollWidth <= el.clientWidth),
    'file manager content fits phone width',
  );
  const mobileGo = page.getByRole('button', { name: 'Go', exact: true });
  await mobileGo.scrollIntoViewIfNeeded();
  await mobileGo.click({ trial: true });
  const bounds = await mobileGo.boundingBox();
  assert.ok(
    bounds &&
      bounds.x >= 0 &&
      bounds.y >= 0 &&
      bounds.x + bounds.width <= 390 &&
      bounds.y + bounds.height <= 844,
    'Go is visible inside the phone screen',
  );
  assert.ok(
    await page.getByLabel('Remote folder', { exact: true }).isVisible(),
    'remote folder control visible on phone',
  );
  await page.setViewportSize({ width: 1280, height: 800 });
  await page.getByLabel('Remote folder', { exact: true }).fill('./many');
  await page.getByRole('button', { name: 'Go', exact: true }).click();
  await page.getByText('1–50 of 55', { exact: true }).waitFor();
  assert.equal(await manager.locator('tbody tr').count(), 50);
  await page.getByRole('button', { name: 'Next', exact: true }).click();
  await page.getByText('51–55 of 55', { exact: true }).waitFor();
  assert.equal(await manager.locator('tbody tr').count(), 5);
  await page.getByLabel('Filter this folder').fill('REPORT-08');
  await page.getByRole('button', { name: 'Download report-08.txt' }).waitFor();
  assert.equal(await manager.locator('tbody tr').count(), 1);
  await page
    .getByRole('button', { name: 'Close Files · Files test tab', exact: true })
    .click();
  await page.getByRole('tab', { name: /Files test · documents/ }).click();
  await page
    .getByRole('button', { name: 'Open session files', exact: true })
    .click();
  assert.equal(
    await page.getByLabel('Starting folder').inputValue(),
    tickets[0].directory,
  );
  await page.getByRole('button', { name: 'Connect and browse' }).click();
  await page.getByRole('button', { name: 'Disconnect', exact: true }).click();
  await page.getByRole('combobox').selectOption('ftp');
  assert.equal(
    await page.locator('.bookmarks').count(),
    0,
    'FTP cannot use SFTP bookmarks',
  );
  await page.getByText(/FTP sends passwords/).waitFor();
  await page.getByLabel('FTP password').fill('synthetic-only');
  await page.getByRole('button', { name: 'Connect and browse' }).click();
  await page.getByRole('button', { name: 'Disconnect', exact: true }).click();
  await page.getByRole('combobox').selectOption('ftp');
  assert.equal(await page.getByLabel('FTP password').inputValue(), '');
  console.log('File manager mock browser checks passed');
} finally {
  await browser.close();
  await server.close();
}
