// A runtime made of plain data for the Network suites. It opens no connection.
import { mkdir } from 'node:fs/promises';
import { chromium } from 'playwright-core';
import { createServer } from 'vite';
import assert from 'node:assert/strict';

export const VPN_OFF =
  'VPN is off for this server. Start it with serve --enable-vpn.';
const OLD_ACTIONS = ['connectVpn', 'connectSavedVpn', 'trust', 'forgetVpn'];

export const host = {
  id: 'host-1',
  name: 'web-1',
  address: 'ssh.invalid',
  username: 'tester',
  port: 22,
  folder: '',
  tags: [],
  pinned: false,
};
let last = 0;
export const tunnel = (name, extra = {}, spec = {}) => ({
  profile: {
    id: `tunnel-${++last}`,
    revision: 'r1',
    spec: {
      name,
      kind: 'local',
      host: {
        id: host.id,
        address: host.address,
        username: host.username,
        port: host.port,
      },
      listenPort: 15432,
      target: 'db.internal',
      targetPort: 5432,
      gateway: '',
      protocol: '',
      username: '',
      ...spec,
    },
  },
  review: `Synthetic route of ${name}\nOther users may reach it <unsafe>`,
  state: 'stopped',
  detail: '',
  canStart: true,
  running: false,
  savedPassword: false,
  savedPins: 0,
  ...extra,
});
export const vpnRow = (name, extra = {}, spec = {}) => ({
  ...tunnel(name, {}, {}),
  profile: {
    id: `vpn-${++last}`,
    revision: 'r1',
    spec: {
      name,
      kind: 'openconnect',
      host: null,
      listenPort: 0,
      target: '',
      targetPort: 0,
      gateway: 'vpn.invalid',
      protocol: 'gp',
      username: 'ada',
      ...spec,
    },
  },
  options: { reconnect: true, onLaunch: false },
  ...extra,
});
export const openvpn = (extra = {}) => ({
  remotes: [{ host: 'ovpn.invalid', port: 1194, proto: 'udp' }],
  needs: ['ca', 'cert', 'key'],
  password: true,
  routing: 'all',
  options: { 'remote-cert-tls': 'server' },
  ...extra,
});

export async function launchNetwork({ viewport } = {}) {
  const server = await createServer({ server: { host: '127.0.0.1', port: 0 } });
  await server.listen();
  const browser = await chromium.launch({
    executablePath: process.env.CHROME_PATH || '/usr/bin/google-chrome',
    headless: true,
    args: ['--no-sandbox', '--disable-dev-shm-usage'],
  });
  const close = async () => {
    await browser.close();
    await server.close();
  };
  try {
    const page = await browser.newPage({
      viewport: viewport ?? { width: 1280, height: 850 },
    });
    page.setDefaultTimeout(8000);
    page.setDefaultNavigationTimeout(30000);
    const errors = [],
      calls = [],
      polls = [];
    page.on('pageerror', (e) => errors.push(e.message));
    const state = {
      rows: [],
      hosts: [host],
      setup: { openvpn: null, openconnect: null },
      keyringLabel: 'OS keyring',
      keyringAvailable: true,
      desktopSignIn: false,
      unreadable: 0,
      /** The status of the one VPN that is not off. */
      vpn: null,
      prompts: [],
      generation: 0,
      answers: [],
      /** By action: replies of the next requests, { status, json }. */
      next: {},
      importVpn: () => assert.fail('No import expected'),
      /** Waits before the list is sent, to test late replies. */
      hold: null,
    };
    const status = (row, stage, extra = {}) =>
      (state.vpn = {
        id: row.profile.id,
        name: row.profile.spec.name,
        stage,
        attempt: 0,
        asking: false,
        ...extra,
      });
    const listing = () => ({
      rows: state.rows.map((row) =>
        row.options
          ? {
              ...row,
              vpn:
                state.vpn?.id === row.profile.id
                  ? state.vpn
                  : {
                      id: row.profile.id,
                      name: row.profile.spec.name,
                      stage: 'off',
                      attempt: 0,
                      asking: false,
                    },
            }
          : row,
      ),
      keyringLabel: state.keyringLabel,
      keyringAvailable: state.keyringAvailable,
      tunnelsEnabled: true,
      unreadable: state.unreadable,
      desktopSignIn: state.desktopSignIn,
      setup: state.setup,
    });
    const store = (input) => {
      const old = state.rows.find((r) => r.profile.id === input.id);
      const make = ['openconnect', 'openvpn'].includes(input.spec.kind)
        ? vpnRow
        : tunnel;
      const row = make(input.spec.name || input.spec.gateway, {}, input.spec);
      row.profile.spec.name ||= input.spec.gateway;
      if (old) {
        assert.equal(input.revision, old.profile.revision);
        row.profile.id = old.profile.id;
        row.profile.revision = `${old.profile.revision}+`;
        state.rows = state.rows.map((r) => (r === old ? row : r));
      } else state.rows = [...state.rows, row];
      return row;
    };
    function act(input) {
      const row = state.rows.find((r) => r.profile.id === input.id);
      const current = () =>
        assert.equal(input.revision, row.profile.revision, input.action);
      switch (input.action) {
        case 'list':
        case 'refresh':
          break;
        case 'save':
          store(input);
          break;
        case 'saveVpn': {
          const saved = store(input);
          if (input.connect) status(saved, 'signing-in');
          break;
        }
        case 'connect':
        case 'desktopSignIn':
          current();
          status(row, 'resolving');
          break;
        case 'disconnect':
          if (state.vpn?.id === input.id) state.vpn = null;
          break;
        case 'start':
          current();
          Object.assign(row, { state: 'starting', running: true });
          break;
        case 'stop':
          current();
          Object.assign(row, { state: 'stopped', running: false });
          break;
        case 'vpnOptions':
          row.options = {
            reconnect: input.reconnect,
            onLaunch: input.onLaunch,
          };
          break;
        case 'addVpnFile':
          current();
          row.missing = [];
          break;
        case 'forgetVpnLogin':
          Object.assign(row, {
            savedPassword: false,
            savedPassphrase: false,
            savedPins: 0,
          });
          break;
        case 'remove':
          current();
          state.rows = state.rows.filter((r) => r !== row);
          break;
        default:
          assert.fail(`Unexpected action ${input.action}`);
      }
    }
    await page.route('**/api/**', async (route) => {
      const request = route.request();
      const path = new URL(request.url()).pathname;
      const reply = (json, code = 200) => route.fulfill({ status: code, json });
      if (path === '/api/layouts') return reply({ layouts: {} });
      if (path === '/api/hosts') return reply(state.hosts);
      if (path === '/api/runtime')
        return reply({
          terminalEnabled: false,
          aiConfigured: false,
          version: 'test',
          uptimeSeconds: 0,
        });
      if (path === '/api/status') {
        polls.push(Date.now());
        return reply({
          generation: state.generation,
          prompts: state.prompts,
          vpn: state.vpn,
        });
      }
      const input = request.postDataJSON();
      if (path === '/api/ssh') {
        assert.equal(input.action, 'answer', 'no poll through /api/ssh');
        state.answers.push(input.answer);
        state.prompts = state.prompts.filter((p) => p.id !== input.id);
        state.generation++;
        return reply({ generation: state.generation, prompts: state.prompts });
      }
      if (path !== '/api/network') return reply({ error: 'Unexpected' }, 404);
      calls.push(input);
      const forced = state.next[input.action]?.shift();
      if (forced) {
        forced.before?.(input);
        return reply(forced.json, forced.status ?? 400);
      }
      if (input.action === 'importVpn') {
        const { status: code = 200, json } = state.importVpn(input);
        return reply(json, code);
      }
      act(input);
      const body = structuredClone(listing());
      if (state.hold && input.action === state.hold.action) {
        const { wait } = state.hold;
        state.hold = null;
        await wait;
      }
      return reply(body);
    });
    const view = page.locator('.network-view');
    const open = async () => {
      await page.goto(server.resolvedUrls.local[0]);
      await page
        .getByRole('navigation', { name: 'Workspace navigation' })
        .getByRole('button', { name: 'Network', exact: true })
        .click();
      await view.getByRole('heading', { name: 'Tunnels' }).waitFor();
    };
    const dialog = (name) => page.getByRole('dialog', { name, exact: true });
    return {
      page,
      view,
      state,
      calls,
      polls,
      status,
      open,
      dialog,
      close,
      row: (name) => view.getByRole('listitem', { name, exact: true }),
      toggle: (name) =>
        view.getByRole('switch', {
          name: new RegExp(`^(Connect|Disconnect) ${name}$`),
        }),
      button: (scope, name) => scope.getByRole('button', { name, exact: true }),
      menu: async (name, item) => {
        await view
          .getByRole('button', { name: `More for ${name}`, exact: true })
          .click();
        const found = page
          .getByRole('menu')
          .locator('[role^="menuitem"]')
          .filter({ hasText: item });
        if (item) await found.click();
        return page.getByRole('menu');
      },
      of: (action) => calls.filter((c) => c.action === action),
      screenshot: async (name) => {
        const folder = process.env.RS_TERMIX_SCREENSHOTS;
        if (!folder) return;
        await mkdir(folder, { recursive: true });
        await page.screenshot({ path: `${folder}/network-${name}.png` });
      },
      assertClean() {
        assert.deepEqual(errors, [], 'No browser exceptions');
        assert.deepEqual(
          calls.filter((c) => OLD_ACTIONS.includes(c.action)),
          [],
          'No old actions',
        );
      },
    };
  } catch (error) {
    await close();
    throw error;
  }
}
