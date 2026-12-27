import assert from 'node:assert/strict';
import { launchApp, assertNoOverflow, until } from './harness.mjs';
const app = await launchApp();
const { page, context } = app;
try {
  const sent = [],
    configs = [];
  let counts = 0,
    release;
  // Without a provider the drawer says so and a prompt is refused.
  await page.goto(app.url);
  await page
    .locator('.rail')
    .getByRole('button', { name: 'Ask assistant', exact: true })
    .click();
  const unconfigured = page.getByRole('complementary', {
    name: 'Assistant',
    exact: true,
  });
  await unconfigured
    .getByRole('heading', { name: 'Assistant is not configured' })
    .waitFor();
  await unconfigured
    .getByLabel('Your question for the assistant')
    .fill('Explain SSH aliases');
  await unconfigured
    .getByRole('button', { name: 'Send prompt', exact: true })
    .click();
  await unconfigured.getByRole('alert').waitFor();
  // This runtime was started without the local CLI runners, and says so.
  await unconfigured
    .getByRole('button', { name: 'Provider setup', exact: true })
    .click();
  const runnersCard = unconfigured.locator('.access-card');
  await runnersCard
    .getByRole('heading', { name: 'Local CLI runners are off', exact: true })
    .waitFor();
  await runnersCard.getByText(/--enable-ai-runners/).waitFor();
  await page
    .getByRole('button', { name: 'Close assistant', exact: true })
    .click();
  await context.route('**/api/runtime', async (route) => {
    const response = await route.fetch();
    await route.fulfill({
      json: {
        ...(await response.json()),
        aiConfigured: true,
        aiProviders: [
          {
            id: 'api',
            name: 'Compatible API',
            enabled: false,
            detail: 'Set API key',
          },
          {
            id: 'codex',
            name: 'Codex',
            enabled: true,
            detail: 'Install Codex CLI',
          },
          {
            id: 'claude',
            name: 'Claude Code',
            enabled: true,
            detail: 'Local CLI · account billing',
          },
          {
            id: 'deepseek',
            name: 'DeepSeek',
            enabled: true,
            detail: 'DeepSeek · deepseek-chat · API billing',
          },
        ],
      },
    });
  });
  await context.route('**/api/ai/context', (route) => {
    counts++;
    return route.fulfill({ json: { text: 'Workspace counts: 2 hosts' } });
  });
  await context.route('**/api/ai/mcp?*', (route) => {
    const url = new URL(route.request().url());
    configs.push(url.search);
    return route.fulfill({
      json: {
        config: `${url.searchParams.get('client')} summary=${url.searchParams.get('summaryOnly')}`,
      },
    });
  });
  await context.route('**/api/ai', async (route) => {
    const body = route.request().postDataJSON();
    sent.push(body);
    if (body.message === 'slow')
      await new Promise((done) => {
        release = done;
      });
    if (body.message === 'later')
      await new Promise((done) => {
        release = done;
      });
    await route
      .fulfill({
        json: {
          reply:
            body.message === 'slow'
              ? 'Stale reply'
              : body.message === 'later'
                ? 'Tall reply\n'.repeat(80)
                : `Reply from ${body.provider}`,
        },
      })
      .catch(() => {});
  });
  await page.reload();
  await page
    .locator('.rail')
    .getByRole('button', { name: 'Ask assistant', exact: true })
    .click();
  const panel = page.getByRole('complementary', {
    name: 'Assistant',
    exact: true,
  });
  const prompt = panel.getByLabel('Your question for the assistant');
  const send = panel.getByRole('button', { name: 'Send prompt', exact: true });
  await panel
    .getByRole('button', { name: 'Claude Code CLI installed', exact: true })
    .waitFor();
  assert.equal(counts, 0);
  assert.equal(configs.length, 0);
  await prompt.fill('Unsent draft');
  await panel
    .getByRole('button', { name: 'Compatible API Setup required', exact: true })
    .click();
  assert.equal(await prompt.inputValue(), 'Unsent draft');
  await send.click();
  assert.equal(sent.length, 0);
  assert.equal(await prompt.inputValue(), 'Unsent draft');
  await panel
    .getByRole('button', { name: 'Claude Code CLI installed', exact: true })
    .click();
  await prompt.fill('Explain SSH');
  await send.click();
  await panel.getByText('Reply from claude', { exact: true }).waitFor();
  assert.deepEqual(sent[0], { message: 'Explain SSH', provider: 'claude' });
  await panel
    .getByRole('button', { name: 'DeepSeek API configured', exact: true })
    .click();
  await panel
    .getByRole('button', {
      name: 'Preview workspace counts in prompt',
      exact: true,
    })
    .click();
  await page.waitForFunction(() =>
    document.querySelector('#ai-prompt').value.includes('Workspace counts'),
  );
  assert.equal(sent.length, 1);
  await prompt.fill('Edited counts');
  await send.click();
  await panel.getByText('Reply from deepseek', { exact: true }).waitFor();
  assert.deepEqual(sent[1], { message: 'Edited counts', provider: 'deepseek' });
  await panel
    .getByRole('button', { name: 'Codex CLI installed', exact: true })
    .click();
  await prompt.fill('Codex question');
  await send.click();
  await panel.getByText('Reply from codex', { exact: true }).waitFor();
  await until(
    () =>
      panel.locator('.history').evaluate((el) => {
        const last = el.lastElementChild.getBoundingClientRect();
        const visible = el.getBoundingClientRect();
        return last.top >= visible.top - 1 && last.bottom <= visible.bottom + 1;
      }),
    'the newest reply is visible inside the transcript',
  );
  assert.deepEqual(sent[2], { message: 'Codex question', provider: 'codex' });
  // Shift+Enter adds a line, Enter sends.
  await prompt.fill('First line');
  await prompt.press('Shift+Enter');
  await prompt.pressSequentially('second line');
  assert.equal(sent.length, 3);
  await prompt.press('Enter');
  await until(() => sent.length === 4, 'Enter sends the prompt');
  assert.equal(sent[3].message, 'First line\nsecond line');
  await panel.getByText('First line').waitFor();
  // A reply that arrives behind Provider setup is shown once it closes.
  const setup = panel.getByRole('button', {
    name: 'Provider setup',
    exact: true,
  });
  await prompt.fill('later');
  await send.click();
  await until(() => !!release, 'held assistant request');
  await setup.click();
  release();
  release = undefined;
  await panel
    .getByText('Waiting for the provider…')
    .waitFor({ state: 'detached' });
  await setup.click();
  await until(
    () =>
      panel.locator('.history').evaluate((el) => {
        const last = el.lastElementChild.getBoundingClientRect();
        return Math.abs(last.top - el.getBoundingClientRect().top) <= 2;
      }),
    'the reply that arrived meanwhile starts the visible transcript',
  );
  await prompt.fill('slow');
  await send.click();
  await until(() => !!release, 'pending assistant request');
  await panel.getByRole('button', { name: 'Stop', exact: true }).click();
  await panel.getByRole('button', { name: 'Clear', exact: true }).click();
  release?.();
  await panel
    .getByRole('button', { name: 'Provider setup', exact: true })
    .click();
  await panel.getByText(/Never enter them/).waitFor();
  assert.equal(await panel.getByText('Local CLI runners are off').count(), 0);
  await panel
    .getByRole('button', {
      name: 'MCP · connect your local assistant',
      exact: true,
    })
    .click();
  await panel.getByLabel('Claude JSON configuration').waitFor();
  assert.equal(configs[0], '?client=claude&summaryOnly=true');
  assert.equal(
    await panel.getByLabel('Claude JSON configuration').inputValue(),
    'claude summary=true',
  );
  await panel.getByLabel('Client', { exact: true }).selectOption('codex');
  await panel.getByLabel('Codex TOML configuration').waitFor();
  assert.equal(
    await panel.getByLabel('Codex TOML configuration').inputValue(),
    'codex summary=true',
  );
  await panel.getByLabel('Summary only', { exact: true }).uncheck();
  await panel.getByLabel('Codex TOML configuration').waitFor();
  assert(configs.includes('?client=codex&summaryOnly=false'));
  assert.equal(
    await panel.getByLabel('Codex TOML configuration').inputValue(),
    'codex summary=false',
  );
  assert.equal(await panel.locator('article').count(), 0);
  await page.setViewportSize({ width: 390, height: 844 });
  await assertNoOverflow(page);
  app.assertClean();
  console.log(
    'Assistant browser passed: providers, context preview, cancellation, MCP and responsive layout.',
  );
} finally {
  await app.close();
}
