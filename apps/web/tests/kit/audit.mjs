// Checks that run over a whole page. Each returns a list of problems.

const CONTROLS =
  'button, a[href], select, textarea, input, [role=separator][tabindex], .ui-row[tabindex]';

/** Text against what is behind it: at least 4.5. Disabled text is exempt. */
export const contrastProblems = (page) =>
  page.evaluate(() => {
    const parse = (text) => {
      const [r, g, b, a = 1] = text.match(/[\d.]+/g)?.map(Number) ?? [];
      return /^rgb/.test(text) ? [r, g, b, a] : undefined;
    };
    const over = (top, below) =>
      [0, 1, 2].map((i) => top[i] * top[3] + below[i] * (1 - top[3])).concat(1);
    const light = (color) => {
      const [r, g, b] = color.map((value) => {
        const part = value / 255;
        return part <= 0.04045 ? part / 12.92 : ((part + 0.055) / 1.055) ** 2.4;
      });
      return 0.2126 * r + 0.7152 * g + 0.0722 * b;
    };
    const problems = [];
    const walker = document.createTreeWalker(
      document.querySelector('main'),
      NodeFilter.SHOW_TEXT,
    );
    while (walker.nextNode()) {
      const text = walker.currentNode.textContent.trim(),
        element = walker.currentNode.parentElement;
      if (!text || element.closest('option, :disabled, .ui-hidden')) continue;
      if (!element.checkVisibility({ visibilityProperty: true })) continue;
      const layers = [];
      let faded = false;
      for (let at = element; at; at = at.parentElement) {
        const style = getComputedStyle(at);
        if (Number(style.opacity) < 1) faded = true;
        const tint = /gradient\((rgba?\([^)]*\))/.exec(style.backgroundImage);
        if (tint) layers.push(parse(tint[1]));
        layers.push(parse(style.backgroundColor));
      }
      if (faded) continue;
      let behind = [0, 0, 0, 1];
      for (const layer of layers.reverse())
        if (layer) behind = over(layer, behind);
      const ink = over(parse(getComputedStyle(element).color), behind);
      const [a, b] = [light(ink), light(behind)].sort((x, y) => y - x);
      const ratio = (a + 0.05) / (b + 0.05);
      if (ratio < 4.5)
        problems.push(
          `${ratio.toFixed(2)} "${text.slice(0, 30)}" in ${element.closest('[data-specimen]')?.dataset.specimen}`,
        );
    }
    return problems;
  });

/** Names, roles, references and ids. */
export async function accessibilityProblems(page) {
  const problems = await page.evaluate(() => {
    const found = [];
    const seen = new Set();
    for (const { id } of document.querySelectorAll('[id]')) {
      if (seen.has(id)) found.push(`Two elements have the id ${id}`);
      seen.add(id);
    }
    const references = ['aria-labelledby', 'aria-describedby', 'aria-controls'];
    for (const name of references)
      for (const element of document.querySelectorAll(`[${name}]`))
        for (const id of element.getAttribute(name).split(' '))
          if (!document.getElementById(id))
            found.push(`${name} of ${element.className} names nothing`);
    const parents = {
      option: 'listbox',
      row: 'grid, treegrid',
      gridcell: 'row',
      treeitem: 'tree',
      tab: 'tablist',
      listitem: 'list',
    };
    for (const [role, names] of Object.entries(parents))
      for (const element of document.querySelectorAll(`[role=${role}]`)) {
        // The tab of the page's own strip is a stand-in.
        if (element.closest('.workspace-tab')) continue;
        const wanted = names
          .split(', ')
          .map((name) => `[role=${name}]`)
          .join();
        let up = element.parentElement;
        while (up && ['presentation', null].includes(up.getAttribute('role')))
          up = up.parentElement;
        if (!up?.matches(wanted)) found.push(`A ${role} outside ${names}`);
      }
    return found;
  });
  // What a screen reader is given.
  const session = await page.context().newCDPSession(page);
  const { nodes } = await session.send('Accessibility.getFullAXTree');
  await session.detach();
  for (const node of nodes) {
    if (node.ignored) continue;
    const role = node.role?.value;
    const focusable = node.properties?.some(
      (property) => property.name === 'focusable' && property.value.value,
    );
    if (
      focusable &&
      !['RootWebArea', 'generic', 'menu'].includes(role) &&
      !node.name?.value?.trim()
    )
      problems.push(`A ${role} without a name`);
  }
  return problems;
}

/** Hit areas of at least `size` px that do not overlap. */
export const targetProblems = (page, size) =>
  page.evaluate(
    ([CONTROLS, size]) => {
      const problems = [];
      const areas = [];
      for (const control of document.querySelectorAll(CONTROLS)) {
        if (!control.checkVisibility({ visibilityProperty: true })) continue;
        // Not of the kit.
        if (
          control.matches(
            '[aria-label^="P"][aria-label$="er"], .workspace-tab *, [aria-label="Page field"]',
          )
        )
          continue;
        const target =
          control.closest('label') ??
          (control.matches('input') ? control.parentElement : control);
        const box = target.getBoundingClientRect();
        const grip = control.matches('[role=separator]');
        const name = `${control.closest('[data-specimen]')?.dataset.specimen ?? ''} ${control.className || control.tagName}`;
        // The grip of a divider is wider than what is seen of it.
        if (!grip && (box.width < size - 0.5 || box.height < size - 0.5))
          problems.push(`${name}: ${box.width} × ${box.height}`);
        if (!control.matches('.ui-row')) areas.push([target, box, name]);
      }
      for (const [i, [a, boxA, name]] of areas.entries())
        for (const [b, boxB, other] of areas.slice(i + 1)) {
          if (a.contains(b) || b.contains(a)) continue;
          const x =
            Math.min(boxA.right, boxB.right) - Math.max(boxA.left, boxB.left);
          const y =
            Math.min(boxA.bottom, boxB.bottom) - Math.max(boxA.top, boxB.top);
          // Rows out of sight lie behind other things.
          if (x > 0.5 && y > 0.5 && !a.closest('.ui-list'))
            problems.push(`${name} and ${other} overlap`);
        }
      return problems;
    },
    [CONTROLS, size],
  );

/** Text that is wider or higher than the box that clips or draws it. */
export const cutText = (page) =>
  page.evaluate(() => {
    const problems = [];
    for (const element of document.querySelectorAll('[data-specimen] *')) {
      if (element.closest('svg, .ui-hidden, option, label[data-hidden]'))
        continue;
      if (!element.checkVisibility({ visibilityProperty: true })) continue;
      const style = getComputedStyle(element);
      const name = `${element.closest('[data-specimen]').dataset.specimen} ${element.className}`;
      const input = element.matches('input');
      const wide = !input && element.scrollWidth > element.clientWidth + 1;
      const high = !input && element.scrollHeight > element.clientHeight + 1;
      const clips = (overflow) => ['hidden', 'clip'].includes(overflow);
      if ((wide && clips(style.overflowX)) || (high && clips(style.overflowY)))
        problems.push(`${name} is cut`);
      // A field shows a part of its text, but never half of a line.
      if (element.matches('input:not([type=checkbox], [type=radio]), select')) {
        if (element.clientHeight < parseFloat(style.lineHeight))
          problems.push(`${name} is lower than its line`);
      }
      const box = element
        .closest('.ui-btn, .ui-tab, .ui-badge, .ui-row, .ui-banner, .ui-radio')
        ?.getBoundingClientRect();
      const own = element.getBoundingClientRect();
      if (
        box &&
        (own.right > box.right + 1 ||
          own.bottom > box.bottom + 1 ||
          own.left < box.left - 1 ||
          own.top < box.top - 1)
      )
        problems.push(`${name} leaves its box`);
    }
    return problems;
  });
