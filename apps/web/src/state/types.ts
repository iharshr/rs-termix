import type { Host, NewHost } from '../types';

export type Tab = {
  id: string;
  kind:
    | 'account'
    | 'dashboard'
    | 'manage'
    | 'import'
    | 'terminal'
    | 'files'
    | 'scripts'
    | 'network'
    | 'docker'
    | 'projects';
  host?: Host;
  startingFolder?: string;
  /** Made from a saved layout: it connects only when asked to. */
  restored?: boolean;
  title: string;
};

export const emptyHost = (): NewHost => ({
  name: '',
  address: '',
  port: 22,
  username: '',
  folder: '',
  tags: [],
  pinned: false,
});

export type Endpoint = Pick<Host, 'id' | 'address' | 'port' | 'username'>;

export function sameEndpoint(a: Endpoint, b: Endpoint) {
  return (
    a.id === b.id &&
    a.address === b.address &&
    a.port === b.port &&
    a.username === b.username
  );
}

export const message = (e: unknown) =>
  e instanceof Error ? e.message : 'The operation could not be completed.';
