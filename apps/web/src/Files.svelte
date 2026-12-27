<script lang="ts">
  import { onDestroy, tick, untrack } from 'svelte';
  import {
    ArrowUp,
    Bookmark,
    BookmarkCheck,
    Cable,
    Ellipsis,
    FilePlus,
    FolderOpen,
    FolderPlus,
    ListOrdered,
    RefreshCw,
    Search,
    Upload,
    X,
  } from '@lucide/svelte';
  import type { Api } from './transport';
  import type { Host, FilesCallbacks } from './types';
  import SshActions from './SshActions.svelte';
  import { isRetryable } from './ssh';
  import Banner from './lib/Banner.svelte';
  import Button from './lib/Button.svelte';
  import ConfirmDialog from './lib/ConfirmDialog.svelte';
  import Dialog from './lib/Dialog.svelte';
  import EmptyState from './lib/EmptyState.svelte';
  import Field from './lib/Field.svelte';
  import Menu from './lib/Menu.svelte';
  import Skeleton from './lib/Skeleton.svelte';
  import { slow } from './lib/slow.svelte';
  import TextInput from './lib/TextInput.svelte';
  import { openMenu, type MenuItem, type Point } from './lib/menu-state.svelte';
  import { toast } from './lib/toast.svelte';
  import { bytes, relativeTime } from './lib/format';
  import {
    badName,
    call,
    failure,
    join,
    lastName,
    parent,
    shown,
    shownPath,
    target,
    type Endpoint,
    type Entry,
    type Failure,
    type Moved,
    type Row,
    type Conflict,
    type Opened,
  } from './files/api';
  import Editor from './files/Editor.svelte';
  import Permissions from './files/Permissions.svelte';
  import Review from './files/Review.svelte';
  import type { ReviewRequest } from './files/review';
  import Connection, {
    listed,
    remember,
    type Answer,
    type Question,
  } from './files/Connection.svelte';
  import FileList from './files/FileList.svelte';
  import { Folder } from './files/folder.svelte';
  import Conflicts from './files/Conflicts.svelte';
  import MovePicker from './files/MovePicker.svelte';
  import TransferDrawer from './files/TransferDrawer.svelte';
  import { fromDrop, fromInput, type Selection } from './files/pick';
  import { transfers, type Choice } from './files/transfers.svelte';
  import { clipboard, hostKey, lastFolders } from './files/memory.svelte';
  import PathBar from './files/PathBar.svelte';

  let {
    host,
    hosts,
    refresh = 0,
    reconnects = 0,
    enabled,
    api,
    onterminal,
    onscripts,
    onstate,
    startingFolder,
    restored = false,
  }: {
    host: Host;
    hosts: Host[];
    refresh?: number;
    /** The runtime was gone and is back: what is listed is read again. */
    reconnects?: number;
    enabled: boolean;
    onterminal: FilesCallbacks['onterminal'];
    onscripts: FilesCallbacks['onscripts'];
    onstate?: FilesCallbacks['onstate'];
    startingFolder?: string;
    /** The tab came from a saved layout. */
    restored?: boolean;
    api: Api;
  } = $props();

  const ASKS = [
    'password-required',
    'plain-ftp-unconfirmed',
    'certificate-untrusted',
    'certificate-changed',
  ];

  let dead = false;
  /** This tab, among those that share the transfers. */
  const owner = crypto.randomUUID();
  const valid = $derived(
    hosts.some(
      (h) =>
        h.id === host.id &&
        h.address === host.address &&
        h.port === host.port &&
        h.username === host.username,
    ),
  );
  const usable = $derived(valid && enabled);
  const key = $derived(hostKey(host));
  const folder = new Folder(
    untrack(() => api),
    () => host,
    (error) => ask(error),
  );
  const path = $derived(folder.path);
  const ssh = $derived(folder.protocol === 'sftp');
  const rows = $derived(folder.rows);
  // What is selected and in sight: a filter never hides a target.
  const chosen = $derived(
    folder.visible.filter((row) => row.usable && folder.selected.has(row.key)),
  );
  const lost = $derived(
    !!folder.listing &&
      !!folder.error &&
      (folder.error.code === 'closed' || !folder.error.status),
  );

  const counted = (n: number, one: string, many: string) =>
    `${n.toLocaleString()} ${n === 1 ? one : many}`;
  const status = $derived.by(() => {
    const listing = folder.listing;
    if (!listing) return '';
    const parts = [
      folder.more
        ? `Loading more: ${rows.length.toLocaleString()} of ${listing.total.toLocaleString()}`
        : counted(rows.length, 'item', 'items'),
    ];
    if (listing.truncated) parts.push('Showing the first 100,000 entries');
    if (listing.hidden)
      parts.push(`${counted(listing.hidden, 'name', 'names')} cannot be used`);
    if (mine) parts.push(`${mine.paths.length} cut`);
    if (sending) parts.unshift(`Moving ${counted(sending, 'item', 'items')}…`);
    return parts.join(' · ');
  });

  let list = $state<FileList>();
  let filterInput = $state<HTMLInputElement>();
  let width = $state(0);
  /** The row that is being opened. */
  let opening = $state<string>();
  /** Only the call that still owns `opening` clears it. */
  let openings = 0;
  function forgetOpening() {
    openings++;
    opening = undefined;
  }

  // --- Reading ---------------------------------------------------------------

  async function go(to?: string) {
    if (!usable) return false;
    renaming = undefined;
    notice = undefined;
    const arrived = await folder.go(to);
    if (!arrived || dead) return false;
    lastFolders.set(key, folder.path!);
    watch();
    return true;
  }
  /** Reads a folder from the list itself, so the focus stays in it. */
  async function enter(to: string, row?: string) {
    const mine = ++openings;
    opening = row;
    const from = path;
    const arrived = await go(to);
    if (mine === openings) opening = undefined;
    if (!arrived) return;
    // Back up: on the folder that was left.
    const left = from && parent(from) === folder.path ? lastName(from) : null;
    list?.focus(left ?? folder.visible[0]?.key);
  }
  function again() {
    void go(folder.error?.target ?? path);
  }
  /** Reads again after a change, without dropping a folder that is on its way. */
  function reread() {
    return go(folder.loading === null ? path : folder.loading || undefined);
  }

  // Also a refresh, which does not pass through go(), shows how the host is
  // reached now.
  $effect(() => {
    const protocol = folder.listing?.protocol;
    if (protocol) untrack(() => listed(host.id, protocol));
  });

  // --- A read that takes long ------------------------------------------------

  const waiting = slow(() => folder.loading !== null);
  let long = $state(false);
  $effect(() => {
    long = false;
    if (waiting.current !== 'message' || folder.loading === null) return;
    // 30 s after the read began.
    const timer = setTimeout(() => (long = true), 25_000);
    return () => clearTimeout(timer);
  });
  // A request that was given up may never end: it holds nothing back.
  function retry() {
    forgetOpening();
    void reread();
  }
  function stopReading() {
    forgetOpening();
    folder.stop();
    // Nothing to show: as a tab that has not connected yet.
    if (!folder.listing) {
      started = false;
      held = true;
    }
  }
  function up() {
    if (path && path !== '/') void enter(parent(path));
  }
  // A tab that was restored but is not seen connects when it is shown.
  // Restoring a layout never opens a connection.
  let held = $state(untrack(() => restored));
  let started = false;
  $effect(() => {
    if (held || started || !width || !usable) return;
    started = true;
    untrack(() => void go(startingFolder ?? lastFolders.get(key)));
  });
  $effect(() => {
    if (reconnects) untrack(() => started && void go(path));
  });
  $effect(() => {
    if (!valid) untrack(reset);
  });
  function reset() {
    folder.stop();
    folder.listing = undefined;
    folder.rows = [];
    folder.home = undefined;
    folder.error = null;
    question = renaming = creating = replacing = undefined;
    moving = picking = drag = undefined;
    // An open draft stays: only the user throws it away.
    reviewing = changing = undefined;
    release?.();
    release = undefined;
  }
  onDestroy(() => {
    dead = true;
    reset();
  });

  // --- The stream, which also keeps the connection -------------------------

  let release: (() => void) | undefined;
  function watch() {
    if (release && transfers.watching(host)) return;
    release?.();
    release = transfers.watch(api, host);
  }
  $effect(() => {
    const uploading = transfers.uploading(owner);
    const unsaved = dirty;
    untrack(() => onstate?.({ uploading, dirty: unsaved }));
  });
  // What arrived in the folder on screen is shown, without losing an error.
  onDestroy(
    transfers.onfinish((row) => {
      if (row.hostId !== host.id || row.kind === 'download') return;
      // A removal names its resolved folder, which may be spelled otherwise.
      if (row.kind === 'upload' && row.folder !== path) return;
      if (!folder.error && folder.loading === null) void folder.refresh();
    }),
  );

  // --- How the host is reached ----------------------------------------------

  let question = $state.raw<Question>();
  let asking = $state(false),
    askError = $state('');
  function ask(error: Failure) {
    const certificate = error.body.certificate;
    askError = '';
    if (error.body.endpoint) remember(host.id, error.body.endpoint);
    if (error.code === 'password-required') question = { kind: 'password' };
    else if (error.code === 'plain-ftp-unconfirmed')
      question = { kind: 'plain' };
    else if (error.code === 'certificate-untrusted' && certificate)
      question = {
        kind: 'untrusted',
        sha256: certificate.sha256,
        reason: certificate.reason,
      };
    else if (error.code === 'certificate-changed' && certificate)
      question = {
        kind: 'changed',
        sha256: certificate.sha256,
        stored: certificate.stored ?? '',
      };
  }
  async function settle(op: Record<string, unknown>) {
    if (asking || !usable) return;
    asking = true;
    askError = '';
    try {
      const reply = await call<Endpoint>(api, host, op);
      if (dead) return;
      let to = folder.error?.target ?? path;
      if (op.action === 'endpoint') {
        remember(host.id, reply);
        // Another protocol has other folders.
        if (folder.protocol && folder.protocol !== reply.protocol) {
          reset();
          to = undefined;
        }
      }
      question = undefined;
      started = true;
      held = false;
      void go(to);
    } catch (e) {
      if (!dead) askError = failure(e).message;
    } finally {
      asking = false;
    }
  }
  const answered = (answer: Answer) =>
    void settle({ action: 'endpoint', ...answer });

  // --- Changes ---------------------------------------------------------------

  /** A failed change of the folder on screen. */
  let notice = $state.raw<{
    text: string;
    actions?: { label: string; run: () => void }[];
  }>();
  function refused(what: string, e: unknown) {
    const error = failure(e);
    if (ASKS.includes(error.code ?? '')) ask(error);
    else notice = { text: `${what} ${error.message}` };
  }

  // --- Deletions and permissions ----------------------------------------------

  let reviewing = $state.raw<ReviewRequest>();
  /** The rows whose permissions are being chosen, and their folder. */
  let changing = $state.raw<{ folder: string; items: Row[] }>();
  const onlyLinks = (items: Row[]) => items.every((row) => row.kind === 'link');
  function review(
    kind: ReviewRequest['kind'],
    from: string,
    items: Row[],
    modes?: ReviewRequest['modes'],
  ) {
    if (!usable || !items.length) return;
    notice = undefined;
    watch();
    const paths = items.map((row) => join(from, row.name));
    reviewing = { kind, items, paths, modes };
  }
  function remove(items = targets()) {
    if (path) review('delete', path, items);
  }
  function permit(items = targets()) {
    if (!path || !items.length) return;
    if (onlyLinks(items)) {
      notice = { text: 'Links are not changed.' };
      return;
    }
    changing = { folder: path, items };
  }
  async function chmod(groups: Map<number, Row[]>) {
    const at = changing?.folder;
    changing = undefined;
    if (!at) return;
    const failed: { path: string; error: string }[] = [];
    let error: unknown;
    try {
      for (const [mode, items] of groups) {
        const reply = await call<{ failed: typeof failed }>(api, host, {
          action: 'chmod',
          paths: items.map((row) => join(at, row.name)),
          mode,
        });
        failed.push(...reply.failed);
      }
    } catch (e) {
      error = e;
    }
    if (dead) return;
    if (folder.loading !== null) await reread();
    else if (path === at) await folder.refresh();
    if (error) refused('Could not change the permissions.', error);
    else if (failed.length)
      notice = {
        text: `Could not change ${shown(lastName(failed[0].path))}${failed.length > 1 ? ` and ${failed.length - 1} more` : ''}. ${shownPath(failed[0].error)}`,
      };
  }
  function recursive(modes: { files: number; folders: number }) {
    const asked = changing;
    changing = undefined;
    if (!asked) return;
    const items = asked.items.filter((row) => row.kind !== 'link');
    review('permissions', asked.folder, items, modes);
  }

  // --- The editor -------------------------------------------------------------

  let editing = $state.raw<{ file: Opened; key: string }>(),
    dirty = $state(false);
  async function edit(row: Row) {
    if (!path || !usable || opening) return;
    notice = undefined;
    const mine = ++openings;
    opening = row.key;
    const at = path;
    try {
      const file = await call<Opened>(api, host, {
        action: 'readText',
        path: join(at, row.name),
      });
      // A later open, Retry or Cancel gave this one up: it shows nothing.
      if (!dead && mine === openings && path === at)
        editing = { file, key: row.key };
    } catch (e) {
      if (dead || mine !== openings) return;
      refused(`Could not open ${shown(row.name)}.`, e);
      if (notice && ['too-large', 'not-text'].includes(failure(e).code ?? ''))
        notice = {
          ...(notice as { text: string }),
          actions: [{ label: 'Download', run: () => void download([row]) }],
        };
    } finally {
      if (mine === openings) opening = undefined;
    }
  }
  function closeEditor() {
    const key = editing?.key;
    editing = undefined;
    list?.focus(key);
  }

  // --- Transfers -------------------------------------------------------------

  let filePicker = $state<HTMLInputElement>(),
    folderPicker = $state<HTMLInputElement>();

  /** Starts at once; only names that are taken ask. */
  async function upload(
    chosenFiles: Promise<Selection> | Selection,
    into = path,
  ) {
    if (!into || !usable) return;
    notice = undefined;
    try {
      const { picked, skipped } = await chosenFiles;
      if (skipped)
        toast({
          text: `${counted(skipped, 'item', 'items')} cannot be uploaded and ${skipped === 1 ? 'was' : 'were'} left out.`,
          tone: 'bad',
          key: 'files-left-out',
        });
      if (!picked.length) return;
      watch();
      await transfers.upload(api, host, into, picked, owner);
    } catch (e) {
      if (!dead) refused('Could not upload.', e);
    }
  }
  function picked(input: HTMLInputElement) {
    let selection: Selection | Promise<Selection>;
    try {
      selection = fromInput(input.files ?? []);
    } catch (e) {
      selection = Promise.reject(e);
    }
    input.value = '';
    void upload(selection);
  }
  async function download(items: Row[]) {
    if (!path || !usable || !items.length) return;
    notice = undefined;
    try {
      watch();
      await transfers.download(
        api,
        host,
        items.map((row) => join(path, row.name)),
        owner,
      );
    } catch (e) {
      if (!dead) refused('Could not download.', e);
    }
  }

  // The upload of this tab that waits for an answer, only where it is seen.
  const asked = $derived(
    width
      ? transfers.rows.find(
          (row) =>
            row.state === 'conflict' && transfers.askers.get(row.id) === owner,
        )
      : undefined,
  );
  const askedTitle = $derived.by(() => {
    if (!asked) return '';
    const n = asked.conflictsTotal;
    const files = asked.conflicts.every((c) => c.kind === 'file');
    const all = files ? asked.files[1] : 0;
    const of = all >= n ? ` of ${all.toLocaleString()}` : '';
    const noun = files ? (all >= n && all > 1 ? 'files' : 'file') : 'item';
    return `${n.toLocaleString()}${of} ${of || n === 1 ? noun : `${noun}s`} already ${n === 1 ? 'exists' : 'exist'} in ${shownPath(asked.folder)}`;
  });
  function decided(all?: Choice, files?: Record<string, Choice>) {
    if (asked) void transfers.decide(api, asked.id, { all, files });
  }

  // --- Dragging ----------------------------------------------------------------

  const DRAG = 'application/x-termix-files';
  /** The folder a drag would land in, and the row that stands for it. */
  let drag = $state.raw<{
    into: string;
    key?: string;
    external: boolean;
  }>();
  function lift(row: Row, data: DataTransfer) {
    if (!path || !folder.protocol) return;
    if (!folder.selected.has(row.key)) folder.selected = new Set();
    const items = targets(row);
    clipboard.drag = {
      host: key,
      protocol: folder.protocol,
      folder: path,
      paths: items.map((item) => join(path, item.name)),
    };
    data.effectAllowed = 'move';
    data.setData(DRAG, String(items.length));
  }
  /** Where the pointer is, if something may be dropped there. */
  function landing(event: DragEvent) {
    const types = event.dataTransfer?.types;
    const external = !!types?.includes('Files');
    const own = !!types?.includes(DRAG) && clipboard.drag;
    if (!path || !usable || editing || (!external && !own)) return;
    if (own && (own.host !== key || own.protocol !== folder.protocol)) return;
    const at = (event.target as Element)
      .closest('.ui-row')
      ?.querySelector<HTMLElement>('[data-row]')?.dataset.row;
    const row = rows.find((r) => r.key === at);
    if (row?.usable && isFolder(row)) {
      const into = join(path, row.name);
      if (!own || !own.paths.includes(into))
        return { into, key: row.key, external };
    }
    // The pane itself. A move within one folder is none.
    if (external || (own && own.folder !== path))
      return { into: path, external };
  }
  function dragover(event: DragEvent) {
    const found = landing(event);
    drag = found;
    if (!found) {
      // Refused here: left alone, the browser would open a dropped file in
      // place of the page.
      if (event.dataTransfer?.types.includes('Files')) {
        event.preventDefault();
        event.dataTransfer.dropEffect = 'none';
      }
      return;
    }
    event.preventDefault();
    event.stopPropagation();
    event.dataTransfer!.dropEffect = found.external ? 'copy' : 'move';
  }
  function dragleave(event: DragEvent) {
    const to = event.relatedTarget as Node | null;
    if (!(event.currentTarget as Node).contains(to)) drag = undefined;
  }
  function drop(event: DragEvent) {
    const found = landing(event);
    drag = undefined;
    // A file beside every target must not replace the page.
    if (event.dataTransfer?.types.includes('Files')) event.preventDefault();
    if (!found) return;
    event.preventDefault();
    event.stopPropagation();
    if (found.external) void upload(fromDrop(event.dataTransfer!), found.into);
    else if (clipboard.drag) void move(clipboard.drag.paths, found.into);
    clipboard.drag = undefined;
  }

  let renaming = $state<{ key: string; draft: string; busy: boolean }>();
  let replacing = $state.raw<{
    from: string;
    to: string;
    name: string;
    size: number;
    modified?: number | null;
  }>();
  function rename(row: Row | undefined) {
    if (!row?.usable) return;
    notice = undefined;
    renaming = { key: row.key, draft: shown(row.name), busy: false };
  }
  async function submitRename(replace?: typeof replacing) {
    const row = rows.find((r) => r.key === renaming?.key);
    if (!renaming || renaming.busy || !row || !path) return;
    const name = renaming.draft;
    // Unchanged, also where the screen leaves characters out.
    if (name === row.name || name === shown(row.name)) {
      renaming = undefined;
      return list?.focus(row.key);
    }
    const bad = badName(name);
    if (bad) {
      notice = { text: bad };
      return;
    }
    const from = join(path, row.name),
      to = join(path, name);
    renaming.busy = true;
    notice = undefined;
    try {
      const entry = await call<Entry>(api, host, {
        action: 'rename',
        from,
        to,
        ...(replace
          ? { replace: { size: replace.size, modified: replace.modified } }
          : {}),
      });
      if (dead) return;
      replacing = undefined;
      renaming = undefined;
      // Another folder may be on screen by now.
      if (parent(from) !== path) return;
      folder.put({ ...entry, key: entry.name }, row.key);
      list?.focus(entry.name);
    } catch (e) {
      if (dead || !renaming) return;
      renaming.busy = false;
      replacing = undefined;
      const error = failure(e);
      if (error.code !== 'exists') return refused('Could not rename.', e);
      const { kind, size = 0, modified } = error.body;
      const found = { from, to, name, size, modified };
      // Only a file takes the place of a file.
      const can = kind === 'file' && row.kind === 'file';
      notice = {
        text: `${kind === 'folder' ? 'A folder' : kind === 'file' ? 'A file' : 'An item'} named ${shown(name)} already exists.`,
        actions: can
          ? [{ label: 'Replace…', run: () => (replacing = found) }]
          : [],
      };
    }
  }
  $effect(() => {
    if (!renaming) untrack(() => (notice = undefined));
  });

  let creating = $state<{
    kind: 'folder' | 'file';
    name: string;
    error: string;
    busy: boolean;
  }>();
  function create(kind: 'folder' | 'file') {
    creating = { kind, name: '', error: '', busy: false };
  }
  async function submitCreate() {
    const made = creating,
      at = path;
    if (!made || made.busy || !at) return;
    made.error = badName(made.name) ?? '';
    if (made.error) return;
    made.busy = true;
    try {
      const entry = await call<Entry>(api, host, {
        action: made.kind === 'folder' ? 'mkdir' : 'create',
        path: join(at, made.name),
      });
      if (dead) return;
      creating = undefined;
      if (path === at) {
        folder.filter = '';
        folder.put({ ...entry, key: entry.name });
        await tick();
        list?.focus(entry.name);
      }
    } catch (e) {
      if (dead) return;
      const error = failure(e);
      if (ASKS.includes(error.code ?? '')) {
        creating = undefined;
        ask(error);
      } else if (creating) {
        creating.busy = false;
        creating.error = error.message;
      }
    }
  }

  // --- Cut and paste -----------------------------------------------------------

  const mine = $derived(
    clipboard.cut?.host === key && clipboard.cut.protocol === folder.protocol
      ? clipboard.cut
      : undefined,
  );
  const cutKeys = $derived(
    new Set(mine && mine.folder === path ? mine.paths.map(lastName) : []),
  );
  function cut(items: Row[]) {
    if (!path || !folder.protocol || !items.length) return;
    clipboard.cut = {
      host: key,
      protocol: folder.protocol,
      folder: path,
      paths: items.map((row) => join(path, row.name)),
    };
  }
  /** A move that waits for answers about names that are taken. */
  let moving = $state.raw<{
    paths: string[];
    into: string;
    conflicts: Conflict[];
    decisions: Record<string, unknown>;
    round: number;
  }>();
  /** How many items are being moved right now. */
  let sending = $state(0);
  async function move(
    paths: string[],
    into: string,
    decisions: Record<string, unknown> = {},
    round = 0,
  ) {
    // A second paste would ask for what the first one has moved already.
    if (sending) return;
    notice = undefined;
    sending = paths.length;
    try {
      const reply = await call<Moved>(api, host, {
        action: 'move',
        paths,
        folder: into,
        ...(round ? { decisions } : {}),
      }).finally(() => (sending = 0));
      if (dead) return;
      if (reply.conflicts.length) {
        const { conflicts } = reply;
        moving = { paths, into, conflicts, decisions, round: round + 1 };
        return;
      }
      if (clipboard.cut?.paths === paths) clipboard.cut = undefined;
      const { moved, failed } = reply;
      if (moved.length)
        toast({
          text: `Moved ${moved.length} ${moved.length === 1 ? 'item' : 'items'} to ${shown(lastName(into))}.`,
          action: { label: 'Undo', run: () => void undo(moved) },
          key: 'files-moved',
        });
      await reread();
      if (failed.length)
        notice = {
          text: `Could not move ${shown(lastName(failed[0].path))}${failed.length > 1 ? ` and ${failed.length - 1} more` : ''}. ${shownPath(failed[0].error)}`,
        };
    } catch (e) {
      if (!dead) refused('Could not move.', e);
    }
  }
  const movingTitle = $derived.by(() => {
    if (!moving) return '';
    const n = moving.conflicts.length;
    return `${n} of ${moving.paths.length} ${moving.paths.length === 1 ? 'item' : 'items'} already ${n === 1 ? 'exists' : 'exist'} in ${shownPath(moving.into)}`;
  });
  function answerMove(all?: Choice, each?: Record<string, Choice>) {
    const asked = moving;
    if (!asked) return;
    moving = undefined;
    const decisions = { ...asked.decisions };
    for (const c of asked.conflicts) {
      const choice = each?.[lastName(c.path)] ?? all ?? 'skip';
      // To replace, the values of what was shown go back.
      decisions[c.path] =
        choice !== 'replace'
          ? choice
          : c.replaceable
            ? { size: c.size, modified: c.modified }
            : 'skip';
    }
    void move(asked.paths, asked.into, decisions, asked.round);
  }
  let picking = $state.raw<{ from: string; paths: string[] }>();
  function moveTo(items: Row[]) {
    if (!path || !items.length) return;
    picking = { from: path, paths: items.map((row) => join(path, row.name)) };
  }
  async function undo(moved: Moved['moved']) {
    let failed: unknown;
    // Without `replace`: an old name that was taken meanwhile stays taken.
    for (const item of moved) {
      try {
        await call(api, host, {
          action: 'rename',
          from: item.to,
          to: item.from,
        });
      } catch (e) {
        failed = e;
      }
    }
    if (dead) return;
    await reread();
    if (failed) refused('Could not undo the move.', failed);
  }
  function paste(into = path) {
    if (mine && into) void move(mine.paths, into);
  }

  async function copy(text: string) {
    try {
      await navigator.clipboard.writeText(text);
      toast({ text: 'Path copied.', key: 'files-copy' });
    } catch {
      toast({
        text: 'Could not copy the path.',
        tone: 'bad',
        key: 'files-copy',
      });
    }
  }

  // --- Menus and keys ----------------------------------------------------------

  const isFolder = (row: Row) =>
    row.kind === 'folder' || (row.kind === 'link' && row.linkFolder);
  /** What an action is about: the selection, else the row in use. */
  function targets(row?: Row) {
    // A row that the filter hides is not the row in use.
    const active = row ?? folder.visible.find((r) => r.key === folder.active);
    const items = chosen.length ? chosen : active ? [active] : [];
    return items.filter((item) => item.usable);
  }
  function activate(row: Row) {
    if (!row.usable || !path) return;
    if (isFolder(row)) void enter(join(path, row.name), row.key);
    else void edit(row);
  }
  const tools = (at: string): MenuItem[] =>
    ssh
      ? [
          { label: 'Open terminal here', run: () => onterminal(host, at) },
          { label: 'Open scripts here', run: () => onscripts(host, at) },
        ]
      : [];
  function folderItems(): MenuItem[] {
    const at = path;
    if (!at) return [];
    return [
      { label: 'New folder…', run: () => create('folder') },
      { label: 'New file…', run: () => create('file') },
      {
        label: 'Paste here',
        disabled: !mine,
        reason: mine ? undefined : 'Cut something first.',
        run: () => paste(),
      },
      { label: 'Copy path', run: () => void copy(at) },
      ...tools(at),
    ];
  }
  function rowMenu(row: Row, at: Point) {
    const here = path;
    if (!here) return;
    if (!folder.selected.has(row.key)) folder.selected = new Set();
    const items = targets(row);
    if (!items.length) return;
    const one = items.length === 1 ? items[0] : undefined;
    const full = one && join(here, one.name);
    const dir = one && isFolder(one);
    const menu: MenuItem[] = [];
    if (one && dir)
      menu.push({ label: 'Open', keys: 'Enter', run: () => activate(one) });
    if (one && !dir)
      menu.push({ label: 'Edit', keys: 'Enter', run: () => void edit(one) });
    menu.push({ label: 'Download', run: () => void download(items) });
    if (one) menu.push({ label: 'Rename', keys: 'F2', run: () => rename(one) });
    menu.push(
      { label: 'Move…', run: () => moveTo(items) },
      { label: 'Cut', keys: 'Ctrl+X', run: () => cut(items) },
      {
        label: 'Paste here',
        keys: 'Ctrl+V',
        disabled: !mine,
        reason: mine ? undefined : 'Cut something first.',
        run: () => paste(dir ? full : here),
      },
      {
        label: 'Permissions…',
        reason: onlyLinks(items) ? 'Links are not changed.' : undefined,
        run: () => permit(items),
      },
    );
    if (full)
      menu.push(
        { label: 'Copy path', run: () => void copy(full) },
        ...tools(dir ? full : here),
      );
    menu.push('separator', {
      label: 'Delete…',
      keys: 'Delete',
      danger: true,
      run: () => remove(items),
    });
    openMenu(at, menu, `Actions for ${one ? shown(one.name) : 'selection'}`);
  }
  const folderMenu = (at: Point) =>
    openMenu(at, folderItems(), 'Folder actions');

  function keys(event: KeyboardEvent) {
    const mod = event.ctrlKey || event.metaKey;
    const pressed =
      event.key.length === 1 ? event.key.toLowerCase() : event.key;
    // Some layouts type "/" with Shift.
    if (event.shiftKey && pressed !== '/') return;
    if (event.altKey) {
      if (mod || pressed !== 'ArrowUp') return;
      up();
    } else if (mod) {
      if (pressed === 'x') cut(targets());
      else if (pressed === 'v') paste();
      else if (pressed === 'f') filterInput?.focus();
      else return;
    } else if (pressed === 'Backspace') up();
    else if (pressed === 'F5') void go(path);
    else if (pressed === 'F2')
      rename(folder.visible.find((r) => r.key === folder.active));
    else if (pressed === 'Delete') remove();
    else if (pressed === '/') filterInput?.focus();
    else if (pressed === 'Escape' && folder.selected.size)
      folder.selected = new Set();
    else return;
    event.preventDefault();
  }

  // --- Saved folders -----------------------------------------------------------

  let bookmarks = $state<string[]>([]),
    bookmarkBusy = $state(false),
    bookmarkError = $state(''),
    showSaved = $state(false);
  $effect(() => {
    refresh;
    if (usable) untrack(() => void bookmark('list'));
  });
  async function bookmark(action: 'list' | 'save' | 'remove', at?: string) {
    if (!usable || bookmarkBusy) return;
    bookmarkBusy = true;
    bookmarkError = '';
    try {
      const result = await api.request<{ paths: string[] }>('/api/bookmarks', {
        method: 'POST',
        body: JSON.stringify({
          host_id: host.id,
          address: host.address,
          port: host.port,
          username: host.username,
          action,
          ...(at === undefined ? {} : { path: at }),
        }),
      });
      if (!dead) bookmarks = result.paths;
    } catch (e) {
      if (!dead) bookmarkError = failure(e).message;
    } finally {
      bookmarkBusy = false;
    }
  }
</script>

<!-- svelte-ignore a11y_no_noninteractive_element_interactions -->
<section
  class={['file-manager', { dropping: drag }]}
  aria-label={`Files for ${host.name}`}
  bind:clientWidth={width}
  ondragenter={dragover}
  ondragover={dragover}
  ondragleave={dragleave}
  ondragend={() => (drag = clipboard.drag = undefined)}
  ondrop={drop}
>
  <header>
    <FolderOpen aria-hidden="true" />
    <div class="identity">
      <h1>Files · {host.name}</h1>
      <p>{host.username}@{host.address}:{host.port}</p>
    </div>
    {#if folder.protocol}
      <strong class="protocol">{folder.protocol.toUpperCase()}</strong>
    {/if}
    <Button
      size="sm"
      icon={Cable}
      disabled={!usable}
      onclick={() => {
        askError = '';
        question = { kind: 'settings' };
      }}
    >
      Connection…
    </Button>
  </header>
  <div class={['browse', { away: editing }]}>
    {#if !valid}
      <p role="alert">
        This profile changed or was removed. Reopen Files from the current saved
        profile.
      </p>
    {:else if !enabled}
      <p role="alert">Restart with --enable-terminal to use files.</p>
    {:else}
      <div class="bar">
        <Button
          size="sm"
          iconOnly
          icon={ArrowUp}
          label="Up"
          disabled={!path || path === '/'}
          onclick={up}
        />
        <Button
          size="sm"
          iconOnly
          icon={RefreshCw}
          label="Refresh"
          busy={folder.loading !== null && !!folder.listing}
          onclick={again}
        />
        <PathBar {path} ongo={(to) => void go(to)} />
        <div class="filter">
          <TextInput
            bind:value={folder.filter}
            bind:ref={filterInput}
            type="search"
            size="sm"
            prefix={Search}
            clearable
            aria-label="Filter this folder"
            placeholder="Filter"
            onkeydown={(event) => {
              if (event.key === 'Escape' && !folder.filter) list?.focus();
              else if (event.key === 'Enter' || event.key === 'ArrowDown') {
                event.preventDefault();
                list?.focus();
              }
            }}
          />
        </div>
        <Menu
          label="New"
          items={() => [
            {
              label: 'Folder…',
              icon: FolderPlus,
              run: () => create('folder'),
            },
            { label: 'File…', icon: FilePlus, run: () => create('file') },
          ]}
        >
          {#snippet trigger(props)}
            <Button {...props} size="sm" icon={FolderPlus} disabled={!path}>
              New
            </Button>
          {/snippet}
        </Menu>
        <Menu
          label="Upload"
          items={() => [
            { label: 'Files…', run: () => filePicker?.click() },
            { label: 'Folder…', run: () => folderPicker?.click() },
          ]}
        >
          {#snippet trigger(props)}
            <Button {...props} size="sm" icon={Upload} disabled={!path}>
              Upload
            </Button>
          {/snippet}
        </Menu>
        <input
          bind:this={filePicker}
          type="file"
          multiple
          hidden
          data-testid="upload-files"
          onchange={(event) => picked(event.currentTarget)}
        />
        <input
          bind:this={folderPicker}
          type="file"
          multiple
          hidden
          webkitdirectory
          data-testid="upload-folder"
          onchange={(event) => picked(event.currentTarget)}
        />
        {#if ssh}
          <Button
            size="sm"
            icon={Bookmark}
            expanded={showSaved}
            onclick={() => (showSaved = !showSaved)}
          >
            Saved folders
          </Button>
        {/if}
        <Button
          size="sm"
          icon={ListOrdered}
          expanded={transfers.open}
          onclick={() => (transfers.open = !transfers.open)}
        >
          Transfers {transfers.rows.length}
        </Button>
        <Menu label="Folder actions" items={folderItems} placement="bottom-end">
          {#snippet trigger(props)}
            <Button
              {...props}
              size="sm"
              iconOnly
              icon={Ellipsis}
              label="Folder actions"
              disabled={!path}
            />
          {/snippet}
        </Menu>
      </div>

      {#if ssh && showSaved}
        <div class="bookmarks panel">
          {#if bookmarkError}<p role="alert">{bookmarkError}</p>{/if}
          {#if !bookmarks.length}
            <p>Save a folder while browsing to open it here next time.</p>
          {/if}
          {#each bookmarks as saved (saved)}
            <div class="bookmark-row">
              <code title={shownPath(saved)}>{shownPath(saved)}</code>
              <Button size="sm" onclick={() => void go(saved)}>Open</Button>
              <Button size="sm" onclick={() => onterminal(host, saved)}>
                Terminal
              </Button>
              <Button
                size="sm"
                variant="ghost"
                iconOnly
                icon={X}
                label="Remove saved folder {shownPath(saved)}"
                disabled={bookmarkBusy}
                onclick={() => void bookmark('remove', saved)}
              />
            </div>
          {/each}
          <Button
            size="sm"
            icon={path && bookmarks.includes(path) ? BookmarkCheck : Bookmark}
            disabled={!path || bookmarkBusy || bookmarks.includes(path)}
            onclick={() => void bookmark('save', path)}
          >
            {path && bookmarks.includes(path)
              ? 'Folder saved'
              : 'Add this folder'}
          </Button>
        </div>
      {/if}
      {#if folder.protocol === 'ftp'}
        <Banner tone="warn">
          Not encrypted: passwords and files can be read on the network.
        </Banner>
      {/if}
      {#if notice}
        <Banner tone="bad" ondismiss={() => (notice = undefined)}>
          {notice.text}
          {#snippet actions()}
            {#each notice?.actions ?? [] as action}
              <Button size="sm" onclick={action.run}>{action.label}</Button>
            {/each}
          {/snippet}
        </Banner>
      {/if}
      {#if folder.error}
        <Banner
          tone={lost ? 'warn' : 'bad'}
          title={lost ? 'Connection lost' : 'Could not open this folder'}
        >
          {folder.error.message}
          {#snippet actions()}
            {#if lost}
              <Button size="sm" onclick={again}>Reconnect</Button>
            {:else}
              <SshActions
                code={folder.error?.code}
                hostKey={folder.error?.hostKey}
                onsignin={again}
                onretry={again}
              />
              {#if folder.error?.code === 'password-required' || folder.error?.code === 'login-rejected'}
                <Button
                  size="sm"
                  onclick={() => (question = { kind: 'password' })}
                >
                  Enter password
                </Button>
              {:else if folder.error?.code === 'plain-ftp-unconfirmed'}
                <Button
                  size="sm"
                  onclick={() => folder.error && ask(folder.error)}
                >
                  Use FTP without encryption…
                </Button>
              {:else if folder.error?.code?.startsWith('certificate-')}
                <Button
                  size="sm"
                  onclick={() => folder.error && ask(folder.error)}
                >
                  Review certificate
                </Button>
              {:else if folder.error?.code === 'encryption-unavailable'}
                <Button
                  size="sm"
                  onclick={() => (question = { kind: 'settings' })}
                >
                  Connection…
                </Button>
              {:else if folder.error?.code === 'not-found' && folder.error?.target}
                <Button size="sm" onclick={() => void go()}>
                  Go to home folder
                </Button>
                <Button size="sm" onclick={again}>Retry</Button>
              {:else if !isRetryable(folder.error?.code) && !/^(auth-|host-key-)/.test(folder.error?.code ?? '')}
                <Button size="sm" onclick={again}>Retry</Button>
              {/if}
            {/if}
          {/snippet}
        </Banner>
      {/if}

      {#if folder.loading !== null && waiting.current === 'message'}
        <Banner tone="info">
          {long
            ? 'This is taking longer than usual.'
            : `Still working… ${folder.listing ? 'waiting for' : 'connecting to'} ${host.address}`}
          {#snippet actions()}
            {#if long}
              <Button size="sm" onclick={retry}>Retry</Button>
            {/if}
            <Button size="sm" onclick={stopReading}>Cancel</Button>
          {/snippet}
        </Banner>
      {/if}

      {#if folder.listing}
        <div
          class={['contents', { offline: lost }]}
          aria-busy={folder.loading !== null || undefined}
        >
          {#if folder.loading !== null}
            <div
              class="progress"
              role="progressbar"
              aria-label="Opening folder"
            ></div>
          {/if}
          <FileList
            bind:this={list}
            bind:renaming
            {folder}
            {opening}
            over={drag?.key}
            ondrag={lift}
            cut={cutKeys}
            onopen={activate}
            onmenu={rowMenu}
            onfoldermenu={folderMenu}
            onrename={() => void submitRename()}
            onkey={keys}
          >
            {#snippet empty()}
              {#if folder.filter && rows.length}
                <EmptyState title="No items match {shown(folder.filter)}">
                  {#snippet actions()}
                    <Button
                      onclick={() => {
                        folder.filter = '';
                        list?.focus();
                      }}
                    >
                      Clear filter
                    </Button>
                  {/snippet}
                </EmptyState>
              {:else if !folder.error && folder.loading === null && !folder.more}
                <EmptyState
                  title="This folder is empty. Drop files here or choose Upload."
                />
              {/if}
            {/snippet}
          </FileList>
        </div>
        {#if chosen.length}
          <div class="selection" role="group" aria-label="Selection">
            <span>
              {chosen.length} selected · {bytes(
                chosen.reduce(
                  (sum, row) => sum + (row.kind === 'file' ? row.size : 0),
                  0,
                ),
              )}
            </span>
            <Button size="sm" onclick={() => void download(targets())}>
              Download
            </Button>
            <Button size="sm" onclick={() => moveTo(targets())}>Move…</Button>
            <Button
              size="sm"
              reason={onlyLinks(targets())
                ? 'Links are not changed.'
                : undefined}
              onclick={() => permit()}
            >
              Permissions…
            </Button>
            <Button size="sm" onclick={() => remove()}>Delete…</Button>
            <Button size="sm" onclick={() => cut(targets())}>Cut</Button>
            <Button
              size="sm"
              variant="ghost"
              onclick={() => (folder.selected = new Set())}
            >
              Clear selection
            </Button>
          </div>
        {/if}
        <p class="status" role="status">{status}</p>
      {:else if held}
        <EmptyState title="Not connected">
          {#snippet actions()}
            <Button variant="primary" onclick={() => (held = false)}>
              Connect
            </Button>
          {/snippet}
        </EmptyState>
      {:else if folder.loading !== null}
        <Skeleton rows={6} label="Loading files" />
      {/if}
    {/if}
  </div>
  {#if editing}
    <Editor
      {api}
      {host}
      opened={editing.file}
      {usable}
      off={valid && !enabled ? 'Terminal access is off.' : undefined}
      onclose={closeEditor}
      onsaved={(saved) => {
        if (parent(saved) === path) void folder.refresh();
      }}
      ondirty={(value) => (dirty = value)}
      onfailed={(error) => {
        if (ASKS.includes(error.code ?? '')) ask(error);
      }}
      onterminal={ssh ? (at) => onterminal(host, at) : undefined}
    />
  {/if}
  <!-- Also in a tab whose profile changed: the queue is the page's. -->
  {#if transfers.open && enabled}
    <TransferDrawer {api} {owner} />
  {/if}
  {#if drag}
    <p class="drop" aria-live="polite">
      {drag.external ? 'Drop to upload to' : 'Drop to move to'}
      <strong>{shown(lastName(drag.into))}</strong>
    </p>
  {/if}
</section>

<Connection
  {question}
  {host}
  protocol={folder.protocol}
  busy={asking}
  error={askError}
  onanswer={answered}
  ontrust={(sha256) => void settle({ action: 'trustCertificate', sha256 })}
  onforget={(sha256) => void settle({ action: 'forgetCertificate', sha256 })}
  onask={(next) => {
    askError = '';
    question = next;
  }}
  oncancel={() => (question = undefined)}
/>

{#if changing}
  <Permissions
    items={changing.items}
    onchmod={(groups) => void chmod(groups)}
    onrecursive={recursive}
    onclose={() => (changing = undefined)}
  />
{/if}

{#if reviewing}
  <Review
    request={reviewing}
    {api}
    {host}
    onrefused={(error) => {
      reviewing = undefined;
      refused('Could not check what to do.', error);
    }}
    onclose={() => (reviewing = undefined)}
  />
{/if}

<Dialog
  open={!!creating}
  title={creating?.kind === 'file' ? 'New file' : 'New folder'}
  busy={creating?.busy}
  onclose={() => (creating = undefined)}
>
  {#if creating}
    <Field label="Name" error={creating.error}>
      {#snippet children(control)}
        <TextInput
          {...control}
          bind:value={
            () => creating?.name ?? '',
            (name) => creating && (creating.name = name)
          }
          onenter={() => void submitCreate()}
        />
      {/snippet}
    </Field>
  {/if}
  {#snippet footer()}
    <Button disabled={creating?.busy} onclick={() => (creating = undefined)}>
      Cancel
    </Button>
    <Button
      variant="primary"
      busy={creating?.busy}
      onclick={() => void submitCreate()}
    >
      {creating?.kind === 'file' ? 'Create file' : 'Create folder'}
    </Button>
  {/snippet}
</Dialog>

<Conflicts
  open={!!asked}
  title={askedTitle}
  items={asked?.conflicts ?? []}
  total={asked?.conflictsTotal ?? 0}
  cancel="Cancel upload"
  subject={asked?.id ?? ''}
  onanswer={decided}
  oncancel={() => asked && void transfers.cancel(api, asked.id)}
/>

<Conflicts
  open={!!moving}
  title={movingTitle}
  items={moving?.conflicts.map((c) => ({
    path: lastName(c.path),
    replaceable: c.replaceable,
  })) ?? []}
  total={moving?.conflicts.length ?? 0}
  cancel="Cancel"
  subject="move {moving?.round}"
  onanswer={answerMove}
  oncancel={() => (moving = undefined)}
/>

<MovePicker
  open={!!picking}
  {api}
  {host}
  from={picking?.from ?? ''}
  paths={picking?.paths ?? []}
  onmove={(into) => {
    const paths = picking?.paths;
    picking = undefined;
    if (paths) void move(paths, into);
  }}
  onclose={() => (picking = undefined)}
/>

<ConfirmDialog
  open={!!replacing}
  title="Replace {shown(replacing?.name ?? '')}?"
  body="The existing file ({bytes(replacing?.size ?? 0)}{replacing?.modified
    ? `, changed ${relativeTime(replacing.modified * 1000)}`
    : ''}) is permanently overwritten."
  verb="Replace file"
  busy={renaming?.busy}
  onconfirm={() => void submitRename(replacing)}
  oncancel={() => (replacing = undefined)}
/>

<style>
  .file-manager {
    display: flex;
    flex-direction: column;
    gap: var(--s-4);
    box-sizing: border-box;
    height: 100%;
    min-width: 0;
    min-height: 0;
    padding: var(--inset);
    overflow: auto;
  }
  header,
  .bar,
  .selection {
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    gap: var(--s-4);
    flex: none;
    min-width: 0;
  }
  .identity {
    flex: 1;
    min-width: 0;
    overflow-wrap: anywhere;
  }
  h1,
  p {
    margin: 0;
  }
  h1 {
    font: var(--fw-title) var(--fs-title) / var(--lh-title) var(--font-mono);
  }
  .identity p,
  .status {
    color: var(--c-text-2);
    font-size: var(--fs-caption);
  }
  .filter {
    flex: 0 1 14rem;
    min-width: 8rem;
  }
  .panel {
    display: flex;
    flex-direction: column;
    align-items: flex-start;
    gap: var(--s-3);
    flex: none;
    max-height: 35%;
    overflow: auto;
    padding: var(--s-4);
    border: var(--border-width) solid var(--c-line);
    border-radius: var(--r-2);
  }
  .bookmark-row {
    display: flex;
    align-items: center;
    gap: var(--s-3);
    align-self: stretch;
    min-width: 0;
  }
  .bookmark-row code {
    flex: 1;
    min-width: 0;
    overflow-wrap: anywhere;
    white-space: pre-wrap;
  }
  .contents {
    position: relative;
    display: flex;
    flex-direction: column;
    flex: 1;
    min-height: 12rem;
    border: var(--border-width) solid var(--c-line);
    border-radius: var(--r-2);
    overflow: hidden;
  }
  .offline {
    opacity: 0.55;
  }
  .progress {
    position: absolute;
    inset: 0 0 auto;
    z-index: var(--z-sticky);
    height: 2px;
    background: var(--c-accent);
  }
  .status {
    flex: none;
  }
  .file-manager {
    position: relative;
  }
  .browse {
    display: contents;
  }
  .browse.away {
    display: none;
  }
  .dropping {
    outline: var(--ring-width) dashed var(--c-accent);
    outline-offset: var(--ring-inset);
  }
  .drop {
    position: absolute;
    inset: auto var(--inset) var(--inset);
    z-index: var(--z-popover);
    padding: var(--s-4);
    border: var(--border-width) solid var(--c-accent);
    border-radius: var(--r-2);
    background: var(--c-raised);
    text-align: center;
    pointer-events: none;
  }
</style>
