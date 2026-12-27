use super::*;
use crate::ssh::{Engine as Ssh, Interaction, Target};
#[cfg(test)]
use crate::ssh::{Purpose, SshError};
use futures_util::{StreamExt, stream};
use remote::{Active, Cache, LINGER, Remote, Server};
use rs_termix_core::{Endpoint, FileEndpoint, FileProtocol};
use serde::{Deserialize, Serialize};
use sftp::Sftp;
use std::{
    collections::{HashMap, HashSet},
    sync::{
        Arc, Mutex, MutexGuard,
        atomic::{AtomicU64, Ordering},
    },
    time::Duration,
};
// The window names some of these; the web build does not.
#[cfg_attr(not(feature = "desktop"), allow(unused_imports))]
pub(crate) use text::{DESKTOP_LIMIT, Draft, Encoding, Newline, Saved, TextFile};
use tokio::{io::AsyncWrite, sync::watch};
use transfer::Conflict as Taken;
use tree::{Collector, Snapshot};
use zeroize::Zeroizing;
mod archive;
mod failure;
mod ftp;
mod http;
mod remote;
mod sftp;
mod text;
mod tls;
mod transfer;
mod tree;
pub(crate) use failure::FileFailure;
use failure::{Certificate, Reason};
pub(crate) use remote::Hold;
#[cfg_attr(not(feature = "desktop"), allow(unused_imports))] // The window's.
pub(crate) use transfer::{Choice, Decision, TransferSpec, TransferView};
pub(crate) type Result<T, E = FileFailure> = std::result::Result<T, E>;
/// Longest silence tolerated from a server before an operation is abandoned.
const IDLE: Duration = Duration::from_secs(60);
/// A sink that takes nothing for this long ends the transfer.
const STALL: Duration = Duration::from_secs(10 * 60);
/// For removing the temporary file of an interrupted replacement.
const CLEANUP: Duration = Duration::from_secs(20);
/// Items that are looked at together for a move.
const TOGETHER: usize = 64;
/// Renames and permission changes that run together.
const RENAMES: usize = 8;
const BAD_ITEM: &str = "This item cannot be renamed or moved.";
const BAD_ITEMS: &str = "Choose between 1 and 50,000 items.";
const BAD_MODE: &str = "Permissions are a number from 0 to 7777 in octal.";
const NOT_A_FOLDER: &str = "The destination is not a folder.";
const INTO_ITSELF: &str = "An item cannot be moved into itself.";
const NEVER_REPLACED: &str = "Folders and links are never replaced.";
const BAD_ENDPOINT: &str =
    "Use a port from 1 to 65535, and a username and password without control characters.";
const NOT_FTPS: &str = "This host does not use FTPS.";
const OTHER_PIN: &str = "Another certificate is already trusted for this server. Forget it first.";
const NOT_PINNED: &str = "That is not the trusted certificate of this server.";

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub(crate) enum Protocol {
    Sftp,
    Ftps,
    Ftp,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub(crate) enum EntryKind {
    File,
    Folder,
    Link,
    Other,
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Entry {
    /// As the server has it if it is usable, so it may hold characters that turn
    /// the text direction. Whoever shows it has to deal with those.
    pub name: String,
    pub kind: EntryKind,
    pub size: u64,
    /// Seconds since 1970.
    pub modified: Option<i64>,
    /// The permission bits, without the type.
    pub mode: Option<u32>,
    pub owner: Option<(u32, u32)>,
    /// A link whose target is a folder.
    pub link_folder: bool,
    /// False: the name cannot be addressed. Shown in a cleaned form, no actions.
    pub usable: bool,
}
/// One item of an upload, relative to its folder.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct PlannedEntry {
    pub path: String,
    pub kind: EntryKind,
    pub size: u64,
}

/// How a written file reaches its destination.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Publish {
    /// Never over something that exists. Without a mode: 0644.
    New { mode: Option<u32> },
    /// Over an existing regular file, whose owner and mode are kept.
    Replace,
}

/// What a session can do.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Abilities {
    pub chmod: bool,
    pub links: bool,
    pub exclusive_create: bool,
    pub space: bool,
}

/// A temporary file that is still on the server.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Leftover {
    pub path: String,
    /// The server refused to remove it. If not, the session was lost, and
    /// another one can try.
    pub refused: bool,
    /// It holds the whole new content, and the original is damaged. Never remove
    /// it unasked: it is the only good copy on the server.
    pub complete: bool,
}
impl Leftover {
    /// Whether it may be removed without asking the user.
    pub(crate) fn disposable(&self) -> bool {
        !self.refused && !self.complete
    }
}

/// Progress and cancellation of one transfer. Clones share both.
#[derive(Clone, Default)]
pub(crate) struct Meter(Arc<Progress>);
#[derive(Default)]
struct Progress {
    bytes: AtomicU64,
    cancelled: watch::Sender<bool>,
    leftover: Mutex<Option<Leftover>>,
}
impl Meter {
    /// Bytes that the sink took or the server confirmed.
    pub(crate) fn bytes(&self) -> u64 {
        self.0.bytes.load(Ordering::Relaxed)
    }
    fn add(&self, bytes: usize) {
        self.0.bytes.fetch_add(bytes as u64, Ordering::Relaxed);
    }
    /// The operation still cleans up before it returns.
    pub(crate) fn cancel(&self) {
        self.0.cancelled.send_replace(true);
    }
    fn is_cancelled(&self) -> bool {
        *self.0.cancelled.borrow()
    }
    async fn cancelled(&self) {
        // The sender lives as long as `self`.
        let _ = self.0.cancelled.subscribe().wait_for(|on| *on).await;
    }
    /// What the last write could not remove, whether it failed or not. After a
    /// dropped write this is only final once its cleanup has run.
    pub(crate) fn leftover(&self) -> Option<Leftover> {
        lock(&self.0.leftover).clone()
    }
    fn set_leftover(&self, leftover: Option<Leftover>) {
        *lock(&self.0.leftover) = leftover;
    }
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(|e| e.into_inner())
}

pub(super) fn routes() -> Router<App> {
    let limit = || DefaultBodyLimit::max(16 * 1024 * 1024);
    Router::new()
        .route("/api/bookmarks", post(bookmarks).layer(limit()))
        .merge(http::routes())
}

/// One request of a Files tab.
pub(crate) enum Op {
    /// The home folder and a first folder to show.
    Open {
        path: Option<String>,
    },
    /// Without a cursor the folder is read again.
    List {
        path: String,
        cursor: Option<String>,
    },
    Stat {
        path: String,
    },
    Mkdir {
        path: String,
    },
    /// A new empty file.
    Create {
        path: String,
    },
    /// Never over something unless `replace` is what is there now.
    Rename {
        from: String,
        to: String,
        replace: Option<Seen>,
    },
    /// Into `folder`. Nothing moves until every conflict is answered.
    Move {
        paths: Vec<String>,
        folder: String,
        decisions: HashMap<String, MoveChoice>,
    },
    /// Of the named items only.
    Chmod {
        paths: Vec<String>,
        mode: u32,
    },
    ReadText {
        path: String,
        limit: usize,
    },
    SaveText {
        draft: Draft,
        limit: usize,
    },
    /// Choose how Files reaches this host. What is left out stays as it was.
    Endpoint {
        protocol: Protocol,
        port: Option<u16>,
        username: Option<String>,
        /// Kept in memory for this run only.
        password: Option<Zeroizing<String>>,
        /// True: FTP without encryption was confirmed for this address and port.
        accept_plain: Option<bool>,
    },
    /// Trust the certificate that the server showed, on this device.
    TrustCertificate {
        sha256: String,
    },
    ForgetCertificate {
        sha256: String,
    },
}
/// A file as the user was shown it, to be replaced.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Seen {
    pub size: u64,
    pub modified: Option<i64>,
}
#[derive(Clone, Copy, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) enum Word {
    Skip,
    KeepBoth,
}
/// The answer to one conflict of a move.
#[derive(Clone, Copy, Debug, Deserialize)]
#[serde(untagged)]
pub(crate) enum MoveChoice {
    Word(Word),
    Replace(Seen),
}
#[derive(Debug, Serialize)]
pub(crate) struct Moved {
    pub moved: Vec<Move>,
    /// With these, nothing was moved. `path` is the item that was to be moved.
    pub conflicts: Vec<Taken>,
    pub failed: Vec<Failure>,
}
#[derive(Debug, Serialize)]
pub(crate) struct Move {
    pub from: String,
    pub to: String,
}
#[derive(Debug, Serialize)]
pub(crate) struct Changed {
    pub changed: Vec<String>,
    pub failed: Vec<Failure>,
}
/// One item that could not be moved or changed.
#[derive(Debug, Serialize)]
pub(crate) struct Failure {
    pub path: String,
    pub error: String,
    pub code: &'static str,
}
impl Failure {
    fn new(path: &str, failure: &FileFailure) -> Self {
        Self {
            path: path.into(),
            error: failure.to_string(),
            code: failure.code(),
        }
    }
}
#[derive(Debug, Serialize)]
#[serde(untagged)]
pub(crate) enum Reply {
    Listing(Listing),
    Item(Item),
    /// A rename whose target exists. Nothing was changed.
    Taken(Item),
    Moved(Moved),
    Changed(Changed),
    Text(Box<TextFile>),
    Saved(Saved),
    Endpoint(Connection),
    /// Nothing to say.
    Done {},
}
/// How Files reaches a host.
#[derive(Debug, Serialize)]
pub(crate) struct Connection {
    pub protocol: Protocol,
    pub port: u16,
    /// Empty: the username of the host.
    pub username: String,
}
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Listing {
    pub protocol: Protocol,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub home: Option<String>,
    pub path: String,
    pub entries: Vec<Entry>,
    /// For the next page. None on the last one.
    pub cursor: Option<String>,
    pub total: usize,
    /// Entries whose name cannot be used.
    pub hidden: usize,
    /// Only the first 100,000 entries were read.
    pub truncated: bool,
    pub abilities: Abilities,
}
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Item {
    #[serde(flatten)]
    pub entry: Entry,
    /// Of a link, as it is stored.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub target: Option<String>,
}

#[derive(Clone)]
pub(crate) struct Manager {
    cache: Arc<Cache>,
    transfers: Arc<transfer::Registry>,
}
impl Manager {
    pub(crate) fn new(engine: Ssh) -> Self {
        Self::lingering(engine, LINGER)
    }
    fn lingering(engine: Ssh, linger: Duration) -> Self {
        Self {
            cache: Arc::new(Cache::new(engine, linger)),
            transfers: Arc::new(transfer::Registry::new(Default::default())),
        }
    }

    /// Keep the session of this host until the guard is dropped. Connects
    /// nothing by itself.
    pub(crate) fn hold(&self, target: &Endpoint) -> Hold {
        self.cache.hold(target)
    }

    /// Both runtimes call this when they stop.
    pub(crate) async fn shutdown(&self) {
        self.stop_transfers().await;
        self.cache.stop();
    }

    pub(crate) async fn call(&self, target: &Endpoint, op: Op) -> Result<Reply> {
        let protocol = self.cache.protocol(target).await?;
        let op = match op {
            Op::Endpoint {
                protocol,
                port,
                username,
                password,
                accept_plain,
            } => {
                let chosen = self.choose(target, protocol, port, username, password, accept_plain);
                return chosen.await.map(Reply::Endpoint);
            }
            Op::TrustCertificate { sha256 } => return self.trust(target, &sha256).await,
            Op::ForgetCertificate { sha256 } => return self.forget(target, &sha256).await,
            op => op,
        };
        let active = self.cache.enter(target)?;
        match op {
            // Handled above.
            Op::Endpoint { .. } | Op::TrustCertificate { .. } | Op::ForgetCertificate { .. } => {
                Err(FileFailure::Cancelled)
            }
            Op::Open { path } => self.read_folder(&active, protocol, path, true).await,
            Op::List { path, cursor: None } => {
                self.read_folder(&active, protocol, Some(path), false).await
            }
            Op::List {
                path,
                cursor: Some(cursor),
            } => self.page(&active, protocol, path, &cursor).await,
            Op::Stat { path } => {
                let item = self
                    .cache
                    .reading(&active, |remote| item(remote, path.clone()))
                    .await?;
                Ok(Reply::Item(item))
            }
            Op::Mkdir { path } => {
                let remote = self.cache.session(&active).await?;
                remote.mkdir(&path).await?;
                Ok(Reply::Item(made(&*remote, &path, EntryKind::Folder).await))
            }
            Op::Create { path } => {
                let remote = self.cache.session(&active).await?;
                let meter = Meter::default();
                let mut empty: &[u8] = &[];
                let how = Publish::New { mode: None };
                let written = remote.write(&path, &mut empty, how, &meter).await;
                self.after_write(&active, &*remote, &meter, written)?;
                Ok(Reply::Item(made(&*remote, &path, EntryKind::File).await))
            }
            Op::Rename { from, to, replace } => self.rename(&active, from, to, replace).await,
            Op::Move {
                paths,
                folder,
                decisions,
            } => {
                let moved = self.move_items(&active, paths, folder, decisions).await?;
                Ok(Reply::Moved(moved))
            }
            Op::Chmod { paths, mode } => {
                let changed = self.chmod(&active, paths, mode).await?;
                Ok(Reply::Changed(changed))
            }
            Op::ReadText { path, limit } => {
                let file = self.read_text(&active, path, limit).await?;
                Ok(Reply::Text(Box::new(file)))
            }
            Op::SaveText { draft, limit } => {
                let saved = self.save_text(&active, draft, limit).await?;
                Ok(Reply::Saved(saved))
            }
        }
    }

    /// How Files is set to reach this host, as `Op::Endpoint` answers it. None:
    /// SFTP, or it cannot be read. Never a secret.
    pub(crate) async fn stored(&self, target: &Endpoint) -> Option<Connection> {
        let chosen = self.cache.chosen(target).await.ok()??;
        Some(Connection {
            protocol: Server::of(target, &chosen).protocol,
            port: chosen.port,
            username: chosen.username,
        })
    }

    async fn choose(
        &self,
        target: &Endpoint,
        protocol: Protocol,
        port: Option<u16>,
        username: Option<String>,
        password: Option<Zeroizing<String>>,
        accept_plain: Option<bool>,
    ) -> Result<Connection> {
        let store = self.cache.engine.store();
        let saving = |_| FileFailure::other("the file connection could not be saved");
        let old = self.cache.chosen(target).await?;
        let protocol = match protocol {
            Protocol::Sftp => {
                store
                    .set_file_endpoint(target, None)
                    .await
                    .map_err(saving)?;
                self.cache.forget_passwords(target, None);
                self.cache.drop_session(target)?;
                return Ok(Connection {
                    protocol,
                    port: target.port,
                    username: String::new(),
                });
            }
            Protocol::Ftps => FileProtocol::Ftps,
            Protocol::Ftp => FileProtocol::Ftp,
        };
        let port = port.or(old.as_ref().map(|old| old.port)).unwrap_or(21);
        let username = username
            .or(old.as_ref().map(|old| old.username.clone()))
            .unwrap_or_default();
        let printable =
            |text: &str, limit| text.len() <= limit && !text.chars().any(char::is_control);
        if port == 0
            || !printable(&username, 256)
            || !password.as_ref().is_none_or(|p| printable(p, 4096))
        {
            return Err(FileFailure::Unsupported(BAD_ENDPOINT));
        }
        // Consent is for one address and port. A new address removed the row.
        let plain_accepted = accept_plain.unwrap_or_else(|| {
            old.as_ref()
                .is_some_and(|old| old.plain_accepted && old.port == port)
        });
        let value = FileEndpoint {
            protocol,
            port,
            username,
            plain_accepted,
        };
        store
            .set_file_endpoint(target, Some(&value))
            .await
            .map_err(saving)?;
        let server = Server::of(target, &value);
        self.cache.forget_passwords(target, Some(&server));
        if let Some(password) = password {
            self.cache.set_password(target, &server, password);
        }
        self.cache.drop_session(target)?;
        Ok(Connection {
            protocol: server.protocol,
            port,
            username: value.username,
        })
    }

    async fn trust(&self, target: &Endpoint, sha256: &str) -> Result<Reply> {
        let server = self.cache.server(target).await?;
        let server = server.filter(|server| server.protocol == Protocol::Ftps);
        let server = server.ok_or(FileFailure::Unsupported(NOT_FTPS))?;
        let trusted = self
            .cache
            .engine
            .store()
            .trust_tls(&target.address, server.port, sha256)
            .await;
        trusted.map_err(|_| FileFailure::Unsupported(OTHER_PIN))?;
        Ok(Reply::Done {})
    }

    async fn forget(&self, target: &Endpoint, sha256: &str) -> Result<Reply> {
        let server = self.cache.server(target).await?;
        let server = server.ok_or(FileFailure::Unsupported(NOT_FTPS))?;
        let store = self.cache.engine.store();
        let forgotten = store.forget_tls(&target.address, server.port, sha256).await;
        if !forgotten.map_err(|_| FileFailure::Unsupported(NOT_PINNED))? {
            return Err(FileFailure::Unsupported(NOT_PINNED));
        }
        self.cache.drop_ftps(&target.address, server.port);
        self.forget_transfer_sessions(&target.address, server.port);
        Ok(Reply::Done {})
    }

    /// Remove what a failed write left behind, or say where the only good copy is.
    fn after_write(
        &self,
        active: &Active,
        remote: &dyn Remote,
        meter: &Meter,
        written: Result<()>,
    ) -> Result<()> {
        match meter.leftover() {
            Some(left) if left.complete => return Err(FileFailure::KeptCopy(left.path)),
            Some(left) if left.disposable() && remote.sftp() => {
                let engine = self.cache.engine.clone();
                tokio::spawn(remove_leftover(engine, active.target.clone(), left.path));
            }
            _ => {}
        }
        written
    }

    async fn rename(
        &self,
        active: &Active,
        from: String,
        to: String,
        replace: Option<Seen>,
    ) -> Result<Reply> {
        if tree::item_path(&from).is_none() || tree::item_path(&to).is_none() {
            return Err(FileFailure::Unsupported(BAD_ITEM));
        }
        let remote = self.cache.session(active).await?;
        let source = remote.stat(&from, false).await?;
        let source = source.ok_or(FileFailure::NotFound)?;
        let there = match from == to {
            true => None,
            false => remote.stat(&to, false).await?,
        };
        let over = match there {
            None => false,
            Some(entry) => {
                let seen = replace.map(|seen| (seen.size, seen.modified));
                if seen != Some((entry.size, entry.modified)) {
                    return Ok(Reply::Taken(Item {
                        entry,
                        target: None,
                    }));
                }
                if entry.kind != EntryKind::File || source.kind != EntryKind::File {
                    return Err(FileFailure::Unsupported(NEVER_REPLACED));
                }
                true
            }
        };
        if from != to {
            match remote.rename(&from, &to, over).await {
                // It appeared after the look.
                Err(FileFailure::Exists) => {
                    let entry = remote.stat(&to, false).await?;
                    let entry = entry.ok_or(FileFailure::Exists)?;
                    return Ok(Reply::Taken(Item {
                        entry,
                        target: None,
                    }));
                }
                renamed => renamed?,
            }
        }
        Ok(Reply::Item(made(&*remote, &to, source.kind).await))
    }

    async fn move_items(
        &self,
        active: &Active,
        mut paths: Vec<String>,
        folder: String,
        decisions: HashMap<String, MoveChoice>,
    ) -> Result<Moved> {
        if paths.is_empty() || paths.len() > tree::PLAN_CAP {
            return Err(FileFailure::Unsupported(BAD_ITEMS));
        }
        let remote = self.cache.session(active).await?;
        let folder = remote.resolve(&folder).await?;
        match remote.stat(&folder, true).await? {
            Some(there) if there.kind == EntryKind::Folder => {}
            Some(_) => return Err(FileFailure::Unsupported(NOT_A_FOLDER)),
            None => return Err(FileFailure::NotFound),
        }
        // Once each, and nothing that moves with another selected folder.
        let all: HashSet<String> = paths.iter().cloned().collect();
        let mut seen = HashSet::new();
        paths.retain(|path| {
            let inside = path.match_indices('/').any(|(at, _)| {
                path.get(..at)
                    .is_some_and(|above| !above.is_empty() && all.contains(above))
            });
            !inside && seen.insert(path.clone())
        });

        let parents: HashSet<String> = paths
            .iter()
            .filter_map(|path| tree::item_path(path))
            .map(|(parent, _)| parent.to_owned())
            .collect();
        let asked: Vec<_> = parents
            .into_iter()
            .map(|parent| resolved(&*remote, parent))
            .collect();
        let canonical: HashMap<_, _> = stream::iter(asked)
            .buffer_unordered(TOGETHER)
            .collect()
            .await;
        let asked: Vec<_> = paths
            .into_iter()
            .map(|path| look(&*remote, path, &folder, &canonical))
            .collect();
        let looks: Vec<_> = stream::iter(asked).buffered(TOGETHER).collect().await;

        let mut reply = Moved {
            moved: Vec::new(),
            conflicts: Vec::new(),
            failed: Vec::new(),
        };
        let mut claimed: HashSet<String> = looks
            .iter()
            .filter_map(|(_, look)| look.as_ref().ok()?.as_ref().map(|l| l.to.clone()))
            .collect();
        let mut taken = HashSet::new();
        let mut planned = Vec::new();
        for (path, look) in looks {
            let look = match look {
                Ok(Some(look)) => look,
                // It is in that folder already.
                Ok(None) => continue,
                Err(failure) => {
                    reply.failed.push(Failure::new(&path, &failure));
                    continue;
                }
            };
            let Look {
                mut to,
                source,
                there,
            } = look;
            if !taken.insert(to.clone()) {
                reply.failed.push(Failure::new(&path, &FileFailure::Exists));
                continue;
            }
            let mut over = false;
            if let Some(there) = there {
                let replaceable = source.kind == EntryKind::File && there.kind == EntryKind::File;
                match decisions.get(&path) {
                    Some(MoveChoice::Word(Word::Skip)) => continue,
                    Some(MoveChoice::Word(Word::KeepBoth)) => {
                        let (parent, name) =
                            tree::item_path(&to).ok_or(FileFailure::Unsupported(BAD_ITEM))?;
                        to = transfer::second_name(&*remote, parent, name, &claimed).await?;
                        claimed.insert(to.clone());
                    }
                    Some(MoveChoice::Replace(seen))
                        if replaceable
                            && (seen.size, seen.modified) == (there.size, there.modified) =>
                    {
                        over = true;
                    }
                    _ => {
                        reply.conflicts.push(Taken {
                            path,
                            kind: there.kind,
                            size: there.size,
                            modified: there.modified,
                            replaceable,
                        });
                        continue;
                    }
                }
            }
            planned.push((path, to, over));
        }
        if !reply.conflicts.is_empty() {
            return Ok(reply);
        }
        let asked: Vec<_> = planned
            .into_iter()
            .map(|(from, to, over)| rename_one(&*remote, from, to, over))
            .collect();
        let done: Vec<_> = stream::iter(asked).buffered(RENAMES).collect().await;
        for (from, to, moved) in done {
            match moved {
                Ok(()) => reply.moved.push(Move { from, to }),
                Err(failure) => reply.failed.push(Failure::new(&from, &failure)),
            }
        }
        Ok(reply)
    }

    async fn chmod(&self, active: &Active, paths: Vec<String>, mode: u32) -> Result<Changed> {
        if paths.is_empty() || paths.len() > tree::PLAN_CAP {
            return Err(FileFailure::Unsupported(BAD_ITEMS));
        }
        if mode > 0o7777 {
            return Err(FileFailure::Unsupported(BAD_MODE));
        }
        let remote = self.cache.session(active).await?;
        let asked: Vec<_> = paths
            .into_iter()
            .map(|path| chmod_one(&*remote, path, mode))
            .collect();
        let done: Vec<_> = stream::iter(asked).buffered(RENAMES).collect().await;
        let mut reply = Changed {
            changed: Vec::new(),
            failed: Vec::new(),
        };
        for (path, changed) in done {
            match changed {
                Ok(()) => reply.changed.push(path),
                Err(failure) => reply.failed.push(Failure::new(&path, &failure)),
            }
        }
        Ok(reply)
    }

    async fn read_folder(
        &self,
        active: &Active,
        protocol: Protocol,
        path: Option<String>,
        with_home: bool,
    ) -> Result<Reply> {
        let (home, path, collector, abilities) = self
            .cache
            .reading(active, |remote| read(remote, path.clone(), with_home))
            .await?;
        // Up to 100,000 rows are sorted.
        let snapshot = tokio::task::spawn_blocking(move || collector.finish())
            .await
            .map_err(|_| FileFailure::other("the folder could not be sorted"))?;
        let snapshot = Arc::new(snapshot);
        let mut reply = listing(&snapshot, None, protocol, path.clone(), abilities)?;
        reply.home = home;
        if reply.cursor.is_some() {
            active.session.keep(path, snapshot);
        }
        Ok(Reply::Listing(reply))
    }

    async fn page(
        &self,
        active: &Active,
        protocol: Protocol,
        path: String,
        cursor: &str,
    ) -> Result<Reply> {
        // Pages come from what was read, unless the credentials have changed
        // since: the session is looked at first.
        let abilities = self.cache.session(active).await?.can();
        let snapshot = active.session.kept(&path, cursor)?;
        let reply = listing(&snapshot, Some(cursor), protocol, path, abilities)?;
        Ok(Reply::Listing(reply))
    }
}

struct Look {
    to: String,
    source: Entry,
    there: Option<Entry>,
}
async fn resolved(remote: &dyn Remote, path: String) -> (String, Result<String>) {
    let resolved = remote.resolve(&path).await;
    (path, resolved)
}
async fn rename_one(
    remote: &dyn Remote,
    from: String,
    to: String,
    over: bool,
) -> (String, String, Result<()>) {
    let moved = remote.rename(&from, &to, over).await;
    (from, to, moved)
}
async fn chmod_one(remote: &dyn Remote, path: String, mode: u32) -> (String, Result<()>) {
    let changed = remote.chmod(&path, mode).await;
    (path, changed)
}
async fn look(
    remote: &dyn Remote,
    path: String,
    folder: &str,
    canonical: &HashMap<String, Result<String>>,
) -> (String, Result<Option<Look>>) {
    let found = destination(remote, &path, folder, canonical).await;
    (path, found)
}
/// Where one item of a move would go. None: it is there already.
async fn destination(
    remote: &dyn Remote,
    path: &str,
    folder: &str,
    canonical: &HashMap<String, Result<String>>,
) -> Result<Option<Look>> {
    let (parent, name) = tree::item_path(path).ok_or(FileFailure::Unsupported(BAD_ITEM))?;
    let parent = canonical
        .get(parent)
        .cloned()
        .unwrap_or(Err(FileFailure::NotFound))?;
    if parent == folder {
        return Ok(None);
    }
    let itself = format!("{}/{name}", parent.trim_end_matches('/'));
    if folder == itself || folder.starts_with(&format!("{itself}/")) {
        return Err(FileFailure::Unsupported(INTO_ITSELF));
    }
    let source = remote.stat(path, false).await?;
    let source = source.ok_or(FileFailure::NotFound)?;
    let to = format!("{}/{name}", folder.trim_end_matches('/'));
    let there = remote.stat(&to, false).await?;
    Ok(Some(Look { to, source, there }))
}

fn listing(
    snapshot: &Snapshot,
    cursor: Option<&str>,
    protocol: Protocol,
    path: String,
    abilities: Abilities,
) -> Result<Listing> {
    let page = snapshot.page(cursor)?;
    Ok(Listing {
        protocol,
        home: None,
        path,
        entries: page.entries.to_vec(),
        cursor: page.cursor,
        total: page.total,
        hidden: page.unusable,
        truncated: page.truncated,
        abilities,
    })
}

async fn read(
    remote: Arc<dyn Remote>,
    path: Option<String>,
    with_home: bool,
) -> Result<(Option<String>, String, Collector, Abilities)> {
    let (home, path) = match path {
        // Canonical already.
        None => {
            let home = remote.home().await?;
            (Some(home.clone()), home)
        }
        Some(path) if with_home => {
            let (home, path) = tokio::try_join!(remote.home(), remote.resolve(&path))?;
            (Some(home), path)
        }
        Some(path) => (None, remote.resolve(&path).await?),
    };
    let mut collector = Collector::default();
    let mut full = false;
    let listed = remote
        .list(&path, &mut |rows| {
            if collector.add(rows) {
                return Ok(());
            }
            full = true;
            Err(FileFailure::Cancelled)
        })
        .await;
    if !full {
        listed?;
    }
    Ok((home, path, collector, remote.can()))
}

async fn item(remote: Arc<dyn Remote>, path: String) -> Result<Item> {
    let mut entry = remote
        .stat(&path, false)
        .await?
        .ok_or(FileFailure::NotFound)?;
    let mut target = None;
    if entry.kind == EntryKind::Link {
        target = remote.readlink(&path).await?;
        // A broken link, or one that may not be followed, is no folder.
        let followed = remote.stat(&path, true).await;
        entry.link_folder = matches!(followed, Ok(Some(there)) if there.kind == EntryKind::Folder);
    }
    Ok(Item { entry, target })
}

/// The row of what was just created. The change is done, so a failure to look at
/// it is not reported as one.
async fn made(remote: &dyn Remote, path: &str, kind: EntryKind) -> Item {
    let entry = match remote.stat(path, false).await {
        Ok(Some(entry)) => entry,
        _ => Entry {
            name: path
                .trim_end_matches('/')
                .rsplit('/')
                .next()
                .unwrap_or(path)
                .into(),
            kind,
            size: 0,
            modified: None,
            mode: None,
            owner: None,
            link_folder: false,
            usable: true,
        },
    };
    Item {
        entry,
        target: None,
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "lowercase")]
enum BookmarkAction {
    List,
    Save,
    Remove,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct BookmarkRequest {
    host_id: String,
    address: String,
    port: u16,
    username: String,
    action: BookmarkAction,
    path: Option<String>,
}

// Bookmarks belong to the selected runtime. No SFTP connection or credential
// is needed to read them or change the set stored on this device.
pub(super) async fn bookmarks(
    State(app): State<App>,
    Json(req): Json<BookmarkRequest>,
) -> Response {
    let host = match app.store.get_host(&req.host_id).await {
        Ok(Some(host)) => host,
        Ok(None) => return error(StatusCode::NOT_FOUND, "Saved host not found"),
        Err(_) => {
            return error(
                StatusCode::INTERNAL_SERVER_ERROR,
                "Could not read saved host",
            );
        }
    };
    if host.address != req.address || host.port != req.port || host.username != req.username {
        return error(
            StatusCode::CONFLICT,
            "Host changed. Reopen Files to review the destination.",
        );
    }
    if req
        .path
        .as_deref()
        .is_some_and(|path| !rs_termix_core::valid_directory(path))
    {
        return error(
            StatusCode::BAD_REQUEST,
            "Choose a valid directory of up to 4096 bytes.",
        );
    }
    let result = match (req.action, req.path.as_deref()) {
        (BookmarkAction::List, None) => app.store.list_bookmarks(&host).await,
        (BookmarkAction::Save, Some(path)) => app.store.save_bookmark(&host, path).await,
        (BookmarkAction::Remove, Some(path)) => app.store.remove_bookmark(&host, path).await,
        _ => {
            return error(
                StatusCode::BAD_REQUEST,
                "Provide a directory only when saving or removing a bookmark.",
            );
        }
    };
    match result {
        Ok(paths) => Json(json!({"paths":paths})).into_response(),
        Err(_) => error(
            StatusCode::CONFLICT,
            "Could not update bookmarks. Check the profile and the limit of 64 folders per host.",
        ),
    }
}

/// One attempt to delete the temporary file of an interrupted write. `path` has a
/// random name that only that write used. Asks nothing, touches nothing else and
/// reports nothing: the user already has the error, and an outage usually
/// prevents this too.
async fn remove_leftover(engine: Ssh, target: Target, path: String) {
    let removal = async {
        let lease = engine
            .connect(&target, Interaction::Silent)
            .await
            .map_err(FileFailure::Ssh)?;
        let stream = lease.sftp().await.map_err(FileFailure::Ssh)?;
        let sftp = Sftp::open_session(stream.input, stream.output, stream.closed).await?;
        sftp.remove_partial(&path).await
    };
    if !matches!(tokio::time::timeout(CLEANUP, removal).await, Ok(Ok(()))) {
        log::warn!("sftp temporary file may remain after a failed replacement");
    }
}

/// Takes at most `limit` bytes.
struct Bounded {
    data: Vec<u8>,
    over: bool,
    limit: usize,
}
impl Bounded {
    fn new(limit: usize) -> Self {
        Self {
            data: Vec::new(),
            over: false,
            limit,
        }
    }
}
impl AsyncWrite for Bounded {
    fn poll_write(
        mut self: std::pin::Pin<&mut Self>,
        _: &mut std::task::Context<'_>,
        buf: &[u8],
    ) -> std::task::Poll<std::io::Result<usize>> {
        if self.data.len() + buf.len() > self.limit {
            self.over = true;
            return std::task::Poll::Ready(Err(std::io::ErrorKind::FileTooLarge.into()));
        }
        self.data.extend_from_slice(buf);
        std::task::Poll::Ready(Ok(buf.len()))
    }
    fn poll_flush(
        self: std::pin::Pin<&mut Self>,
        _: &mut std::task::Context<'_>,
    ) -> std::task::Poll<std::io::Result<()>> {
        std::task::Poll::Ready(Ok(()))
    }
    fn poll_shutdown(
        self: std::pin::Pin<&mut Self>,
        _: &mut std::task::Context<'_>,
    ) -> std::task::Poll<std::io::Result<()>> {
        std::task::Poll::Ready(Ok(()))
    }
}
// Preserve the parent prefix verbatim, including relative components and spaces.
fn copy_path(path: &str, number: u32) -> anyhow::Result<String> {
    anyhow::ensure!(rs_termix_core::valid_directory(path), "Invalid destination");
    let split = path.rfind('/').map_or(0, |index| index + 1);
    let (parent, name) = path.split_at(split);
    anyhow::ensure!(
        !name.is_empty() && name != "." && name != "..",
        "Invalid filename"
    );
    let extension = name.rfind('.').filter(|index| *index > 0);
    let (stem, suffix) = name.split_at(extension.unwrap_or(name.len()));
    let candidate = format!("{parent}{stem} ({number}){suffix}");
    anyhow::ensure!(candidate.len() <= 4096, "Destination too long");
    Ok(candidate)
}
#[cfg(test)]
mod tests;
