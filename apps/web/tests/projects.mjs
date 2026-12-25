// Entirely synthetic project transport: no tools, repositories or infrastructure accessed.
import { chromium } from 'playwright-core';
import { createServer } from 'vite';
import { mkdir } from 'node:fs/promises';
import { join } from 'node:path';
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
    longRun = false,
    cancelRequested = false,
    stopped = false,
    dropStatus = 0,
    failClone = false,
    runOutput = '';
  const lines = (from, to) =>
    Array.from({ length: to - from }, (_, i) => `line ${from + i}\n`).join('');
  const installed = { terraform: true, 'ansible-playbook': false, git: false };
  const stoppingNote =
    'Interrupt sent. Terraform finishes changes already in progress.';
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
  await page.route('**/api/**', async (route) => {
    if (new URL(route.request().url()).pathname === '/api/layouts')
      return route.fulfill({ json: { layouts: {} } });
    const path = new URL(route.request().url()).pathname;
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
      if (op.action === 'recent')
        body = { recent: ['/tmp/fixture-infrastructure'] };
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
        return route.fulfill({
          status: 400,
          json: {
            error: 'Git clone failed',
            output: 'fatal: synthetic branch not found\n',
          },
        });
      else if (op.action === 'cancel') {
        cancelRequested = true;
        body = { running: true, detail: stoppingNote };
      } else if (op.action === 'connect')
        body = {
          project: 'fixture',
          source: '/tmp/fixture-infrastructure',
          files: ['main.tf', 'deploy.yml', 'inventory.ini'],
        };
      else if (op.action === 'read')
        body = { text, revision: 'revision-1', fields: fields() };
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
      else if (op.action === 'status' && failStatus)
        return route.fulfill({ status: 400, json: { error: 'Unknown job' } });
      else if (op.action === 'status' && dropStatus) {
        dropStatus--;
        return route.abort();
      } else if (op.action === 'status' && longRun)
        body = {
          running: !stopped,
          detail: stopped
            ? 'Cancelled. The run was stopped.'
            : cancelRequested
              ? stoppingNote
              : 'Running synthetic apply',
          output: runOutput,
        };
      else if (op.action === 'status')
        body = {
          output: 'Synthetic <img src=x onerror=alert(1)> output\n',
          running: false,
          detail: 'plan succeeded',
          changes: [{ name: 'local_file.example', action: 'create' }],
        };
      else if (op.ticket)
        body = {
          job: 'job-1',
          running: true,
          detail: 'Running synthetic plan',
        };
      else
        body = {
          ticket: 'review-ticket',
          detail: 'Review synthetic ' + op.action,
          changes:
            op.action === 'save'
              ? []
              : [
                  { name: 'local_file.example', action: 'create' },
                  { name: 'local_file.legacy', action: 'replace' },
                  { name: 'local_file.obsolete', action: 'delete' },
                ],
        };
    }
    await route.fulfill({ json: body });
  });
  await page.goto(server.resolvedUrls.local[0] + '#token=fixture');
  await page.getByRole('button', { name: 'Projects', exact: true }).click();
  const installedTools = page.getByRole('group', { name: 'Installed tools' });
  await installedTools.getByText('Terraform 1.2.3').waitFor();
  await installedTools.getByText('Ansible not found').waitFor();
  const connectButton = page.getByRole('button', { name: 'Connect project' });
  await page.getByLabel('Project location').fill('owner/repository');
  await page.getByText(/Git is needed to clone from GitHub/).waitFor();
  assert.equal(await connectButton.isDisabled(), true);
  await page.getByLabel('Project location').fill('/tmp/fixture-infrastructure');
  assert.equal(await connectButton.isDisabled(), false);
  failClone = true;
  await connectButton.click();
  await page
    .getByRole('alert')
    .filter({ hasText: 'Git clone failed' })
    .waitFor();
  await page
    .getByRole('region', { name: 'Tool output' })
    .getByText('fatal: synthetic branch not found')
    .waitFor();
  failClone = false;
  await page.getByRole('button', { name: 'Connect project' }).click();
  await page.getByRole('button', { name: 'main.tf', exact: true }).click();
  await page
    .getByLabel('content', { exact: true })
    .fill('"Updated from visual editor"');
  await page.getByRole('button', { name: 'Source', exact: true }).click();
  assert.match(
    await page.getByLabel('Project source').inputValue(),
    /Updated from visual editor/,
  );
  await page.getByRole('button', { name: 'Review save', exact: true }).click();
  await page.getByRole('button', { name: 'Approve save', exact: true }).click();
  await page.getByText('Saved reviewed changes', { exact: true }).waitFor();
  await page.getByRole('checkbox').check();
  await page.getByRole('button', { name: 'plan', exact: true }).click();
  assert.equal(calls.filter((x) => x.action === 'plan').length, 1);
  assert.match(
    await page.getByLabel('Review project action').innerText(),
    /to replace/,
  );
  assert.equal(
    await page
      .getByLabel('Review project action')
      .evaluate((el) => el === document.activeElement),
    true,
  );
  if (process.env.RS_TERMIX_SCREENSHOTS) {
    await mkdir(process.env.RS_TERMIX_SCREENSHOTS, { recursive: true });
    await page.screenshot({
      path: join(process.env.RS_TERMIX_SCREENSHOTS, 'projects-review.png'),
      fullPage: true,
    });
  }
  await page.getByRole('button', { name: 'Approve plan', exact: true }).click();
  await page.getByText('plan succeeded', { exact: true }).waitFor();
  const toolOutput = page.getByRole('region', { name: 'Tool output' });
  const outputText = page.getByRole('log', { name: 'Tool output text' });
  await toolOutput
    .getByRole('heading', { name: 'Output · plan main.tf' })
    .waitFor();
  assert.match(await outputText.innerText(), /<img src=x onerror=alert\(1\)>/);
  assert.equal(await outputText.locator('img').count(), 0, 'Output is text');
  await page
    .getByRole('button', { name: 'Visual editor', exact: true })
    .click();
  if (process.env.RS_TERMIX_SCREENSHOTS) {
    await mkdir(process.env.RS_TERMIX_SCREENSHOTS, { recursive: true });
    await page.screenshot({
      path: join(process.env.RS_TERMIX_SCREENSHOTS, 'projects-web.png'),
      fullPage: true,
    });
  }
  await page.getByRole('button', { name: 'Prepare AI context' }).click();
  await page.getByRole('complementary', { name: 'Assistant' }).waitFor();
  assert.equal(calls.filter((x) => x.action === 'ai').length, 1);
  const prompt = page.getByLabel('Your question for the assistant');
  assert.equal(
    await prompt.inputValue(),
    'Explain this synthetic infrastructure plan.',
  );
  assert.deepEqual(assistantRequests, []);
  const reviewed = 'How can I avoid this replacement?';
  await prompt.fill(reviewed);
  const beforeSend = calls.length;
  await page.getByRole('button', { name: 'Send prompt' }).click();
  await page.getByText('Review the replacement before applying.').waitFor();
  assert.deepEqual(assistantRequests, [{ message: reviewed }]);
  assert.equal(
    calls.length,
    beforeSend,
    'Chat cannot execute a project action',
  );
  await page
    .getByRole('button', { name: 'Close assistant', exact: true })
    .click();
  await page.getByRole('tab', { name: 'Projects', exact: true }).click();
  await page.setViewportSize({ width: 390, height: 844 });
  await page
    .getByRole('button', { name: 'Collapse sidebar', exact: true })
    .click();
  if (process.env.RS_TERMIX_SCREENSHOTS)
    await page.screenshot({
      path: join(process.env.RS_TERMIX_SCREENSHOTS, 'projects-mobile.png'),
      fullPage: true,
    });
  await page.getByRole('button', { name: 'deploy.yml', exact: true }).click();
  await page.getByLabel('Inventory file').fill('inventory.ini');
  await page.getByText(/Ansible not found on this runtime/).waitFor();
  for (const name of ['syntax', 'check', 'Review run'])
    assert.equal(
      await page.getByRole('button', { name, exact: true }).isDisabled(),
      true,
    );
  assert.equal(await toolOutput.count(), 1, 'Output stays across files');
  installed['ansible-playbook'] = true;
  await installedTools.getByRole('button', { name: 'Check again' }).click();
  await installedTools.getByText('Ansible 1.2.3').waitFor();
  await page.getByRole('button', { name: 'check', exact: true }).click();
  await page.getByLabel('Host limit').fill('web');
  assert.equal(
    await page
      .getByRole('button', { name: 'Approve check', exact: true })
      .count(),
    0,
    'Options invalidate approval',
  );
  await page.getByRole('button', { name: 'check', exact: true }).click();
  await page
    .getByRole('button', { name: 'Approve check', exact: true })
    .click();
  await page.getByText('plan succeeded', { exact: true }).waitFor();
  assert.equal(
    calls.findLast((x) => x.action === 'check').inventory,
    'inventory.ini',
  );
  assert.equal(calls.find((x) => x.action === 'plan').inventory, undefined);
  await page.getByLabel('content', { exact: true }).fill('"Unsaved"');
  await page.getByRole('button', { name: 'main.tf', exact: true }).click();
  await page
    .getByRole('alertdialog', { name: 'Unsaved project draft' })
    .waitFor();
  await page.getByRole('button', { name: 'Keep editing', exact: true }).click();
  assert.equal(
    await page.getByLabel('content', { exact: true }).inputValue(),
    '"Unsaved"',
  );
  await page
    .getByRole('button', { name: 'Discard draft', exact: true })
    .click();
  await page
    .getByRole('alertdialog')
    .getByRole('button', { name: 'Discard draft', exact: true })
    .click();
  longRun = true;
  runOutput = lines(0, 200);
  await page.getByRole('button', { name: 'check', exact: true }).click();
  await page
    .getByRole('button', { name: 'Approve check', exact: true })
    .click();
  await outputText.getByText('line 199').waitFor();
  const gap = () =>
    outputText.evaluate(
      (el) => el.scrollHeight - el.scrollTop - el.clientHeight,
    );
  assert.ok((await gap()) < 2, 'Follows the tail');
  runOutput += lines(200, 260);
  await outputText.getByText('line 259').waitFor();
  assert.ok((await gap()) < 2, 'Keeps following');
  await outputText.evaluate((el) => {
    el.scrollTop = 0;
    el.dispatchEvent(new Event('scroll'));
  });
  runOutput += '[... some output omitted ...]\nfinal line\n';
  await outputText.getByText('final line').waitFor();
  assert.equal(await outputText.evaluate((el) => el.scrollTop), 0);
  await toolOutput.getByText(/too long to keep in full/).waitFor();
  await toolOutput.getByRole('button', { name: 'Copy output' }).click();
  await toolOutput.getByRole('button', { name: 'Copied' }).waitFor();
  assert.equal(
    await page.evaluate(() => navigator.clipboard.readText()),
    runOutput,
  );
  if (process.env.RS_TERMIX_SCREENSHOTS)
    await page.screenshot({
      path: join(process.env.RS_TERMIX_SCREENSHOTS, 'projects-output.png'),
      fullPage: true,
    });
  // A lost connection keeps the run, its output and Cancel available.
  const results = page.getByRole('region', { name: 'Project results' });
  dropStatus = 3;
  await results
    .getByText(/Job status is unavailable.*Retrying/)
    .waitFor({ timeout: 15000 });
  await page.getByRole('button', { name: 'Cancel run', exact: true }).waitFor();
  await results
    .getByText('Running synthetic apply')
    .waitFor({ timeout: 15000 });
  assert.equal(await page.getByRole('alert').count(), 0, 'Alert clears');
  await page.getByRole('button', { name: 'Cancel run', exact: true }).click();
  await results.getByText(stoppingNote).waitFor();
  const cancelling = page.getByRole('button', { name: 'Cancelling…' });
  assert.equal(await cancelling.isDisabled(), true);
  stopped = true;
  await page.getByText('Cancelled. The run was stopped.').waitFor();
  assert.equal(calls.findLast((x) => x.action === 'cancel').job, 'job-1');
  assert.equal(
    await page.getByRole('button', { name: /Cancel run|Cancelling/ }).count(),
    0,
  );
  assert.match(await outputText.innerText(), /final line/);
  longRun = false;
  failStatus = true;
  const statuses = calls.filter((op) => op.action === 'status').length;
  await page.getByRole('button', { name: 'check', exact: true }).click();
  await page
    .getByRole('button', { name: 'Approve check', exact: true })
    .click();
  await page.getByRole('alert').filter({ hasText: 'Unknown job' }).waitFor();
  await page.waitForTimeout(2300);
  assert.equal(
    calls.filter((op) => op.action === 'status').length,
    statuses + 1,
    'Unknown jobs stop polling',
  );
  assert.deepEqual(errors, []);
  console.log(
    'Projects: visual edits, reviewed save/plan, polling, output, cancel, missing tools, AI and responsive smoke passed',
  );
} finally {
  await browser.close();
  await server.close();
}
