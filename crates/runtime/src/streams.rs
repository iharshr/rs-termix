//! Everything the runtime sends while it happens: output, statistics, jobs and
//! transfers over one WebSocket route, and downloads over one GET route.
//!
//! A browser cannot add the bearer token to a WebSocket or to a link. Both
//! routes therefore take a ticket that an authorized request got before. It is
//! used once, lives shortly and is bound to a permission.
use crate::{App, error};
use axum::{
    Router,
    body::{Body, Bytes},
    extract::{
        Path, State,
        ws::{Message, WebSocket, WebSocketUpgrade},
    },
    http::{HeaderMap, StatusCode, header},
    response::{IntoResponse, Response},
    routing::get,
};
use futures_util::{FutureExt, Sink, SinkExt, Stream, StreamExt, future::BoxFuture, stream};
use serde::Serialize;
use std::{
    collections::{HashMap, VecDeque},
    io,
    pin::{Pin, pin},
    sync::{Arc, Mutex, MutexGuard},
    time::Duration,
};
use tokio::{
    sync::{OwnedSemaphorePermit, Semaphore, mpsc, watch},
    task::{AbortHandle, JoinHandle},
    time::{Instant, MissedTickBehavior, interval_at, sleep_until, timeout, timeout_at},
};

/// The most that one batch holds, in the bytes that `push` was told.
const BATCH: usize = 256 * 1024;
/// Items in one batch and in one feed, for items that count few bytes.
const BATCH_ITEMS: usize = 8 * 1024;
const FEED_ITEMS: usize = 64 * 1024;
/// How long a batch collects more once it has something.
const GATHER: Duration = Duration::from_millis(50);

/// Tickets that wait for their use, for streams and for downloads each.
const PENDING: usize = 64;
const STREAM_TICKET: Duration = Duration::from_secs(30);
const DOWNLOAD_TICKET: Duration = Duration::from_secs(60);
const SOCKETS: usize = 64;
const SLOTS: usize = 2;

/// The page must send its ticket within this time.
const FIRST_FRAME: Duration = Duration::from_secs(10);
const PING: Duration = Duration::from_secs(30);
/// A page that takes nothing for this long loses its socket.
const SEND: Duration = Duration::from_secs(60);
/// A browser that takes nothing of a download for this long loses it.
const SINK: Duration = Duration::from_secs(10 * 60);
/// The most of a download that the server holds unsent: pieces and their size.
/// hyper asks the body for nothing more once it holds 16 pieces or about
/// 400 KiB, and would then not see that a paused download was stopped.
const PIECES: usize = 4;
const PIECE: usize = 32 * 1024;
const CLOSE: Duration = Duration::from_secs(2);
/// A page sends nothing but its ticket.
const CLIENT_FRAME: usize = 1024;
/// A full batch stays below this, even when JSON has to escape much of it.
const SERVER_FRAME: usize = 4 * 1024 * 1024;

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(|e| e.into_inner())
}

// Feeds

/// Why a stream ended. The message is shown, so it never holds a secret.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct End {
    pub code: &'static str,
    pub message: String,
}
impl End {
    pub(crate) fn new(code: &'static str, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
        }
    }
    /// The last frame of a stream.
    pub(crate) fn frame(&self) -> String {
        serde_json::json!({"type": "end", "code": self.code, "message": self.message}).to_string()
    }
    fn failed() -> Self {
        Self::new("failed", "The stream could not be shown.")
    }
}

struct Entry<T> {
    number: u64,
    /// Bytes of all items before this one since the feed began.
    before: u64,
    bytes: usize,
    item: T,
}
struct Ring<T> {
    entries: VecDeque<Entry<T>>,
    /// The number of the next item.
    next: u64,
    /// Bytes of all items since the feed began, without those never kept.
    total: u64,
    /// Bytes kept now.
    bytes: usize,
    closed: bool,
    end: Option<End>,
}
struct Shared<T> {
    ring: Mutex<Ring<T>>,
    changed: watch::Sender<()>,
    readers: watch::Sender<usize>,
}

/// Bounded ring. push never waits: the oldest items are dropped and counted.
///
/// Items are numbered from 0. Dropping the feed ends its readers as `close`
/// does, without an `End`, so that a producer that fails leaves nobody waiting.
pub(crate) struct Feed<T> {
    shared: Arc<Shared<T>>,
    limit: usize,
}
impl<T: Clone + Send + 'static> Feed<T> {
    pub(crate) fn new(limit_bytes: usize) -> Self {
        Self {
            shared: Arc::new(Shared {
                ring: Mutex::new(Ring {
                    entries: VecDeque::new(),
                    next: 0,
                    total: 0,
                    bytes: 0,
                    closed: false,
                    end: None,
                }),
                changed: watch::Sender::new(()),
                readers: watch::Sender::new(0),
            }),
            limit: limit_bytes,
        }
    }
    /// An item that no batch can hold (256 KiB) or that is larger than the
    /// whole feed is not kept, only counted as skipped.
    pub(crate) fn push(&self, item: T, bytes: usize) {
        let bytes = bytes.max(1);
        {
            let mut ring = lock(&self.shared.ring);
            if ring.closed {
                return;
            }
            let number = ring.next;
            ring.next += 1;
            if bytes <= self.limit.min(BATCH) {
                while ring.bytes + bytes > self.limit || ring.entries.len() >= FEED_ITEMS {
                    let Some(old) = ring.entries.pop_front() else {
                        break;
                    };
                    ring.bytes -= old.bytes;
                }
                let before = ring.total;
                ring.total += bytes as u64;
                ring.bytes += bytes;
                ring.entries.push_back(Entry {
                    number,
                    before,
                    bytes,
                    item,
                });
            }
        }
        self.shared.changed.send_replace(());
    }
    /// Readers still get what is kept, then the end. Only the first call counts.
    pub(crate) fn close(&self, end: End) {
        self.shared.finish(Some(end));
    }
    /// `None`: everything kept. A number continues after a break: what is gone
    /// since then counts as skipped, and one from the future means from now on.
    pub(crate) fn read(&self, from: Option<u64>) -> Reader<T> {
        let next = {
            let ring = lock(&self.shared.ring);
            let oldest = ring.entries.front().map_or(ring.next, |e| e.number);
            from.map_or(oldest, |from| from.min(ring.next))
        };
        self.shared.readers.send_modify(|n| *n += 1);
        Reader {
            changed: self.shared.changed.subscribe(),
            shared: self.shared.clone(),
            next,
        }
    }
    /// Producers stop at 0. It is also 0 before the first `read`.
    pub(crate) fn readers(&self) -> watch::Receiver<usize> {
        self.shared.readers.subscribe()
    }
}
impl<T> Drop for Feed<T> {
    fn drop(&mut self) {
        self.shared.finish(None);
    }
}
impl<T> Shared<T> {
    fn finish(&self, end: Option<End>) {
        {
            let mut ring = lock(&self.ring);
            if ring.closed {
                return;
            }
            ring.closed = true;
            ring.end = end;
        }
        self.changed.send_replace(());
    }
}

/// Items with consecutive numbers from `first` on.
pub(crate) struct Batch<T> {
    /// Items lost since the batch before. A batch can hold only this count.
    pub skipped: u64,
    pub first: u64,
    pub items: Vec<T>,
}

pub(crate) struct Reader<T> {
    shared: Arc<Shared<T>>,
    changed: watch::Receiver<()>,
    next: u64,
}
impl<T: Clone> Reader<T> {
    /// Waits for data, then up to 50 ms more, and returns at most 256 KiB.
    /// `None` after the last item of a closed feed. Nothing is lost when the
    /// future is dropped.
    pub(crate) async fn next(&mut self) -> Option<Batch<T>> {
        let mut until: Option<Instant> = None;
        loop {
            // Before the look at the ring, so that no later change is missed.
            self.changed.borrow_and_update();
            {
                let ring = lock(&self.shared.ring);
                if ring.next > self.next {
                    let deadline = *until.get_or_insert_with(|| Instant::now() + GATHER);
                    if ring.closed || ring.full(self.next) || Instant::now() >= deadline {
                        let batch = ring.batch(self.next);
                        self.next = batch.first + batch.items.len() as u64;
                        return Some(batch);
                    }
                } else if ring.closed {
                    return None;
                }
            }
            // The sender lives in `shared`, so waiting never fails.
            match until {
                Some(deadline) => {
                    let _ = timeout_at(deadline, self.changed.changed()).await;
                }
                None => {
                    let _ = self.changed.changed().await;
                }
            }
        }
    }
}
impl<T> Reader<T> {
    /// Known once `next` returned `None`. Still nothing if the producer went
    /// away without a reason.
    pub(crate) fn end(&self) -> Option<End> {
        lock(&self.shared.ring).end.clone()
    }
}
impl<T> Drop for Reader<T> {
    fn drop(&mut self) {
        self.shared
            .readers
            .send_modify(|n| *n = n.saturating_sub(1));
    }
}
impl<T> Ring<T> {
    fn position(&self, from: u64) -> usize {
        self.entries.partition_point(|e| e.number < from)
    }
    /// More data would not make the next batch larger.
    fn full(&self, from: u64) -> bool {
        let start = self.position(from);
        self.entries.get(start).is_some_and(|e| {
            self.total - e.before >= BATCH as u64 || self.entries.len() - start >= BATCH_ITEMS
        })
    }
}
impl<T: Clone> Ring<T> {
    fn batch(&self, from: u64) -> Batch<T> {
        let start = self.position(from);
        let first = self.entries.get(start).map_or(self.next, |e| e.number);
        let (mut items, mut bytes) = (Vec::new(), 0);
        for (number, entry) in (first..).zip(self.entries.range(start..)) {
            bytes += entry.bytes;
            if entry.number != number || bytes > BATCH || items.len() >= BATCH_ITEMS {
                break;
            }
            items.push(entry.item.clone());
        }
        Batch {
            skipped: first.saturating_sub(from),
            first,
            items,
        }
    }
}

// Frames

pub(crate) type Frames = Pin<Box<dyn Stream<Item = String> + Send>>;

/// The frames of a reader, then the end. `encode` answers with the frames of a
/// batch, which can be none. `None` is for a batch that has no JSON form and
/// ends the stream.
pub(crate) fn frames<T, F>(reader: Reader<T>, encode: F) -> Frames
where
    T: Clone + Send + 'static,
    F: FnMut(Batch<T>) -> Option<Vec<String>> + Send + 'static,
{
    let batches = stream::unfold(Some((reader, encode)), |state| async move {
        let (mut reader, mut encode) = state?;
        let end = match reader.next().await {
            Some(batch) => match encode(batch) {
                Some(frames) => return Some((frames, Some((reader, encode)))),
                None => End::failed(),
            },
            None => reader
                .end()
                .unwrap_or_else(|| End::new("closed", "The stream stopped.")),
        };
        Some((vec![end.frame()], None))
    });
    Box::pin(batches.flat_map(stream::iter))
}
/// `log` and `output`: `{"type","first","skipped","lines"}`. A batch that only
/// counts lost lines has a frame too, since the page shows the gap.
pub(crate) fn lines<T: Serialize>(kind: &'static str, batch: &Batch<T>) -> Option<Vec<String>> {
    #[derive(Serialize)]
    struct Frame<'a, T> {
        r#type: &'static str,
        first: u64,
        skipped: u64,
        lines: &'a [T],
    }
    let frame = serde_json::to_string(&Frame {
        r#type: kind,
        first: batch.first,
        skipped: batch.skipped,
        lines: &batch.items,
    });
    Some(vec![frame.ok()?])
}
/// `stats`, `transfers` and `hosts`: `{"type","items"}`, and nothing without
/// items.
///
/// This frame cannot say that something was lost. When `Batch::skipped` is not
/// 0, the encoder must pass the full present state here, not `Batch::items`.
pub(crate) fn items<T: Serialize>(kind: &'static str, items: &[T]) -> Option<Vec<String>> {
    #[derive(Serialize)]
    struct Frame<'a, T> {
        r#type: &'static str,
        items: &'a [T],
    }
    if items.is_empty() {
        return Some(vec![]);
    }
    let frame = serde_json::to_string(&Frame {
        r#type: kind,
        items,
    });
    Some(vec![frame.ok()?])
}

// Tickets

/// The permission of a ticket: checked when it is issued AND when it is used.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Access {
    Terminal,
    Docker,
    Projects,
}
/// Whether a permission is on right now.
type Allowed = Arc<dyn Fn(Access) -> bool + Send + Sync>;

struct Held<T> {
    until: Instant,
    value: T,
    /// Stops the clock of a ticket that is gone.
    _timer: Task,
}
/// A task that ends with its owner.
struct Task(AbortHandle);
impl Drop for Task {
    fn drop(&mut self) {
        self.0.abort();
    }
}
/// Values that wait for one use. An unused one is dropped when its time is up
/// and not with the next request: it can hold a download slot or a reader.
struct Tickets<T> {
    life: Duration,
    pending: Arc<Mutex<HashMap<String, Held<T>>>>,
}
impl<T: Send + 'static> Tickets<T> {
    fn new(life: Duration) -> Self {
        Self {
            life,
            pending: Default::default(),
        }
    }
    fn insert(&self, value: T) -> Option<String> {
        // Outside of the runtime nothing could end the ticket.
        let runtime = tokio::runtime::Handle::try_current().ok()?;
        let ticket = format!("{}{}", uuid::Uuid::new_v4(), uuid::Uuid::new_v4());
        let mut pending = lock(&self.pending);
        if pending.len() >= PENDING {
            return None;
        }
        let until = Instant::now() + self.life;
        let (all, key) = (Arc::downgrade(&self.pending), ticket.clone());
        let timer = runtime.spawn(async move {
            sleep_until(until).await;
            if let Some(all) = all.upgrade() {
                // The lock is free again before the value is dropped.
                let late = lock(&all).remove(&key);
                drop(late);
            }
        });
        let held = Held {
            until,
            value,
            _timer: Task(timer.abort_handle()),
        };
        pending.insert(ticket.clone(), held);
        Some(ticket)
    }
    fn take(&self, ticket: &str) -> Option<T> {
        let held = lock(&self.pending).remove(ticket)?;
        (Instant::now() < held.until).then_some(held.value)
    }
    fn clear(&self) {
        let all = std::mem::take(&mut *lock(&self.pending));
        drop(all);
    }
}

// Streams

type Start = Box<dyn FnOnce() -> BoxFuture<'static, Frames> + Send>;
struct Waiting {
    id: String,
    access: Access,
    start: Start,
}
/// The reply to a request for a stream. The page opens `/api/stream/{id}` and
/// sends `ticket` as its first text frame.
#[derive(Serialize)]
pub(crate) struct StreamTicket {
    pub id: String,
    pub ticket: String,
}

#[derive(Clone)]
pub(crate) struct Gateway {
    allowed: Allowed,
    tickets: Arc<Tickets<Waiting>>,
    sockets: Arc<Semaphore>,
}
impl Gateway {
    pub(crate) fn new(allowed: impl Fn(Access) -> bool + Send + Sync + 'static) -> Self {
        Self {
            allowed: Arc::new(allowed),
            tickets: Arc::new(Tickets::new(STREAM_TICKET)),
            sockets: Arc::new(Semaphore::new(SOCKETS)),
        }
    }
    /// A ticket for 30 s and one use. `None` without the permission, or while
    /// 64 tickets wait. `start` runs when the page connects. It is dropped,
    /// also in the middle, when the page goes away.
    pub(crate) fn issue(
        &self,
        access: Access,
        start: impl FnOnce() -> BoxFuture<'static, Frames> + Send + 'static,
    ) -> Option<StreamTicket> {
        if !(self.allowed)(access) {
            return None;
        }
        let id = uuid::Uuid::new_v4().to_string();
        let ticket = self.tickets.insert(Waiting {
            id: id.clone(),
            access,
            start: Box::new(start),
        })?;
        Some(StreamTicket { id, ticket })
    }
    /// A ticket is gone after this, also when it was meant for another stream.
    fn take(&self, ticket: &str, id: &str) -> Option<Start> {
        let waiting = self.tickets.take(ticket)?;
        (waiting.id == id && (self.allowed)(waiting.access)).then_some(waiting.start)
    }
}

/// Both routes. They need no bearer token: `guard` lets their prefixes pass.
pub(crate) fn routes() -> Router<App> {
    Router::new()
        .route("/api/stream/{id}", get(upgrade))
        // Without its own answer, HEAD would run the handler of GET.
        .route("/api/files/download/{ticket}", get(download).head(no_head))
}

async fn upgrade(
    State(app): State<App>,
    Path(id): Path<String>,
    headers: HeaderMap,
    ws: WebSocketUpgrade,
) -> Response {
    if ![Access::Terminal, Access::Docker, Access::Projects]
        .into_iter()
        .any(|access| (app.streams.allowed)(access))
    {
        return error(
            StatusCode::FORBIDDEN,
            "Streams are off. Restart serve with --enable-terminal, --enable-docker or --enable-projects.",
        );
    }
    // `guard` accepts a missing Origin. A browser always sends one here.
    if headers.get(header::ORIGIN).and_then(|v| v.to_str().ok())
        != Some(format!("http://{}", app.authority).as_str())
    {
        return error(StatusCode::FORBIDDEN, "Matching Origin required");
    }
    let Ok(place) = app.streams.sockets.clone().try_acquire_owned() else {
        return error(StatusCode::TOO_MANY_REQUESTS, "Too many open streams");
    };
    ws.max_message_size(CLIENT_FRAME)
        .max_frame_size(CLIENT_FRAME)
        .on_upgrade(move |socket| async move {
            let _place = place;
            serve(app.streams, id, socket).await;
        })
        .into_response()
}

async fn serve(gateway: Gateway, id: String, socket: WebSocket) {
    let (mut out, mut input) = socket.split();
    let first = timeout(FIRST_FRAME, input.next()).await;
    if let Ok(Some(Ok(Message::Text(ticket)))) = first
        && let Some(start) = gateway.take(ticket.as_str(), &id)
    {
        // The page has nothing more to say. Any other frame, a failure and a
        // closed connection all end the stream and drop its reader.
        let gone = async {
            while let Some(Ok(Message::Ping(_) | Message::Pong(_))) = input.next().await {}
        };
        tokio::select! {
            () = gone => {}
            () = deliver(&mut out, start) => {}
        }
    }
    // Wait for the answer, or the last frames could be lost with the connection.
    let close = async {
        if out.send(Message::Close(None)).await.is_ok() {
            while let Some(Ok(_)) = input.next().await {}
        }
    };
    let _ = timeout(CLOSE, close).await;
}

/// Send every frame, one at a time, with pings in between.
async fn deliver(out: &mut (impl Sink<Message> + Unpin), start: Start) {
    // Flattened, so that a slow start gets its pings as well.
    let mut frames = pin!(start().into_stream().flatten());
    let mut ping = interval_at(Instant::now() + PING, PING);
    ping.set_missed_tick_behavior(MissedTickBehavior::Delay);
    loop {
        let (message, last) = tokio::select! {
            biased;
            _ = ping.tick() => (Message::Ping(Bytes::new()), false),
            frame = frames.next() => match frame {
                Some(frame) if frame.len() <= SERVER_FRAME => {
                    (Message::Text(frame.into()), false)
                }
                Some(_) => (Message::Text(End::failed().frame().into()), true),
                None => return,
            },
        };
        if !matches!(timeout(SEND, out.send(message)).await, Ok(Ok(()))) || last {
            return;
        }
    }
}

// Downloads

pub(crate) struct Download {
    pub access: Access,
    pub name: String,
    pub content_type: &'static str,
    pub length: Option<u64>,
    pub body: Box<dyn FnOnce() -> BoxFuture<'static, anyhow::Result<Body>> + Send>,
}

#[derive(Clone)]
pub(crate) struct Downloads {
    allowed: Allowed,
    slots: Arc<Semaphore>,
    tickets: Arc<Tickets<(Download, OwnedSemaphorePermit)>>,
    /// Stays true after `clear`.
    stop: watch::Sender<bool>,
}
impl Downloads {
    pub(crate) fn new(allowed: impl Fn(Access) -> bool + Send + Sync + 'static) -> Self {
        Self {
            allowed: Arc::new(allowed),
            slots: Arc::new(Semaphore::new(SLOTS)),
            tickets: Arc::new(Tickets::new(DOWNLOAD_TICKET)),
            stop: watch::Sender::new(false),
        }
    }
    /// One of two, for Files and Docker together.
    pub(crate) fn slot(&self) -> Option<OwnedSemaphorePermit> {
        self.slots.clone().try_acquire_owned().ok()
    }
    /// A ticket for 60 s and one use. `None` without the permission, while 64
    /// tickets wait, or after `clear`. The slot is free again when the download ends, or when
    /// nobody used the ticket in time.
    pub(crate) fn issue(&self, slot: OwnedSemaphorePermit, download: Download) -> Option<String> {
        if !(self.allowed)(download.access) {
            return None;
        }
        let ticket = self.tickets.insert((download, slot));
        // Looked at after the insert, so that a `clear` at the same moment
        // cannot leave the ticket behind.
        if *self.stop.borrow() {
            self.tickets.clear();
            return None;
        }
        ticket
    }
    fn take(&self, ticket: &str) -> Option<(Download, OwnedSemaphorePermit)> {
        self.tickets
            .take(ticket)
            .filter(|(download, _)| !*self.stop.borrow() && (self.allowed)(download.access))
    }
    /// At shutdown, and for good: break off what starts or is being sent,
    /// forget all tickets and issue no more.
    pub(crate) fn clear(&self) {
        self.stop.send_replace(true);
        self.tickets.clear();
    }
}

async fn no_head() -> Response {
    let mut reply = error(StatusCode::METHOD_NOT_ALLOWED, "Use GET for a download");
    reply
        .headers_mut()
        .insert(header::ALLOW, header::HeaderValue::from_static("GET"));
    reply
}

/// `guard` has checked Host, Origin and `Sec-Fetch-Site`. The path holds the
/// ticket, so it goes into no message and no log.
async fn download(State(app): State<App>, Path(ticket): Path<String>) -> Response {
    let stopping = || error(StatusCode::SERVICE_UNAVAILABLE, "rs-termix is stopping");
    let mut stop = app.downloads.stop.subscribe();
    let Some((download, slot)) = app.downloads.take(&ticket) else {
        if *stop.borrow() {
            return stopping();
        }
        return error(
            StatusCode::NOT_FOUND,
            "This download link was used or is too old. Start the download again.",
        );
    };
    // A slow host can take long to open the source.
    let body = tokio::select! {
        biased;
        () = stopped(&mut stop) => return stopping(),
        body = (download.body)() => body,
    };
    let Ok(body) = body else {
        // The reason can hold remote text. The owner of the download shows it.
        log::warn!("a download could not start");
        return error(StatusCode::BAD_GATEWAY, "The download could not start");
    };
    let mut reply = sending(body, download.length, stop, slot).into_response();
    let headers = reply.headers_mut();
    headers.insert(
        header::CONTENT_TYPE,
        header::HeaderValue::from_static(content_type(download.content_type)),
    );
    if let Ok(value) = attachment(&download.name).parse() {
        headers.insert(header::CONTENT_DISPOSITION, value);
    }
    if let Some(length) = download.length {
        headers.insert(header::CONTENT_LENGTH, length.into());
    }
    reply
}

/// Only what a browser saves and never shows.
fn content_type(wanted: &'static str) -> &'static str {
    match wanted {
        "application/x-tar" => wanted,
        _ => "application/octet-stream",
    }
}

/// Resolves after `Downloads::clear`.
async fn stopped(stop: &mut watch::Receiver<bool>) {
    if stop.wait_for(|stop| *stop).await.is_err() {
        std::future::pending().await
    }
}

/// The body of the reply. A task of its own reads the source and holds the
/// slot, so that a pause of the browser has a limit. The task ends with this
/// body, so also when the page goes away.
///
/// Whoever reads the body must drop its pieces: with `PIECES` of them held, as
/// `axum::body::to_bytes` does, no more follow.
fn sending(
    source: Body,
    length: Option<u64>,
    mut stop: watch::Receiver<bool>,
    slot: OwnedSemaphorePermit,
) -> Body {
    let (out, parts) = mpsc::channel(PIECES);
    let task = tokio::spawn(async move {
        let _slot = slot;
        tokio::select! {
            biased;
            () = stopped(&mut stop) => Err("The download was stopped"),
            done = pump(source, length, out) => done,
        }
    });
    let sending = Sending {
        parts,
        _task: Task(task.abort_handle()),
        done: task,
    };
    Body::from_stream(stream::unfold(Some(sending), Sending::next))
}
/// Bytes that give their place back once they are written to the connection.
struct Piece {
    bytes: Bytes,
    _place: OwnedSemaphorePermit,
}
impl AsRef<[u8]> for Piece {
    fn as_ref(&self) -> &[u8] {
        &self.bytes
    }
}
async fn pump(
    source: Body,
    mut left: Option<u64>,
    out: mpsc::Sender<Bytes>,
) -> Result<(), &'static str> {
    let mut source = source.into_data_stream();
    let unsent = Arc::new(Semaphore::new(PIECES));
    while let Some(bytes) = source.next().await {
        let mut bytes = bytes.map_err(|_| "The download failed")?;
        if let Some(left) = &mut left {
            *left = left
                .checked_sub(bytes.len() as u64)
                .ok_or("The download is longer than announced")?;
        }
        while !bytes.is_empty() {
            let place = timeout(SINK, unsent.clone().acquire_owned())
                .await
                .map_err(|_| "The browser stopped taking the download")?
                .map_err(|_| "The download failed")?;
            let piece = Piece {
                bytes: bytes.split_to(bytes.len().min(PIECE)),
                _place: place,
            };
            out.send(Bytes::from_owner(piece))
                .await
                .map_err(|_| "The browser is gone")?;
        }
    }
    match left {
        None | Some(0) => Ok(()),
        Some(_) => Err("The download is shorter than announced"),
    }
}

struct Sending {
    parts: mpsc::Receiver<Bytes>,
    done: JoinHandle<Result<(), &'static str>>,
    _task: Task,
}
impl Sending {
    /// An error breaks the connection, so that the browser reports a failed
    /// download instead of keeping a part as the whole.
    async fn next(state: Option<Self>) -> Option<(io::Result<Bytes>, Option<Self>)> {
        let mut this = state?;
        if let Some(bytes) = this.parts.recv().await {
            return Some((Ok(bytes), Some(this)));
        }
        match (&mut this.done).await.unwrap_or(Err("The download failed")) {
            Ok(()) => None,
            Err(text) => Some((Err(io::Error::other(text)), None)),
        }
    }
}

/// `attachment` with the name in both forms (RFC 6266, RFC 5987).
fn attachment(name: &str) -> String {
    let name: String = name
        .chars()
        .filter(|c| !reorders(*c))
        .map(|c| match c {
            '/' | '\\' => '_',
            c if c.is_control() => '_',
            c => c,
        })
        .take(255)
        .collect();
    let name = match name.trim() {
        "" | "." | ".." => "download",
        name => name,
    };
    let plain: String = name
        .chars()
        .map(|c| match c {
            '"' | '%' => '_',
            ' '..='~' => c,
            _ => '_',
        })
        .collect();
    let mut encoded = String::new();
    for byte in name.bytes() {
        if byte.is_ascii_alphanumeric() || b"!#$&+-.^_`|~".contains(&byte) {
            encoded.push(byte.into());
        } else {
            encoded.push_str(&format!("%{byte:02X}"));
        }
    }
    format!("attachment; filename=\"{plain}\"; filename*=UTF-8''{encoded}")
}
/// Characters that change the direction of text and so hide the real end of a
/// name.
pub(crate) fn reorders(c: char) -> bool {
    matches!(c, '\u{200e}' | '\u{200f}' | '\u{061c}' | '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}')
}

#[cfg(test)]
mod tests;
