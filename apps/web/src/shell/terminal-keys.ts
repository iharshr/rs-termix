// The keys of the shortcut table inside a terminal.
import type { Terminal } from '@xterm/xterm';
import { match } from '../lib/keys';
import { toast } from '../lib/toast.svelte';

/** Keeps the chords of the app away from the program. */
export function terminalKeys(terminal: Terminal, find: () => void) {
  terminal.attachCustomKeyEventHandler((event) => {
    const action = match(event, 'terminal');
    // The window handles the first two. The browser pastes by itself.
    if (
      action === 'palette' ||
      action === 'leave-terminal' ||
      action === 'paste'
    )
      return false;
    if (action !== 'copy' && action !== 'select-all' && action !== 'find')
      return true;
    event.preventDefault();
    if (event.type !== 'keydown') return false;
    if (action === 'select-all') terminal.selectAll();
    else if (action === 'find') find();
    else if (terminal.hasSelection())
      navigator.clipboard.writeText(terminal.getSelection()).catch(() =>
        toast({
          text: 'Could not copy. Clipboard unavailable.',
          tone: 'bad',
        }),
      );
    return false;
  });
}
