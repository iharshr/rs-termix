//! Transfer registry, queue, progress and conflicts.
//!
//! An upload is planned, checked in one pass and then fed: by the page with one
//! request body for each file, or from local files. A download is either written
//! to local files or sent to the browser through a single-use ticket. A delete
//! or a permission change is planned first and runs only as it was reviewed.
//! Every transfer has its own channel, and nothing here holds a whole file.
use super::{
    CLEANUP, Entry, EntryKind, FileFailure, IDLE, Manager, Meter, PlannedEntry, Protocol, Publish,
    Result,
    archive::{Meta, TarWriter},
    copy_path, ftp,
    ftp::Place,
    lock,
    remote::{self, Remote, Server},
    tree::{self, Batch, Collector, Found, Plan},
};
use crate::{
    busy::Busy,
    ssh::{EngineChoice, Interaction, Lease, Purpose, SshError, Target},
    streams::{Access, Download, Downloads, End, Feed, Reader},
};
use axum::body::{Body, Bytes};
use futures_util::{StreamExt, stream, stream::FuturesUnordered};
use rs_termix_core::{Endpoint, valid_directory};
use serde::{Deserialize, Serialize};
use std::{
    collections::{HashMap, HashSet, VecDeque},
    io,
    path::{Path, PathBuf},
    pin::Pin,
    sync::{Arc, Mutex, OnceLock},
    task::{Context, Poll, ready},
    time::Duration,
};
use tokio::{
    io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt, DuplexStream, ReadBuf},
    sync::{OwnedSemaphorePermit, Semaphore, watch},
    task::JoinHandle,
    time::{Instant, Sleep},
};

/// Uploads and desktop downloads that run at the same time.
const RUNNING: usize = 3;
/// Files of one transfer at the same time.
const PER_TRANSFER: usize = 4;
/// Processes of the system engine that transfers run at the same time.
const PROCESSES: usize = 2;
/// Web downloads of Files at the same time.
const WEB_DOWNLOADS: usize = 2;
/// Plans that wait for an answer.
const UNDECIDED: usize = 64;
/// Rows kept.
const ROWS: usize = 256;
/// Conflicts and skipped items of one row that are sent.
const SHOWN: usize = 100;
/// Conflicts and skipped items of all rows of one list.
const LISTED: usize = 1000;
/// Destinations that are looked at together.
const CHECKS: usize = 64;
/// Folders that are read or worked on together for a delete or permissions.
const FOLDERS: usize = 32;
/// Delete and permission plans that wait at once.
const PLANS: usize = 8;
/// Entries of one delete or permission plan.
const PLANNED: usize = tree::LIST_CAP;
/// Paths of a review that are shown.
const SAMPLE: usize = 20;
/// Numbers tried for a second name.
const COPIES: u32 = 101;
/// How often progress is told.
const TICK: Duration = Duration::from_millis(200);
/// The window of the rate.
const RATE: Duration = Duration::from_secs(5);
/// Data of one transfer before the rate says something.
const RATE_AFTER: Duration = Duration::from_secs(2);
const SHUTDOWN: Duration = Duration::from_secs(2);
const PIPE: usize = 64 * 1024;

const CLOSED: FileFailure = FileFailure::Closed;
const BAD_PLAN: &str = "The upload holds a path that cannot be used.";
const TOO_FULL: &str = "The folder holds too many items to check.";
const BAD_PATHS: &str = "Choose between 1 and 50,000 items.";
const NOT_A_FOLDER: &str = "The destination is not a folder.";
const OTHER_SERVER: &str = "The file connection of this host changed. Start again.";
const UNDECIDED_FULL: &str = "Answer or cancel the waiting conflicts first.";
const ROWS_FULL: &str = "Too many transfers. Wait for some to finish.";
const EVERY_CONFLICT: &str = "Choose what to do with every conflict.";
const NOT_REPLACEABLE: &str = "A folder or link cannot be replaced. Skip it or keep both.";
const NOT_FINISHED: &str = "The transfer is still running. Cancel it first.";
const PLANS_FULL: &str = "Answer or cancel the waiting reviews first.";
const BAD_MODE: &str = "Permissions are a number from 0 to 7777 in octal.";
const FOLDER_CHANGED: &str = "kept: its folder changed since the review";
const ITEM_CHANGED: &str = "kept: it changed since the review";
const STILL_USED: &str = "kept: it still has items in it";
const UNLISTED: &str = "its content could not be read";
const UNADDRESSABLE: &str = "kept: the name cannot be used";
const IS_LINK: &str = "kept: it is a link";
const UNCHECKED: &str = "kept: it could not be checked";
const PAGE_STOPPED: &str = "The page stopped sending.";
const NOT_AS_PLANNED: &str = "The file did not arrive as planned.";
const CHANGED: &str = "The file changed while it was read.";
const SHORT: &str = "saved, but shorter than listed: it may have changed while it was read";
const TOO_MANY: &str = "A download can hold at most 50,000 items. Download subfolders separately.";
const EXISTS: &str = "skipped: it exists already";
const APPEARED: &str = "skipped: it appeared after the check";
const NAME: &str = "skipped: the name cannot be used";
const LINK: &str = "skipped: links are not copied";
const SPECIAL: &str = "skipped: it is not a file or folder";
const UNREADABLE: &str = "skipped: it could not be read";

/// Times that tests shorten.
#[derive(Clone, Copy)]
pub(super) struct Timing {
    /// A web upload without a request gives its slot back.
    pub(super) slot_idle: Duration,
    /// And is cancelled after this.
    pub(super) page_idle: Duration,
    /// The same for a request that brings nothing.
    pub(super) body_idle: Duration,
    /// How long a plan waits for its answer.
    pub(super) review: Duration,
}
impl Default for Timing {
    fn default() -> Self {
        Self {
            slot_idle: Duration::from_secs(5),
            page_idle: Duration::from_secs(60),
            body_idle: IDLE,
            review: Duration::from_secs(10 * 60),
        }
    }
}

pub(crate) enum TransferSpec {
    /// The bytes come through [`Manager::receive`].
    Upload {
        folder: String,
        entries: Vec<PlannedEntry>,
    },
    #[cfg_attr(not(feature = "desktop"), allow(dead_code))] // The window's.
    UploadLocal {
        folder: String,
        roots: Vec<PathBuf>,
    },
    /// Without `to` the browser fetches it with a ticket. With it, one selected
    /// file is written to that path, and anything else into that folder.
    Download {
        paths: Vec<String>,
        to: Option<PathBuf>,
    },
    Delete {
        paths: Vec<String>,
    },
    Permissions {
        paths: Vec<String>,
        files: u32,
        folders: u32,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) enum Choice {
    Replace,
    Skip,
    KeepBoth,
}
/// The answer to the conflicts of an upload: one for all, or for each path.
#[derive(Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Decision {
    #[serde(default)]
    pub all: Option<Choice>,
    #[serde(default)]
    pub files: HashMap<String, Choice>,
}

/// What is already where an upload wants to write.
#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Conflict {
    /// Relative to the folder of the upload.
    pub path: String,
    pub kind: EntryKind,
    pub size: u64,
    pub modified: Option<i64>,
    /// A file may replace a file. Anything else can be skipped or kept.
    pub replaceable: bool,
}
#[derive(Clone, Debug, Serialize)]
pub(crate) struct Skipped {
    pub path: String,
    pub reason: String,
}
#[derive(Clone, Debug, Serialize)]
pub(crate) struct ErrorView {
    pub error: String,
    pub code: &'static str,
}
impl From<&FileFailure> for ErrorView {
    fn from(failure: &FileFailure) -> Self {
        Self {
            error: failure.to_string(),
            code: failure.code(),
        }
    }
}
/// Of a delete or a permission change.
#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Review {
    pub ticket: String,
    pub digest: String,
    pub files: u64,
    pub folders: u64,
    pub links: u64,
    pub bytes: u64,
    pub sample: Vec<String>,
}
#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct TransferView {
    pub id: String,
    pub kind: &'static str,
    pub host_id: String,
    pub label: String,
    pub folder: String,
    pub state: &'static str,
    /// A web download that may fetch its ticket.
    pub ready: bool,
    pub files: (u64, u64),
    pub bytes: (u64, Option<u64>),
    pub rate: Option<u64>,
    pub remaining: Option<u64>,
    pub current: String,
    pub conflicts: Vec<Conflict>,
    pub conflicts_total: u64,
    pub free: Option<u64>,
    pub review: Option<Review>,
    pub skipped: Vec<Skipped>,
    pub skipped_total: u64,
    pub error: Option<ErrorView>,
    /// Partial files that "Remove partial file" can remove.
    pub leftover: Vec<String>,
    /// The only good copies of files: new content beside a damaged original, or
    /// over FTP an original that a replacement left aside. Never removed.
    pub kept: Vec<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum State {
    Checking,
    Review,
    Conflict,
    Queued,
    Waiting,
    Running,
    Done,
    Failed,
    Cancelled,
}
impl State {
    fn finished(self) -> bool {
        matches!(self, Self::Done | Self::Failed | Self::Cancelled)
    }
    fn name(self) -> &'static str {
        match self {
            Self::Checking => "checking",
            Self::Review => "review",
            Self::Conflict => "conflict",
            Self::Queued => "queued",
            Self::Waiting => "waiting",
            Self::Running => "running",
            Self::Done => "done",
            Self::Failed => "failed",
            Self::Cancelled => "cancelled",
        }
    }
}

/// One item of an upload.
struct Item {
    /// Relative, with `/`.
    path: String,
    folder: bool,
    size: u64,
    local: Option<PathBuf>,
}
#[derive(Clone, Copy, PartialEq, Eq)]
enum Status {
    Pending,
    Busy,
    Done,
}
enum Work {
    Upload {
        local: bool,
    },
    Save {
        to: PathBuf,
    },
    Ticket {
        name: String,
        tar: bool,
        length: Option<u64>,
    },
    Delete,
    /// With everything inside.
    Permissions {
        files: u32,
        folders: u32,
    },
}
impl Work {
    fn reviewed(&self) -> bool {
        matches!(self, Self::Delete | Self::Permissions { .. })
    }
    fn kind(&self) -> &'static str {
        match self {
            Self::Upload { .. } => "upload",
            Self::Save { .. } | Self::Ticket { .. } => "download",
            Self::Delete => "delete",
            Self::Permissions { .. } => "permissions",
        }
    }
}

struct Job {
    id: String,
    endpoint: Endpoint,
    target: Target,
    /// None: SFTP. The transfer stays on this server.
    server: Option<Server>,
    host: String,
    label: String,
    folder: String,
    work: Work,
    items: Vec<Item>,
    /// [`planned_paths`], made when a second name is looked for.
    taken: OnceLock<HashSet<String>>,
    /// Of a download: each path and what is there.
    selected: Vec<(String, Entry)>,
    /// Set once the transfer is over.
    stop: watch::Sender<bool>,
    /// Told of answers, requests and the end.
    wake: watch::Sender<()>,
    opening: tokio::sync::Mutex<()>,
    parallel: Semaphore,
    inner: Mutex<Inner>,
}
impl Job {
    fn ftp(&self) -> bool {
        self.server.is_some()
    }
    /// Files at the same time. FTP has one connection for each transfer.
    fn at_once(&self) -> usize {
        match self.server {
            Some(_) => 1,
            None => PER_TRANSFER,
        }
    }
}
struct Inner {
    state: State,
    conflicts: Vec<(usize, Conflict)>,
    choices: HashMap<usize, Choice>,
    status: Vec<Status>,
    /// Every item before this one is done, for good.
    done_before: usize,
    /// Where each folder of an upload is on the server.
    folders: HashMap<String, String>,
    prepared: bool,
    files: (u64, u64),
    bytes: u64,
    total: Option<u64>,
    current: String,
    free: Option<u64>,
    /// What waits for approval, and until when.
    review: Option<(Review, Instant)>,
    skipped: Vec<Skipped>,
    skipped_total: u64,
    error: Option<ErrorView>,
    leftover: Vec<String>,
    kept: Vec<String>,
    meters: Vec<Meter>,
    samples: VecDeque<(Instant, u64)>,
    session: Option<Arc<dyn Remote>>,
    /// Of an SFTP session: the credentials that it signed in with.
    signed_in: Option<String>,
    lease: Option<Lease>,
    slot: Option<OwnedSemaphorePermit>,
    /// The session is a process of the system engine.
    system: bool,
    /// One of the [`PROCESSES`], while a transfer moves over such a session.
    process: Option<OwnedSemaphorePermit>,
    /// Upload requests that are being read.
    open: usize,
    /// Tasks that use the session.
    working: usize,
}
impl Inner {
    fn new() -> Self {
        Self {
            state: State::Queued,
            conflicts: Vec::new(),
            choices: HashMap::new(),
            status: Vec::new(),
            done_before: 0,
            folders: HashMap::new(),
            prepared: false,
            files: (0, 0),
            bytes: 0,
            total: None,
            current: String::new(),
            free: None,
            review: None,
            skipped: Vec::new(),
            skipped_total: 0,
            error: None,
            leftover: Vec::new(),
            kept: Vec::new(),
            meters: Vec::new(),
            samples: VecDeque::new(),
            session: None,
            signed_in: None,
            lease: None,
            slot: None,
            system: false,
            process: None,
            open: 0,
            working: 0,
        }
    }
    /// What a finished transfer gives back.
    fn release(&mut self) -> impl Sized + use<> {
        (self.session.take(), self.lease.take(), self.process.take())
    }
    /// A transfer that only waits keeps no process of the system engine.
    fn pause(&mut self) {
        if self.process.take().is_some() {
            self.session = None;
        }
    }
    fn moved(&self) -> u64 {
        self.bytes + self.meters.iter().map(Meter::bytes).sum::<u64>()
    }
    fn left(&mut self) -> bool {
        while self.status.get(self.done_before) == Some(&Status::Done) {
            self.done_before += 1;
        }
        self.done_before < self.status.len()
    }
    fn skip(&mut self, path: &str, reason: impl Into<String>) {
        self.skipped_total += 1;
        if self.skipped.len() < SHOWN {
            self.skipped.push(Skipped {
                path: path.into(),
                reason: reason.into(),
            });
        }
    }
}

/// The rows, the slots and whom to tell.
pub(super) struct Registry {
    jobs: Mutex<Jobs>,
    slots: Arc<Semaphore>,
    processes: Arc<Semaphore>,
    version: watch::Sender<u64>,
    feed: Feed<()>,
    working: watch::Sender<usize>,
    timing: Timing,
}
#[derive(Default)]
struct Jobs {
    list: Vec<Arc<Job>>,
    stopped: bool,
    ticking: bool,
}
impl Registry {
    pub(super) fn new(timing: Timing) -> Self {
        Self {
            jobs: Mutex::default(),
            slots: Arc::new(Semaphore::new(RUNNING)),
            processes: Arc::new(Semaphore::new(PROCESSES)),
            version: watch::Sender::new(0),
            feed: Feed::new(1024),
            working: watch::Sender::new(0),
            timing,
        }
    }
    fn bump(&self) {
        self.version
            .send_modify(|version| *version = version.wrapping_add(1));
        self.feed.push((), 1);
    }
    fn find(&self, id: &str) -> Option<Arc<Job>> {
        lock(&self.jobs)
            .list
            .iter()
            .find(|job| job.id == id)
            .cloned()
    }
    /// Run now if a slot is free.
    fn start(&self, inner: &mut Inner) {
        match self.slots.clone().try_acquire_owned() {
            Ok(slot) => {
                inner.slot = Some(slot);
                inner.state = State::Running;
            }
            Err(_) => inner.state = State::Queued,
        }
    }
    /// End a transfer. Only the first end counts. What still runs is stopped
    /// and cleans up by itself.
    fn finish(&self, job: &Job, state: State, error: Option<&FileFailure>) {
        let release = {
            let mut inner = lock(&job.inner);
            if inner.state.finished() {
                return;
            }
            inner.state = state;
            // A kept copy has the more important message.
            if let Some(error) = error
                && inner.kept.is_empty()
            {
                inner.error = Some(error.into());
            }
            inner.current.clear();
            inner.review = None;
            inner.slot = None;
            for meter in &inner.meters {
                meter.cancel();
            }
            (inner.working == 0).then(|| inner.release())
        };
        drop(release);
        job.stop.send_replace(true);
        job.wake.send_replace(());
        self.bump();
    }
    fn fail(&self, job: &Job, failure: &FileFailure) {
        self.finish(job, State::Failed, Some(failure));
    }
}

/// A task that uses the session of a job. The last one of a finished job gives
/// the connection back.
struct Working {
    registry: Arc<Registry>,
    job: Arc<Job>,
}
impl Working {
    fn new(registry: &Arc<Registry>, job: &Arc<Job>) -> Self {
        lock(&job.inner).working += 1;
        registry.working.send_modify(|n| *n += 1);
        Self {
            registry: registry.clone(),
            job: job.clone(),
        }
    }
}
impl Drop for Working {
    fn drop(&mut self) {
        let release = {
            let mut inner = lock(&self.job.inner);
            inner.working = inner.working.saturating_sub(1);
            (inner.working == 0 && inner.state.finished()).then(|| inner.release())
        };
        drop(release);
        self.registry
            .working
            .send_modify(|n| *n = n.saturating_sub(1));
    }
}

/// The meter of one file, counted while it lives and, if it arrived, after.
struct Counted<'a> {
    job: &'a Job,
    meter: Meter,
    /// Only a file that arrived keeps its bytes in the total.
    arrived: bool,
}
impl<'a> Counted<'a> {
    fn new(job: &'a Job) -> Self {
        let meter = Meter::default();
        let mut inner = lock(&job.inner);
        if inner.state.finished() {
            meter.cancel();
        }
        inner.meters.push(meter.clone());
        drop(inner);
        Self {
            job,
            meter,
            arrived: false,
        }
    }
    fn done(mut self) {
        self.arrived = true;
    }
}
impl Drop for Counted<'_> {
    fn drop(&mut self) {
        let mut inner = lock(&self.job.inner);
        if self.arrived {
            inner.bytes += self.meter.bytes();
        }
        inner
            .meters
            .retain(|meter| !Arc::ptr_eq(&meter.0, &self.meter.0));
    }
}

async fn stopped(job: &Job) {
    let _ = job.stop.subscribe().wait_for(|stop| *stop).await;
}

/// Whether the whole transfer cannot go on.
fn fatal(failure: &FileFailure) -> bool {
    matches!(
        failure,
        FileFailure::DiskFull
            // Of an FTP connection. A refused sign-in is never repeated for
            // every file: servers lock accounts.
            | FileFailure::LoginRejected
            | FileFailure::PasswordRequired
            | FileFailure::PlainUnconfirmed
            | FileFailure::EncryptionRequired
            | FileFailure::EncryptionUnavailable
            | FileFailure::CertificateUntrusted(_)
            | FileFailure::CertificateChanged { .. }
            | FileFailure::Refused
            | FileFailure::Unreachable
            | FileFailure::Dns
            | FileFailure::Ssh(_)
            | FileFailure::Unfinished(_)
            | FileFailure::Timeout
    )
}
/// Worth one more try on a new session.
fn retryable(failure: &FileFailure) -> bool {
    matches!(
        failure,
        FileFailure::Timeout | FileFailure::Ssh(SshError::Closed | SshError::Timeout)
    )
}

/// FTP lost its connection, also in the middle of a change. Another one may
/// work, unless a complete copy or a set-aside original is on the server.
fn ftp_lost(job: &Job, failure: &FileFailure) -> bool {
    job.ftp()
        && (*failure == ftp::lost() || *failure == FileFailure::Unfinished(None))
        && lock(&job.inner).kept.is_empty()
}

/// Whether a local file may be sent once more. A lost connection leaves a write
/// unfinished, and sending the whole file again repairs that, unless a complete
/// copy was kept on the server.
fn resendable(job: &Job, failure: &FileFailure) -> bool {
    match failure {
        FileFailure::Unfinished(Some(SshError::Closed | SshError::Timeout)) => {
            lock(&job.inner).kept.is_empty()
        }
        failure => retryable(failure) || ftp_lost(job, failure),
    }
}

fn join(folder: &str, name: &str) -> String {
    format!("{}/{name}", folder.trim_end_matches('/'))
}
/// The folder of a path and the name in it.
fn split(path: &str) -> (&str, &str) {
    path.rsplit_once('/').unwrap_or(("", path))
}
fn relative(parent: &str, name: &str) -> String {
    match parent {
        "" => name.into(),
        parent => format!("{parent}/{name}"),
    }
}
fn depth(path: &str) -> usize {
    path.matches('/').count()
}

/// The entries of a plan as items. The first ones keep the positions that the
/// page knows. Folders that are only implied follow.
fn items(entries: Vec<PlannedEntry>, local: Vec<PathBuf>) -> Result<Vec<Item>> {
    tree::validate_plan(&entries)?;
    let mut folders = HashMap::new();
    for entry in &entries {
        let folder = entry.kind == EntryKind::Folder;
        if folders.insert(entry.path.clone(), folder).is_some() {
            return Err(FileFailure::Unsupported(BAD_PLAN));
        }
    }
    let mut local = local.into_iter();
    let mut items: Vec<Item> = entries
        .into_iter()
        .map(|entry| Item {
            folder: entry.kind == EntryKind::Folder,
            size: match entry.kind {
                EntryKind::File => entry.size,
                _ => 0,
            },
            path: entry.path,
            local: local.next(),
        })
        .collect();
    let mut implied = Vec::new();
    for item in &items {
        let mut path = item.path.as_str();
        while let Some((parent, _)) = path.rsplit_once('/') {
            path = parent;
            match folders.get(parent) {
                Some(true) => break,
                Some(false) => return Err(FileFailure::Unsupported(BAD_PLAN)),
                None => {
                    folders.insert(parent.to_owned(), true);
                    implied.push(Item {
                        path: parent.to_owned(),
                        folder: true,
                        size: 0,
                        local: None,
                    });
                }
            }
        }
    }
    items.extend(implied);
    Ok(items)
}

/// The local files and folders of a desktop upload. Nothing here is a reason to
/// refuse the rest.
struct Gathered {
    entries: Vec<PlannedEntry>,
    local: Vec<PathBuf>,
    skipped: Vec<Skipped>,
}
fn gather(roots: Vec<PathBuf>) -> Result<Gathered> {
    let mut gathered = Gathered {
        entries: Vec::new(),
        local: Vec::new(),
        skipped: Vec::new(),
    };
    let mut seen = HashSet::new();
    let mut waiting: Vec<(PathBuf, String)> = roots
        .into_iter()
        .rev()
        .map(|root| (root, String::new()))
        .collect();
    while let Some((path, parent)) = waiting.pop() {
        let last = path.file_name().unwrap_or_default().to_string_lossy();
        let shown = relative(&parent, &tree::shown_name(last.as_bytes()).name);
        let mut skip = |reason: &str| {
            gathered.skipped.push(Skipped {
                path: shown.clone(),
                reason: reason.into(),
            })
        };
        let Some(name) = path.file_name().and_then(|name| name.to_str()) else {
            skip(NAME);
            continue;
        };
        let rel = relative(&parent, name);
        if !tree::valid_relative(&rel) {
            skip(NAME);
            continue;
        }
        let Ok(found) = std::fs::symlink_metadata(&path) else {
            skip(UNREADABLE);
            continue;
        };
        let kind = found.file_type();
        if kind.is_symlink() {
            skip(LINK);
            continue;
        }
        if !kind.is_file() && !kind.is_dir() {
            skip(SPECIAL);
            continue;
        }
        if !seen.insert(rel.clone()) {
            skip("skipped: another item has this name");
            continue;
        }
        if gathered.entries.len() >= tree::PLAN_CAP {
            return Err(FileFailure::Unsupported(
                "An upload can hold at most 50,000 items. Upload subfolders separately.",
            ));
        }
        if kind.is_dir() {
            match std::fs::read_dir(&path) {
                Ok(children) => {
                    let mut children: Vec<_> = children.flatten().map(|c| c.path()).collect();
                    children.sort();
                    waiting.extend(children.into_iter().rev().map(|c| (c, rel.clone())));
                }
                Err(_) => skip(UNREADABLE),
            }
        }
        gathered.entries.push(PlannedEntry {
            path: rel,
            kind: match kind.is_dir() {
                true => EntryKind::Folder,
                false => EntryKind::File,
            },
            size: if kind.is_file() { found.len() } else { 0 },
        });
        gathered.local.push(path);
    }
    Ok(gathered)
}

/// What an upload finds at its destination.
struct Checked {
    conflicts: Vec<(usize, Conflict)>,
    free: Option<u64>,
}
/// Look at every destination, level by level. Below a folder that does not
/// exist there is nothing to look at.
async fn check(remote: &dyn Remote, folder: &str, items: &[Item], ftp: bool) -> Result<Checked> {
    let mut levels: Vec<Vec<usize>> = Vec::new();
    for (index, item) in items.iter().enumerate() {
        let level = depth(&item.path);
        if levels.len() <= level {
            levels.resize_with(level + 1, Vec::new);
        }
        if let Some(list) = levels.get_mut(level) {
            list.push(index);
        }
    }
    let mut folders = HashSet::from([""]);
    let mut conflicts = Vec::new();
    for level in levels {
        let asked: Vec<(usize, String)> = level
            .into_iter()
            .filter_map(|index| {
                let item = items.get(index)?;
                folders
                    .contains(split(&item.path).0)
                    .then(|| (index, join(folder, &item.path)))
            })
            .collect();
        let found: Vec<_> = if ftp {
            listed_once(remote, asked).await?
        } else {
            stream::iter(asked)
                .map(|(index, path)| async move { (index, remote.stat(&path, false).await) })
                .buffered(CHECKS)
                .collect()
                .await
        };
        for (index, found) in found {
            let (Some(item), Some(mut there)) = (items.get(index), found?) else {
                continue;
            };
            if item.folder && there.kind == EntryKind::Folder {
                if placed(remote, &join(folder, &item.path), ftp).await? == Place::Same {
                    folders.insert(&item.path);
                    continue;
                }
                there.kind = EntryKind::Link;
            }
            conflicts.push((
                index,
                Conflict {
                    path: item.path.clone(),
                    kind: there.kind,
                    size: there.size,
                    modified: there.modified,
                    replaceable: !item.folder && there.kind == EntryKind::File,
                },
            ));
        }
    }
    conflicts.sort_by_key(|(index, _)| *index);
    // Only worth a warning, so a server that fails here is not one.
    let free = remote.space(folder).await.ok().flatten();
    Ok(Checked { conflicts, free })
}

/// What is at each of the paths, with every folder listed only once. A hidden
/// item is missed here, and the write itself still refuses to overwrite it.
async fn listed_once(
    remote: &dyn Remote,
    asked: Vec<(usize, String)>,
) -> Result<Vec<(usize, Result<Option<Entry>>)>> {
    let mut folders: HashMap<String, HashMap<String, Entry>> = HashMap::new();
    let mut found = Vec::with_capacity(asked.len());
    for (index, path) in asked {
        let (parent, name) = split(&path);
        let parent = if parent.is_empty() { "/" } else { parent };
        if !folders.contains_key(parent) {
            let rows = list(remote, parent).await.map_err(|e| match e {
                FileFailure::Unsupported(TOO_MANY) => FileFailure::Unsupported(TOO_FULL),
                e => e,
            })?;
            let rows = rows.into_iter().map(|row| (row.name.clone(), row));
            folders.insert(parent.to_owned(), rows.collect());
        }
        let there = folders.get(parent).and_then(|rows| rows.get(name));
        found.push((index, Ok(there.cloned())));
    }
    Ok(found)
}

/// What is at each selected path, links not followed. FTP lists the folders, and
/// only asks for what a listing does not show.
async fn stat_all(
    remote: &Arc<dyn Remote>,
    paths: Vec<String>,
    ftp: bool,
) -> Result<Vec<(String, Entry)>> {
    let found: Vec<_> = if ftp {
        let asked = paths.iter().cloned().enumerate().collect();
        let listed = listed_once(&**remote, asked).await?;
        let mut found = Vec::with_capacity(paths.len());
        for (path, (_, entry)) in paths.into_iter().zip(listed) {
            let entry = match entry? {
                Some(entry) => Some(entry),
                None => remote.stat(&path, false).await?,
            };
            found.push(Ok((path, entry.ok_or(FileFailure::NotFound)?)));
        }
        found
    } else {
        stream::iter(paths)
            .map(|path| {
                let remote = remote.clone();
                async move {
                    let entry = remote.stat(&path, false).await?;
                    Ok::<_, FileFailure>((path, entry.ok_or(FileFailure::NotFound)?))
                }
            })
            .buffered(CHECKS)
            .collect()
            .await
    };
    found.into_iter().collect()
}

/// FTP may show a link to a folder as a folder: one that the server calls by
/// another path is such a link. The folder above it must be canonical. Over SFTP
/// every folder is what it says.
async fn placed(remote: &dyn Remote, folder: &str, ftp: bool) -> Result<Place> {
    match ftp {
        true => remote.place(folder).await,
        false => Ok(Place::Same),
    }
}

/// A folder of a walk. None: it is a link, and nothing below it is looked at.
/// A folder that could not be checked is an error, and is not listed either.
async fn walked(remote: &dyn Remote, folder: &str, ftp: bool) -> Result<Option<Vec<Entry>>> {
    match placed(remote, folder, ftp).await? {
        Place::Same => list(remote, folder).await.map(Some),
        Place::Other => Ok(None),
        Place::Unknown => Err(FileFailure::Unsupported(UNCHECKED)),
    }
}

/// Leave an item and everything below it out.
fn skip_tree(inner: &mut Inner, items: &[Item], index: usize, reason: &str) {
    let Some(top) = items.get(index) else {
        return;
    };
    let below = format!("{}/", top.path);
    // Only a folder has anything below it, so a file needs no search.
    let looked = if top.folder {
        0..items.len()
    } else {
        index..index + 1
    };
    for at in looked {
        let Some(item) = items.get(at) else {
            continue;
        };
        if at != index && !item.path.starts_with(&below) {
            continue;
        }
        match inner.status.get_mut(at) {
            Some(status) if *status != Status::Done => *status = Status::Done,
            _ => continue,
        }
        if !item.folder {
            inner.files.1 = inner.files.1.saturating_sub(1);
            inner.total = inner.total.map(|total| total.saturating_sub(item.size));
        }
        if at == index || !item.folder {
            inner.skip(&item.path, reason);
        }
    }
}

/// A file or a folder could not be written. The others go on.
fn refused(inner: &mut Inner, items: &[Item], index: usize, failure: &FileFailure) {
    if inner.error.is_none() {
        inner.error = Some(failure.into());
    }
    skip_tree(inner, items, index, &failure.to_string());
}

/// Every path that an upload wants to write.
fn planned_paths(job: &Job) -> &HashSet<String> {
    job.taken.get_or_init(|| {
        job.items
            .iter()
            .map(|item| join(&job.folder, &item.path))
            .collect()
    })
}
/// The first free name beside `name`.
pub(super) async fn second_name(
    remote: &dyn Remote,
    folder: &str,
    name: &str,
    taken: &HashSet<String>,
) -> Result<String> {
    for number in 2..=COPIES {
        let path = copy_path(&join(folder, name), number)
            .map_err(|_| FileFailure::Unsupported("The second name is too long."))?;
        if !taken.contains(&path) && remote.stat(&path, false).await?.is_none() {
            return Ok(path);
        }
    }
    Err(FileFailure::Exists)
}

/// The body of an upload request, which must bring exactly the planned bytes.
struct Planned<R> {
    inner: R,
    left: u64,
    idle: Duration,
    waiting: Pin<Box<Sleep>>,
    problem: Option<Problem>,
}
#[derive(Clone, Copy, PartialEq, Eq)]
enum Problem {
    Stalled,
    Wrong,
}
impl<R> Planned<R> {
    fn new(inner: R, size: u64, idle: Duration) -> Self {
        Self {
            inner,
            left: size,
            idle,
            waiting: Box::pin(tokio::time::sleep(idle)),
            problem: None,
        }
    }
    fn wrong(&mut self, problem: Problem) -> Poll<io::Result<()>> {
        self.problem = Some(problem);
        Poll::Ready(Err(io::ErrorKind::InvalidData.into()))
    }
}
impl<R: AsyncRead + Unpin> AsyncRead for Planned<R> {
    fn poll_read(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        if let Some(problem) = self.problem {
            return self.wrong(problem);
        }
        let before = buf.filled().len();
        match Pin::new(&mut self.inner).poll_read(cx, buf) {
            Poll::Pending => match self.waiting.as_mut().poll(cx) {
                Poll::Ready(()) => self.wrong(Problem::Stalled),
                Poll::Pending => Poll::Pending,
            },
            Poll::Ready(Err(_)) => self.wrong(Problem::Wrong),
            Poll::Ready(Ok(())) => {
                let got = (buf.filled().len() - before) as u64;
                if got > self.left || (got == 0 && self.left > 0 && buf.remaining() > 0) {
                    return self.wrong(Problem::Wrong);
                }
                self.left -= got;
                let next = Instant::now() + self.idle;
                self.waiting.as_mut().reset(next);
                Poll::Ready(Ok(()))
            }
        }
    }
}

/// An upload request that is being read. Its item can be sent again unless it
/// was settled.
struct Request {
    registry: Arc<Registry>,
    job: Arc<Job>,
    index: usize,
}
impl Drop for Request {
    fn drop(&mut self) {
        {
            let mut inner = lock(&self.job.inner);
            inner.open = inner.open.saturating_sub(1);
            if let Some(status) = inner.status.get_mut(self.index)
                && *status == Status::Busy
            {
                *status = Status::Pending;
            }
        }
        self.job.wake.send_replace(());
        self.registry.bump();
    }
}

impl Manager {
    /// Plan a transfer. It starts at once unless it has conflicts or no slot.
    pub(crate) async fn transfer(
        &self,
        target: &Endpoint,
        spec: TransferSpec,
    ) -> Result<TransferView> {
        let server = self.cache.server(target).await?;
        let host = match self.cache.engine.store().get_host(&target.id).await {
            Ok(Some(host)) => host.name,
            _ => return Err(FileFailure::Ssh(SshError::HostChanged)),
        };
        let mut draft = Job {
            id: uuid::Uuid::new_v4().to_string(),
            target: Target::saved(target).map_err(FileFailure::Ssh)?,
            endpoint: target.clone(),
            parallel: Semaphore::new(server.as_ref().map_or(PER_TRANSFER, |_| 1)),
            server,
            host,
            label: String::new(),
            folder: String::new(),
            work: Work::Upload { local: false },
            items: Vec::new(),
            taken: OnceLock::new(),
            selected: Vec::new(),
            stop: watch::Sender::new(false),
            wake: watch::Sender::new(()),
            opening: Default::default(),
            inner: Mutex::new(Inner::new()),
        };
        let job = match spec {
            TransferSpec::Upload { folder, entries } => {
                let items = items(entries, Vec::new())?;
                self.plan_upload(draft, folder, items, Vec::new()).await?
            }
            TransferSpec::UploadLocal { folder, roots } => {
                let gathered = tokio::task::spawn_blocking(move || gather(roots))
                    .await
                    .map_err(|_| FileFailure::other("the local files could not be read"))??;
                draft.work = Work::Upload { local: true };
                let items = items(gathered.entries, gathered.local)?;
                self.plan_upload(draft, folder, items, gathered.skipped)
                    .await?
            }
            TransferSpec::Download { paths, to } => self.plan_download(draft, paths, to).await?,
            TransferSpec::Delete { paths } => {
                draft.work = Work::Delete;
                self.plan_review(draft, paths).await?
            }
            TransferSpec::Permissions {
                paths,
                files,
                folders,
            } => {
                if files > 0o7777 || folders > 0o7777 {
                    return Err(FileFailure::Unsupported(BAD_MODE));
                }
                draft.work = Work::Permissions { files, folders };
                self.plan_review(draft, paths).await?
            }
        };
        self.register(job)
    }

    /// The channel of a transfer, opened again if it is gone.
    async fn channel(&self, job: &Job, ask: Interaction) -> Result<Arc<dyn Remote>> {
        let _one = job.opening.lock().await;
        let (open, signed_in) = {
            let inner = lock(&job.inner);
            (inner.session.clone(), inner.signed_in.clone())
        };
        // Planning and "Remove partial file" may ask and are short. What moves
        // or changes files is silent and takes one of the processes.
        let moving = ask == Interaction::Silent;
        let engine = &self.cache.engine;
        if let Some(open) = open
            && !open.closed().await
            && match signed_in {
                Some(with) => engine.stamp(&job.target).await.ok() == Some(with),
                None => true,
            }
        {
            if moving && lock(&job.inner).system {
                self.process(job).await?;
            }
            return Ok(open);
        }
        if self.cache.server(&job.endpoint).await? != job.server {
            return Err(FileFailure::Unsupported(OTHER_SERVER));
        }
        if job.ftp() {
            let (server, remote) = self.cache.ftp(&job.endpoint).await?;
            if Some(server) != job.server {
                return Err(FileFailure::Unsupported(OTHER_SERVER));
            }
            let remote: Arc<dyn Remote> = Arc::new(remote);
            let old = lock(&job.inner).session.replace(remote.clone());
            drop(old);
            return Ok(remote);
        }
        let choice = engine.route(&job.target).await.map_err(FileFailure::Ssh)?;
        if moving && choice != EngineChoice::Builtin {
            self.process(job).await?;
        }
        let before = engine.stamp(&job.target).await.map_err(FileFailure::Ssh)?;
        let (remote, lease) = remote::open(engine, &job.endpoint, &job.target, choice, ask).await?;
        let signed_in = lease.as_ref().map_or(before, |l| l.stamp().to_owned());
        let remote: Arc<dyn Remote> = Arc::new(remote);
        let old = {
            let mut inner = lock(&job.inner);
            inner.system = choice != EngineChoice::Builtin;
            inner.signed_in = Some(signed_in);
            if lease.is_some() {
                inner.lease = lease;
            }
            inner.session.replace(remote.clone())
        };
        drop(old);
        Ok(remote)
    }

    /// Wait until this transfer may run a process of the system engine.
    async fn process(&self, job: &Job) -> Result<()> {
        {
            let inner = lock(&job.inner);
            // The clean-up of a finished transfer does not wait.
            if inner.process.is_some() || inner.state.finished() {
                return Ok(());
            }
        }
        let permit = tokio::select! {
            biased;
            () = stopped(job) => return Err(FileFailure::Cancelled),
            permit = self.transfers.processes.clone().acquire_owned() => permit,
        };
        lock(&job.inner).process = permit.ok();
        Ok(())
    }

    async fn plan_upload(
        &self,
        mut job: Job,
        folder: String,
        items: Vec<Item>,
        skipped: Vec<Skipped>,
    ) -> Result<Job> {
        if !valid_directory(&folder) {
            return Err(FileFailure::Unsupported(NOT_A_FOLDER));
        }
        let ask = Interaction::Ask(Purpose::Files);
        let remote = self.channel(&job, ask).await?;
        let folder = remote.resolve(&folder).await?;
        match remote.stat(&folder, true).await? {
            Some(there) if there.kind == EntryKind::Folder => {}
            Some(_) => return Err(FileFailure::Unsupported(NOT_A_FOLDER)),
            None => return Err(FileFailure::NotFound),
        }
        let checked = check(&*remote, &folder, &items, job.ftp()).await?;
        let mut tops = items.iter().filter(|item| depth(&item.path) == 0);
        job.label = match (tops.next(), tops.count()) {
            (Some(one), 0) => one.path.clone(),
            (Some(_), more) => format!("{} items", more + 1),
            (None, _) => "nothing".into(),
        };
        let files = items.iter().filter(|item| !item.folder);
        let inner = job.inner.get_mut().unwrap_or_else(|e| e.into_inner());
        // Only the connection is kept until the transfer runs.
        inner.session = None;
        inner.status = vec![Status::Pending; items.len()];
        inner.files.1 = files.clone().count() as u64;
        inner.total = Some(files.map(|item| item.size).sum());
        inner.free = checked.free;
        inner.conflicts = checked.conflicts;
        for skipped in skipped {
            inner.skip(&skipped.path, skipped.reason);
        }
        job.folder = folder;
        job.items = items;
        Ok(job)
    }

    async fn plan_download(
        &self,
        mut job: Job,
        paths: Vec<String>,
        to: Option<PathBuf>,
    ) -> Result<Job> {
        let mut seen = HashSet::new();
        let paths: Vec<String> = paths
            .into_iter()
            .map(|path| match path.trim_end_matches('/') {
                "" => path,
                trimmed => trimmed.to_owned(),
            })
            .filter(|path| seen.insert(path.clone()))
            .collect();
        // The whole server is no item.
        let usable = |path: &String| path != "/" && path.starts_with('/') && valid_directory(path);
        if paths.is_empty() || paths.len() > tree::PLAN_CAP || !paths.iter().all(usable) {
            return Err(FileFailure::Unsupported(BAD_PATHS));
        }
        let ask = Interaction::Ask(Purpose::Files);
        let remote = self.channel(&job, ask).await?;
        // FTP: a walk knows a link by its folder's other name, so the folders
        // above the selection are made canonical.
        let paths = if job.ftp() {
            let mut canonical = HashMap::new();
            let mut named = Vec::with_capacity(paths.len());
            for path in paths {
                let (parent, name) = split(&path);
                let parent = if parent.is_empty() { "/" } else { parent };
                if !canonical.contains_key(parent) {
                    canonical.insert(parent.to_owned(), remote.resolve(parent).await?);
                }
                let parent = canonical.get(parent).ok_or(FileFailure::NotFound)?;
                named.push(join(parent, name));
            }
            named
        } else {
            paths
        };
        let mut selected = stat_all(&remote, paths, job.ftp()).await?;
        // One selected link to a file downloads the file.
        if let [(path, entry)] = selected.as_mut_slice()
            && entry.kind == EntryKind::Link
            // FTP cannot resolve a link to a file, but follows it when reading.
            && let Ok(target) = remote.resolve(path).await
            && let Some(there) = remote.stat(&target, job.ftp()).await?
            && there.kind == EntryKind::File
        {
            *path = target;
            let name = std::mem::take(&mut entry.name);
            *entry = Entry { name, ..there };
        }
        let first = selected.first().map(|(path, _)| path.as_str());
        let parent = first.map(|path| split(path).0).unwrap_or_default();
        let (name, single) = match selected.as_slice() {
            [(_, one)] => (one.name.clone(), Some(one.clone())),
            _ => (split(parent).1.to_owned(), None),
        };
        let name = match tree::local_name(&name) {
            Some(_) => name,
            None => "files".into(),
        };
        job.folder = match parent {
            "" => "/".into(),
            parent => parent.into(),
        };
        job.label = match selected.len() {
            1 => name.clone(),
            count => format!("{count} items"),
        };
        let file = single.filter(|one| one.kind == EntryKind::File);
        let size = file.as_ref().map(|one| one.size);
        job.work = match to {
            Some(to) => Work::Save { to },
            None => Work::Ticket {
                name: match file {
                    Some(_) => name,
                    None => format!("{name}.tar"),
                },
                tar: file.is_none(),
                // A size of 0 may be a file that does not tell its size.
                length: size.filter(|size| *size > 0),
            },
        };
        let inner = job.inner.get_mut().unwrap_or_else(|e| e.into_inner());
        inner.session = None;
        inner.files.1 = u64::from(size.is_some());
        inner.total = size;
        job.selected = selected;
        Ok(job)
    }

    /// Look at what was selected. Only the folder of each item is made
    /// canonical, so that a selected link stays a link.
    async fn plan_review(&self, mut job: Job, paths: Vec<String>) -> Result<Job> {
        let named: Option<Vec<_>> = paths
            .iter()
            .map(|path| tree::item_path(path).filter(|_| valid_directory(path)))
            .collect();
        let named = named.ok_or(FileFailure::Unsupported(BAD_PATHS))?;
        if named.is_empty() || named.len() > tree::PLAN_CAP {
            return Err(FileFailure::Unsupported(BAD_PATHS));
        }
        let ask = Interaction::Ask(Purpose::Files);
        let remote = self.channel(&job, ask).await?;
        let home = remote.home().await?;
        let parents: HashSet<String> = named.iter().map(|(p, _)| (*p).to_owned()).collect();
        let resolved: Vec<_> = stream::iter(parents)
            .map(|parent| {
                let remote = remote.clone();
                async move {
                    let resolved = remote.resolve(&parent).await;
                    (parent, resolved)
                }
            })
            .buffer_unordered(CHECKS)
            .collect()
            .await;
        let mut canonical = HashMap::new();
        for (parent, resolved) in resolved {
            canonical.insert(parent, resolved?);
        }
        let mut chosen = Vec::new();
        for (parent, name) in &named {
            let parent = canonical.get(*parent).ok_or(FileFailure::NotFound)?;
            let path = join(parent, name);
            tree::refuse_protected(&path, &home)?;
            chosen.push(path);
        }
        // What lies inside another selected item goes with it.
        let all: HashSet<String> = chosen.iter().cloned().collect();
        let mut seen = HashSet::new();
        chosen.retain(|path| {
            let inside = path
                .match_indices('/')
                .any(|(at, _)| path.get(..at).is_some_and(|above| all.contains(above)));
            !inside && seen.insert(path.clone())
        });
        job.selected = stat_all(&remote, chosen, job.ftp()).await?;
        for (path, entry) in &mut job.selected {
            entry.name = split(path).1.into();
        }
        let first = job.selected.first();
        let parent = first.map_or("", |(path, _)| split(path).0);
        job.folder = match parent {
            "" => "/".into(),
            parent => parent.into(),
        };
        job.label = match job.selected.as_slice() {
            [(_, one)] => one.name.clone(),
            many => format!("{} items", many.len()),
        };
        Ok(job)
    }

    fn register(&self, job: Job) -> Result<TransferView> {
        let registry = &self.transfers;
        let job = Arc::new(job);
        {
            let mut jobs = lock(&registry.jobs);
            if jobs.stopped {
                return Err(FileFailure::Cancelled);
            }
            let state = |job: &Arc<Job>| lock(&job.inner).state;
            let conflicts = !lock(&job.inner).conflicts.is_empty();
            let undecided = jobs
                .list
                .iter()
                .filter(|job| state(job) == State::Conflict)
                .count();
            if conflicts && undecided >= UNDECIDED {
                return Err(FileFailure::Unsupported(UNDECIDED_FULL));
            }
            let waiting = |job: &&Arc<Job>| matches!(state(job), State::Checking | State::Review);
            if job.work.reviewed() && jobs.list.iter().filter(waiting).count() >= PLANS {
                return Err(FileFailure::Unsupported(PLANS_FULL));
            }
            while jobs.list.len() >= ROWS {
                let Some(old) = jobs.list.iter().position(|job| state(job).finished()) else {
                    return Err(FileFailure::Unsupported(ROWS_FULL));
                };
                jobs.list.remove(old);
            }
            let mut inner = lock(&job.inner);
            if conflicts {
                inner.state = State::Conflict;
            } else if job.work.reviewed() {
                inner.state = State::Checking;
            } else if !matches!(job.work, Work::Ticket { .. }) {
                registry.start(&mut inner);
            }
            drop(inner);
            jobs.list.push(job.clone());
        }
        // A web download waits for its ticket.
        if matches!(job.work, Work::Ticket { .. }) {
            tokio::spawn(self.clone().unfetched(job.clone()));
        } else {
            let working = Working::new(registry, &job);
            tokio::spawn(self.clone().drive(job.clone(), working));
        }
        registry.bump();
        self.tick();
        Ok(self.view_of(&job))
    }

    /// End a web download whose ticket the page could ask for and did not, for
    /// as long as a review lasts. It would keep its connection for ever.
    async fn unfetched(self, job: Arc<Job>) {
        let review = self.transfers.timing.review;
        let mut since = Instant::now();
        loop {
            tokio::select! {
                () = stopped(&job) => return,
                () = tokio::time::sleep(review / 10) => {}
            }
            let busy = web_downloads(&lock(&self.transfers.jobs).list);
            let state = lock(&job.inner).state;
            // A row behind other downloads is waited for, not forgotten.
            if state != State::Queued || busy >= WEB_DOWNLOADS {
                since = Instant::now();
            } else if since.elapsed() >= review {
                return self.transfers.finish(&job, State::Cancelled, None);
            }
        }
    }

    async fn drive(self, job: Arc<Job>, _working: Working) {
        let registry = &self.transfers;
        let mut wake = job.wake.subscribe();
        let review = tokio::time::sleep(registry.timing.review);
        tokio::pin!(review);
        while lock(&job.inner).state == State::Conflict {
            tokio::select! {
                _ = wake.changed() => {}
                () = &mut review => {
                    let expired = lock(&job.inner).state == State::Conflict;
                    if expired {
                        registry.fail(&job, &FileFailure::ReviewExpired);
                    }
                }
            }
        }
        self.tick();
        match &job.work {
            Work::Upload { local: false } => self.fed(&job).await,
            Work::Upload { local: true } => {
                if self.slot(&job).await && self.prepare(&job).await {
                    self.send_local(&job).await;
                    self.complete(&job);
                }
            }
            Work::Save { to } => {
                if self.slot(&job).await {
                    let saved = tokio::select! {
                        saved = self.save(&job, to) => saved,
                        () = stopped(&job) => return,
                    };
                    match saved {
                        Ok(()) => self.complete(&job),
                        Err(failure) => registry.fail(&job, &failure),
                    }
                }
            }
            Work::Ticket { .. } => {}
            Work::Delete | Work::Permissions { .. } => self.reviewed(&job).await,
        }
    }

    /// Walk the selection, wait for the approval, then do what was shown.
    async fn reviewed(&self, job: &Arc<Job>) {
        let registry = &self.transfers;
        let planned = tokio::select! {
            planned = self.walk(job) => planned,
            () = stopped(job) => return,
        };
        let plan = match planned {
            Ok(plan) => plan,
            Err(failure) => return registry.fail(job, &failure),
        };
        let mut wake = job.wake.subscribe();
        {
            let mut inner = lock(&job.inner);
            if inner.state.finished() {
                return;
            }
            inner.state = State::Review;
            inner.current.clear();
            let total = plan.batches.iter().map(|b| b.items.len() as u64).sum();
            inner.files = (0, total);
            let expires = Instant::now() + registry.timing.review;
            inner.review = Some((review(job, &plan), expires));
            inner.pause();
        }
        registry.bump();
        let expired = tokio::time::sleep(registry.timing.review);
        tokio::pin!(expired);
        while lock(&job.inner).state == State::Review {
            tokio::select! {
                _ = wake.changed() => {}
                () = &mut expired => {
                    if lock(&job.inner).state == State::Review {
                        registry.fail(job, &FileFailure::ReviewExpired);
                    }
                }
            }
        }
        if !self.slot(job).await {
            return;
        }
        self.tick();
        // The host must still be the one that was reviewed.
        let applied = match self.cache.server(&job.endpoint).await {
            Ok(server) if server == job.server => {
                match self.channel(job, Interaction::Silent).await {
                    Ok(remote) => apply(registry.clone(), job.clone(), remote, plan).await,
                    Err(failure) => Err(failure),
                }
            }
            Ok(_) => Err(FileFailure::Unsupported(OTHER_SERVER)),
            Err(failure) => Err(failure),
        };
        match applied {
            Ok(()) => self.complete(job),
            Err(failure) => registry.fail(job, &failure),
        }
    }

    /// Everything that is selected and below it, without following a link.
    async fn walk(&self, job: &Job) -> Result<Plan> {
        let remote = self.channel(job, Interaction::Silent).await?;
        let mut parents: HashMap<&str, Vec<Found>> = HashMap::new();
        let mut waiting = Vec::new();
        for (path, entry) in &job.selected {
            // Not shown by the server: it may be a link or a folder.
            if !entry.usable {
                lock(&job.inner).skip(path, UNADDRESSABLE);
                continue;
            }
            let parent = match split(path).0 {
                "" => "/",
                parent => parent,
            };
            parents.entry(parent).or_default().push(Found::of(entry));
            if entry.kind == EntryKind::Folder {
                waiting.push(path.clone());
            }
        }
        let mut count = job.selected.len();
        let mut batches: Vec<Batch> = parents
            .into_iter()
            .map(|(folder, items)| Batch {
                folder: folder.into(),
                items,
            })
            .collect();
        let mut reading = FuturesUnordered::new();
        loop {
            while reading.len() < FOLDERS
                && let Some(folder) = waiting.pop()
            {
                let remote = remote.clone();
                let ftp = job.ftp();
                reading.push(async move {
                    let listed = walked(&*remote, &folder, ftp).await;
                    // Asked here: it waits for the session, which the other
                    // reads only give up while they are polled.
                    let gone = listed.is_err() && remote.closed().await;
                    (folder, listed, gone)
                });
            }
            let Some((folder, listed, gone)) = reading.next().await else {
                break;
            };
            // Nothing may be sent for a folder that is left out: the server
            // would follow it, if it is a link.
            let left_out = match listed {
                Ok(Some(rows)) => Ok(rows),
                Ok(None) => Err(IS_LINK),
                Err(FileFailure::Unsupported(TOO_MANY)) => {
                    return Err(FileFailure::TooManyEntries);
                }
                Err(failure) if fatal(&failure) || gone => return Err(failure),
                // FTP: without entering it, a link cannot be told from a
                // folder. RMD refuses a link, so a delete still tries.
                Err(_) if job.ftp() && matches!(job.work, Work::Permissions { .. }) => {
                    Err(UNCHECKED)
                }
                Err(_) => {
                    lock(&job.inner).skip(&folder, UNLISTED);
                    continue;
                }
            };
            let rows = match left_out {
                Ok(rows) => rows,
                Err(reason) => {
                    let (parent, name) = split(&folder);
                    let parent = if parent.is_empty() { "/" } else { parent };
                    for batch in batches.iter_mut().filter(|b| b.folder == parent) {
                        batch.items.retain(|item| item.name != name);
                    }
                    count -= 1;
                    let mut inner = lock(&job.inner);
                    inner.files.1 = count as u64;
                    inner.skip(&folder, reason);
                    continue;
                }
            };
            let mut items = Vec::with_capacity(rows.len());
            for row in rows {
                if !row.usable {
                    lock(&job.inner).skip(&join(&folder, &row.name), UNADDRESSABLE);
                    continue;
                }
                count += 1;
                if row.kind == EntryKind::Folder {
                    waiting.push(join(&folder, &row.name));
                }
                items.push(Found::of(&row));
            }
            if count > PLANNED {
                return Err(FileFailure::TooManyEntries);
            }
            batches.push(Batch { folder, items });
            let mut inner = lock(&job.inner);
            inner.files.1 = count as u64;
            inner.current = folder_of(&batches);
        }
        Ok(Plan::new(batches))
    }

    /// Run a delete or a permission change as it was reviewed. The ticket is
    /// good once.
    pub(crate) fn approve(&self, id: &str, ticket: &str) -> Result<()> {
        let registry = &self.transfers;
        let job = registry.find(id).ok_or(FileFailure::NotFound)?;
        {
            let mut inner = lock(&job.inner);
            let expired = FileFailure::ReviewExpired.code();
            if inner.error.as_ref().is_some_and(|e| e.code == expired) {
                return Err(FileFailure::ReviewExpired);
            }
            if inner.state != State::Review {
                return Err(CLOSED);
            }
            let good = inner.review.as_ref().is_some_and(|(review, expires)| {
                review.ticket == ticket && Instant::now() < *expires
            });
            if !good {
                return Err(FileFailure::ReviewExpired);
            }
            inner.review = None;
            registry.start(&mut inner);
        }
        job.wake.send_replace(());
        registry.bump();
        Ok(())
    }

    /// Wait for a slot. False if the transfer ended first.
    async fn slot(&self, job: &Job) -> bool {
        let registry = &self.transfers;
        let queued = lock(&job.inner).state == State::Queued;
        if queued {
            let slot = tokio::select! {
                biased;
                () = stopped(job) => return false,
                slot = registry.slots.clone().acquire_owned() => slot,
            };
            let mut inner = lock(&job.inner);
            // An upload request may have taken one meanwhile.
            if inner.state == State::Queued {
                inner.slot = slot.ok();
                inner.state = State::Running;
            }
            drop(inner);
            registry.bump();
            self.tick();
        }
        !lock(&job.inner).state.finished()
    }

    /// Everything is sent: it failed if anything was refused.
    fn complete(&self, job: &Job) {
        let failed = lock(&job.inner).error.is_some();
        let state = if failed { State::Failed } else { State::Done };
        self.transfers.finish(job, state, None);
    }

    /// A web upload, which the page feeds.
    async fn fed(&self, job: &Arc<Job>) {
        let registry = &self.transfers;
        let timing = registry.timing;
        let mut wake = job.wake.subscribe();
        loop {
            if !self.slot(job).await {
                return;
            }
            let prepared = lock(&job.inner).prepared;
            if !prepared && !self.prepare(job).await {
                return;
            }
            loop {
                wake.borrow_and_update();
                let (state, open, left) = {
                    let mut inner = lock(&job.inner);
                    let left = inner.left();
                    (inner.state, inner.open, left)
                };
                if state.finished() {
                    return;
                }
                if !left && open == 0 {
                    return self.complete(job);
                }
                if state == State::Queued {
                    break;
                }
                if open > 0 {
                    let _ = wake.changed().await;
                    continue;
                }
                let patience = match state {
                    State::Running => timing.slot_idle,
                    _ => timing.page_idle.saturating_sub(timing.slot_idle),
                };
                if tokio::time::timeout(patience, wake.changed()).await.is_ok() {
                    continue;
                }
                let gone = {
                    let mut inner = lock(&job.inner);
                    match inner.state {
                        _ if inner.open > 0 => false,
                        State::Running => {
                            inner.state = State::Waiting;
                            inner.slot = None;
                            inner.pause();
                            false
                        }
                        state => state == State::Waiting,
                    }
                };
                registry.bump();
                if gone {
                    let why = FileFailure::Unsupported(PAGE_STOPPED);
                    return registry.finish(job, State::Cancelled, Some(&why));
                }
            }
        }
    }

    /// Create the folders of an upload, parents first.
    async fn prepare(&self, job: &Arc<Job>) -> bool {
        let mut folders: Vec<(usize, &Item)> = job
            .items
            .iter()
            .enumerate()
            .filter(|(_, item)| item.folder)
            .collect();
        folders.sort_by_key(|(_, item)| depth(&item.path));
        for (index, item) in folders {
            let (parent, name) = split(&item.path);
            let (parent, choice) = {
                let inner = lock(&job.inner);
                if inner.state.finished() {
                    return false;
                }
                if inner.status.get(index) == Some(&Status::Done) {
                    continue;
                }
                let parent = match parent {
                    "" => Some(job.folder.clone()),
                    parent => inner.folders.get(parent).cloned(),
                };
                (parent, inner.choices.get(&index).copied())
            };
            let Some(parent) = parent else {
                continue;
            };
            let made = async {
                let remote = self.channel(job, Interaction::Silent).await?;
                let mut path = join(&parent, name);
                if choice == Some(Choice::KeepBoth) {
                    path = second_name(&*remote, &parent, name, planned_paths(job)).await?;
                }
                match remote.mkdir(&path).await {
                    Ok(()) => Ok(Some(path)),
                    // An existing folder is merged, but never one behind a link.
                    Err(FileFailure::Exists) if choice.is_none() => {
                        let there = remote.stat(&path, false).await?;
                        let folder = there.is_some_and(|e| e.kind == EntryKind::Folder)
                            && placed(&*remote, &path, job.ftp()).await? == Place::Same;
                        Ok(folder.then_some(path))
                    }
                    Err(failure) => Err(failure),
                }
            }
            .await;
            let mut inner = lock(&job.inner);
            match made {
                Ok(Some(path)) => {
                    inner.folders.insert(item.path.clone(), path);
                    if let Some(status) = inner.status.get_mut(index) {
                        *status = Status::Done;
                    }
                }
                Ok(None) => skip_tree(&mut inner, &job.items, index, APPEARED),
                Err(failure) if fatal(&failure) => {
                    drop(inner);
                    self.transfers.fail(job, &failure);
                    return false;
                }
                Err(failure) => refused(&mut inner, &job.items, index, &failure),
            }
        }
        lock(&job.inner).prepared = true;
        job.wake.send_replace(());
        self.transfers.bump();
        true
    }

    /// Write one file of an upload. A temporary file that stays behind is
    /// removed, or listed. `used` is the path of an earlier attempt, which a
    /// retry keeps, and `earlier` is how that attempt failed.
    async fn put(
        &self,
        job: &Job,
        index: usize,
        source: &mut (dyn AsyncRead + Send + Unpin),
        mode: Option<u32>,
        used: &mut Option<String>,
        earlier: Option<&FileFailure>,
    ) -> Result<()> {
        let item = job.items.get(index).ok_or(CLOSED)?;
        let (parent, name) = split(&item.path);
        let (parent, choice) = {
            let mut inner = lock(&job.inner);
            inner.current.clone_from(&item.path);
            let parent = match parent {
                "" => Some(job.folder.clone()),
                parent => inner.folders.get(parent).cloned(),
            };
            (parent.ok_or(CLOSED)?, inner.choices.get(&index).copied())
        };
        let remote = self.channel(job, Interaction::Silent).await?;
        let mut path = join(&parent, name);
        let mut how = Publish::New { mode };
        match choice {
            Some(Choice::Replace) => how = Publish::Replace,
            Some(Choice::KeepBoth) if used.is_none() => {
                path = second_name(&*remote, &parent, name, planned_paths(job)).await?;
            }
            _ => {}
        }
        match used {
            Some(used) => path.clone_from(used),
            None => *used = Some(path.clone()),
        }
        // The connection may have gone after the new file got its name and
        // before the server's answer came. Then it is there in full.
        if how != Publish::Replace && matches!(earlier, Some(FileFailure::Unfinished(_))) {
            let there = remote.stat(&path, false).await?;
            if there.is_some_and(|e| e.kind == EntryKind::File && e.size == item.size) {
                lock(&job.inner).bytes += item.size;
                return Ok(());
            }
        }
        let counted = Counted::new(job);
        let mut source = Noted {
            inner: source,
            read: false,
        };
        let mut written = remote.write(&path, &mut source, how, &counted.meter).await;
        // It vanished since the check. Only an untouched source can be sent as a
        // new file: what was read of it is gone.
        if how == Publish::Replace
            && !source.read
            && written == Err(FileFailure::NotFound)
            && counted.meter.leftover().is_none()
        {
            let how = Publish::New { mode };
            written = remote.write(&path, &mut source, how, &counted.meter).await;
        }
        self.tidy(job, &counted.meter).await;
        match &written {
            Ok(()) => {
                counted.done();
                // The old file of a finished replacement that FTP could not remove.
                if let Some(old) = remote.leftover().filter(|left| left.ends_with(".bak")) {
                    let note = format!("saved; the old file stayed on the server as {old}");
                    lock(&job.inner).skip(&item.path, note);
                }
            }
            Err(failure @ FileFailure::Displaced(path)) => {
                let mut inner = lock(&job.inner);
                inner.error = Some(failure.into());
                inner.kept.push(path.clone());
            }
            Err(_) => {}
        }
        written
    }

    /// Deal with what a write could not remove.
    async fn tidy(&self, job: &Job, meter: &Meter) {
        let Some(left) = meter.leftover() else {
            return;
        };
        if left.complete {
            let mut inner = lock(&job.inner);
            inner.error = Some((&FileFailure::KeptCopy(left.path.clone())).into());
            inner.kept.push(left.path);
            return;
        }
        if left.disposable() {
            let removal = async {
                let remote = self.channel(job, Interaction::Silent).await?;
                remote.remove_partial(&left.path).await
            };
            if matches!(tokio::time::timeout(CLEANUP, removal).await, Ok(Ok(()))) {
                return;
            }
        }
        lock(&job.inner).leftover.push(left.path);
    }

    /// Note how one file ended.
    fn settle(&self, job: &Job, index: usize, written: Result<()>) {
        let mut inner = lock(&job.inner);
        match written {
            Ok(()) => {
                if let Some(status) = inner.status.get_mut(index) {
                    *status = Status::Done;
                }
                inner.files.0 += 1;
            }
            Err(_) if inner.state.finished() => {}
            Err(FileFailure::Exists) => skip_tree(&mut inner, &job.items, index, APPEARED),
            Err(failure) if fatal(&failure) => {
                drop(inner);
                self.transfers.fail(job, &failure);
                return;
            }
            Err(failure) => refused(&mut inner, &job.items, index, &failure),
        }
        drop(inner);
        self.transfers.bump();
    }

    /// The planned size of a file of an upload.
    pub(super) fn planned(&self, id: &str, index: usize) -> Option<u64> {
        let job = self.transfers.find(id)?;
        job.items
            .get(index)
            .filter(|item| !item.folder)
            .map(|item| item.size)
    }

    /// The bytes of one file of a web upload. A file that was skipped or has
    /// arrived is taken without reading it.
    pub(crate) async fn receive(
        &self,
        id: &str,
        index: usize,
        body: impl AsyncRead + Send + Unpin + 'static,
    ) -> Result<()> {
        let registry = &self.transfers;
        let job = registry.find(id).ok_or(FileFailure::NotFound)?;
        let size = {
            let mut inner = lock(&job.inner);
            if !matches!(job.work, Work::Upload { local: false }) || inner.state.finished() {
                return Err(CLOSED);
            }
            let item = job.items.get(index).filter(|item| !item.folder);
            let size = item.ok_or(CLOSED)?.size;
            match inner.status.get(index) {
                Some(Status::Done) => return Ok(()),
                Some(Status::Busy) => return Err(CLOSED),
                _ => {}
            }
            match inner.state {
                State::Running => {}
                State::Waiting => {
                    registry.start(&mut inner);
                    if inner.state == State::Queued {
                        drop(inner);
                        job.wake.send_replace(());
                        registry.bump();
                        return Err(FileFailure::Queued);
                    }
                }
                _ => return Err(FileFailure::Queued),
            }
            if let Some(status) = inner.status.get_mut(index) {
                *status = Status::Busy;
            }
            inner.open += 1;
            size
        };
        job.wake.send_replace(());
        registry.bump();
        self.tick();
        let request = Request {
            registry: registry.clone(),
            job: job.clone(),
            index,
        };
        let working = Working::new(registry, &job);
        let manager = self.clone();
        // A page that goes away must not stop the clean-up half way.
        let task = tokio::spawn(async move {
            let _working = working;
            manager.arrive(&request.job, index, size, body).await
        });
        task.await
            .map_err(|_| FileFailure::other("the upload stopped"))?
    }

    async fn arrive(
        &self,
        job: &Job,
        index: usize,
        size: u64,
        body: impl AsyncRead + Send + Unpin + 'static,
    ) -> Result<()> {
        let Ok(_turn) = job.parallel.acquire().await else {
            return Err(CLOSED);
        };
        let mut wake = job.wake.subscribe();
        loop {
            wake.borrow_and_update();
            {
                let inner = lock(&job.inner);
                if inner.state.finished() {
                    return Err(CLOSED);
                }
                if inner.prepared {
                    // Its folder may have been left out.
                    if inner.status.get(index) == Some(&Status::Done) {
                        return Ok(());
                    }
                    break;
                }
            }
            let _ = wake.changed().await;
        }
        let mut source = Planned::new(body, size, self.transfers.timing.body_idle);
        let written = self
            .put(job, index, &mut source, None, &mut None, None)
            .await;
        match (written, source.problem) {
            (Ok(()), _) => {
                self.settle(job, index, Ok(()));
                Ok(())
            }
            // Written in place: the original is damaged, whatever the reason.
            (Err(failure @ FileFailure::Unfinished(_)), _) => {
                self.settle(job, index, Err(failure.clone()));
                Err(failure)
            }
            (Err(_), Some(Problem::Stalled)) => {
                let why = FileFailure::Unsupported(PAGE_STOPPED);
                self.transfers.finish(job, State::Cancelled, Some(&why));
                Err(why)
            }
            // The page can send it again.
            (Err(_), Some(Problem::Wrong)) => Err(FileFailure::Unsupported(NOT_AS_PLANNED)),
            (Err(failure), None) => {
                self.settle(job, index, Err(failure.clone()));
                Err(failure)
            }
        }
    }

    async fn send_local(&self, job: &Arc<Job>) {
        let pending: Vec<usize> = {
            let inner = lock(&job.inner);
            (0..job.items.len())
                .filter(|index| inner.status.get(*index) == Some(&Status::Pending))
                .collect()
        };
        stream::iter(pending)
            .for_each_concurrent(job.at_once(), |index| async move {
                let Some(path) = job.items.get(index).and_then(|item| item.local.as_ref()) else {
                    return;
                };
                // How the first attempt failed, and where it wrote.
                let mut first = None;
                let mut used = None;
                loop {
                    if lock(&job.inner).state.finished() {
                        return;
                    }
                    let Some((mut file, mode)) = open_local(path).await else {
                        match first {
                            Some(failure @ FileFailure::Unfinished(_)) => {
                                self.settle(job, index, Err(failure));
                            }
                            _ => skip_tree(&mut lock(&job.inner), &job.items, index, UNREADABLE),
                        }
                        return;
                    };
                    let written = self
                        .put(job, index, &mut file, mode, &mut used, first.as_ref())
                        .await;
                    match written {
                        Err(failure) if first.is_none() && resendable(job, &failure) => {
                            first = Some(failure);
                        }
                        // That a write was cut matters more than why the retry
                        // could not repair it.
                        Err(second) => {
                            let failure = match first {
                                Some(first @ FileFailure::Unfinished(_))
                                    if !matches!(second, FileFailure::Unfinished(_)) =>
                                {
                                    first
                                }
                                _ => second,
                            };
                            return self.settle(job, index, Err(failure));
                        }
                        Ok(()) => return self.settle(job, index, Ok(())),
                    }
                }
            })
            .await;
    }

    /// A desktop download.
    async fn save(&self, job: &Arc<Job>, to: &Path) -> Result<()> {
        let remote = self.channel(job, Interaction::Silent).await?;
        if let [(path, entry)] = job.selected.as_slice()
            && entry.kind == EntryKind::File
        {
            // The save dialog has asked about replacing.
            return self.fetch(job, path, entry.size, to, true).await;
        }
        let local_failed = || FileFailure::other("the local folder could not be created");
        // What is selected goes into a new folder that nothing else is in.
        let single = match job.selected.as_slice() {
            [(path, entry)] if entry.kind == EntryKind::Folder => Some(path.clone()),
            _ => None,
        };
        let name = match single {
            Some(_) => job.label.as_str(),
            None => split(&job.folder).1,
        };
        let name = match tree::local_name(name) {
            Some(_) => name,
            None => "files",
        };
        let mut top = None;
        for name in tree::top_folder_names(name) {
            let path = to.join(name);
            match tokio::fs::create_dir(&path).await {
                Ok(()) => {
                    top = Some(path);
                    break;
                }
                Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {}
                Err(_) => return Err(local_failed()),
            }
        }
        let top = top.ok_or_else(local_failed)?;
        let mut folders = Vec::new();
        let mut items = Vec::new();
        match single {
            Some(path) => folders.push((path, top)),
            None => {
                for (path, entry) in &job.selected {
                    items.push((path.clone(), top.clone(), entry.clone()));
                }
            }
        }
        let mut files = Vec::new();
        let mut size = 0_u64;
        let mut count = 0;
        loop {
            while let Some((path, local, entry)) = items.pop() {
                count += 1;
                if count > tree::PLAN_CAP {
                    return Err(FileFailure::Unsupported(TOO_MANY));
                }
                let name = entry.usable.then(|| tree::local_name(&entry.name));
                let reason = match entry.kind {
                    _ if name.flatten().is_none() => NAME,
                    EntryKind::Link => LINK,
                    EntryKind::Other => SPECIAL,
                    EntryKind::File => {
                        size = size.saturating_add(entry.size);
                        files.push((path, entry.size, local.join(&entry.name)));
                        continue;
                    }
                    EntryKind::Folder => {
                        let local = local.join(&entry.name);
                        match tokio::fs::create_dir(&local).await {
                            Ok(()) => {
                                folders.push((path, local));
                                continue;
                            }
                            // Two names that differ only in case, for one.
                            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => EXISTS,
                            Err(_) => return Err(local_failed()),
                        }
                    }
                };
                lock(&job.inner).skip(&path, reason);
            }
            let Some((path, local)) = folders.pop() else {
                break;
            };
            match walked(&*remote, &path, job.ftp()).await {
                Ok(Some(rows)) => {
                    for entry in rows {
                        items.push((join(&path, &entry.name), local.clone(), entry));
                    }
                }
                Ok(None) => {
                    // Made just now, and still empty.
                    let _ = tokio::fs::remove_dir(&local).await;
                    lock(&job.inner).skip(&path, LINK);
                }
                Err(failure) if fatal(&failure) || remote.closed().await => return Err(failure),
                Err(_) => lock(&job.inner).skip(&path, UNREADABLE),
            }
        }
        {
            let mut inner = lock(&job.inner);
            inner.files.1 = files.len() as u64;
            inner.total = Some(size);
        }
        let done: Vec<Result<()>> = stream::iter(files)
            .map(|(path, listed, local)| async move {
                match self.fetch(job, &path, listed, &local, false).await {
                    Ok(()) => Ok(()),
                    Err(FileFailure::Exists) => {
                        lock(&job.inner).skip(&path, EXISTS);
                        Ok(())
                    }
                    Err(failure) if fatal(&failure) => {
                        self.transfers.fail(job, &failure);
                        Err(failure)
                    }
                    Err(failure) => {
                        let mut inner = lock(&job.inner);
                        inner.error.get_or_insert_with(|| (&failure).into());
                        inner.skip(&path, failure.to_string());
                        Ok(())
                    }
                }
            })
            .buffer_unordered(job.at_once())
            .collect()
            .await;
        done.into_iter().collect()
    }

    /// Download one file beside its destination and publish it there.
    async fn fetch(
        &self,
        job: &Job,
        path: &str,
        listed: u64,
        local: &Path,
        replace: bool,
    ) -> Result<()> {
        let local_failed = || FileFailure::other("the local file could not be written");
        let folder = local.parent().ok_or_else(local_failed)?;
        lock(&job.inner).current = path.into();
        let mut retried = false;
        loop {
            let remote = self.channel(job, Interaction::Silent).await?;
            let name = format!(".rs-termix-{}.part", uuid::Uuid::new_v4().simple());
            let part = Part(folder.join(name));
            let mut file = tokio::fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(&part.0)
                .await
                .map_err(|_| local_failed())?;
            let counted = Counted::new(job);
            let read = match remote.read(path, &mut file, &counted.meter).await {
                Ok(read) => read,
                Err(failure) if !retried && (retryable(&failure) || ftp_lost(job, &failure)) => {
                    retried = true;
                    continue;
                }
                Err(failure) => return Err(failure),
            };
            file.flush().await.map_err(|_| local_failed())?;
            drop(file);
            let to = local.to_owned();
            tokio::task::spawn_blocking(move || publish(&part, &to, replace))
                .await
                .map_err(|_| local_failed())?
                .map_err(|e| match e.kind() {
                    io::ErrorKind::AlreadyExists => FileFailure::Exists,
                    _ => local_failed(),
                })?;
            counted.done();
            let mut inner = lock(&job.inner);
            inner.files.0 += 1;
            // Saved, since some files tell a size they do not have, but said.
            if read < listed {
                inner.skip(path, SHORT);
            }
            return Ok(());
        }
    }

    /// The single-use link of a web download. It reserves one of the two places
    /// for as long as the link lives.
    pub(super) fn ticket(&self, id: &str, downloads: &Downloads) -> Result<String> {
        let job = self.transfers.find(id).ok_or(FileFailure::NotFound)?;
        let Work::Ticket { name, tar, length } = &job.work else {
            return Err(CLOSED);
        };
        let slot = {
            let jobs = lock(&self.transfers.jobs);
            let busy = web_downloads(&jobs.list);
            let mut inner = lock(&job.inner);
            if inner.state.finished() {
                return Err(CLOSED);
            }
            if inner.state != State::Queued || busy >= WEB_DOWNLOADS {
                return Err(FileFailure::Queued);
            }
            let slot = downloads.slot().ok_or(FileFailure::Queued)?;
            inner.state = State::Waiting;
            slot
        };
        let reservation = Reservation {
            registry: self.transfers.clone(),
            job: Some(job.clone()),
        };
        let manager = self.clone();
        let download = Download {
            access: Access::Terminal,
            name: name.clone(),
            content_type: match tar {
                true => "application/x-tar",
                false => "application/octet-stream",
            },
            length: *length,
            body: Box::new(move || Box::pin(manager.send(reservation))),
        };
        let ticket = downloads.issue(slot, download);
        self.transfers.bump();
        let ticket = ticket.ok_or(FileFailure::Queued)?;
        Ok(format!("/api/files/download/{ticket}"))
    }

    /// The body of a web download, once the browser asks for it.
    async fn send(self, mut reservation: Reservation) -> anyhow::Result<Body> {
        let job = reservation.job.take().ok_or(CLOSED)?;
        // From here on, a browser that goes away cancels the transfer.
        let watched = Watched {
            registry: self.transfers.clone(),
            job: job.clone(),
        };
        {
            let mut inner = lock(&job.inner);
            if inner.state.finished() {
                return Err(CLOSED.into());
            }
            inner.state = State::Running;
        }
        self.transfers.bump();
        self.tick();
        let working = Working::new(&self.transfers, &job);
        let opened = tokio::select! {
            opened = self.channel(&job, Interaction::Silent) => opened,
            () = stopped(&job) => Err(FileFailure::Cancelled),
        };
        let remote = match opened {
            Ok(remote) => remote,
            Err(failure) => {
                self.transfers.fail(&job, &failure);
                return Err(failure.into());
            }
        };
        let (reader, writer) = tokio::io::duplex(PIPE);
        let length = match job.work {
            Work::Ticket { length, .. } => length,
            _ => None,
        };
        let registry = self.transfers.clone();
        let produced = job.clone();
        let done = tokio::spawn(async move {
            let _working = working;
            let job = produced;
            let mut writer = writer;
            let result = tokio::select! {
                result = produce(&*remote, &job, &mut writer) => result,
                () = stopped(&job) => Err(FileFailure::Cancelled),
            };
            // Before the pipe closes, so that the row says why.
            if let Err(failure) = &result {
                registry.fail(&job, failure);
            }
            result
        });
        let feeding = Feeding {
            watched,
            reader,
            done: Some(done),
            sent: 0,
            length,
        };
        Ok(Body::from_stream(stream::unfold(
            Some(feeding),
            Feeding::next,
        )))
    }

    /// Stop a transfer and remove what it left half done.
    pub(crate) fn cancel(&self, id: &str) {
        if let Some(job) = self.transfers.find(id) {
            self.transfers.finish(&job, State::Cancelled, None);
        }
    }

    /// After a certificate was forgotten, the next step of each transfer to
    /// that server connects again and checks it.
    pub(super) fn forget_transfer_sessions(&self, address: &str, port: u16) {
        let jobs = lock(&self.transfers.jobs).list.clone();
        for job in jobs {
            let same = job
                .server
                .as_ref()
                .is_some_and(|s| s.protocol == Protocol::Ftps && s.port == port)
                && job.endpoint.address.eq_ignore_ascii_case(address);
            if same {
                let old = lock(&job.inner).session.take();
                drop(old);
            }
        }
    }

    /// The answer to the conflicts of an upload.
    pub(crate) fn decide(&self, id: &str, decision: Decision) -> Result<()> {
        let registry = &self.transfers;
        let job = registry.find(id).ok_or(FileFailure::NotFound)?;
        {
            let mut inner = lock(&job.inner);
            if inner.state != State::Conflict {
                return Err(CLOSED);
            }
            let mut choices = Vec::new();
            for (index, conflict) in &inner.conflicts {
                let own = decision.files.get(&conflict.path).copied();
                let choice = own
                    .or(decision.all)
                    .ok_or(FileFailure::Unsupported(EVERY_CONFLICT))?;
                let choice = match choice {
                    Choice::Replace if !conflict.replaceable => {
                        if own.is_some() {
                            return Err(FileFailure::Unsupported(NOT_REPLACEABLE));
                        }
                        Choice::Skip
                    }
                    choice => choice,
                };
                choices.push((*index, choice));
            }
            for (index, choice) in choices {
                match choice {
                    Choice::Skip => skip_tree(&mut inner, &job.items, index, EXISTS),
                    choice => {
                        inner.choices.insert(index, choice);
                    }
                }
            }
            inner.conflicts.clear();
            registry.start(&mut inner);
        }
        // The driver tells the progress: this may be a thread without a runtime.
        job.wake.send_replace(());
        registry.bump();
        Ok(())
    }

    /// Forget a finished row.
    pub(crate) fn clear(&self, id: &str) -> Result<TransferView> {
        let view = self.view(id)?;
        {
            let mut jobs = lock(&self.transfers.jobs);
            let at = jobs.list.iter().position(|job| job.id == id);
            let at = at.ok_or(FileFailure::NotFound)?;
            let finished = jobs
                .list
                .get(at)
                .is_some_and(|job| lock(&job.inner).state.finished());
            if !finished {
                return Err(FileFailure::Unsupported(NOT_FINISHED));
            }
            jobs.list.remove(at);
        }
        self.transfers.bump();
        Ok(view)
    }

    /// "Remove partial file", which may ask to sign in.
    pub(crate) async fn cleanup(&self, id: &str) -> Result<()> {
        let job = self.transfers.find(id).ok_or(FileFailure::NotFound)?;
        if !lock(&job.inner).state.finished() {
            return Err(FileFailure::Unsupported(NOT_FINISHED));
        }
        let paths = lock(&job.inner).leftover.clone();
        if paths.is_empty() {
            return Ok(());
        }
        let _working = Working::new(&self.transfers, &job);
        let ask = Interaction::Ask(Purpose::Files);
        let remote = self.channel(&job, ask).await?;
        let mut result = Ok(());
        for path in paths {
            match remote.remove_partial(&path).await {
                Ok(()) => lock(&job.inner).leftover.retain(|left| *left != path),
                Err(failure) => result = Err(failure),
            }
        }
        self.transfers.bump();
        result
    }

    pub(crate) fn view(&self, id: &str) -> Result<TransferView> {
        let job = self.transfers.find(id).ok_or(FileFailure::NotFound)?;
        Ok(self.view_of(&job))
    }

    fn view_of(&self, job: &Job) -> TransferView {
        let busy = web_downloads(&lock(&self.transfers.jobs).list);
        view(job, busy)
    }

    /// All rows, oldest first.
    pub(crate) fn list(&self) -> Vec<TransferView> {
        let jobs = lock(&self.transfers.jobs);
        let busy = web_downloads(&jobs.list);
        let mut room = LISTED;
        let mut rows: Vec<_> = jobs
            .list
            .iter()
            .rev()
            .map(|job| {
                let mut row = view(job, busy);
                row.conflicts.truncate(room);
                room -= row.conflicts.len();
                row.skipped.truncate(room);
                room -= row.skipped.len();
                row
            })
            .collect();
        rows.reverse();
        rows
    }

    /// Bumped when a row changes, at most 5 times a second for progress.
    #[cfg_attr(not(feature = "desktop"), allow(dead_code))] // The window's.
    pub(crate) fn changes(&self) -> watch::Receiver<u64> {
        self.transfers.version.subscribe()
    }
    /// The same for a stream. It ends when the runtime stops.
    pub(super) fn feed(&self) -> Reader<()> {
        self.transfers.feed.read(Some(u64::MAX))
    }

    #[cfg_attr(not(feature = "desktop"), allow(dead_code))]
    pub(crate) fn busy(&self) -> Vec<Busy> {
        let jobs = lock(&self.transfers.jobs);
        jobs.list
            .iter()
            .filter(|job| {
                let state = lock(&job.inner).state;
                !state.finished()
                    && !matches!(state, State::Conflict | State::Checking | State::Review)
                    // Nothing moves before the browser asks.
                    && !(state == State::Queued && matches!(job.work, Work::Ticket { .. }))
            })
            .map(|job| Busy {
                kind: "transfer",
                label: match job.work {
                    Work::Upload { .. } => format!("an upload to {}", job.host),
                    Work::Delete => format!("a delete on {}", job.host),
                    Work::Permissions { .. } => format!("a permission change on {}", job.host),
                    _ => format!("a download from {}", job.host),
                },
            })
            .collect()
    }

    /// Cancel everything and give the clean-up a moment.
    pub(super) async fn stop_transfers(&self) {
        let registry = &self.transfers;
        let jobs = {
            let mut jobs = lock(&registry.jobs);
            jobs.stopped = true;
            jobs.list.clone()
        };
        for job in &jobs {
            registry.finish(job, State::Cancelled, None);
        }
        let mut working = registry.working.subscribe();
        let _ = tokio::time::timeout(SHUTDOWN, working.wait_for(|n| *n == 0)).await;
        registry
            .feed
            .close(End::new("closed", "rs-termix is stopping."));
    }

    /// Tell the progress of what runs, until nothing does.
    fn tick(&self) {
        let registry = self.transfers.clone();
        if std::mem::replace(&mut lock(&registry.jobs).ticking, true) {
            return;
        }
        tokio::spawn(async move {
            loop {
                tokio::time::sleep(TICK).await;
                {
                    let mut jobs = lock(&registry.jobs);
                    let mut running = false;
                    for job in &jobs.list {
                        let mut inner = lock(&job.inner);
                        if inner.state != State::Running {
                            inner.samples.clear();
                            // The count of a walk moves too.
                            running |= inner.state == State::Checking;
                            continue;
                        }
                        running = true;
                        let sample = (Instant::now(), inner.moved());
                        inner.samples.push_back(sample);
                        while inner
                            .samples
                            .front()
                            .is_some_and(|(at, _)| at.elapsed() > RATE)
                        {
                            inner.samples.pop_front();
                        }
                    }
                    if !running {
                        jobs.ticking = false;
                        return;
                    }
                }
                registry.bump();
            }
        });
    }
}

fn web_downloads(jobs: &[Arc<Job>]) -> usize {
    jobs.iter()
        .filter(|job| {
            matches!(job.work, Work::Ticket { .. })
                && matches!(lock(&job.inner).state, State::Waiting | State::Running)
        })
        .count()
}

fn view(job: &Job, web_downloads: usize) -> TransferView {
    let inner = lock(&job.inner);
    let moved = inner.moved();
    let rate = match (inner.samples.front(), inner.samples.back()) {
        (Some((from, start)), Some((to, end))) if to.duration_since(*from) >= RATE_AFTER => {
            let seconds = to.duration_since(*from).as_secs_f64();
            Some((end.saturating_sub(*start) as f64 / seconds) as u64)
        }
        _ => None,
    };
    let remaining = match (rate, inner.total) {
        (Some(rate), Some(total)) if rate > 0 => Some(total.saturating_sub(moved) / rate),
        _ => None,
    };
    let ticketed = matches!(job.work, Work::Ticket { .. });
    TransferView {
        id: job.id.clone(),
        kind: job.work.kind(),
        host_id: job.endpoint.id.clone(),
        label: job.label.clone(),
        folder: job.folder.clone(),
        state: inner.state.name(),
        ready: ticketed && inner.state == State::Queued && web_downloads < WEB_DOWNLOADS,
        files: inner.files,
        bytes: (moved, inner.total),
        rate,
        remaining,
        current: inner.current.clone(),
        conflicts: inner
            .conflicts
            .iter()
            .take(SHOWN)
            .map(|(_, conflict)| conflict.clone())
            .collect(),
        conflicts_total: inner.conflicts.len() as u64,
        free: inner.free,
        review: inner.review.as_ref().map(|(review, _)| review.clone()),
        skipped: inner.skipped.clone(),
        skipped_total: inner.skipped_total,
        error: inner.error.clone(),
        leftover: inner.leftover.clone(),
        kept: inner.kept.clone(),
    }
}

/// Do the approved change folder by folder, the deepest first.
async fn apply(
    registry: Arc<Registry>,
    job: Arc<Job>,
    remote: Arc<dyn Remote>,
    plan: Plan,
) -> Result<()> {
    let mut batches = plan.batches.into_iter().peekable();
    while let Some(first) = batches.next() {
        let depth = first.depth();
        let mut level = vec![first];
        while let Some(next) = batches.next_if(|next| next.depth() == depth) {
            level.push(next);
        }
        let steps: Vec<_> = level
            .into_iter()
            .map(|batch| apply_batch(job.clone(), remote.clone(), batch))
            .collect();
        let mut done = stream::iter(steps).buffer_unordered(FOLDERS);
        // After a fatal failure nothing more is begun.
        while let Some(done) = done.next().await {
            done?;
        }
        registry.bump();
    }
    Ok(())
}

/// The items of one folder, which is looked at again directly before.
async fn apply_batch(job: Arc<Job>, remote: Arc<dyn Remote>, batch: Batch) -> Result<()> {
    if lock(&job.inner).state.finished() {
        return Ok(());
    }
    let folder = batch.folder;
    let ftp = job.ftp();
    // Its own name for the folder: over FTP nothing is assumed where it has none.
    let named = async {
        match ftp {
            true => Ok(remote.place(&folder).await? == Place::Same),
            false => Ok(remote.resolve(&folder).await? == folder),
        }
    };
    let (here, named) = tokio::join!(remote.stat(&folder, false), named);
    // FTP has no stat of many items: the folder is listed once more instead.
    let items: Vec<_> = if ftp {
        let listed = list(&*remote, &folder).await;
        let listed = listed.map(|rows| {
            let rows = rows.into_iter().filter(|row| row.usable);
            rows.map(|row| (row.name.clone(), row))
                .collect::<HashMap<_, _>>()
        });
        batch
            .items
            .into_iter()
            .map(|item| {
                let path = join(&folder, &item.name);
                let now = match &listed {
                    Ok(rows) => Ok(rows.get(&item.name).cloned()),
                    Err(failure) => Err(failure.clone()),
                };
                (item, path, now)
            })
            .collect()
    } else {
        let asked: Vec<_> = batch
            .items
            .into_iter()
            .map(|item| look_again(remote.clone(), join(&folder, &item.name), item))
            .collect();
        stream::iter(asked).buffered(CHECKS).collect().await
    };
    let unchanged = match (here, named) {
        (Ok(Some(here)), Ok(named)) => here.kind == EntryKind::Folder && named,
        (Err(failure), _) | (_, Err(failure)) if fatal(&failure) || remote.closed().await => {
            return Err(failure);
        }
        _ => false,
    };
    if !unchanged {
        let mut inner = lock(&job.inner);
        for (_, path, _) in &items {
            inner.skip(path, FOLDER_CHANGED);
        }
        return Ok(());
    }
    // Folders after the rest.
    let (folders, rest): (Vec<_>, Vec<_>) = items
        .into_iter()
        .partition(|(item, ..)| item.kind == EntryKind::Folder);
    for group in [rest, folders] {
        let steps: Vec<_> = group
            .into_iter()
            .map(|(item, path, now)| apply_item(job.clone(), remote.clone(), item, path, now))
            .collect();
        let mut done = stream::iter(steps).buffer_unordered(CHECKS);
        while let Some(done) = done.next().await {
            done?;
        }
    }
    Ok(())
}

/// What is at the path of a planned item now.
async fn look_again(
    remote: Arc<dyn Remote>,
    path: String,
    item: Found,
) -> (Found, String, Result<Option<Entry>>) {
    let now = remote.stat(&path, false).await;
    (item, path, now)
}

/// Remove one item or change its permissions, if it is still what was reviewed.
async fn apply_item(
    job: Arc<Job>,
    remote: Arc<dyn Remote>,
    item: Found,
    path: String,
    now: Result<Option<Entry>>,
) -> Result<()> {
    let mode = match (&job.work, item.kind) {
        (Work::Delete, _) => None,
        (Work::Permissions { files, .. }, EntryKind::File) => Some(*files),
        (Work::Permissions { folders, .. }, EntryKind::Folder) => Some(*folders),
        // Links and other entries are never touched.
        _ => return Ok(()),
    };
    {
        let mut inner = lock(&job.inner);
        if inner.state.finished() {
            return Ok(());
        }
        inner.current.clone_from(&path);
    }
    let changed = match now {
        Ok(Some(now)) if !item.still(&now) => {
            lock(&job.inner).skip(&path, ITEM_CHANGED);
            return Ok(());
        }
        Ok(Some(_)) => match mode {
            Some(mode) => {
                // FTP: since the review the folder may have become a link that
                // is still listed as a folder. SITE CHMOD would follow it.
                let changed = match item.kind {
                    EntryKind::Folder => remote.chmod_folder(&path, mode).await,
                    _ => remote.chmod_listed(&path, mode).await.map(|()| Place::Same),
                };
                match changed {
                    Ok(Place::Same) => Ok(()),
                    Ok(Place::Other) => {
                        lock(&job.inner).skip(&path, IS_LINK);
                        return Ok(());
                    }
                    Ok(Place::Unknown) => {
                        lock(&job.inner).skip(&path, UNCHECKED);
                        return Ok(());
                    }
                    Err(failure) => Err(failure),
                }
            }
            None if item.kind == EntryKind::Folder => remote.remove_folder(&path).await,
            None => remote.remove_file(&path).await,
        },
        // Already gone.
        Ok(None) => Err(FileFailure::NotFound),
        Err(failure) => Err(failure),
    };
    match changed {
        Ok(()) => lock(&job.inner).files.0 += 1,
        Err(FileFailure::NotFound) if mode.is_none() => lock(&job.inner).files.0 += 1,
        Err(FileFailure::NotEmpty) => lock(&job.inner).skip(&path, STILL_USED),
        Err(failure) if fatal(&failure) || remote.closed().await => return Err(failure),
        Err(failure) => {
            let mut inner = lock(&job.inner);
            inner.error.get_or_insert_with(|| (&failure).into());
            inner.skip(&path, failure.to_string());
        }
    }
    Ok(())
}

/// The folder that was read last, for the progress of a walk.
fn folder_of(batches: &[Batch]) -> String {
    batches.last().map(|b| b.folder.clone()).unwrap_or_default()
}

/// What the user is shown, and the ticket that stands for exactly that.
fn review(job: &Job, plan: &Plan) -> Review {
    let what = match job.work {
        Work::Permissions { files, folders } => format!("permissions {files:o} {folders:o}"),
        _ => "delete".into(),
    };
    // The selection first, then what is in it.
    let selected = job.selected.iter().map(|(path, _)| path.clone());
    let chosen: HashSet<&str> = job.selected.iter().map(|(path, _)| path.as_str()).collect();
    let inside = plan
        .batches
        .iter()
        .flat_map(|batch| batch.items.iter().map(|i| join(&batch.folder, &i.name)))
        .filter(|path| !chosen.contains(path.as_str()));
    Review {
        ticket: uuid::Uuid::new_v4().simple().to_string(),
        digest: plan.digest(&what),
        files: plan.files,
        folders: plan.folders,
        links: plan.links,
        bytes: plan.bytes,
        sample: selected.chain(inside).take(SAMPLE).collect(),
    }
}

/// A local file to send, and its permission bits.
async fn open_local(path: &Path) -> Option<(tokio::fs::File, Option<u32>)> {
    // Looked at again, so that nothing is followed that became a link.
    let found = tokio::fs::symlink_metadata(path).await.ok()?;
    if !found.is_file() {
        return None;
    }
    #[cfg(unix)]
    let mode = {
        use std::os::unix::fs::PermissionsExt;
        Some(found.permissions().mode() & 0o777)
    };
    #[cfg(not(unix))]
    let mode = None;
    Some((tokio::fs::File::open(path).await.ok()?, mode))
}

/// A partial local file, removed unless it was renamed away.
struct Part(PathBuf);
impl Drop for Part {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}
/// Move a complete file to its destination. Without `replace`, nothing that is
/// there is touched, links included.
fn publish(part: &Part, to: &Path, replace: bool) -> io::Result<()> {
    if replace {
        return std::fs::rename(&part.0, to);
    }
    match std::fs::hard_link(&part.0, to) {
        Ok(()) => Ok(()),
        Err(e) if e.kind() == io::ErrorKind::AlreadyExists => Err(e),
        // A file system without hard links.
        Err(_) => {
            let mut from = std::fs::File::open(&part.0)?;
            let mut into = std::fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(to)?;
            std::io::copy(&mut from, &mut into)
                .map(drop)
                .inspect_err(|_| drop(std::fs::remove_file(to)))
        }
    }
}

/// The entries of a folder.
async fn list(remote: &dyn Remote, path: &str) -> Result<Vec<Entry>> {
    let mut collector = Collector::default();
    let mut full = false;
    let listed = remote
        .list(path, &mut |rows| {
            if collector.add(rows) {
                return Ok(());
            }
            full = true;
            Err(FileFailure::Cancelled)
        })
        .await;
    if full {
        return Err(FileFailure::Unsupported(TOO_MANY));
    }
    listed?;
    let snapshot = collector.finish();
    let mut entries = Vec::new();
    let mut cursor = None;
    loop {
        let page = snapshot.page(cursor.as_deref())?;
        entries.extend_from_slice(page.entries);
        match page.cursor {
            Some(next) => cursor = Some(next),
            None => return Ok(entries),
        }
    }
}

/// A place among the web downloads until the browser asks for the file. An
/// unused ticket gives it back.
struct Reservation {
    registry: Arc<Registry>,
    job: Option<Arc<Job>>,
}
impl Drop for Reservation {
    fn drop(&mut self) {
        if let Some(job) = self.job.take() {
            let mut inner = lock(&job.inner);
            if inner.state == State::Waiting {
                inner.state = State::Queued;
                drop(inner);
                self.registry.bump();
            }
        }
    }
}
/// Cancels a web download that the browser gave up.
struct Watched {
    registry: Arc<Registry>,
    job: Arc<Job>,
}
impl Drop for Watched {
    fn drop(&mut self) {
        // No effect on one that has ended.
        self.registry.finish(&self.job, State::Cancelled, None);
    }
}

/// What the browser reads. The fields are dropped in this order, so that the
/// row says cancelled before the source notices.
struct Feeding {
    watched: Watched,
    reader: DuplexStream,
    done: Option<JoinHandle<Result<()>>>,
    sent: u64,
    length: Option<u64>,
}
impl Feeding {
    async fn next(state: Option<Self>) -> Option<(io::Result<Bytes>, Option<Self>)> {
        let mut this = state?;
        let mut block = vec![0; 32 * 1024];
        let read = this.reader.read(&mut block).await;
        let count = *read.as_ref().unwrap_or(&0);
        block.truncate(count);
        this.sent += count as u64;
        // With a length, the browser may not ask again after the last byte.
        let last = count == 0 || this.length.is_some_and(|length| this.sent >= length);
        if !last {
            return Some((Ok(block.into()), Some(this)));
        }
        let ok = match this.done.take() {
            Some(done) => matches!(done.await, Ok(Ok(()))),
            None => false,
        };
        if !ok || read.is_err() {
            // The row knows why. An error breaks the connection.
            let why = FileFailure::other("the download could not be completed");
            this.watched.registry.fail(&this.watched.job, &why);
            return Some((Err(io::Error::other("The download failed")), None));
        }
        {
            let mut inner = lock(&this.watched.job.inner);
            inner.files.0 = inner.files.1;
        }
        this.watched
            .registry
            .finish(&this.watched.job, State::Done, None);
        (count > 0).then(|| (Ok(block.into()), None))
    }
}

/// Takes no more than the announced length.
struct Capped<'a> {
    inner: &'a mut DuplexStream,
    left: Option<u64>,
    over: bool,
}
impl AsyncWrite for Capped<'_> {
    fn poll_write(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        data: &[u8],
    ) -> Poll<io::Result<usize>> {
        if self.left.is_some_and(|left| data.len() as u64 > left) {
            self.over = true;
            return Poll::Ready(Err(io::ErrorKind::FileTooLarge.into()));
        }
        let written = ready!(Pin::new(&mut *self.inner).poll_write(cx, data))?;
        self.left = self.left.map(|left| left - written as u64);
        Poll::Ready(Ok(written))
    }
    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut *self.inner).poll_flush(cx)
    }
    fn poll_shutdown(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut *self.inner).poll_shutdown(cx)
    }
}

/// A source that says whether anything was asked of it.
struct Noted<'a> {
    inner: &'a mut (dyn AsyncRead + Send + Unpin),
    read: bool,
}
impl AsyncRead for Noted<'_> {
    fn poll_read(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buffer: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        self.read = true;
        Pin::new(&mut *self.inner).poll_read(cx, buffer)
    }
}

/// Write the file or the archive of a web download into the pipe.
async fn produce(remote: &dyn Remote, job: &Job, out: &mut DuplexStream) -> Result<()> {
    let broken = |_| FileFailure::other("the download could not be sent");
    let Work::Ticket { tar, length, .. } = job.work else {
        return Err(CLOSED);
    };
    if !tar {
        let (path, _) = job.selected.first().ok_or(FileFailure::NotFound)?;
        lock(&job.inner).current.clone_from(path);
        let mut sink = Capped {
            inner: out,
            left: length,
            over: false,
        };
        let counted = Counted::new(job);
        let read = remote.read(path, &mut sink, &counted.meter).await;
        let short = |n: &u64| length.is_some_and(|length| length != *n);
        if sink.over || read.as_ref().is_ok_and(short) {
            return Err(FileFailure::Unsupported(CHANGED));
        }
        read?;
        counted.done();
        return sink.shutdown().await.map_err(broken);
    }
    let mut tar = TarWriter::new(out);
    // The next item is the last one.
    let mut waiting: Vec<(String, String, Entry)> = job
        .selected
        .iter()
        .rev()
        .map(|(path, entry)| (path.clone(), entry.name.clone(), entry.clone()))
        .collect();
    let mut count = 0;
    while let Some((path, name, entry)) = waiting.pop() {
        count += 1;
        if count > tree::PLAN_CAP {
            return Err(FileFailure::Unsupported(TOO_MANY));
        }
        if !entry.usable {
            tar.note(&name, NAME);
            lock(&job.inner).skip(&name, NAME);
            continue;
        }
        let meta = Meta {
            mode: entry.mode,
            modified: entry.modified,
        };
        match entry.kind {
            EntryKind::Folder => {
                let listed = walked(remote, &path, job.ftp()).await;
                if matches!(listed, Ok(None)) {
                    tar.note(&name, LINK);
                    lock(&job.inner).skip(&name, LINK);
                    continue;
                }
                tar.folder(&name, meta).await.map_err(broken)?;
                match listed {
                    Ok(rows) => waiting.extend(
                        rows.into_iter()
                            .flatten()
                            .rev()
                            .map(|row| (join(&path, &row.name), relative(&name, &row.name), row)),
                    ),
                    Err(failure) if fatal(&failure) || remote.closed().await => {
                        return Err(failure);
                    }
                    Err(_) => {
                        tar.note(&name, UNREADABLE);
                        lock(&job.inner).skip(&name, UNREADABLE);
                    }
                }
            }
            EntryKind::File => {
                {
                    let mut inner = lock(&job.inner);
                    inner.files.1 += 1;
                    inner.current.clone_from(&name);
                    inner.total = None;
                }
                let Some(mut file) = tar.file(&name, meta, entry.size).map_err(broken)? else {
                    lock(&job.inner).skip(&name, NAME);
                    continue;
                };
                let counted = Counted::new(job);
                let read = remote.read(&path, &mut file, &counted.meter).await;
                if let Err(failure) = &read
                    && (fatal(failure) || remote.closed().await)
                {
                    return Err(failure.clone());
                }
                file.end(read.is_err()).await.map_err(broken)?;
                if read.is_ok() {
                    counted.done();
                }
                let mut inner = lock(&job.inner);
                match read {
                    Ok(_) => inner.files.0 += 1,
                    Err(_) => inner.skip(&name, UNREADABLE),
                }
            }
            EntryKind::Link => match remote.readlink(&path).await {
                Ok(Some(target)) => tar.link(&name, &target, meta).await.map_err(broken)?,
                // FTP does not tell where a link points.
                Ok(None) => {
                    tar.note(&name, LINK);
                    lock(&job.inner).skip(&name, LINK);
                }
                Err(_) => {
                    tar.note(&name, UNREADABLE);
                    lock(&job.inner).skip(&name, UNREADABLE);
                }
            },
            EntryKind::Other => {
                tar.note(&name, SPECIAL);
                lock(&job.inner).skip(&name, SPECIAL);
            }
        }
    }
    let out = tar.finish().await.map_err(broken)?;
    out.shutdown().await.map_err(broken)
}

#[cfg(test)]
mod tests {
    use super::{super::Abilities, super::remote::Call, super::remote::Rows, *};
    use crate::ssh::{
        AuthPreference,
        testing::{Account, Lab, Server, options},
    };

    /// A server without posix-rename whose original goes away while the data is
    /// stored: the copy over it then finds nothing.
    struct Vanishing(Mutex<Vec<(Publish, usize)>>);
    impl Remote for Vanishing {
        fn closed(&self) -> Pin<Box<dyn Future<Output = bool> + Send + '_>> {
            Box::pin(std::future::ready(false))
        }
        fn write<'a>(
            &'a self,
            _: &'a str,
            source: &'a mut (dyn AsyncRead + Send + Unpin),
            how: Publish,
            _: &'a Meter,
        ) -> Call<'a, ()> {
            Box::pin(async move {
                let mut data = Vec::new();
                source.read_to_end(&mut data).await.unwrap();
                lock(&self.0).push((how, data.len()));
                match how {
                    Publish::Replace => Err(FileFailure::NotFound),
                    Publish::New { .. } => Ok(()),
                }
            })
        }
        fn can(&self) -> Abilities {
            unimplemented!()
        }
        fn home(&self) -> Call<'_, String> {
            unimplemented!()
        }
        fn resolve<'a>(&'a self, _: &'a str) -> Call<'a, String> {
            unimplemented!()
        }
        fn readlink<'a>(&'a self, _: &'a str) -> Call<'a, Option<String>> {
            unimplemented!()
        }
        fn list<'a>(&'a self, _: &'a str, _: Rows<'a>) -> Call<'a, ()> {
            unimplemented!()
        }
        fn stat<'a>(&'a self, _: &'a str, _: bool) -> Call<'a, Option<Entry>> {
            unimplemented!()
        }
        fn space<'a>(&'a self, _: &'a str) -> Call<'a, Option<u64>> {
            unimplemented!()
        }
        fn mkdir<'a>(&'a self, _: &'a str) -> Call<'a, ()> {
            unimplemented!()
        }
        fn rename<'a>(&'a self, _: &'a str, _: &'a str, _: bool) -> Call<'a, ()> {
            unimplemented!()
        }
        fn remove_file<'a>(&'a self, _: &'a str) -> Call<'a, ()> {
            unimplemented!()
        }
        fn remove_folder<'a>(&'a self, _: &'a str) -> Call<'a, ()> {
            unimplemented!()
        }
        fn chmod<'a>(&'a self, _: &'a str, _: u32) -> Call<'a, ()> {
            unimplemented!()
        }
        fn remove_partial<'a>(&'a self, _: &'a str) -> Call<'a, ()> {
            unimplemented!()
        }
        fn read<'a>(
            &'a self,
            _: &'a str,
            _: &'a mut (dyn AsyncWrite + Send + Unpin),
            _: &'a Meter,
        ) -> Call<'a, u64> {
            unimplemented!()
        }
    }

    /// An upload of one file that waits for the answer to its conflict.
    async fn waiting() -> (Server, Lab, Manager, Arc<Job>, String) {
        let server = Server::start(Account {
            open: true,
            ..Account::default()
        })
        .await;
        let lab = Lab::new(options()).await;
        let host = lab.trusted(&server).await;
        std::fs::write(server.root().join("f"), "old").unwrap();
        let manager = Manager::new(lab.engine.clone());
        let spec = TransferSpec::Upload {
            folder: "/".into(),
            entries: vec![PlannedEntry {
                path: "f".into(),
                kind: EntryKind::File,
                size: 4,
            }],
        };
        let view = manager.transfer(&Endpoint::from(&host), spec).await;
        let job = manager.transfers.find(&view.unwrap().id).unwrap();
        (server, lab, manager, job, host.id)
    }

    #[tokio::test]
    async fn a_source_that_was_read_is_not_sent_again_as_a_new_file() {
        let (_server, _lab, manager, job, _) = waiting().await;
        let remote = Arc::new(Vanishing(Mutex::default()));
        {
            let mut inner = lock(&job.inner);
            inner.session = Some(remote.clone());
            inner.choices.insert(0, Choice::Replace);
        }
        let mut source = &b"data"[..];
        let written = manager
            .put(&job, 0, &mut source, None, &mut None, None)
            .await;
        assert_eq!(written, Err(FileFailure::NotFound));
        assert_eq!(*lock(&remote.0), [(Publish::Replace, 4)]);
    }

    #[tokio::test]
    async fn two_processes_of_the_system_engine_move_files_at_a_time() {
        let (_server, lab, manager, job, host) = waiting().await;
        lab.engine
            .set_preferences(&host, AuthPreference::Auto, EngineChoice::System)
            .await
            .unwrap();
        let processes = manager.transfers.processes.clone();
        let taken = processes.clone().acquire_many_owned(2).await.unwrap();
        let limit = Duration::from_millis(300);
        let opening = manager.channel(&job, Interaction::Silent);
        assert!(tokio::time::timeout(limit, opening).await.is_err());
        // A cancel ends the wait.
        let (opened, ()) = tokio::join!(manager.channel(&job, Interaction::Silent), async {
            tokio::time::sleep(limit).await;
            manager.cancel(&job.id);
        });
        assert_eq!(opened.err(), Some(FileFailure::Cancelled));
        drop(taken);
        assert_eq!(processes.available_permits(), 2);
    }
}
