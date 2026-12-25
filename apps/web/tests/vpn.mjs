// VPNs on the Network page, their questions and the top bar.
// Synthetic profiles and files only; every reply comes from network-mock.mjs.
import assert from 'node:assert/strict';
import { assertNoOverflow, until } from './harness.mjs';
import {
  launchNetwork,
  openvpn,
  tunnel,
  VPN_OFF,
  vpnRow,
} from './network-mock.mjs';

const app = await launchNetwork();
try {
  const {
    page,
    view,
    state,
    calls,
    status,
    toggle,
    button,
    dialog,
    menu,
    of,
    polls,
  } = app;
  const row = (name) => app.row(name).locator('.what');
  const chip = page.locator('.vpn-chip');
  const attribute = (name, key) => toggle(name).getAttribute(key);
  const reopen = async () => {
    await page.getByRole('tab', { name: 'Dashboard', exact: true }).click();
    await page.getByRole('tab', { name: 'Network', exact: true }).click();
  };
  const closed = (name) => dialog(name).waitFor({ state: 'detached' });

  // ---- Add VPN: every error beside the form, and every value stays. ----
  await app.open();
  assert.equal(await chip.count(), 0, 'no chip without a VPN');
  await button(view, 'Add VPN').click();
  let form = dialog('Add VPN');
  const field = (name) => form.getByLabel(name, { exact: true });
  const server = field('Server'),
    type = field('Type'),
    username = field('Username (optional)'),
    password = field('Password (optional)'),
    remember = form.getByRole('checkbox', { name: 'Remember on this device' });
  assert.equal(await type.inputValue(), '', 'no preselected type');
  assert.deepEqual(
    (await type.locator('option').allInnerTexts())
      .slice(1)
      .map((t) => t.trim()),
    [
      'AnyConnect (Cisco Secure Client, ocserv)',
      'GlobalProtect (Palo Alto GlobalProtect)',
      'Pulse (Pulse or Ivanti Secure)',
      'NC (Juniper Network Connect)',
      'Fortinet (FortiClient)',
      'F5 (BIG-IP Edge Client)',
      'Array (Array Networks)',
      'OpenVPN — import a file',
    ],
  );
  await server.press('Enter');
  await form
    .getByText('Enter the server address your provider gave you.')
    .waitFor();
  await form.getByText(/^Choose the VPN type\. It is usually/).waitFor();
  assert.equal(of('saveVpn').length, 0);
  await server.fill('vpn_invalid!');
  await form.getByText('This is not a valid server address.').waitFor();
  for (const good of [
    'vpn.invalid',
    'https://vpn.invalid:8443/team/a',
    '192.0.2.7:443',
    '[2001:db8::1]:443',
    'vpn.invalid/',
  ]) {
    await server.fill(good);
    await form
      .getByText('This is not a valid server address.')
      .waitFor({ state: 'detached' });
  }
  for (const bad of [
    'vpn.invalid:0',
    'http://vpn.invalid',
    'vpn.invalid/../a',
    '2001:db8::1',
    '-vpn.invalid',
  ]) {
    await server.fill(bad);
    await form.getByText('This is not a valid server address.').waitFor();
  }
  await server.fill('vpn.invalid');
  await username.fill('-ada');
  await form
    .getByText('This username contains characters that are not allowed.')
    .waitFor();
  await username.fill('CORP\\ada lovelace');
  await password.fill('é'.repeat(513));
  await form
    .getByText('Passwords can have up to 1024 bytes on one line.')
    .waitFor();
  await password.fill('fixture-password');
  assert.equal(await password.getAttribute('type'), 'password');
  await type.selectOption('openvpn');
  await button(form, 'Choose .ovpn file…').waitFor();
  assert.equal(
    await button(form, 'Save & Connect').getAttribute('aria-disabled'),
    'true',
  );
  await type.selectOption('gp');
  assert.equal(await password.inputValue(), 'fixture-password');
  assert.equal(await server.inputValue(), 'vpn.invalid');

  // The client certificate asks only for what the chosen file lacks.
  const certificate = form.locator('input[aria-label="Client certificate"]');
  const file = (name, text) => ({
    name,
    mimeType: 'application/octet-stream',
    buffer: Buffer.from(text),
  });
  const pem = (label) =>
    `-----BEGIN ${label}-----\nc3ludGhldGlj\n-----END ${label}-----\n`;
  await certificate.setInputFiles(file('notes.txt', 'nothing'));
  await form
    .getByText('This is not a PEM or PKCS#12 certificate file.')
    .waitFor();
  await certificate.setInputFiles(file('ada.crt', pem('CERTIFICATE')));
  await form
    .getByText('This file has no private key. Add the key file too.')
    .waitFor();
  assert.equal(await field('Key passphrase (optional)').count(), 0);
  await form
    .locator('input[aria-label="Private key file"]')
    .setInputFiles(file('ada.key', pem('ENCRYPTED PRIVATE KEY')));
  await field('Key passphrase (optional)').fill('fixture-passphrase');
  await remember.check();

  // Errors of the server: beside their field or in the form.
  state.next.saveVpn = [
    { json: { error: 'A network profile already uses that name' } },
    { json: { error: 'The passphrase does not unlock this private key.' } },
    { json: { error: 'Synthetic refusal' } },
  ];
  await form.getByText('Advanced', { exact: true }).click();
  await field('Name (optional)').fill('Office');
  await server.press('Enter');
  await form.getByText('Another profile already uses this name.').waitFor();
  await server.press('Enter');
  await form
    .getByText('The passphrase does not unlock this private key.')
    .waitFor();
  await server.press('Enter');
  await form.getByRole('alert').getByText('Synthetic refusal').waitFor();
  assert.equal(await password.inputValue(), 'fixture-password');
  assert.equal(await username.inputValue(), 'CORP\\ada lovelace');
  assert.equal(await remember.isChecked(), true);
  await field('Group or gateway (optional)').fill('staff');
  await field('Reported system').selectOption('win');
  await form
    .getByRole('checkbox', { name: 'Reconnect automatically' })
    .uncheck();
  await app.screenshot('vpn-form');
  // A file dropped on a dialog must not be opened by the browser.
  const kept = (target) =>
    target.evaluate((node) =>
      ['dragover', 'drop'].map((type) => {
        const data = new DataTransfer();
        data.items.add(new File(['synthetic'], 'client.key'));
        const event = new DragEvent(type, {
          dataTransfer: data,
          bubbles: true,
          cancelable: true,
        });
        return !node.dispatchEvent(event);
      }),
    );
  assert.deepEqual(await kept(form), [true, true], 'drop on Add VPN');
  assert.equal(await server.inputValue(), 'vpn.invalid');
  await server.press('Enter');
  await closed('Add VPN');
  const base64 = (text) => Buffer.from(text).toString('base64');
  assert.deepEqual(of('saveVpn').at(-1), {
    action: 'saveVpn',
    spec: {
      name: 'Office',
      kind: 'openconnect',
      gateway: 'vpn.invalid',
      protocol: 'gp',
      username: 'CORP\\ada lovelace',
      group: 'staff',
      os: 'win',
      needs: [],
    },
    certificate: {
      files: [
        { name: 'ada.crt', data: base64(pem('CERTIFICATE')) },
        { name: 'ada.key', data: base64(pem('ENCRYPTED PRIVATE KEY')) },
      ],
    },
    password: 'fixture-password',
    passphrase: 'fixture-passphrase',
    remember: true,
    connect: true,
  });
  await until(() => of('vpnOptions').length === 1, 'options');
  assert.deepEqual(of('vpnOptions')[0], {
    action: 'vpnOptions',
    id: state.rows[0].profile.id,
    reconnect: false,
    onLaunch: false,
  });
  await row('Office')
    .getByText('GlobalProtect · vpn.invalid · as CORP\\ada lovelace')
    .waitFor();

  // ---- The switch and the chip in each stage. ----
  const office = state.rows[0];
  for (const [stage, extra, text, on, word] of [
    ['resolving', {}, 'Finding the server…', 'busy', 'Connecting…'],
    ['signing-in', {}, 'Signing in…', 'busy', 'Connecting…'],
    [
      'signing-in',
      { asking: true },
      'Waiting for your answer',
      'busy',
      'Connecting…',
    ],
    [
      'approval',
      {},
      'Waiting for approval from your system…',
      'busy',
      'Connecting…',
    ],
    ['configuring', {}, 'Setting up the connection…', 'busy', 'Connecting…'],
    [
      'connected',
      {
        since: Date.now() - 72 * 60000 - 500,
        address: '192.0.2.44',
        bytesIn: 24 * 1048576,
        bytesOut: 3 * 1048576,
        routing: 'all-ipv4',
        notice: 'Synthetic notice',
      },
      'Connected · 192.0.2.44 · 1 h 12 min · ↓ 24 MiB ↑ 3 MiB · All IPv4 traffic',
      'on',
      'Office',
    ],
    [
      'reconnecting',
      { attempt: 3, retryInMs: 7600 },
      'Connection lost. Trying again in 8 s (attempt 3).',
      'busy',
      'Reconnecting…',
    ],
    [
      'reconnecting',
      {},
      'No answer from the VPN server. Waiting…',
      'busy',
      'Reconnecting…',
    ],
    ['disconnecting', {}, 'Disconnecting…', 'busy', 'Disconnecting…'],
    [
      'needs-sign-in',
      {
        error: {
          code: 'needs-sign-in',
          message: 'This VPN needs a password or code.',
        },
      },
      'This VPN needs a password or code.',
      'off',
      'VPN: sign in',
    ],
    [
      'failed',
      { error: { code: 'dns', message: 'Synthetic <b>name</b> error.' } },
      'Synthetic <b>name</b> error.',
      'off',
      'VPN off',
    ],
  ]) {
    status(office, stage, extra);
    await row('Office').getByText(text, { exact: true }).waitFor();
    assert.equal(await attribute('Office', 'aria-checked'), `${on === 'on'}`);
    assert.equal(
      await attribute('Office', 'aria-busy'),
      on === 'busy' ? 'true' : null,
      stage,
    );
    assert.equal(
      await attribute('Office', 'aria-label'),
      `${on === 'off' ? 'Connect' : 'Disconnect'} Office`,
    );
    await chip.getByText(word, { exact: true }).waitFor();
    assert.equal(
      await row('Office').getByRole('alert').count(),
      on === 'off' ? 1 : 0,
    );
    if (extra.notice) await row('Office').getByText(extra.notice).waitFor();
    if (stage === 'connected') await app.screenshot('vpn-connected');
  }
  // Read out politely once, without the numbers that change all the time.
  status(office, 'connected', { address: '192.0.2.44', routing: 'all' });
  await app
    .row('Office')
    .locator('[aria-live="polite"]')
    .filter({ hasText: /^Office: Connected$/ })
    .waitFor({ state: 'attached' });
  await row('Office')
    .getByText(/· All traffic$/)
    .waitFor();
  status(office, 'connected', { routing: 'vpn-only' });
  await row('Office')
    .getByText(/· Only the VPN's networks$/)
    .waitFor();
  status(office, 'connected');
  await row('Office').getByText('Connected', { exact: true }).waitFor();

  // Every second while something goes on, else every five, hidden never.
  status(office, 'connected');
  await page.waitForTimeout(1200);
  const slow = polls.length;
  await page.waitForTimeout(3000);
  assert(polls.length - slow <= 1, 'slow while nothing goes on');
  status(office, 'reconnecting', { attempt: 1, retryInMs: 900000 });
  await row('Office')
    .getByText(/attempt 1/)
    .waitFor();
  const fast = polls.length;
  await page.waitForTimeout(3300);
  assert(polls.length - fast >= 2, 'every second while reconnecting');
  const visibility = (value) =>
    page.evaluate((value) => {
      Object.defineProperty(document, 'visibilityState', {
        configurable: true,
        get: () => value,
      });
      Object.defineProperty(document, 'hidden', {
        configurable: true,
        get: () => value === 'hidden',
      });
      document.dispatchEvent(new Event('visibilitychange'));
    }, value);
  await visibility('hidden');
  await page.waitForTimeout(200);
  const hidden = [polls.length, calls.length];
  await page.waitForTimeout(2300);
  assert.deepEqual(
    [polls.length, calls.length],
    hidden,
    'hidden page is quiet',
  );
  await visibility('visible');
  await until(() => polls.length > hidden[0], 'polling goes on');

  // A click on the busy switch cancels.
  await toggle('Office').click();
  await row('Office').getByText('Not connected', { exact: true }).waitFor();
  assert.deepEqual(of('disconnect').at(-1), {
    action: 'disconnect',
    id: office.profile.id,
  });

  // ---- One button for each error. ----
  const ids = () => ({
    id: state.rows[0].profile.id,
    revision: state.rows[0].profile.revision,
  });
  const failed = async (code, stage = 'failed') => {
    status(state.rows[0], stage, {
      error: { code, message: `Synthetic ${code}.` },
    });
    await reopen();
    await row('Office').getByText(`Synthetic ${code}.`).waitFor();
  };
  for (const [codes, label] of [
    [
      [
        'cancelled',
        'prompt-timeout',
        'certificate-refused',
        'prompt-unknown',
        'unreachable',
        'lost',
        'activation',
        'configuration',
        'cleanup',
        'internal',
      ],
      'Try again',
    ],
    [['needs-sign-in', 'rejected', 'passphrase-wrong'], 'Sign in'],
    [['approval-needed'], 'Connect'],
    [['certificate-unknown', 'certificate-changed'], 'Check certificate'],
    [['certificate-needed', 'dns', 'refused', 'timeout', 'tls'], 'Edit'],
    [
      [
        'challenge-unsupported',
        'plugin-outdated',
        'permission',
        'client-missing',
        'key-access',
      ],
      'Setup help',
    ],
    [['material-missing', 'key-locked'], 'Add file'],
    [['profile-changed'], 'Review'],
  ])
    for (const code of codes) {
      await failed(code);
      assert.deepEqual(
        await row('Office').getByRole('button').allInnerTexts(),
        [label],
        code,
      );
    }
  await failed('sso-unsupported');
  assert.equal(await row('Office').getByRole('button').count(), 0);
  state.desktopSignIn = true;
  await failed('sso-unsupported');
  await button(row('Office'), 'Desktop sign-in').click();
  await row('Office').getByText('Finding the server…').waitFor();
  assert.deepEqual(of('desktopSignIn')[0], {
    action: 'desktopSignIn',
    ...ids(),
  });
  await failed('rejected', 'needs-sign-in');
  await button(row('Office'), 'Sign in').click();
  await until(() => of('connect').length === 1, 'connect');
  assert.deepEqual(of('connect')[0], { action: 'connect', ...ids() });
  await failed('permission');
  await button(row('Office'), 'Setup help').click();
  await dialog('Setup help')
    .getByText(/org\.freedesktop\.NetworkManager\.network-control/)
    .waitFor();
  await button(dialog('Setup help'), 'Check again').click();
  await closed('Setup help');

  // ---- Edit keeps what the form does not show, and the certificate. ----
  state.vpn = null;
  Object.assign(office, { savedPassword: true, savedPins: 1 });
  state.rows = [
    vpnRow(
      'Office',
      { savedPassword: true, savedPins: 1 },
      { group: 'staff', os: 'win', needs: ['cert', 'key'] },
    ),
  ];
  await reopen();
  await menu('Office', 'Edit');
  form = dialog('Edit Office');
  await form.getByText(/A password is saved on this device/).waitFor();
  await form.getByText('A certificate is stored on this device.').waitFor();
  assert.deepEqual(await kept(form), [true, true], 'drop on Edit');
  const keep = form.getByRole('checkbox', { name: 'Remember on this device' });
  const stays = form.getByText(/^The saved sign-in stays on this device/);
  assert.equal(await keep.isChecked(), true);
  assert.equal(await stays.count(), 0);
  await keep.uncheck();
  await stays.waitFor();
  await keep.check();
  await stays.waitFor({ state: 'detached' });
  await field('Type').selectOption('pulse');
  assert.equal(await field('Server').inputValue(), 'vpn.invalid');
  await button(form, 'Save').click();
  await closed('Edit Office');
  const edited = of('saveVpn').at(-1);
  assert.deepEqual(edited.spec, {
    name: 'Office',
    kind: 'openconnect',
    gateway: 'vpn.invalid',
    protocol: 'pulse',
    username: 'ada',
    group: 'staff',
    os: 'win',
    needs: ['cert', 'key'],
  });
  assert.equal(edited.connect, false);
  assert.equal(edited.password, undefined);

  // The menu: options, and one question before the sign-in is forgotten.
  Object.assign(state.rows[0], { savedPassword: true, savedPins: 1 });
  state.rows = [...state.rows, vpnRow('Lab', {}, { gateway: 'lab.invalid' })];
  await reopen();
  await menu('Office', 'Connect on launch');
  await until(() => state.rows[0].options.onLaunch, 'connect on launch');
  await menu('Lab', '').then((items) =>
    items.getByText('Connect on launch (replaces Office)').waitFor(),
  );
  await page.keyboard.press('Escape');
  await menu('Office', 'Reconnect automatically');
  await until(() => !state.rows[0].options.reconnect, 'reconnect');
  await menu('Office', 'Forget sign-in…');
  const forget = dialog('Forget the sign-in of Office?');
  assert.equal(of('forgetVpnLogin').length, 0);
  state.next.forgetVpnLogin = [{ json: { error: 'Synthetic keyring error' } }];
  await button(forget, 'Forget sign-in').click();
  await forget.getByText('Synthetic keyring error').waitFor();
  await button(forget, 'Forget sign-in').click();
  await closed('Forget the sign-in of Office?');
  assert.deepEqual(of('forgetVpnLogin').at(-1), {
    action: 'forgetVpnLogin',
    id: state.rows[0].profile.id,
  });

  // ---- Another VPN is active, and a profile that came from a sync. ----
  const [first, lab] = state.rows;
  status(first, 'connected');
  await reopen();
  const active = {
    status: 409,
    json: {
      error: 'Disconnect the active VPN first.',
      code: 'vpn-active',
      id: first.profile.id,
      name: 'Office',
    },
  };
  const review = 'OpenConnect (gp) · lab.invalid\nChanged: server <unsafe>';
  const needed = {
    status: 409,
    json: { error: 'Review it.', code: 'review-needed', review },
  };
  state.next.connect = [active, needed];
  await toggle('Lab').click();
  const change = dialog('Switch to Lab?');
  await change.getByText(/^Office is active/).waitFor();
  await button(change, 'Switch to Lab').click();
  const check = dialog('Review Lab');
  assert.equal(await check.locator('pre').textContent(), review);
  await button(check, 'Connect').click();
  await until(() => state.vpn?.id === lab.profile.id, 'switched');
  assert.deepEqual(of('connect').at(-1), {
    action: 'connect',
    id: lab.profile.id,
    revision: 'r1',
    replace: true,
    review,
  });
  await row('Office').getByText('Not connected', { exact: true }).waitFor();

  // Saved, but another VPN is on: the password goes with the switch.
  await button(view, 'Add VPN').click();
  form = dialog('Add VPN');
  await field('Server').fill('third.invalid');
  await field('Type').selectOption('f5');
  await field('Password (optional)').fill('fixture-password');
  const third = vpnRow('third.invalid', {}, { gateway: 'third.invalid' });
  state.next.saveVpn = [
    {
      status: 409,
      json: { ...active.json, name: 'Lab', saved: third.profile.id },
      before: () => (state.rows = [...state.rows, third]),
    },
  ];
  await button(form, 'Save & Connect').click();
  await closed('Add VPN');
  await button(
    dialog('Switch to third.invalid?'),
    'Switch to third.invalid',
  ).click();
  await until(() => state.vpn?.id === third.profile.id, 'third');
  assert.deepEqual(of('connect').at(-1), {
    action: 'connect',
    id: third.profile.id,
    revision: 'r1',
    password: 'fixture-password',
    remember: false,
    replace: true,
  });
  // Stored although connecting was refused: the next try edits that profile.
  await toggle('third.invalid').click();
  await button(view, 'Add VPN').click();
  await field('Server').fill('fourth.invalid');
  await field('Type').selectOption('nc');
  const fourth = vpnRow('fourth.invalid', {}, { gateway: 'fourth.invalid' });
  state.next.saveVpn = [
    {
      json: { error: 'Synthetic refusal', saved: fourth.profile.id },
      before: () => (state.rows = [...state.rows, fourth]),
    },
  ];
  await field('Server').press('Enter');
  await form.getByText('Synthetic refusal').waitFor();
  await field('Server').press('Enter');
  await closed('Add VPN');
  assert.equal(of('saveVpn').at(-1).id, fourth.profile.id);
  assert.equal(state.rows.length, 4, 'no second profile');

  // ---- Import: a file dialog, missing files, refusals and the choices. ----
  state.vpn = null;
  state.rows = [tunnel('Database')];
  await reopen();
  const line = (line, directive, text) => ({ line, directive, text });
  const NO_CHECK =
    'This file does not check that the server is really a server. Another user of this VPN could impersonate it.';
  const readable = (input) => {
    const has = (name) => input.files.some((f) => f.name === name);
    return {
      json: {
        name: 'client',
        username: 'ada',
        hasPassword: false,
        openvpn: openvpn(),
        review: {
          servers: ['ovpn.invalid:1194 (UDP)'],
          signIn: [
            'Username and password',
            'Client certificate',
            'Passphrase of the private key',
          ],
          routing: [
            'Send all traffic through this VPN',
            'Network: 192.0.2.0/24',
            'DNS server: 192.0.2.53',
          ],
          included: ['cert'],
          missing: has('ca.crt')
            ? []
            : [{ material: 'ca', fileName: 'ca.crt' }],
          warnings: [NO_CHECK],
          refused: [line(9, 'up', 'Not used. Synthetic refusal.')],
          ignored: [
            line(3, 'verb', 'Not needed here.'),
            line(4, 'nobind', 'Not needed here.'),
          ],
          unknown: [line(12, 'mystery', 'rs-termix does not know this.')],
          problems: has('bad.crt')
            ? [line(7, 'proxy', 'Synthetic problem.')]
            : [],
          signInFile: null,
        },
      },
    };
  };
  const picker = view.locator('input[type="file"]');
  await picker.setInputFiles(file('photo.png', 'no'));
  await view.getByText(/^Choose one \.ovpn or \.conf file/).waitFor();
  state.importVpn = () => ({
    status: 400,
    json: { error: 'This does not look like an OpenVPN profile.' },
  });
  await picker.setInputFiles(file('client.ovpn', 'hello'));
  await view.getByText('This does not look like an OpenVPN profile.').waitFor();
  state.importVpn = readable;
  await picker.setInputFiles(file('client.ovpn', 'client\n'));
  form = dialog('Import VPN');
  await form.waitFor();
  assert.equal(
    await view.getByText('This does not look like an OpenVPN profile.').count(),
    0,
  );
  assert.deepEqual(of('importVpn').at(-1), {
    action: 'importVpn',
    file: { name: 'client.ovpn', text: 'client\n' },
    files: [],
  });
  const shown = await form.innerText();
  const order = [
    'ovpn.invalid:1194 (UDP)',
    'Username and password, Client certificate',
    'Needs these files',
    NO_CHECK,
    'Line 12',
    'Line 9',
    'Ignored lines (2)',
    'Send all traffic through this VPN',
    'Network: 192.0.2.0/24',
    'Username (optional)',
    'Password (optional)',
    'Key passphrase (optional)',
    'Remember on this device',
    'Cancel',
    'Save',
    'Save & Connect',
  ];
  // Each is looked for after the one before it.
  let at = 0;
  for (const text of order) {
    const found = shown.indexOf(text, at);
    assert(found >= 0, `${text} is shown, in the order of the contract`);
    at = found + text.length;
  }
  assert(!(await form.getByText('nobind').isVisible()), 'collapsed');
  assert(!shown.includes('Let the server decide'), 'not offered on Linux');
  await app.screenshot('vpn-import');
  const saves = of('saveVpn').length;
  await button(form, 'Save & Connect').click({ force: true });
  await field('Name').press('Enter');
  assert.equal(of('saveVpn').length, saves, 'a missing file blocks saving');
  await field('Name').fill('Client');
  await form
    .locator('input[aria-label="ca.crt"]')
    .setInputFiles(file('my authority.pem', 'ca'));
  await form.getByText('Added', { exact: true }).waitFor();
  assert.deepEqual(of('importVpn').at(-1).files, [
    { name: 'ca.crt', data: base64('ca') },
  ]);
  assert.equal(await field('Name').inputValue(), 'Client');
  await field('Name').press('Enter');
  assert.equal(of('saveVpn').length, saves, 'unknown lines block saving');
  await form
    .getByRole('checkbox', { name: 'Save without these settings' })
    .check();
  const required = form.getByRole('checkbox', {
    name: 'Require a server certificate',
  });
  assert.equal(await required.isChecked(), true);
  await required.uncheck();
  await form
    .getByRole('radio', { name: "Only the VPN's own networks" })
    .check();
  await field('Password (optional)').fill('fixture-password');
  await field('Key passphrase (optional)').fill('fixture-passphrase');
  await field('Name').press('Enter');
  await closed('Import VPN');
  assert.deepEqual(of('saveVpn').at(-1), {
    action: 'saveVpn',
    spec: {
      name: 'Client',
      kind: 'openvpn',
      username: 'ada',
      openvpn: openvpn({ routing: 'vpn-only', unchecked: true }),
    },
    import: {
      file: { name: 'client.ovpn', text: 'client\n' },
      files: [{ name: 'ca.crt', data: base64('ca') }],
      skipUnknown: true,
    },
    password: 'fixture-password',
    passphrase: 'fixture-passphrase',
    remember: false,
    connect: true,
  });
  await row('Client')
    .getByText('OpenVPN · ovpn.invalid:1194 · as ada')
    .waitFor();

  // Dropped anywhere, with its certificates. A problem blocks saving.
  const dropFiles = async (target, ...files) => {
    const data = await page.evaluateHandle((files) => {
      const data = new DataTransfer();
      for (const [name, text] of files) data.items.add(new File([text], name));
      return data;
    }, files);
    for (const type of ['dragover', 'drop'])
      await target.dispatchEvent(type, { dataTransfer: data });
  };
  state.vpn = null;
  await reopen();
  await dropFiles(
    view.getByRole('heading', { name: 'Tunnels' }),
    ['work.conf', 'client'],
    ['bad.crt', 'x'],
    ['ca.crt', 'ca'],
  );
  await form.getByText('This file cannot be used', { exact: true }).waitFor();
  await form.getByText('Line 7').waitFor();
  assert.equal(await form.getByText('Needs these files').count(), 0);
  assert.equal(
    await button(form, 'Save').getAttribute('aria-disabled'),
    'true',
  );
  assert.equal(of('importVpn').at(-1).files.length, 2);
  await button(form, 'Cancel').click();
  await closed('Import VPN');
  await dropFiles(view, ['a.ovpn', '1'], ['b.ovpn', '2']);
  await view.getByText(/^Choose one \.ovpn or \.conf file/).waitFor();

  // Edit an imported VPN: its file stays, and only the choices change.
  await menu('Client', 'Edit');
  form = dialog('Edit Client');
  assert.equal(await field('Server').count(), 0);
  await form
    .getByRole('radio', { name: 'Send all traffic through this VPN' })
    .check();
  await button(form, 'Save').click();
  await closed('Edit Client');
  assert.deepEqual(
    of('saveVpn').at(-1).spec.openvpn,
    openvpn({ unchecked: true }),
  );
  assert.equal(of('saveVpn').at(-1).import, undefined);

  // A file that leaves the routing to the server: Linux shows and saves "all",
  // the other systems keep the server's choice.
  for (const [keyring, choice, routing] of [
    ['OS keyring', 'Send all traffic through this VPN', 'all'],
    ['Windows Credential Manager', 'Let the server decide', 'server'],
  ]) {
    const name = `Routing ${routing}`;
    state.keyringLabel = keyring;
    state.importVpn = (input) => {
      const { json } = readable(input);
      Object.assign(json, { name, openvpn: openvpn({ routing: 'server' }) });
      Object.assign(json.review, { unknown: [], missing: [] });
      return { json };
    };
    await reopen();
    await picker.setInputFiles(file('plain.ovpn', 'client\n'));
    form = dialog('Import VPN');
    assert(await form.getByRole('radio', { name: choice }).isChecked(), name);
    await button(form, 'Save').click();
    await closed('Import VPN');
    assert.equal(of('saveVpn').at(-1).spec.openvpn.routing, routing);
  }
  state.keyringLabel = 'OS keyring';
  state.importVpn = readable;

  // A synced VPN without its key: the file goes to that profile.
  state.rows[1].missing = ['key'];
  await reopen();
  await row('Client')
    .getByText('The certificate or key for this VPN is not on this device.')
    .waitFor();
  const chooser = page.waitForEvent('filechooser');
  await button(row('Client'), 'Add file').click();
  await (
    await chooser
  ).setFiles([file('client.ovpn', 'client'), file('ca.crt', 'ca')]);
  form = dialog('Add files for Client');
  state.next.addVpnFile = [
    { json: { error: 'This file is for another VPN.' } },
    needed,
  ];
  await button(form, 'Add files').click();
  await form.getByText('This file is for another VPN.').waitFor();
  await button(form, 'Add files').click();
  await button(dialog('Review Client'), 'Add files').click();
  await until(() => !state.rows[1].missing.length, 'file added');
  assert.equal(of('addVpnFile').at(-1).review, review);

  // ---- What this computer lacks. ----
  state.setup = {
    openvpn:
      'Install the NetworkManager plugin for OpenVPN (network-manager-openvpn or NetworkManager-openvpn).',
    openconnect: null,
  };
  state.keyringAvailable = false;
  await reopen();
  await view.getByRole('status').getByText(state.setup.openvpn).waitFor();
  assert.equal(await attribute('Client', 'aria-disabled'), 'true');
  await button(view, 'Add VPN').click();
  form = dialog('Add VPN');
  await form.getByText('Install libsecret-tools to remember').waitFor();
  assert(
    await form
      .getByRole('checkbox', { name: 'Remember on this device' })
      .isDisabled(),
  );
  await button(form, 'Cancel').click();
  state.setup = { openvpn: VPN_OFF, openconnect: VPN_OFF };
  await reopen();
  await view.getByRole('status').getByText(VPN_OFF).waitFor();
  const refused = await menu('Client', '');
  for (const name of ['Connect on launch', 'Reconnect automatically'])
    assert.equal(
      await refused
        .locator('[role^="menuitem"]')
        .filter({ hasText: name })
        .getAttribute('aria-disabled'),
      'true',
    );
  await page.keyboard.press('Escape');
  await button(view, 'Add VPN').click();
  await field('Server').fill('later.invalid');
  await field('Type').selectOption('array');
  await field('Password (optional)').fill('fixture-password');
  assert.equal(
    await button(form, 'Save & Connect').getAttribute('aria-disabled'),
    'true',
  );
  // Enter saves, and nothing that needs VPN goes along.
  await field('Server').press('Enter');
  await closed('Add VPN');
  const later = of('saveVpn').at(-1);
  assert.deepEqual(
    [later.connect, later.remember, later.password],
    [false, false, undefined],
  );

  // ---- Questions. ----
  state.setup = { openvpn: null, openconnect: null };
  await button(view, 'Add tunnel').click();
  assert.deepEqual(await kept(dialog('Add tunnel')), [true, true]);
  await button(dialog('Add tunnel'), 'Cancel').click();
  await closed('Add tunnel');
  const asked = page.locator('.ssh-prompt');
  let number = 0;
  const ask = async (prompt) => {
    state.prompts = [
      {
        id: `question-${++number}`,
        hostId: null,
        profileId: state.rows[1].profile.id,
        target: 'Client',
        purpose: 'vpn',
        expiresInMs: 60000,
        ...prompt,
      },
    ];
    state.generation++;
    await asked.getByText('Client · VPN').waitFor();
    // Keys count only after the guard.
    await page.waitForTimeout(800);
  };
  const answered = async (answer) => {
    await asked.waitFor({ state: 'hidden' });
    assert.deepEqual(state.answers.at(-1), answer);
  };
  const focused = () =>
    page.evaluate(() => document.activeElement?.textContent.trim());
  const trust = {
    kind: 'certificate',
    server: 'ovpn.invalid',
    port: 443,
    fingerprint: 'pin-sha256:synthetic',
    reason: 'The certificate does not match the server name.',
    changed: false,
    canRemember: true,
  };
  await ask(trust);
  for (const text of ['ovpn.invalid:443', trust.fingerprint, trust.reason])
    await asked.getByText(text).waitFor();
  assert.equal(await focused(), 'Trust');
  await app.screenshot('vpn-certificate');
  await button(asked, 'Trust').click();
  await answered({ type: 'trust' });
  await ask({ ...trust, canRemember: false, port: null });
  assert.equal(await button(asked, 'Trust').count(), 0);
  await button(asked, 'Trust once').click();
  await answered({ type: 'trust-once' });
  await ask({ ...trust, changed: true });
  await asked.getByText('Warning: VPN certificate changed').waitFor();
  assert.equal(await focused(), 'Cancel');
  await page.keyboard.press('Enter');
  await answered({ type: 'cancel' });
  await ask({ ...trust, changed: true });
  await button(asked, 'Trust the new certificate').click();
  await answered({ type: 'trust' });
  await ask({ ...trust, changed: true });
  await button(asked, 'Trust once').click();
  await answered({ type: 'trust-once' });
  // Someone who was typing: the dialog holds the focus, and Enter does nothing.
  await button(view, 'Add VPN').click();
  await field('Server').click();
  const before = state.answers.length;
  await ask({ ...trust, changed: true });
  await asked.getByText('You were typing.').waitFor();
  await page.keyboard.press('Enter');
  await page.waitForTimeout(300);
  assert.equal(state.answers.length, before, 'Enter does not answer');
  assert(await asked.isVisible());
  await button(asked, 'Cancel').click();
  await answered({ type: 'cancel' });
  await button(dialog('Add VPN'), 'Cancel').click();
  await closed('Add VPN');
  await ask({
    kind: 'choice',
    title: 'Gateway <unsafe>',
    choices: ['Berlin', 'Tokyo'],
    canRemember: true,
  });
  await asked.getByText('Gateway <unsafe>').waitFor();
  assert(await button(asked, 'Continue').isDisabled(), 'nothing is chosen');
  await asked.getByRole('radio', { name: 'Tokyo' }).check();
  await asked.getByRole('checkbox', { name: 'Remember this choice' }).check();
  await button(asked, 'Continue').click();
  await answered({ type: 'choice', index: 1, remember: true });
  await ask({ kind: 'password', retry: true, canRemember: true });
  await asked.getByText('That password was rejected. Try again.').waitFor();
  await asked.locator('input[type="password"]').fill('fixture-password');
  await asked.locator('input[type="password"]').press('Enter');
  await answered({
    type: 'secret',
    value: 'fixture-password',
    remember: false,
  });
  await ask({ kind: 'passphrase', retry: false, canRemember: false });
  await page.keyboard.press('Escape');
  await answered({ type: 'cancel' });
  await ask({
    kind: 'interactive',
    title: '',
    instructions: 'Synthetic token',
    fields: [{ label: 'Code', echo: true }],
  });
  await asked.getByLabel('Code').fill('123456');
  await asked.getByLabel('Code').press('Enter');
  await answered({ type: 'fields', values: ['123456'] });

  // A connected VPN beside a running tunnel: reloading the list every 2 s must
  // not restart the poll, which would never come due.
  state.rows = [
    ...state.rows,
    tunnel('Busy tunnel', { state: 'running', running: true }),
  ];
  status(state.rows[1], 'connected');
  // A fresh page, as after a restart of the browser.
  await app.open();
  await row('Client').getByText('Connected', { exact: true }).waitFor();
  const steady = polls.length;
  await page.waitForTimeout(12000);
  assert(polls.length - steady >= 2, 'polls go on while the list reloads');
  assert(polls.length - steady <= 3, 'and stay slow');
  // The list brings the news first: every second from then on.
  status(state.rows[1], 'reconnecting', { attempt: 2, retryInMs: 900000 });
  await row('Client')
    .getByText(/attempt 2/)
    .waitFor();
  const hurried = polls.length;
  await page.waitForTimeout(3300);
  assert(polls.length - hurried >= 2, 'every second, learned from the list');
  state.vpn = null;

  // The chip opens the page. Everything fits a phone.
  await page.getByRole('tab', { name: 'Dashboard', exact: true }).click();
  await chip.click();
  await view.waitFor();
  assert(await view.isVisible());
  await page.setViewportSize({ width: 390, height: 844 });
  // The connections drawer was open beside the page and now covers it.
  await page.getByRole('button', { name: 'Collapse sidebar' }).click();
  await assertNoOverflow(page);
  assert(
    await view.evaluate((node) => node.scrollWidth <= node.clientWidth),
    'The page does not scroll sideways',
  );
  await button(view, 'Add VPN').click();
  await field('Server').click();
  await assertNoOverflow(page);
  await app.screenshot('vpn-form-phone');
  const stored = await page.evaluate(() =>
    JSON.stringify([{ ...localStorage }, { ...sessionStorage }]),
  );
  assert(!/fixture-pass|123456/.test(stored), 'no secret in the browser');
  app.assertClean();
  console.log(
    'VPN page passed: form, switch and chip in each stage, one button for each error, switching, reviews, import, drop, setup, every question, phone.',
  );
} finally {
  await app.close();
}
