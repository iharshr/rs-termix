// Synthetic keys only. No real SSH destinations, filesystem identities or credentials.
import { generateKeyPairSync } from 'node:crypto';
import { launchApp } from './harness.mjs';
import { chromium } from 'playwright-core';
import { createServer } from 'vite';
import assert from 'node:assert/strict';
const server = await createServer({ server: { host: '127.0.0.1', port: 0 } });
await server.listen();
let browser;
try {
  browser = await chromium.launch({
    executablePath: process.env.CHROME_PATH || '/usr/bin/google-chrome',
    headless: true,
    args: ['--no-sandbox'],
  });
  const page = await browser.newPage({ viewport: { width: 390, height: 780 } });
  let hosts = [],
    writes = [];
  let failFirstSave = true;
  await page.route('**/api/**', async (route) => {
    if (new URL(route.request().url()).pathname === '/api/layouts')
      return route.fulfill({ json: { layouts: {} } });
    const req = route.request(),
      path = new URL(req.url()).pathname;
    let json = [];
    if (path === '/api/runtime')
      json = {
        version: 'fixture',
        terminalEnabled: false,
        aiConfigured: false,
      };
    if (path === '/api/hosts') {
      if (req.method() === 'POST') {
        const body = req.postDataJSON();
        if (failFirstSave) {
          failFirstSave = false;
          return route.fulfill({
            status: 400,
            json: { error: 'Synthetic key validation failed' },
          });
        }
        writes.push(body);
        const { privateKey, removePrivateKey, ...profile } = body;
        json = { ...profile, id: 'fixture', hasPrivateKey: !!privateKey };
        hosts = [json];
      } else json = hosts;
    }
    if (path === '/api/hosts/fixture') {
      const body = req.postDataJSON();
      writes.push(body);
      const { privateKey, removePrivateKey, ...profile } = body;
      json = {
        ...profile,
        id: 'fixture',
        hasPrivateKey: removePrivateKey
          ? false
          : !!privateKey || hosts[0].hasPrivateKey,
      };
      hosts = [json];
    }
    await route.fulfill({ json });
  });
  await page.goto(server.resolvedUrls.local[0]);
  await page.getByRole('button', { name: 'Add host', exact: true }).click();
  const form = page.getByRole('form', { name: 'Host details' });
  // At this width the footer keeps Save in the menu.
  const save = async () => {
    await form.getByRole('button', { name: 'More actions' }).click();
    await page.getByRole('menuitem', { name: 'Save', exact: true }).click();
  };
  await form
    .getByLabel('Address / IP', { exact: true })
    .fill('synthetic.invalid');
  await form.getByLabel('Username', { exact: true }).fill('tester');
  await form.getByRole('radio', { name: 'Private key', exact: true }).check();
  const key = 'SYNTHETIC PRIVATE KEY INPUT';
  const file = form.getByLabel('Choose private key file');
  await file.setInputFiles({
    name: 'oversize',
    mimeType: 'text/plain',
    buffer: Buffer.alloc(65537, 65),
  });
  await form.getByRole('alert').filter({ hasText: '64 KiB' }).waitFor();
  assert.equal(await form.locator('button[type=submit]').isDisabled(), true);
  assert.equal(writes.length, 0);
  // A rejected file can be cleared, and blocks nothing but the key.
  const submit = form.locator('button[type=submit]');
  await form.getByRole('button', { name: 'Clear key', exact: true }).click();
  assert.equal(await submit.isDisabled(), false);
  await file.setInputFiles({
    name: 'oversize',
    mimeType: 'text/plain',
    buffer: Buffer.alloc(65537, 65),
  });
  await form.getByRole('alert').filter({ hasText: '64 KiB' }).waitFor();
  await form.getByRole('radio', { name: 'Password', exact: true }).check();
  assert.equal(await submit.isDisabled(), false);
  await form.getByRole('radio', { name: 'Private key', exact: true }).check();
  assert.equal(await submit.isDisabled(), true);
  // A file dropped beside the key zone stays out of the browser's hands.
  assert.deepEqual(
    await form.evaluate((element) =>
      ['dragover', 'drop'].map((type) => {
        const data = new DataTransfer();
        data.items.add(new File(['synthetic'], 'synthetic.pem'));
        const event = new DragEvent(type, {
          bubbles: true,
          cancelable: true,
          dataTransfer: data,
        });
        element.querySelector('footer').dispatchEvent(event);
        return event.defaultPrevented;
      }),
    ),
    [true, true],
  );
  await page.evaluate(() => {
    const original = File.prototype.text;
    File.prototype.text = async function () {
      const value = await original.call(this);
      await new Promise((resolve) => {
        window.releaseSyntheticKeyRead = resolve;
      });
      return value;
    };
    window.restoreSyntheticKeyRead = () => {
      File.prototype.text = original;
    };
  });
  await file.setInputFiles({
    name: 'synthetic',
    mimeType: 'text/plain',
    buffer: Buffer.from(key),
  });
  assert.equal(await form.locator('button[type=submit]').isDisabled(), true);
  assert.equal(writes.length, 0);
  await page.waitForFunction(() => !!window.releaseSyntheticKeyRead);
  await page.evaluate(() => {
    window.releaseSyntheticKeyRead();
    window.restoreSyntheticKeyRead();
  });
  await form
    .getByRole('status')
    .filter({ hasText: 'New private key attached' })
    .waitFor();
  assert.equal(
    await form.getByLabel('Paste private key', { exact: true }).inputValue(),
    '',
  );
  assert.equal(await page.getByText(key, { exact: true }).count(), 0);
  await save();
  await page
    .getByText('Synthetic key validation failed', { exact: true })
    .waitFor();
  await form
    .getByRole('status')
    .filter({ hasText: 'New private key attached' })
    .waitFor();
  await save();
  await page
    .getByRole('button', { name: 'Edit synthetic.invalid', exact: true })
    .click();
  await form
    .getByRole('status')
    .filter({ hasText: 'Private key attached' })
    .waitFor();
  await form
    .getByLabel('Paste private key', { exact: true })
    .evaluate((input) => {
      const clipboardData = new DataTransfer();
      clipboardData.setData('text/plain', 'SYNTHETIC REPLACEMENT');
      input.dispatchEvent(
        new ClipboardEvent('paste', {
          bubbles: true,
          cancelable: true,
          clipboardData,
        }),
      );
    });
  await form
    .getByRole('status')
    .filter({ hasText: 'New private key attached' })
    .waitFor();
  // A pasted key or a typed passphrase alone is a change worth asking about.
  const keepAfterAsking = async () => {
    await form.getByRole('button', { name: 'More actions' }).click();
    await page.getByRole('menuitem', { name: 'Cancel', exact: true }).click();
    await page
      .getByRole('dialog', { name: 'Discard changes to synthetic.invalid?' })
      .getByRole('button', { name: 'Cancel', exact: true })
      .click();
  };
  await keepAfterAsking();
  await form
    .getByRole('button', { name: 'Keep existing key', exact: true })
    .click();
  await form
    .getByRole('status')
    .filter({ hasText: 'Private key attached' })
    .waitFor();
  const unlock = form.getByLabel('Key passphrase', { exact: true });
  await unlock.fill('synthetic-passphrase');
  await keepAfterAsking();
  await unlock.fill('');
  await form.getByRole('button', { name: 'Remove key', exact: true }).click();
  await save();
  await page.waitForFunction(
    () => !document.querySelector('form[aria-label="Host details"]'),
  );
  assert.equal(writes[0].privateKey, key);
  assert.equal(writes[1].removePrivateKey, true);
  assert.equal('privateKey' in writes[1], false);
  assert.equal(
    await page.evaluate(
      (k) =>
        Object.values(localStorage).some((v) => v.includes(k)) ||
        Object.values(sessionStorage).some((v) => v.includes(k)),
      key,
    ),
    false,
  );
  console.log('identity input passed');
} finally {
  await browser?.close();
  await server.close();
}

// Linux stores the device key in our temporary HOME. Never access an OS keyring.
if (process.platform === 'linux') {
  const app = await launchApp({ isolatedHome: true });
  try {
    const { page, api } = app;
    const { privateKey } = generateKeyPairSync('rsa', {
      modulusLength: 2048,
      privateKeyEncoding: { type: 'pkcs1', format: 'pem' },
    });
    await page.goto(app.url);
    await page
      .getByRole('navigation', { name: 'Main' })
      .getByRole('button', { name: 'Add host', exact: true })
      .click();
    const form = page.getByRole('form', { name: 'Host details' });
    await form.locator('[id$="-host-address"]').fill('example.invalid');
    await form.locator('[id$="-host-username"]').fill('fixture');
    await form.getByRole('radio', { name: 'Private key', exact: true }).check();
    await form.getByLabel('Choose private key file').setInputFiles({
      name: 'synthetic.pem',
      mimeType: 'application/x-pem-file',
      buffer: Buffer.from(privateKey),
    });
    await form.getByText('New private key attached', { exact: true }).waitFor();
    await form.getByText('Detected: RSA key (PEM)', { exact: true }).waitFor();
    await form.getByRole('button', { name: 'Save', exact: true }).click();
    await form.waitFor({ state: 'detached' });
    const [host] = await (await api('/api/hosts')).json();
    assert.equal(host.name, 'example.invalid');
    assert.equal(host.hasPrivateKey, true);
    assert.equal('privateKey' in host, false);
    assert.equal(
      JSON.stringify(host).includes(privateKey.split('\n')[1]),
      false,
    );
    await page.reload();
    await page
      .getByRole('button', { name: 'Edit example.invalid', exact: true })
      .first()
      .click();
    await form.getByText('Private key attached', { exact: true }).waitFor();
    await form.getByRole('button', { name: 'Remove key', exact: true }).click();
    await form.getByRole('button', { name: 'Save', exact: true }).click();
    await form.waitFor({ state: 'detached' });
    assert.equal(
      (await (await api('/api/hosts')).json())[0].hasPrivateKey,
      false,
    );
    app.assertClean();
    console.log(
      'Embedded RSA PEM upload, saved status, reload and removal passed',
    );
  } finally {
    await app.close();
  }
}
