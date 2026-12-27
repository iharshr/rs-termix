// The parts of the kit without a component, and scripts/check-bundle.mjs.
import assert from 'node:assert/strict';
import { spawnSync } from 'node:child_process';
import {
  mkdir,
  mkdtemp,
  readFile,
  readdir,
  rm,
  writeFile,
} from 'node:fs/promises';
import { tmpdir } from 'node:os';
import { join, resolve } from 'node:path';

const press = (key, mods = '') => ({
  key,
  ctrlKey: mods.includes('c'),
  shiftKey: mods.includes('s'),
  altKey: mods.includes('a'),
  metaKey: mods.includes('m'),
});

export async function testLogic(server) {
  const load = (name) => server.ssrLoadModule(`/src/lib/${name}.ts`);

  // --- keys.ts
  const { match, label, actionIds, shortcuts } = await load('keys');
  const pc = (event, place) => match(event, place, false);
  const mac = (event, place) => match(event, place, true);
  assert.equal(pc(press('k', 'c'), 'page'), 'palette');
  assert.equal(pc(press('k', 'c'), 'field'), 'palette');
  assert.equal(pc(press('k', 'c'), 'terminal'), undefined, 'for the shell');
  assert.equal(pc(press('K', 'cs'), 'terminal'), 'palette');
  assert.equal(pc(press('k', 'ca'), 'page'), undefined, 'exact modifiers');
  assert.equal(mac(press('k', 'm'), 'terminal'), 'palette');
  assert.equal(mac(press('k', 'c'), 'page'), undefined);
  assert.equal(pc(press('L', 'cs'), 'terminal'), 'leave-terminal');
  assert.equal(mac(press('L', 'ms'), 'terminal'), 'leave-terminal');
  assert.equal(pc(press('F6'), 'terminal'), undefined);
  assert.equal(pc(press('F6'), 'field'), 'next-area');
  assert.equal(pc(press('F6', 's'), 'page'), 'previous-area');
  assert.equal(pc(press('F8'), 'terminal'), undefined);
  assert.equal(pc(press('c', 'c'), 'terminal'), undefined, 'interrupts');
  assert.equal(pc(press('C', 'cs'), 'terminal'), 'copy');
  assert.equal(pc(press('F10', 's'), 'terminal'), undefined);
  assert.equal(pc(press('F10', 's'), 'lists'), 'menu');
  // "/" is Shift+7 on a German keyboard, a bare key on a US one.
  for (const mods of ['', 's']) {
    assert.equal(pc(press('/', mods), 'page'), 'search');
    assert.equal(pc(press('/', mods), 'field'), undefined);
    assert.equal(pc(press('?', mods), 'page'), 'help');
  }
  // AltGr types characters, on Windows reported as Ctrl+Alt.
  assert.equal(
    pc({ ...press('k', 'c'), getModifierState: () => true }, 'page'),
    undefined,
  );
  assert.equal(pc({ ...press('/'), isComposing: true }, 'page'), undefined);
  for (const key of ['Escape', 'Tab', 'a', 'Enter'])
    assert.equal(pc(press(key), 'terminal'), undefined, `${key} stays`);
  assert.equal(label('leave-terminal', undefined, false), 'Ctrl+Shift+L');
  assert.equal(label('leave-terminal', undefined, true), 'Cmd+Shift+L');
  assert.equal(label('palette', 'terminal', false), 'Ctrl+Shift+K');
  assert.equal(label('palette', 'page', false), 'Ctrl+K');
  assert.equal(label('move-tab-left', undefined, true), 'Option+Left');
  // No chord means two things in one place.
  const places = ['terminal', 'field', 'page', 'tabs', 'lists'];
  const valid = {
    everywhere: places,
    terminal: ['terminal'],
    outside: places.slice(1),
    page: ['page', 'tabs', 'lists'],
    tabs: ['tabs'],
    lists: ['lists'],
  };
  for (const system of ['keys', 'mac']) {
    const seen = new Map();
    for (const id of actionIds)
      for (const chord of shortcuts[id][system] ?? shortcuts[id].keys)
        for (const key of [chord.key].flat())
          for (const shift of chord.shift === undefined
            ? [false, true]
            : [chord.shift])
            for (const place of valid[chord.scope ?? shortcuts[id].scope]) {
              const name = [place, key, shift, !!chord.mod, !!chord.alt].join();
              assert(!seen.has(name), `${id} and ${seen.get(name)}: ${name}`);
              seen.set(name, id);
              assert(!(chord.mod && chord.alt), `${id} is AltGr on Windows`);
            }
  }

  // --- window.ts
  const { fixedLayout, variableLayout, visibleRange, scrollFor } =
    await load('window');
  const fixed = fixedLayout(10000, 36);
  assert.equal(fixed.total, 360000);
  assert.deepEqual(visibleRange(fixed, 0, 360, 8), { start: 0, end: 18 });
  assert.deepEqual(visibleRange(fixed, 3600, 360, 8), { start: 92, end: 118 });
  assert.deepEqual(visibleRange(fixed, 3618, 360, 0), { start: 100, end: 111 });
  assert.deepEqual(visibleRange(fixed, 1e9, 360, 8), {
    start: 9991,
    end: 10000,
  });
  assert.deepEqual(visibleRange(fixedLayout(0, 36), 0, 360), {
    start: 0,
    end: 0,
  });
  const sizes = [10, 20, 30, 40];
  const variable = variableLayout(4, (i) => sizes[i]);
  assert.deepEqual([0, 1, 2, 3].map(variable.top), [0, 10, 30, 60]);
  assert.deepEqual(
    [0, 9, 10, 29, 30, 99, 500].map(variable.at),
    [0, 0, 1, 1, 2, 3, 3],
  );
  assert.equal(variable.resize(1, 25), 5);
  assert.equal(variable.total, 105);
  assert.deepEqual([0, 1, 2, 3].map(variable.top), [0, 10, 35, 65]);
  assert.equal(scrollFor(fixed, 5, 0, 360), 0, 'in sight');
  assert.equal(scrollFor(fixed, 10, 0, 360), 36);
  assert.equal(scrollFor(fixed, 2, 360, 360), 72);
  assert.equal(scrollFor(fixed, 100, 0, 360, 'center'), 3438);
  assert.equal(scrollFor(fixed, 9999, 0, 360, 'center'), 360000 - 360);

  // --- search.ts
  const { searchIndex, typeahead } = await load('search');
  const items = [
    { name: 'my-web', tag: 'prod' },
    { name: 'cobweb', tag: 'test' },
    { name: 'web-2', tag: 'prod', at: 1 },
    { name: 'web-1', tag: 'prod', at: 5 },
    { name: 'web-9', tag: 'prod', pinned: true },
    { name: 'db', tag: 'web' },
  ];
  const find = searchIndex(items, (item) => [item.name, item.tag], {
    pinned: (item) => !!item.pinned,
    recent: (item) => item.at,
  });
  const names = (query, limit) => find(query, limit).map((item) => item.name);
  assert.deepEqual(names('WEB'), [
    ...['web-9', 'web-1', 'web-2', 'my-web', 'cobweb', 'db'],
  ]);
  assert.deepEqual(names('web', 2), ['web-9', 'web-1']);
  assert.deepEqual(names('prod 2'), ['web-2']);
  assert.deepEqual(names('nothing'), []);
  assert.equal(names('').length, 6);
  const big = searchIndex(
    Array.from({ length: 10000 }, (_, i) => ({ name: `server-${i}` })),
    (item) => item.name,
  );
  big('warm');
  const start = performance.now();
  assert.equal(big('server-99', 50).length, 50);
  const took = performance.now() - start;
  assert(took < 50, `10,000 items took ${took} ms`);
  const jump = typeahead();
  const list = ['alpha', 'beta', 'bravo', 'bronze'];
  const go = (key, time, from) => jump.find(key, time, 4, from, (i) => list[i]);
  assert.equal(go('b', 0, 0), 1);
  assert.equal(go('r', 100, 1), 2);
  assert.equal(go('o', 200, 2), 3);
  assert.equal(jump.active(300), true);
  assert.equal(go('b', 1000, 3), 1, 'starts again, and goes round');
  assert.equal(go('b', 1100, 1), 2, 'the next with the same letter');
  assert.equal(go('x', 3000, 2), -1);

  // --- format.ts
  const format = await load('format');
  const en = 'en-US';
  assert.equal(format.bytes(0, en), '0 bytes');
  assert.equal(format.bytes(1, en), '1 byte');
  assert.equal(format.bytes(1023, en), '1,023 bytes');
  assert.equal(format.bytes(1536, en), '1.5 KiB');
  assert.equal(format.bytes(1536, 'de-DE'), '1,5 KiB');
  assert.equal(format.bytes(1024 * 1024 - 1, en), '1 MiB');
  assert.equal(format.bytes(812 * 1024 * 1024, en), '812 MiB');
  assert.equal(format.bytes(NaN), '—');
  assert.equal(format.duration(250), '250 ms');
  assert.equal(format.duration(125000), '2 min 5 s');
  assert.equal(format.duration(3600000), '1 h');
  assert.equal(format.duration(90061000), '1 d 1 h');
  assert.equal(format.duration(-1), '—');
  const now = Date.UTC(2026, 0, 31);
  const ago = (seconds) => format.relativeTime(now - seconds * 1000, now, en);
  assert.equal(ago(1), 'now');
  assert.equal(ago(30), '30 seconds ago');
  assert.equal(ago(300), '5 minutes ago');
  assert.equal(ago(7200), '2 hours ago');
  assert.equal(ago(86400), 'yesterday');
  assert.equal(ago(14 * 86400), '2 weeks ago');
  assert.match(ago(300 * 86400), /2025/);
  assert.equal(format.date(NaN), '—');
  // The name shows its real end, and nothing reaches a terminal or the log.
  assert.equal(format.plain('invoice\u202efdp.exe'), 'invoicefdp.exe');
  assert.equal(format.plain('a\x1b[31m\u200bb\r\nc\td'), 'a[31mb c d');
  assert.equal(format.plain('日本語 émoji 🙂'), '日本語 émoji 🙂');
  assert.equal(format.plain('x'.repeat(5000), 10), 'xxxxxxxxx…');

  await testClassNames();
  await testFileNames();
  await testBundle();
}

// A class inside a component must not be one that style.css has rules for.
async function testClassNames() {
  const css = await readFile('src/style.css', 'utf8');
  const global = new Set(
    [...css.matchAll(/\.([a-z][\w-]*)/g)].map((found) => found[1]),
  );
  for (const file of await readdir('src/lib')) {
    if (!file.endsWith('.svelte')) continue;
    const source = await readFile(join('src/lib', file), 'utf8');
    for (const [, names] of source.matchAll(/class="([^"{]*)"/g))
      for (const name of names.split(/\s+/))
        assert(!global.has(name), `${file}: .${name} is styled by style.css`);
    // Colours and type come from the tokens.
    const style = source.slice(source.indexOf('<style>'));
    assert.doesNotMatch(style, /#[0-9a-f]{3,8}\b/i, `${file}: a raw colour`);
    assert.doesNotMatch(style, /font-size:\s*[\d.]/, `${file}: a raw size`);
  }
}

// Windows and macOS ignore letter case, so './menu.svelte' (menu.svelte.ts)
// would load Menu.svelte there.
async function testFileNames() {
  const seen = new Map();
  for (const file of await readdir('src', { recursive: true })) {
    const key = file.replace(/(\.svelte)\.[tj]s$/i, '$1').toLowerCase();
    assert(
      !seen.has(key),
      `src/${file} and src/${seen.get(key)} differ only in letter case`,
    );
    seen.set(key, file);
  }
}

async function testBundle() {
  const script = resolve('../../scripts/check-bundle.mjs');
  const dist = await mkdtemp(join(tmpdir(), 'rs-termix-bundle-'));
  const run = (...args) =>
    spawnSync(process.execPath, [script, dist, ...args], { encoding: 'utf8' });
  try {
    assert.equal(run().status, 2, 'nothing was built');
    await mkdir(join(dist, 'assets'));
    await writeFile(
      join(dist, 'index.html'),
      '<script type="module" src="/assets/a.js"></script><link rel="stylesheet" href="/assets/a.css">',
    );
    assert.equal(run().status, 2, 'a file of the page is missing');
    await writeFile(join(dist, 'assets/a.js'), 'let a = 1;');
    await writeFile(join(dist, 'assets/a.css'), 'a{color:red}');
    await writeFile(join(dist, 'assets/lazy.js'), 'let lazy = 1;');
    const fine = run('--strict');
    assert.equal(fine.status, 0, fine.stderr);
    assert.match(fine.stdout, /lazy .*lazy\.js/);
    // More than the budget: reported, and an error only when it binds.
    const { randomBytes } = await import('node:crypto');
    await writeFile(join(dist, 'assets/a.js'), randomBytes(80000));
    const over = run();
    assert.equal(over.status, 0);
    assert.match(over.stdout, /Main JS: 80\.\d KB gzip.*over the budget/);
    assert.equal(run('--strict').status, 1);
    const limits = join(dist, 'limits.json');
    const limited = async (content) => {
      await writeFile(limits, content);
      return run('--limits', limits);
    };
    assert.equal(
      (await limited('{"bundle":{"js":90000,"css":900}}')).status,
      0,
    );
    assert.equal(
      (await limited('{"bundle":{"js":70000,"css":900}}')).status,
      1,
    );
    assert.equal((await limited('{"bundle":{"js":"x"}}')).status, 2);
    assert.equal((await limited('{')).status, 2);
    assert.equal(run('--unknown').status, 2);
  } finally {
    await rm(dist, { recursive: true, force: true });
  }
}
