// Exercise the embedded UI against the authenticated API with a built-in
// Terraform resource and a localhost-only Ansible action. Never open a real repo.
import assert from 'node:assert/strict';
import { mkdir, readFile, writeFile } from 'node:fs/promises';
import { join } from 'node:path';
import { launchApp } from './harness.mjs';

const app = await launchApp({ projects: true });
const { page, scratch } = app;
const click = (name) => page.getByRole('button', { name, exact: true }).click();
const root = join(scratch, 'storefront');
const file = join(root, 'main.tf');
const secret = 'private-fixture-value';
const submitted = [];
try {
  await mkdir(root);
  await writeFile(
    file,
    'resource "terraform_data" "example" {\n  input = "original"  # retain\n}\n',
  );
  await writeFile(
    join(root, 'hosts.ini'),
    '[staging]\nlocalhost ansible_connection=local\n',
  );
  await writeFile(
    join(root, 'play.yml'),
    '- name: Local preview\n  hosts: staging\n  gather_facts: false\n  tasks:\n    - name: Verify check mode\n      ansible.builtin.debug:\n        msg: "' +
      secret +
      '"\n',
  );
  page.on('request', (request) => {
    if (new URL(request.url()).pathname === '/api/ai') submitted.push(true);
  });
  page.setDefaultTimeout(45000);
  await page.goto(app.url);
  await click('Projects');
  await page.getByLabel('Project location').fill(root);
  await click('Connect project');
  await click('main.tf');
  await page.getByLabel('input', { exact: true }).fill('"' + secret + '"');
  await click('Review save');
  const dialog = (name) => page.getByRole('dialog', { name });
  const save = dialog('Save changes to main.tf?');
  await save.waitFor();
  assert.doesNotMatch(await readFile(file, 'utf8'), /private-fixture/);
  await save.getByRole('button', { name: 'Save file' }).click();
  await page.getByText(/Saved locally\./).waitFor();
  assert.equal(
    await readFile(file, 'utf8'),
    'resource "terraform_data" "example" {\n  input = "' +
      secret +
      '"  # retain\n}\n',
  );
  await click('Plan');
  await click('Trust and plan');
  const results = page.getByLabel('Project results');
  const apply = page.getByRole('button', { name: 'Apply this plan…' });
  await apply.waitFor();
  await results.getByText('terraform_data.example').waitFor();
  assert.doesNotMatch(
    await results.getByLabel('Plan resources').innerText(),
    /private-fixture/,
  );
  await apply.click();
  const review = page.getByRole('dialog');
  await review.getByText(/changes real infrastructure/).waitFor();
  assert.doesNotMatch(await review.innerText(), /private-fixture/);
  await review.getByRole('button', { name: 'Cancel' }).click();
  await click('Prepare AI context');
  const prompt = page.getByLabel('Your question for the assistant');
  await prompt.waitFor();
  assert.match(await prompt.inputValue(), /create 1/);
  assert.doesNotMatch(
    await prompt.inputValue(),
    /private-fixture|terraform_data\.example/,
  );
  await page.getByRole('tab', { name: 'Projects', exact: true }).click();
  await click('play.yml');
  // The only inventory is already chosen.
  assert.equal(
    await page.getByLabel('Inventory file').inputValue(),
    'hosts.ini',
  );
  await page.getByLabel('Host limit').fill('staging');
  await click('Check…');
  await click('Run check');
  await results.getByText(/ansible-playbook check succeeded/).waitFor();
  await results.getByLabel('Ansible recap').waitFor();
  // Tool output is for the local user only; the AI draft above never had it.
  await page
    .getByRole('log', { name: 'Tool output text' })
    .getByText(/Verify check mode/)
    .waitFor();
  await page
    .getByRole('group', { name: 'Installed tools' })
    .getByText(/^Terraform \d/)
    .waitFor();
  await click('Back to editor');
  await click('Advanced');
  await page.getByRole('menuitem', { name: 'Run playbook…' }).click();
  await review.getByLabel('Ansible recap').waitFor();
  assert.doesNotMatch(await review.innerText(), /private-fixture/);
  await review.getByRole('button', { name: 'Cancel' }).click();
  assert.deepEqual(submitted, []);
  app.assertClean();
  console.log(
    'Embedded Projects passed visual save, Terraform plan, Ansible check, redacted review and unsent AI draft.',
  );
} finally {
  await app.close();
}
