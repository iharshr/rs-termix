//! Each visible tool row owns inputs and async operations for one saved host.
use super::notice::Notice as _;
use super::{
    Client, ConflictItem, FilePanel, FilesUi, MainWindow, SavedFolder, ScriptPanel, ToastItem,
    Tone, TransferItem,
    manager::{Manager, show_conflict, visible},
    scripts::Scripts,
};
use crate::busy::Busy;
use crate::files::{EntryKind, FileFailure, Op, Reply, TransferSpec, TransferView};
use rs_termix_core::Endpoint;
use slint::{ComponentHandle, Model, ModelRc, SharedString, VecModel};
use std::{
    collections::{HashMap, HashSet},
    path::PathBuf,
    time::Duration,
};
/// The files of one drop come one by one; they become one upload.
const DROP_WAIT: Duration = Duration::from_millis(60);
#[derive(Default)]
pub(super) struct Tools {
    active: String,
    states: HashMap<String, (Manager, Scripts)>,
    /// The folder listed last for each host, by its id, for this run.
    pub(super) recent: HashMap<String, String>,
    shared: Shared,
}
/// The tab that moved, its host, and what goes back where it was.
type Undo = (String, Endpoint, Vec<(String, String)>);
/// What belongs to the transfers and not to one tab.
#[derive(Default)]
struct Shared {
    /// By transfer id: the tab that asked, and what was asked, for Retry.
    owners: HashMap<String, String>,
    work: HashMap<String, (Endpoint, Work)>,
    /// Rows that were cleared.
    hidden: HashSet<String>,
    notes: HashMap<String, String>,
    expanded: HashSet<String>,
    states: HashMap<String, &'static str>,
    /// Asked for and not yet a row of the engine: a key, the tab and the words.
    planning: Vec<(u64, String, String)>,
    /// Dropped files of a tab, and the folder they were dropped on.
    drops: HashMap<String, (String, Vec<PathBuf>)>,
    /// By message id.
    undo: HashMap<String, Undo>,
    /// Deletes and permission changes that are counted or read, by tab.
    reviews: HashMap<String, Reviewing>,
    /// The items of the permissions question, by tab.
    modes: HashMap<String, Vec<Chosen>>,
    /// Tabs with a transfer that has not ended.
    running: HashSet<String>,
    was_busy: bool,
    next: u64,
}

/// The path, the name as shown, the kind and the mode of one item.
pub(super) type Chosen = (String, String, EntryKind, Option<u32>);
/// What a review is about, to ask for it again when it expired.
#[derive(Clone)]
enum Changing {
    Delete(Vec<String>),
    Permissions(Vec<String>, u32, u32),
}
impl Changing {
    fn spec(&self) -> TransferSpec {
        match self.clone() {
            Self::Delete(paths) => TransferSpec::Delete { paths },
            Self::Permissions(paths, files, folders) => TransferSpec::Permissions {
                paths,
                files,
                folders,
            },
        }
    }
}
/// What the user was shown.
#[derive(Clone)]
struct Listed {
    ticket: String,
    digest: String,
    files: u64,
    folders: u64,
    links: u64,
    bytes: u64,
    sample: Vec<String>,
}
struct Reviewing {
    seq: u64,
    /// The transfer, once the engine made it.
    id: Option<String>,
    endpoint: Endpoint,
    what: Changing,
    items: Vec<(String, EntryKind)>,
    listed: Option<Listed>,
    /// The list was asked for again after it expired.
    renewing: bool,
}
fn counted(n: u64, one: &str) -> String {
    let s = if n == 1 { "" } else { "s" };
    format!("{n} {one}{s}")
}
fn kind_name(kind: EntryKind) -> &'static str {
    match kind {
        EntryKind::Folder => "folder",
        EntryKind::Link => "link",
        _ => "file",
    }
}
/// The title, the text and the verb of the question.
fn question(review: &Reviewing, listed: &Listed, host: &str) -> (String, String, String) {
    let folders: Vec<&str> = review
        .items
        .iter()
        .filter(|i| i.1 == EntryKind::Folder)
        .map(|i| i.0.as_str())
        .collect();
    let within = match folders.len() {
        0 => String::new(),
        1..=3 => folders.join(" and "),
        n => format!("{} and {} more folders", folders[..2].join(", "), n - 2),
    };
    if let Changing::Permissions(_, files, modes) = &review.what {
        let title = format!(
            "Change permissions of {} to {files:o} and {} to {modes:o}?",
            counted(listed.files, "file"),
            counted(listed.folders, "folder")
        );
        let inside = if within.is_empty() {
            String::new()
        } else {
            format!("This includes everything inside {within}. ")
        };
        let text = format!("{inside}Links are not changed.");
        return (title, text, "Change permissions".into());
    }
    let total = listed.files + listed.folders + listed.links;
    let single = review.items.len() == 1 && total <= 1;
    let what = review.items.first().map_or("file", |i| kind_name(i.1));
    let selection = match review.items.as_slice() {
        [one] => one.0.clone(),
        many => {
            let plain = many.len() - folders.len();
            let noun = if many.iter().all(|i| i.1 != EntryKind::Link) {
                "file"
            } else {
                "item"
            };
            [
                (!folders.is_empty()).then(|| counted(folders.len() as u64, "folder")),
                (plain > 0).then(|| counted(plain as u64, noun)),
            ]
            .into_iter()
            .flatten()
            .collect::<Vec<_>>()
            .join(" and ")
        }
    };
    let text = if single {
        format!("This permanently deletes the {what} from {host}. It cannot be undone.")
    } else {
        let including = if within.is_empty() {
            String::new()
        } else {
            format!(", including everything in {within}")
        };
        format!(
            "This permanently deletes {} ({}) from {host}{including}. Links are removed, not what they point to. It cannot be undone.",
            counted(total, "item"),
            bytes_text(listed.bytes)
        )
    };
    let verb = if single {
        format!("Delete {what}")
    } else {
        format!("Delete {}", counted(total, "item"))
    };
    (format!("Delete {selection}?"), text, verb)
}
/// "3 files · 1 folder · 0 links · 12 KiB", with what it was before if that
/// differs.
fn counts(before: Option<&Listed>, now: &Listed) -> String {
    let of = |old: Option<u64>, new: u64, one: &str| match old {
        Some(old) if old != new => format!("{old} → {}", counted(new, one)),
        _ => counted(new, one),
    };
    let size = match before {
        Some(old) if old.bytes != now.bytes => {
            format!("{} → {}", bytes_text(old.bytes), bytes_text(now.bytes))
        }
        _ => bytes_text(now.bytes),
    };
    format!(
        "{} · {} · {} · {size}",
        of(before.map(|b| b.files), now.files, "file"),
        of(before.map(|b| b.folders), now.folders, "folder"),
        of(before.map(|b| b.links), now.links, "link")
    )
}

/// A transfer as this window asks for it, kept for Retry.
#[derive(Clone)]
pub(super) enum Work {
    Upload {
        folder: String,
        roots: Vec<PathBuf>,
    },
    /// `to`: the file of a single file, else the folder.
    Download {
        paths: Vec<String>,
        to: PathBuf,
    },
}
impl Work {
    fn spec(&self) -> TransferSpec {
        match self.clone() {
            Self::Upload { folder, roots } => TransferSpec::UploadLocal { folder, roots },
            Self::Download { paths, to } => TransferSpec::Download {
                paths,
                to: Some(to),
            },
        }
    }
}

/// What a file chooser is asked for.
#[cfg_attr(test, allow(dead_code))] // The test chooser only needs the kind.
pub(super) enum Pick {
    Files,
    Folder(&'static str),
    SaveAs(String),
}
#[cfg(not(test))]
async fn choose(pick: Pick) -> Option<Vec<PathBuf>> {
    let paths = |all: Vec<rfd::FileHandle>| all.iter().map(|h| h.path().to_owned()).collect();
    match pick {
        Pick::Files => rfd::AsyncFileDialog::new()
            .set_title("Choose files to upload")
            .pick_files()
            .await
            .map(paths),
        Pick::Folder(title) => rfd::AsyncFileDialog::new()
            .set_title(title)
            .pick_folder()
            .await
            .map(|h| vec![h.path().to_owned()]),
        Pick::SaveAs(name) => rfd::AsyncFileDialog::new()
            .set_title("Save downloaded file")
            .set_file_name(name)
            .save_file()
            .await
            .map(|h| vec![h.path().to_owned()]),
    }
}
/// Tests answer for the chooser, which cannot be driven.
#[cfg(test)]
pub(super) static CHOSEN: std::sync::Mutex<Vec<(&str, PathBuf)>> =
    std::sync::Mutex::new(Vec::new());
#[cfg(test)]
async fn choose(pick: Pick) -> Option<Vec<PathBuf>> {
    let asked = match pick {
        Pick::Files => "files",
        Pick::Folder(_) => "folder",
        Pick::SaveAs(_) => "save",
    };
    let mut chosen = CHOSEN.lock().unwrap();
    let at = chosen.iter().position(|(kind, _)| *kind == asked)?;
    Some(vec![chosen.remove(at).1])
}

fn ended(state: &str) -> bool {
    matches!(state, "done" | "failed" | "cancelled")
}
fn bytes_text(bytes: u64) -> String {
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
fn time_left(seconds: u64) -> String {
    match seconds {
        0..60 => format!("{seconds} s"),
        60..3600 => format!("{} min", seconds / 60),
        _ => format!("{} h {} min", seconds / 3600, seconds % 3600 / 60),
    }
}
/// The line under the bar of one transfer.
fn line(view: &TransferView) -> String {
    if view.state == "failed" {
        return view
            .error
            .as_ref()
            .map_or_else(|| "Failed".into(), |e| visible(&e.error));
    }
    let removes = matches!(view.kind, "delete" | "permissions");
    if view.state == "checking" && view.files.1 > 0 {
        return format!("Checking… {} items", view.files.1);
    }
    if view.state == "done" && removes && view.skipped_total > 0 {
        let items = if view.skipped_total == 1 {
            "item was"
        } else {
            "items were"
        };
        return format!("Done · {} {items} kept", view.skipped_total);
    }
    match view.state {
        "running" if removes => format!("{} of {} items", view.files.0, view.files.1),
        "running" => {
            let (done, total) = view.bytes;
            let mut parts = vec![match total {
                Some(total) => format!("{} of {}", bytes_text(done), bytes_text(total)),
                None => bytes_text(done),
            }];
            if let Some(rate) = view.rate.filter(|r| *r > 0) {
                parts.push(format!("{}/s", bytes_text(rate)));
            }
            if let Some(left) = view.remaining {
                parts.push(format!("{} left", time_left(left)));
            }
            parts.join(" · ")
        }
        "checking" => "Checking…".into(),
        "conflict" => "Waiting for your answer".into(),
        "review" => "Waiting for approval".into(),
        "queued" => "Queued".into(),
        "waiting" => "Waiting".into(),
        "done" => "Done".into(),
        "cancelled" => "Cancelled".into(),
        other => other.into(),
    }
}
/// "3 of 120 files already exist in /srv/app", for the question of an upload.
fn conflict_title(view: &TransferView) -> String {
    let n = view.conflicts_total;
    let files = view
        .conflicts
        .iter()
        .all(|c| c.kind == crate::files::EntryKind::File);
    let all = if files { view.files.1 } else { 0 };
    let of = if all >= n {
        format!(" of {all}")
    } else {
        String::new()
    };
    let noun = if !files {
        "item"
    } else if all >= n && all > 1 {
        "files"
    } else {
        "file"
    };
    let noun = if of.is_empty() && n != 1 {
        format!("{noun}s")
    } else {
        noun.to_owned()
    };
    let exist = if n == 1 { "exists" } else { "exist" };
    format!(
        "{n}{of} {noun} already {exist} in {}",
        visible(&view.folder)
    )
}
/// The row of the window that holds what one Files or Scripts tab shows. The
/// window itself shows the fields of the tool whose code runs now.
pub(super) trait Panel: Clone + 'static {
    /// What the window shows now, as the row of the tool `id`.
    fn read(ui: &MainWindow, id: &str) -> Self;
    /// The row of a tool that has none yet.
    fn new(id: &str) -> Self;
    fn write(&self, ui: &MainWindow);
    fn id(&self) -> &str;
    fn feedback(&self) -> SharedString;
    fn all(ui: &MainWindow) -> ModelRc<Self>;
    fn set_all(ui: &MainWindow, rows: ModelRc<Self>);
}
impl Panel for FilePanel {
    fn read(ui: &MainWindow, id: &str) -> Self {
        Self {
            feedback: ui.get_status(),
            id: id.into(),
            ..ui.global::<FilesUi>().get_current()
        }
    }
    fn new(id: &str) -> Self {
        Self {
            id: id.into(),
            state: "idle".into(),
            rename_row: -1,
            ..Self::default()
        }
    }
    fn write(&self, ui: &MainWindow) {
        ui.global::<FilesUi>().set_current(self.clone());
    }
    fn id(&self) -> &str {
        &self.id
    }
    fn feedback(&self) -> SharedString {
        self.feedback.clone()
    }
    fn all(ui: &MainWindow) -> ModelRc<Self> {
        ui.get_file_panels()
    }
    fn set_all(ui: &MainWindow, rows: ModelRc<Self>) {
        ui.set_file_panels(rows);
    }
}
/// The row of the tool `id`, if it has one.
fn find<P: Panel>(ui: &MainWindow, id: &str) -> Option<P> {
    P::all(ui).iter().find(|row| row.id() == id)
}
/// Replace the row with the same ID, or add it.
fn put<P: Panel>(ui: &MainWindow, row: P) {
    let panels = P::all(ui);
    if let Some(model) = panels.as_any().downcast_ref::<VecModel<P>>() {
        if let Some(index) = model.iter().position(|r| r.id() == row.id()) {
            model.set_row_data(index, row);
        } else {
            model.push(row);
        }
    } else {
        P::set_all(ui, super::rows(vec![row]));
    }
}
fn remove<P: Panel>(ui: &MainWindow, id: &str) {
    if find::<P>(ui, id).is_some() {
        let kept = P::all(ui).iter().filter(|r| r.id() != id).collect();
        P::set_all(ui, super::rows(kept));
    }
}
fn patch_current(ui: &MainWindow, change: impl FnOnce(&mut FilePanel)) {
    let global = ui.global::<FilesUi>();
    let mut current = global.get_current();
    change(&mut current);
    global.set_current(current);
}
/// One row of the drawer.
fn item(view: &TransferView, shared: &Shared) -> TransferItem {
    let over = ended(view.state);
    let kind = match view.kind {
        "upload" => "Upload",
        "download" => "Download",
        "delete" => "Delete",
        _ => "Permissions",
    };
    let fraction = match view.bytes {
        (done, Some(total)) if total > 0 => done as f32 / total as f32,
        _ if view.kind == "delete" && view.files.1 > 0 => view.files.0 as f32 / view.files.1 as f32,
        _ => -1.0,
    };
    let open = shared.expanded.contains(&view.id);
    let mut skipped: Vec<SharedString> = Vec::new();
    if open {
        let listed = view.skipped.iter().take(100);
        skipped.extend(
            listed.map(|s| {
                SharedString::from(format!("{}: {}", visible(&s.path), visible(&s.reason)))
            }),
        );
        let more = view.skipped_total.saturating_sub(skipped.len() as u64);
        if more > 0 {
            skipped.push(format!("and {more} more").into());
        }
    }
    let kept: Vec<SharedString> = view
        .kept
        .iter()
        .map(|p| format!("The only good copy of a file is kept at {}", visible(p)).into())
        .collect();
    TransferItem {
        id: view.id.as_str().into(),
        title: format!("{kind} · {}", visible(&view.label)).into(),
        line: line(view).into(),
        failed: view.state == "failed",
        current: if over {
            SharedString::new()
        } else {
            visible(&view.current).into()
        },
        note: shared
            .notes
            .get(&view.id)
            .cloned()
            .unwrap_or_default()
            .into(),
        kept: super::rows(kept),
        skipped: super::rows(skipped),
        running: !over,
        fraction,
        can_resolve: view.state == "conflict",
        can_retry: over
            && shared.work.contains_key(&view.id)
            && (view.state != "done" || view.skipped_total > 0),
        has_skipped: view.skipped_total > 0,
        skipped_open: open,
        can_cleanup: over && !view.leftover.is_empty(),
    }
}
/// Change the rows of the drawer in place, so that it does not jump while a
/// transfer runs.
fn update(global: &FilesUi, items: Vec<TransferItem>) {
    let model = global.get_transfers();
    let same = model.row_count() == items.len()
        && items
            .iter()
            .enumerate()
            .all(|(i, item)| model.row_data(i).is_some_and(|old| old.id == item.id));
    if !same {
        global.set_transfers(super::rows(items));
        return;
    }
    for (index, item) in items.into_iter().enumerate() {
        if let Some(old) = model.row_data(index)
            && !unchanged(&old, &item)
        {
            model.set_row_data(index, item);
        }
    }
}
/// Models compare by identity, so their rows are compared here.
fn unchanged(a: &TransferItem, b: &TransferItem) -> bool {
    let mut b_plain = b.clone();
    b_plain.kept = a.kept.clone();
    b_plain.skipped = a.skipped.clone();
    *a == b_plain && a.kept.iter().eq(b.kept.iter()) && a.skipped.iter().eq(b.skipped.iter())
}
impl Tools {
    pub(super) fn set_modes(&mut self, items: Vec<Chosen>) {
        self.shared.modes.insert(self.active.clone(), items);
    }
    pub(super) fn modes(&self, tab: &str) -> Vec<Chosen> {
        self.shared.modes.get(tab).cloned().unwrap_or_default()
    }
    /// What is being prepared and not yet a transfer of the engine, for the
    /// question before the app closes.
    pub(super) fn transfers(&self) -> impl Iterator<Item = Busy> + '_ {
        self.shared.planning.iter().map(|(_, _, label)| Busy {
            kind: "transfer",
            label: label.clone(),
        })
    }
}
impl Client {
    pub(super) fn tool_scope(&self, ui: &MainWindow, id: &str, run: impl FnOnce()) {
        if id.starts_with("files:") {
            self.panel_scope::<FilePanel>(ui, id, run);
        } else {
            self.panel_scope::<ScriptPanel>(ui, id, run);
        }
    }
    fn panel_scope<P: Panel>(&self, ui: &MainWindow, id: &str, run: impl FnOnce()) {
        let previous = self.tools.borrow().active.clone();
        if previous == id {
            run();
            return;
        }
        let scratch = P::read(ui, &previous);
        let row = find::<P>(ui, id).unwrap_or_else(|| P::new(id));
        {
            let mut tools = self.tools.borrow_mut();
            let next = tools.states.remove(id).unwrap_or_default();
            let old = (
                std::mem::replace(&mut *self.manager.borrow_mut(), next.0),
                std::mem::replace(&mut *self.scripts.borrow_mut(), next.1),
            );
            tools.states.insert(previous.clone(), old);
            tools.active = id.to_owned();
        }
        row.write(ui);
        ui.set_status(row.feedback());
        run();
        put(ui, P::read(ui, id));
        {
            let mut tools = self.tools.borrow_mut();
            let old = tools.states.remove(&previous).unwrap_or_default();
            let current = (
                std::mem::replace(&mut *self.manager.borrow_mut(), old.0),
                std::mem::replace(&mut *self.scripts.borrow_mut(), old.1),
            );
            tools.states.insert(id.to_owned(), current);
            tools.active = previous;
        }
        scratch.write(ui);
        self.sync_script_question(ui);
        self.sync_file_question(ui);
        self.sync_transfers(ui);
        self.workspace_refresh(ui);
    }

    /// A Files tab on the screen has a question open, which takes the keys.
    pub(super) fn sync_file_question(&self, ui: &MainWindow) {
        let asks = ui
            .get_file_panels()
            .iter()
            .any(|row| !row.dialog.is_empty() && ui.invoke_tab_shown(row.id));
        ui.set_file_asks(asks);
    }

    /// Change the Files tabs where they are: the one whose code runs in the
    /// window's scratch, the others in their rows. True: something changed.
    pub(super) fn change_panels(
        &self,
        ui: &MainWindow,
        mut change: impl FnMut(&mut FilePanel) -> bool,
    ) {
        let active = self.tools.borrow().active.clone();
        let panels = ui.get_file_panels();
        for index in 0..panels.row_count() {
            let Some(mut row) = panels.row_data(index) else {
                continue;
            };
            if row.id == active.as_str() {
                let global = ui.global::<FilesUi>();
                let mut current = global.get_current();
                current.id = row.id.clone();
                if change(&mut current) {
                    global.set_current(current);
                }
            } else if change(&mut row) {
                panels.set_row_data(index, row);
            }
        }
    }

    /// Follow the rows of the engine for as long as the window exists.
    fn watch_transfers(&self, mut changes: tokio::sync::watch::Receiver<u64>) {
        self.task(
            async move {
                let open = changes.changed().await.is_ok();
                (changes, open)
            },
            |client, ui, (changes, open)| {
                if open {
                    client.sync_transfers(ui);
                    client.watch_transfers(changes);
                }
            },
            // No busy state.
            |_, _| {},
        );
    }

    /// Bring the drawer, the questions, the status bar and the lists up to date.
    pub(super) fn sync_transfers(&self, ui: &MainWindow) {
        let views = self.files.list();
        let mut items = Vec::new();
        let mut arrived = Vec::new();
        let mut unfinished = 0;
        {
            let mut tools = self.tools.borrow_mut();
            let shared = &mut tools.shared;
            shared.running.clear();
            for view in views.iter().filter(|v| !shared.hidden.contains(&v.id)) {
                let over = ended(view.state);
                let before = shared.states.insert(view.id.clone(), view.state);
                if over && !before.is_some_and(ended) && view.kind != "download" {
                    arrived.push((view.host_id.clone(), view.folder.clone()));
                }
                if !over {
                    unfinished += 1;
                    if let Some(owner) = shared.owners.get(&view.id) {
                        shared.running.insert(owner.clone());
                    }
                }
                items.push(item(view, shared));
            }
        }
        let global = ui.global::<FilesUi>();
        global.set_active_transfers(unfinished);
        update(&global, items);
        for (host, folder) in arrived {
            let id = format!("files:{host}");
            if find::<FilePanel>(ui, &id).is_some_and(|row| row.remote_path == folder.as_str()) {
                self.tool_scope(ui, &id, || self.reread(ui));
            }
        }
        self.sync_conflicts(ui, &views);
        self.sync_reviews(ui, &views);
        let preparing: HashSet<String> = self
            .tools
            .borrow()
            .shared
            .planning
            .iter()
            .map(|(_, tab, _)| tab.clone())
            .collect();
        self.change_panels(ui, |row| {
            let now = preparing.contains(row.id.as_str());
            std::mem::replace(&mut row.preparing, now) != now
        });
        let first = ui
            .get_file_panels()
            .iter()
            .find(|row| row.id != "files:")
            .map_or_else(|| "destinations".into(), |row| row.id);
        ui.set_transfer_count(unfinished);
        ui.set_transfer_tab(first);
        self.sync_file_question(ui);
        let busy = !self.files.busy().is_empty() || !preparing.is_empty();
        let changed = {
            let mut tools = self.tools.borrow_mut();
            std::mem::replace(&mut tools.shared.was_busy, busy) != busy
        };
        if changed {
            self.connections_changed(ui);
        }
    }

    /// Count what a delete or a recursive change would touch, and ask.
    pub(super) fn ask_review(
        &self,
        ui: &MainWindow,
        endpoint: Endpoint,
        spec: TransferSpec,
        items: Vec<(String, EntryKind)>,
    ) {
        let what = match spec {
            TransferSpec::Delete { paths } => Changing::Delete(paths),
            TransferSpec::Permissions {
                paths,
                files,
                folders,
            } => Changing::Permissions(paths, files, folders),
            _ => return,
        };
        let checking = match what {
            Changing::Delete(_) => "Checking what to delete",
            Changing::Permissions(..) => "Checking what to change",
        };
        let tab = self.tools.borrow().active.clone();
        self.tools.borrow_mut().shared.reviews.insert(
            tab.clone(),
            Reviewing {
                seq: 0,
                id: None,
                endpoint,
                what,
                items,
                listed: None,
                renewing: false,
            },
        );
        patch_current(ui, |p| {
            p.dialog = "review".into();
            p.dialog_title = checking.into();
            p.dialog_error = "".into();
            p.dialog_busy = false;
            p.review_ready = false;
            p.review_changed = false;
            p.review_progress = "Checking…".into();
        });
        self.plan_review(tab);
    }
    fn plan_review(&self, tab: String) {
        let (seq, endpoint, spec) = {
            let mut tools = self.tools.borrow_mut();
            tools.shared.next += 1;
            let seq = tools.shared.next;
            let Some(review) = tools.shared.reviews.get_mut(&tab) else {
                return;
            };
            review.seq = seq;
            review.id = None;
            (seq, review.endpoint.clone(), review.what.spec())
        };
        let files = self.files.clone();
        let asked = tab.clone();
        self.task(
            async move { files.transfer(&endpoint, spec).await },
            move |client, ui, result| {
                let wanted = {
                    let mut tools = client.tools.borrow_mut();
                    let review = tools.shared.reviews.get_mut(&tab).filter(|r| r.seq == seq);
                    let wanted = review.is_some();
                    if let (Some(review), Ok(view)) = (review, &result) {
                        review.id = Some(view.id.clone());
                    }
                    wanted
                };
                match result {
                    // Given up while it was asked for.
                    Ok(view) if !wanted => client.forget_transfer(&view.id),
                    Ok(_) => {}
                    Err(failure) if wanted => {
                        let text = client.failure_text(ui, &failure);
                        client.tool_scope(ui, &tab, || {
                            patch_current(ui, |p| p.dialog_error = text.as_str().into());
                        });
                    }
                    Err(_) => {}
                }
                client.sync_transfers(ui);
            },
            move |client, ui| {
                client.tool_scope(ui, &asked, || {
                    patch_current(ui, |p| p.dialog_error = "Operation interrupted".into());
                });
            },
        );
    }
    fn forget_transfer(&self, id: &str) {
        self.files.cancel(id);
        let _ = self.files.clear(id);
    }
    /// The question goes, and nothing was changed.
    pub(super) fn drop_review(&self, ui: &MainWindow) {
        let tab = self.tools.borrow().active.clone();
        let review = self.tools.borrow_mut().shared.reviews.remove(&tab);
        if let Some(id) = review.and_then(|r| r.id) {
            self.forget_transfer(&id);
            self.sync_transfers(ui);
        }
    }
    /// The verb of the question was clicked.
    pub(super) fn confirm_review(&self, ui: &MainWindow) {
        let tab = self.tools.borrow().active.clone();
        let ready = ui.global::<FilesUi>().get_current().review_ready;
        let asked = {
            let tools = self.tools.borrow();
            let review = tools.shared.reviews.get(&tab);
            review.and_then(|r| Some((r.id.clone()?, r.listed.as_ref()?.ticket.clone())))
        };
        let Some((id, ticket)) = asked.filter(|_| ready) else {
            return;
        };
        match self.files.approve(&id, &ticket) {
            Ok(()) => self.approved(ui, &tab, id),
            // Too old: counted again. The same list needs no second click.
            Err(FileFailure::ReviewExpired | FileFailure::NotFound) => {
                self.forget_transfer(&id);
                if let Some(review) = self.tools.borrow_mut().shared.reviews.get_mut(&tab) {
                    review.renewing = true;
                }
                patch_current(ui, |p| {
                    p.review_ready = false;
                    p.review_progress = "Checking…".into();
                });
                self.plan_review(tab);
            }
            Err(failure) => {
                let text = failure.to_string();
                patch_current(ui, |p| p.dialog_error = text.into());
            }
        }
    }
    fn approved(&self, ui: &MainWindow, tab: &str, id: String) {
        {
            let mut tools = self.tools.borrow_mut();
            tools.shared.reviews.remove(tab);
            tools.shared.owners.insert(id, tab.to_owned());
        }
        ui.global::<FilesUi>().set_transfers_open(true);
        patch_current(ui, |p| {
            p.dialog = "".into();
            p.selected_count = 0;
        });
        self.sync_transfers(ui);
    }
    /// Show what the engine counted, in the tab that asked.
    fn sync_reviews(&self, ui: &MainWindow, views: &[TransferView]) {
        let mut approve = Vec::new();
        let mut gone = Vec::new();
        self.change_panels(ui, |row| {
            let mut tools = self.tools.borrow_mut();
            let Some(review) = tools.shared.reviews.get_mut(row.id.as_str()) else {
                return false;
            };
            // A new listing closed the question.
            if row.dialog != "review" {
                gone.push(row.id.to_string());
                return false;
            }
            let Some(id) = review.id.as_deref() else {
                return false;
            };
            let Some(view) = views.iter().find(|v| v.id == id) else {
                return false;
            };
            match view.state {
                "checking" => {
                    let mut text = format!("Checking… {} items found", view.files.1);
                    if !view.current.is_empty() {
                        text = format!("{text}\n{}", visible(&view.current));
                    }
                    let changed = row.review_progress != text.as_str();
                    row.review_progress = text.into();
                    changed
                }
                "review" => {
                    let Some(found) = view.review.as_ref() else {
                        return false;
                    };
                    let now = Listed {
                        ticket: found.ticket.clone(),
                        digest: found.digest.clone(),
                        files: found.files,
                        folders: found.folders,
                        links: found.links,
                        bytes: found.bytes,
                        sample: found.sample.clone(),
                    };
                    if review
                        .listed
                        .as_ref()
                        .is_some_and(|l| l.ticket == now.ticket)
                    {
                        return false;
                    }
                    let before = review.listed.replace(now.clone());
                    let renewing = std::mem::take(&mut review.renewing);
                    let same = before.as_ref().is_some_and(|b| b.digest == now.digest);
                    if renewing && same {
                        approve.push((row.id.to_string(), id.to_owned(), now.ticket));
                        return false;
                    }
                    let before = before.filter(|_| !same);
                    let host = self
                        .hosts
                        .borrow()
                        .iter()
                        .find(|h| h.id == review.endpoint.id)
                        .map_or_else(|| review.endpoint.address.clone(), |h| h.name.clone());
                    let (title, mut text, verb) = question(review, &now, &visible(&host));
                    if before.is_some() {
                        text = format!("The list changed since you opened it. {text}");
                        row.review_round += 1;
                    }
                    text = format!("{text}\n{}", counts(before.as_ref(), &now));
                    let mut sample: Vec<SharedString> = now
                        .sample
                        .iter()
                        .map(|path| {
                            let new = before.as_ref().is_some_and(|b| !b.sample.contains(path));
                            let mark = if new { " (new)" } else { "" };
                            format!("{}{mark}", visible(path)).into()
                        })
                        .collect();
                    let total = now.files + now.folders + now.links;
                    let more = total.saturating_sub(sample.len() as u64);
                    if more > 0 {
                        sample.push(format!("and {more} more").into());
                    }
                    row.review_ready = true;
                    row.review_changed = before.is_some();
                    row.dialog_title = title.into();
                    row.dialog_text = text.into();
                    row.review_verb = verb.into();
                    row.review_sample = super::rows(sample);
                    true
                }
                // An expired list stays on screen; the click renews it.
                "failed" => {
                    let error = view.error.as_ref();
                    if error.is_some_and(|e| e.code == FileFailure::ReviewExpired.code())
                        && row.review_ready
                    {
                        return false;
                    }
                    let text = error.map_or_else(|| "Failed".into(), |e| visible(&e.error));
                    let changed = row.dialog_error != text.as_str();
                    row.review_ready = false;
                    row.dialog_error = text.into();
                    changed
                }
                "cancelled" => {
                    row.dialog = "".into();
                    gone.push(row.id.to_string());
                    true
                }
                _ => false,
            }
        });
        for tab in gone {
            let review = self.tools.borrow_mut().shared.reviews.remove(&tab);
            if let Some(id) = review.and_then(|r| r.id) {
                self.forget_transfer(&id);
            }
        }
        for (tab, id, ticket) in approve {
            self.tool_scope(ui, &tab, || match self.files.approve(&id, &ticket) {
                Ok(()) => self.approved(ui, &tab, id),
                Err(failure) => {
                    let text = failure.to_string();
                    patch_current(ui, |p| p.dialog_error = text.into());
                }
            });
        }
    }

    /// The question about names that are taken opens in the tab that asked for
    /// the upload, once nothing else is open there.
    fn sync_conflicts(&self, ui: &MainWindow, views: &[TransferView]) {
        let owners = self.tools.borrow().shared.owners.clone();
        let waiting: Vec<&TransferView> = views.iter().filter(|v| v.state == "conflict").collect();
        self.change_panels(ui, |row| {
            if row.dialog == "conflict" && row.conflict_id != "move" {
                if waiting.iter().any(|v| row.conflict_id == v.id.as_str()) {
                    return false;
                }
                row.dialog = "".into();
                row.conflict_id = "".into();
                return true;
            }
            if !row.dialog.is_empty() || row.rename_row >= 0 {
                return false;
            }
            let Some(view) = waiting
                .iter()
                .find(|v| owners.get(&v.id).is_some_and(|tab| row.id == tab.as_str()))
            else {
                return false;
            };
            let fixed = view.conflicts.iter().filter(|c| !c.replaceable).count();
            let rows = view
                .conflicts
                .iter()
                .map(|c| ConflictItem {
                    path: visible(&c.path).into(),
                    replaceable: c.replaceable,
                    choice: 0,
                })
                .collect();
            show_conflict(
                row,
                &view.id,
                conflict_title(view),
                fixed,
                view.conflicts_total as usize,
                rows,
                "Cancel upload",
            );
            row.dialog_busy = false;
            row.dialog_error = "".into();
            true
        });
    }

    pub(super) fn pick(
        &self,
        what: Pick,
        chosen: impl FnOnce(&Client, &MainWindow, Vec<PathBuf>) + 'static,
    ) {
        self.tool_task(
            choose(what),
            |client, ui, paths| match paths.filter(|p| !p.is_empty()) {
                Some(paths) => chosen(client, ui, paths),
                None => client.check_file_chooser(),
            },
            // No busy state.
            |_, _| {},
        );
    }

    /// Ask the engine for a transfer, for the tab whose code runs. `staged`: it
    /// is what was dropped before, which stays if nothing starts.
    pub(super) fn start_transfer(
        &self,
        ui: &MainWindow,
        endpoint: Endpoint,
        work: Work,
        staged: bool,
    ) {
        let tab = self.tools.borrow().active.clone();
        let host = self
            .hosts
            .borrow()
            .iter()
            .find(|h| h.id == endpoint.id)
            .map_or_else(|| endpoint.address.clone(), |h| h.name.clone());
        let label = match &work {
            Work::Upload { .. } => format!("an upload to {host}"),
            Work::Download { .. } => format!("a download from {host}"),
        };
        let key = {
            let mut tools = self.tools.borrow_mut();
            tools.shared.next += 1;
            let key = tools.shared.next;
            tools.shared.planning.push((key, tab.clone(), label));
            key
        };
        ui.global::<FilesUi>().set_transfers_open(true);
        patch_current(ui, |p| p.preparing = true);
        let files = self.files.clone();
        let (spec, to) = (work.spec(), endpoint.clone());
        let done_tab = tab.clone();
        self.task(
            async move { files.transfer(&to, spec).await },
            move |client, ui, result| {
                client.planned(key);
                let open = client.tools.borrow().states.contains_key(&done_tab);
                match result {
                    Ok(view) => {
                        {
                            let mut tools = client.tools.borrow_mut();
                            tools
                                .shared
                                .owners
                                .insert(view.id.clone(), done_tab.clone());
                            tools.shared.work.insert(view.id, (endpoint, work));
                        }
                        if staged && open {
                            client.tool_scope(ui, &done_tab, || client.clear_staged(ui));
                        }
                    }
                    Err(failure) if open => client.tool_scope(ui, &done_tab, || {
                        client.not_started(ui, &failure, &work, staged)
                    }),
                    Err(failure) => client.not_started(ui, &failure, &work, staged),
                }
                client.sync_transfers(ui);
            },
            move |client, ui| {
                client.planned(key);
                client.sync_transfers(ui);
            },
        );
        self.connections_changed(ui);
    }
    fn planned(&self, key: u64) {
        let mut tools = self.tools.borrow_mut();
        tools.shared.planning.retain(|(k, ..)| *k != key);
    }
    fn not_started(&self, ui: &MainWindow, failure: &FileFailure, work: &Work, staged: bool) {
        let upload = matches!(work, Work::Upload { .. });
        if matches!(failure, FileFailure::Ssh(e) if super::prompts::declined(e)) {
            let what = if upload { "uploaded" } else { "downloaded" };
            let rest = if staged {
                " The rest stays selected."
            } else {
                ""
            };
            ui.failed(format!("Connection cancelled. Nothing was {what}.{rest}").into());
            return;
        }
        let text = self.failure_text(ui, failure);
        let what = if upload { "upload" } else { "download" };
        ui.failed(format!("Could not {what}. {text}").into());
    }

    /// A file was dropped on a listed folder. The files of one drop are gathered.
    pub(super) fn drop_upload(&self, ui: &MainWindow, tab: &str, folder: String, path: PathBuf) {
        let first = {
            let mut tools = self.tools.borrow_mut();
            let first = !tools.shared.drops.contains_key(tab);
            let waiting = tools
                .shared
                .drops
                .entry(tab.to_owned())
                .or_insert_with(|| (folder, Vec::new()));
            waiting.1.push(path);
            first
        };
        if !first {
            return;
        }
        let _ = ui;
        let tab = tab.to_owned();
        self.task(
            tokio::time::sleep(DROP_WAIT),
            move |client, ui, ()| {
                let Some((folder, roots)) = client.tools.borrow_mut().shared.drops.remove(&tab)
                else {
                    return;
                };
                let Some(host) = client
                    .hosts
                    .borrow()
                    .iter()
                    .find(|h| format!("files:{}", h.id) == tab)
                    .cloned()
                else {
                    return;
                };
                let endpoint = Endpoint::from(&host);
                client.tool_scope(ui, &tab, || {
                    client.start_transfer(ui, endpoint, Work::Upload { folder, roots }, false)
                });
            },
            // No busy state.
            |_, _| {},
        );
    }

    /// The buttons of the drawer, which belongs to no tab.
    fn transfer_action(&self, ui: &MainWindow, panel: &str, name: &str, id: &str) {
        match name {
            "transfer-cancel" => self.files.cancel(id),
            "transfer-clear" => {
                let _ = self.files.clear(id);
                let mut tools = self.tools.borrow_mut();
                tools.shared.hidden.insert(id.to_owned());
                tools.shared.notes.remove(id);
                tools.shared.work.remove(id);
            }
            "transfer-skipped" => {
                let mut tools = self.tools.borrow_mut();
                if !tools.shared.expanded.remove(id) {
                    tools.shared.expanded.insert(id.to_owned());
                }
            }
            "transfer-resolve" => {
                let mut tools = self.tools.borrow_mut();
                tools.shared.owners.insert(id.to_owned(), panel.to_owned());
            }
            "transfer-retry" => {
                let asked = {
                    let tools = self.tools.borrow();
                    tools.shared.work.get(id).cloned().map(|(endpoint, work)| {
                        let owner = tools.shared.owners.get(id).cloned().unwrap_or_default();
                        (endpoint, work, owner)
                    })
                };
                let Some((endpoint, work, owner)) = asked else {
                    return;
                };
                let _ = self.files.clear(id);
                self.tools.borrow_mut().shared.hidden.insert(id.to_owned());
                let tab = if self.tools.borrow().states.contains_key(&owner) {
                    owner
                } else {
                    panel.to_owned()
                };
                self.tool_scope(ui, &tab, || self.start_transfer(ui, endpoint, work, false));
            }
            "transfer-cleanup" => {
                self.tools.borrow_mut().shared.notes.remove(id);
                let files = self.files.clone();
                let asked = id.to_owned();
                let about = id.to_owned();
                self.task(
                    async move { files.cleanup(&asked).await },
                    move |client, ui, result| {
                        if let Err(failure) = result {
                            let text = client.failure_text(ui, &failure);
                            client.tools.borrow_mut().shared.notes.insert(about, text);
                        }
                        client.sync_transfers(ui);
                    },
                    // No busy state.
                    |_, _| {},
                );
            }
            _ => {}
        }
        self.sync_transfers(ui);
    }

    /// The message of a finished move, with its way back.
    pub(super) fn offer_undo(
        &self,
        ui: &MainWindow,
        text: String,
        endpoint: Endpoint,
        moved: Vec<(String, String)>,
    ) {
        let id = {
            let mut tools = self.tools.borrow_mut();
            tools.shared.next += 1;
            let id = format!("undo-{}", tools.shared.next);
            let tab = tools.active.clone();
            tools.shared.undo.insert(id.clone(), (tab, endpoint, moved));
            id
        };
        let toasts = ui.get_toasts();
        if let Some(toasts) = toasts.as_any().downcast_ref::<VecModel<ToastItem>>() {
            toasts.insert(
                0,
                ToastItem {
                    id: id.into(),
                    text: text.as_str().into(),
                    tone: Tone::Ok,
                    action: "Undo".into(),
                    ..Default::default()
                },
            );
        }
        ui.set_toast_polite(text.as_str().into());
        ui.set_status(text.into());
    }
    /// Move everything back, unless an old name is taken by now.
    fn undo_move(&self, ui: &MainWindow, id: &str) {
        let Some((tab, endpoint, moved)) = self.tools.borrow_mut().shared.undo.remove(id) else {
            return;
        };
        ui.invoke_toast_dismissed(id.into());
        let files = self.files.clone();
        self.task(
            async move {
                let mut failed = 0;
                for (from, to) in moved {
                    let back = Op::Rename {
                        from: to,
                        to: from,
                        replace: None,
                    };
                    if !matches!(files.call(&endpoint, back).await, Ok(Reply::Item(_))) {
                        failed += 1;
                    }
                }
                failed
            },
            move |client, ui, failed| {
                if failed == 0 {
                    ui.say("Move undone.".into());
                } else {
                    let items = if failed == 1 { "item" } else { "items" };
                    ui.failed(format!("Could not undo the move of {failed} {items}.").into());
                }
                if client.tools.borrow().states.contains_key(&tab) {
                    client.tool_scope(ui, &tab, || client.reread(ui));
                }
            },
            // No busy state.
            |_, _| {},
        );
    }

    /// A transfer or a script of this tab runs.
    pub(super) fn tool_busy(&self, id: &str) -> bool {
        let Ok(tools) = self.tools.try_borrow() else {
            return false;
        };
        tools.shared.running.contains(id)
            || tools.states.get(id).is_some_and(|(_, s)| s.in_progress())
    }
    pub(super) fn install_files(&self, ui: &MainWindow) {
        let client = self.clone();
        ui.on_toast_acted(move |id| {
            if let Some(ui) = client.ui.upgrade() {
                client.undo_move(&ui, &id);
            }
        });
        self.watch_transfers(self.files.changes());
        ui.global::<FilesUi>()
            .on_action(self.handler(|client, ui, panel, name, arg| {
                if name.starts_with("transfer-") {
                    return client.transfer_action(ui, panel, name, arg);
                }
                if name == "editor-discard" {
                    return client.discard_file_draft(ui, panel);
                }
                if name == "destinations" {
                    return client.show_destinations(ui);
                }
                // What belongs to no tab goes the way of the window's own actions.
                if panel.is_empty() {
                    return client.action(ui, name, arg);
                }
                let (action, arg) = match name {
                    // Not an action of the Scripts page.
                    "scripts-here" => ("folder-scripts", arg),
                    other => (other, arg),
                };
                client.tool_action(ui, panel, action, arg);
            }));
    }
    /// The draft goes, and what waited for that happens. Closing the tab is done
    /// here, outside the tab's own scope.
    fn discard_file_draft(&self, ui: &MainWindow, panel: &str) {
        let close = ui
            .get_file_panels()
            .iter()
            .any(|row| row.id == panel && row.editor_discard == "close");
        self.tool_action(ui, panel, "editor-discard", "");
        if close {
            self.workspace_action(ui, "workspace-close", panel);
            // The closed pane took the focus with it.
            self.enter_pane(ui);
        }
    }
    /// For the question before the window closes, one sentence for each draft.
    pub(super) fn unsaved_files(&self, ui: &MainWindow) -> Option<String> {
        let said: Vec<String> = ui
            .get_file_panels()
            .iter()
            .filter(super::manager::unsaved)
            .map(|row| {
                format!(
                    "Changes to {} are not saved. Quitting discards them.",
                    row.editor_name
                )
            })
            .collect();
        (!said.is_empty()).then(|| said.join(" "))
    }
    pub(super) fn tool_action(&self, ui: &MainWindow, id: &str, action: &str, arg: &str) {
        self.tool_scope(ui, id, || {
            if action.starts_with("script") {
                self.script_action_inner(ui, action, arg);
            } else {
                self.file_action_inner(ui, action, arg);
            }
        });
    }
    pub(super) fn file_action(&self, ui: &MainWindow, action: &str, arg: &str) {
        let current = self.tools.borrow().active.clone();
        let id = if action == "files" {
            format!(
                "files:{}",
                if arg.is_empty() {
                    ui.get_selected_host().to_string()
                } else {
                    arg.to_owned()
                }
            )
        } else if current.starts_with("files:") {
            current
        } else {
            format!("files:{}", ui.get_selected_host())
        };
        if action == "files" && id != "files:" {
            let mut tools = self.tools.borrow_mut();
            if let Some((mut draft, _)) = tools.states.remove("files:") {
                let target = &mut tools.states.entry(id.clone()).or_default().0;
                if !target.adopt_selection(&mut draft) {
                    ui.failed("Too many dropped paths; extra selection rejected.".into());
                }
                let summary = target.selection();
                let mut row = find::<FilePanel>(ui, &id).unwrap_or_else(|| FilePanel::new(&id));
                row.local_path = summary.into();
                put(ui, row);
                remove::<FilePanel>(ui, "files:");
            }
        }
        self.tool_action(ui, &id, action, arg);
    }
    pub(super) fn script_action(&self, ui: &MainWindow, action: &str, arg: &str) {
        let current = self.tools.borrow().active.clone();
        let id = if action == "scripts" {
            format!(
                "scripts:{}",
                if arg.is_empty() {
                    ui.get_selected_host().to_string()
                } else {
                    arg.to_owned()
                }
            )
        } else if current.starts_with("scripts:") {
            current
        } else {
            format!("scripts:{}", ui.get_selected_host())
        };
        let id = if id == "scripts:" {
            "scripts".to_owned()
        } else {
            id
        };
        self.tool_action(ui, &id, action, arg);
    }
    pub(super) fn tool_task<T: Send + 'static>(
        &self,
        work: impl Future<Output = T> + Send + 'static,
        done: impl FnOnce(&Self, &MainWindow, T) + 'static,
        failed: impl FnOnce(&Self, &MainWindow) + 'static,
    ) {
        let id = self.tools.borrow().active.clone();
        let tool = id.clone();
        self.task(
            work,
            move |client, ui, result| {
                if !client.tools.borrow().states.contains_key(&id) {
                    return;
                }
                client.tool_scope(ui, &id, || done(client, ui, result))
            },
            move |client, ui| {
                // A closed tool has nothing left to show or to clear.
                if !client.tools.borrow().states.contains_key(&tool) {
                    return;
                }
                client.tool_scope(ui, &tool, || {
                    ui.failed("Operation interrupted".into());
                    failed(client, ui)
                });
            },
        );
    }
    /// Like `check_chooser`, for the tool that asked.
    pub(super) fn check_file_chooser(&self) {
        self.tool_task(
            super::chooser_missing(),
            |_, ui, missing| {
                if missing {
                    ui.failed(super::NO_CHOOSER.into());
                }
            },
            // No busy state.
            |_, _| {},
        );
    }
    pub(super) fn close_tool(&self, ui: &MainWindow, id: &str) -> bool {
        // Transfers go on without their tab.
        let blocked = self
            .tools
            .borrow()
            .states
            .get(id)
            .is_some_and(|(_, s)| s.in_progress());
        if blocked {
            ui.failed("Finish the current tool operation before closing this tab.".into());
            return false;
        }
        // The tab stays until the question about its draft is answered.
        if let Some(row) = find::<ScriptPanel>(ui, id).filter(super::scripts::draft_changed) {
            if !ui.invoke_tab_shown(id.into()) {
                self.workspace_action(ui, "workspace-select", id);
            }
            put(
                ui,
                ScriptPanel {
                    script_discard: "close".into(),
                    ..row
                },
            );
            self.sync_script_question(ui);
            return false;
        }
        if let Some(row) = find::<FilePanel>(ui, id).filter(super::manager::unsaved) {
            if !ui.invoke_tab_shown(id.into()) {
                self.workspace_action(ui, "workspace-select", id);
            }
            put(
                ui,
                FilePanel {
                    dialog: "edit-discard".into(),
                    editor_discard: "close".into(),
                    ..row
                },
            );
            self.sync_file_question(ui);
            return false;
        }
        let review = self.tools.borrow_mut().shared.reviews.remove(id);
        if let Some(id) = review.and_then(|r| r.id) {
            self.forget_transfer(&id);
        }
        self.tools.borrow_mut().shared.modes.remove(id);
        self.tools.borrow_mut().states.remove(id);
        remove::<FilePanel>(ui, id);
        remove::<ScriptPanel>(ui, id);
        self.sync_transfers(ui);
        true
    }
    pub(super) fn restore_tool(&self, ui: &MainWindow, page: &str, host: &rs_termix_core::Host) {
        let id = format!("{page}:{}", host.id);
        self.tool_scope(ui, &id, || {
            if page == "files" {
                self.manager.borrow_mut().restore(host.clone());
                // A restored tab does not connect by itself.
                let items = self.manager.borrow().items();
                let target = format!("{}@{}:{}", host.username, host.address, host.port);
                let global = ui.global::<FilesUi>();
                let mut current = global.get_current();
                current.items = items;
                current.file_target = target.into();
                global.set_current(current);
                let store = self.store.clone();
                let saved = host.clone();
                self.tool_task(
                    async move { store.list_bookmarks(&saved).await },
                    |_, ui, result| match result {
                        Ok(bookmarks) => {
                            let global = ui.global::<FilesUi>();
                            let mut current = global.get_current();
                            current.bookmarks = super::rows(
                                bookmarks
                                    .into_iter()
                                    .map(|path| SavedFolder {
                                        shown: super::manager::visible(&path).into(),
                                        path: path.into(),
                                    })
                                    .collect(),
                            );
                            global.set_current(current);
                        }
                        Err(_) => ui.failed("Could not load saved folders for this host.".into()),
                    },
                    // No busy state.
                    |_, _| {},
                );
            } else {
                self.scripts.borrow_mut().restore(host.clone());
                let store = self.store.clone();
                let host_for_load = host.clone();
                self.tool_task(
                    async move {
                        Ok::<_, anyhow::Error>((
                            store.list_scripts(&host_for_load).await?,
                            store.list_bookmarks(&host_for_load).await?,
                        ))
                    },
                    |client, ui, result| match result {
                        Ok((items, bookmarks)) => client.restore_scripts_data(ui, items, bookmarks),
                        Err(_) => {
                            client.scripts.borrow_mut().finish_loading();
                            ui.failed("Could not load saved scripts for this host.".into())
                        }
                    },
                    |client, _| client.scripts.borrow_mut().finish_loading(),
                );
                ui.set_script_target(
                    format!(
                        "{} · {}@{}:{}",
                        host.name, host.username, host.address, host.port
                    )
                    .into(),
                );
            }
        });
    }
}
