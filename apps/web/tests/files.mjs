// All remote operations are intercepted; no SSH or FTP connection occurs.
import { chromium } from 'playwright-core';
import { createServer } from 'vite';
import assert from 'node:assert/strict';
import { mkdtemp, mkdir, writeFile, truncate, rm } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { closeButton, hostAction, restartRuntime, until } from './harness.mjs';
const server = await createServer({ server: { host: '127.0.0.1', port: 0 } });
await server.listen();
const browser = await chromium.launch({
  executablePath: process.env.CHROME_PATH || '/usr/bin/google-chrome',
  headless: true,
  args: ['--no-sandbox', '--disable-dev-shm-usage'],
});
try {
  await browsingChecks();
  await slowChecks();
  await ftpChecks();
  await storedEndpointChecks();
  await staleEndpointChecks();
  await transferChecks();
  await largeUploadCheck();
  await removalChecks();
  await editorChecks();
  await lostAccessChecks();
  await dropGuardChecks();
  await transportChecks();
  await promptPollChecks();
  console.log('File manager mock browser checks passed');
} finally {
  await browser.close();
  await server.close();
}

// A page with one saved host and a `/api/files/v2` answered by `files`.
async function mocked(files, transfer) {
  const page = await browser.newPage({
    viewport: { width: 1280, height: 800 },
  });
  const host = {
    id: 'synthetic',
    name: 'Files test',
    address: 'files.invalid',
    port: 22,
    username: 'tester',
    folder: '',
    tags: [],
    pinned: false,
  };
  // `rows` is what every frame holds; `push` sends them to the open streams.
  const state = {
    calls: [],
    tickets: [],
    bookmarks: [],
    sockets: [],
    rows: [transferRow({ id: 't', label: 'a\u202ezip', state: 'done' })],
  };
  const frame = () => JSON.stringify({ type: 'transfers', items: state.rows });
  const push = () => {
    for (const socket of state.sockets) socket.send(frame());
  };
  await page.routeWebSocket(/\/api\/stream\//, (socket) => {
    socket.onMessage(() => {
      state.sockets.push(socket);
      socket.send(frame());
    });
  });
  await page.route('**/api/**', async (route) => {
    const path = new URL(route.request().url()).pathname;
    const reply = (json, status = 200) => route.fulfill({ status, json });
    if (path === '/api/layouts') return reply({ layouts: {} });
    if (path === '/api/hosts') return reply([host]);
    if (path === `/api/hosts/${host.id}`) {
      const { name, address, port, username } = route.request().postDataJSON();
      return reply(Object.assign(host, { name, address, port, username }));
    }
    if (path === '/api/runtime')
      return reply({
        terminalEnabled: true,
        aiConfigured: false,
        version: 'test',
        uptimeSeconds: 0,
      });
    if (path === '/api/status')
      return reply({ generation: 0, prompts: [], vpn: null });
    if (path === '/api/network') return reply({ rows: [] });
    // The dashboard, seen for a moment before the Files tab, asks for load.
    if (path === '/api/stats') return reply({ error: 'No load here' }, 404);
    if (path === '/api/scripts') return reply({ scripts: [] });
    if (path === '/api/terminal-ticket') {
      state.tickets.push(route.request().postDataJSON());
      return reply({ error: 'Synthetic terminal stopped' }, 409);
    }
    if (path === '/api/bookmarks') {
      const data = route.request().postDataJSON();
      assert.equal(data.host_id, host.id);
      if (data.action === 'save') state.bookmarks.push(data.path);
      if (data.action === 'remove')
        state.bookmarks = state.bookmarks.filter((p) => p !== data.path);
      return reply({ paths: state.bookmarks });
    }
    if (path === '/api/files/stream')
      return reply({ id: 'feed', ticket: 'ticket' });
    if (transfer && /\/api\/files\/(transfers|download)/.test(path))
      return transfer(route, path, state, push);
    if (path === '/api/files/v2') {
      const { target, op } = route.request().postDataJSON();
      assert.deepEqual(target, {
        id: host.id,
        address: host.address,
        port: host.port,
        username: host.username,
      });
      state.calls.push(op);
      const [body, status] = await files(op);
      return reply(body, status);
    }
    // Only the routes above: anything else the page asks for is a failure.
    throw new Error('Unexpected API ' + path);
  });
  await page.goto(server.resolvedUrls.local[0] + '#token=synthetic');
  await hostAction(page, 'Files test', 'Files');
  const manager = page.locator('.file-manager');
  const row = (name) =>
    manager.locator('.ui-row').filter({
      has: page.locator('.name').getByText(name, { exact: true }),
    });
  const button = (name) => page.getByRole('button', { name, exact: true });
  const names = () => manager.locator('.ui-row .name').allTextContents();
  const ops = (action) => state.calls.filter((c) => c.action === action);
  return { page, host, state, push, manager, row, button, names, ops };
}

function transferRow(more) {
  return {
    id: 'x',
    kind: 'upload',
    hostId: 'synthetic',
    label: 'x',
    folder: '/home/tester',
    state: 'running',
    ready: false,
    files: [0, 1],
    bytes: [0, 4],
    current: '',
    conflicts: [],
    conflictsTotal: 0,
    skipped: [],
    skippedTotal: 0,
    error: null,
    leftover: [],
    kept: [],
    ...more,
  };
}

function entry(name, more = {}) {
  return {
    name,
    kind: 'file',
    size: 4,
    modified: 1700000000,
    mode: 0o644,
    linkFolder: false,
    usable: true,
    ...more,
  };
}
function listing(path, entries, more = {}) {
  return [
    {
      protocol: 'sftp',
      path,
      entries,
      cursor: null,
      total: entries.length,
      hidden: entries.filter((e) => !e.usable).length,
      truncated: false,
      ...more,
    },
  ];
}

async function browsingChecks() {
  const HOME = '/home/tester';
  const EVIL = 'evil\u202efdp.exe';
  // Handed to scripts and a terminal as it is.
  const SPECIAL = "Bob's été files";
  const DEEP = `${HOME}/documents/${SPECIAL}`;
  const folders = new Map([
    [
      HOME,
      [
        entry('documents', { kind: 'folder', mode: 0o755 }),
        entry('nothing', { kind: 'folder' }),
        entry(EVIL, { size: 30 }),
        entry('hello.txt', { size: 2048 }),
        entry('other.txt', { size: 10 }),
        entry('bad\ufffdname', { usable: false }),
      ],
    ],
    [
      HOME + '/documents',
      [entry(SPECIAL, { kind: 'folder' }), entry('inside.md')],
    ],
    [DEEP, [entry('deep.md'), entry('inside.md')]],
    [HOME + '/nothing', []],
    [
      HOME + '/many',
      Array.from({ length: 5005 }, (_, i) =>
        entry(`report-${String(i).padStart(4, '0')}.txt`, { size: i }),
      ),
    ],
  ]);
  let first = true,
    release,
    lost = false,
    conflicts = false;
  const gate = new Promise((resolve) => (release = resolve));
  const test = await mocked(async (op) => {
    if (op.action === 'open' && first) {
      first = false;
      await gate;
      return [{ error: 'Synthetic folder unavailable', code: 'other' }, 400];
    }
    if (op.action === 'open' || op.action === 'list') {
      if (lost) return [{ error: 'Synthetic connection', code: 'closed' }, 400];
      const path = op.path ?? HOME;
      const entries = folders.get(path);
      if (!entries)
        return [{ error: 'Synthetic missing', code: 'not-found' }, 404];
      const from = Number(op.cursor ?? 0);
      const [body] = listing(path, entries.slice(from, from + 5000), {
        total: entries.length,
        cursor: entries.length > from + 5000 ? String(from + 5000) : null,
      });
      if (op.action === 'open') body.home = HOME;
      return [body];
    }
    if (op.action === 'rename') {
      if (op.to.endsWith('/other.txt') && !op.replace)
        return [
          {
            error: 'Exists',
            code: 'exists',
            kind: 'file',
            size: 10,
            modified: 1700000000,
          },
          409,
        ];
      return [entry(op.to.split('/').pop())];
    }
    if (op.action === 'mkdir' || op.action === 'create') {
      if (op.path.endsWith('/documents'))
        return [{ error: 'Synthetic taken', code: 'exists' }, 409];
      return [
        entry(op.path.split('/').pop(), {
          kind: op.action === 'mkdir' ? 'folder' : 'file',
        }),
      ];
    }
    if (op.action === 'move') {
      if (conflicts && !op.decisions)
        return [
          {
            moved: [],
            conflicts: [{ path: op.paths[0], kind: 'file', replaceable: true }],
            failed: [],
          },
        ];
      return [
        {
          moved: op.paths.map((from) => ({
            from,
            to: `${op.folder}/${from.split('/').pop()}`,
          })),
          conflicts: [],
          failed: [],
        },
      ];
    }
    throw new Error('Unexpected operation ' + op.action);
  });
  const { page, state, manager, row, button, names, ops } = test;
  const text = (value) => manager.getByText(value, { exact: true });
  const EMPTY = 'This folder is empty. Drop files here or choose Upload.';

  // It connects at once; loading, then the error, never with the empty text.
  await manager.getByRole('progressbar', { name: 'Loading files' }).waitFor();
  assert.deepEqual(state.calls, [{ action: 'open' }]);
  release();
  await text('Synthetic folder unavailable').waitFor();
  assert.equal(await text(EMPTY).count(), 0);
  await button('Retry').click();
  await row('hello.txt').waitFor();

  // Names lose direction marks on screen only; unusable ones are counted.
  assert.deepEqual(await names(), [
    'documents',
    'nothing',
    'evilfdp.exe',
    'hello.txt',
    'other.txt',
    'bad\ufffdname',
  ]);
  await manager.getByText(/1 name cannot be used/).waitFor();
  await button('Transfers 1').click();
  await manager.getByText('Upload · azip', { exact: true }).waitFor();
  await button('Transfers 1').click();

  // Folders stay first in every order.
  await button('Sort by size').click();
  assert.deepEqual((await names()).slice(0, 4), [
    'documents',
    'nothing',
    'bad\ufffdname',
    'other.txt',
  ]);
  await button('Sort by size').click();
  assert.equal((await names())[2], 'hello.txt');
  await button('Sort by name').click();

  // Keys of the list.
  const lists = () => ops('list').length;
  await row('documents').click();
  await page.keyboard.press('Enter');
  await row('inside.md').waitFor();
  await page.keyboard.press('Backspace');
  await row('hello.txt').waitFor();
  await until(
    () => row('documents').evaluate((el) => el === document.activeElement),
    'focus on the folder that was left',
  );
  await row('documents').dblclick();
  await row('inside.md').waitFor();
  await page.keyboard.press('Alt+ArrowUp');
  await row('hello.txt').waitFor();
  let before = lists();
  await page.keyboard.press('F5');
  await until(() => lists() === before + 1, 'F5 reads again');
  await page.keyboard.press('/');
  const filter = page.getByLabel('Filter this folder');
  assert.ok(await filter.evaluate((el) => el === document.activeElement));
  await filter.fill('abc');
  await text('No items match abc').waitFor();
  await button('Clear filter').click();
  await row('hello.txt').click();
  await page.keyboard.press('Control+f');
  assert.ok(await filter.evaluate((el) => el === document.activeElement));
  await filter.fill('HELLO');
  assert.deepEqual(await names(), ['hello.txt']);
  await filter.fill('');
  // A range, everything, and Escape to let go.
  const selection = manager.getByRole('group', { name: 'Selection' });
  await row('hello.txt').click();
  await row('other.txt').click({ modifiers: ['Shift'] });
  await text('2 selected · 2 KiB').waitFor();
  await page.keyboard.press('Escape');
  await selection.waitFor({ state: 'detached' });
  await row('hello.txt').click();
  await page.keyboard.press('Control+a');
  await manager.getByText(/^5 selected/).waitFor();
  await page.keyboard.press('Escape');
  await selection.waitFor({ state: 'detached' });
  // Outside the list the same keys do nothing to the folder.
  await row('documents').click();
  await page.keyboard.press('Enter');
  await row('inside.md').waitFor();
  before = lists();
  await button('Connection…').focus();
  await page.keyboard.press('Backspace');
  await page.keyboard.press('F5');
  await page.keyboard.press('F2');
  assert.equal(await page.getByLabel('New name').count(), 0);
  // One read that was asked for: a stray one would have come before it.
  await button('Refresh').click();
  await until(() => lists() > before, 'Refresh reads again');
  assert.equal(lists(), before + 1);

  // Breadcrumbs, and the field behind them.
  const crumbs = page.getByRole('navigation', {
    name: 'Remote folder breadcrumbs',
  });
  await crumbs.getByRole('button', { name: 'tester', exact: true }).click();
  await row('hello.txt').waitFor();
  const location = page.getByLabel('Remote folder', { exact: true });
  await button('Edit path').click();
  await location.press('Escape');
  await crumbs.waitFor();
  await button('Edit path').click();
  await location.fill('/missing');
  await location.press('Enter');
  await text('Synthetic missing').waitFor();
  await row('hello.txt').waitFor();
  await button('Go to home folder').click();
  await text('Synthetic missing').waitFor({ state: 'hidden' });

  // Rename in place.
  const field = page.getByLabel('New name');
  await row('hello.txt').click();
  await page.keyboard.press('F2');
  assert.deepEqual(
    await field.evaluate((el) => [el.selectionStart, el.selectionEnd]),
    [0, 5],
  );
  const sidebar = page.locator('#connection-sidebar');
  assert.ok(await sidebar.isVisible());
  await field.press('Escape');
  await field.waitFor({ state: 'detached' });
  assert.equal(ops('rename').length, 0);
  assert.ok(await sidebar.isVisible(), 'Escape ends the rename only');
  assert.ok(await row('hello.txt').isVisible());
  // Unchanged as shown is unchanged: the marks are not sent away.
  await row('evilfdp.exe').click();
  await page.keyboard.press('F2');
  await field.press('Enter');
  assert.equal(ops('rename').length, 0);
  await page.keyboard.press('F2');
  await field.fill('safe.exe');
  await field.press('Enter');
  await row('safe.exe').waitFor();
  assert.equal(ops('rename')[0].from, `${HOME}/${EVIL}`);
  // A taken name keeps the field open; replacing is confirmed.
  await row('hello.txt').click();
  await page.keyboard.press('F2');
  await field.fill('other.txt');
  await field.press('Enter');
  await manager.getByText('A file named other.txt already exists.').waitFor();
  assert.ok(await field.isVisible());
  await button('Replace…').click();
  const confirm = page.getByRole('dialog', { name: 'Replace other.txt?' });
  await confirm.waitFor();
  await page.keyboard.press('Enter');
  await confirm.waitFor({ state: 'hidden' });
  assert.equal(ops('rename').length, 2, 'Enter does not confirm');
  await button('Replace…').click();
  await confirm.getByRole('button', { name: 'Replace file' }).click();
  await field.waitFor({ state: 'detached' });
  assert.deepEqual(ops('rename').at(-1), {
    action: 'rename',
    from: `${HOME}/hello.txt`,
    to: `${HOME}/other.txt`,
    replace: { size: 10, modified: 1700000000 },
  });

  // New folder and new file.
  await button('New').click();
  await page.getByRole('menuitem', { name: 'Folder…' }).click();
  const make = page.getByRole('dialog', { name: 'New folder' });
  await make.getByLabel('Name').fill('documents');
  await make.getByRole('button', { name: 'Create folder' }).click();
  await make.getByText('Synthetic taken').waitFor();
  await make.getByLabel('Name').fill('releases');
  await make.getByLabel('Name').press('Enter');
  await row('releases').waitFor();
  await button('New').click();
  await page.getByRole('menuitem', { name: 'File…' }).click();
  await page.getByLabel('Name', { exact: true }).fill('notes.txt');
  await button('Create file').click();
  await row('notes.txt').waitFor();
  assert.equal(ops('create')[0].path, `${HOME}/notes.txt`);

  // Context menu, selection, cut and paste.
  await button('Refresh').click();
  await row('hello.txt').waitFor();
  await row('hello.txt').click({ button: 'right' });
  const menu = page.getByRole('menu');
  assert.equal(
    await menu
      .getByRole('menuitem', { name: /Delete…/ })
      .getAttribute('aria-disabled'),
    null,
  );
  await page.keyboard.press('Escape');
  await row('hello.txt').click();
  // The menu ignores a second request for half a second.
  await page.waitForTimeout(600);
  await page.keyboard.press('Shift+F10');
  await menu.getByRole('menuitem', { name: /Rename/ }).click();
  await field.press('Escape');
  await row('hello.txt').click({ modifiers: ['Control'] });
  await row('other.txt').click({ modifiers: ['Control'] });
  await text('2 selected · 2 KiB').waitFor();
  await page.keyboard.press('Control+x');
  await manager.getByText(/· 2 cut/).waitFor();
  await row('documents').dblclick();
  await row('inside.md').waitFor();
  await page.keyboard.press('Control+v');
  const moved = [`${HOME}/hello.txt`, `${HOME}/other.txt`];
  await page
    .getByTestId('toast-region')
    .getByText('Moved 2 items to documents.')
    .waitFor();
  assert.deepEqual(ops('move')[0], {
    action: 'move',
    paths: moved,
    folder: `${HOME}/documents`,
  });
  before = ops('rename').length;
  await button('Undo').click();
  await until(() => ops('rename').length === before + 2, 'the move is undone');
  assert.deepEqual(ops('rename').at(-1), {
    action: 'rename',
    from: `${HOME}/documents/other.txt`,
    to: `${HOME}/other.txt`,
  });
  // A conflict moves nothing until it is answered.
  conflicts = true;
  await row('inside.md').click();
  await page.keyboard.press('Control+x');
  await page.keyboard.press('Backspace');
  await row('nothing').dblclick();
  await text(EMPTY).waitFor();
  await page.keyboard.press('Control+v');
  const taken = page.getByRole('dialog', {
    name: `1 of 1 item already exists in ${HOME}/nothing`,
  });
  await taken.getByRole('button', { name: 'Keep both' }).click();
  await until(() => ops('move').at(-1).decisions, 'the answer is sent');
  assert.deepEqual(ops('move').at(-1).decisions, {
    [`${HOME}/documents/inside.md`]: 'keepBoth',
  });

  // A lost connection keeps the last listing, dimmed.
  await button('Up').click();
  await row('hello.txt').waitFor();
  lost = true;
  await button('Refresh').click();
  await text('Connection lost').waitFor();
  assert.ok(await row('hello.txt').isVisible());
  assert.equal(await manager.locator('.contents.offline').count(), 1);
  lost = false;
  await button('Reconnect').click();
  await text('Connection lost').waitFor({ state: 'hidden' });

  // A long folder arrives in pages and only what is seen is in the page.
  await button('Edit path').click();
  await location.fill(HOME + '/many');
  await location.press('Enter');
  await manager.getByText(/5,005 items/).waitFor();
  assert.equal(ops('list').at(-1).cursor, '5000');
  assert.ok((await manager.locator('.ui-row').count()) < 100);
  await row('report-0000.txt').click();
  await page.keyboard.press('End');
  await row('report-5004.txt').waitFor();

  // Saved folders.
  await button('Saved folders').click();
  await button('Add this folder').click();
  await button('Folder saved').waitFor();
  await crumbs.getByRole('button', { name: 'tester', exact: true }).click();
  await row('hello.txt').waitFor();
  await manager
    .locator('.bookmark-row')
    .getByRole('button', { name: 'Open', exact: true })
    .click();
  await row('report-0000.txt').waitFor();
  await button(`Remove saved folder ${HOME}/many`).click();
  await button('Add this folder').waitFor();
  assert.deepEqual(state.bookmarks, []);
  await button('Saved folders').click();
  await crumbs.getByRole('button', { name: 'tester', exact: true }).click();
  await row('documents').dblclick();
  await row('inside.md').waitFor();

  // Scripts and a terminal start in the folder on screen.
  await row(SPECIAL).dblclick();
  await row('deep.md').waitFor();
  await button('Folder actions').click();
  await page.getByRole('menuitem', { name: 'Open scripts here' }).click();
  await button('New script').click();
  assert.equal(
    await page.getByLabel('Working directory', { exact: true }).inputValue(),
    DEEP,
  );
  await closeButton(page, 'Scripts · Files test').click();
  await page
    .getByRole('tab', { name: 'Files · Files test', exact: true })
    .click();
  await button('Folder actions').click();
  await page.getByRole('menuitem', { name: 'Open terminal here' }).click();
  await page.getByText('Synthetic terminal stopped', { exact: true }).waitFor();
  assert.equal(state.tickets[0].directory, DEEP);

  // Opened again, it shows the folder of this page session.
  await closeButton(page, 'Files · Files test').click();
  await page.getByRole('tab', { name: /Files test · Bob's été/ }).click();
  before = ops('open').length;
  await button('Open session files').click();
  await row('inside.md').waitFor();
  assert.equal(ops('open').length, before + 1);
  assert.equal(ops('open').at(-1).path, DEEP);

  // A restored tab connects only when asked to.
  await button('All tabs').click();
  await page
    .getByRole('checkbox', { name: 'Restore last workspace on startup' })
    .check();
  const sent = state.calls.length;
  await page.reload();
  await button('Connect').waitFor();
  assert.equal(state.calls.length, sent);
  await button('Connect').click();
  await row('hello.txt').waitFor();

  // Narrow: the last columns go, and nothing is cut off.
  await page.setViewportSize({ width: 390, height: 844 });
  const backdrop = button('Close sidebar');
  if (await backdrop.isVisible()) await backdrop.click();
  assert.ok(
    await manager.evaluate((el) => el.scrollWidth <= el.clientWidth),
    'file manager content fits phone width',
  );
  assert.equal(await button('Sort by permissions').isVisible(), false);
  assert.equal(await button('Sort by size').isVisible(), true);
  await page.close();
}

// Slow replies: what is said, what can be stopped, and what is not undone.
async function slowChecks() {
  const HOME = '/home/tester';
  let open, move, documents, release;
  // File reads that wait, by name.
  const reads = new Map();
  const held = () => new Promise((done) => (release = done));
  open = held();
  const first = release;
  const test = await mocked(async (op) => {
    if (op.action === 'readText') {
      await reads.get(op.path.split('/').pop());
      return [
        {
          path: op.path,
          text: 'x\n',
          encoding: 'utf-8',
          newline: 'lf',
          mode: 0o644,
          writable: true,
          revision: 'r1',
        },
      ];
    }
    if (op.action === 'move') {
      await move;
      const from = op.paths[0];
      return [
        {
          moved: [{ from, to: `${op.folder}/a.txt` }],
          conflicts: [],
          failed: [],
        },
      ];
    }
    const path = op.path ?? HOME;
    if (path === HOME) await open;
    else await documents;
    const [body] = listing(
      path,
      path === HOME
        ? [
            entry('documents', { kind: 'folder' }),
            entry('a.txt'),
            entry('b.txt'),
          ]
        : [entry('inside.md')],
    );
    if (op.action === 'open') body.home = HOME;
    return [body];
  });
  const { page, manager, row, button, ops } = test;

  // The first connection says what it waits for, and can be stopped.
  const connecting = manager.getByText(
    'Still working… connecting to files.invalid',
  );
  await connecting.waitFor();
  await button('Cancel').click();
  await manager.getByText('Not connected').waitFor();
  await button('Connect').click();
  first();
  await row('a.txt').waitFor();

  // A move says that it runs, is sent once, and keeps the folder on its way.
  let moved;
  move = held();
  moved = release;
  await row('a.txt').click();
  await page.keyboard.press('Control+x');
  await page.keyboard.press('Control+v');
  await manager.getByText(/Moving 1 item…/).waitFor();
  await page.keyboard.press('Control+v');
  documents = held();
  const listed = release;
  await row('documents').dblclick();
  await until(() => ops('list').length === 1, 'the folder is asked for');
  moved();
  await page
    .getByTestId('toast-region')
    .getByText(/Moved 1 item/)
    .waitFor();
  await until(() => ops('list').length === 2, 'and asked for again');
  assert.equal(ops('list')[1].path, `${HOME}/documents`);
  assert.equal(ops('move').length, 1);
  listed();
  await row('inside.md').waitFor();

  await page.clock.install();
  await button('Up').click();
  await row('a.txt').waitFor();
  documents = held();
  await row('documents').dblclick();
  await page.clock.fastForward(5000);
  await manager.getByText('Still working… waiting for files.invalid').waitFor();
  await page.clock.fastForward(25_000);
  await manager.getByText('This is taking longer than usual.').waitFor();
  let before = ops('list').length;
  // What was asked for and given up holds nothing back: a file opens at once.
  const opensAtOnce = async (what) => {
    const reads = ops('readText').length;
    await row('a.txt').dblclick();
    await until(() => ops('readText').length === reads + 1, what);
    const editor = page.getByRole('region', { name: 'Editor' });
    await editor.getByRole('button', { name: 'Close', exact: true }).click();
    await editor.waitFor({ state: 'detached' });
  };
  await button('Retry').click();
  await until(() => ops('list').length === before + 1, 'Retry reads again');
  assert.equal(ops('list').at(-1).path, `${HOME}/documents`);
  await opensAtOnce('a file opens after Retry');
  await page.clock.fastForward(5000);
  await button('Cancel').click();
  await manager.getByText(/Still working/).waitFor({ state: 'hidden' });
  assert.ok(await row('a.txt').isVisible());
  await opensAtOnce('a file opens after Cancel');

  // A file open that was given up shows nothing, also when its reply comes
  // after another file was asked for.
  const answers = {};
  for (const name of ['a.txt', 'b.txt'])
    reads.set(name, new Promise((done) => (answers[name] = done)));
  open = held();
  const reread = release;
  const asked = ops('readText').length;
  await button('Refresh').click();
  await row('a.txt').dblclick();
  await until(() => ops('readText').length === asked + 1, 'a.txt is asked for');
  await page.clock.fastForward(5000);
  await button('Cancel').click();
  await row('b.txt').dblclick();
  await until(() => ops('readText').length === asked + 2, 'b.txt is asked for');
  const late = page.waitForResponse((response) =>
    response.request().postData()?.includes('a.txt'),
  );
  answers['a.txt']();
  await late;
  await new Promise((done) => setTimeout(done, 300));
  const editor = page.getByRole('region', { name: 'Editor' });
  assert.equal(await editor.count(), 0, 'the given up file stays closed');
  answers['b.txt']();
  await editor.getByText(`${HOME}/b.txt`).waitFor();
  await editor.getByRole('button', { name: 'Close', exact: true }).click();
  await editor.waitFor({ state: 'detached' });
  reads.clear();
  reread();

  // The picker of a move says it too.
  await row('a.txt').click({ modifiers: ['Control'] });
  await button('Move…').click();
  const picker = page.getByRole('dialog', { name: 'Move 1 item' });
  await picker.getByRole('option', { name: 'documents' }).click();
  await page.clock.fastForward(5000);
  await picker.getByText('Still working… waiting for files.invalid').waitFor();
  release();
  await page.close();
}

async function ftpChecks() {
  let protocol = 'sftp',
    password,
    accepted = false,
    pinned,
    offered = 'AA:11',
    encrypted = true;
  const refuse = (code, more = {}) => [
    { error: `Synthetic ${code}.`, code, ...more },
    400,
  ];
  const test = await mocked(async (op) => {
    if (op.action === 'endpoint') {
      protocol = op.protocol;
      password = op.password ?? password;
      if (op.acceptPlain) accepted = true;
      return [{ protocol, port: op.port ?? 21, username: op.username ?? '' }];
    }
    if (op.action === 'trustCertificate') {
      pinned = op.sha256;
      return [{}];
    }
    if (op.action === 'forgetCertificate') {
      assert.equal(op.sha256, pinned);
      pinned = undefined;
      return [{}];
    }
    if (protocol === 'ftps' && !encrypted)
      return refuse('encryption-unavailable');
    if (protocol === 'ftp' && !accepted) return refuse('plain-ftp-unconfirmed');
    if (protocol !== 'sftp' && !password) return refuse('password-required');
    if (protocol === 'ftps' && !pinned)
      return refuse('certificate-untrusted', {
        certificate: { sha256: offered, reason: 'unknown-issuer' },
      });
    if (protocol === 'ftps' && pinned !== offered)
      return refuse('certificate-changed', {
        certificate: { sha256: offered, stored: pinned },
      });
    const [body] = listing('/', [entry(`over-${protocol}.txt`)], { protocol });
    if (op.action === 'open') body.home = '/';
    return [body];
  });
  const { page, state, manager, row, button, ops } = test;
  await row('over-sftp.txt').waitFor();

  await button('Connection…').click();
  const settings = page.getByRole('dialog', {
    name: 'Connection',
    exact: true,
  });
  await settings.getByLabel('Protocol').selectOption('ftps');
  await settings.getByRole('button', { name: 'Connect' }).click();
  // Asked for, without having changed the stored port or username.
  const secret = page.getByRole('dialog', { name: 'FTP password' });
  await secret.waitFor();
  assert.deepEqual(ops('endpoint')[0], {
    action: 'endpoint',
    protocol: 'ftps',
  });
  const connect = secret.getByRole('button', { name: 'Connect' });
  await until(() => connect.isEnabled(), 'the guard of the question');
  await secret.getByLabel('FTP password').fill('synthetic-only');
  await connect.click();
  const unknown = page.getByRole('dialog', { name: 'Unknown certificate' });
  await unknown.getByText('AA:11', { exact: true }).waitFor();
  // A click beside it does not answer.
  await page.mouse.click(5, 5);
  assert.ok(await unknown.isVisible());
  await unknown.getByRole('button', { name: 'Trust this certificate' }).click();
  await row('over-ftps.txt').waitFor();
  assert.ok(
    !(await page.evaluate(() => JSON.stringify(localStorage))).includes(
      'synthetic-only',
    ),
    'the password is not stored',
  );

  offered = 'BB:22';
  await button('Refresh').click();
  const changed = page.getByRole('dialog', {
    name: 'The certificate of this server changed',
  });
  await changed
    .getByRole('button', { name: 'Forget old certificate…' })
    .click();
  await page
    .getByRole('dialog', { name: 'Forget the old certificate?' })
    .getByRole('button', { name: 'Forget certificate' })
    .click();
  await unknown.getByText('BB:22', { exact: true }).waitFor();
  await unknown.getByRole('button', { name: 'Cancel' }).click();
  await manager.getByText('Synthetic certificate-untrusted.').waitFor();
  await button('Review certificate').click();
  await unknown.getByRole('button', { name: 'Trust this certificate' }).click();
  await manager
    .getByText('Synthetic certificate-untrusted.')
    .waitFor({ state: 'hidden' });

  // No encryption: nothing falls back to plain FTP by itself.
  encrypted = false;
  await button('Refresh').click();
  await manager.getByText('Synthetic encryption-unavailable.').waitFor();
  assert.equal(await button('Retry').count(), 0);
  assert.equal(protocol, 'ftps');

  await button('Connection…').first().click();
  await settings.getByLabel('Protocol').selectOption('ftp');
  assert.equal(await settings.getByLabel('FTP password').inputValue(), '');
  await settings.getByRole('button', { name: 'Connect' }).click();
  const plain = page.getByRole('dialog', {
    name: 'Connect without encryption?',
  });
  await plain
    .getByRole('button', { name: 'Use FTP without encryption' })
    .click();
  await row('over-ftp.txt').waitFor();
  assert.equal(ops('endpoint').at(-1).acceptPlain, true);
  // An emptied port is port 21 again, not the stored one.
  for (const [typed, sent] of [
    ['2121', 2121],
    ['', 21],
  ]) {
    await button('Connection…').click();
    await settings.getByLabel('Port').fill(typed);
    await settings.getByRole('button', { name: 'Connect' }).click();
    await settings.waitFor({ state: 'hidden' });
    await until(() => ops('endpoint').at(-1).port === sent, `port ${sent}`);
  }
  await manager.getByText(/Not encrypted/).waitFor();
  assert.equal(await button('Saved folders').count(), 0);
  assert.equal(state.bookmarks.length, 0);
  await page.close();
}

// A refusal names what is stored for the host, so nothing is guessed here.
async function storedEndpointChecks() {
  const test = await mocked(async () => [
    {
      error: 'Synthetic password-required.',
      code: 'password-required',
      endpoint: { protocol: 'ftp', port: 2121, username: 'deploy' },
    },
    400,
  ]);
  const { page, button } = test;
  const holds = async (dialog) => {
    assert.equal(await dialog.getByLabel('Protocol').inputValue(), 'ftp');
    assert.equal(await dialog.getByLabel('Port').inputValue(), '2121');
    assert.equal(await dialog.getByLabel('Username').inputValue(), 'deploy');
    assert.equal(await dialog.getByLabel('FTP password').inputValue(), '');
  };
  const secret = page.getByRole('dialog', { name: 'FTP password' });
  await secret.waitFor();
  await holds(secret);
  await secret.getByRole('button', { name: 'Cancel' }).click();
  await secret.waitFor({ state: 'hidden' });
  await button('Connection…').click();
  await holds(page.getByRole('dialog', { name: 'Connection', exact: true }));
  assert.equal(
    await page.evaluate(() => localStorage.getItem('termix-files-connections')),
    null,
  );
  await page.close();
}

// Also a listing that a change asked for shows that the protocol was changed
// elsewhere.
async function staleEndpointChecks() {
  let protocol = 'ftp',
    refuse = false;
  const test = await mocked(async (op) => {
    if (op.action === 'readText')
      return [
        {
          path: op.path,
          text: 'x\n',
          encoding: 'utf-8',
          newline: 'lf',
          mode: 0o644,
          writable: true,
          revision: 'r1',
        },
      ];
    if (op.action === 'saveText') return [{ revision: 'saved' }];
    if (refuse)
      return [
        {
          error: 'Synthetic password-required.',
          code: 'password-required',
          endpoint: { protocol: 'ftp', port: 21, username: '' },
        },
        400,
      ];
    const [body] = listing('/', [entry('a.txt')], { protocol });
    if (op.action === 'open') body.home = '/';
    return [body];
  });
  const { page, manager, row, button, ops } = test;
  await row('a.txt').waitFor();
  refuse = true;
  await button('Refresh').click();
  await page
    .getByRole('dialog', { name: 'FTP password' })
    .getByRole('button', { name: 'Cancel' })
    .click();
  // Switched to FTPS in another browser; a save here reads the folder again.
  refuse = false;
  protocol = 'ftps';
  await row('a.txt').dblclick();
  const editor = page.getByRole('region', { name: 'Editor' });
  await editor.getByRole('textbox', { name: 'File contents' }).fill('y\n');
  const reads = ops('list').length + ops('open').length;
  await editor.getByRole('button', { name: 'Save', exact: true }).click();
  await until(
    () => ops('list').length + ops('open').length > reads,
    'the folder is read again',
  );
  await editor.getByRole('button', { name: 'Close', exact: true }).click();
  await manager.getByText(/Not encrypted/).waitFor({ state: 'hidden' });
  await button('Connection…').click();
  const settings = page.getByRole('dialog', {
    name: 'Connection',
    exact: true,
  });
  assert.equal(await settings.getByLabel('Protocol').inputValue(), 'ftps');
  await page.close();
}

// Whether a file dragged over, or dropped on, this is kept from the browser.
function refusesFile(locator, type = 'dragover') {
  return locator.evaluate((el, type) => {
    const data = new DataTransfer();
    data.items.add(new File(['x'], 'x.txt'));
    const event = new DragEvent(type, {
      bubbles: true,
      cancelable: true,
      dataTransfer: data,
    });
    el.dispatchEvent(event);
    return event.defaultPrevented;
  }, type);
}

// Outside every drop target, a dropped file never replaces the app.
async function dropGuardChecks() {
  const test = await mocked(async (op) => {
    const [body] = listing('/home/tester', [entry('a.txt')]);
    if (op.action === 'open') body.home = '/home/tester';
    return [body];
  });
  const { page, row, button } = test;
  await row('a.txt').waitFor();
  await button('Connection…').click();
  const dialog = page.getByRole('dialog', { name: 'Connection', exact: true });
  for (const type of ['dragover', 'drop'])
    assert.ok(await refusesFile(dialog, type), `${type} on a dialog`);
  await dialog.getByRole('button', { name: 'Cancel' }).click();
  await dialog.waitFor({ state: 'hidden' });
  await page.getByRole('tab', { name: 'Dashboard', exact: true }).click();
  const dashboard = page.getByRole('tabpanel', { name: 'Dashboard' });
  for (const type of ['dragover', 'drop'])
    assert.ok(await refusesFile(dashboard, type), `${type} on the dashboard`);
  // Text that is dragged is left to the browser.
  assert.equal(
    await dashboard.evaluate((el) => {
      const data = new DataTransfer();
      data.setData('text/plain', 'x');
      const event = new DragEvent('dragover', {
        bubbles: true,
        cancelable: true,
        dataTransfer: data,
      });
      el.dispatchEvent(event);
      return event.defaultPrevented;
    }),
    false,
  );
  await page.close();
}

// The parts of `W/transport.ts` that no page uses yet.
async function transportChecks() {
  const page = await browser.newPage();
  const sockets = [],
    uploads = [];
  await page.routeWebSocket(/\/api\/stream\//, (socket) => {
    socket.onMessage((ticket) => {
      sockets.push(ticket);
      if (sockets.length === 1) {
        socket.send(
          JSON.stringify({ type: 'log', first: 5, lines: ['a', 'b'] }),
        );
        // Lost without an `end` frame.
        setTimeout(() => socket.close(), 100);
      } else
        // Quiet for a while, as a source without new lines is.
        setTimeout(
          () =>
            socket.send(
              JSON.stringify({ type: 'end', code: 'closed', message: 'Done.' }),
            ),
          1500,
        );
    });
  });
  await page.route('**/api/files/transfers/**', async (route) => {
    const request = route.request();
    if (request.method() === 'POST')
      return route.fulfill({ json: { url: '/api/files/download/one' } });
    uploads.push({
      method: request.method(),
      headers: request.headers(),
      body: request.postData(),
    });
    return uploads.length === 1
      ? route.fulfill({ status: 204 })
      : route.fulfill({
          status: 409,
          json: { error: 'Queued', code: 'transfer-queued' },
        });
  });
  // A module as the document: the app itself does not start.
  await page.goto(server.resolvedUrls.local[0] + 'src/types.ts');
  const result = await page.evaluate(async () => {
    const { createApi } = await import('/src/transport.ts');
    const api = createApi(() => 'synthetic');
    const asked = [],
      frames = [],
      live = [];
    const end = await new Promise((end) =>
      api.stream(
        async (from) => {
          asked.push(from ?? null);
          return { id: 's', ticket: `ticket-${asked.length}` };
        },
        {
          frame: (frame) => frames.push(frame.type),
          end,
          live: (value) => live.push(value),
        },
      ),
    );
    const url = '/api/files/transfers/t/0';
    await api.upload(url, new Blob(['data']));
    const refused = await api
      .upload(url, new Blob(['data']))
      .catch((e) => [e.message, e.status, e.code]);
    const cancelled = await api
      .upload(url, new Blob(['data']), { signal: AbortSignal.abort() })
      .catch((e) => e.name);
    let link;
    HTMLAnchorElement.prototype.click = function () {
      link = [this.getAttribute('href'), this.hasAttribute('download')];
    };
    await api.download('/api/files/transfers/t', { method: 'POST' });
    return { asked, frames, live, end, refused, cancelled, link };
  });
  assert.deepEqual(result, {
    asked: [null, 7],
    frames: ['log'],
    // Live with the first line, lost, and live again without a line.
    live: [true, false, true],
    end: { code: 'closed', message: 'Done.' },
    refused: ['Queued', 409, 'transfer-queued'],
    cancelled: 'AbortError',
    link: ['/api/files/download/one', true],
  });
  assert.deepEqual(sockets, ['ticket-1', 'ticket-2']);
  assert.equal(uploads.length, 2);
  assert.equal(uploads[0].method, 'PUT');
  assert.equal(uploads[0].body, 'data');
  assert.equal(uploads[0].headers['x-rs-termix-request'], '1');
  assert.equal(uploads[0].headers.authorization, 'Bearer synthetic');
  assert.equal(uploads[0].headers['content-type'], 'application/octet-stream');
  await page.close();
}

// A request that can ask an SSH question has the questions polled every second
// while it is in flight, and no longer.
async function promptPollChecks() {
  const page = await browser.newPage();
  await page.goto(server.resolvedUrls.local[0] + 'src/types.ts');
  const polls = await page.evaluate(async () => {
    const { createApi } = await import('/src/transport.ts');
    const { startPrompts } = await import('/src/ssh.ts');
    const pause = (ms) => new Promise((done) => setTimeout(done, ms));
    let finish;
    window.fetch = () =>
      new Promise((done) => (finish = () => done(new Response('{}'))));
    const api = createApi(() => 'synthetic');
    let count = 0;
    const counted = async () => {
      const stop = startPrompts(async () => (count++, { prompts: [] }));
      count = 0;
      await pause(1400);
      stop();
      return count;
    };
    const results = {};
    for (const [url, action] of [
      ['/api/files/v2', 'list'],
      ['/api/files/transfers', 'upload'],
      ['/api/files/transfers/t', 'cleanup'],
      ['/api/docker/streams', 'logs'],
      ['/api/docker/exec', 'exec'],
      ['/api/stats', 'connect'],
      ['/api/stats', 'watch'],
      ['/api/files/transfers/t', 'cancel'],
    ]) {
      const request = api.request(url, {
        method: 'POST',
        body: JSON.stringify({ action }),
      });
      const during = await counted();
      finish();
      await request;
      results[`${url} ${action}`] = [during > 0, (await counted()) > 0];
    }
    return results;
  });
  assert.deepEqual(polls, {
    '/api/files/v2 list': [true, false],
    '/api/files/transfers upload': [true, false],
    '/api/files/transfers/t cleanup': [true, false],
    '/api/docker/streams logs': [true, false],
    '/api/docker/exec exec': [true, false],
    '/api/stats connect': [true, false],
    '/api/stats watch': [false, false],
    '/api/files/transfers/t cancel': [false, false],
  });
  await page.close();
}

// Uploads, downloads, moves and the drawer.
async function transferChecks() {
  const HOME = '/home/tester';
  const posts = [],
    puts = [],
    actions = [];
  let created = 0,
    queued = true,
    busyTicket = true,
    fails = [],
    hold,
    plan = () => ({});
  const test = await mocked(
    async (op) => {
      if (op.action === 'move') {
        if (op.paths[0].endsWith('/b.txt') && !op.decisions)
          return [
            {
              moved: [],
              conflicts: [
                {
                  path: op.paths[0],
                  kind: 'file',
                  size: 7,
                  modified: 1700000000,
                  replaceable: true,
                },
              ],
              failed: [],
            },
          ];
        return [
          {
            moved: op.paths.map((from) => ({
              from,
              to: `${op.folder}/${from.split('/').pop()}`,
            })),
            conflicts: [],
            failed: [],
          },
        ];
      }
      const path = op.path ?? HOME;
      const [body] = listing(
        path,
        path === HOME
          ? [
              entry('documents', { kind: 'folder' }),
              entry('a.txt'),
              entry('b.txt'),
            ]
          : [],
      );
      if (op.action === 'open') body.home = HOME;
      return [body];
    },
    async (route, path, state, push) => {
      const request = route.request();
      if (path.startsWith('/api/files/download/'))
        return route.fulfill({
          headers: { 'Content-Disposition': 'attachment; filename="a.txt"' },
          body: 'data',
        });
      if (request.method() === 'PUT') {
        puts.push(path.replace('/api/files/transfers/', ''));
        if (queued) {
          queued = false;
          return route.fulfill({
            status: 409,
            json: { error: 'Queued', code: 'transfer-queued' },
          });
        }
        if (fails.length) {
          const [status, code] = fails.shift();
          return status
            ? route.fulfill({ status, json: { error: 'Synthetic', code } })
            : route.abort();
        }
        await hold;
        return route.fulfill({ status: 204 });
      }
      const body = request.postDataJSON();
      const id = path.split('/')[4];
      if (!id) {
        posts.push(body);
        const row = transferRow({
          id: `n${++created}`,
          kind: body.kind,
          folder: body.folder ?? HOME,
          label: (body.entries?.[0].path ?? body.paths[0]).split('/').pop(),
          ...(body.kind === 'download'
            ? { state: 'queued', ready: true }
            : plan()),
        });
        state.rows.push(row);
        return route.fulfill({ json: row });
      }
      actions.push({ id, ...body });
      const row = state.rows.find((r) => r.id === id);
      if (body.action === 'ticket') {
        if (busyTicket) {
          busyTicket = false;
          return route.fulfill({
            status: 409,
            json: { error: 'Queued', code: 'transfer-queued' },
          });
        }
        return route.fulfill({ json: { url: '/api/files/download/one' } });
      }
      if (body.action === 'decide') row.state = 'running';
      if (body.action === 'cancel') row.state = 'cancelled';
      if (body.action === 'cleanup') row.leftover = [];
      if (body.action === 'clear')
        state.rows = state.rows.filter((r) => r !== row);
      await route.fulfill({ json: row });
      push();
    },
  );
  const { page, state, push, manager, row, button, ops } = test;
  const set = (id, more) => {
    Object.assign(
      state.rows.find((r) => r.id === id),
      more,
    );
    push();
  };
  const drawer = page.getByRole('region', { name: 'Transfers' });
  const item = (label) =>
    drawer.locator('.transfer').filter({ hasText: label });
  const toasts = page.getByTestId('toast-region');
  const file = (name) => ({
    name,
    mimeType: 'text/plain',
    buffer: Buffer.from('data'),
  });
  const leaving = () =>
    page.evaluate(() => {
      const event = new Event('beforeunload', { cancelable: true });
      window.dispatchEvent(event);
      return event.defaultPrevented;
    });
  await row('a.txt').waitFor();

  // Taken names ask; the queue is waited for; the folder is read again.
  const conflict = (path, replaceable = true) => ({
    path,
    kind: 'file',
    size: 1,
    replaceable,
  });
  plan = () => ({
    state: 'conflict',
    files: [0, 2],
    conflicts: [conflict('a.txt')],
    conflictsTotal: 1,
  });
  await page
    .getByTestId('upload-files')
    .setInputFiles([file('a.txt'), file('c.txt')]);
  const asked = page.getByRole('dialog', {
    name: `1 of 2 files already exists in ${HOME}`,
  });
  await asked.waitFor();
  assert.equal(puts.length, 0);
  await asked.getByRole('button', { name: 'Keep both' }).click();
  await until(() => puts.length === 3, 'both files are sent, the first twice');
  assert.deepEqual(puts, ['n1/0', 'n1/0', 'n1/1']);
  assert.deepEqual(actions.at(-1), {
    id: 'n1',
    action: 'decide',
    all: 'keepBoth',
  });
  assert.deepEqual(posts[0].entries, [
    { path: 'a.txt', kind: 'file', size: 4 },
    { path: 'c.txt', kind: 'file', size: 4 },
  ]);
  set('n1', { state: 'running', bytes: [2, 4], rate: 2, remaining: 1 });
  await item('a.txt')
    .getByText('2 bytes of 4 bytes · 2 bytes/s · 1 s left')
    .waitFor();
  const lists = ops('list').length;
  set('n1', { state: 'done' });
  await item('a.txt').getByText('Done', { exact: true }).waitFor();
  await until(
    () => ops('list').length === lists + 1,
    'the folder is read again',
  );
  await item('a.txt').getByRole('button', { name: 'Clear' }).click();
  await item('a.txt').waitFor({ state: 'detached' });

  // One answer for each name: what is skipped is not sent.
  plan = () => ({
    state: 'conflict',
    files: [0, 2],
    conflicts: [conflict('a.txt'), conflict('b.txt')],
    conflictsTotal: 2,
  });
  puts.length = 0;
  await page
    .getByTestId('upload-files')
    .setInputFiles([file('a.txt'), file('b.txt')]);
  const each = page.getByRole('dialog', { name: /2 of 2 files already exist/ });
  await each.getByLabel('Decide for each one').check();
  await each.getByLabel('Choice for b.txt').selectOption('replace');
  await each.getByRole('button', { name: 'Apply choices' }).click();
  await until(() => puts.length === 1, 'only the replaced file is sent');
  assert.deepEqual(puts, ['n2/1']);
  assert.deepEqual(actions.at(-1).files, {
    'a.txt': 'skip',
    'b.txt': 'replace',
  });
  set('n2', { state: 'done' });
  plan = () => ({});

  // A folder keeps its paths.
  const scratch = await mkdtemp(join(tmpdir(), 'rs-termix-files-'));
  try {
    await mkdir(join(scratch, 'site', 'css'), { recursive: true });
    await writeFile(join(scratch, 'site', 'css', 'a.css'), 'data');
    await page
      .getByTestId('upload-folder')
      .setInputFiles(join(scratch, 'site'));
    await until(() => posts.length === 3, 'the folder is planned');
  } finally {
    await rm(scratch, { recursive: true, force: true });
  }
  assert.deepEqual(posts[2].entries, [
    { path: 'site', kind: 'folder', size: 0 },
    { path: 'site/css', kind: 'folder', size: 0 },
    { path: 'site/css/a.css', kind: 'file', size: 4 },
  ]);
  set('n3', { state: 'done' });

  // A drop names its folder, and a folder row is its own target.
  const data = await page.evaluateHandle(() => {
    const data = new DataTransfer();
    data.items.add(new File(['data'], 'dropped.txt'));
    return data;
  });
  await row('a.txt').dispatchEvent('dragover', { dataTransfer: data });
  await manager.getByText('Drop to upload to tester').waitFor();
  await row('documents').dispatchEvent('dragover', { dataTransfer: data });
  await manager.getByText('Drop to upload to documents').waitFor();
  assert.equal(await row('documents').locator('.over').count(), 1);
  await row('documents').dispatchEvent('drop', { dataTransfer: data });
  await until(() => posts.length === 4, 'the drop is planned');
  assert.equal(posts[3].folder, `${HOME}/documents`);
  assert.equal(await manager.locator('.drop').count(), 0);
  set('n4', { state: 'done' });

  // Dragging rows moves them; a taken name asks, and Replace sends what was seen.
  await row('a.txt').dragTo(row('documents'));
  await toasts.getByText('Moved 1 item to documents.').waitFor();
  assert.deepEqual(ops('move')[0], {
    action: 'move',
    paths: [`${HOME}/a.txt`],
    folder: `${HOME}/documents`,
  });
  await row('b.txt').click({ modifiers: ['Control'] });
  await button('Move…').click();
  const picker = page.getByRole('dialog', { name: 'Move 1 item' });
  const here = picker.getByRole('button', { name: 'Move here' });
  assert.equal(await here.getAttribute('aria-disabled'), 'true');
  await picker.getByRole('option', { name: 'documents' }).click();
  await picker.getByText('No folders in here.').waitFor();
  await here.click();
  const taken = page.getByRole('dialog', { name: /already exists in/ });
  await taken.getByRole('button', { name: 'Replace', exact: true }).click();
  await until(() => ops('move').at(-1).decisions, 'the answer is sent');
  assert.deepEqual(ops('move').at(-1).decisions, {
    [`${HOME}/b.txt`]: { size: 7, modified: 1700000000 },
  });

  // A download waits for its place and is handed to the browser.
  await row('a.txt').click({ button: 'right' });
  const download = page.waitForEvent('download');
  await page.getByRole('menuitem', { name: 'Download' }).click();
  await download;
  assert.deepEqual(posts.at(-1).paths, [`${HOME}/a.txt`]);
  assert.equal(actions.filter((a) => a.action === 'ticket').length, 2);

  // A short body, a request that still runs, a lost connection: sent again.
  for (const failure of [[400, 'other'], [409, 'transfer-closed'], [0]]) {
    puts.length = 0;
    fails = [failure];
    await page.getByTestId('upload-files').setInputFiles([file('f.txt')]);
    await until(() => puts.length === 2, `sent again after ${failure}`);
    assert.equal(puts[0], puts[1]);
    set(`n${created}`, { state: 'done' });
  }

  // A row of another page: kept copies are not offered for removal.
  state.rows = [
    transferRow({
      id: 'other',
      label: 'other\u202e.bin',
      state: 'failed',
      error: { error: 'Synthetic fail\u202eure', code: 'other' },
      skipped: [{ path: 'x\u202ey', reason: 'kept: it is a \u202elink' }],
      skippedTotal: 3,
      leftover: ['/tmp/x.part'],
      kept: ['/srv/original.bak'],
    }),
  ];
  push();
  const other = item('other.bin');
  await other.getByText('Synthetic failure').waitFor();
  await other
    .getByText('The only good copy of a file is kept at /srv/original.bak')
    .waitFor();
  assert.equal(await other.getByRole('button', { name: 'Retry' }).count(), 0);
  await other.getByRole('button', { name: 'Show skipped' }).click();
  await other.getByText('xy: kept: it is a link').waitFor();
  await other.getByText('and 2 more').waitFor();
  await other.getByRole('button', { name: 'Remove partial file' }).click();
  await until(() => actions.at(-1).action === 'cleanup', 'cleanup');

  // While an upload runs the page warns, and closing the tab does not end it.
  puts.length = 0;
  let release;
  hold = new Promise((done) => (release = done));
  await page
    .getByTestId('upload-files')
    .setInputFiles([file('d.txt'), file('e.txt')]);
  await until(() => puts.length === 1, 'the first file is under way');
  assert.equal(await leaving(), true);
  const id = `n${created}`;
  await closeButton(page, 'Files · Files test').click();
  // The status bar still shows it, and leads to where it is listed.
  set(id, { state: 'running', bytes: [2, 8] });
  const entry1 = page
    .locator('.status-bar')
    .getByRole('button', { name: '1 transfer · 25%', exact: true });
  await entry1.waitFor({ timeout: 3000 });
  await entry1.click();
  await item('d.txt').waitFor();
  release();
  await until(() => puts.length === 2, 'the second file follows');
  await until(async () => !(await leaving()), 'all is sent');

  // Retry sends the same again, in place of the old row.
  await hostAction(page, 'Files test', 'Files');
  await row('a.txt').waitFor();
  set(id, { state: 'failed' });
  const before = posts.length;
  await item('d.txt').getByRole('button', { name: 'Retry' }).click();
  await until(() => posts.length === before + 1, 'planned again');
  assert.deepEqual(posts.at(-1), posts.at(-2));
  assert.ok(actions.some((a) => a.id === id && a.action === 'clear'));
  await item('d.txt').getByRole('button', { name: 'Cancel' }).click();
  await item('d.txt').getByText('Cancelled', { exact: true }).waitFor();

  // An edited profile leaves its Files tab behind; the queue is still reached.
  hold = new Promise((done) => (release = done));
  puts.length = 0;
  await page.getByTestId('upload-files').setInputFiles([file('g.txt')]);
  await until(() => puts.length === 1, 'the file is under way');
  set(`n${created}`, { state: 'running', bytes: [2, 4] });
  await hostAction(page, 'Files test', 'Edit');
  await page.locator('[id$="-host-port"]').fill('2222');
  await page.locator('[id$="-host-port"]').press('Enter');
  await toasts.getByText('Host updated.').waitFor();
  await page
    .locator('.status-bar')
    .getByRole('button', { name: '1 transfer · 50%', exact: true })
    .click();
  await item('g.txt').waitFor({ timeout: 3000 });
  release();
  await page.close();
}

// A large file is handed to the browser whole and never read by the page.
async function largeUploadCheck() {
  const SIZE = 300 * 1024 * 1024;
  let sent = 0;
  const test = await mocked(
    async (op) => {
      const [body] = listing(op.path ?? '/', []);
      body.home = '/';
      return [body];
    },
    async (route, path, state) => {
      if (route.request().method() === 'PUT') {
        sent++;
        return route.fulfill({ status: 204 });
      }
      const row = transferRow({ id: 'big', folder: '/' });
      state.rows = [row];
      return route.fulfill({ json: row });
    },
  );
  const { page, manager } = test;
  await manager.getByText(/This folder is empty/).waitFor();
  await page.evaluate(() => {
    window.reads = 0;
    for (const name of ['arrayBuffer', 'text', 'bytes', 'stream', 'slice']) {
      const read = Blob.prototype[name];
      if (read)
        Blob.prototype[name] = function (...args) {
          window.reads++;
          return read.apply(this, args);
        };
    }
    for (const name of ['readAsArrayBuffer', 'readAsDataURL', 'readAsText']) {
      FileReader.prototype[name] = () => window.reads++;
    }
    const send = XMLHttpRequest.prototype.send;
    XMLHttpRequest.prototype.send = function (body) {
      window.body = [body instanceof File, body?.size];
      send.call(this, body);
    };
  });
  const session = await page.context().newCDPSession(page);
  await session.send('Performance.enable');
  const heap = async () => {
    await session.send('HeapProfiler.collectGarbage');
    const { metrics } = await session.send('Performance.getMetrics');
    return metrics.find((m) => m.name === 'JSHeapUsedSize').value;
  };
  const scratch = await mkdtemp(join(tmpdir(), 'rs-termix-files-'));
  try {
    const big = join(scratch, 'big.bin');
    await writeFile(big, '');
    await truncate(big, SIZE);
    const before = await heap();
    await page.getByTestId('upload-files').setInputFiles(big);
    await until(() => sent === 1, 'the file is sent');
    assert.ok((await heap()) - before < 20 * 1024 * 1024, 'page memory');
  } finally {
    await rm(scratch, { recursive: true, force: true });
  }
  assert.deepEqual(await page.evaluate(() => [window.reads, window.body]), [
    0,
    [true, SIZE],
  ]);
  await page.close();
}

// Delete and permissions: counted, reviewed, then approved with the ticket.
async function removalChecks() {
  const HOME = '/home/tester';
  const posts = [],
    actions = [];
  let hold;
  const test = await mocked(
    async (op) => {
      if (op.action === 'chmod')
        return [{ changed: op.paths, failed: [] }, 200];
      const [body] = listing(op.path ?? HOME, [
        entry('documents', { kind: 'folder', mode: 0o755 }),
        entry('a.txt', { mode: 0o644 }),
        entry('b.txt', { mode: 0o600 }),
      ]);
      if (op.action === 'open') body.home = HOME;
      return [body];
    },
    async (route, path, state, push) => {
      const body = route.request().postDataJSON();
      const id = path.split('/')[4];
      if (!id) {
        posts.push(body);
        const row = transferRow({
          id: `d${posts.length}`,
          kind: body.kind,
          state: 'checking',
          files: [0, 3],
          current: `${HOME}/documents`,
        });
        state.rows.push(row);
        return route.fulfill({ json: row });
      }
      actions.push({ id, ...body });
      const row = state.rows.find((r) => r.id === id);
      if (body.action === 'approve') {
        await hold;
        if (row.error) return route.fulfill({ status: 409, json: row.error });
        row.state = 'running';
      }
      if (body.action === 'cancel' && row.state !== 'failed')
        row.state = 'cancelled';
      if (body.action === 'clear')
        state.rows = state.rows.filter((r) => r !== row);
      await route.fulfill({ json: row });
      push();
    },
  );
  const { page, state, push, row, button, ops } = test;
  const set = (id, more) => {
    Object.assign(
      state.rows.find((r) => r.id === id),
      more,
    );
    push();
  };
  // A renewed review is counted behind the dialog that is open.
  const counted = async (n, digest = 'g1', renewed = false, more = {}) => {
    await until(() => posts.length === n, `plan ${n}`);
    if (!renewed) await page.getByText('Checking… 3 items found').waitFor();
    set(`d${n}`, {
      state: 'review',
      review: {
        ticket: `k${n}`,
        digest,
        files: 2,
        folders: 1,
        links: 0,
        bytes: 8,
        sample: [`${HOME}/documents`, `${HOME}/x\u202ey`],
        ...more,
      },
    });
  };
  const expire = (id) =>
    set(id, {
      state: 'failed',
      error: { error: 'Synthetic old review', code: 'review-expired' },
    });
  const approved = () => actions.filter((a) => a.action === 'approve');
  await row('a.txt').waitFor();
  // A row that the filter hides is not acted on.
  await row('a.txt').click();
  await page.keyboard.press('/');
  await page.getByLabel('Filter this folder').fill('zzz');
  await page.keyboard.press('Enter');
  await page.keyboard.press('Delete');
  await page.keyboard.press('F2');
  assert.equal(await page.getByRole('dialog').count(), 0);
  assert.equal(posts.length, 0);
  await button('Clear filter').click();
  assert.equal(await page.getByLabel('New name').count(), 0);
  const choose = async () => {
    await row('documents').click({ modifiers: ['Control'] });
    await row('a.txt').click({ modifiers: ['Control'] });
  };
  await choose();
  await page.keyboard.press('Delete');
  await counted(1);
  assert.deepEqual(posts[0].paths, [`${HOME}/documents`, `${HOME}/a.txt`]);
  assert.equal(posts[0].kind, 'delete');
  const asked = page.getByRole('dialog', {
    name: 'Delete 1 folder and 1 file?',
  });
  await asked.getByText(/including everything in documents/).waitFor();
  await asked.getByText(`${HOME}/xy`, { exact: true }).waitFor();
  const cancel = asked.getByRole('button', { name: 'Cancel' });
  await until(
    () => cancel.evaluate((el) => el === document.activeElement),
    'focus on Cancel',
  );
  await page.keyboard.press('Enter');
  await asked.waitFor({ state: 'hidden' });
  await until(() => actions.at(-1)?.action === 'clear', 'cancelled, cleared');
  assert.equal(approved().length, 0, 'Enter does not confirm');

  const confirm = () =>
    asked.getByRole('button', { name: 'Delete 3 items' }).click();
  await page.keyboard.press('Delete');
  await counted(2);
  // While the approval is under way there is no cancelling it.
  let release;
  hold = new Promise((done) => (release = done));
  await confirm();
  await until(() => approved().length === 1, 'the approval is sent');
  assert.equal(await cancel.isDisabled(), true);
  await page.keyboard.press('Escape');
  assert.ok(await asked.isVisible());
  release();
  await asked.waitFor({ state: 'hidden' });
  assert.deepEqual(approved(), [{ id: 'd2', action: 'approve', ticket: 'k2' }]);
  set('d2', {
    state: 'done',
    skipped: [{ path: 'a', reason: 'kept: it is a link' }],
    skippedTotal: 1,
  });
  await page.getByText('Done · 1 item was kept').waitFor();

  // Too old and the same list: counted again, and the click goes through.
  await button('Clear selection').click();
  await choose();
  await page.keyboard.press('Delete');
  await counted(3);
  await asked.waitFor();
  expire('d3');
  await confirm();
  await counted(4, 'g1', true);
  await until(() => approved().length === 2, 'approved with the new ticket');
  assert.equal(approved()[1].ticket, 'k4');
  await asked.waitFor({ state: 'hidden' });

  // A different list needs a new click.
  await page.keyboard.press('Delete');
  await counted(5);
  await asked.waitFor();
  expire('d5');
  await confirm();
  await counted(6, 'g2', true, {
    files: 40,
    sample: [`${HOME}/documents`, `${HOME}/extra`],
  });
  await asked.getByText('The list changed since you opened it.').waitFor();
  await asked.getByText(/2 → 40 files · 1 folder/).waitFor();
  await asked
    .getByRole('listitem')
    .filter({ hasText: `${HOME}/extra (new)` })
    .waitFor();
  assert.equal(await asked.getByText('(new)').count(), 1);
  assert.equal(approved().length, 2);
  await asked.getByRole('button', { name: 'Delete 41 items' }).click();
  await until(() => approved().length === 3, 'the second click');
  await asked.waitFor({ state: 'hidden' });

  // The grid: a mixed bit stays what each item has.
  await button('Clear selection').click();
  await row('a.txt').click({ modifiers: ['Control'] });
  await row('b.txt').click({ modifiers: ['Control'] });
  await button('Permissions…').click();
  const grid = page.getByRole('dialog', { name: 'Permissions for 2 items' });
  const box = (name) => grid.getByRole('checkbox', { name, exact: true });
  assert.ok(await box('Owner read').isChecked());
  assert.ok(await box('Group read').evaluate((el) => el.indeterminate));
  assert.equal(await grid.getByLabel('Octal').inputValue(), '');
  await box('Owner execute').check();
  await grid.getByRole('button', { name: 'Change permissions' }).click();
  await until(() => ops('chmod').length === 2, 'one call for each mode');
  assert.deepEqual(ops('chmod'), [
    { action: 'chmod', paths: [`${HOME}/a.txt`], mode: 0o744 },
    { action: 'chmod', paths: [`${HOME}/b.txt`], mode: 0o700 },
  ]);

  // Octal and grid are one value; everything inside is reviewed first.
  await row('documents').click({ button: 'right' });
  await page.getByRole('menuitem', { name: 'Permissions…' }).click();
  const one = page.getByRole('dialog', { name: 'Permissions for documents' });
  await one.getByLabel('Octal').fill('1750');
  assert.ok(await one.getByRole('checkbox', { name: 'Sticky' }).isChecked());
  assert.equal(
    await one.getByRole('checkbox', { name: 'Others read' }).isChecked(),
    false,
  );
  await one.getByLabel('Apply to everything inside').check();
  await one.getByRole('button', { name: 'Review changes…' }).click();
  await counted(7);
  assert.deepEqual(
    [posts[6].kind, posts[6].files, posts[6].folders],
    ['permissions', 0o644, 0o755],
  );
  const change = page.getByRole('dialog', {
    name: 'Change permissions of 2 files to 644 and 1 folder to 755?',
  });
  await change.getByRole('button', { name: 'Change permissions' }).click();
  await until(() => approved().length === 4, 'approved');
  await change.waitFor({ state: 'hidden' });

  // A renewal that fails: the next click counts again, with no old ticket.
  await row('a.txt').click();
  await page.keyboard.press('Delete');
  await counted(8);
  const single = page.getByRole('dialog', { name: 'Delete a.txt?' });
  const again = () =>
    single.getByRole('button', { name: 'Delete 3 items' }).click();
  await single.waitFor();
  expire('d8');
  await again();
  await until(() => posts.length === 9, 'counted again');
  set('d9', {
    state: 'failed',
    error: { error: 'Synthetic count lost', code: 'other' },
  });
  await single.getByText('Synthetic count lost').waitFor();
  await again();
  await counted(10, 'g1', true);
  await until(() => approved().length === 5, 'approved after a new count');
  assert.deepEqual(approved()[4], {
    id: 'd10',
    action: 'approve',
    ticket: 'k10',
  });
  await page.close();
}

// The runtime comes back without file access: a draft stays where it is.
async function lostAccessChecks() {
  let refused = false;
  const test = await mocked(
    async (op) => {
      if (op.action === 'readText')
        return [
          {
            path: '/real/a.txt',
            text: 'one\n',
            encoding: 'utf-8',
            newline: 'lf',
            writable: true,
            mode: 0o644,
            revision: 'r1',
          },
        ];
      if (op.action === 'saveText')
        return refused
          ? [{ error: 'Synthetic refused save', code: 'denied' }, 400]
          : [{ revision: 'saved' }];
      const [body] = listing(op.path ?? '/home/tester', [entry('a.txt')]);
      if (op.action === 'open') body.home = '/home/tester';
      return [body];
    },
    async () => {},
  );
  const { page, row, ops } = test;
  const editor = page.getByRole('region', { name: 'Editor' });
  const text = editor.getByRole('textbox', { name: 'File contents' });
  const save = editor.getByRole('button', { name: 'Save', exact: true });
  await row('a.txt').dblclick();
  await text.fill('typed and not saved\n');
  const runtime = { version: 'test', uptimeSeconds: 0, aiConfigured: false };
  await restartRuntime(page, { ...runtime, terminalEnabled: false });
  await editor
    .getByText(/Nothing can be saved until/)
    .waitFor({ timeout: 5000 })
    .catch(() => assert.fail('A7: the draft is gone with the access'));
  assert.equal(await text.inputValue(), 'typed and not saved\n');
  assert.equal(await save.getAttribute('aria-disabled'), 'true');
  assert.match(
    await save.evaluate(
      (e) =>
        document.getElementById(e.getAttribute('aria-describedby'))
          ?.textContent ?? '',
    ),
    /Terminal access is off/,
  );
  await page.evaluate(() => {
    navigator.clipboard.writeText = async (value) => (window.copied = value);
  });
  await editor.getByRole('button', { name: 'Copy text' }).click();
  assert.equal(
    await page.evaluate(() => window.copied),
    'typed and not saved\n',
  );
  await page.keyboard.press('Control+s');
  assert.equal(ops('saveText').length, 0);
  await restartRuntime(page, { ...runtime, terminalEnabled: true });
  await editor
    .getByText(/Nothing can be saved until/)
    .waitFor({ state: 'hidden' });
  assert.equal(await text.inputValue(), 'typed and not saved\n');
  await save.click();
  await until(() => ops('saveText').length === 1, 'saved after the return');
  assert.equal(ops('saveText')[0].text, 'typed and not saved\n');
  // What a failed save offers says why it does nothing without access.
  refused = true;
  await text.fill('typed again\n');
  await save.click();
  await editor.getByText('Synthetic refused save').waitFor();
  await editor.getByRole('button', { name: 'Save a copy…' }).click();
  const copy = page.getByRole('dialog', { name: 'Save a copy' });
  await copy.waitFor();
  await restartRuntime(page, { ...runtime, terminalEnabled: false }, true);
  await editor.getByText(/Nothing can be saved until/).waitFor();
  const blocked = async (button) =>
    assert.equal(
      await button.getAttribute('aria-disabled'),
      'true',
      `R2: "${await button.innerText()}" looks usable and does nothing`,
    );
  await blocked(copy.getByRole('button', { name: 'Save copy' }));
  await copy.getByRole('button', { name: 'Cancel' }).click();
  await blocked(editor.getByRole('button', { name: 'Retry' }));
  await blocked(editor.getByRole('button', { name: 'Save a copy…' }));
  assert.equal(ops('saveText').length, 2);
  await page.close();
}

async function editorChecks() {
  const HOME = '/home/tester';
  const files = {
    'a.txt': { newline: 'crlf', writable: true },
    'mixed.txt': { newline: 'mixed', writable: true },
    'locked.txt': { newline: 'lf', writable: false },
  };
  let revision = 'r1',
    refusal;
  const test = await mocked(
    async (op) => {
      if (op.action === 'readText') {
        const name = op.path.split('/').pop();
        if (name === 'huge.bin')
          return [{ error: 'Synthetic too large', code: 'too-large' }, 400];
        return [
          {
            path: `/real/${name}`,
            text: 'one\ntwo\n',
            encoding: 'utf-8',
            mode: 0o644,
            revision,
            ...files[name],
          },
        ];
      }
      if (op.action === 'saveText') {
        if (refusal) {
          const [code, status] = refusal;
          refusal = undefined;
          return [{ error: `Synthetic ${code}`, code }, status];
        }
        return [{ revision: 'saved' }];
      }
      const [body] = listing(op.path ?? HOME, [
        ...Object.keys(files).map((name) => entry(name)),
        entry('huge.bin', { size: 2 ** 30 }),
      ]);
      if (op.action === 'open') body.home = HOME;
      return [body];
    },
    async () => {},
  );
  const { page, manager, row, button, ops } = test;
  const editor = page.getByRole('region', { name: 'Editor' });
  const text = editor.getByRole('textbox', { name: 'File contents' });
  const save = editor.getByRole('button', { name: 'Save', exact: true });
  const close = editor.getByRole('button', { name: 'Close', exact: true });
  const saves = () => ops('saveText');
  const leaving = () =>
    page.evaluate(() => {
      const event = new Event('beforeunload', { cancelable: true });
      window.dispatchEvent(event);
      return event.defaultPrevented;
    });

  await row('a.txt').dblclick();
  await editor.getByText('/real/a.txt').waitFor();
  await editor.getByText('CRLF', { exact: true }).waitFor();
  // A file dropped on the editor must not replace the page.
  assert.ok(
    await editor.evaluate((el) => {
      const data = new DataTransfer();
      data.items.add(new File(['x'], 'x.txt'));
      const event = new DragEvent('dragover', {
        bubbles: true,
        cancelable: true,
        dataTransfer: data,
      });
      el.dispatchEvent(event);
      return event.defaultPrevented;
    }),
  );
  assert.equal(await save.isDisabled(), true);
  await text.fill('draft\n');
  await until(leaving, 'a draft warns before leaving');
  await page.keyboard.press('Control+s');
  await until(() => saves().length === 1, 'saved');
  assert.deepEqual(saves()[0], {
    action: 'saveText',
    path: '/real/a.txt',
    text: 'draft\n',
    revision: 'r1',
    newline: 'crlf',
    encoding: 'utf-8',
  });
  await until(() => save.isDisabled(), 'nothing left to save');

  // Changed on the server: nothing is overwritten without a second click.
  await text.fill('mine\n');
  refusal = ['file-changed', 409];
  revision = 'r9';
  await save.click();
  const changed = page.getByRole('dialog', {
    name: 'This file changed on the server after you opened it.',
  });
  await changed.getByRole('button', { name: 'Overwrite' }).click();
  await until(() => saves().length === 3, 'overwritten');
  assert.equal(saves()[2].revision, 'r9');
  assert.equal(saves()[2].text, 'mine\n');

  // A failed save keeps the draft, which can go to a copy.
  await text.fill('kept\n');
  refusal = ['permission-denied', 403];
  await save.click();
  await editor.getByText('Synthetic permission-denied').waitFor();
  assert.equal(await text.inputValue(), 'kept\n');
  await editor.getByRole('button', { name: 'Save a copy…' }).click();
  const copy = page.getByRole('dialog', { name: 'Save a copy' });
  refusal = ['exists', 409];
  await copy.getByRole('button', { name: 'Save copy' }).click();
  await copy.getByText('A file named a (copy).txt already exists.').waitFor();
  await copy.getByRole('button', { name: 'Save copy' }).click();
  await editor.getByText('/real/a (copy).txt').waitFor();
  assert.equal(saves().at(-1).revision, '');

  // Closing a draft asks.
  await text.fill('thrown away\n');
  await close.click();
  const discard = page.getByRole('dialog', {
    name: 'Discard changes to a (copy).txt?',
  });
  await discard.getByRole('button', { name: 'Keep editing' }).click();
  assert.equal(await text.inputValue(), 'thrown away\n');
  await close.click();
  await discard.getByRole('button', { name: 'Discard changes' }).click();
  await editor.waitFor({ state: 'detached' });
  assert.equal(await leaving(), false);

  // Mixed line ends need a choice; a file that cannot be changed says so.
  await row('mixed.txt').dblclick();
  await text.fill('x\n');
  assert.equal(await save.getAttribute('aria-disabled'), 'true');
  await editor.getByLabel('Line ends').selectOption('lf');
  await save.click();
  await until(() => saves().at(-1).newline === 'lf', 'the chosen line ends');
  await until(() => save.isDisabled(), 'saved');
  await close.click();
  await row('locked.txt').dblclick();
  await editor.getByText('You cannot change this file as tester.').waitFor();
  assert.equal(await text.getAttribute('readonly'), '');
  await close.click();
  await row('huge.bin').dblclick();
  await manager.getByText(/Synthetic too large/).waitFor();
  await manager
    .getByRole('button', { name: 'Download', exact: true })
    .waitFor();
  assert.equal(await editor.count(), 0);

  // Closing the tab of a draft asks too, however it is closed.
  const tab = (name) => page.getByRole('tab', { name, exact: true });
  const filesTab = tab('Files · Files test');
  const unsaved = page.getByRole('dialog', {
    name: 'Discard unsaved changes?',
  });
  const answer = async (name) => {
    await unsaved.getByRole('button', { name, exact: true }).click();
    await unsaved.waitFor({ state: 'hidden' });
  };
  await row('a.txt').dblclick();
  await text.fill('unsaved\n');
  await closeButton(page, 'Files · Files test').click();
  await unsaved.waitFor();
  assert.ok(
    await unsaved
      .getByRole('button', { name: 'Keep editing' })
      .evaluate((el) => el === document.activeElement),
    'the safe button has the focus',
  );
  await answer('Keep editing');
  assert.equal(await text.inputValue(), 'unsaved\n');
  await filesTab.press('Delete');
  await answer('Keep editing');
  await closeButton(page, 'Files · Files test').click();
  await answer('Discard changes');
  await filesTab.waitFor({ state: 'detached' });
  assert.equal(await leaving(), false);

  // Close others shows the tab it asks about, and keeping it stops the rest.
  await hostAction(page, 'Files test', 'Files');
  await button('Folder actions').click();
  await page.getByRole('menuitem', { name: 'Open scripts here' }).click();
  await filesTab.click();
  await row('a.txt').dblclick();
  await text.fill('again\n');
  const closeOthers = async () => {
    await tab('Dashboard').click({ button: 'right' });
    await page.getByRole('menuitem', { name: 'Close others' }).click();
  };
  await closeOthers();
  await unsaved.waitFor();
  assert.equal(await filesTab.getAttribute('aria-selected'), 'true');
  await answer('Keep editing');
  assert.equal(await text.inputValue(), 'again\n');
  assert.equal(await tab('Scripts · Files test').count(), 1);
  await closeOthers();
  await answer('Discard changes');
  await filesTab.waitFor({ state: 'detached' });
  await tab('Scripts · Files test').waitFor({ state: 'detached' });

  // A clean tab closes without a question.
  await hostAction(page, 'Files test', 'Files');
  await row('a.txt').waitFor();
  await closeButton(page, 'Files · Files test').click();
  await filesTab.waitFor({ state: 'detached' });
  assert.equal(await unsaved.count(), 0);
  await page.close();
}
