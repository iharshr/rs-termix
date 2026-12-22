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
  await page.route('**/api/**', async (route) => {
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
    else if (url.pathname === '/api/files') {
      const data = route.request().postDataJSON();
      calls.push(data);
      assert.equal(data.address, 'files.invalid');
      assert.equal(data.host_id, 'synthetic');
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
  await page.getByRole('button', { name: 'Upload 1 entries' }).click();
  await page.getByRole('button', { name: 'Replace file' }).click();
  await page.getByText('Upload complete', { exact: true }).waitFor();
  assert.deepEqual(
    calls.filter((c) => c.action === 'upload').map((c) => c.replace),
    [false, true],
  );
  await page.getByRole('button', { name: '📁 documents', exact: true }).click();
  await page.waitForFunction(() => document.querySelector('input') !== null);
  await page
    .getByLabel('Remote folder', { exact: true })
    .evaluate((el) => el.value);
  await page.getByRole('button', { name: 'Disconnect', exact: true }).click();
  await page.getByRole('combobox').selectOption('ftp');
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
