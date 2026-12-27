//! One SFTP channel, shared by several operations: requests go through a mutex,
//! and one task hands the replies out by request ID.
use crate::files::{FileFailure, IDLE, lock};
use crate::ssh::SshError;
use std::{
    collections::HashMap,
    sync::{Arc, Mutex},
    time::Duration,
};
use tokio::{
    io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt},
    sync::{Notify, OwnedMutexGuard, mpsc, watch},
    task::AbortHandle,
    time::{Instant, timeout},
};
/// Largest reply that is accepted at all. Listings can be long.
pub(super) const PACKET: usize = 1024 * 1024;
/// Time for the connection to say why the channel ended.
const REASON: Duration = Duration::from_secs(1);
type Reader = Box<dyn AsyncRead + Send + Unpin>;
type Writer = Box<dyn AsyncWrite + Send + Unpin>;

/// Why a session cannot be used any more.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum Dead {
    /// None: only the channel ended, or the reason is not known.
    Ended(Option<SshError>),
    /// A request was outstanding and nothing arrived for [`IDLE`].
    Timeout,
    /// The server broke the protocol, so it is not known what it did.
    Invalid,
}
impl Dead {
    /// For an operation that changed nothing.
    pub(super) fn reading(self) -> FileFailure {
        match self {
            Self::Ended(Some(reason)) => FileFailure::Ssh(reason),
            Self::Ended(None) => FileFailure::other("the SFTP session ended unexpectedly"),
            Self::Timeout => FileFailure::Timeout,
            Self::Invalid => FileFailure::other("the server sent an invalid SFTP reply"),
        }
    }
    /// For an operation that the server may have carried out in part.
    pub(super) fn changing(self) -> FileFailure {
        match self {
            Self::Ended(reason) => FileFailure::Unfinished(reason),
            // Its text asks to check the destination too.
            Self::Timeout => FileFailure::Timeout,
            Self::Invalid => FileFailure::Unfinished(None),
        }
    }
}

pub(super) fn number(b: &mut Vec<u8>, n: u32) {
    b.extend(n.to_be_bytes());
}
pub(super) fn string(b: &mut Vec<u8>, s: &[u8]) {
    number(b, s.len() as u32);
    b.extend(s);
}
/// Reads fields; anything missing is a broken protocol.
pub(super) struct Cursor<'a>(pub(super) &'a [u8]);
impl<'a> Cursor<'a> {
    fn take(&mut self, n: usize) -> Result<&'a [u8], Dead> {
        let (a, b) = self.0.split_at_checked(n).ok_or(Dead::Invalid)?;
        self.0 = b;
        Ok(a)
    }
    pub(super) fn number(&mut self) -> Result<u32, Dead> {
        let bytes = self.take(4)?.try_into().map_err(|_| Dead::Invalid)?;
        Ok(u32::from_be_bytes(bytes))
    }
    pub(super) fn long(&mut self) -> Result<u64, Dead> {
        let bytes = self.take(8)?.try_into().map_err(|_| Dead::Invalid)?;
        Ok(u64::from_be_bytes(bytes))
    }
    pub(super) fn string(&mut self) -> Result<&'a [u8], Dead> {
        let n = self.number()? as usize;
        self.take(n)
    }
    pub(super) fn attrs(&mut self) -> Result<Attrs, Dead> {
        let flags = self.number()?;
        if flags & !0x8000_000f != 0 {
            return Err(Dead::Invalid);
        }
        let mut attrs = Attrs::default();
        if flags & 1 != 0 {
            attrs.size = Some(self.long()?);
        }
        if flags & 2 != 0 {
            attrs.owner = Some((self.number()?, self.number()?));
        }
        if flags & 4 != 0 {
            attrs.mode = Some(self.number()?);
        }
        if flags & 8 != 0 {
            self.number()?;
            attrs.modified = Some(self.number()?);
        }
        if flags & 0x8000_0000 != 0 {
            let n = self.number()?;
            if n > 128 {
                return Err(Dead::Invalid);
            }
            for _ in 0..n {
                self.string()?;
                self.string()?;
            }
        }
        Ok(attrs)
    }
}
#[derive(Clone, Copy, Debug, Default)]
pub(super) struct Attrs {
    pub(super) size: Option<u64>,
    pub(super) owner: Option<(u32, u32)>,
    pub(super) mode: Option<u32>,
    pub(super) modified: Option<u32>,
}

/// A reply that belongs to a request: its kind, the ID and the body.
#[derive(Debug)]
pub(super) struct Packet(pub(super) Vec<u8>);
impl Packet {
    pub(super) const HEAD: usize = 5;
    pub(super) fn kind(&self) -> u8 {
        self.0.first().copied().unwrap_or(0)
    }
    pub(super) fn body(&self) -> Cursor<'_> {
        Cursor(self.0.get(Self::HEAD..).unwrap_or_default())
    }
}
type Answer = (u32, Result<Packet, Dead>);

struct Waiter {
    /// Its receiver is gone if the caller was dropped. The reply is then too.
    replies: mpsc::UnboundedSender<Answer>,
    /// The largest reply that the request can have.
    limit: usize,
}
struct Table {
    pending: HashMap<u32, Waiter>,
    next: u32,
    /// When something arrived, or began to be awaited.
    since: Instant,
    /// The channel has ended. `dead` follows once the reason is known.
    ended: bool,
    dead: Option<Dead>,
}
struct Link {
    table: Mutex<Table>,
    dead: watch::Sender<bool>,
    /// A first request is outstanding.
    woken: Notify,
    /// The input is broken. The reader finds out why.
    failed: Notify,
}
impl Link {
    /// None: the session is gone, and [`Self::explained`] tells why.
    fn register(&self, replies: &mpsc::UnboundedSender<Answer>, limit: usize) -> Option<u32> {
        let mut table = lock(&self.table);
        if table.ended || table.dead.is_some() {
            return None;
        }
        let mut id = table.next;
        while table.pending.contains_key(&id) {
            id = id.wrapping_add(1);
        }
        table.next = id.wrapping_add(1);
        if table.pending.is_empty() {
            table.since = Instant::now();
            self.woken.notify_one();
        }
        let replies = replies.clone();
        table.pending.insert(id, Waiter { replies, limit });
        Some(id)
    }
    fn end(&self) {
        lock(&self.table).ended = true;
    }
    /// Why the session is gone. Only call it if it is, or is about to be.
    async fn explained(&self) -> Dead {
        // The sender lives as long as `self`.
        let _ = self.dead.subscribe().wait_for(|dead| *dead).await;
        let why = lock(&self.table).dead.clone();
        why.unwrap_or(Dead::Ended(None))
    }
    fn heard(&self) {
        lock(&self.table).since = Instant::now();
    }
    /// Resolves once a request has been outstanding in silence for too long.
    async fn overdue(&self) {
        loop {
            let since = {
                let table = lock(&self.table);
                (!table.pending.is_empty()).then_some(table.since)
            };
            let Some(since) = since else {
                self.woken.notified().await;
                continue;
            };
            let deadline = since + IDLE;
            if Instant::now() >= deadline {
                return;
            }
            tokio::time::sleep_until(deadline).await;
        }
    }
    fn limit(&self, id: u32) -> Option<usize> {
        lock(&self.table).pending.get(&id).map(|w| w.limit)
    }
    fn deliver(&self, id: u32, packet: Packet) {
        if let Some(waiter) = lock(&self.table).pending.remove(&id) {
            let _ = waiter.replies.send((id, Ok(packet)));
        }
    }
    /// The first reason stays. Every waiter gets it, and nothing more is sent.
    fn kill(&self, why: Dead) -> Dead {
        let mut table = lock(&self.table);
        let why = table.dead.get_or_insert(why).clone();
        for (id, waiter) in table.pending.drain() {
            let _ = waiter.replies.send((id, Err(why.clone())));
        }
        drop(table);
        self.dead.send_replace(true);
        why
    }
}

struct Outbox {
    input: Writer,
    frame: Vec<u8>,
    sent: usize,
    broken: bool,
}
impl Outbox {
    /// Can be continued if it is dropped.
    async fn flush(&mut self, link: &Link) {
        let mut dead = link.dead.subscribe();
        let write = async {
            while let Some(rest) = self.frame.get(self.sent..).filter(|rest| !rest.is_empty()) {
                match self.input.write(rest).await? {
                    0 => return Err(std::io::ErrorKind::WriteZero.into()),
                    n => self.sent += n,
                }
            }
            self.input.flush().await
        };
        let done = tokio::select! {
            biased;
            _ = dead.wait_for(|dead| *dead) => false,
            result = write => {
                if result.is_err() {
                    link.failed.notify_one();
                }
                result.is_ok()
            }
        };
        self.broken |= !done;
        self.frame.clear();
        self.sent = 0;
    }
}
/// The only one who may write. If the caller goes away in the middle of a frame,
/// a task writes the rest, or nobody could use the channel any more.
struct Sending {
    outbox: Option<OwnedMutexGuard<Outbox>>,
    link: Arc<Link>,
}
impl Drop for Sending {
    fn drop(&mut self) {
        let runtime = tokio::runtime::Handle::try_current();
        if let (Some(mut outbox), Ok(runtime)) = (self.outbox.take(), runtime) {
            let link = self.link.clone();
            runtime.spawn(async move { outbox.flush(&link).await });
        }
    }
}

/// What the server offers.
#[derive(Clone, Copy, Debug, Default)]
pub(super) struct Features {
    pub(super) posix_rename: bool,
    pub(super) fsync: bool,
    pub(super) statvfs: bool,
}
pub(super) struct Channel {
    pub(super) features: Features,
    link: Arc<Link>,
    outbox: Arc<tokio::sync::Mutex<Outbox>>,
    reader: AbortHandle,
    closed: watch::Receiver<Option<SshError>>,
}
impl Drop for Channel {
    fn drop(&mut self) {
        self.reader.abort();
        self.link.dead.send_replace(true);
    }
}
impl Channel {
    pub(super) async fn open(
        input: impl AsyncWrite + Send + Unpin + 'static,
        output: impl AsyncRead + Send + Unpin + 'static,
        closed: watch::Receiver<Option<SshError>>,
    ) -> Result<Self, FileFailure> {
        let (mut input, mut output): (Writer, Reader) = (Box::new(input), Box::new(output));
        let features = match greet(&mut input, &mut output).await {
            Ok(features) => features,
            Err(why) => {
                drop((input, output));
                return Err(match why {
                    Dead::Ended(_) => match lost(closed).await {
                        Some(reason) => FileFailure::Ssh(reason),
                        None => FileFailure::other(
                            "the server ended the SFTP session. Check that SFTP is enabled for this user",
                        ),
                    },
                    Dead::Invalid => {
                        FileFailure::other("the server did not answer as an SFTP version 3 server")
                    }
                    Dead::Timeout => FileFailure::Timeout,
                });
            }
        };
        let link = Arc::new(Link {
            table: Mutex::new(Table {
                pending: HashMap::new(),
                next: 1,
                since: Instant::now(),
                ended: false,
                dead: None,
            }),
            dead: watch::Sender::new(false),
            woken: Notify::new(),
            failed: Notify::new(),
        });
        let reader = tokio::spawn(route(output, link.clone(), closed.clone()));
        Ok(Self {
            features,
            link,
            outbox: Arc::new(tokio::sync::Mutex::new(Outbox {
                input,
                frame: vec![],
                sent: 0,
                broken: false,
            })),
            reader: reader.abort_handle(),
            closed,
        })
    }
    pub(super) fn closed(&self) -> bool {
        let gone = {
            let table = lock(&self.link.table);
            table.ended || table.dead.is_some()
        };
        gone || self.closed.borrow().is_some()
    }
    /// The server broke the protocol: nothing more may be sent.
    pub(super) fn kill(&self, why: Dead) -> Dead {
        self.link.kill(why)
    }
    async fn send(
        &self,
        kind: u8,
        parts: &[&[u8]],
        replies: &mpsc::UnboundedSender<Answer>,
        limit: usize,
    ) -> Result<u32, Dead> {
        let mut outbox = self.outbox.clone().lock_owned().await;
        let id = match outbox.broken {
            // The reader ends the session, if it has not yet.
            true => None,
            false => self.link.register(replies, limit),
        };
        let Some(id) = id else {
            drop(outbox);
            return Err(self.link.explained().await);
        };
        let length = Packet::HEAD + parts.iter().map(|part| part.len()).sum::<usize>();
        number(&mut outbox.frame, length as u32);
        outbox.frame.push(kind);
        number(&mut outbox.frame, id);
        for part in parts {
            outbox.frame.extend_from_slice(part);
        }
        let mut sending = Sending {
            outbox: Some(outbox),
            link: self.link.clone(),
        };
        if let Some(outbox) = &mut sending.outbox {
            outbox.flush(&self.link).await;
        }
        sending.outbox = None;
        Ok(id)
    }
}

/// The requests of one operation. Dropping it gives up on their replies.
pub(super) struct Lane {
    channel: Arc<Channel>,
    sender: mpsc::UnboundedSender<Answer>,
    replies: mpsc::UnboundedReceiver<Answer>,
}
impl Lane {
    pub(super) fn new(channel: &Arc<Channel>) -> Self {
        let (sender, replies) = mpsc::unbounded_channel();
        Self {
            channel: channel.clone(),
            sender,
            replies,
        }
    }
    /// Returns once the channel took the request. An error means that it was
    /// not sent. If the session ends later, [`Self::next`] tells.
    pub(super) async fn send(&self, kind: u8, parts: &[&[u8]], limit: usize) -> Result<u32, Dead> {
        self.channel.send(kind, parts, &self.sender, limit).await
    }
    /// The next reply to any of the requests. Loses nothing if it is dropped.
    pub(super) async fn next(&mut self) -> Result<(u32, Packet), Dead> {
        match self.replies.recv().await {
            Some((id, reply)) => reply.map(|packet| (id, packet)),
            None => Err(Dead::Invalid),
        }
    }
}

async fn greet(input: &mut Writer, output: &mut Reader) -> Result<Features, Dead> {
    async fn within<T>(step: impl Future<Output = std::io::Result<T>>) -> Result<T, Dead> {
        match timeout(IDLE, step).await {
            Ok(result) => result.map_err(|_| Dead::Ended(None)),
            Err(_) => Err(Dead::Timeout),
        }
    }
    within(async {
        input.write_all(&[0, 0, 0, 5, 1, 0, 0, 0, 3]).await?;
        input.flush().await
    })
    .await?;
    let size = within(output.read_u32()).await? as usize;
    if !(5..=PACKET).contains(&size) {
        return Err(Dead::Invalid);
    }
    let mut version = vec![0; size];
    within(output.read_exact(&mut version)).await?;
    let extensions = version.strip_prefix(&[2, 0, 0, 0, 3]);
    let mut extensions = Cursor(extensions.ok_or(Dead::Invalid)?);
    let mut features = Features::default();
    while !extensions.0.is_empty() {
        let extension = (extensions.string()?, extensions.string()?);
        features.posix_rename |= extension == (b"posix-rename@openssh.com", b"1");
        features.fsync |= extension == (b"fsync@openssh.com", b"1");
        features.statvfs |= extension == (b"statvfs@openssh.com", b"2");
    }
    Ok(features)
}

/// Why the connection of the channel is gone. None if only the channel ended.
/// That can be known just before the connection is marked as closed.
async fn lost(mut closed: watch::Receiver<Option<SshError>>) -> Option<SshError> {
    let reason = timeout(REASON, closed.wait_for(Option::is_some)).await;
    // Without a sender nobody can tell any more, and the connection is gone.
    reason
        .ok()?
        .map_or(Some(SshError::Closed), |reason| reason.clone())
}

async fn route(mut output: Reader, link: Arc<Link>, closed: watch::Receiver<Option<SshError>>) {
    let why = loop {
        if let Err(why) = one(&mut output, &link).await {
            break why;
        }
    };
    drop(output);
    let why = match why {
        Dead::Ended(_) => {
            // Only the explanation has to wait.
            link.end();
            Dead::Ended(lost(closed).await)
        }
        why => why,
    };
    link.kill(why);
}
async fn one(output: &mut Reader, link: &Link) -> Result<(), Dead> {
    let mut length = [0; 4];
    fill(output, &mut length, link).await?;
    let mut head = [0; Packet::HEAD];
    fill(output, &mut head, link).await?;
    let id = Cursor(head.get(1..).unwrap_or_default()).number()?;
    let length = u32::from_be_bytes(length) as usize;
    // Never asked for, or answered already.
    let limit = link.limit(id).ok_or(Dead::Invalid)?;
    if !(Packet::HEAD..=limit).contains(&length) {
        return Err(Dead::Invalid);
    }
    let mut packet = head.to_vec();
    packet.resize(length, 0);
    if let Some(body) = packet.get_mut(Packet::HEAD..) {
        fill(output, body, link).await?;
    }
    link.deliver(id, Packet(packet));
    Ok(())
}
async fn fill(output: &mut Reader, buffer: &mut [u8], link: &Link) -> Result<(), Dead> {
    let mut at = 0;
    while let Some(rest) = buffer.get_mut(at..).filter(|rest| !rest.is_empty()) {
        tokio::select! {
            biased;
            read = output.read(rest) => match read {
                Ok(n @ 1..) => at += n,
                _ => return Err(Dead::Ended(None)),
            },
            () = link.failed.notified() => return Err(Dead::Ended(None)),
            () = link.overdue() => return Err(Dead::Timeout),
        }
        link.heard();
    }
    Ok(())
}
