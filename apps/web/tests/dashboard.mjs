// The dashboard: its rows on a phone, its host tools and its fit; then the
// server load with a mocked `/api/stats` and stream, and the size budgets.
// No server is ever contacted: the runtime's own stats route is intercepted.
import assert from 'node:assert/strict';
import {
  assertNoOverflow,
  denseHosts,
  launchApp,
  seedHosts,
  terminalTickets,
  testHost,
  until,
} from './harness.mjs';
const app = await launchApp();
const { page, api, screenshot } = app;
try {
  await seedHosts(api, [testHost, ...denseHosts]);
  await page.goto(app.url);
  await page.getByRole('tab', { name: 'Dashboard', exact: true }).waitFor();
  const tickets = terminalTickets(page);
  await page.setViewportSize({ width: 390, height: 844 });
  await page
    .getByRole('button', { name: 'Collapse sidebar', exact: true })
    .click();
  await screenshot('mobile-dashboard');
  await assertNoOverflow(page);
  const dashboard = page.getByRole('tabpanel', { name: 'Dashboard' });
  assert(
    await dashboard
      .locator('.host-row')
      .first()
      .evaluate((row) => {
        const name = row.querySelector('.host-name').getBoundingClientRect();
        const destination = row
          .querySelector('.host-address')
          .getBoundingClientRect();
        return (
          Math.abs(name.left - destination.left) < 1 &&
          name.bottom <= destination.top + 1
        );
      }),
    'The mobile destination belongs directly below the host name',
  );
  const previousTickets = tickets();
  for (const [action, tab] of [
    ['Browse files on Production Database', 'Files · Production Database'],
    ['View scripts on Production Database', 'Scripts · Production Database'],
  ]) {
    await dashboard.getByRole('button', { name: action, exact: true }).click();
    await page.getByRole('tabpanel', { name: tab, exact: true }).waitFor();
    const selected = page.getByRole('tab', { name: tab, exact: true });
    assert.equal(await selected.getAttribute('aria-selected'), 'true');
    assert(
      await selected.evaluate((node) => {
        const strip = node.closest('.tab-scroll').getBoundingClientRect();
        const rect = node.closest('.workspace-tab').getBoundingClientRect();
        return rect.x >= strip.x - 1 && rect.right <= strip.right + 1;
      }),
      'A new tab and its close control must be visible on a phone',
    );
    await page.getByRole('button', { name: 'All tabs', exact: true }).click();
    const picker = page.getByRole('group', { name: 'Open tabs' });
    await picker
      .getByRole('button', { name: 'Dashboard', exact: true })
      .click();
    await picker.waitFor({ state: 'hidden' });
  }
  assert.equal(
    tickets(),
    previousTickets,
    'Browsing host tools must not open a terminal',
  );
  // Off without terminal access: the reason is said, nothing is sent.
  let statsRequests = 0;
  page.on('request', (r) => {
    if (r.url().endsWith('/api/stats')) statsRequests++;
  });
  const blocked = dashboard.getByRole('button', {
    name: 'Show load on Production Database',
    exact: true,
  });
  assert.equal(await blocked.getAttribute('aria-disabled'), 'true');
  await blocked.click({ force: true });
  assert.equal(statsRequests, 0);
  for (const width of [390, 768, 1280]) {
    await page.setViewportSize({ width, height: 800 });
    // The layout follows the new width a moment later.
    const overflowing = () =>
      dashboard.evaluate((node) =>
        [node, ...node.querySelectorAll('.host-row, .host-toolbar')]
          .filter((element) => element.scrollWidth > element.clientWidth + 1)
          .map(
            (element) =>
              `${element.className} ${element.scrollWidth}>${element.clientWidth}`,
          ),
      );
    for (let tries = 0; tries < 20 && (await overflowing()).length; tries++)
      await page.waitForTimeout(100);
    assert.deepEqual(
      await overflowing(),
      [],
      `Dashboard controls fit at ${width}px`,
    );
  }
  assert.equal(await dashboard.locator('.metric').count(), 0);
  app.assertClean();
} finally {
  await app.close();
}
await serverLoad();
console.log(
  'Dashboard browser passed: phone rows, tools without a terminal, server cards, Show load, Monitor, processes, pausing and budgets.',
);

async function serverLoad() {
  const app = await launchApp({ terminal: true });
  const { page, api } = app;
  try {
    await seedHosts(api, [testHost, ...denseHosts]);
    const hosts = await (await api('/api/hosts')).json();
    const id = (name) => hosts.find((h) => h.name === name).id;
    const GiB = 1024 ** 3;
    const sample = (age = 0) => ({
      at: Math.floor(Date.now() / 1000) - age,
      cpu: 42.4,
      cores: 4,
      memory: { used: 2 * GiB, total: 8 * GiB },
      swap: null,
      disk: { used: null, total: 100 * GiB },
      load: [0.5, 0.4, 0.3],
      uptime: 90000,
      network: null,
      os: 'Debian\u202e GNU/Linux',
    });
    const item = (name, state, more = {}) => ({
      hostId: id(name),
      state,
      monitor: false,
      sample: null,
      history: { at: [], cpu: [], memory: [] },
      message: null,
      ...more,
    });
    const posted = [],
      sockets = new Map(),
      opened = [],
      closed = [];
    let ticket = 0;
    await page.route('**/api/stats', async (route) => {
      const body = route.request().postDataJSON();
      posted.push(body);
      if (body.action === 'watch' || body.action === 'processes') {
        const n = ++ticket;
        return route.fulfill({
          json: { id: `${body.action}-${n}`, ticket: `t${n}` },
        });
      }
      const refuse = (error) => route.fulfill({ status: 400, json: { error } });
      if (body.action === 'monitor')
        return body.on && body.target.id === id('Home Server')
          ? refuse('Monitor needs a saved password or key.')
          : route.fulfill({ json: { monitor: body.on } });
      if (body.target.id === id('Production API'))
        return refuse('The server refused the password.');
      if (body.target.id === id('Edited host'))
        return refuse('Stats need the built-in SSH engine.');
      return route.fulfill({ json: {} });
    });
    await page.routeWebSocket(/\/api\/stream\//, (socket) => {
      const name = new URL(socket.url()).pathname.split('/').at(-1);
      const kind = name.split('-')[0];
      socket.onClose(() => {
        closed.push(name);
        socket.close();
      });
      socket.onMessage(() => {
        sockets.set(kind, socket);
        opened.push(name);
        if (kind === 'processes')
          socket.send(
            JSON.stringify({
              type: 'processes',
              items: [
                {
                  at: 1,
                  cpu: [
                    { pid: 7, name: 'busy\u202eloop', share: 80 },
                    // `ps` on the server decides this list.
                    { pid: 7, name: 'twin', share: 3 },
                  ],
                  memory: [{ pid: 9, name: 'hoarder', share: 12 }],
                  ownOnly: true,
                  partial: false,
                },
              ],
            }),
          );
        else
          send([
            item('Production Database', 'live', {
              sample: sample(),
              history: { at: [1, 2, 3, 4], cpu: [10, 20, null, 42] },
            }),
            item('Home Server', 'signIn', { message: 'Sign in failed.' }),
            item('Staging Worker', 'live', { sample: sample(600) }),
            item('Production API', 'idle'),
            item('Edited host', 'engine'),
          ]);
      });
    });
    const send = (items) =>
      sockets.get('watch').send(JSON.stringify({ type: 'hosts', items }));
    // Hosts that are still loading are not "no hosts".
    let release;
    const held = new Promise((done) => (release = done));
    const hold = async (route) => {
      await held;
      await route.continue();
    };
    await page.route('**/api/hosts', hold);
    await page.goto(app.url);
    const loading = page.getByRole('tabpanel', { name: 'Dashboard' });
    await loading
      .getByRole('progressbar', { name: 'Loading hosts', exact: true })
      .waitFor();
    await loading.getByText('Still working…').waitFor();
    assert.equal(await page.getByText('No hosts yet').count(), 0);
    release();
    await page.unroute('**/api/hosts', hold);
    const dashboard = page.getByRole('tabpanel', { name: 'Dashboard' });
    const card = (name) =>
      dashboard.getByRole('article', { name, exact: true });
    const live = card('Production Database');
    await live.getByText('42% of 4 cores').waitFor();
    for (const text of [
      '2 GiB of 8 GiB',
      '— of 100 GiB',
      '0.50 0.40 0.30',
      '1 d 1 h',
      'Debian GNU/Linux',
    ])
      await live.getByText(text).waitFor();
    assert.doesNotMatch(await live.innerText(), /NaN|undefined|\u202e/);
    assert.equal(await live.locator('polyline').count(), 1);
    await card('Home Server')
      .getByRole('button', { name: 'Sign in to Home Server', exact: true })
      .waitFor();
    // Ten minutes old: never shown as live.
    await card('Staging Worker').getByText('Old figures').waitFor();
    // Idle and system-engine hosts have no card until the user asks.
    assert.equal(await dashboard.getByRole('article').count(), 3);

    const show = (name) =>
      dashboard.getByRole('button', {
        name: `Show load on ${name}`,
        exact: true,
      });
    await show('Production API').click();
    await card('Production API').waitFor();
    const connect = posted.find((r) => r.action === 'connect');
    assert.deepEqual(Object.keys(connect.target).sort(), [
      'address',
      'id',
      'port',
      'username',
    ]);
    assert.equal(connect.target.id, id('Production API'));
    // The item repeats the reply's error: it is said once.
    const api2 = card('Production API');
    await api2.getByRole('alert').waitFor();
    send([
      item('Production API', 'idle', {
        message: 'The server refused the password.',
      }),
    ]);
    await page.waitForTimeout(100);
    assert.equal(
      await api2.getByText('The server refused the password.').count(),
      1,
    );
    await show('Edited host').click();
    await card('Edited host')
      .getByText('Live load needs the built-in engine here.')
      .waitFor();
    assert.equal(await card('Edited host').getByRole('alert').count(), 0);
    for (const [state, text] of [
      ['waiting', 'Unreachable. rs-termix tries again later.'],
      ['connecting', 'Connecting…'],
      ['unavailable', 'Not available for this system'],
    ]) {
      send([item('Production API', state)]);
      await api2.getByText(text).waitFor();
    }

    // A refused Monitor is said in its question.
    await card('Home Server')
      .getByRole('switch', { name: 'Monitor Home Server', exact: true })
      .click();
    const refused = page.getByRole('dialog', { name: 'Monitor Home Server?' });
    await refused.getByRole('button', { name: 'Monitor', exact: true }).click();
    await refused.getByText('Monitor needs a saved password or key.').waitFor();
    await refused.getByRole('button', { name: 'Cancel' }).click();
    await refused.waitFor({ state: 'hidden' });

    // Monitor asks the first time only.
    const monitors = () =>
      posted.filter(
        (r) =>
          r.action === 'monitor' && r.target.id === id('Production Database'),
      );
    const toggle = live.getByRole('switch', {
      name: 'Monitor Production Database',
      exact: true,
    });
    const question = page.getByRole('dialog', {
      name: 'Monitor Production Database?',
    });
    await toggle.click();
    await question.getByText('never asks for a password').waitFor();
    await question.getByRole('button', { name: 'Cancel' }).click();
    await question.waitFor({ state: 'hidden' });
    assert.equal(monitors().length, 0);
    await toggle.click();
    await question
      .getByRole('button', { name: 'Monitor', exact: true })
      .click();
    await question.waitFor({ state: 'hidden' });
    assert.equal(monitors().at(-1).on, true);
    await until(
      async () => (await toggle.getAttribute('aria-checked')) === 'true',
      'the monitor switch',
    );
    await toggle.click();
    await until(() => monitors().length === 2, 'monitor off');
    await toggle.click();
    await until(() => monitors().length === 3, 'monitor on again');
    assert.equal(await question.count(), 0);

    const name = live.getByRole('button', {
      name: 'Processes on Production Database',
      exact: true,
    });
    await name.click();
    await live.getByText('busyloop').waitFor();
    await live.getByText("Only this account's processes").waitFor();
    await live.getByText('twin').waitFor();
    await name.click();
    await until(
      () => closed.some((n) => n.startsWith('processes')),
      'the process stream to close',
    );

    // Hidden page or another tab: the stream closes; back again, a new one.
    const watches = () => posted.filter((r) => r.action === 'watch').length;
    const closedWatches = () =>
      closed.filter((n) => n.startsWith('watch')).length;
    const hide = (hidden) =>
      page.evaluate((value) => {
        Object.defineProperty(document, 'hidden', {
          get: () => value,
          configurable: true,
        });
        document.dispatchEvent(new Event('visibilitychange'));
      }, hidden);
    assert.equal(watches(), 1);
    await hide(true);
    await until(() => closedWatches() === 1, 'the stream to close when hidden');
    await hide(false);
    // Its socket, not only its ticket: a ticket alone leaves nothing to close.
    await until(
      () => opened.filter((n) => n.startsWith('watch')).length === 2,
      'a new stream',
    );
    await page
      .locator('.rail')
      .getByRole('button', { name: 'Import', exact: true })
      .click();
    await until(
      () => closedWatches() === 2,
      'the stream to close behind a tab',
    );
    assert.equal(watches(), 2);
    const streams = () => opened.filter((n) => n.startsWith('watch')).length;
    await page.getByRole('tab', { name: 'Dashboard', exact: true }).click();
    await until(() => streams() === 3, 'the stream to come back');

    // A runtime clock ten minutes behind this one: a sample that was just
    // taken is live. The first one of a stream may really be old.
    const staging = card('Staging Worker');
    await staging.getByText('Old figures').waitFor();
    send([item('Staging Worker', 'live', { sample: sample(598) })]);
    await staging.getByText('Live', { exact: true }).waitFor();
    send([item('Production Database', 'live', { sample: sample(-1) })]);
    await staging.getByText('Old figures').waitFor();

    // After the stream's end nothing is shown as live.
    const dot = dashboard
      .locator('.host-row')
      .filter({ hasText: 'Production Database' })
      .getByRole('img', { name: 'Connected', exact: true });
    await dot.waitFor();
    sockets
      .get('watch')
      .send(
        JSON.stringify({ type: 'end', code: 'closed', message: 'Stopped.' }),
      );
    await live.getByText('Old figures').waitFor();
    assert.equal(await live.locator('.figures.dimmed').count(), 1);
    assert.equal(await dot.count(), 0);
    await dashboard.getByRole('button', { name: 'Retry' }).click();
    await until(() => streams() === 4, 'the retried stream');
    await live.getByText('Live', { exact: true }).waitFor();

    // Budgets with 10,000 hosts; limits are twice the targets.
    const many = Array.from({ length: 10000 }, (_, i) => ({
      id: `h${i}`,
      name: `host-${String(i).padStart(5, '0')}`,
      address: `h${i}.invalid`,
      username: 'deploy',
      port: 22,
      folder: '',
      tags: [],
      pinned: false,
    }));
    await page.route('**/api/hosts', (route) => route.fulfill({ json: many }));
    await page.reload();
    await page.getByRole('tab', { name: 'Dashboard', exact: true }).click();
    await dashboard
      .getByText('10,000 hosts', { exact: true })
      .waitFor({ timeout: 90000 });
    await until(() => streams() === 5, 'the stream');
    send(
      many.map((h) => ({ ...item('Production API', 'idle'), hostId: h.id })),
    );
    await dashboard.locator('.host-row').first().waitFor();
    const nodes = await page.evaluate(
      () => document.querySelectorAll('#panel-dashboard *').length,
    );
    assert(nodes <= 3000, `${nodes} DOM nodes on the dashboard`);
    const key = await page.evaluate(async () => {
      const input = document.querySelector(
        '[aria-label="Filter dashboard hosts"]',
      );
      const times = [];
      for (const value of ['h', 'ho', 'host-0', 'host-00', 'host-001', '']) {
        const start = performance.now();
        input.value = value;
        input.dispatchEvent(new Event('input', { bubbles: true }));
        await new Promise((done) =>
          requestAnimationFrame(() => setTimeout(done)),
        );
        times.push(performance.now() - start);
      }
      return times.sort((a, b) => a - b)[3];
    });
    await page
      .locator('.rail')
      .getByRole('button', { name: 'Import', exact: true })
      .click();
    const back = await page
      .getByRole('tab', { name: 'Dashboard', exact: true })
      .evaluate(async (tab) => {
        const start = performance.now();
        tab.click();
        await new Promise((done) =>
          requestAnimationFrame(() => setTimeout(done)),
        );
        return performance.now() - start;
      });
    console.log(
      `10,000 hosts: ${nodes} nodes, filter key ${key.toFixed(0)} ms, tab switch ${back.toFixed(0)} ms`,
    );
    assert(key <= 160, `Filter key took ${key} ms`);
    assert(back <= 100, `Tab switch took ${back} ms`);
    await dashboard
      .getByRole('textbox', { name: 'Filter dashboard hosts' })
      .or(dashboard.getByRole('searchbox', { name: 'Filter dashboard hosts' }))
      .fill('nothing-like-it');
    await dashboard.getByText('No items match nothing-like-it').waitFor();
    await dashboard
      .getByRole('button', { name: 'Clear filter', exact: true })
      .click();
    await dashboard.getByText('10,000 hosts', { exact: true }).waitFor();
    // A first load that failed says so, and nothing looks as if it loaded.
    await page.unroute('**/api/hosts');
    const broken = (route) =>
      route.fulfill({ status: 500, json: { error: 'Synthetic failure' } });
    await page.route('**/api/hosts', broken);
    await page.reload();
    await page.getByRole('tab', { name: 'Dashboard', exact: true }).click();
    const failed = dashboard.getByText('The hosts could not be loaded.');
    await failed
      .waitFor({ timeout: 5000 })
      .catch(() => assert.fail('A6: a failed first load looks like loading'));
    assert.equal(await dashboard.getByText('Still working…').count(), 0);
    assert.equal(await dashboard.getByLabel('Loading hosts').count(), 0);
    const view = (name) =>
      dashboard
        .getByRole('group', { name: 'Dashboard view' })
        .getByRole('button', { name, exact: true });
    const pinned = dashboard.getByText(/Pin hosts in the host editor/);
    await view('Homepage').click();
    await failed.waitFor();
    assert.equal(await pinned.count(), 0);
    await view('Dashboard').click();
    await page.unroute('**/api/hosts', broken);
    await dashboard.getByRole('button', { name: 'Retry' }).click();
    await dashboard.locator('.host-row').first().waitFor();
    assert.equal(await failed.count(), 0);
    // While the hosts are on their way nothing is said to be missing.
    await page.route('**/api/hosts', () => {});
    await page.reload();
    await page.getByRole('tab', { name: 'Dashboard', exact: true }).click();
    await view('Homepage').click();
    await dashboard.getByRole('heading', { name: 'Quick launch' }).waitFor();
    assert.equal(await pinned.count(), 0);
    app.assertClean();
  } finally {
    await app.close();
  }
}
