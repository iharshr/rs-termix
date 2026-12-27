// The component kit in Chrome, on a gallery page that Vite serves and the
// build leaves out. tests/kit/states.json says which states exist.
import assert from 'node:assert/strict';
import { mkdir, readFile } from 'node:fs/promises';
import { chromium } from 'playwright-core';
import { createServer } from 'vite';
import { until } from './harness.mjs';
import {
  accessibilityProblems,
  contrastProblems,
  cutText,
  targetProblems,
} from './kit/audit.mjs';
import { testLogic } from './kit/logic.mjs';

const states = JSON.parse(await readFile('tests/kit/states.json', 'utf8'));
// A shared CI machine gets twice the time.
const slack = process.env.CI ? 2 : 1;

const server = await createServer({ server: { host: '127.0.0.1', port: 0 } });
await server.listen();
const origin = server.resolvedUrls.local[0];
let browser;
const errors = [];
const covered = new Set();

async function open(part, context = {}, query = '') {
  const page = await browser.newPage({
    viewport: { width: 1280, height: 900 },
    ...context,
  });
  page.on('pageerror', (error) => errors.push(error.message));
  page.on('console', (message) => {
    if (['error', 'warning'].includes(message.type()))
      errors.push(message.text());
  });
  page.on('request', (request) => {
    const url = request.url();
    if (!url.startsWith(origin) && !/^(data|blob):/.test(url))
      errors.push(`External request to ${new URL(url).origin}`);
  });
  await page.goto(`${origin}tests/kit/index.html?part=${part}${query}`);
  await page.getByRole('heading', { name: 'rs-termix kit' }).waitFor();
  await page.evaluate(() => document.fonts.ready);
  return page;
}
async function shot(page, name, options) {
  const folder = process.env.RS_TERMIX_SCREENSHOTS;
  if (!folder) return;
  await mkdir(folder, { recursive: true });
  await page.screenshot({ path: `${folder}/kit-${name}.png`, ...options });
}
const attribute = (locator, name) => locator.getAttribute(name);
const styleOf = (locator, ...names) =>
  locator.evaluate((element, names) => {
    const style = getComputedStyle(element);
    return names.map((name) => style[name]);
  }, names);
const focusedName = (page) =>
  page.evaluate(() => {
    const element = document.activeElement;
    return element.getAttribute('aria-label') ?? element.textContent.trim();
  });
const isFocused = (locator) =>
  locator.evaluate((element) => element === document.activeElement);
const description = (locator) =>
  locator.evaluate((element) =>
    (element.getAttribute('aria-describedby') ?? '')
      .split(' ')
      .map((id) => document.getElementById(id)?.textContent.trim())
      .filter(Boolean)
      .join(' '),
  );

// --- Every component in every state --------------------------------------

const PAINT = [
  ...['backgroundColor', 'borderTopColor', 'color', 'boxShadow', 'opacity'],
];
// `control` takes the pointer and the focus, `paint` shows the state.
const parts = {
  Button: { control: '.ui-btn' },
  IconButton: { control: '.ui-btn' },
  TextInput: { control: 'input', paint: '.ui-input' },
  TextArea: { control: 'textarea' },
  Select: { control: 'select' },
  Checkbox: { control: 'input' },
  RadioGroup: { control: 'input:not(:checked)', first: 'input' },
  Switch: { control: '[role=switch]', paint: '.track' },
  Tabs: { control: '[role=tab]:nth-child(2)', first: '[role=tab]' },
  ListRow: { control: '[role=option]' },
  // Below, with the menu open.
  MenuItem: {},
  Dialog: {},
  ConfirmDialog: {},
};

async function testStates() {
  const page = await open('states');
  const box = (component, state) =>
    page.locator(`[data-specimen="${component}/${state}"]`);
  const rest = async (locator) => {
    await page.mouse.move(0, 0);
    await page.waitForTimeout(120);
    return styleOf(locator, ...PAINT);
  };

  // hover, pressed and focus, made by the pointer and the keyboard.
  for (const [component, { control, paint, first }] of Object.entries(parts)) {
    if (!control) continue;
    const list = states.matrix[component];
    const target = box(component, 'default').locator(control).first();
    const painted = paint
      ? box(component, 'default').locator(paint).first()
      : target;
    const before = await rest(painted);
    if (list.includes('hover')) {
      await target.hover();
      await page.waitForTimeout(120);
      const hover = await styleOf(painted, ...PAINT);
      assert.notDeepEqual(hover, before, `${component}: hover`);
      covered.add(`${component}/hover`);
      if (list.includes('pressed')) {
        // Without a click: a press alone changes nothing yet.
        await page.mouse.down();
        await page.waitForTimeout(120);
        const pressed = await styleOf(painted, ...PAINT);
        assert.notDeepEqual(pressed, hover, `${component}: pressed`);
        await page.mouse.move(0, 0);
        await page.mouse.up();
        await page.keyboard.press('Escape');
        covered.add(`${component}/pressed`);
      }
    }
    // The ring: 2 px, in its colour, only for the keyboard.
    const focus = box(component, 'default')
      .locator(first ?? control)
      .first();
    await page.keyboard.press('Shift');
    await focus.focus();
    const ring = await focus.evaluate((element) => {
      const wanted = document.createElement('i');
      wanted.style.color = 'var(--c-ring)';
      document.body.append(wanted);
      const color = getComputedStyle(wanted).color;
      wanted.remove();
      for (const candidate of [
        element,
        element.parentElement,
        ...element.children,
      ]) {
        const style = getComputedStyle(candidate);
        if (style.outlineStyle === 'solid' && style.outlineColor === color)
          return style.outlineWidth;
      }
    });
    assert.equal(ring, '2px', `${component}: focus ring`);
    covered.add(`${component}/focus`);
    covered.add(`${component}/default`);
  }
  await page.mouse.click(1, 1);

  // Buttons
  for (const component of ['Button', 'IconButton']) {
    const button = (state) => box(component, state).locator('.ui-btn').first();
    const name = component === 'Button' ? 'Connect' : 'Refresh';
    for (const state of ['default', 'disabled', 'reason', 'busy', 'toggled'])
      assert(
        (await box(component, state).getByRole('button', { name }).count()) > 1,
        `${component}/${state} has its name`,
      );
    assert(await button('disabled').isDisabled());
    assert.equal((await styleOf(button('disabled'), 'opacity'))[0], '1');
    const reason = button('reason');
    assert.equal(await attribute(reason, 'aria-disabled'), 'true');
    assert.equal(await description(reason), 'Choose a host first.');
    await page.keyboard.press('Shift');
    await reason.focus();
    assert(await isFocused(reason), 'a reason can be reached');
    await page
      .getByRole('tooltip')
      .filter({ hasText: 'Choose a host first.' })
      .waitFor();
    await page.keyboard.press('Escape');
    await until(async () => !(await page.getByRole('tooltip').count()));
    const busy = button('busy');
    assert.equal(await attribute(busy, 'aria-busy'), 'true');
    assert(await busy.isEnabled(), 'busy keeps the focus');
    assert.equal(await attribute(button('toggled'), 'aria-pressed'), 'true');
    assert.equal(await attribute(button('expanded'), 'aria-expanded'), 'true');
    assert.equal(await attribute(button('default'), 'aria-pressed'), null);
    for (const state of ['disabled', 'reason', 'busy', 'toggled', 'expanded'])
      covered.add(`${component}/${state}`);
  }
  // The width is the same with "Connecting…" as with "Connect".
  for (let i = 0; i < 4; i++) {
    const width = async (state) =>
      (await box('Button', state).locator('.ui-btn').nth(i).boundingBox())
        .width;
    assert.equal(await width('busy'), await width('default'), 'busy width');
  }

  // Fields
  for (const [component, role, name] of [
    ['TextInput', 'textbox', 'Address'],
    ['TextArea', 'textbox', 'Notes'],
    ['Select', 'combobox', 'Authentication'],
  ]) {
    const field = (state) => box(component, state).getByRole(role, { name });
    assert(await field('disabled').isDisabled());
    covered.add(`${component}/disabled`);
    assert.equal(await attribute(field('invalid'), 'aria-invalid'), 'true');
    assert.match(await description(field('invalid')), /Enter a host name/);
    const alert = box(component, 'invalid').getByRole('alert');
    assert.equal(await alert.count(), 1);
    // Not the red box of the old forms.
    assert.deepEqual(await styleOf(alert, 'paddingLeft', 'borderTopWidth'), [
      ...['0px', '0px'],
    ]);
    covered.add(`${component}/invalid`);
    if (component === 'Select') continue;
    assert(!(await field('readonly').isEditable()));
    assert(await field('readonly').isEnabled());
    assert(await field('required').evaluate((input) => input.required));
    covered.add(`${component}/readonly`).add(`${component}/required`);
  }
  assert.match(
    await description(box('TextInput', 'default').locator('input')),
    /A name or an IP address/,
  );
  const select = box('Select', 'default').locator('select');
  await select.selectOption('key');
  assert.equal(await select.inputValue(), 'key');
  assert.equal(await select.locator('optgroup option').count(), 2);

  // Checkbox and radio buttons
  const check = (state) =>
    box('Checkbox', state).getByRole('checkbox', { name: 'Open at start' });
  assert(await check('disabled').isDisabled());
  assert.equal(await attribute(check('invalid'), 'aria-invalid'), 'true');
  assert(await check('checked').isChecked());
  assert(await check('mixed').evaluate((input) => input.indeterminate));
  assert.match(await description(check('default')), /without a connection/);
  await box('Checkbox', 'default').getByText('Open at start').click();
  assert(await check('default').isChecked(), 'the label belongs to it');
  for (const state of ['disabled', 'invalid', 'checked', 'mixed'])
    covered.add(`Checkbox/${state}`);
  for (const group of ['Protocol', 'View']) {
    const radio = (state, name) =>
      box('RadioGroup', state)
        .getByRole('radiogroup', { name: group })
        .getByRole('radio', { name });
    assert(await radio('checked', 'Password').isChecked());
    assert(await radio('disabled', 'Password').isDisabled());
    assert(await radio('disabled-option', 'Key').isDisabled());
    assert(await radio('disabled-option', 'Agent').isEnabled());
    assert.equal(
      await attribute(
        box('RadioGroup', 'invalid').getByRole('radiogroup', { name: group }),
        'aria-invalid',
      ),
      'true',
    );
    await radio('default', 'Password').focus();
    await page.keyboard.press('ArrowRight');
    assert(await radio('default', 'Key').isChecked());
    await page.keyboard.press('ArrowLeft');
  }
  for (const state of ['disabled', 'disabled-option', 'invalid', 'checked'])
    covered.add(`RadioGroup/${state}`);

  // Switch
  const toggle = (state) =>
    box('Switch', state).getByRole('switch', { name: 'Office VPN' });
  const checked = (state) => attribute(toggle(state), 'aria-checked');
  assert.equal(await checked('on'), 'true');
  assert.equal(await checked('off'), 'false');
  assert.equal(await checked('error'), 'false');
  assert.equal(await checked('reason'), 'true', 'keeps the last value');
  assert(await toggle('disabled').isDisabled());
  assert.equal(await attribute(toggle('reason'), 'aria-disabled'), 'true');
  await toggle('reason').click({ force: true });
  assert.equal(await checked('reason'), 'true', 'does nothing');
  assert.equal(await description(toggle('reason')), 'Choose a host first.');
  assert.equal(await attribute(toggle('busy'), 'aria-busy'), 'true');
  assert.equal(
    await description(toggle('busy')),
    'Connecting. Activate to cancel.',
  );
  assert.match(await description(toggle('error')), /refused the password/);
  await toggle('default').click();
  assert.equal(await checked('default'), 'true');
  for (const state of states.matrix.Switch) covered.add(`Switch/${state}`);

  // Tabs
  const tab = (state, name) =>
    box('Tabs', state).getByRole('tab', { name, exact: false });
  assert.equal(
    await attribute(tab('selected', 'Containers'), 'aria-selected'),
    'true',
  );
  assert.equal(await attribute(tab('busy', 'Images'), 'aria-busy'), 'true');
  assert(await tab('disabled', 'Volumes').isDisabled());
  await tab('disabled', 'Containers').focus();
  await page.keyboard.press('End');
  assert(await isFocused(tab('disabled', 'Images')), 'over a disabled tab');
  await box('Tabs', 'disabled')
    .getByRole('tabpanel', { name: 'Images' })
    .getByText('The images are listed here.')
    .waitFor();
  await page.keyboard.press('ArrowRight');
  assert(await isFocused(tab('disabled', 'Containers')), 'goes round');
  assert.equal(
    await box('Tabs', 'disabled').locator('[role=tab][tabindex="0"]').count(),
    1,
  );
  for (const state of ['disabled', 'busy', 'selected'])
    covered.add(`Tabs/${state}`);

  // Menu items
  for (const state of ['default', 'disabled', 'reason', 'checked']) {
    await box('MenuItem', state)
      .getByRole('button', { name: 'Actions' })
      .click();
    const menu = page.getByRole('menu', { name: 'File actions' });
    const item = menu.locator('[role^=menuitem]').nth(1);
    if (state === 'default') {
      const before = await styleOf(item, ...PAINT);
      await item.hover();
      await page.waitForTimeout(100);
      const hover = await styleOf(item, ...PAINT);
      assert.notDeepEqual(hover, before, 'MenuItem: hover');
      await page.mouse.down();
      assert.notDeepEqual(await styleOf(item, ...PAINT), hover);
      await page.mouse.move(0, 0);
      await page.mouse.up();
      await page.keyboard.press('Home');
      assert.equal(
        (
          await styleOf(menu.locator('[role=menuitem]').first(), 'outlineWidth')
        )[0],
        '2px',
      );
      for (const name of ['default', 'focus', 'hover', 'pressed'])
        covered.add(`MenuItem/${name}`);
    } else if (state === 'checked') {
      const marked = menu.getByRole('menuitemcheckbox', { name: 'Rename' });
      assert.equal(await attribute(marked, 'aria-checked'), 'true');
    } else {
      assert.equal(await attribute(item, 'aria-disabled'), 'true');
      if (state === 'reason')
        assert.equal(await description(item), 'The folder is read-only.');
      await item.click({ force: true });
      assert(await menu.isVisible(), 'a disabled item does nothing');
    }
    covered.add(`MenuItem/${state}`);
    await page.keyboard.press('Escape');
    await menu.waitFor({ state: 'detached' });
  }

  // Rows
  const row = (state) => box('ListRow', state).locator('.ui-row').first();
  assert.equal(await attribute(row('busy'), 'aria-busy'), 'true');
  assert.equal(await attribute(row('selected'), 'aria-selected'), 'true');
  assert.equal(await attribute(row('default'), 'aria-selected'), 'false');
  const bar = await row('selected').evaluate((element) => {
    const style = getComputedStyle(element, '::before');
    return [style.width, style.backgroundColor];
  });
  assert.deepEqual(bar, ['2px', 'rgb(245, 145, 69)'], 'the second mark');
  const chosen = await rest(row('selected-hover'));
  await row('selected-hover').hover();
  const over = await styleOf(row('selected-hover'), ...PAINT);
  assert.notDeepEqual(over, chosen);
  assert.notEqual(over[0], (await rest(row('busy')))[0]);
  assert.equal(await attribute(row('active'), 'tabindex'), '0');
  assert.notDeepEqual(await rest(row('active')), await rest(row('busy')));
  for (const state of ['busy', 'selected', 'selected-hover', 'active'])
    covered.add(`ListRow/${state}`);

  // Dialogs
  for (const [component, button, title] of [
    ['Dialog', 'Open dialog…', 'Rename web-1'],
    ['ConfirmDialog', 'Open confirmation…', 'Delete notes.txt?'],
  ])
    for (const state of ['default', ...states.matrix[component]]) {
      await box(component, state).getByRole('button', { name: button }).click();
      const dialog = page.getByRole('dialog', { name: title });
      await dialog.waitFor();
      await page.waitForTimeout(state === 'guard' ? 900 : 200);
      if (component === 'ConfirmDialog' || state === 'guard')
        assert((await description(dialog)).length > 3, 'is described');
      assert(
        await dialog.evaluate((element) =>
          element.contains(document.activeElement),
        ),
        'has the focus',
      );
      if (state === 'busy') {
        assert.equal(await attribute(dialog, 'aria-busy'), 'true');
        await page.keyboard.press('Escape');
        await page.mouse.click(3, 3);
        await page.waitForTimeout(150);
        assert(await dialog.isVisible(), 'a busy dialog stays');
        await shot(page, `${component}-busy`);
        // There is no way out of this specimen but a new page.
        await page.reload();
      } else {
        if (state === 'danger')
          assert.deepEqual(await styleOf(dialog, 'borderTopWidth'), ['3px']);
        if (state === 'error')
          await dialog
            .getByRole('alert')
            .filter({ hasText: 'refused' })
            .waitFor();
        if (state === 'long-text') {
          const [inside, title, footer] = await dialog.evaluate((element) => {
            const body = element.querySelector('.body');
            const limit = element.getBoundingClientRect();
            const rect = (name) =>
              element.querySelector(name).getBoundingClientRect();
            body.scrollTop = body.scrollHeight;
            return [
              body.scrollHeight > body.clientHeight &&
                limit.bottom <= innerHeight,
              rect('header').top >= limit.top,
              rect('footer').bottom <= limit.bottom,
            ];
          });
          assert(inside && title && footer, 'only the text scrolls');
        }
        await shot(page, `${component}-${state}`);
        await page.keyboard.press('Escape');
        await dialog.waitFor({ state: 'hidden' });
      }
      covered.add(`${component}/${state}`).add(`${component}/focus`);
    }

  // The rest
  const roles = { info: 'status', ok: 'status', warn: 'status', bad: 'alert' };
  for (const [tone, role] of Object.entries(roles))
    await box('Banner', tone).getByRole(role).getByText('was lost').waitFor();
  const shapes = new Set();
  for (const state of states.display.StatusDot)
    shapes.add(
      await box('StatusDot', state)
        .locator('svg')
        .evaluate((svg) =>
          [...svg.children]
            .map(
              (shape) =>
                shape.tagName + shape.classList[0] + shape.classList[1],
            )
            .join(),
        ),
    );
  assert.equal(shapes.size, 5, 'a shape for each state');
  const fills = new Set();
  for (const tone of states.display.Badge)
    fills.add(
      (await styleOf(box('Badge', tone).locator('.ui-badge'), 'color'))[0],
    );
  assert.equal(fills.size, 6);
  await box('Skeleton', 'default')
    .getByRole('progressbar', { name: 'Loading hosts' })
    .waitFor();
  await box('Spinner', 'labelled')
    .getByRole('progressbar', { name: 'Loading' })
    .waitFor();
  assert.equal(
    await box('Spinner', 'default').getByRole('progressbar').count(),
    0,
  );
  for (const state of ['default', 'compact'])
    await box('EmptyState', state)
      .getByRole('button', { name: 'Add tunnel' })
      .waitFor();
  for (const tone of states.display.Toast) {
    await box('Toast', tone).getByRole('button').click();
    const toast = page.locator('.ui-toast', { hasText: `Message ${tone}` });
    await toast.waitFor();
    assert.equal(
      await toast.evaluate((item) => item.classList.contains('app-error')),
      tone === 'bad',
    );
    await toast.getByRole('button', { name: 'Dismiss' }).click();
    await toast.waitFor({ state: 'detached' });
  }

  // A toolbar is one stop, and its text field another.
  const bar_ = box('Toolbar', 'default').getByRole('toolbar', {
    name: 'File tools',
  });
  await bar_.getByRole('button', { name: 'Up', exact: true }).focus();
  await page.keyboard.press('End');
  assert.equal(await focusedName(page), 'New');
  await page.keyboard.press('ArrowLeft');
  assert.equal(await focusedName(page), 'Upload');
  assert.equal(await bar_.locator('button[tabindex="0"]').count(), 1);
  await page.keyboard.press('Shift+Tab');
  assert.equal(await focusedName(page), 'Filter');
  await page.keyboard.press('Home');
  assert.equal(await focusedName(page), 'Filter', 'keys of the text stay');

  // Dividers
  const split = box('SplitPane', 'default');
  const divider = split.getByRole('separator', { name: 'Resize the list' });
  const now = async () => Number(await attribute(divider, 'aria-valuenow'));
  assert.equal(await now(), 40);
  await divider.focus();
  await page.keyboard.press('ArrowRight');
  assert.equal(await now(), 45);
  await page.keyboard.press('End');
  assert.equal(await now(), 80);
  await page.keyboard.press('Home');
  assert.equal(await now(), 20);
  await divider.dblclick();
  assert.equal(await now(), 50);
  const area = await split.locator('.ui-split').boundingBox();
  const grip = await divider.boundingBox();
  // Beside the 5 px that are seen.
  await page.mouse.move(grip.x - 2, grip.y + 20);
  await page.mouse.down();
  await page.mouse.move(area.x + area.width * 0.3, grip.y + 20, { steps: 4 });
  assert(Math.abs((await now()) - 30) <= 2, 'follows the pointer');
  await page.mouse.up();
  await split.locator('.split').evaluate((e) => (e.style.width = '200px'));
  await until(async () => !(await divider.count()), 'the collapse');

  for (const [component, list] of Object.entries(states.display))
    for (const state of [...states.always, ...list])
      covered.add(`${component}/${state}`);
  const missing = Object.entries(states.matrix).flatMap(([component, list]) =>
    [...states.always, ...list]
      .map((state) => `${component}/${state}`)
      .filter((name) => !covered.has(name)),
  );
  assert.deepEqual(missing, [], 'every state of the matrix was checked');

  await page.mouse.click(1, 1);
  await shot(page, 'states', { fullPage: true });
  assert.deepEqual(await contrastProblems(page), []);
  assert.deepEqual(await accessibilityProblems(page), []);
  assert.deepEqual(await targetProblems(page, 28), []);
  assert.deepEqual(await cutText(page), []);
  await page.close();
}

// --- Overlays -------------------------------------------------------------

const logOf = (page) => page.locator('#log').textContent();
const button = (page, name) => page.getByRole('button', { name, exact: true });

async function testDialogs() {
  const page = await open('lab', {}, '&rows=50');
  const edit = button(page, 'Edit form…');
  const form = page.getByRole('dialog', { name: 'Edit host' });

  // The first field, a trap for Tab, and back to the opener.
  await edit.focus();
  await page.keyboard.press('Enter');
  await form.waitFor();
  assert(await isFocused(form.getByRole('textbox', { name: 'Name' })));
  const seen = [];
  for (let i = 0; i < 6; i++) {
    seen.push(await focusedName(page));
    assert(await form.evaluate((d) => d.contains(document.activeElement)));
    await page.keyboard.press('Tab');
  }
  assert.deepEqual(seen.slice(2), ['More', 'Cancel', 'Save', 'Close']);
  assert(await isFocused(form.getByRole('textbox', { name: 'Name' })));
  await page.keyboard.press('Shift+Tab');
  assert.equal(await focusedName(page), 'Close', 'round the other way');
  // The page behind is inert.
  assert.equal(
    await edit.evaluate((e) => (e.focus(), document.activeElement === e)),
    false,
  );
  // Escape closes the menu first, then the dialog.
  await button(form, 'More').click();
  await page.getByRole('menuitem', { name: 'Duplicate' }).waitFor();
  await page.keyboard.press('Escape');
  await page.getByRole('menuitem').first().waitFor({ state: 'detached' });
  assert(await isFocused(button(form, 'More')));
  assert(await form.isVisible());
  let reached = 0;
  await page.exposeFunction('escaped', () => reached++);
  await page.evaluate(() =>
    window.addEventListener('keydown', (e) => e.key === 'Escape' && escaped()),
  );
  await page.keyboard.press('Escape');
  await form.waitFor({ state: 'hidden' });
  assert(await isFocused(edit), 'focus returns');
  assert.equal(reached, 0, 'the page does not see that Escape');
  await page.keyboard.press('Escape');
  await until(() => reached === 1, 'an Escape with nothing open');

  // Backdrop: closes, but not after a change and not after a drag out.
  const backdrop = () => page.mouse.click(5, 890);
  await edit.click();
  const box = await form.boundingBox();
  await page.mouse.move(box.x + 30, box.y + 30);
  await page.mouse.down();
  await page.mouse.move(5, 890);
  await page.mouse.up();
  assert(await form.isVisible(), 'a press that began inside');
  await backdrop();
  await form.waitFor({ state: 'hidden' });
  await edit.click();
  await form.getByRole('textbox', { name: 'Name' }).fill('');
  await form.getByRole('alert').filter({ hasText: 'Enter a name.' }).waitFor();
  await backdrop();
  await page.waitForTimeout(150);
  assert(await form.isVisible(), 'changed fields are kept');
  await button(form, 'Close').click();
  await form.waitFor({ state: 'hidden' });
  assert.match(await logOf(page), /close escape\nclose backdrop\nclose button/);

  // Two dialogs: one Escape each, and each returns the focus.
  await button(page, 'Open two…').click();
  const outer = page.getByRole('dialog', { name: 'Outer' });
  await button(outer, 'Open inner…').click();
  const inner = page.getByRole('dialog', { name: 'Inner?' });
  await inner.waitFor();
  assert.equal(await focusedName(page), 'Cancel', 'the safe button');
  await page.keyboard.press('Escape');
  await inner.waitFor({ state: 'hidden' });
  assert(await outer.isVisible());
  assert.equal(await focusedName(page), 'Open inner…');
  await page.keyboard.press('Escape');
  await outer.waitFor({ state: 'hidden' });
  assert.equal(await focusedName(page), 'Open two…');

  // The opener is gone: the active tab gets the focus.
  await button(page, 'Delete me…').click();
  assert.equal(await focusedName(page), 'Cancel');
  await button(page, 'Delete button').click();
  await until(async () => (await focusedName(page)) === 'Active tab');

  // A dialog gives the focus back to a button with a tooltip: the tooltip
  // opens for the keyboard, and not after a pointer click.
  const tipped = button(page, 'Tipped opener…');
  const tooltip = page.getByRole('tooltip');
  await tipped.focus();
  await page.keyboard.press('Enter');
  await form.waitFor();
  await page.keyboard.press('Escape');
  await form.waitFor({ state: 'hidden' });
  await until(() => isFocused(tipped), 'the opener with a tooltip');
  await page.waitForTimeout(100);
  assert.deepEqual(
    errors.filter((error) => error.includes('effect_in_teardown')),
    [],
    'A3: a tooltip opens while a closing dialog gives the focus back',
  );
  await tooltip.filter({ hasText: 'Opens the form again' }).waitFor();
  await page.keyboard.press('Escape');
  await tooltip.waitFor({ state: 'detached' });
  await tipped.click();
  await form.waitFor();
  await button(form, 'Cancel').click();
  await form.waitFor({ state: 'hidden' });
  await page.mouse.move(0, 0);
  await page.waitForTimeout(700);
  assert.equal(await tooltip.count(), 0);

  // A name to type, and a second question.
  await button(page, 'Delete volume…').click();
  const typed = page.getByRole('dialog', { name: 'Delete volume db-data?' });
  const final = button(typed, 'Delete volume');
  assert.equal(await attribute(final, 'aria-disabled'), 'true');
  assert.equal(await description(final), 'Type db-data first.');
  await final.click({ force: true });
  assert(await typed.isVisible());
  await typed.getByRole('checkbox', { name: /Also delete/ }).check();
  const name = typed.getByRole('textbox', { name: 'Type db-data to confirm' });
  await name.fill('db-dat');
  await name.press('Enter');
  assert(await typed.isVisible());
  await name.fill('db-data');
  assert.equal(await attribute(final, 'aria-disabled'), null);
  await name.press('Enter');
  await page.waitForTimeout(300);
  assert(await typed.isVisible(), 'A4: Enter in the name field confirms');
  assert.doesNotMatch(await logOf(page), /deleted/);
  await final.click();
  await typed.waitFor({ state: 'hidden' });
  assert.match(await logOf(page), /deleted true/);

  // Narrow: the action stands above Cancel.
  await page.setViewportSize({ width: 380, height: 800 });
  await button(page, 'Delete volume…').click();
  await typed.waitFor();
  await page.waitForTimeout(200);
  const [top, below] = [
    await final.boundingBox(),
    await button(typed, 'Cancel').boundingBox(),
  ];
  assert(top.y < below.y && top.width === below.width);
  await shot(page, 'dialog-narrow');
  await page.close();
}

async function testGuard() {
  const page = await open('lab', {}, '&rows=10');
  const dialog = page.getByRole('dialog', { name: 'Password required' });
  const field = dialog.getByRole('textbox', { name: 'Password' });
  const show = () => page.evaluate(() => lab.open('guarded'));
  const onDialog = () => isFocused(dialog);

  // Nobody was typing: the field after 700 ms, not before.
  await button(page, 'Edit form…').focus();
  await show();
  await dialog.waitFor();
  const start = Date.now();
  assert(await onDialog(), 'the question itself is read');
  assert(await button(dialog, 'Forget old key').isDisabled());
  assert.equal(
    await dialog.getByRole('button', { name: 'Show password' }).count(),
    0,
  );
  await page.keyboard.type('ls');
  await page.keyboard.press('Enter');
  await page.keyboard.press('Tab');
  if (Date.now() - start < 600) assert(await onDialog(), 'Tab too');
  await until(() => isFocused(field), 'the field');
  assert(Date.now() - start >= 600, 'only after the pause');
  assert.equal(await field.inputValue(), '', 'keys for the page went nowhere');
  assert.doesNotMatch(await logOf(page), /answer/);
  await field.fill('synthetic');
  await field.press('Enter');
  assert.match(await logOf(page), /answer synthetic/);
  await page.keyboard.press('Escape');
  await dialog.waitFor({ state: 'hidden' });
  assert(await isFocused(button(page, 'Edit form…')));

  // Someone typed elsewhere: the focus stays on the question.
  const other = page.getByRole('textbox', { name: 'Page field' });
  await other.focus();
  await page.keyboard.type('some ');
  await show();
  await page.keyboard.type('text');
  await dialog
    .getByRole('status')
    .filter({ hasText: 'You were typing.' })
    .waitFor();
  assert(await onDialog());
  await page.keyboard.press('Tab');
  assert(await isFocused(field), 'Tab is the way in');
  // Keys in a row do not press the dangerous button; after a pause they do.
  await page.keyboard.press('Tab');
  await page.keyboard.press('Tab');
  assert.equal(await focusedName(page), 'Forget old key');
  await page.keyboard.press('Enter');
  await dialog.getByText('Keys came too quickly.').waitFor();
  assert.doesNotMatch(await logOf(page), /forgot/);
  await page.waitForTimeout(800);
  await page.keyboard.press('Enter');
  await until(async () => /forgot/.test(await logOf(page)));
  // Escape works at once in the next question.
  await page.keyboard.press('Escape');
  await dialog.waitFor({ state: 'hidden' });
  assert(await isFocused(other));
  assert.equal(await other.inputValue(), 'some ');
  await show();
  await dialog.waitFor();
  await page.keyboard.press('Escape');
  await dialog.waitFor({ state: 'hidden' });

  // A key held since before does not answer.
  await button(page, 'Edit form…').focus();
  await show();
  await page.waitForTimeout(800);
  await dialog.getByRole('button', { name: 'Cancel' }).focus();
  await page.evaluate(() => {
    const target = document.activeElement;
    const options = { key: 'Enter', bubbles: true, cancelable: true };
    window.heldRefused = !target.dispatchEvent(
      new KeyboardEvent('keydown', { ...options, repeat: true }),
    );
    window.releaseRefused = !target.dispatchEvent(
      new KeyboardEvent('keyup', { ...options, key: ' ' }),
    );
  });
  assert.deepEqual(
    await page.evaluate(() => [window.heldRefused, window.releaseRefused]),
    [true, true],
  );
  await page.keyboard.press('Escape');
  await dialog.waitFor({ state: 'hidden' });

  // One question after another: each starts with a pause of its own.
  const one = page.getByRole('dialog', { name: 'Question 1' });
  const two = page.getByRole('dialog', { name: 'Question 2' });
  const answer = page.getByRole('textbox', { name: 'Answer' });
  const opener = button(page, 'Edit form…');
  await opener.focus();
  await page.evaluate(() => lab.open('questions'));
  await one.waitFor();
  await until(() => isFocused(answer), 'the first field');
  await page.keyboard.type('one');
  await page.keyboard.press('Enter');
  await page.keyboard.type('two');
  await page.keyboard.press('Enter');
  await two.waitFor();
  assert(await isFocused(two), 'the second question is read');
  assert.match(await logOf(page), /1:one/);
  assert.doesNotMatch(await logOf(page), /2:/);
  assert.equal(await answer.inputValue(), '');
  // Answered here, which is not typing elsewhere.
  await until(() => isFocused(answer), 'the second field');
  assert.equal(await two.getByText('You were typing.').count(), 0);
  await page.keyboard.type('two');
  await page.keyboard.press('Enter');
  await two.waitFor({ state: 'hidden' });
  assert.match(await logOf(page), /2:two/);
  assert(await isFocused(opener), 'back to the first opener');
  // Replaced under someone who types: they have to choose to go in.
  await page.evaluate(() => (lab.ask(1), lab.open('questions')));
  await until(() => isFocused(answer));
  await page.keyboard.type('hal');
  await page.evaluate(() => lab.ask(2));
  await page.keyboard.type('f');
  await two.getByText('You were typing.').waitFor();
  assert(await isFocused(two));
  assert.equal(await answer.inputValue(), '');
  // What was typed for the old question does not keep this one open.
  await page.mouse.click(5, 890);
  await two.waitFor({ state: 'hidden' });

  // A click beside a question that it must not answer is no answer to it, so
  // the next one does not take the focus as if it had been answered here.
  await opener.focus();
  await page.evaluate(
    () => (lab.beside(false), lab.ask(1), lab.open('questions')),
  );
  await until(() => isFocused(answer), 'the first field again');
  await page.mouse.click(5, 890);
  assert(await one.isVisible(), 'the question stays');
  await page.evaluate(() => lab.ask(2));
  await two.getByText('You were typing.').waitFor();
  assert(await isFocused(two));
  await page.keyboard.press('Escape');
  await two.waitFor({ state: 'hidden' });
  await page.evaluate(() => lab.beside(true));

  // ConfirmDialog holds back its final button by itself.
  const forget = page.getByRole('dialog', { name: /^Forget the key/ });
  const verb = button(forget, 'Forget key');
  await opener.focus();
  await page.evaluate(() => lab.open('forget'));
  await forget.waitFor();
  assert(await verb.isDisabled());
  await until(async () => (await focusedName(page)) === 'Cancel');
  await page.keyboard.press('x');
  await page.keyboard.press('Tab');
  assert(await isFocused(verb));
  await page.keyboard.press('Enter');
  await forget.getByText('Keys came too quickly.').waitFor();
  assert.doesNotMatch(await logOf(page), /forget/);
  await page.waitForTimeout(800);
  await page.keyboard.press('Enter');
  await forget.waitFor({ state: 'hidden' });
  assert.match(await logOf(page), /forget web-1/);
  // A name belongs to one question. Enter in its field confirms nothing; the
  // button does, by a key while it has the focus.
  await page.evaluate(() => lab.open('forget-typed'));
  const typedName = forget.getByRole('textbox');
  await until(async () => (await focusedName(page)) === 'Cancel');
  await typedName.focus();
  await page.keyboard.type('web-1');
  assert.equal(await attribute(verb, 'aria-disabled'), null);
  await page.evaluate(() => lab.host('web-2'));
  await until(() => isFocused(forget), 'the question about web-2');
  assert.equal(await typedName.inputValue(), '');
  await page.waitForTimeout(800);
  assert.equal(await description(verb), 'Type web-2 first.');
  await typedName.focus();
  await page.keyboard.type('web-2');
  await page.keyboard.press('Enter');
  await page.waitForTimeout(800);
  assert(await forget.isVisible(), 'A4: Enter in the name field confirms');
  assert.doesNotMatch(await logOf(page), /forget web-2/);
  await verb.focus();
  await page.keyboard.press('Enter');
  await forget.waitFor({ state: 'hidden' });
  assert.match(await logOf(page), /forget web-2/);
  await page.close();
}

async function testMenus() {
  const page = await open('lab', {}, '&rows=10');
  const trigger = button(page, 'Actions for web-1');
  const menu = page.getByRole('menu', { name: 'Host actions' });
  assert.equal(await attribute(trigger, 'aria-haspopup'), 'menu');
  assert.equal(await attribute(trigger, 'aria-expanded'), 'false');
  await trigger.focus();
  await page.keyboard.press('ArrowDown');
  await menu.waitFor();
  assert.equal(await attribute(trigger, 'aria-expanded'), 'true');
  assert.equal(
    await attribute(trigger, 'aria-controls'),
    await attribute(menu, 'id'),
  );
  const at = async () => (await focusedName(page)).split(/\s{2,}|\n/)[0];
  assert.equal(await at(), 'Files');
  await page.keyboard.press('ArrowUp');
  assert.equal(await at(), 'Delete…', 'goes round');
  await page.keyboard.press('ArrowDown');
  await page.keyboard.press('ArrowDown');
  assert.equal(await at(), 'Scripts');
  await page.keyboard.press('End');
  assert.equal(await at(), 'Delete…');
  await page.keyboard.press('Home');
  await page.keyboard.type('sc');
  assert.equal(await at(), 'Scripts', 'typing jumps');
  await page.keyboard.press('Enter');
  await menu.waitFor({ state: 'detached' });
  assert(await isFocused(trigger));
  assert.match(await logOf(page), /scripts/);
  await page.keyboard.press('ArrowUp');
  assert.equal(await at(), 'Delete…', 'from the end');
  await page.keyboard.press('Escape');
  await menu.waitFor({ state: 'detached' });
  assert(await isFocused(trigger));

  // The button closes it again; a click elsewhere closes it and counts.
  await trigger.click();
  await menu.waitFor();
  await trigger.click();
  await menu.waitFor({ state: 'detached' });
  await trigger.click();
  await menu.waitFor();
  await page.getByRole('textbox', { name: 'Page field' }).click();
  await menu.waitFor({ state: 'detached' });
  assert(await isFocused(page.getByRole('textbox', { name: 'Page field' })));
  // A reason counts as it does in Button: not with `disabled: false`.
  await trigger.click();
  const docker = menu.getByRole('menuitem', { name: 'Docker' });
  assert.equal(await attribute(docker, 'aria-disabled'), 'true');
  assert.equal(await description(docker), 'Turn on SSH first.');
  await docker.click({ force: true });
  assert(await menu.isVisible());
  const logs = menu.getByRole('menuitem', { name: 'Logs' });
  assert.equal(await attribute(logs, 'aria-disabled'), null);
  assert.equal(await attribute(logs, 'aria-describedby'), null);
  assert.equal(await menu.getByText('Choose a host first.').count(), 0);
  await logs.click();
  await menu.waitFor({ state: 'detached' });
  assert.match(await logOf(page), /logs$/);
  // A dialog that an item opens gives the focus back to the button.
  await trigger.click();
  await page.getByRole('menuitem', { name: 'Delete…' }).click();
  await page.getByRole('dialog', { name: /Delete volume/ }).waitFor();
  await page.keyboard.press('Escape');
  await until(() => isFocused(trigger), 'the button of the menu');

  // Context menu: right click, the Menu key, Shift+F10.
  const area = page.getByRole('button', { name: 'Context area' });
  const pane = page.getByRole('menu', { name: 'Pane menu' });
  for (const ask of [
    () => area.click({ button: 'right' }),
    async () => (await area.focus(), page.keyboard.press('ContextMenu')),
    async () => (await area.focus(), page.keyboard.press('Shift+F10')),
  ]) {
    await page.waitForTimeout(550);
    await ask();
    await pane.waitFor();
    assert.equal(await pane.count(), 1);
    await page.keyboard.press('Escape');
    await pane.waitFor({ state: 'detached' });
  }
  // It stays inside the window.
  await page.evaluate(() => {
    const spot = document.querySelector('.target');
    spot.style.cssText = 'position:fixed;right:0;bottom:0';
  });
  await page.waitForTimeout(550);
  await area.click({ button: 'right' });
  const box = await pane.boundingBox();
  assert(box.x + box.width <= 1280 && box.y + box.height <= 900);
  await page.keyboard.press('Escape');

  // Tooltip: late under the pointer, at once for the keyboard.
  const tipped = button(page, 'With tooltip');
  const tooltip = page.getByRole('tooltip');
  await tipped.hover();
  await page.waitForTimeout(250);
  assert.equal(await tooltip.count(), 0);
  await tooltip.filter({ hasText: 'Opens a terminal' }).waitFor();
  assert.match(await tooltip.textContent(), /\?/, 'with its keys');
  await page.mouse.move(0, 0);
  await tooltip.waitFor({ state: 'detached' });
  await page.keyboard.press('Shift');
  await tipped.focus();
  assert.equal(await tooltip.count(), 1);
  assert.match(await description(tipped), /Opens a terminal/);
  await page.keyboard.press('Escape');
  await tooltip.waitFor({ state: 'detached' });
  assert.equal(await attribute(tipped, 'aria-describedby'), null);
  await page.close();
}

async function testControls() {
  const page = await open('lab', {}, '&rows=10');
  // A toolbar stays one stop while its links change, also by an attribute alone.
  const tools = page.getByRole('toolbar', { name: 'Lab tools' });
  const stops = () =>
    tools
      .locator('button, a')
      .evaluateAll((all) => all.map((control) => control.tabIndex));
  assert.deepEqual(await stops(), [0, -1, -1]);
  for (const change of ['links', 'stop'])
    for (const on of [true, false]) {
      await page.evaluate(([change, on]) => lab[change](on), [change, on]);
      await page.waitForTimeout(50);
      assert.deepEqual(await stops(), [0, -1, -1], `toolbar: ${change} ${on}`);
    }
  // The switch waits for its parent, and cancels while it is busy.
  const vpn = page.getByRole('switch', { name: 'Lab VPN' });
  await vpn.focus();
  await page.keyboard.press('Space');
  assert.equal(await attribute(vpn, 'aria-busy'), 'true');
  assert.equal(await attribute(vpn, 'aria-checked'), 'false');
  await page
    .locator('[aria-live=polite]')
    .filter({ hasText: 'Lab VPN: Connecting' })
    .waitFor({ state: 'attached' });
  await page.keyboard.press('Enter');
  assert.equal(await attribute(vpn, 'aria-busy'), null);
  assert.match(await logOf(page), /switch true\nswitch false/);
  await vpn.click();
  await button(page, 'Finish connecting').click();
  assert.equal(await attribute(vpn, 'aria-checked'), 'true');

  // A held Enter presses once.
  const plain = button(page, 'With tooltip');
  await plain.focus();
  await page.keyboard.down('Enter');
  await page.keyboard.down('Enter');
  await page.keyboard.down('Enter');
  await page.keyboard.up('Enter');
  assert.equal((await logOf(page)).match(/click/g).length, 1);

  const search = page.getByRole('searchbox', { name: 'Search' });
  await search.fill('web');
  await search.press('Escape');
  assert.equal(await search.inputValue(), '');
  await search.fill('web');
  await button(page, 'Clear').click();
  assert.equal(await search.inputValue(), '');
  assert(await isFocused(search));
  const secret = page.getByRole('textbox', { name: 'Secret (optional)' });
  assert.equal(await attribute(secret, 'type'), 'password');
  const show = button(page, 'Show password');
  await show.click();
  assert.equal(await attribute(secret, 'type'), 'text');
  assert.equal(await attribute(show, 'aria-pressed'), 'true');
  const script = page.getByRole('textbox', { name: 'Script' });
  await script.fill('echo');
  await script.press('Enter');
  await script.press('Control+Enter');
  assert.equal(await script.inputValue(), 'echo\n');
  assert.match(await logOf(page), /run/);

  // slow(): nothing, then a skeleton that stays a moment.
  const wait = page.locator('#slow');
  await page.evaluate(() => lab.pending(true));
  await page.waitForTimeout(60);
  assert.equal(await wait.textContent(), 'none');
  await until(async () => (await wait.textContent()) === 'skeleton');
  await page.evaluate(() => lab.pending(false));
  await page.waitForTimeout(80);
  assert.equal(await wait.textContent(), 'skeleton');
  await until(async () => (await wait.textContent()) === 'none');
  await page.evaluate(() => lab.pending(true));
  await until(async () => (await wait.textContent()) === 'message');
  await page.evaluate(() => lab.pending(false));

  // optimistic(): at once, one at a time, the last wins, back on failure.
  const pinned = page.locator('#pinned');
  await page.evaluate(() => {
    lab.pin('a', true, 80);
    lab.pin('b', true, 20);
    lab.pin('c', true, 20);
  });
  assert.equal(await pinned.textContent(), 'c');
  await until(async () => /pin c true/.test(await logOf(page)));
  assert.doesNotMatch(await logOf(page), /sent b/);
  await page.evaluate(() => {
    lab.pin('d', false, 60);
    lab.pin('e', false, 20);
  });
  assert.equal(await pinned.textContent(), 'e');
  await until(async () => (await pinned.textContent()) === 'c', 'the undo');
  const failed = page.locator('.ui-toast.app-error');
  await failed.getByText('Could not pin web-1.').waitFor();
  assert.equal(await failed.count(), 1);
  await failed.getByRole('button', { name: 'Try again' }).click();
  assert.equal(await pinned.textContent(), 'e');
  await page.close();
}

async function testToasts() {
  const page = await open('lab', {}, '&rows=10');
  const toasts = page.locator('.ui-toast');
  const polite = page.locator('.live[aria-live=polite]');
  const assertive = page.locator('.live[aria-live=assertive]');
  await page.evaluate(() => {
    window.shift = 0;
    window.shifted = [];
    new PerformanceObserver((list) => {
      for (const entry of list.getEntries()) {
        window.shift += entry.value;
        for (const { node, previousRect, currentRect } of entry.sources)
          window.shifted.push(
            `${node?.className ?? node} ${JSON.stringify([previousRect, currentRect])}`,
          );
      }
    }).observe({ type: 'layout-shift' });
    window.before = document
      .querySelector('main')
      .getBoundingClientRect().height;
  });
  const raise = (options) =>
    page.evaluate((options) => {
      const { act, ...rest } = options;
      if (act) rest.action = { label: act, run: () => (window.acted = act) };
      lab.toast(rest);
    }, options);

  await button(page, 'Edit form…').focus();
  for (let i = 1; i <= 5; i++)
    await raise({ text: `Toast ${i}`, sticky: true });
  assert.equal(await toasts.count(), 3, 'three at most');
  // Said when raised, also the ones that wait.
  await polite.getByText('Toast 5').waitFor({ state: 'attached' });
  assert.equal(await page.getByRole('alert').count(), 0);
  assert.equal(
    await page.getByRole('status').count(),
    2 - 2 + (await page.locator('output').count()),
  );
  await button(page, '+2 more').click();
  assert.equal(await toasts.count(), 5);
  await raise({ text: 'Bad news', tone: 'bad', key: 'k' });
  await assertive.getByText('Bad news').waitFor({ state: 'attached' });
  await raise({ text: 'Worse news', tone: 'bad', key: 'k' });
  assert.equal(await page.locator('.app-error').count(), 1, 'the same key');
  assert.deepEqual(
    await page.evaluate(() => [
      window.shift,
      document.querySelector('main').getBoundingClientRect().height -
        window.before,
    ]),
    [0, 0],
    `nothing moves: ${await page.evaluate(() => window.shifted.join('\n'))}`,
  );
  const place = await page.getByTestId('toast-region').boundingBox();
  assert(Math.abs(place.x + place.width - 1268) <= 1 && place.width === 360);
  assert(Math.abs(place.y + place.height - (900 - 28 - 12)) <= 1);
  await shot(page, 'toasts');

  // "Go to message", Escape, and back.
  await button(page, 'Edit form…').focus();
  const go = () =>
    page.evaluate(async () => {
      const { focusToast } = await import('/src/lib/toast.svelte.ts');
      return focusToast();
    });
  assert.equal(await go(), true);
  assert.match(await focusedName(page), /Worse news/);
  await page.keyboard.press('Escape');
  await until(async () => (await toasts.count()) === 5);
  assert.equal(await focusedName(page), 'Edit form…');
  while (await toasts.count())
    await toasts.first().getByRole('button', { name: 'Dismiss' }).click();
  assert.equal(await go(), false);

  // Raised by an effect: once, also after the announcement is taken away.
  for (const [lose, text] of [
    ['lose', 'Connection lost'],
    ['loseKeyed', 'Tunnel lost'],
  ]) {
    const said = assertive.getByText(text);
    await page.evaluate(([lose, text]) => lab[lose](text), [lose, text]);
    await toasts.getByText(text).waitFor();
    await page.waitForTimeout(100);
    assert.equal(await toasts.count(), 1, `${lose}: one toast`);
    assert.equal(await said.count(), 1, `${lose}: said once`);
    await until(async () => !(await said.count()), 'taken away');
    await page.waitForTimeout(100);
    assert.equal(await toasts.count(), 1, `${lose}: still one`);
    assert.equal(await said.count(), 0, `${lose}: not said again`);
    await toasts.getByRole('button', { name: 'Dismiss' }).click();
    await until(async () => !(await toasts.count()));
  }

  await page.evaluate(() => lab.hear('Only said'));
  await polite.getByText('Only said').first().waitFor({ state: 'attached' });
  await page.waitForTimeout(100);
  assert.equal(await polite.getByText('Only said').count(), 1);

  // "+2 more" with the keyboard goes on to the first message that waited.
  const field = page.getByRole('textbox', { name: 'Script' });
  await field.focus();
  for (let i = 1; i <= 5; i++) await raise({ text: `Key ${i}`, sticky: true });
  await button(page, '+2 more').focus();
  await page.keyboard.press('Enter');
  await until(async () => /Key 4/.test(await focusedName(page)), 'Key 4');
  // A window that loses the focus and gets it back forgets nothing.
  await page.evaluate(() => {
    const target = document.activeElement;
    target.dispatchEvent(new FocusEvent('focusout', { bubbles: true }));
    target.dispatchEvent(new FocusEvent('focusin', { bubbles: true }));
  });
  await page.keyboard.press('Escape');
  await until(() => isFocused(field), 'back to the field');
  assert.equal(await toasts.count(), 4);
  while (await toasts.count())
    await toasts.first().getByRole('button', { name: 'Dismiss' }).click();
  // Meanwhile the clock of a focused toast stands still.
  await raise({ text: 'Suspended' });
  assert.equal(await go(), true);
  await page.evaluate(() =>
    document.activeElement.dispatchEvent(
      new FocusEvent('focusout', { bubbles: true }),
    ),
  );
  await page.waitForTimeout(5500);
  assert.equal(await toasts.count(), 1, 'paused in another window');
  await page.keyboard.press('Escape');
  await until(async () => !(await toasts.count()));

  // Under a modal they are held, silent, and shown when it closes.
  await button(page, 'Edit form…').click();
  await page.getByRole('dialog', { name: 'Edit host' }).waitFor();
  await raise({ text: 'Held', act: 'Undo' });
  await page.waitForTimeout(100);
  assert.equal(await toasts.count(), 0);
  assert.equal(
    await polite.textContent().then((t) => t.includes('Held')),
    false,
  );
  await page.keyboard.press('Escape');
  await toasts.getByText('Held').waitFor();
  await polite.getByText('Held Undo.').waitFor({ state: 'attached' });
  await toasts.getByRole('button', { name: 'Undo' }).click();
  await until(() => page.evaluate(() => window.acted === 'Undo'));
  assert.equal(await toasts.count(), 0);
  // The same below a dialog that the kit does not know.
  await page.evaluate(() => {
    const old = document.createElement('dialog');
    old.id = 'old';
    document.body.append(old);
    old.showModal();
    lab.toast({ text: 'Old dialog', sticky: true });
  });
  await page.waitForTimeout(100);
  assert.equal(await toasts.count(), 0);
  await page.evaluate(() => document.querySelector('#old').close());
  await toasts.getByText('Old dialog').waitFor();
  await toasts.getByRole('button', { name: 'Dismiss' }).click();

  // 5 s, and the clock stands still under the pointer.
  await raise({ text: 'Short' });
  const began = Date.now();
  await toasts.getByText('Short').hover();
  await page.waitForTimeout(5500);
  assert.equal(await toasts.count(), 1, 'paused');
  await page.mouse.move(0, 0);
  const left = Date.now();
  await toasts.waitFor({ state: 'detached' });
  assert(Date.now() - left < 6000 && Date.now() - began > 5500);
  await page.setViewportSize({ width: 600, height: 800 });
  await raise({ text: 'Narrow', sticky: true });
  const narrow = await toasts.boundingBox();
  assert(narrow.y < 100 && narrow.width > 560, 'at the top, full width');
  await page.close();
}

async function testOverlayStack() {
  const page = await open('lab', {}, '&rows=10');
  const isOpen = () =>
    page.evaluate(async () => {
      const kit = await import('/src/lib/overlays.ts');
      return [kit.isModalOpen(), kit.isOverlayOpen()];
    });
  assert.deepEqual(await isOpen(), [false, false]);
  await button(page, 'Actions for web-1').click();
  assert.deepEqual(await isOpen(), [false, true], 'a menu is not modal');
  await page.keyboard.press('Escape');
  await button(page, 'Edit form…').click();
  assert.deepEqual(await isOpen(), [true, true]);
  // An SSH prompt over a dialog of the kit: Escape belongs to the prompt.
  await page.evaluate(() => {
    const old = document.createElement('dialog');
    old.id = 'old';
    old.tabIndex = -1;
    old.addEventListener('keydown', (e) => {
      if (e.key === 'Escape') (e.preventDefault(), old.close());
    });
    document.body.append(old);
    old.showModal();
    old.focus();
  });
  await page.keyboard.press('Escape');
  const form = page.getByRole('dialog', { name: 'Edit host' });
  assert.equal(await page.locator('#old[open]').count(), 0);
  assert(await form.isVisible());
  await page.keyboard.press('Escape');
  await form.waitFor({ state: 'hidden' });
  assert.deepEqual(await isOpen(), [false, false]);
  await page.evaluate(() => {
    const old = document.createElement('div');
    old.setAttribute('aria-modal', 'true');
    document.body.append(old);
  });
  assert.deepEqual(await isOpen(), [true, true], 'the old dialogs count');
  await page.close();
}

// --- Lists ----------------------------------------------------------------

async function testLists() {
  const page = await open('lab');
  const frame = (name) => page.locator(`[data-list=${name}]`);
  const rows = (name) => frame(name).locator('.ui-row');
  const scrollTop = (name) =>
    frame(name)
      .locator('.ui-list')
      .evaluate((list) => list.scrollTop);
  const inSight = (name, text) =>
    frame(name).evaluate((element, text) => {
      const box = element.getBoundingClientRect();
      const head = element.querySelector('.head')?.offsetHeight ?? 0;
      const row = [...element.querySelectorAll('.ui-row')].find((row) =>
        row.textContent.trim().startsWith(text),
      );
      const rect = row?.getBoundingClientRect();
      return (
        !!rect &&
        rect.top >= box.top + head - 1 &&
        rect.bottom <= box.bottom + 1
      );
    }, text);
  const current = async () => (await focusedName(page)).split(/\s/)[0];

  // Ten thousand rows, a few of them in the page.
  const list = page.getByRole('listbox', { name: 'Many hosts' });
  await list.waitFor();
  assert((await rows('listbox').count()) <= 9 + 1 + 16);
  const first = rows('listbox').first();
  assert.equal(await attribute(first, 'aria-setsize'), '10000');
  assert.equal(await attribute(first, 'aria-posinset'), '1');
  assert.equal(await attribute(list, 'aria-multiselectable'), 'true');

  // One stop for Tab, then the arrows.
  await page.getByRole('textbox', { name: 'Script' }).focus();
  await page.keyboard.press('Tab');
  assert.equal(await current(), 'host-0');
  await page.keyboard.press('Tab');
  assert(
    await rows('grid')
      .first()
      .evaluate((e) => e === document.activeElement),
  );
  await page.keyboard.press('Shift+Tab');
  assert.equal(await current(), 'host-0');
  for (let i = 0; i < 12; i++) await page.keyboard.press('ArrowDown');
  assert.equal(await current(), 'host-12');
  assert(await inSight('listbox', 'host-12'));
  await page.keyboard.press('End');
  assert.equal(await current(), 'host-9999');
  assert(await inSight('listbox', 'host-9999'));
  assert.equal(await frame('listbox').locator('[tabindex="0"]').count(), 1);
  await page.keyboard.press('PageUp');
  const paged = Number((await current()).slice(5));
  assert(paged < 9995 && paged > 9985, `Page up went to ${paged}`);
  await page.keyboard.press('Home');
  assert.equal(await current(), 'host-0');
  await page.keyboard.type('host-77');
  assert.equal(await current(), 'host-77', 'typing jumps');
  await page.waitForTimeout(550);

  // Selection.
  const picked = () =>
    frame('listbox')
      .locator('[aria-selected=true]')
      .evaluateAll((all) => all.map((row) => Number(row.dataset.index)));
  await page.keyboard.press('Space');
  assert.deepEqual(await picked(), [77]);
  await page.keyboard.press('Shift+ArrowDown');
  await page.keyboard.press('Shift+ArrowDown');
  assert.deepEqual(await picked(), [77, 78, 79]);
  await page.keyboard.press('Shift+ArrowUp');
  assert.deepEqual(await picked(), [77, 78]);
  await rows('listbox')
    .getByText('host-80')
    .click({ modifiers: ['Control'] });
  assert.deepEqual(await picked(), [77, 78, 80]);
  await rows('listbox')
    .getByText('host-82')
    .click({ modifiers: ['Shift'] });
  assert.deepEqual(await picked(), [80, 81, 82]);
  // After a plain move, Shift starts where the move ended.
  await rows('listbox').getByText('host-77').click();
  await page.keyboard.press('ArrowDown');
  await page.keyboard.press('ArrowDown');
  await rows('listbox')
    .getByText('host-82')
    .click({ modifiers: ['Shift'] });
  assert.deepEqual(await picked(), [79, 80, 81, 82], 'from the active row');
  await rows('listbox').getByText('host-80').click();
  await page.keyboard.press('ArrowUp');
  await page.keyboard.press('Shift+ArrowUp');
  assert.deepEqual(await picked(), [78, 79]);
  await page.waitForTimeout(550);
  await page.keyboard.type('host-80');
  await rows('listbox')
    .getByText('host-82')
    .click({ modifiers: ['Shift'] });
  assert.deepEqual(await picked(), [80, 81, 82], 'from where typing jumped');
  await page.waitForTimeout(550);
  await page.keyboard.press('Control+a');
  assert.equal((await picked()).length, await rows('listbox').count());
  await page.keyboard.press('Enter');
  assert.match(await logOf(page), /open host-82/);
  await rows('listbox').getByText('host-81').dblclick();
  assert.match(await logOf(page), /open host-81/);
  await rows('listbox').getByText('host-83').click({ button: 'right' });
  assert.match(await logOf(page), /context host-83/);
  assert.equal(await current(), 'host-83');

  // The focused row stays while it is scrolled away, and is one extra row.
  await frame('listbox')
    .locator('.ui-list')
    .evaluate((list) => (list.scrollTop = 200000));
  await until(async () => (await rows('listbox').count()) > 20);
  await page.waitForTimeout(50);
  assert.equal(await current(), 'host-83');
  assert(await inSight('listbox', 'host-5557'));
  // New items above: the same rows stay in sight, the focus too.
  const spot = () =>
    rows('listbox')
      .getByText('host-5557')
      .evaluate((row) => Math.round(row.getBoundingClientRect().top));
  const spotBefore = await spot();
  await page.evaluate(() => lab.insert(100));
  assert.equal(await spot(), spotBefore);
  assert.equal(await current(), 'host-83');
  assert.equal(await scrollTop('listbox'), 203600);
  // The focused row goes: its neighbour takes over.
  await page.evaluate(() => lab.remove('host-83'));
  await until(async () => (await current()) === 'host-84');
  // A list without the focus does not take it.
  await button(page, 'With tooltip').focus();
  await page.evaluate(() => lab.remove('host-84'));
  await page.evaluate(() => lab.insert(1));
  assert(await isFocused(button(page, 'With tooltip')));
  await page.evaluate(() => lab.scrollTo('host-9000', 'center'));
  assert(await inSight('listbox', 'host-9000'));
  assert(await isFocused(button(page, 'With tooltip')));

  // Empty, and back.
  await page.evaluate(() => lab.reset(0));
  await frame('listbox').getByText('No hosts yet.').waitFor();
  assert.equal(await rows('listbox').count(), 0);
  await page.evaluate(() => lab.reset(10000));
  await until(async () => (await rows('listbox').count()) > 10);

  // A grid: Right enters the controls of a row, Left and Escape return.
  const grid = page.getByRole('grid', { name: 'Hosts with controls' });
  assert.equal(await attribute(grid, 'aria-rowcount'), '10001');
  assert.equal(await attribute(rows('grid').first(), 'aria-rowindex'), '2');
  assert.equal(await frame('grid').locator('[tabindex="0"]').count(), 1);
  assert.equal(
    await grid.getByRole('row').nth(1).getByRole('gridcell').count(),
    1,
  );
  // Links that become busy, and are ready again, are no stops of their own.
  for (const busy of [true, false]) {
    await page.evaluate((busy) => lab.links(busy), busy);
    await page.waitForTimeout(50);
    const reachable = await frame('grid')
      .locator('.ui-list *')
      .evaluateAll((all) => all.filter((e) => e.tabIndex >= 0).length);
    assert.equal(reachable, 1, `grid, busy ${busy}`);
  }
  await rows('grid').first().focus();
  await page.keyboard.press('ArrowDown');
  await page.keyboard.press('ArrowRight');
  assert.equal(await focusedName(page), 'Files');
  await page.keyboard.press('Enter');
  assert.match(await logOf(page), /files host-1$/m);
  await page.keyboard.press('ArrowRight');
  assert.equal(await focusedName(page), 'Docker');
  await page.keyboard.press('ArrowLeft');
  await page.keyboard.press('ArrowLeft');
  assert.equal(await current(), 'host-1');
  await page.keyboard.press('ArrowRight');
  await page.keyboard.press('Escape');
  assert.equal(await current(), 'host-1');

  // A tree.
  const tree = page.getByRole('tree', { name: 'Folders' });
  const node = (name) => tree.getByRole('treeitem', { name, exact: true });
  assert.equal(await attribute(node('alpha'), 'aria-expanded'), 'true');
  assert.equal(await attribute(node('alpha-1'), 'aria-expanded'), null);
  assert.equal(await attribute(node('alpha-1'), 'aria-level'), '2');
  assert.equal(await attribute(node('alpha-2'), 'aria-posinset'), '2');
  assert.equal(await attribute(node('beta'), 'aria-setsize'), '2');
  await node('alpha').focus();
  await page.keyboard.press('ArrowRight');
  assert.equal(await current(), 'alpha-1');
  await page.keyboard.press('ArrowLeft');
  assert.equal(await current(), 'alpha', 'to the folder');
  await page.keyboard.press('ArrowLeft');
  assert.equal(await attribute(node('alpha'), 'aria-expanded'), 'false');
  assert.equal(await tree.getByRole('treeitem').count(), 2);
  await page.keyboard.press('ArrowRight');
  assert.equal(await tree.getByRole('treeitem').count(), 4);

  // Static content has no active row.
  const plain = page.getByRole('list', { name: 'Activity' });
  assert.equal(await plain.locator('[tabindex]').count(), 0);
  assert.equal(
    await attribute(plain.getByRole('listitem').first(), 'aria-setsize'),
    '10000',
  );

  // Measured rows follow each other without gaps, also after a jump.
  const gaps = () =>
    rows('measured').evaluateAll((all) => {
      const boxes = all
        .map((row) => row.getBoundingClientRect())
        .sort((a, b) => a.top - b.top);
      return boxes
        .slice(1)
        .filter((box, i) => Math.abs(box.top - boxes[i].bottom) > 1).length;
    });
  await until(async () => (await gaps()) === 0, 'measured rows');
  await page.evaluate(() => lab.scrollMeasured('host-5000'));
  await until(async () => (await gaps()) === 0, 'measured rows after a jump');
  assert(await inSight('measured', 'host-5000'));
  // Scrolling up corrects rows above: the ones in sight do not jump.
  const jumps = await frame('measured')
    .locator('.ui-list')
    .evaluate(async (list) => {
      const frame = () => new Promise(requestAnimationFrame);
      let worst = 0;
      for (let i = 0; i < 40; i++) {
        const box = list.getBoundingClientRect();
        const row = [...list.querySelectorAll('.ui-row')].find(
          (row) => row.getBoundingClientRect().top > box.top + 60,
        );
        const before = row.getBoundingClientRect().top;
        list.scrollTop -= 40;
        await frame();
        await frame();
        if (row.isConnected)
          worst = Math.max(
            worst,
            Math.abs(row.getBoundingClientRect().top - before - 40),
          );
      }
      return worst;
    });
  assert(jumps <= 1.5, `rows jumped by ${jumps} px`);

  // Budget: p95 frame ≤ 33 ms, at most 100 rows. A headless browser can run at
  // 30 frames a second by itself, so the same page at rest is the floor, and
  // the work for one step of 700 px is measured as well.
  const scroll = (list, moving) =>
    list.evaluate(async (list, moving) => {
      const frame = () => new Promise(requestAnimationFrame);
      const times = [],
        work = [];
      let most = 0;
      if (moving) list.scrollTop = 0;
      let last = await frame();
      for (let i = 0; i < 120; i++) {
        const start = performance.now();
        if (moving) {
          list.scrollTop += 700;
          list.dispatchEvent(new Event('scroll'));
          await Promise.resolve();
          most = Math.max(most, list.querySelectorAll('.ui-row').length);
          void list.offsetHeight;
        }
        work.push(performance.now() - start);
        const now = await frame();
        times.push(now - last);
        last = now;
      }
      const p95 = (all) =>
        all.sort((a, b) => a - b)[Math.floor(all.length * 0.95)];
      return { p95: p95(times), work: p95(work), most };
    }, moving);
  const still = await scroll(frame('listbox').locator('.ui-list'), false);
  console.log(`at rest: p95 frame ${still.p95.toFixed(1)} ms`);
  for (const name of ['listbox', 'grid', 'measured']) {
    await frame(name).scrollIntoViewIfNeeded();
    const result = await scroll(frame(name).locator('.ui-list'), true);
    console.log(
      `${name}: p95 frame ${result.p95.toFixed(1)} ms, work ${result.work.toFixed(1)} ms, at most ${result.most} rows`,
    );
    assert(
      result.most > 5 && result.most <= 100,
      `${name}: ${result.most} rows`,
    );
    assert(
      result.p95 <= Math.max(33, still.p95 + 1) * slack,
      `${name}: p95 ${result.p95} ms`,
    );
    assert(result.work <= 33 * slack, `${name}: work ${result.work} ms`);
  }
  await button(page, 'With tooltip').focus();
  await page.keyboard.press('Escape');
  assert.deepEqual(await accessibilityProblems(page), []);

  // Heights of rows that are gone are forgotten: the rows that come back have
  // the estimate until they are seen.
  const height = () =>
    frame('measured')
      .locator('.space')
      .evaluate((space) => parseFloat(space.style.height));
  await page.evaluate(() => lab.reset(50));
  for (let i = 0; i < 50; i += 5) {
    await page.evaluate((key) => lab.scrollMeasured(key), `host-${i}`);
    await page.waitForTimeout(30);
  }
  await page.evaluate(() => lab.scrollMeasured('host-49'));
  await until(async () => (await height()) === 50 * 54, 'all are measured');
  await page.evaluate(() => lab.reset(30));
  await page.evaluate(() => lab.reset(50));
  assert.equal(await height(), 50 * 54, 'a few less change nothing');
  await page.evaluate(() => lab.reset(0));
  await until(async () => !(await rows('measured').count()));
  await page.evaluate(() => lab.reset(50));
  await rows('measured').first().waitFor();
  assert((await height()) < 50 * 54, 'forgotten');
  await page.close();
}

// --- Settings of the person -----------------------------------------------

async function testPreferences() {
  // Reduced motion: nothing moves, and text says what a spinner does.
  let page = await open('states', { reducedMotion: 'reduce' });
  await page.waitForTimeout(300);
  assert.equal(
    await page.evaluate(
      () =>
        document
          .getAnimations()
          .filter((animation) => animation.playState === 'running').length,
    ),
    0,
  );
  await page
    .locator('[data-specimen="Spinner/labelled"]')
    .getByText('Loading')
    .waitFor();
  await page
    .locator('[data-specimen="Skeleton/default"]')
    .getByText('Loading hosts')
    .waitFor();
  await page.locator('[data-specimen="Dialog/default"] button').click();
  const dialog = page.getByRole('dialog');
  assert.deepEqual(await styleOf(dialog, 'opacity', 'transform'), [
    ...['1', 'none'],
  ]);
  await page.keyboard.press('Escape');
  await dialog.waitFor({ state: 'hidden' });
  await page.close();
  page = await open('states');
  assert(
    await page.evaluate(() =>
      document.getAnimations().some((a) => a.playState === 'running'),
    ),
    'without the setting they do move',
  );

  // A root of 32 px: everything grows and no text is cut.
  await page.evaluate(() => (document.documentElement.style.fontSize = '32px'));
  await until(
    async () =>
      (await page
        .locator('[data-specimen="ListRow/default"] .ui-row')
        .first()
        .evaluate((row) => row.offsetHeight)) === 72,
    'rows of twice the height',
  );
  assert.deepEqual(await cutText(page), []);
  await shot(page, 'root-32', { fullPage: true });
  await page.close();

  // A finger: 44 px targets that do not overlap, 16 px inputs.
  const touch = { hasTouch: true, isMobile: true };
  const viewport = { width: 420, height: 900 };
  page = await open('states', { ...touch, viewport });
  assert(await page.evaluate(() => matchMedia('(pointer: coarse)').matches));
  assert.deepEqual(await targetProblems(page, 44), []);
  assert.deepEqual(await cutText(page), []);
  assert.deepEqual(
    await styleOf(
      page.locator('[data-specimen="TextInput/default"] input'),
      'fontSize',
    ),
    ['16px'],
  );
  assert(
    await page.evaluate(() => document.documentElement.scrollWidth <= 420),
  );
  await shot(page, 'touch', { fullPage: true });
  await page.close();
  page = await open('lab', { ...touch, viewport }, '&rows=200');
  assert.deepEqual(await targetProblems(page, 44), []);
  await page
    .locator('[data-list=listbox] .ui-row')
    .getByText('host-2')
    .first()
    .tap();
  assert.match(await logOf(page), /open host-2/, 'a tap opens');
  // A long press, which ends without a click below the menu.
  const area = page.getByRole('button', { name: 'Context area' });
  await area.scrollIntoViewIfNeeded();
  const box = await area.boundingBox();
  const session = await page.context().newCDPSession(page);
  const finger = (type, points) =>
    session.send('Input.dispatchTouchEvent', { type, touchPoints: points });
  await finger('touchStart', [{ x: box.x + 20, y: box.y + 15 }]);
  await page.getByRole('menu', { name: 'Pane menu' }).waitFor();
  await finger('touchEnd', []);
  await page.waitForTimeout(100);
  assert(await page.getByRole('menu', { name: 'Pane menu' }).isVisible());
  await page.close();

  // Forced colours: every state still has a mark.
  page = await open('states', { forcedColors: 'active' });
  assert(await page.evaluate(() => matchMedia('(forced-colors)').matches));
  const look = (specimen, selector, ...names) =>
    styleOf(
      page.locator(`[data-specimen="${specimen}"] ${selector}`).first(),
      ...names,
    );
  assert.notDeepEqual(
    await look('Switch/on', '.track', 'backgroundColor'),
    await look('Switch/off', '.track', 'backgroundColor'),
  );
  assert.notDeepEqual(
    await look('Checkbox/checked', 'input', 'backgroundColor'),
    await look('Checkbox/default', 'input', 'backgroundColor'),
  );
  assert.notDeepEqual(
    await look('RadioGroup/default', 'input:checked', 'borderTopWidth'),
    await look('RadioGroup/default', 'input:not(:checked)', 'borderTopWidth'),
  );
  assert.deepEqual(
    await look('Tabs/default', '[aria-selected=true]', 'borderTopWidth'),
    ['2px'],
  );
  for (const component of ['Button', 'TextInput', 'Badge'])
    assert.notDeepEqual(
      await look(
        `${component}/default`,
        { Button: '.ui-btn', TextInput: '.ui-input', Badge: '.ui-badge' }[
          component
        ],
        'borderTopColor',
      ),
      ['rgba(0, 0, 0, 0)'],
    );
  await shot(page, 'forced-colors', { fullPage: true });
  await page.close();
}

try {
  await testLogic(server);
  browser = await chromium.launch({
    executablePath: process.env.CHROME_PATH || '/usr/bin/google-chrome',
    headless: true,
    args: ['--no-sandbox', '--disable-dev-shm-usage'],
  });
  const tests = {
    testStates,
    testDialogs,
    testGuard,
    testMenus,
    testControls,
    testToasts,
    testOverlayStack,
    testLists,
    testPreferences,
  };
  for (const [name, test] of Object.entries(tests)) {
    if (process.env.KIT_ONLY && process.env.KIT_ONLY !== name) continue;
    await test();
    assert.deepEqual(errors, [], `${name}: no errors in the browser`);
    console.log(`${name}: ok`);
  }
} finally {
  await browser?.close();
  await server.close();
}
