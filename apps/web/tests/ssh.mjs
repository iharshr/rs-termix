// Sign-in questions, Save & Connect, changed host keys and reconnecting.
// Every route is mocked: no SSH connection is made and no real key is used.
import assert from 'node:assert/strict';
import { readFile } from 'node:fs/promises';
import { chromium } from 'playwright-core';
import { createServer } from 'vite';
import { until, closeTab } from './harness.mjs';

const server = await createServer({ server: { host: '127.0.0.1', port: 0 } });
await server.listen();
let browser;
try {
  browser = await chromium.launch({
    executablePath: process.env.CHROME_PATH || '/usr/bin/google-chrome',
    headless: true,
    // Software WebGL, so that the shipped renderer is measured too.
    args: ['--no-sandbox', '--enable-unsafe-swiftshader'],
  });
  const page = await browser.newPage({
    viewport: { width: 1280, height: 850 },
  });
  const errors = [];
  page.on('pageerror', (error) => errors.push(error.message));
  // Without WebGL the DOM renderer takes over, and the tests can read it.
  await page.addInitScript(() => {
    const get = HTMLCanvasElement.prototype.getContext;
    HTMLCanvasElement.prototype.getContext = function (type, ...rest) {
      if (type === 'webgl2' && !localStorage.getItem('test-webgl')) return null;
      return get.call(this, type, ...rest);
    };
  });
  const shot = async (name) => {
    const folder = process.env.RS_TERMIX_SCREENSHOTS;
    if (folder) await page.screenshot({ path: `${folder}/ssh-${name}.png` });
  };

  const changedKey = {
    address: 'demo.invalid',
    port: 22,
    offered: { algorithm: 'ssh-ed25519', fingerprint: 'SHA256:offered' },
    stored: [{ algorithm: 'ssh-ed25519', fingerprint: 'SHA256:stored' }],
  };
  let hosts = [],
    prompts = [],
    generation = 0,
    networkRows = [],
    networkActions = [],
    filesReply = null,
    dockerFailure = null,
    dockerCalls = 0,
    saveFailure = null,
    knownHostsFile = false,
    ticketStatus = 0,
    testReply = { json: { elapsedMs: 12, method: 'password', reused: false } };
  const answers = [],
    writes = [],
    actions = [],
    tickets = [],
    sockets = [],
    sent = [];
  const ask = (prompt) => {
    prompts.push({
      target: 'demo@demo.invalid:22',
      purpose: 'terminal',
      expiresInMs: 60000,
      ...prompt,
    });
    generation++;
  };

  await page.route('**/api/**', async (route) => {
    const request = route.request(),
      path = new URL(request.url()).pathname;
    const body = ['POST', 'PUT'].includes(request.method())
      ? request.postDataJSON()
      : null;
    const reply = (json) => route.fulfill({ json });
    if (path === '/api/layouts') return reply({ layouts: {} });
    if (path === '/api/runtime')
      return reply({
        version: 'fixture',
        uptimeSeconds: 0,
        terminalEnabled: true,
        dockerEnabled: true,
        aiConfigured: false,
        keyringAvailable: true,
        knownHostsFile,
      });
    if (path === '/api/hosts' && request.method() === 'GET')
      return reply(hosts);
    if (path.startsWith('/api/hosts')) {
      writes.push(body);
      if (saveFailure) {
        const failure = saveFailure;
        saveFailure = null;
        return route.fulfill({ status: 400, json: failure });
      }
      const {
        privateKey,
        removePrivateKey,
        password,
        passphrase,
        remember,
        forgetSaved,
        ...profile
      } = body;
      const old = hosts.find((h) => path.endsWith(h.id));
      const host = {
        auth: 'auto',
        sshEngine: 'builtin',
        ...old,
        ...profile,
        id: old?.id ?? 'demo',
        hasPrivateKey:
          !removePrivateKey && (!!privateKey || !!old?.hasPrivateKey),
        savedPassword:
          !forgetSaved && ((!!password && !!remember) || !!old?.savedPassword),
        savedPassphrase:
          !forgetSaved &&
          ((!!passphrase && !!remember) || !!old?.savedPassphrase),
      };
      hosts = [host];
      return reply(host);
    }
    if (path === '/api/status')
      return reply({ generation, prompts, vpn: null });
    if (path === '/api/ssh') {
      actions.push(body);
      if (body.action === 'answer') {
        answers.push(body.answer);
        prompts = prompts.filter((p) => p.id !== body.id);
        return reply({ generation: ++generation, prompts });
      }
      if (body.action === 'test') return route.fulfill(testReply);
      if (body.action === 'forgetHostKey') return reply({ removed: 1 });
      if (body.action === 'forgetSecret') {
        hosts[0].savedPassword = false;
        return reply({});
      }
    }
    if (path === '/api/terminal-ticket') {
      tickets.push(body);
      if (ticketStatus)
        return route.fulfill({
          status: ticketStatus,
          json: { error: `Refused ${ticketStatus}.` },
        });
      return reply({ hostId: 'demo', ticket: 'synthetic' });
    }
    if (path === '/api/bookmarks') return reply({ paths: [] });
    if (path === '/api/scripts') return reply({ scripts: [] });
    if (path === '/api/network') {
      networkActions.push(body);
      return reply({
        rows: networkRows,
        keyringLabel: 'OS keyring',
        keyringAvailable: false,
        tunnelsEnabled: true,
        unreadable: 0,
        desktopSignIn: false,
        setup: { openvpn: null, openconnect: null },
      });
    }
    if (path === '/api/files/v2') return filesReply(route);
    if (path === '/api/docker') {
      dockerCalls++;
      return dockerFailure
        ? route.fulfill({ status: 400, json: dockerFailure })
        : reply({ rows: [], detail: '', ticket: null, job: null });
    }
    return route.fulfill({ status: 404, json: { error: 'Unexpected' } });
  });
  await page.routeWebSocket(/\/api\/terminal\//, (socket) => {
    sockets.push(socket);
    socket.onMessage((message) => sent.push(message));
  });
  const state = (value) =>
    sockets.at(-1).send(JSON.stringify({ type: 'state', ...value }));
  const button = (scope, name) =>
    scope.getByRole('button', { name, exact: true });
  const focused = () =>
    page.evaluate(() => {
      const node = document.activeElement;
      return (
        node?.getAttribute('aria-label') ||
        node?.closest('label')?.textContent?.trim() ||
        node?.textContent?.trim()
      );
    });

  await page.goto(server.resolvedUrls.local[0]);

  // Add Host: few required fields, inline errors, Enter saves and connects.
  await page
    .getByRole('navigation', { name: 'Main' })
    .getByRole('button', { name: 'Add host', exact: true })
    .click();
  const form = page.getByRole('form', { name: 'Host details' });
  await button(form, 'Save & Connect').click();
  await form.getByText('Enter the server address.').waitFor();
  await form.getByText('Enter the username.').waitFor();
  assert.equal(await focused(), 'Address / IP');
  assert.equal(writes.length, 0);
  const describedBy = (id) =>
    form.locator(id).evaluate((node) => {
      const message = node.getAttribute('aria-describedby');
      return document.getElementById(message)?.textContent.trim();
    });
  assert.equal(
    await describedBy('[id$="-host-address"]'),
    'Enter the server address.',
  );
  assert(!(await form.locator('[id$="-host-folder"]').isVisible()));
  // The next invalid field takes over, and Enter submits from any field.
  await form.locator('[id$="-host-address"]').fill('demo.invalid');
  await form.locator('[id$="-host-address"]').press('Enter');
  await until(async () => (await focused()) === 'Username', 'username focus');
  assert.equal(
    await describedBy('[id$="-host-username"]'),
    'Enter the username.',
  );
  await form.locator('[id$="-host-username"]').fill('demo');
  await form.locator('[id$="-host-port"]').fill('70000');
  await form.locator('[id$="-host-username"]').press('Enter');
  await until(async () => (await focused()) === 'Port', 'port focus');
  assert.equal(
    await describedBy('[id$="-host-port"]'),
    'Use a port from 1 to 65535.',
  );
  assert.equal(writes.length, 0);
  await form.locator('[id$="-host-port"]').fill('22');
  // Save & Connect is on screen without scrolling, at both widths.
  const fits = async (width) => {
    await page.setViewportSize({ width, height: 800 });
    // A narrow window shows the connection sidebar as a drawer over the page.
    const drawer = button(page, 'Close sidebar');
    if (width < 600 && (await drawer.isVisible()))
      await drawer.dispatchEvent('click');
    await form.locator('.editor-scroll').evaluate((n) => (n.scrollTop = 0));
    // Measured before anything can scroll it into view.
    const box = await button(form, 'Save & Connect').boundingBox();
    assert(box.x >= 0 && box.x + box.width <= width, `button at ${width}`);
    assert(box.y >= 0 && box.y + box.height <= 800, `button at ${width}`);
    await button(form, 'Save & Connect').click({ trial: true });
    assert.equal(
      await form.locator('.editor-scroll').evaluate((n) => n.scrollTop),
      0,
      `scrolled at ${width}`,
    );
    assert(
      await page.evaluate(() => {
        const scroller = document.querySelector('.editor-scroll');
        return (
          document.documentElement.scrollWidth <= innerWidth &&
          scroller.scrollWidth <= scroller.clientWidth
        );
      }),
      `overflow at ${width}`,
    );
  };
  await fits(1280);
  for (const id of [
    '[id$="-host-address"]',
    '[id$="-host-username"]',
    '[id$="-host-port"]',
  ])
    await assert.doesNotReject(async () => {
      const box = await form.locator(id).boundingBox();
      assert(box.y + box.height < 700, id);
    });
  await fits(390);
  const optional = form.getByText('Organize · name, folder, tags, pin');
  await optional.click();
  await fits(390);
  await fits(1280);
  await optional.click();
  await page.setViewportSize({ width: 1280, height: 850 });
  assert.equal(await form.locator('[id$="-host-port"]').inputValue(), '22');
  await form.getByRole('radio', { name: 'Private key' }).check();
  await button(form, 'Save').click();
  await form.getByText(/Paste or choose a private key, or pick/).waitFor();
  const paste = form.locator('[id$="-private-key-paste"]');
  assert.equal(await paste.getAttribute('aria-invalid'), 'true');
  assert.match(
    await describedBy('[id$="-private-key-paste"]'),
    /Paste or choose a private key/,
  );
  await form.getByRole('radio', { name: 'Password', exact: true }).check();
  const password = form.locator('[id$="-host-password"]');
  await password.fill('synthetic-password');
  await form.getByRole('checkbox', { name: 'Remember on this device' }).check();
  await shot('add-host');
  await page.setViewportSize({ width: 390, height: 844 });
  await shot('add-host-phone');
  assert(
    await page.evaluate(
      () => document.documentElement.scrollWidth <= innerWidth,
    ),
  );
  await page.setViewportSize({ width: 1280, height: 850 });
  await password.press('Enter');
  const pane = page.locator('.terminal-pane:not(.hidden)');
  await until(() => sockets.length === 1, 'terminal socket');
  assert.equal(
    await page.getByRole('dialog', { name: 'Confirm connection' }).count(),
    0,
    'Save & Connect needs no second confirmation',
  );
  assert.deepEqual(writes[0], {
    name: 'demo.invalid',
    address: 'demo.invalid',
    username: 'demo',
    port: 22,
    folder: '',
    tags: [],
    pinned: false,
    auth: 'password',
    password: 'synthetic-password',
    remember: true,
  });
  assert.equal(tickets[0].hostId, 'demo');
  assert.equal(tickets[0].expected.address, 'demo.invalid');

  // Questions: host key, password, passphrase and the server's own.
  state({ state: 'connecting' });
  await pane.getByRole('status', { name: 'Opening terminal…' }).waitFor();
  // The keyboard belongs to the terminal when the question arrives.
  const input = pane.locator('.xterm-helper-textarea');
  await input.focus();
  await page.keyboard.type('ls ');
  ask({
    id: 'key',
    kind: 'host-key',
    algorithm: 'ssh-ed25519',
    fingerprint: 'SHA256:first-use',
    openssh: 'none',
  });
  sockets[0].send(JSON.stringify({ type: 'prompt' }));
  const trust = page.getByRole('dialog', { name: 'Trust this server?' });
  await trust.getByText('SHA256:first-use').waitFor();
  await trust.getByText('ssh-ed25519').waitFor();
  // Each fingerprint stands beside its label, to be compared.
  const term = await trust
    .locator('dt', { hasText: 'Fingerprint' })
    .boundingBox();
  const value = await trust.getByText('SHA256:first-use').boundingBox();
  assert(Math.abs(term.y - value.y) < term.height, 'label beside fingerprint');
  assert(value.x > term.x + term.width, 'fingerprint after its label');
  const trustButton = button(trust, 'Trust and connect');
  assert(await trustButton.isDisabled(), 'trust is not available at once');
  // Still typing, before and after the button becomes available.
  await page.keyboard.type('-la');
  await page.keyboard.press('Enter');
  await page.keyboard.press('Space');
  await until(() => trustButton.isEnabled(), 'trust enabled');
  await page.keyboard.type('ls -la');
  await page.keyboard.press('Enter');
  await page.keyboard.press('Space');
  await page.waitForTimeout(200);
  assert(await trust.isVisible());
  assert.equal(answers.length, 0, 'typing must not answer the question');
  // Nor does a click beside it.
  await page.mouse.click(5, 5);
  await page.waitForTimeout(200);
  assert(await trust.isVisible(), 'a backdrop click must not cancel');
  assert.equal(answers.length, 0);
  await shot('trust');
  // A question is modal: no palette and no host search over it.
  await page.keyboard.press('Control+k');
  await page.keyboard.press('/');
  assert.equal(await page.locator('#palette-query').count(), 0);
  assert(await trust.isVisible());
  await trustButton.click();
  await trust.waitFor({ state: 'hidden' });
  assert.deepEqual(answers.at(-1), { type: 'trust' });

  // Nobody is typing: the button gets the focus after a moment.
  await page.getByRole('tab', { name: 'demo.invalid', exact: true }).focus();
  ask({
    id: 'key-again',
    kind: 'host-key',
    algorithm: 'ssh-ed25519',
    fingerprint: 'SHA256:again',
    openssh: 'none',
  });
  await trust.getByText('SHA256:again').waitFor();
  await until(
    async () => (await focused()) === 'Trust and connect',
    'trust focused',
  );
  await page.keyboard.press('Enter');
  await trust.waitFor({ state: 'hidden' });
  assert.equal(answers.length, 2);
  assert.deepEqual(answers.at(-1), { type: 'trust' });

  await page.getByRole('tab', { name: 'demo.invalid', exact: true }).focus();
  ask({
    id: 'held',
    kind: 'host-key',
    algorithm: 'ssh-ed25519',
    fingerprint: 'SHA256:held',
    openssh: 'none',
  });
  await trust.getByText('SHA256:held').waitFor();
  // The first press lands during the guard window; the rest are repeats.
  for (let i = 0; i < 40; i++) {
    await page.keyboard.down('Space');
    await page.waitForTimeout(40);
  }
  assert.equal(await focused(), 'Trust and connect');
  await page.keyboard.up('Space');
  await page.waitForTimeout(200);
  assert(await trust.isVisible());
  assert.equal(answers.length, 2, 'a held key must not answer');
  // A press that starts here does.
  await page.keyboard.press('Space');
  await trust.waitFor({ state: 'hidden' });
  assert.equal(answers.length, 3);
  assert.deepEqual(answers.at(-1), { type: 'trust' });

  ask({
    id: 'conflict',
    kind: 'host-key',
    algorithm: 'ssh-ed25519',
    fingerprint: 'SHA256:conflict',
    openssh: 'conflict',
  });
  await trust.getByText('DIFFERENT key').waitFor();
  await until(async () => (await focused()) === 'Cancel', 'conflict focus');
  await page.keyboard.press('Enter');
  await trust.waitFor({ state: 'hidden' });
  assert.deepEqual(answers.at(-1), { type: 'cancel' });

  // A question that arrives while the user types in a terminal or a field
  // never takes what they type: they have to click or Tab into it.
  await page.evaluate(() => {
    const field = document.createElement('textarea');
    field.id = 'elsewhere';
    document.body.append(field);
  });
  const elsewhere = page.locator('#elsewhere');
  const inElsewhere = () =>
    page.evaluate(() => document.activeElement?.id === 'elsewhere');
  for (const kind of ['password', 'passphrase', 'interactive']) {
    await elsewhere.focus();
    await page.keyboard.type('sudo ');
    const before = answers.length;
    ask(
      kind === 'interactive'
        ? {
            id: `typing-${kind}`,
            kind,
            title: '',
            instructions: '',
            fields: [{ label: 'Code:', echo: false }],
          }
        : { id: `typing-${kind}`, kind, retry: false, canRemember: false },
    );
    const dialog = page.locator('dialog.ssh-prompt[open]');
    await dialog.waitFor();
    assert.equal(
      await dialog.evaluate((node) =>
        document
          .getElementById(node.getAttribute('aria-labelledby'))
          .textContent.trim(),
      ),
      {
        password: 'Password required',
        passphrase: 'Key passphrase required',
        interactive: 'The server asks a question',
      }[kind],
    );
    const field = dialog.locator('input');
    // During the guard window: swallowed, and Tab does not move in.
    await page.keyboard.type('secret');
    await page.keyboard.press('Tab');
    await page.keyboard.type('more');
    await page.keyboard.press('Enter');
    await dialog.getByText('You were typing.').waitFor();
    // And afterwards, without a click or Tab.
    await page.keyboard.type('later');
    await page.keyboard.press('Enter');
    await page.keyboard.press('Space');
    assert.equal(await field.inputValue(), '', kind);
    assert.equal(answers.length, before, kind);
    await page.keyboard.press('Tab');
    assert(await field.evaluate((node) => node === document.activeElement));
    await page.keyboard.type('meant');
    await page.keyboard.press('Enter');
    await dialog.waitFor({ state: 'hidden' });
    assert.equal(answers.length, before + 1);
    assert.deepEqual(
      answers.at(-1),
      kind === 'interactive'
        ? { type: 'fields', values: ['meant'] }
        : { type: 'secret', value: 'meant', remember: false },
    );
    assert(await inElsewhere(), 'focus returns');
  }
  // Nobody typing: the field gets the focus, but only after the window.
  await page.getByRole('tab', { name: 'demo.invalid', exact: true }).focus();
  ask({ id: 'early', kind: 'password', retry: false, canRemember: false });
  const early = page.locator('dialog.ssh-prompt[open]');
  await early.waitFor();
  await page.keyboard.type('early');
  await page.keyboard.press('Enter');
  await until(async () => (await focused()) === 'Password', 'field focused');
  assert.equal(await early.locator('input').inputValue(), '');
  // Focus stays inside, and Escape cancels.
  for (let i = 0; i < 6; i++) await page.keyboard.press('Tab');
  assert(
    await early.evaluate((node) => {
      const active = document.activeElement;
      return node.contains(active) || active === document.body;
    }),
  );
  await page.keyboard.press('Escape');
  await early.waitFor({ state: 'hidden' });
  assert.deepEqual(answers.at(-1), { type: 'cancel' });
  await elsewhere.evaluate((node) => node.remove());
  await page.getByRole('tab', { name: 'demo.invalid', exact: true }).focus();

  ask({ id: 'pw', kind: 'password', retry: true, canRemember: true });
  const passwordDialog = page.getByRole('dialog', {
    name: 'Password required',
  });
  await passwordDialog.getByText('That password was rejected.').waitFor();
  const secret = passwordDialog.getByLabel('Password', { exact: true });
  assert.equal(await secret.getAttribute('type'), 'password');
  await until(async () => (await focused()) === 'Password', 'password focused');
  await page.keyboard.type('typed-secret');
  await passwordDialog
    .getByRole('checkbox', { name: 'Remember on this device' })
    .check();
  await secret.press('Enter');
  await passwordDialog.waitFor({ state: 'hidden' });
  assert.deepEqual(answers.at(-1), {
    type: 'secret',
    value: 'typed-secret',
    remember: true,
  });

  ask({ id: 'pp', kind: 'passphrase', retry: false, canRemember: false });
  ask({
    id: 'code',
    kind: 'interactive',
    title: 'Two steps',
    instructions: 'Read the <b>code</b>',
    fields: [
      { label: 'One-time code:', echo: false },
      { label: 'Device name:', echo: true },
    ],
  });
  const passphrase = page.getByRole('dialog', {
    name: 'Key passphrase required',
  });
  await passphrase.getByText('1 of 2').waitFor();
  assert.equal(await passphrase.getByRole('checkbox').count(), 0);
  await page.keyboard.press('Escape');
  const interactive = page.getByRole('dialog', {
    name: 'The server asks a question',
  });
  await interactive.getByText('Read the <b>code</b>').waitFor();
  assert.deepEqual(answers.at(-1), { type: 'cancel' });
  assert.equal(
    await interactive.getByLabel('One-time code:').getAttribute('type'),
    'password',
  );
  await until(
    async () => (await focused()) === 'One-time code:',
    'code focused',
  );
  await interactive.getByLabel('One-time code:').fill('123456');
  await interactive.getByLabel('Device name:').fill('laptop');
  await interactive.getByLabel('Device name:').press('Enter');
  await interactive.waitFor({ state: 'hidden' });
  assert.deepEqual(answers.at(-1), {
    type: 'fields',
    values: ['123456', 'laptop'],
  });

  // Connected, reconnecting and lost: the screen stays and keeps its size.
  state({ state: 'open' });
  await pane.getByRole('status', { name: 'Terminal open' }).waitFor();
  await page.locator('.tab-state[data-state=connected]').waitFor();
  sockets[0].send(Buffer.from('earlier output\r\n'));
  const rows = pane.locator('.xterm-rows');
  await until(
    async () => (await rows.innerText()).includes('earlier'),
    'terminal output',
  );
  const box = await pane.locator('.terminal-surface').boundingBox();
  state({ state: 'reconnecting', attempt: 2, delayMs: 2000 });
  const banner = pane.getByRole('group', { name: 'Connection status' });
  await banner.getByText('Connection lost. Reconnecting…').waitFor();
  await banner.getByText('Attempt 2, after 2 s').waitFor();
  await shot('reconnecting');
  await page.locator('.tab-state[data-state=reconnecting]').waitFor();
  assert.deepEqual(
    await pane.locator('.terminal-surface').boundingBox(),
    box,
    'the banner must not move the terminal',
  );
  assert((await rows.innerText()).includes('earlier'));
  // The touch keys (shown with a coarse pointer) stay while the link is down.
  const keyBar = pane.locator('[aria-label="Terminal keys"]');
  assert.equal(await keyBar.count(), 1, 'keys while reconnecting');
  const binary = () => sent.filter((m) => typeof m !== 'string');
  let before = binary().length;
  await pane.locator('.xterm-helper-textarea').focus();
  await page.keyboard.type('abc');
  await button(banner, 'Reconnect now').click();
  await until(() => binary().length === before + 1, 'resume');
  assert.equal(binary().at(-1).toString(), '\r', 'typing offline is discarded');
  state({ state: 'lost', code: 'closed', message: 'The connection was lost.' });
  await banner
    .getByText('Connection lost. Press Enter to reconnect.')
    .waitFor();
  await pane.getByRole('status', { name: 'Connection lost' }).waitFor();
  assert.equal(await keyBar.count(), 1, 'keys while lost');
  // By keyboard alone: out of the terminal to Reconnect, then to the rail.
  const inside = (selector) =>
    page.evaluate(
      (selector) => !!document.activeElement.closest(selector),
      selector,
    );
  await pane.locator('.xterm-helper-textarea').focus();
  await page.keyboard.press('Control+Shift+L');
  assert.equal(await focused(), 'Reconnect now');
  await page.keyboard.press('Shift+Tab');
  assert(await inside('.tab-tools'));
  await page.keyboard.press('Shift+Tab');
  assert(await inside('.tab-scroll'));
  for (let i = 0; i < 6 && !(await inside('.rail')); i++)
    await page.keyboard.press('Shift+Tab');
  assert(await inside('.rail'));
  before = binary().length;
  await pane.locator('.xterm-helper-textarea').focus();
  await page.keyboard.press('Enter');
  await until(() => binary().length === before + 1, 'Enter reconnects');
  await button(pane, 'Reconnect').click();
  await until(() => binary().length === before + 2, 'header reconnect');
  assert.equal(sockets.length, 1, 'the same session is resumed');
  state({ state: 'open' });
  await banner.waitFor({ state: 'hidden' });
  assert((await rows.innerText()).includes('earlier'));

  state({
    state: 'lost',
    code: 'closed',
    message: 'The SSH connection was lost.',
  });
  await banner
    .getByText('Connection lost. Press Enter to reconnect.')
    .waitFor();
  assert(!(await banner.innerText()).includes('The SSH connection was lost.'));
  state({
    state: 'failed',
    code: 'auth-needed',
    message: 'This server needs you to sign in again.',
  });
  await button(banner, 'Sign in').waitFor();
  assert.equal(await button(banner, 'Try again').count(), 0);
  state({
    state: 'failed',
    code: 'script-changed',
    message: 'Script changed. Reopen Scripts to review it.',
  });
  await banner.getByText('Script changed.').waitFor();
  assert.deepEqual(
    (await banner.getByRole('button').allInnerTexts()).map((t) => t.trim()),
    ['Close'],
  );
  state({ state: 'open' });
  await banner.waitFor({ state: 'hidden' });

  // In a terminal the table's chords stay here, all other keys go out.
  await page.context().grantPermissions(['clipboard-read', 'clipboard-write']);
  const screenInput = pane.locator('.xterm-helper-textarea');
  await screenInput.focus();
  const frames = binary().length;
  await page.keyboard.press('Control+Shift+F');
  const needle = pane.getByRole('textbox', { name: 'Find in terminal' });
  await needle.fill('EARLIER');
  await pane.getByText('1 of 1', { exact: true }).waitFor();
  await needle.fill('absent');
  await pane.getByText('No matches').waitFor();
  await page.keyboard.press('Escape');
  await needle.waitFor({ state: 'detached' });
  await page.keyboard.press('Control+Shift+A');
  await page.keyboard.press('Control+Shift+C');
  await until(
    async () =>
      (await page.evaluate(() => navigator.clipboard.readText())).includes(
        'earlier output',
      ),
    'copy',
  );
  await page.keyboard.press('Control+Shift+K');
  await page.locator('#palette-query').waitFor();
  await page.keyboard.press('Escape');
  await page.locator('#palette-query').waitFor({ state: 'detached' });
  assert.equal(binary().length, frames, 'the chords send nothing');
  await screenInput.focus();
  await page.keyboard.press('Control+k');
  await until(() => binary().length === frames + 1, 'Ctrl+K');
  assert.equal(binary().at(-1).toString(), '\x0b', 'Ctrl+K is the program’s');

  // A large paste travels in pieces.
  before = binary().length;
  await pane.locator('.xterm-helper-textarea').evaluate((node) => {
    const clipboardData = new DataTransfer();
    clipboardData.setData('text/plain', 'x'.repeat(40000));
    node.dispatchEvent(
      new ClipboardEvent('paste', {
        bubbles: true,
        cancelable: true,
        clipboardData,
      }),
    );
  });
  const pasted = () => binary().slice(before);
  await until(
    () => pasted().reduce((n, m) => n + m.length, 0) === 40000,
    'paste',
  );
  assert(pasted().length >= 3);
  assert(pasted().every((m) => m.length <= 16384));

  // A changed key is a warning, forgotten only in two deliberate steps.
  // Shell typing, tab completion included, must not get there.
  await pane.locator('.xterm-helper-textarea').focus();
  await page.keyboard.type('cp fo');
  state({
    state: 'failed',
    code: 'host-key-changed',
    message: 'WARNING: the host key has CHANGED.',
    hostKey: changedKey,
  });
  const warning = page.getByRole('dialog', {
    name: 'Warning: host key changed',
  });
  await warning.getByText('SHA256:offered').waitFor();
  await warning.getByText('SHA256:stored').waitFor();
  const forgot = () => actions.filter((a) => a.action === 'forgetHostKey');
  const completion = async (delay) => {
    for (const key of ['o', 'Tab', 'Space', 'b', 'a', 'Tab', 'Space'])
      await page.keyboard.press(key, { delay });
  };
  // At once, and again slowly after the guard window has passed.
  await completion(0);
  await warning.getByText('You were typing.').waitFor();
  await completion(0);
  for (const key of ['Tab', 'Space', 'Tab', 'Space', 'Tab', 'Enter']) {
    await page.waitForTimeout(150);
    await page.keyboard.press(key);
  }
  await page.waitForTimeout(200);
  assert.equal(forgot().length, 0, 'typing must not forget the key');
  await page.keyboard.press('Escape');
  await warning.waitFor({ state: 'hidden' });
  await page.getByRole('tab', { name: 'demo.invalid', exact: true }).focus();
  await button(banner, 'Forget old key…').click();
  await warning.getByText('SHA256:stored').waitFor();
  await shot('changed-key');
  assert.deepEqual(
    (await warning.getByRole('button').allInnerTexts()).map((t) => t.trim()),
    ['Cancel', 'Forget old key…'],
  );
  await until(async () => (await focused()) === 'Cancel', 'cancel focused');
  await page.keyboard.press('Enter');
  await warning.waitFor({ state: 'hidden' });
  await button(banner, 'Forget old key…').click();
  // By keyboard: a press right after another key is ignored, then honoured.
  await until(async () => (await focused()) === 'Cancel', 'cancel focused');
  await page.keyboard.press('Tab');
  await page.keyboard.press('Enter');
  await warning.getByText('Keys came too quickly.').waitFor();
  await page.waitForTimeout(800);
  await page.keyboard.press('Enter');
  const confirm = page.getByRole('dialog', { name: 'Forget the old key?' });
  await until(async () => (await focused()) === 'Cancel', 'confirm focus');
  await page.keyboard.press('Tab');
  await page.keyboard.press('Space');
  await confirm.getByText('Keys came too quickly.').waitFor();
  assert.equal(forgot().length, 0);
  await button(confirm, 'Forget old key').click();
  await confirm.waitFor({ state: 'hidden' });
  assert.deepEqual(actions.at(-1), {
    action: 'forgetHostKey',
    address: 'demo.invalid',
    port: 22,
    fingerprint: 'SHA256:stored',
  });
  await banner.getByText('Old host key forgotten.').waitFor();
  assert.equal(await button(banner, 'Forget old key…').count(), 0);
  await button(banner, 'Try again').click();
  await until(() => sockets.length === 2, 'new session');

  // Closing a live session asks first; the banner's Close does not.
  state({ state: 'open' });
  await pane.getByRole('status', { name: 'Terminal open' }).waitFor();
  await closeTab(page, 'demo.invalid');
  const closing = page.getByRole('dialog', { name: 'Close this session?' });
  await button(closing, 'Keep open').click();
  assert.equal(await page.locator('.terminal-pane').count(), 1);
  state({ state: 'lost', code: 'closed', message: 'The connection was lost.' });
  await button(banner, 'Close').click();
  assert.equal(await page.locator('.terminal-pane').count(), 0);

  // The destination changed since the last connection: review it once.
  await page.evaluate(() =>
    localStorage.setItem(
      'termix-connected-destinations',
      JSON.stringify({ demo: JSON.stringify(['demo', 'old.invalid', 22]) }),
    ),
  );
  await page.reload();
  await page
    .getByRole('button', { name: 'Connect to demo.invalid', exact: true })
    .last()
    .click();
  const review = page.getByRole('dialog', { name: 'Confirm connection' });
  await review.getByText(/destination changed/).waitFor();
  await button(review, 'Cancel').click();
  assert.equal(sockets.length, 2);

  // Files raises questions and warnings through the same dialog.
  let release;
  const answered = new Promise((done) => (release = done));
  filesReply = async (route) => {
    ask({
      id: 'files',
      purpose: 'files',
      kind: 'password',
      retry: false,
      canRemember: true,
    });
    await answered;
    await route.fulfill({
      status: 400,
      json: {
        error: 'WARNING: the host key has CHANGED.',
        code: 'host-key-changed',
        hostKey: changedKey,
      },
    });
  };
  await button(page, 'Browse files on demo.invalid').click();
  await passwordDialog.getByText(/· files/).waitFor();
  await passwordDialog
    .getByLabel('Password', { exact: true })
    .fill('files-secret');
  await button(passwordDialog, 'Continue').click();
  await passwordDialog.waitFor({ state: 'hidden' });
  release();
  await warning.waitFor();
  await until(async () => (await focused()) === 'Cancel', 'warning focus');
  await page.keyboard.press('Escape');
  await warning.waitFor({ state: 'hidden' });

  const files = page.getByRole('region', { name: 'Files for demo.invalid' });
  let fileCalls = 0;
  const fileFails = async (code, extra = {}) => {
    filesReply = (route) => {
      fileCalls++;
      return route.fulfill({
        status: 400,
        json: { error: `Synthetic ${code}.`, code, ...extra },
      });
    };
    await files.getByRole('button', { name: 'Refresh' }).click();
    await files.getByText(`Synthetic ${code}.`).waitFor();
    assert.equal(await files.getByText(`Synthetic ${code}.`).count(), 1);
    assert.equal(await page.locator('.app-error').count(), 0);
  };
  for (const [code, action] of [
    ['refused', 'Retry'],
    ['auth-needed', 'Sign in'],
  ]) {
    await fileFails(code);
    const calls = fileCalls;
    await button(files, action).click();
    await until(() => fileCalls === calls + 1, `files ${action}`);
  }
  await fileFails('auth-failed');
  for (const name of ['Retry', 'Sign in', 'Forget old key…'])
    assert.equal(await button(files, name).count(), 0, name);
  await fileFails('host-key-changed', { hostKey: changedKey });
  await warning.waitFor();
  await button(warning, 'Cancel').click();
  assert.equal(await button(files, 'Retry').count(), 0);
  await button(files, 'Forget old key…').click();
  await warning.waitFor();
  await button(warning, 'Cancel').click();
  // Once it is forgotten, this refusal has nothing left to review. A new one has.
  await button(files, 'Forget old key…').click();
  await button(warning, 'Forget old key…').click();
  await button(confirm, 'Forget old key').click();
  await confirm.waitFor({ state: 'hidden' });
  await files.getByText('Old host key forgotten.').waitFor();
  assert.equal(await button(files, 'Forget old key…').count(), 0);
  await fileFails('host-key-changed', { hostKey: changedKey });
  await warning.waitFor();
  await button(warning, 'Cancel').click();
  await button(files, 'Forget old key…').waitFor();

  // Test connection, a wrong passphrase and a saved password in the editor.
  await button(page, 'Actions for demo.invalid').click();
  await page.getByRole('menuitem', { name: 'Edit', exact: true }).click();
  await form.getByText('A password is saved on this device.').waitFor();
  const saves = writes.length;
  await button(form, 'Test connection').click();
  await form
    .getByRole('status')
    .filter({ hasText: 'Connected in 12 ms. Signed in with password.' })
    .waitFor();
  assert.equal(writes.length, saves, 'an unchanged host is not saved again');
  assert.deepEqual(actions.at(-1), {
    action: 'test',
    hostId: 'demo',
    expected: { address: 'demo.invalid', port: 22, username: 'demo' },
  });
  testReply = { json: { elapsedMs: 1, method: 'password', reused: true } };
  await button(form, 'Test connection').click();
  await form
    .getByRole('status')
    .filter({ hasText: 'It is already open, signed in with password.' })
    .waitFor();
  for (const [code, action] of [
    ['unreachable', 'Retry'],
    ['auth-needed', 'Sign in'],
    ['host-key-changed', 'Forget old key…'],
  ]) {
    testReply = {
      status: 400,
      json: { error: `Synthetic ${code}.`, code, hostKey: changedKey },
    };
    await button(form, 'Test connection').click();
    await form
      .getByRole('alert')
      .filter({ hasText: `Synthetic ${code}.` })
      .waitFor();
    assert.equal(await form.getByText(`Synthetic ${code}.`).count(), 1);
    assert.equal(await page.locator('.app-error').count(), 0);
    if (code === 'host-key-changed') {
      await warning.waitFor();
      await button(warning, 'Cancel').click();
      await button(form, action).click();
      await warning.waitFor();
      await button(warning, 'Cancel').click();
    } else {
      const tests = actions.length;
      await button(form, action).click();
      await until(() => actions.length === tests + 1, `test ${action}`);
    }
  }
  testReply = {
    status: 400,
    json: { error: 'The server rejected the sign-in.', code: 'auth-failed' },
  };
  await form.locator('[id$="-host-port"]').fill('2222');
  await button(form, 'Test connection').click();
  await form
    .getByRole('alert')
    .filter({ hasText: 'rejected the sign-in' })
    .waitFor();
  assert.equal(writes.length, saves + 1, 'changes are saved before a test');
  assert.equal(actions.at(-1).expected.port, 2222);
  await button(form, 'Forget saved password').click();
  await form
    .getByText('A password is saved on this device.')
    .waitFor({ state: 'hidden' });
  await form.getByRole('radio', { name: 'Private key' }).check();
  await form.getByLabel('Choose private key file').setInputFiles({
    name: 'synthetic',
    mimeType: 'text/plain',
    buffer: Buffer.from('SYNTHETIC PRIVATE KEY INPUT'),
  });
  const unlock = form.getByLabel('Key passphrase', { exact: true });
  await unlock.fill('wrong');
  saveFailure = {
    error: 'The passphrase does not unlock this private key.',
    code: 'bad-passphrase',
  };
  await button(form, 'Save').click();
  await form
    .getByRole('alert')
    .filter({ hasText: 'does not unlock' })
    .waitFor();
  assert.equal(await unlock.getAttribute('aria-invalid'), 'true');
  assert.match(
    await describedBy('[id$="-host-passphrase"]'),
    /does not unlock/,
  );
  assert.equal(await page.locator('.app-error').count(), 0);
  await unlock.fill('right');
  await button(form, 'Save').click();
  await form.waitFor({ state: 'detached' });
  assert.equal(writes.at(-1).passphrase, 'right');
  // A key stays `auto`, so the server can still ask for a code.
  assert.equal(writes.at(-1).auth, 'auto');
  assert.equal('password' in writes.at(-1), false);

  const editHost = async () => {
    await page.reload();
    await button(page, 'Actions for demo.invalid').click();
    await page.getByRole('menuitem', { name: 'Edit', exact: true }).click();
    await form.waitFor();
  };
  const radio = (name) => form.getByRole('radio', { name, exact: true });
  const store = async () => {
    await button(form, 'Save').click();
    await form.waitFor({ state: 'detached' });
    return writes.at(-1);
  };

  // "Only this key" is a deliberate choice.
  await editHost();
  await form.getByText('Advanced', { exact: true }).click();
  await form.getByRole('checkbox', { name: /Use only this key/ }).check();
  assert.equal((await store()).auth, 'key');

  // Removing a key is kept when another method is chosen before saving.
  await editHost();
  await button(form, 'Remove key').click();
  await radio('Password').check();
  const removed = await store();
  assert.equal(removed.removePrivateKey, true);
  assert.equal(removed.auth, 'password');
  assert.equal(hosts[0].hasPrivateKey, false);

  // "Ask every time" drops what is held for the host, and says so.
  Object.assign(hosts[0], {
    auth: 'auto',
    hasPrivateKey: true,
    savedPassword: true,
  });
  await editHost();
  await form.getByText('A password is saved on this device.').waitFor();
  await radio('Ask every time / agent').check();
  await form.getByText(/Saving removes any attached private key/).waitFor();
  await button(form, 'Forget saved password').waitFor();
  const asking = await store();
  assert.equal(asking.auth, 'auto');
  assert.equal(asking.removePrivateKey, true);
  assert.equal(asking.forgetSaved, true);

  // A password remembered from a question stays visible on such a host.
  Object.assign(hosts[0], { savedPassword: true });
  await editHost();
  assert(await radio('Ask every time / agent').isChecked());
  await button(form, 'Forget saved password').waitFor();
  await form.getByText('Organize · name, folder, tags, pin').click();
  await form.locator('[id$="-host-folder"]').fill('lab');
  await button(form, 'Forget saved password').click();
  await form
    .getByText('A password is saved on this device.')
    .waitFor({ state: 'hidden' });
  assert(
    await form.locator('[id$="-host-folder"]').isVisible(),
    'Advanced stays open',
  );
  assert.equal(await form.locator('[id$="-host-folder"]').inputValue(), 'lab');
  assert.equal((await store()).folder, 'lab');
  await page.reload();

  // Tunnels show that they are reconnecting or need a sign-in.
  const tunnel = (id, state, extra = {}) => ({
    profile: {
      id,
      revision: 'r',
      spec: { name: id, kind: 'local', listenPort: 8080, targetPort: 80 },
    },
    review: 'Synthetic tunnel',
    detail: '',
    state,
    running: state === 'reconnecting',
    canStart: state !== 'reconnecting',
    savedPassword: false,
    savedPins: 0,
    ...extra,
  });
  networkRows = [
    tunnel('again', 'reconnecting'),
    tunnel('login', 'needs-login'),
    tunnel('changed', 'failed', {
      code: 'host-key-changed',
      hostKey: changedKey,
    }),
    tunnel('down', 'failed', { code: 'refused' }),
    tunnel('denied', 'failed', {
      code: 'auth-failed',
      detail: 'Synthetic rejection',
    }),
  ];
  await page
    .getByRole('navigation', { name: 'Main' })
    .getByRole('button', { name: 'Network', exact: true })
    .click();
  const network = page.locator('.network-view');
  const tunnelRow = (name) =>
    network.getByRole('listitem', { name, exact: true });
  await tunnelRow('again').getByText('Reconnecting…').waitFor();
  await tunnelRow('login').getByText('Needs sign-in').waitFor();
  // Signing in is a start like any other.
  await button(tunnelRow('login'), 'Sign in').click();
  await until(
    () => networkActions.some((a) => a.action === 'start' && a.id === 'login'),
    'tunnel sign-in',
  );
  await button(tunnelRow('down'), 'Retry').waitFor();
  await tunnelRow('denied')
    .getByText(/Synthetic rejection/)
    .waitFor();
  for (const name of ['Retry', 'Sign in', 'Forget old key…'])
    assert.equal(await button(tunnelRow('denied'), name).count(), 0, name);
  await button(tunnelRow('changed'), 'Forget old key…').click();
  await warning.waitFor();
  await button(warning, 'Cancel').click();

  // With --known-hosts the file decides: nothing here can forget a key.
  knownHostsFile = true;
  // Clear the flag that keeps the reviewed destination, then reload.
  await page.evaluate(() =>
    localStorage.removeItem('termix-connected-destinations'),
  );
  await page.reload();
  const opened = sockets.length;
  await page
    .getByRole('button', { name: 'Connect to demo.invalid', exact: true })
    .last()
    .click();
  await until(() => sockets.length === opened + 1, 'file-trust terminal');
  state({
    state: 'failed',
    code: 'host-key-changed',
    message: 'WARNING: the host key has CHANGED.',
    hostKey: changedKey,
  });
  await warning.getByText(/Update that file/).waitFor();
  assert.deepEqual(
    (await warning.getByRole('button').allInnerTexts()).map((t) => t.trim()),
    ['Cancel'],
  );
  await button(warning, 'Cancel').click();
  await banner.getByText(/Update that file/).waitFor();
  assert.equal(await button(banner, 'Forget old key…').count(), 0);
  // An unknown key is never asked about with --known-hosts: say what decides.
  state({ state: 'open' });
  await banner.waitFor({ state: 'hidden' });
  state({
    state: 'failed',
    code: 'host-key-unknown',
    message: 'Unknown host key.',
  });
  await banner.getByText(/Update that file/).waitFor();
  assert.equal(await button(banner, 'Forget old key…').count(), 0);

  await page
    .getByRole('navigation', { name: 'Main' })
    .getByRole('button', { name: 'Network', exact: true })
    .click();
  await tunnelRow('changed')
    .getByText(/Update that file/)
    .waitFor();
  assert.equal(await button(network, 'Forget old key…').count(), 0);
  // Docker offers the same next steps. With --known-hosts, no forgetting.
  await page
    .getByRole('navigation', { name: 'Main' })
    .getByRole('button', { name: 'Docker', exact: true })
    .click();
  const docker = page.locator('.docker-view');
  await docker.getByRole('button', { name: 'Refresh' }).waitFor();
  for (const [code, action] of [
    ['timeout', 'Retry'],
    ['auth-needed', 'Sign in'],
    ['host-key-changed', null],
  ]) {
    dockerFailure = {
      error: `Docker ${code}.`,
      code,
      hostKey: changedKey,
    };
    await docker.getByRole('button', { name: 'Refresh' }).click();
    await docker.getByText(`Docker ${code}.`).waitFor();
    assert.equal(await docker.getByText(`Docker ${code}.`).count(), 1);
    assert.equal(await page.locator('.app-error').count(), 0);
    if (action) {
      const calls = dockerCalls;
      await button(docker, action).click();
      await until(() => dockerCalls > calls, `docker ${action}`);
    } else {
      await button(warning, 'Cancel').click();
      await docker.getByText(/Update that file/).waitFor();
      assert.equal(await button(docker, 'Forget old key…').count(), 0);
    }
  }
  dockerFailure = { error: 'Docker unknown key.', code: 'host-key-unknown' };
  await docker.getByRole('button', { name: 'Refresh' }).click();
  await docker.getByText('Docker unknown key.').waitFor();
  await docker.getByText(/Update that file/).waitFor();

  // The terminal itself, in a new session.
  await page.reload();
  const before2 = sockets.length;
  await page
    .getByRole('button', { name: 'Connect to demo.invalid', exact: true })
    .last()
    .click();
  await until(() => sockets.length === before2 + 1, 'another terminal');
  const write = (data) => sockets.at(-1).send(Buffer.from(data));
  state({ state: 'open' });
  await pane.getByRole('status', { name: 'Terminal open' }).waitFor();
  const lines = () =>
    pane
      .locator('.xterm-rows > div')
      .evaluateAll((all) =>
        all.map((row) => row.textContent.replace(/\u00a0/g, ' ').trimEnd()),
      );

  // The runtime's separator after a reconnect, byte for byte: the message is
  // directly below the old output, on the main screen.
  const literal = (
    await readFile(
      new URL('../../../crates/runtime/src/terminal.rs', import.meta.url),
      'utf8',
    )
  ).match(/const SEPARATOR: &\[u8\] = b"([\s\S]*?)";/)[1];
  const separator = literal
    .replace(/\\\r?\n\s*/g, '')
    .replace(/\\x([0-9a-f]{2})/g, (_, hex) =>
      String.fromCharCode(parseInt(hex, 16)),
    )
    .replace(/\\r/g, '\r')
    .replace(/\\n/g, '\n');
  const MARK = '--- Reconnected. This is a new shell. ---';
  const program =
    '\x1b[H\x1b[2Jfull screen\x1b[3;7r\x1b[?1000h\x1b[?2004h\x1b[10;1Hstatus';
  const numbered = (count) =>
    Array.from({ length: count }, (_, i) => `line ${i}`).join('\r\n');
  for (const [name, output, last] of [
    ['half-full screen', numbered(12), 'line 11'],
    ['scroll region', 'one\r\ntwo\x1b[3;7r\x1b[2;4H', 'two'],
    ['1049', `one\r\ntwo\x1b[?1049h${program}`, 'two'],
    ['47', `one\r\ntwo\x1b7\x1b[?47h${program}`, 'two'],
    ['full history', numbered(12000), 'line 11999'],
  ]) {
    write('\x1bc' + output + separator);
    let screen = [];
    await until(
      async () => {
        screen = await lines();
        const at = screen.indexOf(MARK);
        return at > 0 && screen[at - 1] === last;
      },
      `separator after ${name}: ${JSON.stringify(screen)}`,
    );
    assert(!screen.includes('full screen'), name);
  }
  // 10,000 lines of history, and no more.
  await pane.locator('.xterm-helper-textarea').focus();
  await page.keyboard.press('Control+Shift+F');
  await needle.fill('line 1999');
  await pane.getByText('1 of 1', { exact: true }).waitFor();
  await needle.fill('line 1500');
  await pane.getByText('No matches').waitFor();
  await needle.fill('line 1199');
  await pane.getByText('10 of 10', { exact: true }).waitFor();
  await button(pane, 'Previous match').click();
  await pane.getByText('9 of 10', { exact: true }).waitFor();
  await button(pane, 'Next match').click();
  await pane.getByText('10 of 10', { exact: true }).waitFor();
  await button(pane, 'Close find').click();

  const row = await pane.locator('.xterm-rows > div').first().boundingBox();
  assert(Math.abs(row.height - 17) <= 1, `row height ${row.height}`);

  // A link is opened only after the whole address was shown and confirmed.
  await page.evaluate(() => {
    window.opened = [];
    window.open = (...args) => (window.opened.push(args), null);
  });
  const links = page.getByRole('dialog', { name: 'Open this link?' });
  const clickFirstRow = async (ctrl) => {
    await page.mouse.move(row.x + 200, row.y + 100);
    await page.mouse.move(row.x + 12, row.y + row.height / 2);
    if (ctrl) await page.keyboard.down('Control');
    await page.mouse.down();
    await page.mouse.up();
    if (ctrl) await page.keyboard.up('Control');
  };
  const osc8 = (url) => `\x1b]8;;${url}\x1b\\label\x1b]8;;\x1b\\`;
  for (const [text, href] of [
    [
      'https://example.invalid/a/long/path?q=1',
      'https://example.invalid/a/long/path?q=1',
    ],
    [osc8('https://named.invalid/'), 'https://named.invalid/'],
  ]) {
    write('\x1bc' + text);
    await until(async () => !!(await lines())[0], 'link text');
    await clickFirstRow(false);
    await page.waitForTimeout(200);
    assert.equal(await links.count(), 0, 'a plain click only selects');
    await clickFirstRow(true);
    await links.getByText(href, { exact: true }).waitFor();
    await button(links, 'Cancel').click();
    await links.waitFor({ state: 'hidden' });
    assert.deepEqual(await page.evaluate(() => window.opened), []);
  }
  await clickFirstRow(true);
  await button(links, 'Copy link').click();
  await until(
    async () =>
      (await page.evaluate(() => navigator.clipboard.readText())) ===
      'https://named.invalid/',
    'link copied',
  );
  await clickFirstRow(true);
  await button(links, 'Open').click();
  assert.deepEqual(await page.evaluate(() => window.opened), [
    ['https://named.invalid/', '_blank', 'noopener,noreferrer'],
  ]);
  write('\x1bc' + osc8('file:///etc/hostname'));
  await until(async () => (await lines())[0] === 'label', 'file link');
  await clickFirstRow(true);
  await page.waitForTimeout(200);
  assert.equal(await links.count(), 0, 'only http and https');

  // Several changes of size in a row tell the program once.
  const sizes = () =>
    sent.filter((m) => typeof m === 'string' && m.startsWith('{"cols"')).length;
  await page.waitForTimeout(200);
  const sizesBefore = sizes();
  await pane.locator('.terminal-surface').evaluate(async (surface) => {
    for (let width = 700; width >= 500; width -= 50) {
      surface.style.width = `${width}px`;
      await new Promise((done) => setTimeout(done, 20));
    }
  });
  await page.waitForTimeout(300);
  assert.equal(sizes(), sizesBefore + 1, 'one resize message');
  // A few pixels that change neither columns nor rows are not news.
  const widen = async (width) => {
    await pane
      .locator('.terminal-surface')
      .evaluate((surface, width) => (surface.style.width = width), width);
    await page.waitForTimeout(300);
  };
  await widen('600px');
  const settled = sizes();
  await widen('600.5px');
  assert.equal(sizes(), settled, 'no message for an unchanged size');
  await pane
    .locator('.terminal-surface')
    .evaluate((surface) => (surface.style.width = ''));

  // Keys for a touch screen; Ctrl holds for the next key.
  const keys = pane.getByRole('toolbar', { name: 'Terminal keys' });
  assert(!(await keys.isVisible()), 'only with a coarse pointer');
  const touch = await page.context().newCDPSession(page);
  await touch.send('Emulation.setTouchEmulationEnabled', {
    enabled: true,
    maxTouchPoints: 5,
  });
  await keys.waitFor();
  write('\x1bc');
  await pane.locator('.xterm-helper-textarea').focus();
  const typed = binary().length;
  for (const name of ['Esc', 'Tab', 'Up arrow'])
    await button(keys, name).click();
  await button(keys, 'Ctrl').click();
  await page.keyboard.type('c');
  await button(keys, 'Ctrl').click();
  await button(keys, 'Left arrow').click();
  await page.keyboard.type('c');
  await until(() => binary().length === typed + 6, 'touch keys');
  assert.deepEqual(binary().slice(typed).map(String), [
    '\x1b',
    '\t',
    '\x1b[A',
    '\x03',
    '\x1b[1;5D',
    'c',
  ]);
  await touch.send('Emulation.setTouchEmulationEnabled', { enabled: false });
  await keys.waitFor({ state: 'hidden' });

  // 10 MiB of text, and Ctrl+C in the middle of it.
  const chunk = Buffer.from(
    Array.from(
      { length: 819 },
      (_, i) => `${i} ${'synthetic output '.repeat(5)}`.slice(0, 78) + '\r\n',
    ).join(''),
  );
  const flood = async (renderer) => {
    await pane.locator('.xterm-helper-textarea').focus();
    await page.evaluate(() => {
      window.longest = 0;
      new PerformanceObserver((list) => {
        for (const entry of list.getEntries())
          window.longest = Math.max(window.longest, entry.duration);
      }).observe({ type: 'longtask' });
    });
    const from = binary().length;
    const received = (pattern) =>
      binary()
        .slice(from)
        .some((m) => pattern.test(m.toString()));
    const started = performance.now();
    for (let i = 0; i < 160; i++) sockets.at(-1).send(chunk);
    // The terminal answers this once it has read everything before it.
    sockets.at(-1).send(Buffer.from('\x1b[6n'));
    const pressedAt = performance.now();
    await page.keyboard.press('Control+c');
    await until(() => received(/\x03/), 'Ctrl+C');
    const interrupt = Math.round(performance.now() - pressedAt);
    while (!received(/\x1b\[\d+;\d+R/)) {
      assert(performance.now() - started < 60000, `${renderer}: not read`);
      await page.waitForTimeout(20);
    }
    const elapsed = Math.round(performance.now() - started);
    const longest = Math.round(await page.evaluate(() => window.longest));
    console.log(
      `10 MiB, ${renderer}: ${elapsed} ms, longest task ${longest} ms, Ctrl+C ${interrupt} ms`,
    );
    // Twice the budget, as for every timing that runs in CI.
    assert(elapsed <= 6000, `${renderer}: ${elapsed} ms`);
    assert(longest <= 200, `${renderer}: ${longest} ms task`);
    assert(interrupt <= 400, `${renderer}: Ctrl+C ${interrupt} ms`);
  };
  await flood('DOM renderer');

  // The side panel ends a session without a button of the pane.
  await page
    .getByRole('navigation', { name: 'Main' })
    .getByRole('button', { name: 'Connections', exact: true })
    .click();
  await button(page, 'Disconnect demo.invalid').click();
  await pane.getByRole('status', { name: 'Disconnected' }).waitFor();
  // The startup flag is named only when access was refused.
  for (const [status, hinted] of [
    [400, false],
    [403, true],
  ]) {
    ticketStatus = status;
    await button(pane, 'Reconnect').click();
    const alert = pane.getByRole('alert').filter({ hasText: `${status}.` });
    await alert.waitFor();
    assert.equal(
      (await alert.innerText()).includes('--enable-terminal'),
      hinted,
      `${status}`,
    );
  }
  ticketStatus = 0;

  // The same with WebGL, where this Chrome has it.
  await page.evaluate(() => localStorage.setItem('test-webgl', '1'));
  await page.reload();
  const before3 = sockets.length;
  await page
    .getByRole('button', { name: 'Connect to demo.invalid', exact: true })
    .last()
    .click();
  await until(() => sockets.length === before3 + 1, 'WebGL terminal');
  state({ state: 'open' });
  await pane.getByRole('status', { name: 'Terminal open' }).waitFor();
  await pane.locator('.xterm-screen canvas').first().waitFor();
  await flood('WebGL renderer');
  // A lost context hands the screen, with its text, to the DOM renderer.
  write('\x1bckept across the loss');
  await pane.locator('.xterm-screen canvas').evaluateAll((all) => {
    for (const canvas of all)
      canvas
        .getContext('webgl2')
        ?.getExtension('WEBGL_lose_context')
        ?.loseContext();
  });
  await until(
    async () => (await lines())[0] === 'kept across the loss',
    'DOM renderer after context loss',
  );
  await page.evaluate(() => localStorage.removeItem('test-webgl'));

  const stored = await page.evaluate(() =>
    JSON.stringify([{ ...localStorage }, { ...sessionStorage }]),
  );
  assert(!/secret|synthetic-password|123456/i.test(stored));
  assert.deepEqual(errors, []);
  console.log(
    'SSH flows passed: add and connect, every question, changed key, reconnect, paste, close warnings, test connection.',
  );
} finally {
  await browser?.close();
  await server.close();
}
