// Compares the size of the built web app with its budget.
//
//   node scripts/check-bundle.mjs [DIST] [--limits FILE] [--strict]
//
// Counts what index.html loads at once; lazy chunks are listed, not counted.
// The budget only fails the run with --strict, which CI adds when it binds.
// Until then the "bundle" entry of apps/web/tests/perf-limits.json is the
// limit, if there is one: { "bundle": { "js": bytes, "css": bytes } }, gzip.
import { existsSync, readFileSync, readdirSync } from 'node:fs';
import { join, relative, resolve, sep } from 'node:path';
import { parseArgs } from 'node:util';
import { fileURLToPath } from 'node:url';
import { gzipSync } from 'node:zlib';

const BUDGET = { js: 75_000, css: 12_000 };
const web = fileURLToPath(new URL('../apps/web/', import.meta.url));

class BundleError extends Error {}

function entryFiles(dist) {
  const page = join(dist, 'index.html');
  if (!existsSync(page))
    throw new BundleError(`${page} is missing. Build the web app first.`);
  const html = readFileSync(page, 'utf8');
  const files = new Set();
  for (const [tag] of html.matchAll(/<(?:script|link)\b[^>]*>/g)) {
    const url = tag.match(/\b(?:src|href)="([^"]+)"/)?.[1];
    const type = url && /\.(js|css)$/.exec(url)?.[1];
    if (!type) continue;
    const file = resolve(dist, `.${sep}${url.replace(/^\/+/, '')}`);
    if (relative(dist, file).startsWith('..') || !existsSync(file))
      throw new BundleError('index.html names a file that was not built.');
    files.add(file);
  }
  return files;
}

function readLimits(file, given) {
  if (!existsSync(file)) {
    if (given) throw new BundleError(`${file} is missing.`);
    return undefined;
  }
  let limits;
  try {
    limits = JSON.parse(readFileSync(file, 'utf8')).bundle;
  } catch {
    throw new BundleError(`${file} is not valid JSON.`);
  }
  if (limits === undefined) return undefined;
  for (const type of ['js', 'css'])
    if (!Number.isSafeInteger(limits?.[type]) || limits[type] <= 0)
      throw new BundleError(`${file}: bundle.${type} must be a size in bytes.`);
  return limits;
}

const kb = (bytes) => `${(bytes / 1000).toFixed(1)} KB`;

function main() {
  const { values, positionals } = parseArgs({
    allowPositionals: true,
    options: { limits: { type: 'string' }, strict: { type: 'boolean' } },
  });
  const dist = resolve(positionals[0] ?? join(web, 'dist'));
  const entries = entryFiles(dist);
  const limits = readLimits(
    values.limits ?? join(web, 'tests/perf-limits.json'),
    values.limits !== undefined,
  );

  const sizes = { js: 0, css: 0 };
  const rows = [];
  for (const name of readdirSync(dist, { recursive: true }).sort()) {
    const type = /\.(js|css)$/.exec(name)?.[1];
    if (!type) continue;
    const content = readFileSync(join(dist, name));
    const gzip = gzipSync(content, { level: 9 }).length;
    const first = entries.has(join(dist, name));
    if (first) sizes[type] += gzip;
    rows.push([first ? 'main' : 'lazy', name, content.length, gzip]);
  }
  if (!sizes.js || !sizes.css)
    throw new BundleError('index.html loads no script or no style sheet.');
  for (const [when, name, size, gzip] of rows)
    console.log(
      `${when}  ${kb(size).padStart(9)}  ${kb(gzip).padStart(9)} gzip  ${name}`,
    );

  let failed = false;
  for (const type of ['js', 'css']) {
    const size = sizes[type];
    const parts = [`Main ${type.toUpperCase()}: ${kb(size)} gzip`];
    if (limits) {
      const over = size > limits[type];
      failed ||= over;
      parts.push(
        `${over ? 'OVER' : 'within'} the limit of ${kb(limits[type])}`,
      );
    }
    const over = size > BUDGET[type];
    if (values.strict) failed ||= over;
    parts.push(
      `${over ? 'over' : 'within'} the budget of ${kb(BUDGET[type])}` +
        (over && !values.strict ? ' (reported only)' : ''),
    );
    console.log(parts.join(', '));
  }
  return failed ? 1 : 0;
}

try {
  process.exitCode = main();
} catch (error) {
  // A mistake in the arguments or the build, not in this script.
  if (!(error instanceof BundleError) && !error.code?.startsWith('ERR_PARSE'))
    throw error;
  console.error(error.message);
  process.exitCode = 2;
}
