//! SFTP version 3 over any pair of byte streams: a channel of the built-in SSH
//! engine, or the pipes of a system OpenSSH process.
use super::{Abilities, Entry, EntryKind, FileFailure, Leftover, Meter, Publish, Result as Done};
use crate::ssh::SshError;
use link::{Attrs, Channel, Cursor, Dead, Lane, PACKET, Packet, number, string};
use rs_termix_core::valid_directory;
use std::{
    collections::{HashMap, VecDeque},
    sync::Arc,
    time::Duration,
};
use tokio::{
    io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt},
    sync::watch,
};
mod link;
#[cfg(test)]
mod server;
#[cfg(test)]
mod tests;

/// Data in one read or write request.
const BLOCK: usize = 32 * 1024;
/// Requests in flight, or answered and not delivered yet, for each file.
const WINDOW: usize = 64;
/// Times that `.` and `..` may come in one listing. More would be a server that
/// never reaches the end and never gives the sink anything.
const DOTS: usize = 8;
/// READDIR requests in flight.
const LISTING: usize = 16;
/// Links of one folder whose target is looked up.
const LINKS: usize = 1000;
/// Longest time that a sink may take nothing.
const SINK: Duration = super::STALL;
/// Longest path, also of names from the server.
const PATH: usize = 4096;
/// Shown of a name that cannot be used.
const SHOWN: usize = 255;
/// A reply without data: a status with a text, a handle or attributes.
const REPLY: usize = 256 * 1024;
/// Longest handle that the protocol allows.
const LONGEST_HANDLE: usize = 256;
const PREFIX: &str = ".rs-termix-";
const SUFFIX: &str = ".part";

// Flags of OPEN.
const READ: u32 = 1;
const WRITE: u32 = 2;
const CREATE: u32 = 8;
const TRUNCATE: u32 = 16;
const EXCLUSIVE: u32 = 32;
// Requests.
const OPEN: u8 = 3;
const CLOSE: u8 = 4;
const READ_AT: u8 = 5;
const WRITE_AT: u8 = 6;
const LSTAT: u8 = 7;
const FSTAT: u8 = 8;
const SETSTAT: u8 = 9;
const FSETSTAT: u8 = 10;
const OPENDIR: u8 = 11;
const READDIR: u8 = 12;
const REMOVE: u8 = 13;
const MKDIR: u8 = 14;
const RMDIR: u8 = 15;
const REALPATH: u8 = 16;
const STAT: u8 = 17;
const RENAME: u8 = 18;
const READLINK: u8 = 19;
const EXTENDED: u8 = 200;
// Replies.
const STATUS: u8 = 101;
const HANDLE: u8 = 102;
const DATA: u8 = 103;
const NAME: u8 = 104;
const ATTRS: u8 = 105;
const EXTENDED_REPLY: u8 = 201;
/// The status at the end of a file or folder.
const EOF: u32 = 1;

const NOT_REGULAR: FileFailure =
    FileFailure::Unsupported("Only regular files can be opened or replaced.");

/// One SFTP session. Clones share it, and several operations can run at once.
/// The channel closes with the last clone.
#[derive(Clone)]
pub(crate) struct Sftp {
    channel: Arc<Channel>,
}

/// Why an operation stopped, which decides what may still be sent.
#[derive(Debug)]
enum Fault {
    /// The server's own refusal, on a session that is still in step.
    Answered(FileFailure),
    /// Our side stopped. The session is still in step.
    Local(FileFailure),
    /// The session is gone. Nothing more may be sent. `sent`: the last request
    /// may have reached the server.
    Lost { why: Dead, sent: bool },
}
type Step<T> = Result<T, Fault>;
impl Fault {
    /// For an operation that changes nothing.
    fn reading(self) -> FileFailure {
        match self {
            Self::Answered(failure) | Self::Local(failure) => failure,
            Self::Lost { why, .. } => why.reading(),
        }
    }
    /// For an operation whose last request changes something.
    fn changing(self) -> FileFailure {
        match self {
            Self::Lost { why, sent: true } => why.changing(),
            other => other.reading(),
        }
    }
}

/// How far a write got, which decides what a failure means.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Touched {
    Nothing,
    /// There may be a temporary file.
    Temporary,
    /// The original is truncated and has no complete content.
    Original,
}
fn written(fault: Fault, touched: Touched) -> FileFailure {
    match (fault, touched) {
        (Fault::Lost { why, .. }, Touched::Original) => FileFailure::Unfinished(match why {
            Dead::Ended(reason) => reason,
            Dead::Timeout => Some(SshError::Timeout),
            Dead::Invalid => None,
        }),
        (_, Touched::Original) => FileFailure::Unfinished(None),
        (Fault::Lost { why, .. }, Touched::Temporary) => why.changing(),
        (fault, _) => fault.reading(),
    }
}

/// Turn an SFTP v3 status reply into a failure. Version 3 servers report a full
/// disk as a plain failure, so `writing` decides what that most likely means.
/// An error means that the reply is not a refusal.
fn refusal(packet: &Packet, writing: bool) -> Result<FileFailure, Dead> {
    let code = status(packet)?;
    let mut body = packet.body();
    body.number()?;
    let message = body
        .string()
        .map(|text| String::from_utf8_lossy(text).into_owned())
        .unwrap_or_default();
    let lower = message.to_ascii_lowercase();
    Ok(match code {
        // Success without the expected result.
        0 => return Err(Dead::Invalid),
        // A lost connection.
        6 | 7 => return Err(Dead::Ended(None)),
        2 => FileFailure::NotFound,
        3 => FileFailure::PermissionDenied,
        8 => FileFailure::Unsupported("The server does not support this operation."),
        11 => FileFailure::Exists,
        14 | 15 => FileFailure::DiskFull,
        18 => FileFailure::NotEmpty,
        _ if lower.contains("no space") || lower.contains("quota") => FileFailure::DiskFull,
        4 if writing => FileFailure::WriteFailed,
        _ => FileFailure::other(&format!("SFTP status {code}: {message}")),
    })
}
fn status(packet: &Packet) -> Result<u32, Dead> {
    if packet.kind() != STATUS {
        return Err(Dead::Invalid);
    }
    packet.body().number()
}
/// A refusal that a step can do without. A full disk is none: it would only fail
/// again in another way.
fn permitted(result: Step<()>) -> Step<bool> {
    match result {
        Ok(()) => Ok(true),
        Err(Fault::Answered(failure)) if failure != FileFailure::DiskFull => Ok(false),
        Err(fault) => Err(fault),
    }
}
fn tolerate(result: Step<()>) -> Step<()> {
    match result {
        Err(Fault::Answered(_)) => Ok(()),
        result => result,
    }
}

fn text(s: &str) -> Vec<u8> {
    let mut b = vec![];
    string(&mut b, s.as_bytes());
    b
}
fn blob(s: &[u8]) -> Vec<u8> {
    let mut b = vec![];
    string(&mut b, s);
    b
}
fn check(path: &str) -> Step<()> {
    if valid_directory(path) {
        return Ok(());
    }
    Err(Fault::Local(FileFailure::Unsupported(
        "This path cannot be used.",
    )))
}
/// The parent with its separator, as it was written, and the name.
fn split(path: &str) -> (&str, &str) {
    let path = match path.trim_end_matches('/') {
        "" => path,
        trimmed => trimmed,
    };
    path.split_at(path.rfind('/').map_or(0, |index| index + 1))
}
/// The path of an item itself. With a slash at the end, a server follows a link
/// even where it otherwise would not.
fn itself(path: &str) -> &str {
    match path.trim_end_matches('/') {
        "" if !path.is_empty() => "/",
        trimmed => trimmed,
    }
}
fn join(folder: &str, name: &str) -> String {
    let separator = if folder.ends_with('/') { "" } else { "/" };
    format!("{folder}{separator}{name}")
}
fn partial(beside: &str) -> String {
    let (parent, _) = split(beside);
    format!("{parent}{PREFIX}{}{SUFFIX}", uuid::Uuid::new_v4().simple())
}
/// Whether a path has the name of a temporary file of [`Sftp::write`].
pub(crate) fn is_partial(path: &str) -> bool {
    let (_, name) = split(path);
    name.strip_prefix(PREFIX)
        .and_then(|name| name.strip_suffix(SUFFIX))
        .is_some_and(|id| {
            id.len() == 32 && id.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
        })
}

fn kind(mode: Option<u32>) -> EntryKind {
    match mode.map(|mode| mode & 0o170_000) {
        Some(0o100_000) => EntryKind::File,
        Some(0o040_000) => EntryKind::Folder,
        Some(0o120_000) => EntryKind::Link,
        _ => EntryKind::Other,
    }
}
/// Characters that hide what a name is, for one that is only shown.
fn disguises(c: char) -> bool {
    c.is_control()
        || matches!(
            c,
            '\u{61c}' | '\u{200e}' | '\u{200f}' | '\u{2028}'..='\u{202e}'
        )
        || matches!(c, '\u{2066}'..='\u{2069}')
}
fn entry(raw: &[u8], attrs: &Attrs) -> Entry {
    let name = String::from_utf8_lossy(raw);
    // Whatever can be sent back is usable, however odd it looks.
    let usable = std::str::from_utf8(raw).is_ok()
        && !raw.is_empty()
        && raw.len() <= PATH
        && !name.contains(|c: char| c.is_control() || c == '/');
    let name = if usable {
        name.into_owned()
    } else {
        let clean = |c| {
            if disguises(c) || c == '/' {
                '\u{fffd}'
            } else {
                c
            }
        };
        name.chars().take(SHOWN).map(clean).collect()
    };
    Entry {
        name,
        kind: kind(attrs.mode),
        size: attrs.size.unwrap_or(0),
        modified: attrs.modified.map(i64::from),
        mode: attrs.mode.map(|mode| mode & 0o7777),
        owner: attrs.owner,
        link_folder: false,
        usable,
    }
}

/// An open handle, which is closed exactly once: the server may give the same
/// one to another operation of this session right after.
struct Handle {
    sftp: Sftp,
    raw: Vec<u8>,
    open: bool,
}
impl Handle {
    /// Finishes even if the caller is dropped.
    async fn close(mut self, writing: bool) -> Step<()> {
        self.open = false;
        let closing = close(self.sftp.clone(), std::mem::take(&mut self.raw), writing);
        whole(closing).await
    }
}
impl Drop for Handle {
    fn drop(&mut self) {
        if self.open
            && let Ok(runtime) = tokio::runtime::Handle::try_current()
        {
            let raw = std::mem::take(&mut self.raw);
            runtime.spawn(close(self.sftp.clone(), raw, false));
        }
    }
}
async fn close(sftp: Sftp, raw: Vec<u8>, writing: bool) -> Step<()> {
    let packet = sftp.call(CLOSE, &[&blob(&raw)]).await?;
    sftp.success(&packet, writing)
}
/// Run a step to its end, also if the caller is dropped. Its result is dropped
/// then, which gives back what it holds.
async fn whole<T: Send + 'static>(step: impl Future<Output = Step<T>> + Send + 'static) -> Step<T> {
    tokio::spawn(step).await.unwrap_or(Err(Fault::Lost {
        why: Dead::Ended(None),
        sent: true,
    }))
}

/// The temporary file of a write. Dropping it removes the file.
struct Temporary {
    sftp: Sftp,
    path: String,
    handle: Option<Handle>,
    meter: Meter,
    exists: bool,
}
impl Temporary {
    async fn create(sftp: &Sftp, beside: &str, meter: &Meter) -> Step<Self> {
        let mut temporary = Self {
            sftp: sftp.clone(),
            path: partial(beside),
            handle: None,
            meter: meter.clone(),
            exists: false,
        };
        whole(async move {
            let flags = WRITE | CREATE | EXCLUSIVE;
            let opened = temporary
                .sftp
                .open(&temporary.path, flags, Some(0o600))
                .await;
            match opened {
                Ok(handle) => {
                    temporary.handle = Some(handle);
                    temporary.exists = true;
                    Ok(temporary)
                }
                Err(fault) => {
                    // Its answer may never arrive.
                    if matches!(fault, Fault::Lost { sent: true, .. }) {
                        temporary.left(false);
                    }
                    Err(fault)
                }
            }
        })
        .await
    }
    fn raw(&self) -> Vec<u8> {
        self.handle
            .as_ref()
            .map(|handle| handle.raw.clone())
            .unwrap_or_default()
    }
    async fn close(&mut self) -> Step<()> {
        match self.handle.take() {
            Some(handle) => handle.close(true).await,
            None => Ok(()),
        }
    }
    fn left(&self, refused: bool) {
        self.meter.set_leftover(Some(Leftover {
            path: self.path.clone(),
            refused,
            complete: false,
        }));
    }
    /// It has become the destination.
    fn published(mut self) {
        self.exists = false;
    }
    /// Close and remove it. The server may refuse; an error means the session is
    /// no longer usable.
    async fn discard(mut self) -> Step<()> {
        let result = self.remove().await;
        self.exists = false;
        match &result {
            Ok(true) => self.meter.set_leftover(None),
            Ok(false) => self.left(true),
            Err(_) => self.left(false),
        }
        result.map(drop)
    }
    /// False if the server refused.
    async fn remove(&mut self) -> Step<bool> {
        if let Some(handle) = self.handle.take() {
            tolerate(handle.close(false).await)?;
        }
        match self.sftp.path(REMOVE, &self.path).await {
            Ok(()) | Err(Fault::Answered(FileFailure::NotFound)) => Ok(true),
            Err(Fault::Answered(_)) => Ok(false),
            Err(fault) => Err(fault),
        }
    }
    /// Keep it: the original is damaged, and this is the only complete copy.
    fn keep(mut self) {
        self.exists = false;
        self.meter.set_leftover(Some(Leftover {
            path: std::mem::take(&mut self.path),
            refused: false,
            complete: true,
        }));
    }
    /// Copy the complete file over the original, through this device, and remove
    /// it, unless the original was damaged. Once the original is truncated neither a cancel nor a dropped caller
    /// stops this, because that would damage the original.
    async fn copy_over(self, path: String, bytes: u64) -> Step<(Touched, Step<()>)> {
        let mut touched = Touched::Temporary;
        let (sftp, meter) = (self.sftp.clone(), self.meter.clone());
        let copied = sftp
            .copy(&self.path, &path, bytes, &meter, &mut touched)
            .await;
        match &copied {
            // The change is complete, whatever becomes of this.
            Ok(()) => drop(self.discard().await),
            Err(_) if touched == Touched::Original => self.keep(),
            Err(fault) => self.give_up(fault).await,
        }
        Ok((touched, copied))
    }
    /// After `fault`, on the same session if that is still in step.
    async fn give_up(mut self, fault: &Fault) {
        if matches!(fault, Fault::Lost { .. }) {
            self.exists = false;
            self.left(false);
        } else {
            let _ = self.discard().await;
        }
    }
}
impl Drop for Temporary {
    fn drop(&mut self) {
        if !std::mem::take(&mut self.exists) {
            return;
        }
        // Until the task below knows better.
        self.left(false);
        if let Ok(runtime) = tokio::runtime::Handle::try_current() {
            let last = Self {
                sftp: self.sftp.clone(),
                path: std::mem::take(&mut self.path),
                handle: self.handle.take(),
                meter: self.meter.clone(),
                exists: false,
            };
            runtime.spawn(last.discard());
        }
    }
}

/// What became of the temporary file of a replacement.
enum Refill {
    Published,
    /// The server refused a step that writing in place does not need. The data is
    /// complete in the temporary file, which is closed.
    CopyOver(u64),
}

/// One read request and what has come of it so far.
struct Slot {
    id: u32,
    offset: u64,
    wanted: usize,
    /// The first reply as it came, with its head. Later ones are appended.
    data: Vec<u8>,
    ended: bool,
}
impl Slot {
    /// Kind, ID and length of the data.
    const HEAD: usize = Packet::HEAD + 4;
    fn data(&self) -> &[u8] {
        self.data.get(Self::HEAD..).unwrap_or_default()
    }
    fn ready(&self) -> bool {
        self.ended || self.data().len() >= self.wanted
    }
}

impl Sftp {
    /// Greets the server. `closed` turns to Some once the connection under the
    /// channel is gone, and explains why the streams ended.
    pub(crate) async fn open_session(
        input: impl AsyncWrite + Send + Unpin + 'static,
        output: impl AsyncRead + Send + Unpin + 'static,
        closed: watch::Receiver<Option<SshError>>,
    ) -> Done<Self> {
        let channel = Channel::open(input, output, closed).await?;
        Ok(Self {
            channel: Arc::new(channel),
        })
    }
    /// Whether the session is known to be gone. Check it before a change, which
    /// must not be repeated once it was sent.
    pub(crate) fn closed(&self) -> bool {
        self.channel.closed()
    }
    pub(crate) fn can(&self) -> Abilities {
        Abilities {
            chmod: true,
            links: true,
            exclusive_create: true,
            space: self.channel.features.statvfs,
        }
    }

    pub(crate) async fn home(&self) -> Done<String> {
        self.name(REALPATH, ".").await.map_err(Fault::reading)
    }
    /// Absolute and canonical, with every link followed.
    pub(crate) async fn resolve(&self, path: &str) -> Done<String> {
        self.name(REALPATH, path).await.map_err(Fault::reading)
    }
    /// The target of a link as it is stored.
    pub(crate) async fn readlink(&self, path: &str) -> Done<String> {
        self.name(READLINK, path).await.map_err(Fault::reading)
    }
    /// Rows go to `sink` as they come. Then the links to folders come once more,
    /// with `link_folder` set: they replace the rows of the same name.
    pub(crate) async fn list(
        &self,
        path: &str,
        sink: &mut (dyn FnMut(Vec<Entry>) -> Done<()> + Send),
    ) -> Done<()> {
        self.rows(path, sink).await.map_err(Fault::reading)
    }
    /// None: there is nothing. `link_folder` is never set here; follow the link
    /// to learn about its target.
    pub(crate) async fn stat(&self, path: &str, follow: bool) -> Done<Option<Entry>> {
        let (request, path) = match follow {
            true => (STAT, path),
            false => (LSTAT, itself(path)),
        };
        let attrs = self.attrs(request, path).await.map_err(Fault::reading)?;
        Ok(attrs.map(|attrs| {
            let (_, name) = split(path);
            let name = if name.is_empty() { "/" } else { name };
            Entry {
                name: name.into(),
                usable: true,
                ..entry(b"-", &attrs)
            }
        }))
    }
    /// Bytes that this user can still write there, if the server tells.
    pub(crate) async fn space(&self, path: &str) -> Done<Option<u64>> {
        if !self.channel.features.statvfs {
            return Ok(None);
        }
        self.available(path).await.map(Some).map_err(Fault::reading)
    }

    pub(crate) async fn mkdir(&self, path: &str) -> Done<()> {
        let path = itself(path);
        let made = async {
            check(path)?;
            let mut body = text(path);
            number(&mut body, 0);
            let packet = self.call(MKDIR, &[&body]).await?;
            self.success(&packet, false)
        };
        match made.await {
            // SFTP v3 has no code for it.
            Err(Fault::Answered(refusal)) => Err(match self.attrs(LSTAT, path).await {
                Ok(Some(_)) => FileFailure::Exists,
                _ => refusal,
            }),
            result => result.map_err(Fault::changing),
        }
    }
    /// Without `replace` nothing that exists is overwritten. Servers other than
    /// OpenSSH may do so if it appears just after the check. With `replace` both
    /// must be regular files.
    pub(crate) async fn rename(&self, from: &str, to: &str, replace: bool) -> Done<()> {
        self.moved(itself(from), itself(to), replace)
            .await
            .map_err(Fault::changing)
    }
    /// Removes a link itself, never its target.
    pub(crate) async fn remove_file(&self, path: &str) -> Done<()> {
        self.path(REMOVE, itself(path))
            .await
            .map_err(Fault::changing)
    }
    /// Only an empty one.
    pub(crate) async fn remove_folder(&self, path: &str) -> Done<()> {
        let path = itself(path);
        match self.path(RMDIR, path).await {
            Err(Fault::Answered(refusal @ FileFailure::Other(_))) => {
                Err(match self.occupied(path).await {
                    Ok(true) => FileFailure::NotEmpty,
                    _ => refusal,
                })
            }
            result => result.map_err(Fault::changing),
        }
    }
    /// Refused on a link, because the server would change its target.
    pub(crate) async fn chmod(&self, path: &str, mode: u32) -> Done<()> {
        let path = itself(path);
        let attrs = self.attrs(LSTAT, path).await.map_err(Fault::reading)?;
        let attrs = attrs.ok_or(FileFailure::NotFound)?;
        if attrs.mode.is_none() || kind(attrs.mode) == EntryKind::Link {
            return Err(FileFailure::Unsupported(
                "The permissions of a link cannot be changed.",
            ));
        }
        self.set_attrs(SETSTAT, path.as_bytes(), 4, &[mode & 0o7777])
            .await
            .map_err(Fault::changing)
    }
    /// Remove a temporary file that a lost session left behind. Refuses any other
    /// name. It is fine if there is none.
    pub(crate) async fn remove_partial(&self, path: &str) -> Done<()> {
        if !is_partial(path) {
            return Err(FileFailure::Unsupported(
                "Only an unfinished upload can be removed here.",
            ));
        }
        match self.remove_file(path).await {
            // It had been renamed or was never created.
            Err(FileFailure::NotFound) => Ok(()),
            result => result,
        }
    }

    /// Whether this user may write the file, which is not changed.
    pub(crate) async fn may_write(&self, path: &str) -> Done<bool> {
        match self.writable(path).await {
            Ok(()) => Ok(true),
            Err(Fault::Answered(failure)) if failure != FileFailure::NotFound => Ok(false),
            Err(fault) => Err(fault.reading()),
        }
    }

    /// Returns the number of bytes. Links are not followed: resolve them first.
    pub(crate) async fn read(
        &self,
        path: &str,
        sink: &mut (dyn AsyncWrite + Send + Unpin),
        meter: &Meter,
    ) -> Done<u64> {
        let read = async {
            let (handle, size) = self.open_regular(path).await?;
            let bytes = self.fetch(&handle.raw, size, sink, meter).await?;
            handle.close(false).await?;
            Ok(bytes)
        };
        read.await.map_err(Fault::reading)
    }
    /// On failure and on cancel the destination is as it was, unless this says
    /// `Unfinished`. [`Meter::leftover`] names a temporary file that is still
    /// there. Dropping the future cleans up in the background.
    pub(crate) async fn write(
        &self,
        path: &str,
        source: &mut (dyn AsyncRead + Send + Unpin),
        how: Publish,
        meter: &Meter,
    ) -> Done<()> {
        let mut touched = Touched::Nothing;
        let result = match how {
            Publish::New { mode } => self.create(path, source, mode, meter, &mut touched).await,
            Publish::Replace => self.replace(path, source, meter, &mut touched).await,
        };
        result.map_err(|fault| written(fault, touched))
    }
}

/// Requests and replies.
impl Sftp {
    fn lost(&self, why: Dead) -> Fault {
        let why = self.channel.kill(why);
        Fault::Lost { why, sent: true }
    }
    /// A reply that is not the expected one.
    fn refused(&self, packet: &Packet, writing: bool) -> Fault {
        match refusal(packet, writing) {
            Ok(failure) => Fault::Answered(failure),
            Err(why) => self.lost(why),
        }
    }
    fn parsed<T>(&self, result: Result<T, Dead>) -> Step<T> {
        result.map_err(|why| self.lost(why))
    }
    fn success(&self, packet: &Packet, writing: bool) -> Step<()> {
        match self.parsed(status(packet))? {
            0 => Ok(()),
            _ => Err(self.refused(packet, writing)),
        }
    }
    async fn ask(&self, lane: &Lane, kind: u8, parts: &[&[u8]], limit: usize) -> Step<u32> {
        let sent = lane.send(kind, parts, limit).await;
        sent.map_err(|why| Fault::Lost { why, sent: false })
    }
    async fn next(&self, lane: &mut Lane) -> Step<(u32, Packet)> {
        let reply = lane.next().await;
        reply.map_err(|why| Fault::Lost { why, sent: true })
    }
    async fn call(&self, kind: u8, parts: &[&[u8]]) -> Step<Packet> {
        let mut lane = Lane::new(&self.channel);
        self.ask(&lane, kind, parts, REPLY).await?;
        Ok(self.next(&mut lane).await?.1)
    }
    /// A request with nothing but a path and no result.
    async fn path(&self, kind: u8, path: &str) -> Step<()> {
        check(path)?;
        let packet = self.call(kind, &[&text(path)]).await?;
        self.success(&packet, false)
    }
    async fn attrs(&self, kind: u8, path: &str) -> Step<Option<Attrs>> {
        check(path)?;
        let packet = self.call(kind, &[&text(path)]).await?;
        self.found(&packet)
    }
    fn found(&self, packet: &Packet) -> Step<Option<Attrs>> {
        if packet.kind() == ATTRS {
            return self.parsed(packet.body().attrs()).map(Some);
        }
        match self.refused(packet, false) {
            Fault::Answered(FileFailure::NotFound) => Ok(None),
            fault => Err(fault),
        }
    }
    /// The one name in the reply. Only one that can be sent back is of use.
    async fn name(&self, kind: u8, path: &str) -> Step<String> {
        check(path)?;
        let packet = self.call(kind, &[&text(path)]).await?;
        if packet.kind() != NAME {
            return Err(self.refused(&packet, false));
        }
        let mut body = packet.body();
        let name = body.number().and_then(|count| match count {
            1 => body.string(),
            _ => Err(Dead::Invalid),
        });
        let name = std::str::from_utf8(self.parsed(name)?)
            .ok()
            .filter(|name| valid_directory(name))
            .filter(|name| kind != REALPATH || name.starts_with('/'));
        name.map(str::to_owned)
            .ok_or(Fault::Local(FileFailure::Unsupported(
                "The server answered with a path that cannot be used.",
            )))
    }
    /// Finishes even if the caller is dropped, so that no handle stays open.
    async fn open(&self, path: &str, flags: u32, mode: Option<u32>) -> Step<Handle> {
        check(path)?;
        let mut body = text(path);
        number(&mut body, flags);
        match mode {
            Some(mode) => {
                number(&mut body, 4);
                number(&mut body, mode);
            }
            None => number(&mut body, 0),
        }
        self.handle(OPEN, body, flags & WRITE != 0).await
    }
    async fn handle(&self, kind: u8, body: Vec<u8>, writing: bool) -> Step<Handle> {
        let sftp = self.clone();
        whole(async move {
            let packet = sftp.call(kind, &[&body]).await?;
            if packet.kind() != HANDLE {
                return Err(sftp.refused(&packet, writing));
            }
            let raw = sftp.parsed(packet.body().string())?.to_vec();
            if raw.len() > LONGEST_HANDLE {
                return Err(sftp.lost(Dead::Invalid));
            }
            Ok(Handle {
                sftp,
                raw,
                open: true,
            })
        })
        .await
    }
    /// `flags` 2: owner and group, 4: mode.
    async fn set_attrs(&self, kind: u8, subject: &[u8], flags: u32, values: &[u32]) -> Step<()> {
        let mut body = blob(subject);
        number(&mut body, flags);
        for value in values {
            number(&mut body, *value);
        }
        let packet = self.call(kind, &[&body]).await?;
        self.success(&packet, false)
    }
    async fn extended(&self, name: &str, arguments: &[&[u8]], writing: bool) -> Step<()> {
        let mut body = text(name);
        for argument in arguments {
            string(&mut body, argument);
        }
        let packet = self.call(EXTENDED, &[&body]).await?;
        self.success(&packet, writing)
    }
    async fn available(&self, path: &str) -> Step<u64> {
        check(path)?;
        let mut body = text("statvfs@openssh.com");
        string(&mut body, path.as_bytes());
        let packet = self.call(EXTENDED, &[&body]).await?;
        if packet.kind() != EXTENDED_REPLY {
            return Err(self.refused(&packet, false));
        }
        let mut body = packet.body();
        // Block size, fragment size, blocks, free blocks, available blocks.
        let mut fields = [0; 5];
        for field in &mut fields {
            *field = self.parsed(body.long())?;
        }
        let [_, fragment, _, _, available] = fields;
        Ok(fragment.saturating_mul(available))
    }
}

/// Folders and names.
impl Sftp {
    async fn rows(
        &self,
        path: &str,
        sink: &mut (dyn FnMut(Vec<Entry>) -> Done<()> + Send),
    ) -> Step<()> {
        check(path)?;
        let handle = self.handle(OPENDIR, text(path), false).await?;
        let request = blob(&handle.raw);
        let mut lane = Lane::new(&self.channel);
        let (mut flying, mut ended) = (0, false);
        let (mut asked, mut named) = (0, 0);
        let (mut links, mut dots) = (vec![], 0);
        loop {
            // The window is filled again only once all of the first one brought
            // names: a request for a small folder would cost a round trip.
            while !ended && flying < LISTING && (asked < LISTING || named >= LISTING) {
                self.ask(&lane, READDIR, &[&request], PACKET).await?;
                flying += 1;
                asked += 1;
            }
            // Also after the end: another server may answer in another order.
            if flying == 0 {
                break;
            }
            let (_, packet) = self.next(&mut lane).await?;
            flying -= 1;
            if packet.kind() != NAME {
                if self.parsed(status(&packet))? != EOF {
                    return Err(self.refused(&packet, false));
                }
                ended = true;
                continue;
            }
            named += 1;
            let (rows, skipped) = self.parsed(names(packet.body()))?;
            dots += skipped;
            if dots > DOTS {
                return Err(self.lost(Dead::Invalid));
            }
            let more = rows.iter().filter(|row| row.kind == EntryKind::Link);
            let room = LINKS.saturating_sub(links.len());
            links.extend(more.filter(|row| row.usable).take(room).cloned());
            if !rows.is_empty() {
                sink(rows).map_err(Fault::Local)?;
            }
        }
        // Closed in the background: nothing waits for the answer.
        drop(handle);
        let folders = self.link_folders(path, links).await?;
        if !folders.is_empty() {
            sink(folders).map_err(Fault::Local)?;
        }
        Ok(())
    }
    /// Those links whose target is a folder.
    async fn link_folders(&self, folder: &str, links: Vec<Entry>) -> Step<Vec<Entry>> {
        let mut lane = Lane::new(&self.channel);
        let mut links = links.into_iter();
        let mut asked = HashMap::new();
        let mut folders = vec![];
        loop {
            while asked.len() < WINDOW
                && let Some(link) = links.next()
            {
                let path = text(&join(folder, &link.name));
                asked.insert(self.ask(&lane, STAT, &[&path], REPLY).await?, link);
            }
            if asked.is_empty() {
                return Ok(folders);
            }
            let (id, packet) = self.next(&mut lane).await?;
            let link = asked.remove(&id);
            // A target that is missing or hidden leaves the row as it is.
            let target = match self.found(&packet) {
                Err(Fault::Answered(_)) => None,
                result => result?,
            };
            if let (Some(mut link), Some(target)) = (link, target)
                && kind(target.mode) == EntryKind::Folder
            {
                link.link_folder = true;
                folders.push(link);
            }
        }
    }
    /// Whether it is a folder with something in it.
    async fn occupied(&self, path: &str) -> Step<bool> {
        let attrs = self.attrs(LSTAT, path).await?;
        if attrs.is_none_or(|attrs| kind(attrs.mode) != EntryKind::Folder) {
            return Ok(false);
        }
        let handle = self.handle(OPENDIR, text(path), false).await?;
        let mut lane = Lane::new(&self.channel);
        let request = blob(&handle.raw);
        // The names that every folder has can fill at most the first two.
        for _ in 0..3 {
            self.ask(&lane, READDIR, &[&request], PACKET).await?;
            let (_, packet) = self.next(&mut lane).await?;
            if packet.kind() != NAME {
                break;
            }
            if !self.parsed(names(packet.body()))?.0.is_empty() {
                return Ok(true);
            }
        }
        Ok(false)
    }
    async fn moved(&self, from: &str, to: &str, replace: bool) -> Step<()> {
        check(from)?;
        check(to)?;
        let inside = to.strip_prefix(from.trim_end_matches('/'));
        if inside.is_some_and(|rest| rest.starts_with('/') && rest.len() > 1) {
            return Err(Fault::Local(FileFailure::Unsupported(
                "An item cannot be moved into itself.",
            )));
        }
        let result = if replace {
            if !self.channel.features.posix_rename {
                return Err(Fault::Local(FileFailure::Unsupported(
                    "This server cannot replace a file while moving it.",
                )));
            }
            self.regular(from).await?;
            if let Some(attrs) = self.attrs(LSTAT, to).await?
                && kind(attrs.mode) != EntryKind::File
            {
                return Err(Fault::Local(NOT_REGULAR));
            }
            self.over(from, to).await
        } else {
            if self.attrs(LSTAT, to).await?.is_some() {
                return Err(Fault::Local(FileFailure::Exists));
            }
            self.rename_new(from, to).await
        };
        match result {
            Err(Fault::Answered(refusal @ FileFailure::Other(_))) => Err(Fault::Answered(
                self.explain(from, to, replace).await.unwrap_or(refusal),
            )),
            result => result,
        }
    }
    async fn rename_new(&self, from: &str, to: &str) -> Step<()> {
        let mut body = text(from);
        string(&mut body, to.as_bytes());
        let packet = self.call(RENAME, &[&body]).await?;
        self.success(&packet, false)
    }
    async fn over(&self, from: &str, to: &str) -> Step<()> {
        let paths = [from.as_bytes(), to.as_bytes()];
        self.extended("posix-rename@openssh.com", &paths, false)
            .await
    }
    /// SFTP v3 reports most reasons for a failed rename as a plain failure.
    async fn explain(&self, from: &str, to: &str, replace: bool) -> Option<FileFailure> {
        if !replace && self.attrs(LSTAT, to).await.ok()?.is_some() {
            return Some(FileFailure::Exists);
        }
        if self.attrs(LSTAT, from).await.ok()?.is_none() {
            return Some(FileFailure::NotFound);
        }
        let (parent, _) = split(to);
        let parent = if parent.is_empty() { "." } else { parent };
        let parent = self.attrs(STAT, parent).await.ok()??;
        (kind(parent.mode) == EntryKind::Folder).then_some(FileFailure::CrossDevice)
    }
}
/// The rows, and how many names were `.` or `..`.
fn names(mut body: Cursor) -> Result<(Vec<Entry>, usize), Dead> {
    let count = body.number()?;
    // An endless run of empty replies would never finish.
    if count == 0 {
        return Err(Dead::Invalid);
    }
    let (mut rows, mut dots) = (vec![], 0);
    for _ in 0..count {
        let name = body.string()?;
        body.string()?;
        let attrs = body.attrs()?;
        match name {
            b"." | b".." => dots += 1,
            _ => rows.push(entry(name, &attrs)),
        }
    }
    Ok((rows, dots))
}

/// The content of files.
impl Sftp {
    async fn regular(&self, path: &str) -> Step<Attrs> {
        let attrs = self.attrs(LSTAT, path).await?;
        let attrs = attrs.ok_or(Fault::Answered(FileFailure::NotFound))?;
        if kind(attrs.mode) != EntryKind::File {
            return Err(Fault::Local(NOT_REGULAR));
        }
        Ok(attrs)
    }
    /// The handle and the size. The type is checked directly before: opening a
    /// FIFO would block the whole session. A small race stays.
    async fn open_regular(&self, path: &str) -> Step<(Handle, u64)> {
        self.regular(path).await?;
        let handle = self.open(path, READ, None).await?;
        let attrs = self.fstat(&handle.raw).await?;
        if attrs.mode.is_some() && kind(attrs.mode) != EntryKind::File {
            return Err(Fault::Local(NOT_REGULAR));
        }
        Ok((handle, attrs.size.unwrap_or(0)))
    }
    async fn fstat(&self, handle: &[u8]) -> Step<Attrs> {
        let packet = self.call(FSTAT, &[&blob(handle)]).await?;
        if packet.kind() != ATTRS {
            return Err(self.refused(&packet, false));
        }
        self.parsed(packet.body().attrs())
    }
    /// Read to the end, in order. Beyond `size` there is one request at a time,
    /// which finds the end, or the rest of a file that grew or tells no size.
    async fn fetch(
        &self,
        handle: &[u8],
        size: u64,
        sink: &mut (dyn AsyncWrite + Send + Unpin),
        meter: &Meter,
    ) -> Step<u64> {
        let request = blob(handle);
        let mut lane = Lane::new(&self.channel);
        let mut slots: VecDeque<Slot> = VecDeque::new();
        let (mut next, mut done, mut ended) = (0_u64, 0_u64, false);
        loop {
            while !ended
                && slots.len() < WINDOW
                && (next < size || slots.back().is_none_or(|slot| slot.offset < size))
            {
                let wanted = match size.saturating_sub(next) {
                    0 => BLOCK,
                    rest => usize::try_from(rest).map_or(BLOCK, |rest| rest.min(BLOCK)),
                };
                let id = self.ask_data(&lane, &request, next, wanted, meter).await?;
                slots.push_back(Slot {
                    id,
                    offset: next,
                    wanted,
                    data: vec![],
                    ended: false,
                });
                next = next.saturating_add(wanted as u64);
            }
            while let Some(slot) = slots.pop_front_if(|slot| slot.ready()) {
                give(sink, slot.data(), meter).await?;
                done += slot.data().len() as u64;
                if slot.ended {
                    flushed(sink, meter).await?;
                    return Ok(done);
                }
            }
            // After the end nothing new is asked for, but there is always a slot
            // that has ended or waits.
            if slots.is_empty() {
                continue;
            }
            let (id, packet) = stoppable(meter, self.next(&mut lane)).await?;
            let Some(slot) = slots.iter_mut().find(|slot| slot.id == id) else {
                return Err(self.lost(Dead::Invalid));
            };
            if packet.kind() != DATA {
                if self.parsed(status(&packet))? != EOF {
                    return Err(self.refused(&packet, false));
                }
                slot.ended = true;
                ended = true;
                continue;
            }
            let got = self.parsed(packet.body().string())?.len();
            let missing = slot.wanted.saturating_sub(slot.data().len());
            if got == 0 || got > missing {
                return Err(self.lost(Dead::Invalid));
            }
            let mut data = packet.0;
            data.truncate(Slot::HEAD + got);
            if slot.data.is_empty() {
                slot.data = data;
            } else {
                slot.data
                    .extend_from_slice(data.get(Slot::HEAD..).unwrap_or_default());
            }
            if got < missing {
                let offset = slot.offset.saturating_add(slot.data().len() as u64);
                slot.id = self
                    .ask_data(&lane, &request, offset, missing - got, meter)
                    .await?;
            }
        }
    }
    async fn ask_data(
        &self,
        lane: &Lane,
        handle: &[u8],
        offset: u64,
        length: usize,
        meter: &Meter,
    ) -> Step<u32> {
        let mut range = offset.to_be_bytes().to_vec();
        number(&mut range, length as u32);
        // Room for the status text of a refusal, even if little is missing.
        let limit = Slot::HEAD + length + 1024;
        stoppable(meter, self.ask(lane, READ_AT, &[handle, &range], limit)).await
    }
    /// Write everything from the source. The first refusal ends it.
    async fn store(
        &self,
        handle: &[u8],
        source: &mut (dyn AsyncRead + Send + Unpin),
        meter: &Meter,
    ) -> Step<u64> {
        let handle = blob(handle);
        let mut lane = Lane::new(&self.channel);
        let mut waiting: HashMap<u32, usize> = HashMap::new();
        let mut block = vec![0; BLOCK];
        let (mut filled, mut offset, mut ended) = (0, 0_u64, false);
        loop {
            let full = filled == BLOCK || (ended && filled > 0);
            if full && waiting.len() < WINDOW {
                let data = block.get(..filled).unwrap_or_default();
                let mut place = offset.to_be_bytes().to_vec();
                number(&mut place, filled as u32);
                let parts = [&handle[..], &place, data];
                let id = stoppable(meter, self.ask(&lane, WRITE_AT, &parts, REPLY)).await?;
                waiting.insert(id, filled);
                offset = offset.saturating_add(filled as u64);
                filled = 0;
                continue;
            }
            if ended && !full && waiting.is_empty() {
                return Ok(offset);
            }
            let rest = block.get_mut(filled..).unwrap_or_default();
            tokio::select! {
                biased;
                () = meter.cancelled() => return Err(Fault::Local(FileFailure::Cancelled)),
                reply = self.next(&mut lane), if !waiting.is_empty() => {
                    let (id, packet) = reply?;
                    self.success(&packet, true)?;
                    meter.add(waiting.remove(&id).unwrap_or(0));
                }
                read = source.read(rest), if !ended && !full => match read {
                    Ok(0) => ended = true,
                    Ok(n) => filled += n,
                    Err(_) => {
                        return Err(Fault::Local(FileFailure::other("the upload could not be read")));
                    }
                },
            }
        }
    }

    async fn create(
        &self,
        path: &str,
        source: &mut (dyn AsyncRead + Send + Unpin),
        mode: Option<u32>,
        meter: &Meter,
        touched: &mut Touched,
    ) -> Step<()> {
        unless_stopped(meter)?;
        if self.attrs(LSTAT, path).await?.is_some() {
            return Err(Fault::Local(FileFailure::Exists));
        }
        *touched = Touched::Temporary;
        let mut temporary = Temporary::create(self, path, meter).await?;
        let mode = mode.unwrap_or(0o644);
        match self.fill(&mut temporary, path, source, mode, meter).await {
            Ok(()) => {
                temporary.published();
                Ok(())
            }
            Err(fault) => {
                temporary.give_up(&fault).await;
                Err(fault)
            }
        }
    }
    async fn fill(
        &self,
        temporary: &mut Temporary,
        path: &str,
        source: &mut (dyn AsyncRead + Send + Unpin),
        mode: u32,
        meter: &Meter,
    ) -> Step<()> {
        let raw = temporary.raw();
        self.store(&raw, source, meter).await?;
        // A server that keeps no permissions still takes the file.
        let moded = self.set_attrs(FSETSTAT, &raw, 4, &[mode & 0o7777]).await;
        permitted(moded)?;
        temporary.close().await?;
        unless_stopped(meter)?;
        // Some servers overwrite, so this is asked again directly before.
        if self.attrs(LSTAT, path).await?.is_some() {
            return Err(Fault::Local(FileFailure::Exists));
        }
        match self.rename_new(&temporary.path, path).await {
            Err(Fault::Answered(refusal)) => {
                let taken = matches!(self.attrs(LSTAT, path).await, Ok(Some(_)));
                Err(Fault::Answered(if taken {
                    FileFailure::Exists
                } else {
                    refusal
                }))
            }
            result => result,
        }
    }
    /// Replace a regular file by writing a sibling and renaming it over the
    /// original, so a failure leaves the original intact. Without `posix-rename`,
    /// or where the server refuses to let a new file stand in for the old one
    /// (read-only original, owner that cannot be kept), the sibling is copied over
    /// the original once it is complete. Only if no sibling may be created does
    /// the source go straight into the original, where a source that ends early
    /// or a cancel damages it. Opening the original truncates it, so that needs a
    /// definite refusal: any timeout or protocol error ends the operation instead.
    async fn replace(
        &self,
        path: &str,
        source: &mut (dyn AsyncRead + Send + Unpin),
        meter: &Meter,
        touched: &mut Touched,
    ) -> Step<()> {
        unless_stopped(meter)?;
        let original = self.regular(path).await?;
        *touched = Touched::Temporary;
        let mut temporary = match Temporary::create(self, path, meter).await {
            Ok(temporary) => temporary,
            // It was not created, and writing in place may be allowed.
            Err(Fault::Answered(FileFailure::PermissionDenied)) => {
                let handle = self.truncate(path, meter, touched).await?;
                self.store(&handle.raw, source, meter).await?;
                return handle.close(true).await;
            }
            Err(Fault::Answered(FileFailure::WriteFailed)) => {
                return Err(Fault::Answered(FileFailure::TemporaryFailed));
            }
            Err(fault) => return Err(fault),
        };
        let refilled = self
            .refill(&mut temporary, path, source, &original, meter)
            .await;
        match refilled {
            Ok(Refill::Published) => {
                temporary.published();
                Ok(())
            }
            Ok(Refill::CopyOver(bytes)) => {
                // Until it says otherwise.
                *touched = Touched::Original;
                let copying = temporary.copy_over(path.into(), bytes);
                let (reached, result) = whole(copying).await?;
                *touched = reached;
                result
            }
            Err(fault) => {
                temporary.give_up(&fault).await;
                Err(fault)
            }
        }
    }
    /// Fill the temporary file and rename it over the original. Failing to store
    /// the data is an error, because it would fail in place too.
    async fn refill(
        &self,
        temporary: &mut Temporary,
        path: &str,
        source: &mut (dyn AsyncRead + Send + Unpin),
        original: &Attrs,
        meter: &Meter,
    ) -> Step<Refill> {
        let raw = temporary.raw();
        let writable = original.mode.is_some_and(|mode| mode & 0o222 != 0);
        let mut renamed = self.channel.features.posix_rename
            && writable
            && permitted(self.adopt(&raw, original.owner).await)?;
        if !renamed {
            // Before the data, so that a refusal does not cost an upload.
            self.writable(path).await?;
        }
        let bytes = self.store(&raw, source, meter).await?;
        if renamed {
            // After the data: writing and changing owner both clear set-id bits.
            let mode = original.mode.unwrap_or(0o600) & 0o7777;
            renamed = permitted(self.set_attrs(FSETSTAT, &raw, 4, &[mode]).await)?;
        }
        if renamed && self.channel.features.fsync {
            self.extended("fsync@openssh.com", &[&raw], true).await?;
        }
        temporary.close().await?;
        unless_stopped(meter)?;
        if renamed && permitted(self.over(&temporary.path, path).await)? {
            return Ok(Refill::Published);
        }
        Ok(Refill::CopyOver(bytes))
    }
    /// Ask the server whether this file may be written, without changing it.
    async fn writable(&self, path: &str) -> Step<()> {
        self.regular(path).await?;
        let handle = self.open(path, WRITE, None).await?;
        tolerate(handle.close(false).await)
    }
    /// Give a new file the owner of the one it replaces.
    async fn adopt(&self, handle: &[u8], owner: Option<(u32, u32)>) -> Step<()> {
        let Some((uid, gid)) = owner else {
            return Ok(());
        };
        if self.fstat(handle).await?.owner == owner {
            return Ok(());
        }
        self.set_attrs(FSETSTAT, handle, 2, &[uid, gid]).await
    }
    async fn copy(
        &self,
        temporary: &str,
        path: &str,
        bytes: u64,
        meter: &Meter,
        touched: &mut Touched,
    ) -> Step<()> {
        // Its size is known, also where the server refuses to tell.
        self.regular(temporary).await?;
        let from = self.open(temporary, READ, None).await?;
        let into = self.truncate(path, meter, touched).await?;
        let (mut near, mut far) = tokio::io::duplex(BLOCK);
        let quiet = Meter::default();
        let reading = async {
            let bytes = self.fetch(&from.raw, bytes, &mut near, &quiet).await?;
            // The writer sees the end.
            let _ = near.shutdown().await;
            Ok(bytes)
        };
        let writing = self.store(&into.raw, &mut far, &quiet);
        let (read, stored) = tokio::try_join!(reading, writing)?;
        if read != bytes || stored != bytes {
            return Err(Fault::Local(FileFailure::Unfinished(None)));
        }
        into.close(true).await
    }
    /// Open the original for writing in place. Nothing can restore it after that.
    async fn truncate(&self, path: &str, meter: &Meter, touched: &mut Touched) -> Step<Handle> {
        self.regular(path).await?;
        unless_stopped(meter)?;
        let before = std::mem::replace(touched, Touched::Original);
        let opened = self.open(path, WRITE | TRUNCATE, None).await;
        if matches!(
            opened,
            Err(Fault::Answered(_) | Fault::Local(_) | Fault::Lost { sent: false, .. })
        ) {
            *touched = before;
        }
        opened
    }
}

fn unless_stopped(meter: &Meter) -> Step<()> {
    if meter.is_cancelled() {
        return Err(Fault::Local(FileFailure::Cancelled));
    }
    Ok(())
}
async fn stoppable<T>(meter: &Meter, step: impl Future<Output = Step<T>>) -> Step<T> {
    tokio::select! {
        biased;
        () = meter.cancelled() => Err(Fault::Local(FileFailure::Cancelled)),
        result = step => result,
    }
}
/// One step of the sink, which must take something in time.
async fn taken<T>(meter: &Meter, step: impl Future<Output = std::io::Result<T>> + Send) -> Step<T> {
    stoppable(meter, async {
        match tokio::time::timeout(SINK, step).await {
            Ok(result) => result
                .map_err(|_| Fault::Local(FileFailure::other("the download could not be stored"))),
            Err(_) => Err(Fault::Local(FileFailure::Cancelled)),
        }
    })
    .await
}
async fn give(
    sink: &mut (dyn AsyncWrite + Send + Unpin),
    mut data: &[u8],
    meter: &Meter,
) -> Step<()> {
    while !data.is_empty() {
        let n = taken(meter, async {
            match sink.write(data).await? {
                0 => Err(std::io::ErrorKind::WriteZero.into()),
                n => Ok(n),
            }
        })
        .await?;
        meter.add(n);
        data = data.get(n..).unwrap_or_default();
    }
    Ok(())
}
async fn flushed(sink: &mut (dyn AsyncWrite + Send + Unpin), meter: &Meter) -> Step<()> {
    taken(meter, sink.flush()).await
}
