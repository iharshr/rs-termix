// The shapes of `/api/projects` and the words the Projects page says about them.
import { plain } from '../lib/format';

export type Field = {
  line: number;
  kind: string;
  label: string;
  value: string;
  prefix: string;
  suffix: string;
};
export type Change = { name: string; action: string };
export type Resource = {
  address: string;
  action: string;
  count: number;
  attributes: string[];
};
/** What a Terraform plan changes. Names only, never values. */
export type Plan = {
  create: number;
  update: number;
  replace: number;
  delete: number;
  read: number;
  outputs: number;
  resources: Resource[];
};
export type Tool = {
  name: string;
  found: boolean;
  path: string;
  version: string;
};
export type Reply = {
  project?: string;
  source?: string;
  revision?: string;
  text?: string;
  detail?: string;
  ticket?: string;
  job?: string;
  prompt?: string;
  running?: boolean;
  files?: string[];
  recent?: string[];
  fields?: Field[];
  changes?: Change[];
  output?: string;
  tools?: Tool[];
  plan?: Plan;
  trusted?: boolean;
  action?: string;
  file?: string;
  phase?: string;
  elapsed?: number;
  validFor?: number;
};
export type Op = Record<string, string | boolean>;

/** The running or last job, as the page shows it. */
export type Run = {
  job: string;
  action: string;
  file: string;
  project: string;
  revision: string;
  running: boolean;
  detail: string;
  phase: string;
  elapsed: number;
  changes: Change[];
  plan?: Plan;
  /** Already free of control and direction characters. */
  output: string;
  /** The output comes from the stream, not from `status`. */
  streamed: boolean;
  /** Until when the saved plan can be applied; 0 if it cannot. */
  validUntil: number;
  /** The runtime no longer knows the job. */
  unknown?: boolean;
};

/** A question before a reviewed action. */
export type Question = {
  op: Op;
  detail: string;
  ticket: string;
  changes: Change[];
  plan?: Plan;
  /** When the ticket was given. */
  made: number;
  /** It came after another question at the same place. */
  again: boolean;
  note: string;
  busy: boolean;
};

export const toolNames: Record<string, string> = {
  terraform: 'Terraform',
  'ansible-playbook': 'Ansible',
  git: 'Git',
};

const titles: Record<string, string> = {
  preview: 'plan',
  syntax: 'syntax check',
};
export const actionName = (action: string) => titles[action] ?? action;

/** Text of many lines from a tool or a server, made safe to show. */
export function clean(text: string) {
  return text
    .split('\n')
    .map((line) => {
      const bare = line.replace(/\r$/, '');
      return plain(bare, bare.length + 1);
    })
    .join('\n');
}

/** Files that can be an inventory: hosts, inventory, *.ini, inventory/*.yml. */
export function inventories(files: string[], playbook: string) {
  return files.filter(
    (name) =>
      name !== playbook &&
      /(^|\/)(hosts|inventory)(\.(ini|ya?ml))?$|\.ini$|(^|\/)inventor(y|ies)\/.*\.ya?ml$/i.test(
        name,
      ),
  );
}

export const seconds = (value: number) =>
  value < 60
    ? `${value} s`
    : `${Math.floor(value / 60)} min ${value % 60 ? `${value % 60} s` : ''}`.trim();

/** A plan has something to apply. */
export const hasChanges = (plan: Plan) =>
  plan.resources.length > 0 || plan.outputs > 0;

/** Deletions and replacements first. */
export function sorted(resources: Resource[]) {
  const rank = (action: string) =>
    action === 'delete'
      ? 0
      : action === 'replace'
        ? 1
        : action === 'read'
          ? 3
          : 2;
  return [...resources].sort((a, b) => rank(a.action) - rank(b.action));
}

const counted = (plan: Plan, action: string) =>
  plan.resources
    .filter((row) => row.action === action)
    .reduce((sum, row) => sum + row.count, 0);

export function totals(plan: Plan) {
  const rows: [string, number, string][] = [
    ['create', plan.create, 'to add'],
    ['update', plan.update, 'to change'],
    ['replace', plan.replace, 'to replace'],
    ['delete', plan.delete, 'to destroy'],
    ['read', plan.read, 'to read'],
    ['import', counted(plan, 'import'), 'to import'],
    ['move', counted(plan, 'move'), 'to move'],
    ['other', counted(plan, 'other'), 'to change otherwise'],
    ['outputs', plan.outputs, `output${plan.outputs === 1 ? '' : 's'} change`],
  ];
  return rows.filter(
    ([action, count]) =>
      count > 0 || ['create', 'update', 'delete'].includes(action),
  );
}

export const resourceName = (row: Resource) =>
  `${plain(row.address, 300)}${row.count > 1 ? ` ×${row.count}` : ''}`;

/** The sentence of the Apply question. */
export function applySentence(plan: Plan) {
  const names = (action: string) =>
    plan.resources.filter((row) => row.action === action).map(resourceName);
  const list = (action: string) => {
    const all = names(action);
    const more = all.length - 20;
    return all.slice(0, 20).join(', ') + (more > 0 ? `, and ${more} more` : '');
  };
  const parts = [`Adds ${plan.create}`, `changes ${plan.update}`];
  if (plan.replace) parts.push(`replaces ${plan.replace}: ${list('replace')}`);
  // The engine counts these only in the rows.
  const imported = counted(plan, 'import');
  if (imported) parts.push(`imports ${imported}`);
  const moved = counted(plan, 'move');
  if (moved) parts.push(`moves ${moved}`);
  const other = counted(plan, 'other');
  if (other) parts.push(`changes ${other} otherwise: ${list('other')}`);
  parts.push(
    plan.delete
      ? `destroys ${plan.delete}: ${list('delete')}`
      : 'destroys nothing',
  );
  // A list of names is closed before the next part.
  const text = parts.reduce(
    (all, part) => `${all}${all.includes(':') ? '; ' : ', '}${part}`,
  );
  const outputs = plan.outputs
    ? ` Changes ${plan.outputs} output value${plan.outputs === 1 ? '' : 's'}.`
    : '';
  return `${text}.${outputs}`;
}
