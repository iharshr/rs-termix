import type { Component } from 'svelte';

/** An icon component, such as the ones of @lucide/svelte. */
export type Icon = Component<any>;

/** What `Field` hands to the control inside, and every field control takes. */
export type Control = {
  id?: string;
  disabled?: boolean;
  readonly?: boolean;
  required?: boolean;
  invalid?: boolean;
  describedby?: string;
};

/** Joins ids for `aria-describedby`. Undefined when there is none. */
export function ids(...parts: (string | false | null | undefined)[]) {
  return parts.filter(Boolean).join(' ') || undefined;
}
