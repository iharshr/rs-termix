// Synthetic Docker responses only: no Docker daemon or SSH connection is used.
import { chromium } from 'playwright-core';
import { createServer } from 'vite';
import assert from 'node:assert/strict';
// The user and the program of a shell are also tried on a page that mounts the
// two components alone; the app's own shell is tried on the app.
const HARNESS = `
import { mount } from 'svelte';
import Docker from '/src/Docker.svelte';
import Terminal from '/src/Terminal.svelte';
import { createApi } from '/src/transport.ts';
import '/src/lib/tokens.css';
import '/src/style.css';
const api = createApi(() => '');
const box = () => {
  const element = document.createElement('div');
  element.style.height = '600px';
  document.body.append(element);
  return element;
};
window.shells = [];
mount(Docker, {
  target: box(),
  props: {
    api,
    hosts: [],
    visible: true,
    onprepare() {},
    onshell: (ticket, title, again) =>
      window.shells.push({ ticket, title, again }),
  },
});
window.openShell = () => {
  const { ticket, title, again } = window.shells.at(-1);
  mount(Terminal, {
    target: box(),
    props: {
      host: { id: 'c', name: title, address: '', port: 22, username: '' },
      token: '',
      onfiles() {},
      container: { ticket, title, again },
    },
  });
};
`;
const server = await createServer({
  server: { host: '127.0.0.1', port: 0 },
  plugins: [
    {
      name: 'docker-shell-harness',
      resolveId: (id) => (id === 'virtual:shell' ? id : undefined),
      load: (id) => (id === 'virtual:shell' ? HARNESS : undefined),
    },
  ],
});
await server.listen();
const browser = await chromium.launch({
  executablePath: process.env.CHROME_PATH || '/usr/bin/google-chrome',
  headless: true,
  args: ['--no-sandbox', '--disable-dev-shm-usage'],
});
const shot = async (page, name) => {
  if (!process.env.RS_TERMIX_SCREENSHOTS) return;
  const { mkdir } = await import('node:fs/promises');
  await mkdir(process.env.RS_TERMIX_SCREENSHOTS, { recursive: true });
  await page.screenshot({
    path: `${process.env.RS_TERMIX_SCREENSHOTS}/${name}.png`,
    fullPage: true,
  });
};
try {
  const page = await browser.newPage();
  await page.clock.install();
  const errors = [],
    calls = [];
  page.on('pageerror', (e) => errors.push(e.message));
  const host = {
    id: 'fixture',
    name: 'Fixture host',
    address: 'docker.invalid',
    username: 'tester',
    port: 22,
    folder: '',
    tags: [],
    pinned: false,
  };
  const id = (c) => c.repeat(64);
  const container = (c, name, state, more = {}) => ({
    id: id(c),
    name,
    image: 'demo:stable',
    state,
    status: state === 'running' ? 'Up 3 hours' : 'Exited (0)',
    ports: [],
    created: 1766600000,
    ...more,
  });
  const containers = [
    // A name that would turn the text around.
    container('a', 'web\u202e', 'running', {
      project: 'shop',
      health: 'healthy',
    }),
    container('b', 'worker', 'exited', { project: 'shop' }),
    container('c', 'single', 'exited'),
  ];
  const image = `sha256:${id('1')}`;
  const groups = [
    {
      kind: 'stopped-containers',
      selected: true,
      confirm: false,
      items: [{ name: 'worker' }, { name: 'single' }],
      count: 2,
      size: 2_000_000,
    },
    {
      kind: 'unused-volumes',
      selected: false,
      confirm: true,
      items: [{ name: 'old-data' }],
      count: 1,
    },
  ];
  const stack = (name, more) => ({
    project: name,
    files: [`/srv/${name}/compose.yaml`],
    running: 0,
    total: 0,
    services: [],
    saved: true,
    up: true,
    ...more,
  });
  const stacks = [
    stack('fixture', {
      running: 1,
      total: 2,
      saved: false,
      services: [
        {
          name: 'web',
          image: 'fixture:latest',
          containers: [id('a')],
          running: 1,
          file: '/srv/fixture/compose.yaml',
        },
        {
          name: 'many',
          image: 'demo:stable',
          containers: [id('b')],
          running: 0,
          reason: 'replicated',
        },
      ],
    }),
    // A path that would turn the text around.
    stack('idle', { files: ['/srv/idle\u202e/compose.yaml'] }),
  ];
  let job = null,
    broken = false,
    // One-shot faults and answers.
    lostJobs = false,
    failDown = false,
    failKeep = false,
    failMask = false,
    newStream = false,
    // Terminal access, and a project whose review names no volume.
    terminal = false,
    noVolumes = false,
    tickets = 0,
    reviewed = [];
  const review = (lines, warnings = []) => ({
    ticket: `review-${++tickets}`,
    detail: lines.join('\n'),
    review: { digest: `${tickets}`, lines, warnings },
  });
  // Streams and shells: what was asked, and what happened to each socket.
  const posted = [],
    events = [],
    sockets = new Map(),
    shellTickets = [];
  const stat = (c, cpu) => ({
    id: id(c),
    cpu,
    memory: [12 * 1024 * 1024, 1024 * 1024 * 1024],
    network: [2048, 1024],
    block: [0, 0],
    pids: 3,
  });
  const at = (n) => `2026-12-26T10:00:${String(n).padStart(2, '0')}Z`;
  const serve = async (target) => {
    await target.routeWebSocket(/\/api\/stream\//, (socket) => {
      const name = new URL(socket.url()).pathname.split('/').at(-1);
      let request;
      socket.onClose(() => {
        events.push(`closing ${name}`);
        // A slow close: the next view must wait for it.
        setTimeout(() => {
          events.push(`closed ${name}`);
          socket.close();
        }, 100);
      });
      socket.onMessage((ticket) => {
        assert.equal(ticket, `ticket-${name}`);
        request = posted[Number(name.split('-')[1])];
        sockets.set(request.kind, socket);
        if (request.kind === 'stats')
          socket.send(
            JSON.stringify({
              type: 'stats',
              items: [stat('a', 1.5), stat('a', 3.25)],
            }),
          );
        else if (newStream) {
          // The old stream is gone: a new one, in two frames.
          newStream = false;
          for (const [first, text] of [
            [0, 'again one'],
            [1, 'again two'],
          ])
            socket.send(
              JSON.stringify({
                type: 'log',
                first,
                skipped: 0,
                lines: [['o', at(3 + first), text, '']],
              }),
            );
        } else
          socket.send(
            JSON.stringify({
              type: 'log',
              first: 0,
              skipped: 0,
              lines: [
                ['o', at(1), 'ready to serve', ''],
                ['e', at(2), 'Disk\u202e almost full', ''],
              ],
            }),
          );
      });
    });
    await target.route('**/api/**', handle);
  };
  const handle = async (route) => {
    const path = new URL(route.request().url()).pathname;
    let body = {};
    // No server load on the dashboard of a page with terminal access.
    if (path === '/api/stats')
      return route.fulfill({ status: 404, json: { error: 'No load here' } });
    if (path === '/api/docker/streams') {
      const input = route.request().postDataJSON();
      const name = `s-${posted.length}`;
      posted.push(input);
      events.push(`post ${input.kind}`);
      return route.fulfill({
        json: { id: name, ticket: `ticket-${name}` },
      });
    }
    if (path === '/api/docker/download')
      return route.fulfill({
        json: { url: '/api/files/download/synthetic' },
      });
    if (path === '/api/docker/exec') {
      shellTickets.push(route.request().postDataJSON());
      const n = shellTickets.length;
      return route.fulfill({
        json: {
          id: `container-${n}`,
          ticket: `shell-${n}`,
          label: 'web\u202e · This device',
        },
      });
    }
    if (path === '/api/layouts') body = { layouts: {} };
    else if (path === '/api/hosts') body = [host];
    else if (path === '/api/runtime')
      body = {
        terminalEnabled: terminal,
        dockerEnabled: true,
        aiConfigured: true,
        version: 'test',
        uptimeSeconds: 0,
      };
    else if (path === '/api/docker') {
      const input = route.request().postDataJSON();
      calls.push(input);
      const op = input.op;
      const action = op.action;
      body = { rows: [], detail: '', ticket: null, job: null, running: false };
      if (broken && action === 'containers')
        return route.fulfill({
          status: 400,
          json: {
            error: 'Docker is not running.',
            code: 'daemon-down',
            engines: [
              {
                choice: { kind: 'socket', path: '/run/user/1/docker.sock' },
                label: 'rootless Docker',
              },
            ],
          },
        });
      if (action === 'jobs' && lostJobs) {
        lostJobs = false;
        return route.abort();
      }
      if (
        (failMask && action === 'inspect' && !op.reveal) ||
        (failDown && action === 'stack' && op.verb === 'down') ||
        // Only the review that keeps the volumes, after one that does not.
        (failKeep &&
          action === 'stack' &&
          op.verb === 'down' &&
          !op.volumes &&
          !input.ticket)
      ) {
        if (failKeep && !op.volumes) failKeep = false;
        failMask = failDown = false;
        return route.fulfill({
          status: 400,
          json: { error: 'Synthetic lost answer', code: 'docker' },
        });
      }
      if (action === 'containers') body.containers = containers;
      else if (action === 'inspect')
        body.inspect = {
          summary: {
            image: 'demo:stable',
            command: ['serve'],
            created: '2026-12-26T10:00:00Z',
            state: 'running',
            exitCode: null,
            health: 'healthy',
            restart: 'always',
            ports: [],
            mounts: [],
            networks: [],
            labels: {},
            limits: { memory: null, cpus: null },
            environment: ['API_KEY'],
          },
          raw: `{"Env": ["API_KEY=${op.reveal ? 'synthetic-value' : '***'}"]}`,
        };
      else if (action === 'engines') {
        body.engine = {
          label: 'Docker',
          flavor: 'docker',
          endpoint: 'unix:///var/run/docker.sock',
          version: '29.1.0',
        };
        body.engines = [
          { choice: { kind: 'context', name: 'colima' }, label: 'Colima' },
        ];
      } else if (action === 'use') broken = false;
      else if (action === 'jobs') body.jobs = job ? [job] : [];
      else if (action === 'cancel')
        job = {
          ...job,
          running: false,
          detail: 'Cancelled.',
          partial: 'half',
        };
      else if (action === 'images')
        body.images = [
          {
            id: image,
            tags: ['fixture:latest'],
            dangling: false,
            recovery: false,
            created: 1766600000,
            size: 12 * 1024 * 1024,
          },
        ];
      else if (action === 'volumes')
        body.volumes = [{ name: 'fixture-data', driver: 'local' }];
      else if (action === 'networks') {
        body.networks = [
          ['d', 'bridge', true],
          ['e', 'shop_default', false],
        ].map(([c, name, builtin]) => ({
          id: id(c),
          name,
          driver: 'bridge',
          internal: false,
          subnets: ['10.0.0.0/24'],
          containers: [],
          builtin,
        }));
        body.drivers = ['bridge', 'macvlan'];
      } else if (action === 'compose') {
        body.stacks = stacks;
        body.rows = [
          {
            kind: 'service',
            id: id('a'),
            name: 'fixture / web',
            image: 'fixture:latest',
            status: 'healthy',
            file: '/srv/fixture/compose.yaml',
            recovery: true,
          },
        ];
      } else if (action === 'backups')
        body.backups = [
          [
            false,
            'image',
            'fixture.tar',
            `sha256:${id('1')}`,
            'fixture:latest',
          ],
          [false, 'volume', 'volume-fixture.tar', 'fixture-data'],
          [true, 'volume', 'volume-remote.tar', 'server-data'],
        ].map(([remote, kind, file, subject, tag]) => ({
          remote,
          kind,
          file,
          subject,
          tag,
          size: 3 * 1024 * 1024,
          created: 1766600000,
        }));
      else if (action === 'stackopen') body.project = 'idle';
      else if (action === 'stackforget') body.detail = `Forgot ${op.project}.`;
      else if (action === 'stack' && !input.ticket) {
        if (['up', 'down'].includes(op.verb)) {
          reviewed.push(op);
          Object.assign(
            body,
            review(
              op.verb === 'up'
                ? [
                    'Bring up project idle.',
                    'File /srv/idle/compose.yaml · SHA-256 abc',
                  ]
                : [
                    'Take down project fixture.',
                    'Remove container web',
                    'Remove container many',
                    'Remove network fixture_default',
                    ...(op.volumes
                      ? noVolumes
                        ? []
                        : ['Delete volume db-data']
                      : ['Volumes are kept.']),
                  ],
            ),
          );
        } else body.detail = `Project ${op.project}: ${op.verb} finished.`;
      } else if (action === 'diagnose')
        body.detail = 'Explain the health summary for this fixture failure.';
      else if (action === 'logs') body.detail = 'Synthetic container logs';
      else if (action === 'reclaimable') body.groups = groups;
      else if (action === 'restart')
        return route.fulfill({
          status: 400,
          json: { error: 'Synthetic restart failure', code: 'docker' },
        });
      else if (action === 'pull') {
        job = {
          id: 'job-1',
          label: 'Pull alpine:latest',
          running: true,
          stalled: false,
          detail: '',
          progress: { phase: 'Downloading' },
        };
        body.job = job.id;
        body.running = true;
      } else if (['stop', 'start'].includes(action))
        // The engine's own words.
        body.detail = `Docker ${action} finished. Refresh to see the current status.`;
      else if (['bulk', 'networkcreate'].includes(action))
        body.detail = `Done: ${action}`;
      else if (input.ticket) body.detail = `Removed by ${input.ticket}`;
      else {
        reviewed.push(op);
        if (action === 'kill') Object.assign(body, review(['Kill web']));
        else if (action === 'remove' && op.kind === 'container')
          Object.assign(
            body,
            review(
              op.ids.map((_, i) => `Remove container item-${i}`),
              op.force ? ['web is running and will be stopped first.'] : [],
            ),
          );
        else if (action === 'prune')
          Object.assign(
            body,
            review([
              'Docker · this machine · Docker',
              'Remove 2 containers, 1 volumes. Frees about 2 MB.',
              'Container worker',
              'Container single',
              ...(op.groups.includes('unused-volumes')
                ? ['Volume old-data']
                : []),
              '1 volumes with their data are permanently deleted.',
            ]),
          );
        else
          Object.assign(
            body,
            review([
              `Review ${action} on ${input.host ? 'SSH server' : 'runtime machine'}`,
            ]),
          );
      }
    } else if (path === '/api/ai')
      throw new Error('AI must not be sent automatically');
    await route.fulfill({ json: body });
  };
  // A container shell in the app itself, with its own shell of the workspace.
  async function appShells() {
    const app = await browser.newPage();
    app.on('pageerror', (e) => errors.push(e.message));
    await serve(app);
    const saved = [],
      used = [];
    let live;
    await app.route('**/api/layouts', (route) => {
      if (route.request().method() === 'POST')
        saved.push(route.request().postDataJSON());
      return route.fulfill({ json: { layouts: {} } });
    });
    await app.routeWebSocket(/\/api\/terminal\//, (socket) => {
      socket.onMessage((message) => {
        if (typeof message !== 'string' || !message.startsWith('shell-'))
          return;
        used.push(
          `${new URL(socket.url()).pathname.split('/').at(-1)} ${message}`,
        );
        live = socket;
        socket.send(JSON.stringify({ type: 'state', state: 'open' }));
      });
    });
    shellTickets.length = 0;
    await app.goto(server.resolvedUrls.local[0]);
    await app.getByRole('button', { name: 'Docker', exact: true }).click();
    const docker = app.getByRole('tabpanel', { name: 'Docker', exact: true });
    const running = docker.locator('article').first();
    await running.getByText('web', { exact: true }).waitFor();
    await button('Terminal', running)
      .click({ timeout: 5000 })
      .catch(() =>
        assert.fail('A1: the running container has no Terminal button'),
      );
    const title = 'web · This device';
    const tab = app.getByRole('tab', { name: title });
    await tab.waitFor();
    assert.equal(await tab.getAttribute('aria-selected'), 'true');
    await until(() => used.length === 1, 'the ticket');
    assert.deepEqual(used, ['container-1 shell-1']);
    const pane = app.getByRole('tabpanel', { name: title });
    await pane.getByRole('status').getByText('Terminal open').waitFor();
    // Not an SSH connection.
    assert.equal(
      await app
        .locator('.status-bar')
        .getByText(/connected/)
        .count(),
      0,
    );
    await tab.click({ button: 'right' });
    await app.getByRole('menuitem', { name: 'Close', exact: true }).waitFor();
    for (const name of ['Duplicate', 'Reconnect', 'Edit host'])
      assert.equal(await app.getByRole('menuitem', { name }).count(), 0, name);
    await app.keyboard.press('Escape');
    await app
      .locator('.rail')
      .getByRole('button', { name: 'Connections', exact: true })
      .click();
    const listed = app.getByRole('button', { name: `Switch to ${title}` });
    await listed.getByText('Container shell').waitFor();
    assert.equal(await listed.getByText('@').count(), 0);
    await app
      .locator(`.workspace-tab .close-tab[title="Close ${title}"]`)
      .click();
    const closing = app.getByRole('dialog', { name: 'Close this session?' });
    await closing.getByText(/container shell/).waitFor();
    assert.equal(await closing.getByText('@').count(), 0);
    await button('Keep open', closing).click();
    // A saved layout holds no such tab.
    await app.getByRole('button', { name: 'All tabs', exact: true }).click();
    await app.getByLabel('Layout name').fill('with a shell');
    await app.getByRole('button', { name: 'Save layout' }).click();
    await until(
      () => saved.some((s) => s.action === 'save'),
      'the saved layout',
    );
    assert.deepEqual(saved.find((s) => s.action === 'save').layout.tabs, [
      'dashboard',
      'docker',
    ]);
    await app.keyboard.press('Escape');
    live.close();
    const again = pane.getByRole('button', {
      name: 'Open a new shell',
      exact: true,
    });
    await again.waitFor();
    await app.waitForTimeout(1500);
    assert.equal(shellTickets.length, 1, 'a shell is not opened by itself');
    assert.equal(used.length, 1);
    // The Docker page lists it and switches to it.
    await app.getByRole('tab', { name: 'Docker', exact: true }).click();
    await running.getByText('web', { exact: true }).click();
    const side = docker.getByRole('complementary', { name: 'Container web' });
    await side.getByRole('tab', { name: 'Terminal', exact: true }).click();
    await side
      .getByRole('list', { name: 'Open shells' })
      .getByRole('button', { name: title })
      .click();
    assert.equal(await tab.getAttribute('aria-selected'), 'true');
    await again.click();
    await until(() => used.length === 2, 'the new shell');
    assert.equal(used[1], 'container-2 shell-2');
    await app.close();
  }
  // The card without an engine offers a terminal on the server.
  async function noEngineTerminal() {
    const app = await browser.newPage();
    app.on('pageerror', (e) => errors.push(e.message));
    await serve(app);
    const tickets_ = [];
    app.on('request', (request) => {
      if (request.url().endsWith('/api/terminal-ticket'))
        tickets_.push(request.postDataJSON());
    });
    await app.routeWebSocket(/\/api\/terminal\//, () => {});
    terminal = broken = true;
    await app.goto(server.resolvedUrls.local[0]);
    await app.getByRole('button', { name: 'Docker', exact: true }).click();
    const docker = app.getByRole('tabpanel', { name: 'Docker', exact: true });
    await docker.getByText('Docker is not running', { exact: true }).waitFor();
    // Not on this device: its terminals are the user's own.
    assert.equal(await button('Open terminal', docker).count(), 0);
    await docker
      .getByLabel('Docker runtime', { exact: true })
      .selectOption('fixture');
    await docker.getByText('Docker is not running', { exact: true }).waitFor();
    await button('Open terminal', docker)
      .click({ timeout: 5000 })
      .catch(() => assert.fail('A5: no terminal on the no-engine card'));
    await app.getByRole('tab', { name: 'Fixture host' }).waitFor();
    await until(() => tickets_.length === 1, 'the terminal ticket');
    assert.equal(tickets_[0].hostId, 'fixture');
    terminal = broken = false;
    await app.close();
  }
  await serve(page);
  await page.goto(server.resolvedUrls.local[0]);
  await page.waitForTimeout(300);
  assert.equal(calls.length, 0, 'Docker remains inactive at startup');
  await page.getByRole('button', { name: 'Docker', exact: true }).click();
  const view = page.getByRole('tabpanel', { name: 'Docker', exact: true });
  const dialog = (name) => page.getByRole('dialog', { name, exact: true });
  const button = (name, scope = view) =>
    scope.getByRole('button', { name, exact: true });
  const sent = (action) => calls.filter((c) => c.op.action === action);
  const last = (action) => sent(action).at(-1);
  const until = async (check, what) => {
    for (let i = 0; i < 200; i++) {
      if (await check()) return;
      await new Promise((done) => setTimeout(done, 25));
    }
    throw new Error(`Timed out waiting for ${what}`);
  };
  const menu = async (name, entry) => {
    await button(`Actions for ${name}`).click();
    await page.getByRole('menuitem', { name: entry, exact: true }).click();
  };
  const section = (name) =>
    view.getByRole('tab', { name: new RegExp(`^${name}`) }).click();

  // The name without its bidi mark, the project heading and the engine.
  await view.getByText('web', { exact: true }).waitFor();
  await view.getByRole('heading', { name: 'shop', exact: true }).waitFor();
  await view
    .getByRole('heading', { name: 'Other containers', exact: true })
    .waitFor();
  await button('Docker 29.1.0').waitFor();
  const others = ['compose', 'images', 'volumes', 'networks', 'backups'];
  assert.ok(!others.some((a) => sent(a).length), 'other sections on demand');
  // Listed again while it is on screen.
  const listed = () => sent('containers').length;
  let before = listed();
  await page.clock.fastForward(10_500);
  await until(() => listed() === before + 1, 'the refresh');

  // A one-click action that fails lists again and keeps its reason.
  before = listed();
  await menu('web', 'Restart');
  await view.getByText('Synthetic restart failure').waitFor();
  await until(() => listed() === before + 1, 'the list after the failure');
  await page.clock.fastForward(10_500);
  await view.getByText('Synthetic restart failure').waitFor();
  before = listed();
  await button('Stop').click();
  assert.deepEqual(last('stop').op, { action: 'stop', id: id('a') });
  assert.equal(last('stop').ticket, undefined);
  await until(() => listed() === before + 1, 'the list after the stop');
  assert.equal(await view.getByText(/Refresh to see/).count(), 0);

  // Filter and "Running only".
  const filter = view.getByLabel('Filter containers', { exact: true });
  await filter.fill('nothing');
  await view.getByText('No items match nothing', { exact: true }).waitFor();
  await button('Clear filter').click();
  await view.getByLabel('Running only', { exact: true }).check();
  await view.getByText('2 stopped containers are hidden').waitFor();
  assert.equal(await view.getByText('worker', { exact: true }).count(), 0);
  await filter.fill('single');
  await button('Show all').click();
  await view.getByText('single', { exact: true }).waitFor();
  await filter.fill('');

  // The side panel. Logs: neutralised, searched, filtered and paused.
  const detail = view.getByRole('complementary', { name: 'Container web' });
  const output = detail.getByRole('log', { name: 'Log output' });
  const logs = () => posted.filter((p) => p.kind === 'logs');
  const sparkline = view.locator('article').first();
  await sparkline.getByText('3.3% · 12 MiB').waitFor();
  await button('Logs', view.locator('article').first()).click();
  await output.getByText('Disk almost full', { exact: true }).waitFor();
  assert.deepEqual(logs()[0], {
    host: null,
    kind: 'logs',
    containers: [id('a')],
    tail: 500,
    follow: true,
  });
  await detail.getByLabel('Search logs').fill('DISK');
  await detail.getByText('1 matching lines').waitFor();
  assert.equal(await output.getByText('ready to serve').count(), 0);
  await detail.getByLabel('Match case').check();
  await detail.getByText('0 matching lines').waitFor();
  await detail.getByLabel('Match case').uncheck();
  await detail.getByLabel('Search logs').fill('');
  await detail.getByLabel('Stream', { exact: true }).selectOption('o');
  assert.equal(await output.getByText('Disk almost full').count(), 0);
  await detail.getByLabel('Stream', { exact: true }).selectOption('all');
  await detail.getByLabel('Timestamps').check();
  await output.getByText(`${at(1)} ready to serve`).waitFor();
  await detail.getByLabel('Timestamps').uncheck();
  // A flood: bounded lines in the list and in the page, the skipped count shown.
  await button('Pause', detail).click();
  sockets.get('logs').send(
    JSON.stringify({
      type: 'log',
      first: 4212,
      skipped: 4210,
      lines: Array.from({ length: 12_000 }, (_, i) => [
        'o',
        at(3),
        `flood ${i}`,
        '',
      ]),
    }),
  );
  await detail.getByText('Paused · 12,000 new lines').waitFor();
  await detail.getByText('4,210 lines skipped').waitFor();
  await detail.getByText('Only the last 10,000 lines are kept.').waitFor();
  assert.equal(await output.getByText('flood 11999').count(), 0);
  await button('Pause', detail).click();
  await output.getByText('flood 11999', { exact: true }).waitFor();
  assert.ok((await output.locator('.line').count()) < 200);
  const [save] = await Promise.all([
    page.waitForEvent('download'),
    button('Save…', detail).click(),
  ]);
  assert.equal(save.suggestedFilename(), 'web.log');
  // Another tail: the old socket is gone before the runtime is asked again.
  // A paused view starts over with it.
  await button('Pause', detail).click();
  events.length = 0;
  await detail.getByLabel('Tail size').selectOption('1000');
  await until(() => logs().length === 2, 'the new tail');
  assert.equal(logs()[1].tail, 1000);
  assert.ok(
    events.findIndex((e) => e.startsWith('closed ')) <
      events.indexOf('post logs'),
    `closed before asked: ${events}`,
  );
  await output.getByText('ready to serve').waitFor();
  assert.equal(
    await button('Pause', detail).getAttribute('aria-pressed'),
    'false',
  );
  assert.equal(await detail.getByText(/Paused/).count(), 0);
  // A lost SSH connection: asked again from the last time, without the repeat.
  sockets
    .get('logs')
    .send(JSON.stringify({ type: 'end', code: 'closed', message: 'Lost.' }));
  await page.clock.fastForward(1100);
  await until(() => logs().length === 3, 'the reconnect');
  assert.equal(logs()[2].since, at(2));
  await until(
    async () => (await output.getByText('ready to serve').count()) === 2,
    'the lines after the reconnect',
  );
  assert.equal(await output.getByText('Disk almost full').count(), 1);
  // A lost socket that finds a new stream: cleared once, not at every frame.
  newStream = true;
  sockets.get('logs').close();
  await page.waitForTimeout(200);
  await page.clock.fastForward(1100);
  await output.getByText('again two', { exact: true }).waitFor();
  assert.equal(logs()[3].from, 2);
  await output.getByText('again one', { exact: true }).waitFor();
  assert.equal(await output.getByText('ready to serve').count(), 0);

  // Inspect masks values until asked.
  const tab = (name) => detail.getByRole('tab', { name, exact: true }).click();
  await tab('Inspect');
  await detail.getByText('API_KEY', { exact: true }).waitFor();
  assert.equal(last('inspect').op.reveal, false);
  await button('Show values', detail).click();
  await button('Hide values', detail).waitFor();
  assert.equal(last('inspect').op.reveal, true);
  await detail.getByText('Raw JSON').click();
  await detail.getByText('synthetic-value').waitFor();
  // Hidden at once, also when the masked answer does not come.
  failMask = true;
  await button('Hide values', detail).click();
  await detail.getByText('Synthetic lost answer').waitFor();
  assert.equal(await detail.getByText('synthetic-value').count(), 0);
  await button('Retry', detail).click();
  await detail.getByText('API_KEY', { exact: true }).waitFor();
  await tab('Stats');
  await detail.getByRole('figure', { name: 'CPU' }).getByText('3.3%').waitFor();
  assert.equal(await detail.getByRole('figure').count(), 4);
  assert.equal(
    await detail.getByRole('tab', { name: 'Terminal' }).count(),
    1,
    'a running container offers a shell',
  );
  // A hidden page closes its streams.
  events.length = 0;
  await page.getByRole('tab', { name: 'Dashboard', exact: true }).click();
  await until(
    () => events.some((e) => e.startsWith('closed ')),
    'the closed statistics',
  );
  const hidden = sockets.get('stats');
  await page.getByRole('tab', { name: 'Docker', exact: true }).click();
  await button('Close details', detail).click();
  // A stream that ended leaves no figures that look live.
  await until(() => sockets.get('stats') !== hidden, 'the new statistics');
  await sparkline.getByText('3.3% · 12 MiB').waitFor();
  sockets
    .get('stats')
    .send(JSON.stringify({ type: 'end', code: 'docker', message: 'Gone.' }));
  await sparkline.getByText('3.3% · 12 MiB').waitFor({ state: 'hidden' });
  await button('Refresh').click();
  await sparkline.getByText('3.3% · 12 MiB').waitFor();

  // Kill: the words, focus on Cancel, and Enter does not confirm.
  await menu('web', 'Kill…');
  const kill = dialog('Kill web?');
  await kill
    .getByText(
      'The container stops at once without shutting down cleanly. Unsaved data can be lost.',
    )
    .waitFor();
  assert.equal(
    await button('Cancel', kill).evaluate((e) => e === document.activeElement),
    true,
  );
  await page.keyboard.press('Enter');
  await kill.waitFor({ state: 'hidden' });
  assert.equal(sent('kill').length, 1, 'Enter does not confirm');
  await menu('web', 'Kill…');
  await button('Kill container', kill).click();
  await kill.waitFor({ state: 'hidden' });
  assert.ok(last('kill').ticket);

  // Remove a running container, and with it its anonymous volumes.
  await menu('web', 'Remove…');
  const gone = dialog('Remove web?');
  await gone
    .getByText(
      'Files written inside the container are deleted. Named volumes and the image are kept. It is running and will be stopped first.',
    )
    .waitFor();
  await gone.getByLabel('Also delete its anonymous volumes').check();
  await button('Remove container', gone).click();
  await gone.waitFor({ state: 'hidden' });
  assert.deepEqual(last('remove').op, {
    action: 'remove',
    kind: 'container',
    ids: [id('a')],
    force: true,
    volumes: true,
  });
  // The ticket of the review with that choice, not of the first one.
  assert.equal(last('remove').ticket, `review-${tickets}`);
  assert.equal(reviewed.at(-1).volumes, true);

  // Bulk.
  await view.getByLabel('Select worker', { exact: true }).check();
  await view.getByLabel('Select single', { exact: true }).check();
  await button(
    'Start',
    view.getByRole('group', { name: 'Selected containers' }),
  ).click();
  assert.deepEqual(last('bulk').op, {
    action: 'bulk',
    verb: 'start',
    ids: [id('b'), id('c')],
  });
  await button(
    'Remove…',
    view.getByRole('group', { name: 'Selected containers' }),
  ).click();
  await button('Cancel', dialog('Remove 2 containers?')).click();

  // Images: pull is one click and becomes a job that can be cancelled.
  await section('Images');
  await view
    .getByLabel('Image reference', { exact: true })
    .fill('alpine:latest');
  await button('Pull image').click();
  assert.equal(last('pull').ticket, undefined);
  const running = view.getByRole('group', { name: 'Running operation' });
  await running.getByText('Pull alpine:latest… Downloading').waitFor();
  // The list is still read while the job runs, and one lost poll keeps it.
  before = sent('images').length;
  lostJobs = true;
  await page.clock.fastForward(10_500);
  await until(() => !lostJobs, 'the lost poll');
  await until(() => sent('images').length > before, 'the refresh with a job');
  await page.waitForTimeout(200);
  assert.equal(await running.count(), 1);
  await button('Cancel operation', running).click();
  await view.getByText('Cancelled.', { exact: true }).waitFor();
  assert.equal(await running.count(), 0);
  assert.equal(last('cancel').op.job, 'job-1');
  // A job that left half a volume behind offers to remove it.
  await button('Remove partial volume…').click();
  assert.deepEqual(last('partial').op, { action: 'partial', volume: 'half' });
  await button('Cancel', dialog('Remove the partial volume half?')).click();
  // Removed: the failed job still names it, but it is not offered again.
  await button('Remove partial volume…').click();
  await button(
    'Remove volume',
    dialog('Remove the partial volume half?'),
  ).click();
  await dialog('Remove the partial volume half?').waitFor({ state: 'hidden' });
  before = sent('jobs').length;
  await button('Refresh').click();
  await until(() => sent('jobs').length > before, 'the jobs again');
  await page.waitForTimeout(200);
  assert.equal(await button('Remove partial volume…').count(), 0);
  job = null;

  await view
    .getByLabel('Docker runtime', { exact: true })
    .selectOption('fixture');
  await view.getByLabel('Selected SSH server', { exact: true }).check();
  const here = view.getByLabel('The computer running rs-termix', {
    exact: true,
  });
  await here.uncheck();
  await view.getByLabel('Selected SSH server', { exact: true }).uncheck();
  assert.equal(
    await button('Back up image').getAttribute('aria-disabled'),
    'true',
  );
  await here.check();
  await view.getByLabel('Selected SSH server', { exact: true }).check();
  await button('Back up image').click();
  assert.deepEqual(last('backup').op, {
    action: 'backup',
    id: image,
    local: true,
    remote: true,
  });
  assert.deepEqual(last('backup').host, {
    id: host.id,
    address: host.address,
    port: host.port,
    username: host.username,
  });
  await button('Cancel', dialog('Back up image?')).click();
  await button('Back up & pull').click();
  assert.deepEqual(last('update').op, {
    action: 'update',
    id: image,
    image: 'fixture:latest',
    local: true,
    remote: true,
  });
  await button('Cancel', dialog('Back up and pull?')).click();
  await button('Remove…').click();
  await button('Remove image', dialog('Remove fixture:latest?')).click();
  await dialog('Remove fixture:latest?').waitFor({ state: 'hidden' });
  assert.deepEqual(last('remove').op, {
    action: 'remove',
    kind: 'image',
    ids: [image],
  });

  // A volume needs its name typed.
  await section('Volumes');
  await button('Back up volume').click();
  assert.deepEqual(last('volumebackup').op, {
    action: 'volumebackup',
    name: 'fixture-data',
    local: true,
    remote: true,
    live: false,
  });
  await button('Cancel', dialog('Back up volume?')).click();
  const hot = view.getByLabel('Allow live volume backup', { exact: true });
  await hot.check();
  await button('Back up volume').click();
  assert.equal(last('volumebackup').op.live, true);
  await button('Cancel', dialog('Back up volume?')).click();
  await hot.uncheck();
  await button('Remove…').click();
  const drop = dialog('Delete volume fixture-data?');
  const removed = sent('remove').length;
  await button('Delete volume', drop).click({ force: true });
  assert.equal(sent('remove').length, removed);
  await drop.getByRole('textbox').fill('fixture-data');
  await button('Delete volume', drop).click();
  await drop.waitFor({ state: 'hidden' });
  assert.equal(last('remove').op.typed, 'fixture-data');

  await section('Networks');
  await view.getByText('shop_default', { exact: true }).waitFor();
  const builtin = view
    .locator('article')
    .filter({ hasText: 'bridge ·' })
    .first();
  assert.equal(
    await button('Remove…', builtin).getAttribute('aria-disabled'),
    'true',
  );
  await button('New network…').click();
  const fresh = dialog('New network');
  await fresh.getByLabel('Network name').fill('lab');
  await fresh.getByLabel('Driver').selectOption('macvlan');
  await button('Create network', fresh).click();
  assert.deepEqual(last('networkcreate').op, {
    action: 'networkcreate',
    name: 'lab',
    driver: 'macvlan',
    internal: false,
  });

  // Clean up removes what its review lists; volumes need a second tick.
  await button('Clean up…').click();
  await dialog('Clean up')
    .getByRole('checkbox', { name: /^Unused volumes/ })
    .check();
  // Time stands still, so that the guard of the review can be seen.
  await page.clock.pauseAt((await page.evaluate(() => Date.now())) + 1000);
  await button('Review…', dialog('Clean up')).click();
  const prune = dialog('Remove 2 containers and 1 volume?');
  await prune.getByText('Only the items listed here are removed.').waitFor();
  assert.deepEqual(await prune.getByRole('listitem').allInnerTexts(), [
    'Container worker',
    'Container single',
    'Volume old-data',
  ]);
  await prune
    .getByText('1 volume with their data is permanently deleted.')
    .waitFor();
  const remove = button('Remove 3 items', prune);
  assert.equal(await remove.getAttribute('aria-disabled'), 'true');
  await prune.getByLabel('Delete the volumes and their data').check();
  // It follows "Review…" at the same place: not armed at once.
  assert.equal(await remove.isDisabled(), true);
  await page.clock.fastForward(700);
  await page.clock.resume();
  await remove.click();
  await prune.waitFor({ state: 'hidden' });
  assert.deepEqual(last('prune').op, {
    action: 'prune',
    groups: ['stopped-containers', 'unused-volumes'],
    confirm: true,
  });

  // Compose: one card per project, and nothing that cannot be done is offered.
  await section('Compose');
  const card = view.getByRole('article', { name: 'Project fixture' });
  const idle_ = view.getByRole('article', { name: 'Project idle' });
  await card.getByText('1 of 2 running', { exact: true }).waitFor();
  await card
    .getByText('Back up & update handles one container per service.')
    .waitFor();
  await idle_.getByText('Down', { exact: true }).waitFor();
  await idle_.getByText('/srv/idle/compose.yaml', { exact: true }).waitFor();
  assert.equal(await button('Down…', idle_).count(), 0);
  assert.equal(await button('Forget', card).count(), 0);
  const deploy = button('Back up & update', card);
  assert.equal(await deploy.getAttribute('aria-disabled'), 'true');
  await card
    .getByLabel('I trust this exact Compose file for fixture / web', {
      exact: true,
    })
    .check();
  await shot(page, 'docker-compose');
  await deploy.click();
  assert.deepEqual(last('deploy').op, {
    action: 'deploy',
    id: id('a'),
    file: '/srv/fixture/compose.yaml',
    local: true,
    remote: true,
  });
  await button('Cancel', dialog('Back up and update this service?')).click();
  await button('Roll back', card).click();
  assert.deepEqual(last('rollback').op, {
    action: 'rollback',
    id: id('a'),
    file: '/srv/fixture/compose.yaml',
  });
  await button('Cancel', dialog('Roll back this service?')).click();
  await button('Pull', card).click();
  assert.deepEqual(last('stack').op, {
    action: 'stack',
    verb: 'pull',
    project: 'fixture',
  });
  assert.equal(last('stack').ticket, undefined);
  // Down: the volumes are reviewed and named before they can be approved.
  await button('Down…', card).click();
  const down = dialog('Take down fixture?');
  await down
    .getByText(
      'Stops and removes 2 containers and 1 network. Volumes are kept. You can start it again from here.',
    )
    .waitFor();
  // A review that fails leaves the reviewed choice on screen.
  const too = down.getByLabel('Also delete its volumes and their data');
  failDown = true;
  await too.click();
  await down.getByText('Synthetic lost answer').waitFor();
  await until(async () => !(await too.isChecked()), 'the reviewed choice');
  await too.check();
  await down.getByLabel('Also delete 1 volume and their data').waitFor();
  await down.getByText('Delete volume db-data', { exact: true }).waitFor();
  await button('Take down', down).click();
  await down.waitFor({ state: 'hidden' });
  assert.equal(last('stack').op.volumes, true);
  assert.equal(last('stack').ticket, `review-${tickets}`);
  // A project without volumes says so, and what is approved keeps volumes.
  noVolumes = true;
  const asked_ = reviewed.length;
  await button('Down…', card).click();
  await too.click();
  await down
    .getByLabel('This project has no volumes.')
    .waitFor({ timeout: 5000 })
    .catch(() => assert.fail('A9: the dialog still offers 0 volumes'));
  await until(() => reviewed.length === asked_ + 3, 'the review without');
  const none = down.getByLabel('This project has no volumes.');
  assert.equal(await none.isChecked(), false);
  assert.equal(await none.isDisabled(), true);
  assert.equal(await down.getByText(/0 volumes/).count(), 0);
  await button('Take down', down).click();
  await down.waitFor({ state: 'hidden' });
  assert.equal(last('stack').op.volumes, false);
  assert.equal(last('stack').ticket, `review-${tickets}`);
  // The review without volumes fails: the verb button asks for it again.
  await button('Down…', card).click();
  await down
    .getByText(/Volumes are kept/)
    .first()
    .waitFor();
  failKeep = true;
  await too.click();
  await down.getByText('Synthetic lost answer').waitFor();
  await button('Take down', down).click();
  await down
    .getByText('Synthetic lost answer')
    .waitFor({ state: 'hidden', timeout: 5000 })
    .catch(() => assert.fail('R3: "Take down" ignores the click'));
  await button('Take down', down).click();
  await down.waitFor({ state: 'hidden' });
  assert.equal(last('stack').op.volumes, false);
  assert.equal(last('stack').ticket, `review-${tickets}`);
  noVolumes = false;
  // Open a Compose file: it leads to the same question as "Up…".
  await button('Open Compose file…').click();
  const open = dialog('Open Compose file');
  await open.getByLabel('Path of the Compose file').fill('/srv/idle/x.yaml');
  await button('Open', open).click();
  const up = dialog('Start idle from its Compose files?');
  await up
    .getByText('File /srv/idle/compose.yaml · SHA-256 abc', { exact: true })
    .waitFor();
  assert.equal(last('stackopen').op.path, '/srv/idle/x.yaml');
  await button('Cancel', up).click();
  await button('Forget', idle_).click();
  await view.getByText('Forgot idle.', { exact: true }).waitFor();
  // One log view over the containers of a project.
  const streams = logs().length;
  await button('Logs', card).click();
  await until(() => logs().length === streams + 1, 'the project logs');
  assert.deepEqual(logs().at(-1).containers, [id('a'), id('b')]);
  const whole = view.getByRole('complementary', { name: 'Project fixture' });
  assert.equal(await whole.getByRole('tab').count(), 1);
  await button('Close details', whole).click();

  await section('Backups');
  // The download goes through the runtime's one-use link.
  const [asked] = await Promise.all([
    page.waitForRequest('**/api/docker/download'),
    button('Download archive').first().click(),
  ]);
  assert.deepEqual(asked.postDataJSON(), { file: 'fixture.tar', link: true });
  await button('Restore image').click();
  assert.deepEqual(last('restore').op, {
    action: 'restore',
    file: 'fixture.tar',
    remote: false,
  });
  await button('Cancel', dialog('Restore image?')).click();
  const archive = view.locator('article').filter({ hasText: 'server-data' });
  await archive.getByText('3 MiB').waitFor();
  await button('Restore to new volume…', archive).click();
  const restore = dialog('Restore server-data to a new volume');
  await restore.getByLabel('New volume name').fill('restored-remote');
  await button('Review restore', restore).click();
  assert.deepEqual(last('volumerestore').op, {
    action: 'volumerestore',
    file: 'volume-remote.tar',
    remote: true,
    name: 'restored-remote',
  });
  await button('Cancel', dialog('Restore to a new volume?')).click();
  await button('Delete…', archive).click();
  assert.deepEqual(last('backupdelete').op, {
    action: 'backupdelete',
    file: 'volume-remote.tar',
    remote: true,
  });
  await button('Delete archive', dialog('Delete this archive?')).click();
  await dialog('Delete this archive?').waitFor({ state: 'hidden' });
  assert.ok(last('backupdelete').ticket);

  // Another engine, then an engine that does not answer.
  await section('Containers');
  await view.getByLabel('Docker runtime', { exact: true }).selectOption('');
  await button('Docker 29.1.0').click();
  await page.getByRole('menuitem', { name: 'Colima', exact: true }).click();
  await until(() => sent('use').length === 1, 'the engine choice');
  assert.deepEqual(last('use').op.engine, { kind: 'context', name: 'colima' });
  await view.getByText('web', { exact: true }).waitFor();
  broken = true;
  await view
    .getByLabel('Docker runtime', { exact: true })
    .selectOption('fixture');
  // Without a list of before it is the card, with one fix.
  await view.getByText('Docker is not running', { exact: true }).waitFor();
  await button('Use rootless Docker').waitFor();
  // Without terminal access there is no terminal to offer.
  assert.equal(await button('Open terminal').count(), 0);
  // A list of before stays, with what is wrong now.
  await view.getByLabel('Docker runtime', { exact: true }).selectOption('');
  await view.getByText('Docker is not running.').waitFor();
  await view.getByText('web', { exact: true }).waitFor();
  broken = false;
  await button('Refresh').click();
  await menu('web', 'Diagnose with AI');
  const question = page.getByLabel('Your question for the assistant', {
    exact: true,
  });
  await question.waitFor();
  assert.match(await question.inputValue(), /fixture failure/);
  await page.getByRole('tab', { name: 'Docker', exact: true }).click();
  await page.setViewportSize({ width: 390, height: 844 });
  assert.equal(
    await page.evaluate(
      () => document.documentElement.scrollWidth <= innerWidth,
    ),
    true,
  );
  await shot(page, 'docker-mobile');
  await page.setViewportSize({ width: 1280, height: 900 });
  await shot(page, 'docker-desktop');
  // Docker of a host, from the palette, shows that host.
  await page.getByRole('button', { name: 'Open command palette' }).click();
  await page.locator('#palette-query').fill('Fixture');
  await page.keyboard.press('Tab');
  await page.getByRole('menuitem', { name: 'Docker', exact: true }).click();
  await until(
    async () =>
      (await view
        .getByLabel('Docker runtime', { exact: true })
        .inputValue()) === 'fixture',
    'the host of the palette',
  );
  // Away from the page nothing is asked.
  await page.getByRole('tab', { name: 'Dashboard', exact: true }).click();
  await page.waitForTimeout(500);
  const idle = calls.length;
  await page.clock.fastForward(30_000);
  await page.waitForTimeout(300);
  assert.equal(calls.length, idle, 'a hidden page does not poll');
  await appShells();
  await noEngineTerminal();
  shellTickets.length = 0;
  // A shell: one click, its own ticket, and never again by itself.
  const shell = await browser.newPage();
  shell.on('pageerror', (e) => errors.push(e.message));
  const used = [];
  await serve(shell);
  await shell.routeWebSocket(/\/api\/terminal\//, (socket) => {
    socket.onMessage((message) => {
      if (typeof message !== 'string' || !message.startsWith('shell-')) return;
      used.push(
        `${new URL(socket.url()).pathname.split('/').at(-1)} ${message}`,
      );
      socket.close();
    });
  });
  await shell.route('**/shell.html', (route) =>
    route.fulfill({
      contentType: 'text/html',
      body: '<!doctype html><body><script type="module" src="/@id/virtual:shell"></script>',
    }),
  );
  await shell.goto(`${server.resolvedUrls.local[0]}shell.html`);
  await button('Terminal', shell.locator('article').first()).click();
  await shell.waitForFunction(() => window.shells.length === 1);
  assert.deepEqual(shellTickets[0], { host: null, container: id('a') });
  assert.equal(
    await shell.evaluate(() => window.shells[0].title),
    'web · This device',
  );
  await shell.evaluate(() => window.openShell());
  const again = shell.getByRole('button', {
    name: 'Open a new shell',
    exact: true,
  });
  await again.waitFor();
  await shell.waitForTimeout(1500);
  assert.equal(shellTickets.length, 1, 'a shell is not opened by itself');
  assert.deepEqual(used, ['container-1 shell-1']);
  assert.equal(
    await shell.getByRole('button', { name: 'Copy SSH command' }).count(),
    0,
  );
  await again.click();
  await until(() => used.length === 2, 'the new shell');
  assert.deepEqual(used[1], 'container-2 shell-2');
  // The user and the program go with the request.
  await shell.getByText('web', { exact: true }).click();
  const side = shell.getByRole('complementary', { name: 'Container web' });
  await side.getByRole('tab', { name: 'Terminal', exact: true }).click();
  await side.getByLabel('User', { exact: true }).fill('app');
  await side.getByLabel('Program', { exact: true }).fill('/bin/ash');
  await button('New shell', side).click();
  await until(() => shellTickets.length === 3, 'the shell with a program');
  assert.deepEqual(shellTickets[2], {
    host: null,
    container: id('a'),
    user: 'app',
    program: '/bin/ash',
  });
  assert.deepEqual(errors, []);
  console.log(
    'Docker UI: containers, logs, statistics, inspect, shells, one-click actions, confirmations, images, volumes, networks, clean up, jobs, engines, Compose, archives and AI draft passed.',
  );
} finally {
  await browser.close();
  await server.close();
}
