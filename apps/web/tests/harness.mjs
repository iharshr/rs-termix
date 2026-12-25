import { chromium } from 'playwright-core';
import { spawn } from 'node:child_process';
import { mkdtemp, rm, mkdir } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import { join, resolve } from 'node:path';
import assert from 'node:assert/strict';

export async function launchApp({
  terminal = false,
  projects = false,
  sync = false,
  isolatedHome = false,
  engine,
} = {}) {
  const scratch = await mkdtemp(join(tmpdir(), 'rs-termix-browser-'));
  const server = spawn(
    process.env.RS_TERMIX_BINARY || resolve('../../target/debug/rs-termix'),
    [
      '--db',
      join(scratch, 'test.db'),
      'serve',
      ...(engine ? ['--ssh-engine', engine] : []),
      '--port',
      '0',
      ...(terminal ? ['--enable-terminal'] : []),
      ...(projects ? ['--enable-projects'] : []),
      ...(sync ? ['--enable-sync'] : []),
    ],
    {
      env:
        projects || sync || isolatedHome
          ? {
              PATH: process.env.PATH,
              HOME: scratch,
              LANG: 'C.UTF-8',
              TMPDIR: scratch,
            }
          : { ...process.env, RS_TERMIX_AI_API_KEY: '' },
      stdio: ['ignore', 'ignore', 'pipe'],
    },
  );
  let browser;
  const close = async () => {
    await browser?.close();
    if (server.exitCode === null && server.signalCode === null) {
      let timer;
      const stopped = new Promise((done) => server.once('exit', done));
      server.kill('SIGTERM');
      await Promise.race([
        stopped,
        new Promise((done) => {
          timer = setTimeout(done, 3000);
          timer.unref();
        }),
      ]);
      clearTimeout(timer);
      if (server.exitCode === null && server.signalCode === null) {
        server.kill('SIGKILL');
        await stopped;
      }
    }
    await rm(scratch, { recursive: true, force: true });
  };
  try {
    const url = await new Promise((done, reject) => {
      let logs = '';
      const timeout = setTimeout(
        () => reject(new Error('Runtime startup timed out')),
        10000,
      );
      server.on('error', (error) => {
        clearTimeout(timeout);
        reject(error);
      });
      server.on('exit', () => {
        clearTimeout(timeout);
        reject(new Error('Runtime exited before startup'));
      });
      server.stderr.on('data', (chunk) => {
        logs += chunk;
        const match = logs.match(/http:\/\/127\.0\.0\.1:\d+#token=[^\s]+/);
        if (match) {
          clearTimeout(timeout);
          done(match[0]);
        }
      });
    });
    const base = new URL(url).origin;
    const token = new URLSearchParams(new URL(url).hash.slice(1)).get('token');
    assert(token, 'Startup URL must include authorization');
    browser = await chromium.launch({
      executablePath: process.env.CHROME_PATH || '/usr/bin/google-chrome',
      headless: true,
      args: ['--no-sandbox', '--disable-dev-shm-usage'],
    });
    const context = await browser.newContext({
      viewport: { width: 1280, height: 900 },
    });
    const external = [],
      errors = [];
    await context.route('**/*', (route) => {
      if (new URL(route.request().url()).origin !== base) {
        external.push(route.request().url());
        return route.abort();
      }
      return route.continue();
    });
    const page = await context.newPage();
    page.on('pageerror', (error) => errors.push(error.message));
    page.on('websocket', (socket) => {
      if (
        socket.url().replace(/^ws/, 'http').split('/').slice(0, 3).join('/') !==
        base
      )
        external.push(socket.url());
    });
    const api = async (path, method = 'GET', data) =>
      context.request.fetch(base + path, {
        method,
        headers: {
          Authorization: `Bearer ${token}`,
          Origin: base,
          'X-Rs-Termix-Request': '1',
        },
        ...(data === undefined ? {} : { data }),
      });
    const screenshot = async (name) => {
      if (!process.env.RS_TERMIX_SCREENSHOTS) return;
      await mkdir(process.env.RS_TERMIX_SCREENSHOTS, { recursive: true });
      await page.screenshot({
        path: join(process.env.RS_TERMIX_SCREENSHOTS, `${name}.png`),
        fullPage: true,
      });
    };
    return {
      scratch,
      page,
      context,
      base,
      url,
      token,
      api,
      screenshot,
      close,
      assertClean() {
        assert.deepEqual(external, [], 'No external browser requests');
        assert.deepEqual(errors, [], 'No browser exceptions');
      },
    };
  } catch (error) {
    await close();
    throw error;
  }
}
export async function until(check, description = 'condition') {
  const deadline = Date.now() + 8000;
  while (!(await check())) {
    if (Date.now() > deadline)
      throw new Error(`Timed out waiting for ${description}`);
    await new Promise((done) => setTimeout(done, 25));
  }
}
export async function assertNoOverflow(page) {
  assert(
    await page.evaluate(
      () => document.documentElement.scrollWidth <= innerWidth,
    ),
    'Page must fit the viewport',
  );
}
