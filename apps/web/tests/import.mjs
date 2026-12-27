// The Termix import: a bad file, a preview that stores nothing and the import.
import assert from 'node:assert/strict';
import { launchApp, seedHosts, testHost, until } from './harness.mjs';
const app = await launchApp();
const { page, api } = app;
const rail = page.getByRole('navigation', { name: 'Main' });
try {
  await seedHosts(api, [testHost]);
  await page.goto(app.url);
  await page.getByRole('tab', { name: 'Dashboard', exact: true }).waitFor();
  await rail.getByRole('button', { name: 'Import', exact: true }).click();
  const importer = page.getByRole('tabpanel', { name: 'Import', exact: true });
  const file = importer.getByLabel('Choose Termix JSON export');
  await file.setInputFiles({
    name: 'bad.json',
    mimeType: 'application/json',
    buffer: Buffer.from('invalid'),
  });
  await importer.getByRole('alert').waitFor();
  const fixture = {
    name: 'hosts.json',
    mimeType: 'application/json',
    buffer: Buffer.from(
      JSON.stringify([
        {
          name: 'Imported host',
          ip: 'import.example',
          port: 22,
          username: 'deploy',
          password: 'SYNTHETIC_SECRET',
        },
      ]),
    ),
  };
  await file.setInputFiles(fixture);
  await importer
    .getByRole('heading', { name: '1 profile ready', exact: true })
    .waitFor();
  assert(
    !(await page.locator('body').innerText()).includes('SYNTHETIC_SECRET'),
  );
  assert.equal(
    (await (await api('/api/hosts')).json()).length,
    1,
    'Preview must not persist',
  );
  await importer
    .getByRole('button', { name: 'Cancel preview', exact: true })
    .click();
  assert.equal((await (await api('/api/hosts')).json()).length, 1);
  await file.setInputFiles(fixture);
  await importer
    .getByRole('button', { name: 'Import 1 profile', exact: true })
    .click();
  await until(
    async () => (await (await api('/api/hosts')).json()).length === 2,
    'import applied',
  );
  // A drop on any part of the page, and a long preview that is virtual.
  await rail.getByRole('button', { name: 'Import', exact: true }).click();
  // Dropped on the panel itself, outside the page's own content.
  await importer.evaluate((panel) => {
    const data = new DataTransfer();
    const hosts = Array.from({ length: 400 }, (_, i) => ({
      name: `Bulk ${i}`,
      ip: `bulk-${i}.example`,
      port: 22,
      username: 'deploy',
    }));
    data.items.add(
      new File([JSON.stringify(hosts)], 'bulk.json', {
        type: 'application/json',
      }),
    );
    panel.dispatchEvent(
      new DragEvent('drop', {
        bubbles: true,
        cancelable: true,
        dataTransfer: data,
      }),
    );
  });
  await importer
    .getByRole('heading', { name: '400 profiles ready', exact: true })
    .waitFor();
  const rows = await importer
    .getByRole('list', { name: 'Profiles to import' })
    .getByRole('listitem')
    .count();
  assert(rows > 0 && rows < 100, `virtual preview, ${rows} rows`);
  app.assertClean();
  console.log(
    'Import browser passed: rejected file, preview without secrets or writes, cancel, apply and drop.',
  );
} finally {
  await app.close();
}
