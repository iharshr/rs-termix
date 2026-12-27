use super::notice::Notice as _;
use super::tools::{Pick, Work};
use super::{
    Client, ConflictItem, Crumb, FileItem, FilePanel, FilesUi, HostChoice, MainWindow, SavedFolder,
};
use crate::files::TransferSpec;
use crate::files::{
    Choice, DESKTOP_LIMIT, Decision, Draft, Encoding, Entry, EntryKind, FileFailure, Hold,
    MoveChoice, Newline, Op, Protocol, Reply, Seen, Word,
};
use crate::ssh::SshError;
use rs_termix_core::{Endpoint, FileEndpoint, FileProtocol};
use slint::{ComponentHandle, Model, ModelNotify, ModelRc, ModelTracker};
use std::{
    cell::RefCell,
    collections::{HashMap, HashSet},
    path::PathBuf,
    rc::Rc,
};

/// The row model of one listed folder. A row is made only when the list asks for
/// it, so that a folder of 100,000 entries costs no more than its names.
#[derive(Default)]
pub(super) struct Rows {
    data: RefCell<Data>,
    notify: ModelNotify,
}
#[derive(Default)]
struct Data {
    entries: Vec<Entry>,
    /// The entries in view, as indexes, filtered and sorted.
    order: Vec<usize>,
    selected: HashSet<usize>,
    /// Names of the folder in view that were cut.
    cut: HashSet<String>,
    /// The entry that a request is about.
    busy: Option<usize>,
}
impl Model for Rows {
    type Data = FileItem;
    fn row_count(&self) -> usize {
        self.data.borrow().order.len()
    }
    fn row_data(&self, row: usize) -> Option<FileItem> {
        let data = self.data.borrow();
        let index = *data.order.get(row)?;
        let entry = data.entries.get(index)?;
        let mut row = item(
            entry,
            data.selected.contains(&index),
            data.busy == Some(index),
        );
        row.cut = data.cut.contains(&entry.name);
        Some(row)
    }
    fn model_tracker(&self) -> &dyn ModelTracker {
        &self.notify
    }
    fn as_any(&self) -> &dyn std::any::Any {
        self
    }
}
impl Rows {
    /// Every row in view changed in place.
    fn touch(&self) {
        for row in 0..self.row_count() {
            self.notify.row_changed(row);
        }
    }
    fn entry(&self, row: usize) -> Option<(usize, Entry)> {
        let data = self.data.borrow();
        let index = *data.order.get(row)?;
        Some((index, data.entries.get(index)?.clone()))
    }
    fn row_of(&self, index: usize) -> Option<usize> {
        self.data.borrow().order.iter().position(|i| *i == index)
    }
    fn index_of(&self, name: &str) -> Option<usize> {
        self.data
            .borrow()
            .entries
            .iter()
            .position(|e| e.name == name)
    }
    /// Filter and sort again. The selection keeps what is still in view.
    fn arrange(&self, filter: &str, sort: i32, descending: bool) {
        {
            let mut data = self.data.borrow_mut();
            let data = &mut *data;
            data.order = arrange(&data.entries, filter, sort, descending);
            let seen: HashSet<usize> = data.order.iter().copied().collect();
            data.selected.retain(|index| seen.contains(index));
        }
        self.notify.reset();
    }
}

/// A request that could not be finished, waiting for an answer of the user.
struct Renaming {
    entry: usize,
    shown: String,
    to: String,
    seen: Option<Seen>,
}
/// What one tab has listed, and what runs for it.
#[derive(Default)]
struct Browse {
    rows: Rc<Rows>,
    /// Keeps the session while the tab is open.
    hold: Option<(Endpoint, Hold)>,
    /// The folder in `rows`. Empty: none.
    path: String,
    /// Counts the folders asked for. An older answer is dropped.
    generation: u64,
    total: usize,
    hidden: usize,
    truncated: bool,
    /// Further pages are read.
    more: bool,
    renaming: Option<Renaming>,
    /// The certificate in question: offered, and trusted before.
    certificate: (String, String),
}
/// Items that wait to be pasted.
struct Cut {
    folder: String,
    paths: Vec<String>,
}
/// The folder list of "Move…".
#[derive(Default)]
struct Picker {
    paths: Vec<String>,
    from: String,
    at: String,
    names: Vec<String>,
    generation: u64,
}
/// A move that waits for answers about names that are taken. Nothing moved yet.
struct MoveAsk {
    endpoint: Endpoint,
    paths: Vec<String>,
    into: String,
    decisions: HashMap<String, MoveChoice>,
    /// The path, whether a file could replace it, and what was shown of it.
    conflicts: Vec<(String, bool, Seen)>,
}
#[derive(Default)]
pub(super) struct Manager {
    host: Option<rs_termix_core::Host>,
    /// Dropped files that wait for a folder to be chosen.
    staged: Vec<PathBuf>,
    browse: Browse,
    cut: Option<Cut>,
    picker: Option<Picker>,
    asked: Option<MoveAsk>,
    moving: bool,
    editor: Option<Editor>,
    /// Counts the files opened. An older answer is dropped.
    editor_seq: u64,
}
/// The file of the editor. Its text is in the panel.
struct Editor {
    endpoint: Endpoint,
    path: String,
    revision: String,
    encoding: Encoding,
}
/// Twelve permission bits, from set-user-ID down to "others may execute".
const BITS: usize = 12;
const OCTAL_HINT: &str = "Enter three or four octal digits.";
/// 0: not set, 1: set, 2: differs inside the selection.
fn common_bits(modes: &[Option<u32>]) -> Vec<i32> {
    (0..BITS)
        .map(|at| {
            let bit = 0o4000 >> at;
            let mut set = modes.iter().map(|m| m.map(|m| i32::from(m & bit != 0)));
            let first = set.next().flatten();
            if set.all(|value| value == first) {
                first.unwrap_or(2)
            } else {
                2
            }
        })
        .collect()
}
/// Empty while a bit differs.
fn octal_text(bits: &[i32]) -> String {
    if bits.contains(&2) {
        return String::new();
    }
    let mode = bits
        .iter()
        .enumerate()
        .filter(|(_, bit)| **bit == 1)
        .fold(0u32, |sum, (at, _)| sum | (0o4000 >> at));
    format!("{mode:03o}")
}
fn parse_octal(text: &str) -> Option<u32> {
    let digits = matches!(text.len(), 3 | 4) && text.bytes().all(|b| (b'0'..=b'7').contains(&b));
    digits.then(|| u32::from_str_radix(text, 8).ok()).flatten()
}
/// The mode of one item: what differs stays as it is.
fn apply_bits(bits: &[i32], mode: u32) -> u32 {
    bits.iter()
        .enumerate()
        .fold(mode & 0o7777, |mode, (at, bit)| match bit {
            0 => mode & !(0o4000 >> at),
            1 => mode | (0o4000 >> at),
            _ => mode,
        })
}
fn copy_name(name: &str) -> String {
    match name.rfind('.') {
        Some(dot) if dot > 0 => format!("{} (copy){}", &name[..dot], &name[dot..]),
        _ => format!("{name} (copy)"),
    }
}
fn newline_index(newline: Newline) -> i32 {
    match newline {
        Newline::Lf => 0,
        Newline::Crlf => 1,
        Newline::Mixed => 2,
    }
}
fn last_name(path: &str) -> &str {
    path.rsplit('/').next().unwrap_or_default()
}
/// A draft that was not saved.
pub(super) fn unsaved(row: &FilePanel) -> bool {
    row.editor_open
        && (row.editor_text != row.editor_saved || row.editor_newline != row.editor_saved_newline)
}
/// The editor goes, with its text.
fn close_editor(p: &mut FilePanel) {
    p.editor_open = false;
    p.editor_text = "".into();
    p.editor_saved = "".into();
    p.editor_error = "".into();
    p.editor_busy = false;
    p.editor_discard = "".into();
}
fn join(base: &str, name: &str) -> String {
    format!("{}/{}", base.trim_end_matches('/'), name)
}
fn parent(path: &str) -> String {
    match path.trim_end_matches('/').rsplit_once('/') {
        Some(("", _)) | None => "/".into(),
        Some((parent, _)) => parent.into(),
    }
}
/// A name from a server as the screen may show it: nothing in it turns the text
/// around or moves to another line. What is sent back is the name itself.
pub(super) fn visible(text: &str) -> String {
    text.chars()
        .map(|c| {
            if c.is_control()
                || matches!(c, '\u{61c}' | '\u{200e}' | '\u{200f}' | '\u{2028}'..='\u{202e}' | '\u{2066}'..='\u{2069}')
            {
                '\u{fffd}'
            } else {
                c
            }
        })
        .collect()
}
fn size_text(bytes: u64) -> String {
    let mut value = bytes as f64;
    let mut unit = 0;
    let units = ["B", "KiB", "MiB", "GiB", "TiB"];
    while value >= 1024.0 && unit + 1 < units.len() {
        value /= 1024.0;
        unit += 1;
    }
    if unit == 0 || value >= 10.0 || value.fract() < 0.05 {
        format!("{value:.0} {}", units[unit])
    } else {
        format!("{value:.1} {}", units[unit])
    }
}
/// "2026-12-26 10:04", in UTC.
fn date_text(seconds: i64) -> String {
    let (days, rest) = (seconds.div_euclid(86_400), seconds.rem_euclid(86_400));
    // Howard Hinnant's civil_from_days.
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let day_of_era = z - era * 146_097;
    let year_of_era =
        (day_of_era - day_of_era / 1460 + day_of_era / 36_524 - day_of_era / 146_096) / 365;
    let day_of_year = day_of_era - (365 * year_of_era + year_of_era / 4 - year_of_era / 100);
    let month = (5 * day_of_year + 2) / 153;
    let day = day_of_year - (153 * month + 2) / 5 + 1;
    let month = if month < 10 { month + 3 } else { month - 9 };
    let year = year_of_era + era * 400 + i64::from(month <= 2);
    format!(
        "{year:04}-{month:02}-{day:02} {:02}:{:02}",
        rest / 3600,
        rest % 3600 / 60
    )
}
fn mode_text(mode: u32) -> String {
    let mut text = String::with_capacity(9);
    for (shift, special, mark) in [(6, 0o4000, 's'), (3, 0o2000, 's'), (0, 0o1000, 't')] {
        let bits = mode >> shift;
        text.push(if bits & 4 != 0 { 'r' } else { '-' });
        text.push(if bits & 2 != 0 { 'w' } else { '-' });
        text.push(match (bits & 1 != 0, mode & special != 0) {
            (true, false) => 'x',
            (false, false) => '-',
            (true, true) => mark,
            (false, true) => mark.to_ascii_uppercase(),
        });
    }
    text
}
fn is_folder(entry: &Entry) -> bool {
    entry.kind == EntryKind::Folder || entry.link_folder
}
fn kind_word(kind: EntryKind) -> &'static str {
    match kind {
        EntryKind::File => "file",
        EntryKind::Folder => "folder",
        EntryKind::Link => "link",
        EntryKind::Other => "other",
    }
}
fn item(entry: &Entry, selected: bool, busy: bool) -> FileItem {
    let name = visible(&entry.name);
    let size = match entry.kind {
        EntryKind::File => size_text(entry.size),
        _ => String::new(),
    };
    let mut label = format!("{name}, {}", kind_word(entry.kind));
    if !size.is_empty() {
        label = format!("{label}, {size}");
    }
    if !entry.usable {
        label.push_str(", name cannot be used");
    }
    FileItem {
        name: name.into(),
        kind: kind_word(entry.kind).into(),
        folder: is_folder(entry),
        size: size.into(),
        modified: entry.modified.map(date_text).unwrap_or_default().into(),
        mode: entry.mode.map(mode_text).unwrap_or_default().into(),
        usable: entry.usable,
        selected,
        busy,
        cut: false,
        label: label.into(),
    }
}
/// The order of the rows in view: folders first, then by the chosen column. By
/// name, ascending, is the order in which the folder was read.
fn arrange(entries: &[Entry], filter: &str, sort: i32, descending: bool) -> Vec<usize> {
    let wanted = filter.to_lowercase();
    let mut order: Vec<usize> = (0..entries.len())
        .filter(|i| wanted.is_empty() || entries[*i].name.to_lowercase().contains(&wanted))
        .collect();
    if sort == 0 && !descending {
        order.sort_by_key(|i| !is_folder(&entries[*i]));
        return order;
    }
    order.sort_by(|a, b| {
        let (x, y) = (&entries[*a], &entries[*b]);
        let value = match sort {
            1 => x.size.cmp(&y.size),
            2 => x.modified.cmp(&y.modified),
            3 => x.mode.cmp(&y.mode),
            _ => std::cmp::Ordering::Equal,
        };
        let value = value.then_with(|| a.cmp(b));
        is_folder(y)
            .cmp(&is_folder(x))
            .then(if descending { value.reverse() } else { value })
    });
    order
}
/// The path as buttons: the root, and the last two folders.
fn crumbs(path: &str) -> Vec<Crumb> {
    let short = |name: &str| {
        let name = visible(name);
        match name.char_indices().nth(18) {
            Some((end, _)) => format!("{}…", &name[..end]),
            None => name,
        }
    };
    let crumb = |label: String, path: String| Crumb {
        label: label.into(),
        path: path.into(),
    };
    if path.is_empty() {
        return Vec::new();
    }
    let absolute = path.starts_with('/');
    let mut built = String::new();
    let mut all = Vec::new();
    for part in path.split('/').filter(|p| !p.is_empty()) {
        if absolute || !built.is_empty() {
            built.push('/');
        }
        built.push_str(part);
        all.push(crumb(short(part), built.clone()));
    }
    let mut out = Vec::new();
    if absolute {
        out.push(crumb("/".into(), "/".into()));
    }
    if all.len() > 2 {
        let skipped = all[all.len() - 3].path.to_string();
        out.push(crumb("…".into(), skipped));
        out.extend(all.split_off(all.len() - 2));
    } else {
        out.append(&mut all);
    }
    out
}
fn panel(ui: &MainWindow) -> FilePanel {
    ui.global::<FilesUi>().get_current()
}
/// Change what the tab shows whose code runs.
fn patch(ui: &MainWindow, change: impl FnOnce(&mut FilePanel)) {
    let global = ui.global::<FilesUi>();
    let mut current = global.get_current();
    change(&mut current);
    global.set_current(current);
}
/// Every question of the tab goes away, with what was typed into it.
fn close_dialog(row: &mut FilePanel) {
    row.dialog = "".into();
    row.dialog_busy = false;
    row.dialog_error = "".into();
    row.dialog_text = "".into();
    row.new_name = "".into();
    row.conflict_id = "".into();
}
fn protocol_index(protocol: Option<FileProtocol>) -> i32 {
    match protocol {
        None => 0,
        Some(FileProtocol::Ftps) => 1,
        Some(FileProtocol::Ftp) => 2,
    }
}
fn protocol_name(protocol: Protocol) -> &'static str {
    match protocol {
        Protocol::Sftp => "SFTP",
        Protocol::Ftps => "FTPS",
        Protocol::Ftp => "FTP",
    }
}
const STAGED_LIMIT: usize = 512;
fn stage(staged: &mut Vec<PathBuf>, paths: Vec<PathBuf>) -> bool {
    for path in paths {
        if staged.contains(&path) {
            continue;
        }
        if staged.len() == STAGED_LIMIT {
            return false;
        }
        staged.push(path);
    }
    true
}
fn selection_summary(staged: &[PathBuf]) -> String {
    let name = |p: &PathBuf| {
        p.file_name()
            .map(|n| visible(&n.to_string_lossy()))
            .unwrap_or_default()
    };
    let names = staged.iter().take(3).map(name).collect::<Vec<_>>();
    let more = if staged.len() > 3 { " …" } else { "" };
    let count = staged.len();
    let items = if count == 1 { "item" } else { "items" };
    format!("{count} {items} · {}{more}", names.join(", "))
}

impl Client {
    /// The file was dropped on the Network page, or nowhere in particular and is a VPN
    /// profile.
    pub(super) fn for_network(
        &self,
        ui: &MainWindow,
        path: &std::path::Path,
        point: Option<(f32, f32)>,
    ) -> bool {
        ui.invoke_page_shown("network".into())
            && match point {
                Some((x, y)) => ui.invoke_inside_pane("network".into(), x, y),
                None => super::network::is_profile(path),
            }
    }
    /// A file was dropped on a Files tab, or nowhere in particular.
    pub(super) fn dropped(&self, ui: &MainWindow, path: PathBuf, point: Option<(f32, f32)>) {
        let id = drop_target(ui, point).unwrap_or_else(|| "files:".to_owned());
        if id == "files:" {
            ui.set_sidebar("hosts".into());
            ui.invoke_navigate("destinations".into());
        }
        let row = ui.get_file_panels().iter().find(|r| r.id == id.as_str());
        match row.filter(|r| r.state == "listed") {
            // Straight into the folder on the screen.
            Some(row) => self.drop_upload(ui, &id, row.remote_path.to_string(), path),
            None => self.tool_scope(ui, &id, || self.stage_files(ui, vec![path])),
        }
    }
    /// Files are dragged over the window, or no longer are.
    pub(super) fn file_hover(&self, ui: &MainWindow, point: Option<(f32, f32)>, over: bool) {
        let target = over.then(|| drop_target(ui, point)).flatten();
        self.change_panels(ui, |row| {
            let over = target.as_deref() == Some(row.id.as_str());
            std::mem::replace(&mut row.drop_over, over) != over
        });
    }
    fn stage_files(&self, ui: &MainWindow, paths: Vec<PathBuf>) {
        let (all, summary) = {
            let mut state = self.manager.borrow_mut();
            let all = stage(&mut state.staged, paths);
            (all, selection_summary(&state.staged))
        };
        patch(ui, |p| p.local_path = summary.into());
        if all {
            ui.say("Files staged locally. Open the folder, then choose Upload here.".into());
        } else {
            ui.failed("Too many dropped paths; extra selection rejected.".into());
        }
    }

    pub(super) fn file_action_inner(&self, ui: &MainWindow, action: &str, arg: &str) {
        if self.browse_action(ui, action, arg) || self.transfer_start_action(ui, action) {
            return;
        }
        if action == "files" {
            self.open_files_tab(ui, arg);
            return;
        }
        if [
            "save-directory",
            "remove-directory",
            "bookmark-files",
            "bookmark-terminal",
            "terminal-directory",
            "folder-scripts",
        ]
        .contains(&action)
        {
            self.directory_action(ui, action, arg);
        }
    }

    /// Upload by the chooser, or what was dropped before a folder was open.
    fn transfer_start_action(&self, ui: &MainWindow, action: &str) -> bool {
        match action {
            "upload-files" | "upload-folder" => {
                let Some((endpoint, folder)) = self.listed_folder(ui) else {
                    return true;
                };
                let pick = if action == "upload-folder" {
                    Pick::Folder("Choose a folder to upload")
                } else {
                    Pick::Files
                };
                self.pick(pick, move |client, ui, roots| {
                    client.start_transfer(ui, endpoint, Work::Upload { folder, roots }, false)
                });
            }
            "upload" => {
                if panel(ui).preparing {
                    return true;
                }
                let roots = self.manager.borrow().staged.clone();
                if roots.is_empty() {
                    ui.say("Choose or drop files to stage an upload.".into());
                } else if let Some((endpoint, folder)) = self.listed_folder(ui) {
                    self.start_transfer(ui, endpoint, Work::Upload { folder, roots }, true);
                }
            }
            "clear-staged" => {
                self.clear_staged(ui);
                ui.say("Upload selection cleared".into());
            }
            _ => return false,
        }
        true
    }
    pub(super) fn clear_staged(&self, ui: &MainWindow) {
        self.manager.borrow_mut().staged.clear();
        patch(ui, |p| p.local_path = "".into());
    }
    fn listed_folder(&self, ui: &MainWindow) -> Option<(Endpoint, String)> {
        let state = self.manager.borrow();
        let listed = panel(ui).state == "listed" && !state.browse.path.is_empty();
        let endpoint = state.browse.hold.as_ref().map(|(e, _)| e.clone());
        match endpoint.filter(|_| listed) {
            Some(endpoint) => Some((endpoint, state.browse.path.clone())),
            None => {
                drop(state);
                ui.say("Open the folder first.".into());
                None
            }
        }
    }

    fn directory_action(&self, ui: &MainWindow, action: &str, arg: &str) {
        let state = self.manager.borrow();
        if panel(ui).protocol != "SFTP" {
            ui.failed("Saved folders and terminal destinations are available with SFTP.".into());
            return;
        }
        let Some(host) = state.host.clone() else {
            return;
        };
        let path = if matches!(
            action,
            "save-directory" | "terminal-directory" | "folder-scripts"
        ) {
            // A folder row of the menu, else the folder that is listed.
            let row = arg
                .parse()
                .ok()
                .and_then(|row| state.browse.rows.entry(row));
            match row.filter(|(_, e)| e.usable && is_folder(e)) {
                Some((_, entry)) => join(&state.browse.path, &entry.name),
                None => state.browse.path.clone(),
            }
        } else {
            arg.to_owned()
        };
        if !rs_termix_core::valid_directory(&path) {
            ui.failed(
                "Enter a folder path of at most 4096 bytes without control characters.".into(),
            );
            return;
        }
        drop(state);
        let store = self.store.clone();
        let action = action.to_owned();
        let requested = action.clone();
        let selected_path = path.clone();
        self.tool_task(
            async move {
                let fresh = store
                    .get_host(&host.id)
                    .await?
                    .ok_or_else(|| anyhow::anyhow!("Host removed"))?;
                anyhow::ensure!(
                    fresh.address == host.address
                        && fresh.username == host.username
                        && fresh.port == host.port,
                    "Host changed"
                );
                let bookmarks = match requested.as_str() {
                    "save-directory" => store.save_bookmark(&host, &path).await?,
                    "remove-directory" => store.remove_bookmark(&host, &path).await?,
                    _ => store.list_bookmarks(&host).await?,
                };
                if requested.starts_with("bookmark-") {
                    anyhow::ensure!(bookmarks.contains(&path), "Saved folder removed");
                }
                Ok::<_, anyhow::Error>((fresh, bookmarks))
            },
            move |client, ui, result| {
                match result {
                    Ok((host, bookmarks)) => {
                        patch(ui, |p| p.bookmarks = saved_folders(bookmarks));
                        match action.as_str() {
                            "folder-scripts" => client.load_scripts(ui, host, Some(selected_path)),
                            "terminal-directory" | "bookmark-terminal" => {
                                client.connect(ui, host, false, Some(selected_path));
                            }
                            "bookmark-files" => client.browse(ui, Some(selected_path), None),
                            "save-directory" => {
                                patch(ui, |p| p.bookmarks_open = true);
                                ui.say("Folder saved for this SSH destination.".into());
                            }
                            _ => ui.say("Saved folder removed.".into()),
                        }
                    }
                    Err(_) => ui.failed(
                        "Folder action failed. Reopen Files to review the current saved host and folders."
                            .into(),
                    ),
                }
            },
            // No busy state.
            |_, _| {},
        );
    }
}

impl Manager {
    pub(super) fn restore(&mut self, host: rs_termix_core::Host) {
        self.host = Some(host);
    }
    /// The rows of the tab's list, for its panel.
    pub(super) fn items(&self) -> ModelRc<FileItem> {
        ModelRc::from(self.browse.rows.clone())
    }
    pub(super) fn adopt_selection(&mut self, other: &mut Self) -> bool {
        stage(&mut self.staged, std::mem::take(&mut other.staged))
    }
    pub(super) fn selection(&self) -> String {
        if self.staged.is_empty() {
            String::new()
        } else {
            selection_summary(&self.staged)
        }
    }
}

fn saved_folders(paths: Vec<String>) -> ModelRc<SavedFolder> {
    super::rows(
        paths
            .into_iter()
            .map(|path| SavedFolder {
                shown: visible(&path).into(),
                path: path.into(),
            })
            .collect(),
    )
}
/// A name that a user may give to an entry.
fn typed_name_ok(name: &str) -> bool {
    !matches!(name, "" | "." | "..") && !name.contains('/') && !name.chars().any(char::is_control)
}
fn taken(kind: EntryKind, name: &str) -> String {
    let what = match kind {
        EntryKind::File => "A file",
        EntryKind::Folder => "A folder",
        _ => "An item",
    };
    format!("{what} named {} already exists.", visible(name))
}
/// The connection was lost or could not be made again: what is shown is old.
fn lost(failure: &FileFailure) -> bool {
    matches!(
        failure,
        FileFailure::Ssh(SshError::Closed)
            | FileFailure::Unfinished(_)
            | FileFailure::Unreachable
            | FileFailure::Timeout
            | FileFailure::Refused
            | FileFailure::Dns
    )
}

/// The Files tab that a dragged file is over: under the pointer, else the only
/// one on the screen.
fn drop_target(ui: &MainWindow, point: Option<(f32, f32)>) -> Option<String> {
    let panels = ui.get_file_panels();
    let mut shown = panels.iter().filter(|r| ui.invoke_tab_shown(r.id.clone()));
    let target = match point {
        Some((x, y)) => shown.find(|r| ui.invoke_inside_pane(r.id.clone(), x, y)),
        None => shown.next().filter(|_| shown.next().is_none()),
    };
    target.map(|r| r.id.to_string())
}

/// Fill the question about names that are taken.
pub(super) fn show_conflict(
    p: &mut FilePanel,
    id: &str,
    title: String,
    fixed: usize,
    total: usize,
    items: Vec<ConflictItem>,
    cancel: &str,
) {
    let mut text = "Replace them, skip them, or keep both?".to_owned();
    if fixed > 0 {
        text = format!("{text} {fixed} cannot be replaced; Replace skips those.");
    }
    p.dialog = "conflict".into();
    p.dialog_title = title.into();
    p.dialog_text = text.into();
    p.conflict_id = id.into();
    p.conflict_listed = total <= items.len();
    p.conflict_separate = false;
    p.conflict_replace = fixed < total;
    p.conflict_cancel = cancel.into();
    p.conflict_items = super::rows(items);
}

/// Browsing: one folder of the tab's host, through [`crate::files::Manager`].
impl Client {
    /// The names are those of `FilesUi`. False: not one of the list's.
    fn browse_action(&self, ui: &MainWindow, action: &str, arg: &str) -> bool {
        let row = arg.parse::<usize>().ok();
        match action {
            "refresh" => {
                let shown = panel(ui);
                let path = match shown.state.as_str() {
                    "listed" | "offline" | "error" if !shown.remote_path.is_empty() => {
                        Some(shown.remote_path.to_string())
                    }
                    _ => None,
                };
                self.browse(ui, path, None);
            }
            "home" => {
                if let Some(host) = self.manager.borrow().host.as_ref() {
                    self.tools.borrow_mut().recent.remove(&host.id);
                }
                self.browse(ui, None, None);
            }
            "up" => {
                let path = panel(ui).remote_path.to_string();
                if path.starts_with('/') && path != "/" {
                    self.browse(ui, Some(parent(&path)), None);
                }
            }
            "go" if arg.starts_with('/') => self.browse(ui, Some(arg.into()), None),
            "go" => ui.failed("Enter an absolute path, starting with /.".into()),
            "open" => self.open_row(ui, row),
            "edit" => self.edit_row(ui, row),
            "download-notice" => {
                let row = panel(ui).notice_row;
                patch(ui, |p| p.notice = "".into());
                self.download(ui, usize::try_from(row).ok());
            }
            "editor-save" => self.editor_save(ui),
            "editor-close" => self.editor_close(ui),
            "editor-discard" => {
                self.manager.borrow_mut().editor = None;
                patch(ui, |p| {
                    close_editor(p);
                    close_dialog(p);
                });
                self.reread(ui);
            }
            "editor-reload" => self.editor_reload(ui),
            "editor-overwrite" => self.editor_overwrite(ui),
            "editor-copy-ask" => {
                let name = self
                    .manager
                    .borrow()
                    .editor
                    .as_ref()
                    .map(|e| copy_name(last_name(&e.path)));
                if let Some(name) = name {
                    patch(ui, |p| {
                        close_dialog(p);
                        p.dialog = "edit-copy".into();
                        p.new_name = name.into();
                    });
                }
            }
            "editor-copy" => self.editor_copy(ui),
            "delete" => self.ask_delete(ui, row),
            "review-confirm" => self.confirm_review(ui),
            "permissions" => self.ask_permissions(ui, row),
            "perm-bit" => self.permission_bit(ui, row),
            "perm-typed" => self.permission_typed(ui),
            "perm-apply" => self.apply_permissions(ui),
            "download" => self.download(ui, row),
            "cut" => self.cut(ui, row),
            "paste" => self.paste(ui, row),
            "move" => self.ask_move(ui, row),
            "pick-go" => self.pick_go(ui, arg.into()),
            "pick-into" => {
                let into = {
                    let state = self.manager.borrow();
                    state.picker.as_ref().and_then(|p| {
                        let name = p.names.get(row?)?;
                        Some(join(&p.at, name))
                    })
                };
                if let Some(into) = into {
                    self.pick_go(ui, into);
                }
            }
            "move-here" => self.move_here(ui),
            "conflict" => self.answer_conflict(ui, arg),
            "sort" => {
                let key = arg.parse().unwrap_or(0);
                patch(ui, |p| {
                    p.descending = p.sort == key && !p.descending;
                    p.sort = key;
                });
                self.rearrange(ui, false);
            }
            "filter" => self.rearrange(ui, true),
            "select" => self.select(ui, arg),
            "select-all" => {
                let rows = self.manager.borrow().browse.rows.clone();
                {
                    let mut data = rows.data.borrow_mut();
                    let data = &mut *data;
                    data.selected = data
                        .order
                        .iter()
                        .copied()
                        .filter(|i| data.entries[*i].usable)
                        .collect();
                }
                rows.touch();
                self.show_selection(ui);
            }
            "cancel" => {
                self.manager.borrow_mut().browse.generation += 1;
                patch(ui, |p| {
                    p.loading = false;
                    p.slow = 0;
                    if p.state == "loading" {
                        p.state = "idle".into();
                    }
                });
            }
            "copy-path" => {
                let path = {
                    let state = self.manager.borrow();
                    let entry = row.and_then(|row| state.browse.rows.entry(row));
                    match entry {
                        Some((_, entry)) => join(&state.browse.path, &entry.name),
                        None => state.browse.path.clone(),
                    }
                };
                if !path.is_empty() {
                    self.copy(ui, path);
                }
            }
            "rename" => self.start_rename(ui, row),
            "rename-commit" => self.commit_rename(ui, arg),
            "rename-cancel" => {
                self.manager.borrow_mut().browse.renaming = None;
                patch(ui, |p| {
                    p.rename_row = -1;
                    p.rename_error = "".into();
                    p.rename_busy = false;
                });
            }
            "replace" => {
                if self.manager.borrow().browse.renaming.is_some() {
                    patch(ui, |p| {
                        p.dialog = "replace".into();
                        p.dialog_error = "".into();
                        p.dialog_busy = false;
                    });
                }
            }
            "replace-confirm" => {
                let seen = self
                    .manager
                    .borrow()
                    .browse
                    .renaming
                    .as_ref()
                    .and_then(|r| r.seen);
                if seen.is_some() && !panel(ui).dialog_busy {
                    patch(ui, |p| p.dialog_busy = true);
                    self.send_rename(ui, seen);
                }
            }
            "new-folder" | "new-file" => {
                if panel(ui).state == "listed" {
                    patch(ui, |p| {
                        close_dialog(p);
                        p.dialog = action.into();
                    });
                }
            }
            "create" => self.create(ui),
            "dismiss" => {
                if !panel(ui).dialog_busy {
                    if panel(ui).dialog == "review" {
                        self.drop_review(ui);
                    }
                    self.manager.borrow_mut().picker = None;
                    patch(ui, close_dialog);
                }
            }
            "connection" => self.ask_connection(ui),
            "endpoint-save" => self.save_endpoint(ui, arg),
            "plain-confirm" => self.connection_op(
                ui,
                Op::Endpoint {
                    protocol: Protocol::Ftp,
                    port: None,
                    username: None,
                    password: None,
                    accept_plain: Some(true),
                },
            ),
            "certificate-trust" => {
                let sha256 = self.manager.borrow().browse.certificate.0.clone();
                self.connection_op(ui, Op::TrustCertificate { sha256 });
            }
            "certificate-forget-ask" => {
                let address = self.address();
                patch(ui, |p| {
                    close_dialog(p);
                    p.dialog = "forget".into();
                    p.dialog_text = format!(
                        "rs-termix then asks about the certificate that {address} presents now."
                    )
                    .into();
                });
            }
            "certificate-forget" => {
                let sha256 = self.manager.borrow().browse.certificate.1.clone();
                self.connection_op(ui, Op::ForgetCertificate { sha256 });
            }
            _ => return false,
        }
        true
    }

    fn address(&self) -> String {
        let state = self.manager.borrow();
        state
            .host
            .as_ref()
            .map_or_else(String::new, |h| visible(&h.address))
    }

    /// Open the tab of a saved host and list its folder, with no review first.
    fn open_files_tab(&self, ui: &MainWindow, arg: &str) {
        let id = if arg.is_empty() {
            ui.get_selected_host().to_string()
        } else {
            arg.to_owned()
        };
        if id.is_empty() {
            ui.set_sidebar("hosts".into());
            ui.invoke_navigate("destinations".into());
            ui.say("Choose a saved host. No connection has been made.".into());
            return;
        }
        let store = self.store.clone();
        self.tool_task(
            async move {
                let host = store.get_host(&id).await?;
                let bookmarks = if let Some(host) = host.as_ref() {
                    store.list_bookmarks(host).await?
                } else {
                    Vec::new()
                };
                Ok::<_, anyhow::Error>((host, bookmarks))
            },
            |client, ui, result| match result {
                Ok((Some(host), bookmarks)) => {
                    patch(ui, |p| p.bookmarks = saved_folders(bookmarks));
                    let mut state = client.manager.borrow_mut();
                    let changed = state.host.as_ref().is_none_or(|h| {
                        h.id != host.id
                            || h.address != host.address
                            || h.port != host.port
                            || h.username != host.username
                    });
                    if changed {
                        state.browse = Browse::default();
                        (state.cut, state.picker, state.asked) = (None, None, None);
                        patch(ui, |p| {
                            close_dialog(p);
                            p.protocol = "".into();
                            p.state = "idle".into();
                            p.remote_path = "".into();
                        });
                    }
                    let items = state.items();
                    patch(ui, |p| {
                        p.items = items;
                        p.file_target =
                            format!("{}@{}:{}", host.username, host.address, host.port).into();
                    });
                    ui.set_selected_host(host.id.as_str().into());
                    state.host = Some(host.clone());
                    let listed = !state.browse.path.is_empty() || panel(ui).loading;
                    drop(state);
                    client.workspace_open_tool(ui, "files", &host);
                    if !listed {
                        client.browse(ui, None, None);
                    }
                }
                _ => ui.say("Select a saved host before opening Files.".into()),
            },
            // No busy state.
            |_, _| {},
        );
    }

    /// List a folder. None: the one used last in this run, else the home folder.
    /// `then` is said when the list is there.
    fn browse(&self, ui: &MainWindow, path: Option<String>, then: Option<String>) {
        let Some(host) = self.manager.borrow().host.clone() else {
            ui.say("Open Files for a saved host first.".into());
            return;
        };
        let endpoint = Endpoint::from(&host);
        let recent = match path {
            None => self.tools.borrow().recent.get(&host.id).cloned(),
            Some(_) => None,
        };
        let wanted = path.or_else(|| recent.clone());
        let (generation, first) = {
            let mut state = self.manager.borrow_mut();
            let browse = &mut state.browse;
            if browse.hold.as_ref().is_none_or(|(e, _)| *e != endpoint) {
                browse.hold = Some((endpoint.clone(), self.files.hold(&endpoint)));
            }
            browse.generation += 1;
            browse.renaming = None;
            browse.more = false;
            (browse.generation, browse.path.is_empty())
        };
        let items = self.manager.borrow().items();
        patch(ui, |p| {
            close_dialog(p);
            p.items = items;
            p.loading = true;
            p.slow = 0;
            p.rename_row = -1;
            p.rename_error = "".into();
            p.rename_busy = false;
            p.notice = "".into();
            if p.state != "listed" && p.state != "offline" {
                p.state = "loading".into();
            }
        });
        let files = self.files.clone();
        let store = self.store.clone();
        let attempted = wanted.clone();
        self.tool_task(
            async move {
                // The first answer also tells the home folder.
                let op = match wanted {
                    Some(path) if !first => Op::List { path, cursor: None },
                    path => Op::Open { path },
                };
                let mut reply = files.call(&endpoint, op).await;
                if recent.is_some() && matches!(reply, Err(FileFailure::NotFound)) {
                    reply = files.call(&endpoint, Op::Open { path: None }).await;
                }
                let chosen = match reply {
                    Err(_) => store.file_endpoint(&endpoint).await.ok().flatten(),
                    Ok(_) => None,
                };
                (reply, chosen)
            },
            move |client, ui, (reply, chosen)| {
                {
                    let state = client.manager.borrow();
                    if state.browse.generation != generation {
                        return;
                    }
                    state.browse.rows.data.borrow_mut().busy = None;
                    state.browse.rows.touch();
                }
                patch(ui, |p| {
                    p.loading = false;
                    p.slow = 0;
                });
                match reply {
                    Ok(Reply::Listing(listing)) => {
                        client.show_listing(ui, listing);
                        if let Some(then) = then {
                            ui.say(then.into());
                        }
                    }
                    Ok(_) => {}
                    Err(failure) => client.browse_failed(ui, &failure, attempted, chosen),
                }
            },
            move |client, ui| {
                if client.manager.borrow().browse.generation != generation {
                    return;
                }
                patch(ui, |p| {
                    p.loading = false;
                    p.slow = 0;
                    if p.state == "loading" {
                        p.state = "error".into();
                        p.error = "Operation interrupted".into();
                    }
                });
            },
        );
    }

    fn show_listing(&self, ui: &MainWindow, listing: crate::files::Listing) {
        let before = panel(ui);
        let cursor = listing.cursor;
        let (rows, host) = {
            let mut state = self.manager.borrow_mut();
            let host = state.host.as_ref().map(|h| h.id.clone());
            let was_cut: HashSet<String> = state
                .cut
                .as_ref()
                .filter(|cut| cut.folder == listing.path)
                .map(|cut| {
                    cut.paths
                        .iter()
                        .filter_map(|p| p.rsplit('/').next().map(str::to_owned))
                        .collect()
                })
                .unwrap_or_default();
            let browse = &mut state.browse;
            let same = browse.path == listing.path;
            let rows = browse.rows.clone();
            // What stays chosen, and where the cursor goes.
            let (selected, cursor_name): (HashSet<String>, Option<String>) = {
                let data = rows.data.borrow();
                if same {
                    let name = |i: &usize| data.entries.get(*i).map(|e| e.name.clone());
                    let active = data.order.get(before.active.max(0) as usize).and_then(name);
                    (data.selected.iter().filter_map(name).collect(), active)
                } else {
                    // Going up: the folder that was left.
                    let left = (!browse.path.is_empty() && parent(&browse.path) == listing.path)
                        .then(|| {
                            browse
                                .path
                                .rsplit('/')
                                .next()
                                .unwrap_or_default()
                                .to_owned()
                        });
                    (HashSet::new(), left)
                }
            };
            {
                let mut data = rows.data.borrow_mut();
                data.selected = listing
                    .entries
                    .iter()
                    .enumerate()
                    .filter(|(_, e)| selected.contains(&e.name))
                    .map(|(i, _)| i)
                    .collect();
                data.entries = listing.entries;
                data.cut = was_cut;
                data.busy = None;
            }
            browse.path = listing.path.clone();
            browse.total = listing.total;
            browse.hidden = listing.hidden;
            browse.truncated = listing.truncated;
            browse.more = cursor.is_some();
            let filter = if same {
                before.filter.to_string()
            } else {
                String::new()
            };
            rows.arrange(&filter, before.sort, before.descending);
            let active = cursor_name
                .and_then(|name| rows.index_of(&name))
                .and_then(|i| rows.row_of(i))
                .unwrap_or(0);
            patch(ui, |p| {
                p.filter = filter.into();
                p.active = active as i32;
                p.reveal += 1;
            });
            (rows, host)
        };
        if let Some(host) = host {
            self.tools
                .borrow_mut()
                .recent
                .insert(host, listing.path.clone());
        }
        patch(ui, |p| {
            p.items = ModelRc::from(rows);
            p.state = "listed".into();
            p.error = "".into();
            p.fix = "".into();
            p.protocol = protocol_name(listing.protocol).into();
            p.remote_path = listing.path.as_str().into();
            p.crumbs = super::rows(crumbs(&listing.path));
        });
        self.show_selection(ui);
        if let Some(cursor) = cursor {
            self.load_more(ui, listing.path, cursor);
        }
    }

    /// The pages after the first one.
    fn load_more(&self, ui: &MainWindow, path: String, cursor: String) {
        let (endpoint, generation) = {
            let state = self.manager.borrow();
            let Some((endpoint, _)) = state.browse.hold.as_ref() else {
                return;
            };
            (endpoint.clone(), state.browse.generation)
        };
        let _ = ui;
        let files = self.files.clone();
        let asked = path.clone();
        self.tool_task(
            async move {
                files
                    .call(
                        &endpoint,
                        Op::List {
                            path: asked,
                            cursor: Some(cursor),
                        },
                    )
                    .await
            },
            move |client, ui, reply| {
                if client.manager.borrow().browse.generation != generation {
                    return;
                }
                let Ok(Reply::Listing(page)) = reply else {
                    client.manager.borrow_mut().browse.more = false;
                    client.show_selection(ui);
                    ui.failed(
                        "The rest of the folder could not be read. Refresh to read it.".into(),
                    );
                    return;
                };
                let shown = panel(ui);
                let rows = client.manager.borrow().browse.rows.clone();
                client.manager.borrow_mut().browse.more = page.cursor.is_some();
                let by_name = shown.sort == 0 && !shown.descending;
                // In the order of reading, rows are only added. Any other order
                // waits for the last page, so that rows do not jump.
                let added = {
                    let mut data = rows.data.borrow_mut();
                    let start = data.entries.len();
                    data.entries.extend(page.entries);
                    if by_name {
                        let wanted = shown.filter.to_lowercase();
                        let new: Vec<usize> = (start..data.entries.len())
                            .filter(|i| data.entries[*i].name.to_lowercase().contains(&wanted))
                            .collect();
                        let from = data.order.len();
                        data.order.extend(&new);
                        Some((from, new.len()))
                    } else {
                        None
                    }
                };
                match added {
                    Some((from, count)) => rows.notify.row_added(from, count),
                    None if page.cursor.is_none() => client.rearrange(ui, false),
                    None => {}
                }
                client.show_selection(ui);
                if let Some(cursor) = page.cursor {
                    client.load_more(ui, path, cursor);
                }
            },
            // No busy state.
            |_, _| {},
        );
    }

    fn browse_failed(
        &self,
        ui: &MainWindow,
        failure: &FileFailure,
        attempted: Option<String>,
        chosen: Option<FileEndpoint>,
    ) {
        let text = self.failure_text(ui, failure);
        let address = self.address();
        let protocol = protocol_index(chosen.as_ref().map(|c| c.protocol));
        let question = match failure {
            FileFailure::PlainUnconfirmed => Some((
                "plain",
                format!(
                    "Your password and files can be read by anyone on the network between you and {address}."
                ),
            )),
            FileFailure::PasswordRequired => Some(("password", String::new())),
            FileFailure::CertificateUntrusted(certificate) => {
                self.manager.borrow_mut().browse.certificate =
                    (certificate.sha256.clone(), String::new());
                Some((
                    "untrusted",
                    format!(
                        "{address} presented a certificate that cannot be verified. Nothing was sent. Trust it only if this fingerprint is the one of your server."
                    ),
                ))
            }
            FileFailure::CertificateChanged { offered, stored } => {
                self.manager.borrow_mut().browse.certificate = (offered.clone(), stored.clone());
                Some((
                    "changed",
                    format!(
                        "The connection is refused. Someone may be between you and {address}, or the server has a new certificate."
                    ),
                ))
            }
            _ => None,
        };
        ui.set_status(text.as_str().into());
        let listed = self.manager.borrow().browse.path.clone();
        if question.is_none() && lost(failure) && !listed.is_empty() {
            patch(ui, |p| {
                p.state = "offline".into();
                p.error = text.into();
                p.remote_path = listed.into();
            });
            return;
        }
        self.clear_listing(ui);
        let certificate = self.manager.borrow().browse.certificate.clone();
        let path = attempted.unwrap_or_default();
        let fix = match failure {
            FileFailure::NotFound | FileFailure::PermissionDenied => "home",
            FileFailure::LoginRejected
            | FileFailure::EncryptionRequired
            | FileFailure::EncryptionUnavailable => "connection",
            FileFailure::Ssh(error) if super::prompts::declined(error) => "sign-in",
            _ => "",
        };
        patch(ui, |p| {
            p.crumbs = super::rows(crumbs(&path));
            p.remote_path = path.into();
            if let Some(chosen) = chosen.as_ref() {
                p.protocol = match chosen.protocol {
                    FileProtocol::Ftps => "FTPS".into(),
                    FileProtocol::Ftp => "FTP".into(),
                };
            }
            let Some((dialog, body)) = question else {
                p.state = "error".into();
                p.error = text.into();
                p.fix = fix.into();
                return;
            };
            p.state = "idle".into();
            p.dialog = dialog.into();
            p.dialog_text = body.into();
            p.sha256 = certificate.0.into();
            p.stored_sha256 = certificate.1.into();
            p.form_protocol = protocol;
            p.port_typed = false;
            p.user_typed = false;
        });
    }

    /// Nothing of the old list is left.
    fn clear_listing(&self, ui: &MainWindow) {
        let rows = {
            let mut state = self.manager.borrow_mut();
            let browse = &mut state.browse;
            browse.path.clear();
            browse.total = 0;
            browse.hidden = 0;
            browse.truncated = false;
            browse.more = false;
            browse.renaming = None;
            browse.rows.clone()
        };
        {
            let mut data = rows.data.borrow_mut();
            *data = Data::default();
        }
        rows.notify.reset();
        patch(ui, |p| {
            p.summary = "".into();
            p.selected_count = 0;
            p.selection = "".into();
        });
    }

    /// The words for a failure. A changed host key also raises its warning.
    pub(super) fn failure_text(&self, ui: &MainWindow, failure: &FileFailure) -> String {
        if let FileFailure::Ssh(error) | FileFailure::Unfinished(Some(error)) = failure {
            self.ssh_failed(ui, error);
        }
        failure.to_string()
    }

    /// Sort or filter again, and stay on the entry under the cursor.
    fn rearrange(&self, ui: &MainWindow, filtered: bool) {
        let rows = self.manager.borrow().browse.rows.clone();
        let shown = panel(ui);
        let active = rows.entry(shown.active.max(0) as usize).map(|(i, _)| i);
        // The row numbers of a rename would be another's.
        self.manager.borrow_mut().browse.renaming = None;
        rows.arrange(&shown.filter, shown.sort, shown.descending);
        let row = active.and_then(|i| rows.row_of(i)).unwrap_or(0);
        patch(ui, |p| {
            p.notice = "".into();
            p.rename_row = -1;
            p.rename_error = "".into();
            p.active = row as i32;
            if !filtered {
                p.reveal += 1;
            }
        });
        self.show_selection(ui);
    }

    /// `arg`: a row, `toggle:row`, `range:from:to` or `none`.
    fn select(&self, ui: &MainWindow, arg: &str) {
        let rows = self.manager.borrow().browse.rows.clone();
        {
            let mut data = rows.data.borrow_mut();
            let data = &mut *data;
            let usable = |row: usize| {
                let index = *data.order.get(row)?;
                data.entries[index].usable.then_some(index)
            };
            let mut parts = arg.split(':');
            match (parts.next(), parts.next(), parts.next()) {
                (Some("none"), ..) => data.selected.clear(),
                (Some("toggle"), Some(row), _) => {
                    if let Some(index) = row.parse().ok().and_then(usable)
                        && !data.selected.remove(&index)
                    {
                        data.selected.insert(index);
                    }
                }
                (Some("range"), Some(from), Some(to)) => {
                    if let (Ok(from), Ok(to)) = (from.parse::<usize>(), to.parse::<usize>()) {
                        data.selected = (from.min(to)..=from.max(to)).filter_map(usable).collect();
                    }
                }
                (Some(row), ..) => {
                    let index = row.parse().ok().and_then(usable);
                    data.selected = index.into_iter().collect();
                }
                _ => {}
            }
        }
        rows.touch();
        self.show_selection(ui);
    }

    /// The selection bar and the line under the list.
    fn show_selection(&self, ui: &MainWindow) {
        let state = self.manager.borrow();
        let browse = &state.browse;
        let data = browse.rows.data.borrow();
        let count = data.selected.len();
        // Folders have no size that could be added.
        let files = data
            .selected
            .iter()
            .filter_map(|i| data.entries.get(*i))
            .filter(|e| e.kind == EntryKind::File);
        let bytes = files.map(|e| e.size).reduce(u64::saturating_add);
        let filter = panel(ui).filter;
        let mut summary = if filter.is_empty() {
            format!(
                "{} {}",
                browse.total,
                if browse.total == 1 { "item" } else { "items" }
            )
        } else {
            format!("{} of {} items", data.order.len(), browse.total)
        };
        if browse.truncated {
            summary = "Showing the first 100,000 entries".into();
        }
        if browse.hidden > 0 {
            let names = if browse.hidden == 1 { "name" } else { "names" };
            summary = format!("{summary} · {} {names} cannot be used", browse.hidden);
        }
        if browse.more {
            summary.push_str(" · Reading more…");
        }
        drop(data);
        drop(state);
        patch(ui, |p| {
            p.selected_count = count as i32;
            p.selection = match bytes {
                Some(bytes) => format!("{count} selected · {}", size_text(bytes)),
                None => format!("{count} selected"),
            }
            .into();
            p.summary = summary.as_str().into();
        });
        ui.set_status(summary.into());
    }

    fn open_row(&self, ui: &MainWindow, row: Option<usize>) {
        if panel(ui).state != "listed" {
            return;
        }
        let Some(row) = row else { return };
        let (rows, path) = {
            let state = self.manager.borrow();
            (state.browse.rows.clone(), state.browse.path.clone())
        };
        let Some((index, entry)) = rows.entry(row).filter(|(_, e)| e.usable) else {
            return;
        };
        if is_folder(&entry) {
            self.browse(ui, Some(join(&path, &entry.name)), None);
            rows.data.borrow_mut().busy = Some(index);
            rows.notify.row_changed(row);
        } else {
            self.edit_row(ui, Some(row));
        }
    }

    /// Open a file of the list in the editor.
    fn edit_row(&self, ui: &MainWindow, row: Option<usize>) {
        if panel(ui).state != "listed" {
            return;
        }
        let Some(row) = row else { return };
        let (rows, folder, endpoint) = {
            let state = self.manager.borrow();
            let endpoint = state.browse.hold.as_ref().map(|(e, _)| e.clone());
            (
                state.browse.rows.clone(),
                state.browse.path.clone(),
                endpoint,
            )
        };
        let (Some((index, entry)), Some(endpoint)) = (
            rows.entry(row).filter(|(_, e)| e.usable && !is_folder(e)),
            endpoint,
        ) else {
            return;
        };
        let seq = {
            let mut state = self.manager.borrow_mut();
            state.editor_seq += 1;
            state.editor_seq
        };
        rows.data.borrow_mut().busy = Some(index);
        rows.touch();
        patch(ui, |p| p.notice = "".into());
        let files = self.files.clone();
        let op = Op::ReadText {
            path: join(&folder, &entry.name),
            limit: DESKTOP_LIMIT,
        };
        let to = endpoint.clone();
        self.tool_task(
            async move { files.call(&to, op).await },
            move |client, ui, reply| {
                {
                    let state = client.manager.borrow();
                    state.browse.rows.data.borrow_mut().busy = None;
                    state.browse.rows.touch();
                    // Given up: another file, or another folder, was asked for.
                    if state.editor_seq != seq || state.browse.path != folder {
                        return;
                    }
                }
                match reply {
                    Ok(Reply::Text(file)) => {
                        let name = visible(last_name(&file.path));
                        let shown = visible(&file.path);
                        client.manager.borrow_mut().editor = Some(Editor {
                            endpoint,
                            path: file.path.clone(),
                            revision: file.document.revision.clone(),
                            encoding: file.document.encoding,
                        });
                        let newline = newline_index(file.document.newline);
                        patch(ui, |p| {
                            close_dialog(p);
                            close_editor(p);
                            p.editor_open = true;
                            p.editor_name = name.into();
                            p.editor_path = shown.into();
                            p.editor_encoding = match file.document.encoding {
                                Encoding::Utf8 => "UTF-8".into(),
                                Encoding::Utf8Bom => "UTF-8 with BOM".into(),
                            };
                            p.editor_text = file.document.text.as_str().into();
                            p.editor_saved = file.document.text.as_str().into();
                            p.editor_newline = newline;
                            p.editor_saved_newline = newline;
                            p.editor_mixed = newline == 2;
                            p.editor_readonly = file.writable == Some(false);
                        });
                    }
                    Ok(_) => {}
                    Err(failure) => {
                        let download = matches!(
                            failure,
                            FileFailure::NotText | FileFailure::TooLarge | FileFailure::TooLong(_)
                        );
                        let text = client.failure_text(ui, &failure);
                        let text = format!("Could not open {}. {text}", visible(&entry.name));
                        if download {
                            patch(ui, |p| {
                                p.notice = text.as_str().into();
                                p.notice_row = row as i32;
                            });
                            ui.set_status(text.into());
                        } else {
                            ui.failed(text.into());
                        }
                    }
                }
            },
            |client, _| {
                let state = client.manager.borrow();
                state.browse.rows.data.borrow_mut().busy = None;
                state.browse.rows.touch();
            },
        );
    }

    /// The draft as it would be sent, unless the profile is no longer the one the
    /// file was opened with.
    fn draft(&self, ui: &MainWindow, path: Option<String>) -> Option<(Endpoint, Draft)> {
        let shown = panel(ui);
        if !shown.editor_open || shown.editor_busy {
            return None;
        }
        let newline = match shown.editor_newline {
            0 => Newline::Lf,
            1 => Newline::Crlf,
            _ => {
                patch(ui, |p| {
                    p.editor_error = "Choose LF or CRLF line ends first.".into()
                });
                return None;
            }
        };
        let state = self.manager.borrow();
        let editor = state.editor.as_ref()?;
        let known = self
            .hosts
            .borrow()
            .iter()
            .any(|h| h.id == editor.endpoint.id && Endpoint::from(h) == editor.endpoint);
        if !known {
            patch(ui, |p| {
                p.editor_error =
                    "This profile changed or was removed. Copy your text before closing.".into()
            });
            return None;
        }
        let draft = Draft {
            revision: match path {
                Some(_) => String::new(),
                None => editor.revision.clone(),
            },
            path: path.unwrap_or_else(|| editor.path.clone()),
            text: shown.editor_text.to_string(),
            newline,
            encoding: editor.encoding,
        };
        Some((editor.endpoint.clone(), draft))
    }

    fn editor_save(&self, ui: &MainWindow) {
        let shown = panel(ui);
        if !shown.dialog.is_empty() || shown.editor_readonly || !unsaved(&shown) {
            return;
        }
        if let Some((endpoint, draft)) = self.draft(ui, None) {
            self.send_draft(ui, endpoint, draft, false);
        }
    }

    fn send_draft(&self, ui: &MainWindow, endpoint: Endpoint, draft: Draft, copy: bool) {
        let seq = self.manager.borrow().editor_seq;
        let (path, text) = (draft.path.clone(), draft.text.clone());
        let newline = newline_index(draft.newline);
        patch(ui, |p| {
            p.editor_busy = true;
            p.editor_error = "".into();
            p.dialog_busy = copy;
            p.dialog_error = "".into();
        });
        let files = self.files.clone();
        let op = Op::SaveText {
            draft,
            limit: DESKTOP_LIMIT,
        };
        self.tool_task(
            async move { files.call(&endpoint, op).await },
            move |client, ui, reply| {
                if client.manager.borrow().editor_seq != seq {
                    return;
                }
                patch(ui, |p| {
                    p.editor_busy = false;
                    p.dialog_busy = false;
                });
                match reply {
                    Ok(Reply::Saved(saved)) => {
                        if let Some(editor) = client.manager.borrow_mut().editor.as_mut() {
                            editor.path = path.clone();
                            editor.revision = saved.revision;
                        }
                        patch(ui, |p| {
                            if copy {
                                close_dialog(p);
                                p.editor_readonly = false;
                            }
                            p.editor_name = visible(last_name(&path)).into();
                            p.editor_path = visible(&path).into();
                            p.editor_saved = text.as_str().into();
                            p.editor_saved_newline = newline;
                        });
                        ui.say(format!("Saved {}.", visible(last_name(&path))).into());
                    }
                    Ok(_) => {}
                    Err(FileFailure::Exists) if copy => {
                        let text =
                            format!("A file named {} already exists.", visible(last_name(&path)));
                        patch(ui, |p| p.dialog_error = text.into());
                    }
                    Err(FileFailure::FileChanged) if !copy => patch(ui, |p| {
                        close_dialog(p);
                        p.dialog = "edit-conflict".into();
                    }),
                    Err(failure) => {
                        let text = client.failure_text(ui, &failure);
                        patch(ui, |p| {
                            if copy {
                                p.dialog_error = text.into();
                            } else {
                                p.editor_error = text.into();
                            }
                        });
                    }
                }
            },
            |_, ui| {
                patch(ui, |p| {
                    p.editor_busy = false;
                    p.dialog_busy = false;
                })
            },
        );
    }

    fn editor_copy(&self, ui: &MainWindow) {
        let shown = panel(ui);
        if shown.dialog != "edit-copy" || shown.dialog_busy {
            return;
        }
        let name = shown.new_name.to_string();
        if !typed_name_ok(&name) {
            patch(ui, |p| {
                p.dialog_error = "Enter a name without a slash.".into()
            });
            return;
        }
        let folder = match self.manager.borrow().editor.as_ref() {
            Some(editor) => parent(&editor.path),
            None => return,
        };
        match self.draft(ui, Some(join(&folder, &name))) {
            Some((endpoint, draft)) => self.send_draft(ui, endpoint, draft, true),
            None => {
                let why = panel(ui).editor_error;
                patch(ui, |p| p.dialog_error = why);
            }
        }
    }

    /// Read the file of the editor again, for a reload or to write over it.
    fn editor_read(
        &self,
        ui: &MainWindow,
        then: impl FnOnce(&Client, &MainWindow, Result<Reply, FileFailure>) + 'static,
    ) {
        let (seq, endpoint, path) = {
            let state = self.manager.borrow();
            let Some(editor) = state.editor.as_ref() else {
                return;
            };
            (
                state.editor_seq,
                editor.endpoint.clone(),
                editor.path.clone(),
            )
        };
        if panel(ui).editor_busy {
            return;
        }
        patch(ui, |p| {
            close_dialog(p);
            p.editor_busy = true;
            p.editor_error = "".into();
        });
        let files = self.files.clone();
        let op = Op::ReadText {
            path,
            limit: DESKTOP_LIMIT,
        };
        self.tool_task(
            async move { files.call(&endpoint, op).await },
            move |client, ui, reply| {
                if client.manager.borrow().editor_seq != seq {
                    return;
                }
                patch(ui, |p| p.editor_busy = false);
                then(client, ui, reply);
            },
            |_, ui| patch(ui, |p| p.editor_busy = false),
        );
    }
    fn editor_reload(&self, ui: &MainWindow) {
        self.editor_read(ui, |client, ui, reply| match reply {
            Ok(Reply::Text(file)) => {
                if let Some(editor) = client.manager.borrow_mut().editor.as_mut() {
                    editor.revision = file.document.revision.clone();
                    editor.encoding = file.document.encoding;
                }
                let newline = newline_index(file.document.newline);
                patch(ui, |p| {
                    p.editor_text = file.document.text.as_str().into();
                    p.editor_saved = file.document.text.as_str().into();
                    p.editor_newline = newline;
                    p.editor_saved_newline = newline;
                    p.editor_mixed = newline == 2;
                });
            }
            Ok(_) => {}
            Err(failure) => {
                let text = client.failure_text(ui, &failure);
                patch(ui, |p| p.editor_error = text.into());
            }
        });
    }
    /// Over the version that is there now.
    fn editor_overwrite(&self, ui: &MainWindow) {
        if panel(ui).dialog != "edit-conflict" {
            return;
        }
        self.editor_read(ui, |client, ui, reply| {
            let revision = match reply {
                Ok(Reply::Text(file)) => file.document.revision,
                // Removed meanwhile: the save makes it anew.
                Err(FileFailure::NotFound) => String::new(),
                Ok(_) => return,
                Err(failure) => {
                    let text = client.failure_text(ui, &failure);
                    patch(ui, |p| p.editor_error = text.into());
                    return;
                }
            };
            if let Some((endpoint, mut draft)) = client.draft(ui, None) {
                draft.revision = revision;
                client.send_draft(ui, endpoint, draft, false);
            }
        });
    }
    fn editor_close(&self, ui: &MainWindow) {
        let shown = panel(ui);
        if !shown.editor_open || shown.editor_busy || !shown.dialog.is_empty() {
            return;
        }
        if unsaved(&shown) {
            patch(ui, |p| {
                p.editor_discard = "".into();
                p.dialog = "edit-discard".into();
            });
        } else {
            self.browse_action(ui, "editor-discard", "");
        }
    }

    fn ask_delete(&self, ui: &MainWindow, row: Option<usize>) {
        let targets = self.targets(ui, row);
        let Some((endpoint, folder)) = self.listed_folder(ui) else {
            return;
        };
        if targets.is_empty() {
            return;
        }
        let paths = targets.iter().map(|e| join(&folder, &e.name)).collect();
        let items = targets.iter().map(|e| (visible(&e.name), e.kind)).collect();
        self.ask_review(ui, endpoint, TransferSpec::Delete { paths }, items);
    }

    fn ask_permissions(&self, ui: &MainWindow, row: Option<usize>) {
        let targets = self.targets(ui, row);
        if targets.is_empty() {
            return;
        }
        let changed: Vec<&Entry> = targets
            .iter()
            .filter(|e| e.kind != EntryKind::Link)
            .collect();
        if changed.is_empty() {
            ui.say("Permissions of links are not changed.".into());
            return;
        }
        let modes: Vec<Option<u32>> = changed.iter().map(|e| e.mode).collect();
        let bits = common_bits(&modes);
        let title = match changed.as_slice() {
            [one] => format!("Permissions for {}", visible(&one.name)),
            many => format!("Permissions for {} items", many.len()),
        };
        let folders = changed.iter().any(|e| e.kind == EntryKind::Folder);
        let links = changed.len() < targets.len();
        let folder = self.manager.borrow().browse.path.clone();
        self.tools.borrow_mut().set_modes(
            changed
                .iter()
                .map(|e| (join(&folder, &e.name), visible(&e.name), e.kind, e.mode))
                .collect(),
        );
        patch(ui, |p| {
            close_dialog(p);
            p.dialog = "permissions".into();
            p.dialog_title = title.into();
            p.perm_octal = octal_text(&bits).into();
            p.perm_bits = super::rows(bits);
            p.perm_inside = false;
            p.perm_files = "644".into();
            p.perm_folders = "755".into();
            p.perm_has_folders = folders;
            p.perm_links = links;
        });
        self.permission_reason(ui);
    }
    /// Why the permissions cannot be applied yet, if so.
    fn permission_reason(&self, ui: &MainWindow) {
        let shown = panel(ui);
        let bits: Vec<i32> = shown.perm_bits.iter().collect();
        let unknown = self
            .tools
            .borrow()
            .modes(&shown.id)
            .iter()
            .any(|m| m.3.is_none());
        let reason = if shown.perm_inside {
            let wrong = parse_octal(&shown.perm_files).is_none()
                || parse_octal(&shown.perm_folders).is_none();
            if wrong { OCTAL_HINT } else { "" }
        } else if !shown.perm_octal.is_empty() && parse_octal(&shown.perm_octal).is_none() {
            OCTAL_HINT
        } else if unknown && bits.contains(&2) {
            "Set every box first."
        } else {
            ""
        };
        patch(ui, |p| p.perm_reason = reason.into());
    }
    fn permission_bit(&self, ui: &MainWindow, at: Option<usize>) {
        let bits = panel(ui).perm_bits;
        let Some((at, bit)) = at.and_then(|at| Some((at, bits.row_data(at)?))) else {
            return;
        };
        // A mixed box becomes a set one.
        bits.set_row_data(at, i32::from(bit != 1));
        let all: Vec<i32> = bits.iter().collect();
        patch(ui, |p| p.perm_octal = octal_text(&all).into());
        self.permission_reason(ui);
    }
    fn permission_typed(&self, ui: &MainWindow) {
        let shown = panel(ui);
        if let Some(mode) = parse_octal(&shown.perm_octal) {
            for (at, bit) in common_bits(&[Some(mode)]).into_iter().enumerate() {
                shown.perm_bits.set_row_data(at, bit);
            }
        }
        self.permission_reason(ui);
    }
    fn apply_permissions(&self, ui: &MainWindow) {
        self.permission_reason(ui);
        let shown = panel(ui);
        if shown.dialog != "permissions" || shown.dialog_busy || !shown.perm_reason.is_empty() {
            return;
        }
        let Some((endpoint, _)) = self.listed_folder(ui) else {
            return;
        };
        let changed = self.tools.borrow().modes(&shown.id);
        if shown.perm_inside {
            let (Some(files), Some(folders)) = (
                parse_octal(&shown.perm_files),
                parse_octal(&shown.perm_folders),
            ) else {
                return;
            };
            let paths = changed.iter().map(|c| c.0.clone()).collect();
            let items = changed.iter().map(|c| (c.1.clone(), c.2)).collect();
            let spec = TransferSpec::Permissions {
                paths,
                files,
                folders,
            };
            patch(ui, close_dialog);
            self.ask_review(ui, endpoint, spec, items);
            return;
        }
        let bits: Vec<i32> = shown.perm_bits.iter().collect();
        let mut groups: std::collections::BTreeMap<u32, Vec<String>> = Default::default();
        for (path, _, _, mode) in changed {
            let mode = apply_bits(&bits, mode.unwrap_or(0));
            groups.entry(mode).or_default().push(path);
        }
        patch(ui, |p| {
            p.dialog_busy = true;
            p.dialog_error = "".into();
        });
        let files = self.files.clone();
        self.tool_task(
            async move {
                let mut failed = Vec::new();
                for (mode, paths) in groups {
                    let op = Op::Chmod { paths, mode };
                    if let Reply::Changed(changed) = files.call(&endpoint, op).await? {
                        failed.extend(changed.failed);
                    }
                }
                Ok::<_, FileFailure>(failed)
            },
            |client, ui, result| match result {
                Ok(failed) => {
                    patch(ui, close_dialog);
                    match failed.first() {
                        Some(first) => {
                            let more = match failed.len() - 1 {
                                0 => String::new(),
                                more => format!(" and {more} more"),
                            };
                            ui.failed(
                                format!(
                                    "Could not change {}{more}. {}",
                                    visible(last_name(&first.path)),
                                    visible(&first.error)
                                )
                                .into(),
                            );
                        }
                        None => ui.say("Permissions changed.".into()),
                    }
                    client.reread(ui);
                }
                Err(failure) => {
                    let text = client.failure_text(ui, &failure);
                    patch(ui, |p| {
                        p.dialog_busy = false;
                        p.dialog_error = text.into();
                    });
                }
            },
            |_, ui| patch(ui, |p| p.dialog_busy = false),
        );
    }

    fn start_rename(&self, ui: &MainWindow, row: Option<usize>) {
        if panel(ui).state != "listed" {
            return;
        }
        let Some(row) = row else { return };
        let rows = self.manager.borrow().browse.rows.clone();
        let Some((index, entry)) = rows.entry(row).filter(|(_, e)| e.usable) else {
            return;
        };
        let shown = visible(&entry.name);
        let stem = match shown.rfind('.') {
            Some(dot) if dot > 0 && !is_folder(&entry) => dot,
            _ => shown.len(),
        };
        self.manager.borrow_mut().browse.renaming = Some(Renaming {
            entry: index,
            shown: shown.clone(),
            to: String::new(),
            seen: None,
        });
        patch(ui, |p| {
            p.rename_row = row as i32;
            p.rename_text = shown.into();
            p.rename_stem = stem as i32;
            p.rename_error = "".into();
            p.rename_taken = false;
            p.rename_busy = false;
        });
    }

    fn commit_rename(&self, ui: &MainWindow, name: &str) {
        if panel(ui).rename_busy {
            return;
        }
        {
            let mut state = self.manager.borrow_mut();
            let path = state.browse.path.clone();
            let Some(renaming) = state.browse.renaming.as_mut() else {
                return;
            };
            if name == renaming.shown {
                drop(state);
                self.browse_action(ui, "rename-cancel", "");
                return;
            }
            if !typed_name_ok(name) {
                patch(ui, |p| {
                    p.rename_error = "Enter a name without a slash.".into();
                    p.rename_taken = false;
                });
                return;
            }
            renaming.to = join(&path, name);
        }
        patch(ui, |p| {
            p.rename_text = name.into();
            p.rename_busy = true;
            p.rename_error = "".into();
            p.rename_taken = false;
        });
        self.send_rename(ui, None);
    }

    fn send_rename(&self, ui: &MainWindow, replace: Option<Seen>) {
        let (endpoint, generation, from, to, index, rows) = {
            let state = self.manager.borrow();
            let browse = &state.browse;
            let (Some(renaming), Some((endpoint, _))) = (&browse.renaming, &browse.hold) else {
                return;
            };
            let data = browse.rows.data.borrow();
            let Some(entry) = data.entries.get(renaming.entry) else {
                return;
            };
            (
                endpoint.clone(),
                browse.generation,
                join(&browse.path, &entry.name),
                renaming.to.clone(),
                renaming.entry,
                browse.rows.clone(),
            )
        };
        rows.data.borrow_mut().busy = Some(index);
        rows.touch();
        let _ = ui;
        let files = self.files.clone();
        let destination = to.clone();
        self.tool_task(
            async move {
                files
                    .call(
                        &endpoint,
                        Op::Rename {
                            from,
                            to: destination,
                            replace,
                        },
                    )
                    .await
            },
            move |client, ui, reply| {
                if client.manager.borrow().browse.generation != generation {
                    return;
                }
                rows.data.borrow_mut().busy = None;
                rows.touch();
                patch(ui, |p| {
                    p.rename_busy = false;
                    p.dialog_busy = false;
                });
                match reply {
                    Ok(Reply::Item(item)) => {
                        client.renamed(ui, index, item.entry, replace.is_some());
                    }
                    Ok(Reply::Taken(there)) => {
                        let entry = there.entry;
                        let file = entry.kind == EntryKind::File;
                        let name = to.rsplit('/').next().unwrap_or_default();
                        let changed = entry
                            .modified
                            .map(|t| format!(", changed {} UTC", date_text(t)))
                            .unwrap_or_default();
                        let body = format!(
                            "The existing file ({}{changed}) is permanently overwritten.",
                            size_text(entry.size)
                        );
                        if let Some(renaming) = client.manager.borrow_mut().browse.renaming.as_mut()
                        {
                            renaming.seen = file.then_some(Seen {
                                size: entry.size,
                                modified: entry.modified,
                            });
                        }
                        patch(ui, |p| {
                            close_dialog(p);
                            p.rename_error = taken(entry.kind, name).into();
                            p.rename_taken = file;
                            p.dialog_title = format!("Replace {}?", visible(name)).into();
                            p.dialog_text = body.into();
                        });
                    }
                    Ok(_) => {}
                    Err(failure) => {
                        let text = client.failure_text(ui, &failure);
                        patch(ui, |p| {
                            if p.dialog == "replace" {
                                p.dialog_error = text.into();
                            } else {
                                p.rename_error = text.into();
                            }
                        });
                    }
                }
            },
            |client, ui| {
                let rows = client.manager.borrow().browse.rows.clone();
                rows.data.borrow_mut().busy = None;
                rows.touch();
                patch(ui, |p| {
                    p.rename_busy = false;
                    p.dialog_busy = false;
                });
            },
        );
    }

    /// Put the new name into the list, and take out what it replaced.
    fn renamed(&self, ui: &MainWindow, index: usize, entry: Entry, replaced: bool) {
        let rows = self.manager.borrow().browse.rows.clone();
        let mut index = index;
        {
            let mut data = rows.data.borrow_mut();
            let data = &mut *data;
            if index >= data.entries.len() {
                return;
            }
            let other = replaced
                .then(|| data.entries.iter().position(|e| e.name == entry.name))
                .flatten()
                .filter(|other| *other != index);
            data.entries[index] = entry;
            if let Some(other) = other {
                data.entries.remove(other);
                data.selected.remove(&other);
                data.selected = data
                    .selected
                    .iter()
                    .map(|i| if *i > other { i - 1 } else { *i })
                    .collect();
                if index > other {
                    index -= 1;
                }
                let mut state = self.manager.borrow_mut();
                state.browse.total = state.browse.total.saturating_sub(1);
            }
        }
        patch(ui, close_dialog);
        self.manager.borrow_mut().browse.renaming = None;
        patch(ui, |p| {
            p.rename_row = -1;
            p.rename_error = "".into();
        });
        self.show_entry(ui, index);
    }

    /// Sort again and put the cursor on the entry.
    fn show_entry(&self, ui: &MainWindow, index: usize) {
        let rows = self.manager.borrow().browse.rows.clone();
        let shown = panel(ui);
        rows.arrange(&shown.filter, shown.sort, shown.descending);
        // The filter would hide it.
        if rows.row_of(index).is_none() {
            patch(ui, |p| p.filter = "".into());
            rows.arrange("", shown.sort, shown.descending);
        }
        let row = rows.row_of(index).unwrap_or(0);
        patch(ui, |p| {
            p.active = row as i32;
            p.reveal += 1;
        });
        self.show_selection(ui);
    }

    fn create(&self, ui: &MainWindow) {
        let shown = panel(ui);
        let folder = shown.dialog == "new-folder";
        if shown.dialog_busy || !(folder || shown.dialog == "new-file") {
            return;
        }
        let name = shown.new_name.to_string();
        if !typed_name_ok(&name) {
            patch(ui, |p| {
                p.dialog_error = "Enter a name without a slash.".into()
            });
            return;
        }
        let (endpoint, generation, path) = {
            let state = self.manager.borrow();
            let Some((endpoint, _)) = state.browse.hold.as_ref() else {
                return;
            };
            (
                endpoint.clone(),
                state.browse.generation,
                join(&state.browse.path, &name),
            )
        };
        patch(ui, |p| {
            p.dialog_busy = true;
            p.dialog_error = "".into();
        });
        let files = self.files.clone();
        self.tool_task(
            async move {
                let op = if folder {
                    Op::Mkdir { path }
                } else {
                    Op::Create { path }
                };
                files.call(&endpoint, op).await
            },
            move |client, ui, reply| {
                if client.manager.borrow().browse.generation != generation {
                    return;
                }
                match reply {
                    Ok(Reply::Item(item)) => {
                        let rows = client.manager.borrow().browse.rows.clone();
                        let index = {
                            let mut data = rows.data.borrow_mut();
                            data.entries.push(item.entry);
                            let index = data.entries.len() - 1;
                            data.selected = HashSet::from([index]);
                            index
                        };
                        client.manager.borrow_mut().browse.total += 1;
                        patch(ui, close_dialog);
                        client.show_entry(ui, index);
                    }
                    Ok(_) => patch(ui, |p| p.dialog_busy = false),
                    Err(failure) => {
                        let text = match failure {
                            FileFailure::Exists => taken(
                                if folder {
                                    EntryKind::Folder
                                } else {
                                    EntryKind::File
                                },
                                &name,
                            ),
                            ref other => client.failure_text(ui, other),
                        };
                        patch(ui, |p| {
                            p.dialog_busy = false;
                            p.dialog_error = text.into();
                        });
                    }
                }
            },
            |_, ui| patch(ui, |p| p.dialog_busy = false),
        );
    }

    /// The Connection question, filled with what is stored for this host.
    fn ask_connection(&self, ui: &MainWindow) {
        let Some(host) = self.manager.borrow().host.clone() else {
            return;
        };
        let _ = ui;
        let store = self.store.clone();
        let endpoint = Endpoint::from(&host);
        self.tool_task(
            async move { store.file_endpoint(&endpoint).await },
            |_, ui, stored| {
                let Ok(stored) = stored else {
                    ui.failed("Could not read the connection of this host.".into());
                    return;
                };
                patch(ui, |p| {
                    close_dialog(p);
                    p.dialog = "connection".into();
                    p.form_protocol = protocol_index(stored.as_ref().map(|s| s.protocol));
                    p.form_port = stored
                        .as_ref()
                        .map(|s| s.port.to_string())
                        .unwrap_or_default()
                        .into();
                    p.form_username = stored.map(|s| s.username).unwrap_or_default().into();
                    p.port_typed = false;
                    p.user_typed = false;
                });
            },
            // No busy state.
            |_, _| {},
        );
    }

    fn save_endpoint(&self, ui: &MainWindow, password: &str) {
        let shown = panel(ui);
        let protocol = match shown.form_protocol {
            1 => Protocol::Ftps,
            2 => Protocol::Ftp,
            _ => Protocol::Sftp,
        };
        let ftp = protocol != Protocol::Sftp;
        // Left alone, the runtime keeps what is stored.
        let port = match shown.form_port.trim() {
            _ if !ftp || !shown.port_typed => None,
            "" => Some(21),
            text => match text.parse::<u16>() {
                Ok(port) if port > 0 => Some(port),
                _ => {
                    patch(ui, |p| {
                        p.dialog_error = "Enter a port from 1 to 65535.".into()
                    });
                    return;
                }
            },
        };
        let op = Op::Endpoint {
            protocol,
            port,
            username: (ftp && shown.user_typed).then(|| shown.form_username.to_string()),
            password: (ftp && !password.is_empty())
                .then(|| zeroize::Zeroizing::new(password.to_owned())),
            accept_plain: None,
        };
        self.connection_op(ui, op);
    }

    /// Change how the host is reached, and connect again.
    fn connection_op(&self, ui: &MainWindow, op: Op) {
        if panel(ui).dialog_busy {
            return;
        }
        let Some(host) = self.manager.borrow().host.clone() else {
            return;
        };
        patch(ui, |p| {
            p.dialog_busy = true;
            p.dialog_error = "".into();
        });
        let endpoint = Endpoint::from(&host);
        let files = self.files.clone();
        self.tool_task(
            async move { files.call(&endpoint, op).await },
            move |client, ui, reply| match reply {
                Ok(_) => {
                    client.tools.borrow_mut().recent.remove(&host.id);
                    patch(ui, |p| {
                        close_dialog(p);
                        p.state = "loading".into();
                    });
                    client.clear_listing(ui);
                    client.browse(ui, None, None);
                }
                Err(failure) => {
                    let text = client.failure_text(ui, &failure);
                    patch(ui, |p| {
                        p.dialog_busy = false;
                        p.dialog_error = text.into();
                    });
                }
            },
            |_, ui| patch(ui, |p| p.dialog_busy = false),
        );
    }

    /// Read the folder again, unless a question or a name is being edited.
    pub(super) fn reread(&self, ui: &MainWindow) {
        let shown = panel(ui);
        if shown.state == "listed" && shown.dialog.is_empty() && shown.rename_row < 0 {
            self.browse(ui, Some(shown.remote_path.to_string()), None);
        }
    }

    /// What an action is about: the row, if it is not one of the selection, else
    /// the selection, else the row under the cursor.
    fn targets(&self, ui: &MainWindow, row: Option<usize>) -> Vec<Entry> {
        let rows = self.manager.borrow().browse.rows.clone();
        let shown = panel(ui);
        if shown.state != "listed" {
            return Vec::new();
        }
        let chosen: Vec<Entry> = {
            let data = rows.data.borrow();
            if row
                .and_then(|row| data.order.get(row))
                .is_some_and(|i| !data.selected.contains(i))
            {
                Vec::new()
            } else {
                data.order
                    .iter()
                    .filter(|i| data.selected.contains(*i))
                    .filter_map(|i| data.entries.get(*i).cloned())
                    .collect()
            }
        };
        let chosen = if chosen.is_empty() {
            let row = row.unwrap_or(shown.active.max(0) as usize);
            rows.entry(row).map(|(_, e)| e).into_iter().collect()
        } else {
            chosen
        };
        chosen.into_iter().filter(|e| e.usable).collect()
    }
    /// The paths of the targets, and the folder they are in.
    fn target_paths(&self, ui: &MainWindow, row: Option<usize>) -> (String, Vec<String>) {
        let targets = self.targets(ui, row);
        let path = self.manager.borrow().browse.path.clone();
        let paths = targets.iter().map(|e| join(&path, &e.name)).collect();
        (path, paths)
    }

    /// One file is saved under the name the user chooses; anything else goes into
    /// the chosen folder.
    fn download(&self, ui: &MainWindow, row: Option<usize>) {
        let targets = self.targets(ui, row);
        let Some((endpoint, folder)) = self.listed_folder(ui) else {
            return;
        };
        if targets.is_empty() {
            return;
        }
        let single = targets.len() == 1
            && (targets[0].kind == EntryKind::File
                || (targets[0].kind == EntryKind::Link && !targets[0].link_folder));
        let pick = if single {
            Pick::SaveAs(visible(&targets[0].name))
        } else {
            Pick::Folder("Choose a folder to download into")
        };
        let paths: Vec<String> = targets.iter().map(|e| join(&folder, &e.name)).collect();
        self.pick(pick, move |client, ui, chosen| {
            if let Some(to) = chosen.into_iter().next() {
                client.start_transfer(ui, endpoint, Work::Download { paths, to }, false);
            }
        });
    }

    fn cut(&self, ui: &MainWindow, row: Option<usize>) {
        let (folder, paths) = self.target_paths(ui, row);
        if paths.is_empty() {
            return;
        }
        let rows = self.manager.borrow().browse.rows.clone();
        rows.data.borrow_mut().cut = paths
            .iter()
            .filter_map(|p| p.rsplit('/').next().map(str::to_owned))
            .collect();
        rows.touch();
        let count = paths.len();
        self.manager.borrow_mut().cut = Some(Cut { folder, paths });
        patch(ui, |p| p.can_paste = true);
        let items = if count == 1 { "item" } else { "items" };
        ui.say(format!("{count} {items} cut. Open a folder, then choose Paste here.").into());
    }
    /// Into the folder of the row, if it is one, else the folder in view.
    fn paste(&self, ui: &MainWindow, row: Option<usize>) {
        let Some((endpoint, folder)) = self.listed_folder(ui) else {
            return;
        };
        let rows = self.manager.borrow().browse.rows.clone();
        let into = match row.and_then(|row| rows.entry(row)) {
            Some((_, entry)) if entry.usable && is_folder(&entry) => join(&folder, &entry.name),
            _ => folder,
        };
        let paths = self.manager.borrow().cut.as_ref().map(|c| c.paths.clone());
        if let Some(paths) = paths {
            self.move_to(ui, endpoint, paths, into, HashMap::new());
        }
    }

    fn ask_move(&self, ui: &MainWindow, row: Option<usize>) {
        let (from, paths) = self.target_paths(ui, row);
        if paths.is_empty() {
            return;
        }
        let count = paths.len();
        self.manager.borrow_mut().picker = Some(Picker {
            paths,
            from: from.clone(),
            ..Picker::default()
        });
        let items = if count == 1 { "item" } else { "items" };
        patch(ui, |p| {
            close_dialog(p);
            p.dialog = "move".into();
            p.dialog_title = format!("Move {count} {items}").into();
            p.picker_folders = super::rows(Vec::new());
            p.picker_crumbs = super::rows(Vec::new());
        });
        self.pick_go(ui, from);
    }
    /// The folders below `path`, for the move.
    fn pick_go(&self, ui: &MainWindow, path: String) {
        let (endpoint, generation) = {
            let mut state = self.manager.borrow_mut();
            let Some(endpoint) = state.browse.hold.as_ref().map(|(e, _)| e.clone()) else {
                return;
            };
            let Some(picker) = state.picker.as_mut() else {
                return;
            };
            picker.generation += 1;
            (endpoint, picker.generation)
        };
        patch(ui, |p| {
            p.picker_busy = true;
            p.dialog_error = "".into();
        });
        let files = self.files.clone();
        self.tool_task(
            async move {
                let mut names = Vec::new();
                let mut cursor = None;
                loop {
                    let op = Op::List {
                        path: path.clone(),
                        cursor,
                    };
                    let Reply::Listing(page) = files.call(&endpoint, op).await? else {
                        return Ok((path, names));
                    };
                    names.extend(
                        page.entries
                            .into_iter()
                            .filter(|e| e.usable && is_folder(e))
                            .map(|e| e.name),
                    );
                    cursor = page.cursor;
                    if cursor.is_none() {
                        return Ok::<_, FileFailure>((page.path, names));
                    }
                }
            },
            move |client, ui, result| {
                let mut state = client.manager.borrow_mut();
                let Some(picker) = state.picker.as_mut() else {
                    return;
                };
                if picker.generation != generation || panel(ui).dialog != "move" {
                    return;
                }
                match result {
                    Ok((at, names)) => {
                        let blocked = if at == picker.from {
                            "They are in this folder already."
                        } else if picker
                            .paths
                            .iter()
                            .any(|p| at == *p || at.starts_with(&format!("{p}/")))
                        {
                            "A folder cannot be moved into itself."
                        } else {
                            ""
                        };
                        let shown = names.iter().map(|n| visible(n).into()).collect();
                        picker.at = at.clone();
                        picker.names = names;
                        drop(state);
                        patch(ui, |p| {
                            p.picker_busy = false;
                            p.picker_blocked = blocked.into();
                            p.picker_folders = super::rows(shown);
                            p.picker_crumbs = super::rows(crumbs(&at));
                            p.picker_path = at.into();
                        });
                    }
                    Err(failure) => {
                        drop(state);
                        let text = client.failure_text(ui, &failure);
                        patch(ui, |p| {
                            p.picker_busy = false;
                            p.dialog_error = text.into();
                        });
                    }
                }
            },
            |_, ui| patch(ui, |p| p.picker_busy = false),
        );
    }
    fn move_here(&self, ui: &MainWindow) {
        let shown = panel(ui);
        if shown.dialog != "move" || shown.picker_busy || !shown.picker_blocked.is_empty() {
            return;
        }
        let picked = self.manager.borrow_mut().picker.take();
        let endpoint = self.listed_folder(ui).map(|(e, _)| e);
        patch(ui, close_dialog);
        if let (Some(picker), Some(endpoint)) = (picked, endpoint) {
            self.move_to(ui, endpoint, picker.paths, picker.at, HashMap::new());
        }
    }

    /// Move at once. Only names that are taken ask, and nothing moves until every
    /// one is answered.
    fn move_to(
        &self,
        ui: &MainWindow,
        endpoint: Endpoint,
        paths: Vec<String>,
        into: String,
        decisions: HashMap<String, MoveChoice>,
    ) {
        if std::mem::replace(&mut self.manager.borrow_mut().moving, true) {
            ui.say("Wait for the move that runs.".into());
            return;
        }
        let files = self.files.clone();
        let op = Op::Move {
            paths: paths.clone(),
            folder: into.clone(),
            decisions: decisions.clone(),
        };
        let to = endpoint.clone();
        self.tool_task(
            async move { files.call(&to, op).await },
            move |client, ui, reply| {
                client.manager.borrow_mut().moving = false;
                let moved = match reply {
                    Ok(Reply::Moved(moved)) => moved,
                    Ok(_) => return,
                    Err(failure) => {
                        let text = client.failure_text(ui, &failure);
                        ui.failed(format!("Could not move. {text}").into());
                        return;
                    }
                };
                if !moved.conflicts.is_empty() {
                    let conflicts = moved
                        .conflicts
                        .into_iter()
                        .map(|t| {
                            let seen = Seen {
                                size: t.size,
                                modified: t.modified,
                            };
                            (t.path, t.replaceable, seen)
                        })
                        .collect();
                    client.ask_taken(
                        ui,
                        MoveAsk {
                            endpoint,
                            paths,
                            into,
                            decisions,
                            conflicts,
                        },
                    );
                    return;
                }
                {
                    let mut state = client.manager.borrow_mut();
                    if state.cut.as_ref().is_some_and(|c| c.paths == paths) {
                        state.cut = None;
                        state.browse.rows.data.borrow_mut().cut.clear();
                        state.browse.rows.touch();
                        drop(state);
                        patch(ui, |p| p.can_paste = false);
                    }
                }
                let count = moved.moved.len();
                if count > 0 {
                    let items = if count == 1 { "item" } else { "items" };
                    let name = into.rsplit('/').find(|n| !n.is_empty()).unwrap_or("/");
                    let back = moved.moved.into_iter().map(|m| (m.from, m.to)).collect();
                    client.offer_undo(
                        ui,
                        format!("Moved {count} {items} to {}.", visible(name)),
                        endpoint,
                        back,
                    );
                }
                if let Some(first) = moved.failed.first() {
                    let name = first.path.rsplit('/').next().unwrap_or_default();
                    let more = match moved.failed.len() - 1 {
                        0 => String::new(),
                        more => format!(" and {more} more"),
                    };
                    ui.failed(
                        format!(
                            "Could not move {}{more}. {}",
                            visible(name),
                            visible(&first.error)
                        )
                        .into(),
                    );
                }
                client.reread(ui);
            },
            |client, _| client.manager.borrow_mut().moving = false,
        );
    }
    fn ask_taken(&self, ui: &MainWindow, asked: MoveAsk) {
        let count = asked.conflicts.len();
        let total = asked.paths.len();
        let items = if total == 1 { "item" } else { "items" };
        let exist = if count == 1 { "exists" } else { "exist" };
        let title = format!(
            "{count} of {total} {items} already {exist} in {}",
            visible(&asked.into)
        );
        let fixed = asked.conflicts.iter().filter(|c| !c.1).count();
        let rows = asked
            .conflicts
            .iter()
            .map(|(path, replaceable, _)| ConflictItem {
                path: visible(path.rsplit('/').next().unwrap_or_default()).into(),
                replaceable: *replaceable,
                choice: 0,
            })
            .collect();
        self.manager.borrow_mut().asked = Some(asked);
        patch(ui, |p| {
            close_dialog(p);
            show_conflict(p, "move", title, fixed, count, rows, "Cancel");
        });
    }

    /// `cancel`, `skip`, `keep-both`, `replace`, `apply` or `set:row:choice`.
    fn answer_conflict(&self, ui: &MainWindow, arg: &str) {
        let shown = panel(ui);
        if shown.dialog != "conflict" || shown.dialog_busy {
            return;
        }
        if let Some(rest) = arg.strip_prefix("set:") {
            let mut parts = rest.split(':').map(str::parse::<i32>);
            if let (Some(Ok(row)), Some(Ok(choice))) = (parts.next(), parts.next())
                && let Some(mut item) = shown.conflict_items.row_data(row as usize)
            {
                item.choice = choice;
                shown.conflict_items.set_row_data(row as usize, item);
            }
            return;
        }
        let chosen: Vec<i32> = shown.conflict_items.iter().map(|i| i.choice).collect();
        let all = match arg {
            "skip" => Some(0),
            "keep-both" => Some(1),
            "replace" => Some(2),
            "apply" => None,
            "cancel" => {
                if shown.conflict_id == "move" {
                    self.manager.borrow_mut().asked = None;
                } else {
                    self.files.cancel(&shown.conflict_id);
                }
                patch(ui, close_dialog);
                return;
            }
            _ => return,
        };
        if shown.conflict_id == "move" {
            let Some(asked) = self.manager.borrow_mut().asked.take() else {
                return;
            };
            let mut decisions = asked.decisions;
            for (row, (path, replaceable, seen)) in asked.conflicts.into_iter().enumerate() {
                let choice = all.unwrap_or_else(|| chosen.get(row).copied().unwrap_or(0));
                // To replace, the values of what was shown go back.
                let choice = match choice {
                    1 => MoveChoice::Word(Word::KeepBoth),
                    2 if replaceable => MoveChoice::Replace(seen),
                    _ => MoveChoice::Word(Word::Skip),
                };
                decisions.insert(path, choice);
            }
            patch(ui, close_dialog);
            self.move_to(ui, asked.endpoint, asked.paths, asked.into, decisions);
            return;
        }
        let id = shown.conflict_id.to_string();
        let answer = |value: i32| match value {
            1 => Choice::KeepBoth,
            2 => Choice::Replace,
            _ => Choice::Skip,
        };
        let decision = match all {
            Some(all) => Decision {
                all: Some(answer(all)),
                ..Decision::default()
            },
            // The rows are in the order of the transfer's list.
            None => Decision {
                files: self
                    .files
                    .view(&id)
                    .map(|view| {
                        view.conflicts
                            .iter()
                            .zip(&chosen)
                            .map(|(c, choice)| (c.path.clone(), answer(*choice)))
                            .collect()
                    })
                    .unwrap_or_default(),
                ..Decision::default()
            },
        };
        match self.files.decide(&id, decision) {
            Ok(()) => patch(ui, close_dialog),
            Err(failure) => {
                let text = failure.to_string();
                patch(ui, |p| p.dialog_error = text.into());
            }
        }
    }

    /// Every saved host, for the page that chooses one.
    pub(super) fn show_destinations(&self, ui: &MainWindow) {
        let hosts = self
            .hosts
            .borrow()
            .iter()
            .map(|h| HostChoice {
                id: h.id.as_str().into(),
                name: visible(&h.name).into(),
                detail: visible(&super::destinations::label(h)).into(),
            })
            .collect();
        ui.global::<FilesUi>().set_destinations(super::rows(hosts));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn staged_paths_are_kept_once() {
        let mut staged = Vec::new();
        assert!(stage(
            &mut staged,
            vec!["/a/x".into(), "/a/x".into(), "/b/y".into()]
        ));
        assert_eq!(selection_summary(&staged), "2 items · x, y");
        let many = (0..STAGED_LIMIT).map(|n| format!("/a/{n}").into());
        assert!(!stage(&mut staged, many.collect()));
        assert_eq!(staged.len(), STAGED_LIMIT);
    }

    #[test]
    fn names_dates_and_paths_as_shown() {
        assert_eq!(visible("a\u{202e}b\nc"), "a\u{fffd}b\u{fffd}c");
        assert_eq!(date_text(0), "1970-01-01 00:00");
        assert_eq!(date_text(1_709_210_096), "2024-02-29 12:34");
        assert_eq!(size_text(4096), "4 KiB");
        assert_eq!(size_text(1536), "1.5 KiB");
        assert_eq!(mode_text(0o4754), "rwsr-xr--");
        let paths: Vec<String> = crumbs("/srv/app/releases/7")
            .iter()
            .map(|c| c.path.to_string())
            .collect();
        assert_eq!(
            paths,
            ["/", "/srv/app", "/srv/app/releases", "/srv/app/releases/7"]
        );
        assert_eq!(parent("/srv"), "/");
        assert_eq!(parent("/srv/app/"), "/srv");
    }
}
