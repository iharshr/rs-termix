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
  await page.getByLabel('Review project action').waitFor();
  assert.doesNotMatch(await readFile(file, 'utf8'), /private-fixture/);
  await click('Approve save');
  await page.getByLabel('Review project action').waitFor({ state: 'hidden' });
  await page.getByText(/Saved locally\./).waitFor();
  assert.equal(
    await readFile(file, 'utf8'),
    'resource "terraform_data" "example" {\n  input = "' +
      secret +
      '"  # retain\n}\n',
  );
  await page.getByRole('checkbox').check();
  await click('plan');
  await click('Approve plan');
  const results = page.getByLabel('Project results');
  await results.getByText(/terraform plan succeeded/).waitFor();
  assert.doesNotMatch(await results.innerText(), /private-fixture/);
  await click('Review apply');
  const review = page.getByLabel('Review project action');
  await review.getByText('terraform_data.example').waitFor();
  assert.doesNotMatch(await review.innerText(), /private-fixture/);
  await click('Cancel review');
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
  await page.getByLabel('Inventory file').fill('hosts.ini');
  await page.getByLabel('Host limit').fill('staging');
  await click('check');
  await click('Approve check');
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
  await click('Review run');
  await review.getByLabel('Ansible recap').waitFor();
  assert.doesNotMatch(await review.innerText(), /private-fixture/);
  await click('Cancel review');
  assert.deepEqual(submitted, []);
  app.assertClean();
  console.log(
    'Embedded Projects passed visual save, Terraform plan, Ansible check, redacted review and unsent AI draft.',
  );
} finally {
  await app.close();
}
