// The one marker of a tab, the most important first.
import { sessions } from './sessions.svelte';
import { pageStates, workspace } from './tabs.svelte';
import { ui } from './ui.svelte';

export type Mark = {
  state:
    | 'question'
    | 'failed'
    | 'connecting'
    | 'reconnecting'
    | 'busy'
    | 'output'
    | 'connected';
  text: string;
};

export function tabMark(id: string): Mark | undefined {
  const session = sessions.list.find((s) => s.id === id);
  if (session) {
    if (session.question) return { state: 'question', text: 'Needs an answer' };
    if (session.failed) return { state: 'failed', text: 'Connection failed' };
    if (session.status === 'Reconnecting…')
      return { state: 'reconnecting', text: 'Reconnecting' };
    if (
      session.status === 'Requesting session…' ||
      session.status === 'Opening terminal…'
    )
      return { state: 'connecting', text: 'Connecting' };
    if (session.unseen) return { state: 'output', text: 'New output' };
    if (session.status === 'Terminal open')
      return { state: 'connected', text: 'Connected' };
    return;
  }
  const kind = workspace.tabs.find((t) => t.id === id)?.kind;
  if (pageStates.get(id)?.uploading)
    return { state: 'busy', text: 'Uploading' };
  if (kind === 'docker' && ui.dockerJob)
    return { state: 'busy', text: ui.dockerJob };
}
