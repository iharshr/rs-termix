// Entirely synthetic project transport: no tools, repositories or infrastructure accessed.
import { chromium } from 'playwright-core';
import { createServer } from 'vite';
import { mkdir } from 'node:fs/promises';
import { join } from 'node:path';
import { restartRuntime } from './harness.mjs';
import assert from 'node:assert/strict';
const server = await createServer({ server: { host: '127.0.0.1', port: 0 } });
await server.listen();
const browser = await chromium.launch({
  executablePath: process.env.CHROME_PATH || '/usr/bin/google-chrome',
  headless: true,
  args: ['--no-sandbox', '--disable-dev-shm-usage'],
});
try {
  const page = await browser.newPage({
      viewport: { width: 1440, height: 1100 },
    }),
    errors = [],
    calls = [],
    assistantRequests = [];
  page.on('pageerror', (e) => errors.push(e.message));
  await page.context().grantPermissions(['clipboard-read', 'clipboard-write']);
  let failStatus = false,
    failClone = false,
    cancelRequested = false,
    dropStatus = 0,
    expireOnce = false,
    /** The stored trust of the project's path. */
    trusted = false,
    validFor = 1790,
    /** Holds back the next review of an apply. */
    held = null,
    /** Another page started a run just before this one's. */
    overtaken = false,
    streaming = false,
    /** What `status` answers: the running or last job. */
    current = null,
    socket;
  const lines = (from, to) =>
    Array.from({ length: to - from }, (_, i) => `line ${from + i}\n`).join('');
  const installed = { terraform: true, 'ansible-playbook': false, git: false };
  const stoppingNote =
    'Interrupt sent. Terraform finishes changes already in progress.';
  const files = ['main.tf', 'deploy.yml', 'inventory.ini', 'vars.tfvars'];
  const root = '/tmp/fixture-infrastructure';
  let text =
    'resource "local_file" "example" {\n  filename = "hello.txt"\n  content = "Hello infrastructure"\n}\n';
  const fields = () => [
    {
      line: 1,
      kind: 'block',
      label: 'resource local_file example',
      value: '',
      prefix: '',
      suffix: '',
    },
    ...text
      .split('\n')
      .slice(1, 3)
      .map((line, i) => ({
        line: i + 2,
        kind: 'field',
        label: i ? 'content' : 'filename',
        value: line.split(' = ')[1],
        prefix: line.split(' = ')[0] + ' = ',
        suffix: '',
      })),
  ];
  const resource = (address, action, count = 1, attributes = []) => ({
    address,
    action,
    count,
    attributes,
  });
  const plan = {
    create: 3,
    update: 1,
    replace: 1,
    delete: 2,
    read: 0,
    outputs: 0,
    resources: [
      resource('local_file.example', 'create', 3),
      resource('local_file.settings', 'update', 1, ['content']),
      resource('local_file.legacy', 'replace'),
      // A direction mark must not reach the page.
      resource('local_file.\u202eobsolete', 'delete', 2),
    ],
  };
  const job = (action, file, more = {}) => ({
    job: `job-${calls.length}`,
    project: 'fixture',
    source: root,
    revision: 'revision-1',
    action,
    file,
    running: true,
    detail: `Running synthetic ${action}`,
    ...more,
  });
  const finished = (more) => ({
    ...current,
    running: false,
    phase: '',
    ...more,
  });
  await page.routeWebSocket(/\/api\/stream\//, (ws) => {
    socket = ws;
  });
  await page.route('**/api/**', async (route) => {
    const path = new URL(route.request().url()).pathname;
    if (path === '/api/layouts')
      return route.fulfill({ json: { layouts: {} } });
    const refuse = (error, more = {}, status = 400) =>
      route.fulfill({ status, json: { error, ...more } });
    let body = [];
    if (path === '/api/runtime')
      body = {
        projectsEnabled: true,
        aiConfigured: true,
        version: 'fixture',
        terminalEnabled: false,
      };
    else if (path === '/api/ai') {
      assistantRequests.push(route.request().postDataJSON());
      body = { reply: 'Review the replacement before applying.' };
    } else if (path === '/api/projects') {
      const op = route.request().postDataJSON();
      calls.push(op);
      if (op.action === 'recent') body = { recent: [root] };
      else if (op.action === 'tools')
        body = {
          tools: Object.entries(installed).map(([name, found]) => ({
            name,
            found,
            path: found ? `/usr/bin/${name}` : '',
            version: found ? `${name} v1.2.3` : '',
          })),
        };
      else if (op.action === 'connect' && failClone)
        return refuse('Git clone failed', {
          output: 'fatal: synthetic branch not found\n',
        });
      else if (op.action === 'connect')
        body = { project: 'fixture', source: root, files, trusted };
      else if (op.action === 'read')
        body = { text, revision: 'revision-1', fields: fields(), trusted };
      else if (op.action === 'trust') body = { trusted: (trusted = op.on) };
      else if (op.action === 'cancel') {
        cancelRequested = true;
        current = { ...current, detail: stoppingNote };
        body = current;
      } else if (op.action === 'check' && !trusted)
        return refuse('Confirm project trust before running any tool');
      else if (op.ticket && overtaken) {
        overtaken = false;
        current = job(op.action, op.file, { project: 'another-page' });
        return refuse('Wait for the running project job to finish');
      } else if (op.action === 'preview')
        body = current = job('preview', op.file, {
          phase: 'Planning',
          elapsed: 7,
        });
      else if (op.action === 'stream') {
        if (!streaming) return refuse('Unknown job');
        body = { id: 'stream-1', ticket: 'stream-ticket' };
      } else if (op.action === 'status' && failStatus)
        return refuse('Unknown job');
      else if (op.action === 'status' && dropStatus) {
        dropStatus--;
        return route.abort();
      } else if (op.action === 'status')
        body = current ? { ...current, validFor: current.validFor ?? 0 } : {};
      else if (op.action === 'save' && op.ticket) {
        text = op.text;
        body = {
          text,
          revision: 'revision-2',
          fields: fields(),
          detail: 'Saved reviewed changes',
        };
      } else if (op.action === 'ai')
        body = { prompt: 'Explain this synthetic infrastructure plan.' };
      else if (op.ticket && expireOnce) {
        expireOnce = false;
        return refuse('The review expired.', { code: 'review-expired' }, 409);
      } else if (op.ticket) body = current = job(op.action, op.file);
      else {
        if (op.action === 'apply') await held;
        body = {
          ticket: `ticket-${calls.length}`,
          detail: 'Review synthetic ' + op.action,
          plan: op.action === 'apply' ? (current?.plan ?? plan) : undefined,
          validFor: op.action === 'apply' ? validFor : 0,
        };
      }
    }
    await route.fulfill({ json: body });
  });
  const button = (name) => page.getByRole('button', { name, exact: true });
  const dialog = (name) => page.getByRole('dialog', { name });
  const count = (action) => calls.filter((op) => op.action === action).length;
  const shot = async (name) => {
    if (!process.env.RS_TERMIX_SCREENSHOTS) return;
    await mkdir(process.env.RS_TERMIX_SCREENSHOTS, { recursive: true });
    await page.screenshot({
      path: join(process.env.RS_TERMIX_SCREENSHOTS, `${name}.png`),
      fullPage: true,
    });
  };
  await page.goto(server.resolvedUrls.local[0] + '#token=fixture');
  await button('Projects').click();
  const installedTools = page.getByRole('group', { name: 'Installed tools' });
  await installedTools.getByText('Terraform 1.2.3').waitFor();
  await installedTools.getByText('Ansible not found').waitFor();
  await page.getByLabel('Project location').fill('owner/repository');
  await page.getByText(/Git is needed to clone from GitHub\. Git/).waitFor();
  assert.equal(await button('Connect project').isDisabled(), true);
  await page.getByLabel('Project location').fill(root);
  assert.equal(await button('Connect project').isDisabled(), false);
  failClone = true;
  await button('Connect project').click();
  await page
    .getByRole('alert')
    .filter({ hasText: 'Git clone failed' })
    .waitFor();
  await page
    .getByRole('region', { name: 'Tool output' })
    .getByText('fatal: synthetic branch not found')
    .waitFor();
  failClone = false;
  // A recent project opens with one click.
  await page.getByLabel('Project location').fill('');
  await button(root).click();
  await button('main.tf').click();
  assert.equal(calls.findLast((op) => op.action === 'connect').source, root);
  await page
    .getByLabel('content', { exact: true })
    .fill('"Updated from visual editor"');
  await button('Source').click();
  assert.match(
    await page.getByLabel('Project source').inputValue(),
    /Updated from visual editor/,
  );
  assert.equal(await button('Plan').isDisabled(), true, 'A draft is not run');
  await button('Review save').click();
  await dialog('Save changes to main.tf?')
    .getByRole('button', { name: 'Save file' })
    .click();
  await page.getByText('Saved reviewed changes', { exact: true }).waitFor();

  // Trust is asked once; refusing it runs nothing.
  const trustDialog = dialog('Trust this project?');
  await button('Plan').click();
  await trustDialog.getByRole('button', { name: 'Cancel' }).click();
  assert.equal(count('preview') + count('trust'), 0);
  streaming = true;
  await button('Plan').click();
  await trustDialog.getByRole('button', { name: 'Trust and plan' }).click();
  const results = page.getByRole('region', { name: 'Project results' });
  await results.getByRole('heading', { name: 'Planning' }).waitFor();
  await results.getByText('plan main.tf · 7 s').waitFor();
  await button('Cancel run').waitFor();
  const preview = calls.find((op) => op.action === 'preview');
  assert.deepEqual(preview, {
    action: 'preview',
    project: 'fixture',
    file: 'main.tf',
    revision: 'revision-2',
  });
  const outputText = page.getByRole('log', { name: 'Tool output text' });
  const frame = (first, ...rows) =>
    socket.send(
      JSON.stringify({ type: 'output', first, skipped: 0, lines: rows }),
    );
  await page.waitForTimeout(100);
  frame(0, 'live <img src=x onerror=alert(1)> \u202eoutput');
  await outputText
    .getByText('live <img src=x onerror=alert(1)> output')
    .waitFor();
  assert.equal(await outputText.locator('img').count(), 0, 'Output is text');

  // A page that is loaded again finds its run.
  await page.reload();
  await button('Projects').click();
  await results.getByRole('heading', { name: 'Planning' }).waitFor();
  await button('deploy.yml').waitFor();
  assert.equal(count('preview'), 1);
  current = finished({
    detail: 'Completed. Plan ready.',
    output: 'synthetic plan output\n',
    plan,
    validFor: 1790,
  });
  await results.getByText('Valid for 29 min').waitFor();
  const totals = results.getByRole('group', { name: 'Terraform plan totals' });
  assert.match(
    (await totals.innerText()).replace(/\s+/g, ' '),
    /3 to add 1 to change 1 to replace 2 to destroy/,
  );
  const rows = await results
    .getByRole('list', { name: 'Plan resources' })
    .getByRole('listitem')
    .allInnerTexts();
  assert.match(rows[0], /destroy\s+local_file\.obsolete ×2/);
  assert.match(rows[1], /replace\s+local_file\.legacy/);
  assert.equal(await outputText.isVisible(), false, 'Output is collapsed');
  await shot('projects-plan');

  // The apply question names what goes; Enter on it does not apply.
  const question = dialog(`Apply this plan to ${root}?`);
  await button('Apply this plan…').click();
  await question
    .getByText(/destroys 2: local_file\.obsolete ×2/)
    .first()
    .waitFor();
  await question.getByText('destroy local_file.obsolete ×2').waitFor();
  const cancel = question.getByRole('button', { name: 'Cancel' });
  assert.equal(
    await cancel.evaluate((el) => el === document.activeElement),
    true,
  );
  await page.keyboard.press('Enter');
  await question.waitFor({ state: 'hidden' });
  assert.equal(
    calls.filter((op) => op.ticket && op.action === 'apply').length,
    0,
  );
  // A review that grew old is made again, not sent; no Cancel meanwhile.
  await button('Apply this plan…').click();
  await question.getByRole('button', { name: 'Apply plan' }).waitFor();
  await page.evaluate(() => {
    window.realNow = Date.now;
    Date.now = () => window.realNow() + 591_000;
  });
  let release;
  held = new Promise((done) => (release = done));
  await question.getByRole('button', { name: 'Apply plan' }).click();
  assert.equal(await cancel.isDisabled(), true);
  release();
  held = null;
  await question.getByText(/The review expired/).waitFor();
  assert.equal(calls.filter((op) => op.ticket).length, 1, 'Only the save');
  await page.evaluate(() => (Date.now = window.realNow));
  await cancel.click();
  await question.waitFor({ state: 'hidden' });
  // A review that expired is asked again, not sent again.
  expireOnce = true;
  await button('Apply this plan…').click();
  await question.getByRole('button', { name: 'Apply plan' }).click();
  await question.getByText(/The review expired/).waitFor();
  const first = calls.findLast((op) => op.ticket).ticket;
  await question.getByRole('button', { name: 'Apply plan' }).click();
  await results.getByRole('heading', { name: 'Running' }).waitFor();
  assert.notEqual(calls.findLast((op) => op.ticket).ticket, first);
  current = finished({ detail: 'Completed. terraform apply succeeded' });
  await results.getByText('terraform apply succeeded').waitFor();
  assert.equal(await button('Apply this plan…').count(), 0);
  // A run that ended while the page was away: a failed Apply is shown, another
  // result waits behind its button.
  current = finished({ detail: 'Failed. terraform apply exited with 1' });
  await page.reload();
  await button('Projects').click();
  await results.getByText('Failed. terraform apply exited with 1').waitFor();
  current = { ...current, action: 'preview', detail: 'Failed. No providers' };
  await page.reload();
  await button('Projects').click();
  await button('Show the last run').click();
  await results.getByText('Failed. No providers').waitFor();
  await button('Back to editor').click();

  // A plan without changes offers no Apply.
  await button('Plan').click();
  await button('Cancel run').waitFor();
  const empty = { ...plan, create: 0, update: 0, replace: 0, delete: 0 };
  current = finished({
    detail: 'Completed. Plan ready.',
    plan: { ...empty, resources: [] },
  });
  await results.getByText(/No changes\. Your infrastructure/).waitFor();
  assert.equal(await button('Apply this plan…').count(), 0);
  await button('Back to editor').click();

  // What a plan forgets, imports or moves is not called nothing.
  await button('Plan').click();
  await button('Cancel run').waitFor();
  current = finished({
    detail: 'Completed. Plan ready.',
    plan: {
      ...empty,
      resources: [
        resource('local_file.kept', 'other', 3),
        resource('local_file.in', 'import', 2),
        resource('local_file.to', 'move'),
      ],
    },
    validFor: 1790,
  });
  await results.getByText('Valid for 29 min').waitFor();
  assert.match(
    (await totals.innerText()).replace(/\s+/g, ' '),
    /2 to import 1 to move 3 to change otherwise/,
  );
  await button('Apply this plan…').click();
  await question
    .getByText(/imports 2, moves 1, changes 3 otherwise: local_file\.kept ×3/)
    .waitFor();
  await cancel.click();
  await question.waitFor({ state: 'hidden' });
  await button('Back to editor').click();

  // An expired plan cannot be applied.
  streaming = false;
  await button('Plan').click();
  await button('Cancel run').waitFor();
  current = finished({ detail: 'Completed. Plan ready.', plan, validFor: 2 });
  await results
    .locator('.validity')
    .filter({ hasText: 'This plan expired or was used' })
    .waitFor();
  assert.equal(await button('Apply this plan…').isDisabled(), true);
  const reviews = count('apply');
  await button('Apply this plan…').click({ force: true });
  assert.equal(count('apply'), reviews);
  await button('Back to editor').click();

  await button('Prepare AI context').click();
  await page.getByRole('complementary', { name: 'Assistant' }).waitFor();
  assert.equal(count('ai'), 1);
  const prompt = page.getByLabel('Your question for the assistant');
  assert.equal(
    await prompt.inputValue(),
    'Explain this synthetic infrastructure plan.',
  );
  assert.deepEqual(assistantRequests, []);
  const reviewed = 'How can I avoid this replacement?';
  await prompt.fill(reviewed);
  const beforeSend = calls.length;
  await button('Send prompt').click();
  await page.getByText('Review the replacement before applying.').waitFor();
  assert.deepEqual(assistantRequests, [{ message: reviewed }]);
  assert.equal(
    calls.length,
    beforeSend,
    'Chat cannot execute a project action',
  );
  await button('Close assistant').click();
  await page.getByRole('tab', { name: 'Projects', exact: true }).click();

  // Narrow: one column with a way back to the files.
  await page.setViewportSize({ width: 390, height: 844 });
  await button('Collapse sidebar').click();
  assert.equal(await button('deploy.yml').isVisible(), false);
  await button('Files').click();
  await button('deploy.yml').click();
  await shot('projects-mobile');
  await page
    .getByText(/Ansible is not installed/)
    .first()
    .waitFor();
  assert.equal(await button('Check…').isDisabled(), true);
  // Only inventory files are offered, and a single one is chosen.
  const inventory = page.getByLabel('Inventory file');
  assert.deepEqual(
    await inventory.locator('option:not([disabled])').allInnerTexts(),
    ['inventory.ini'],
  );
  assert.equal(await inventory.inputValue(), 'inventory.ini');
  installed['ansible-playbook'] = true;
  await installedTools.getByRole('button', { name: 'Check again' }).click();
  await installedTools.getByText('Ansible 1.2.3').waitFor();
  await page.setViewportSize({ width: 1440, height: 1100 });
  await button('Revoke').click();
  await button('Revoke').waitFor({ state: 'hidden' });
  assert.equal(calls.findLast((op) => op.action === 'trust').on, false);
  await button('Check…').click();
  await trustDialog.getByRole('button', { name: 'Trust and check' }).click();
  const check = dialog('Check the playbook deploy.yml?');
  await check.getByRole('button', { name: 'Run check' }).click();
  await button('Cancel run').waitFor();
  current = finished({
    detail: 'Completed. ansible-playbook check succeeded',
    changes: [{ name: 'changed', action: '2' }],
  });
  await results.getByRole('group', { name: 'Ansible recap' }).waitFor();
  assert.equal(
    calls.findLast((op) => op.action === 'check').inventory,
    'inventory.ini',
  );
  await button('Back to editor').click();
  await button('Advanced').click();
  await page.getByRole('menuitem', { name: 'Run playbook…' }).click();
  await dialog('Run the playbook deploy.yml?')
    .getByRole('button', { name: 'Cancel' })
    .click();

  await page.getByLabel('content', { exact: true }).fill('"Unsaved"');
  await button('main.tf').click();
  const discard = dialog('Discard unsaved changes?');
  await discard.getByRole('button', { name: 'Keep editing' }).click();
  await discard.waitFor({ state: 'hidden' });
  assert.equal(
    await page.getByLabel('content', { exact: true }).inputValue(),
    '"Unsaved"',
  );
  // The runtime comes back without project access: the draft stays.
  const runtime = {
    version: 'fixture',
    aiConfigured: true,
    terminalEnabled: false,
  };
  const draft = page.getByLabel('content', { exact: true });
  await restartRuntime(page, { ...runtime, projectsEnabled: false });
  await page
    .getByText(/Nothing can be saved or run/)
    .waitFor({ timeout: 5000 });
  assert.equal(await draft.count(), 1, 'A7: the project draft is gone');
  assert.equal(await draft.inputValue(), '"Unsaved"');
  assert.equal(
    await button('Review save').getAttribute('aria-disabled'),
    'true',
  );
  await page.evaluate(() => {
    navigator.clipboard.writeText = async (value) => (window.copied = value);
  });
  await button('Copy draft').click();
  assert.match(await page.evaluate(() => window.copied), /"Unsaved"/);
  // Later cases read the headless browser's own clipboard again.
  await page.evaluate(() => delete navigator.clipboard.writeText);
  // Nor is the draft sent to have its fields read.
  const sent = calls.length;
  assert.equal(
    await button('Refresh fields').getAttribute('aria-disabled'),
    'true',
    'R1: the draft can still be sent',
  );
  await button('Refresh fields').click({ force: true });
  assert.equal(calls.slice(sent).filter((op) => 'text' in op).length, 0);
  await restartRuntime(page, { ...runtime, projectsEnabled: true });
  assert.equal(await draft.inputValue(), '"Unsaved"');
  assert.equal(await button('Review save').isEnabled(), true);
  // A save review that was open when access went cannot be approved.
  await button('Review save').click();
  const save = dialog('Save changes to deploy.yml?');
  await save.waitFor();
  await restartRuntime(page, { ...runtime, projectsEnabled: false }, true);
  await save
    .waitFor({ state: 'hidden', timeout: 5000 })
    .catch(() => assert.fail('R1: the save review is still open'));
  await restartRuntime(page, { ...runtime, projectsEnabled: true });
  assert.equal(await draft.inputValue(), '"Unsaved"');
  await button('Discard draft').click();
  await discard.getByRole('button', { name: 'Discard draft' }).click();
  await discard.waitFor({ state: 'hidden' });

  // Without a stream the status output is followed.
  const startCheck = async () => {
    await button('Check…').click();
    await check.getByRole('button', { name: 'Run check' }).click();
    await button('Cancel run').waitFor();
  };
  await startCheck();
  current = { ...current, output: lines(0, 200) };
  await outputText.getByText('line 199').waitFor();
  const gap = () =>
    outputText.evaluate(
      (el) => el.scrollHeight - el.scrollTop - el.clientHeight,
    );
  assert.ok((await gap()) < 2, 'Follows the tail');
  current = { ...current, output: current.output + lines(200, 260) };
  await outputText.getByText('line 259').waitFor();
  assert.ok((await gap()) < 2, 'Keeps following');
  await outputText.evaluate((el) => {
    el.scrollTop = 0;
    el.dispatchEvent(new Event('scroll'));
  });
  current = {
    ...current,
    output: current.output + '[... some output omitted ...]\nfinal line\n',
  };
  await outputText.getByText('final line').waitFor();
  assert.equal(await outputText.evaluate((el) => el.scrollTop), 0);
  const toolOutput = page.getByRole('region', { name: 'Tool output' });
  await toolOutput.getByText(/too long to keep in full/).waitFor();
  await toolOutput.getByRole('button', { name: 'Copy output' }).click();
  await toolOutput.getByRole('button', { name: 'Copied' }).waitFor();
  assert.equal(
    await page.evaluate(() => navigator.clipboard.readText()),
    current.output,
  );
  await shot('projects-output');
  // A lost connection keeps the run, its output and Cancel available.
  dropStatus = 3;
  await results
    .getByText(/Job status is unavailable.*Retrying/)
    .waitFor({ timeout: 15000 });
  await button('Cancel run').waitFor();
  await results
    .getByText('Running synthetic check')
    .waitFor({ timeout: 15000 });
  assert.equal(await page.getByRole('alert').count(), 0, 'Alert clears');
  const running = current.job;
  await button('Cancel run').click();
  await results.getByText(stoppingNote).waitFor();
  // Busy: a second click sends nothing.
  const cancels = count('cancel');
  const cancelling = page.getByRole('button', { name: 'Cancelling…' });
  assert.equal(await cancelling.getAttribute('aria-busy'), 'true');
  await cancelling.click({ force: true });
  assert.equal(count('cancel'), cancels);
  assert.equal(cancelRequested, true);
  current = finished({ detail: 'Cancelled. The run was stopped.' });
  await results.getByText('Cancelled. The run was stopped.').waitFor();
  assert.equal(calls.findLast((op) => op.action === 'cancel').job, running);
  assert.equal(
    await page.getByRole('button', { name: /Cancel run|Cancelling/ }).count(),
    0,
  );
  assert.match(await outputText.innerText(), /final line/);
  await button('Back to editor').click();
  // The output stays across files.
  await button('inventory.ini').click();
  await button('Show the last run').click();
  assert.match(await outputText.innerText(), /final line/);
  await button('Back to editor').click();
  await button('deploy.yml').click();

  // Trust revoked elsewhere: the badge goes and trust is asked again.
  trusted = false;
  await button('Check…').click();
  await page
    .getByRole('alert')
    .filter({ hasText: 'Confirm project trust' })
    .waitFor();
  await button('Revoke').waitFor({ state: 'hidden' });
  await button('Check…').click();
  await trustDialog.getByRole('button', { name: 'Trust and check' }).click();
  await check.getByRole('button', { name: 'Cancel' }).click();
  await check.waitFor({ state: 'hidden' });

  // A run of another page on the same folder is shown, with its Cancel.
  overtaken = true;
  await button('Check…').click();
  await check.getByRole('button', { name: 'Run check' }).click();
  await button('Cancel run').waitFor();
  // Nothing that the runtime refuses during a run is offered.
  await button('deploy.yml').click();
  assert.equal(
    await button('Prepare AI context').getAttribute('aria-disabled'),
    'true',
  );
  await button('Show the running job').click();
  current = finished({ detail: 'Completed. The other run ended.' });
  await results.getByText('Completed. The other run ended.').waitFor();
  await button('Back to editor').click();
  failStatus = true;
  const statuses = count('status');
  await startCheck();
  await page.getByRole('alert').filter({ hasText: 'Unknown job' }).waitFor();
  await page.waitForTimeout(2300);
  assert.equal(count('status'), statuses + 1, 'Unknown jobs stop polling');
  assert.deepEqual(errors, []);
  console.log(
    'Projects: trust, one-click plan, live output, reload, apply question, expiry, reviews, inventory, cancel and narrow layout passed',
  );
} finally {
  await browser.close();
  await server.close();
}
