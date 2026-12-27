import type { Row } from './api';

/** What is to be counted and then approved. */
export type ReviewRequest = {
  kind: 'delete' | 'permissions';
  /** The selected rows, for the wording. */
  items: Row[];
  paths: string[];
  /** For a permission change: the value for files and for folders. */
  modes?: { files: number; folders: number };
};
