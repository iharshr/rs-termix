use super::*;
use axum::middleware;
use futures_util::sink;
use serde_json::{Value, json};
use std::{
    net::SocketAddr,
    sync::atomic::{AtomicBool, AtomicUsize, Ordering},
};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::{TcpListener, TcpStream},
    sync::{mpsc, oneshot},
};

const ALL: [Access; 3] = [Access::Terminal, Access::Docker, Access::Projects];

/// The three switches of the runtime, which a test can turn.
#[derive(Clone, Default)]
struct Switches(Arc<[AtomicBool; 3]>);
impl Switches {
    fn on(access: &[Access]) -> Self {
        let this = Self::default();
        access.iter().for_each(|a| this.set(*a, true));
        this
    }
    fn set(&self, access: Access, on: bool) {
        self.0[access as usize].store(on, Ordering::SeqCst);
    }
    fn check(&self) -> impl Fn(Access) -> bool + Send + Sync + 'static {
        let this = self.clone();
        move |access| this.0[access as usize].load(Ordering::SeqCst)
    }
}

// Feeds

fn feed(limit: usize, items: std::ops::Range<u64>) -> Feed<u64> {
    let feed = Feed::new(limit);
    items.for_each(|n| feed.push(n, 1));
    feed
}

/// `{"type":"job","job"}` for every update, in order.
fn jobs<T: serde::Serialize>(updates: &[T]) -> Option<Vec<String>> {
    updates
        .iter()
        .map(|job| {
            serde_json::to_string(job)
                .ok()
                .map(|job| format!(r#"{{"type":"job","job":{job}}}"#))
        })
        .collect()
}

#[tokio::test(start_paused = true)]
async fn an_overflow_drops_the_oldest_and_counts_them() {
    let feed = feed(10, 0..4);
    let mut slow = feed.read(None);
    let batch = slow.next().await.unwrap();
    assert_eq!((batch.skipped, batch.first), (0, 0));
    assert_eq!(batch.items, [0, 1, 2, 3]);
    // Nobody reads, and still no push waits.
    (4..100).for_each(|n| feed.push(n, 1));
    let batch = slow.next().await.unwrap();
    assert_eq!((batch.skipped, batch.first), (86, 90));
    assert_eq!(batch.items, (90..100).collect::<Vec<_>>());
    // A new reader has lost nothing: it asked for what is kept.
    let batch = feed.read(None).next().await.unwrap();
    assert_eq!((batch.skipped, batch.first), (0, 90));
    // Larger items push out as many as they need.
    feed.push(100, 9);
    let batch = feed.read(None).next().await.unwrap();
    assert_eq!((batch.first, batch.items), (99, vec![99, 100]));
}

#[tokio::test(start_paused = true)]
async fn a_reader_continues_from_a_number() {
    let feed = feed(10, 0..20);
    for (from, skipped, first) in [(15, 0, 15), (10, 0, 10), (3, 7, 10)] {
        let batch = feed.read(Some(from)).next().await.unwrap();
        assert_eq!((batch.skipped, batch.first), (skipped, first));
    }
    // A number of an older feed: from now on.
    let mut late = feed.read(Some(u64::MAX));
    feed.push(20, 1);
    let batch = late.next().await.unwrap();
    assert_eq!((batch.skipped, batch.first), (0, 20));
    assert_eq!(batch.items, [20]);
}

#[tokio::test(start_paused = true)]
async fn an_item_that_is_too_large_is_only_counted() {
    let feed = Feed::new(2 * 1024 * 1024);
    let mut reader = feed.read(None);
    feed.push("a", 1);
    feed.push("large", BATCH + 1);
    feed.push("b", BATCH);
    let batch = reader.next().await.unwrap();
    assert_eq!((batch.skipped, batch.first, batch.items), (0, 0, vec!["a"]));
    let batch = reader.next().await.unwrap();
    assert_eq!((batch.skipped, batch.first, batch.items), (1, 2, vec!["b"]));
    // Also when nothing follows it.
    feed.push("large", usize::MAX);
    feed.close(End::new("closed", "Done."));
    let batch = reader.next().await.unwrap();
    assert_eq!((batch.skipped, batch.first, batch.items), (1, 4, vec![]));
    assert!(reader.next().await.is_none());
    // A feed without room keeps nothing.
    let none = Feed::new(0);
    none.push("a", 0);
    let batch = none.read(Some(0)).next().await.unwrap();
    assert_eq!((batch.skipped, batch.items.len()), (1, 0));
}

#[tokio::test(start_paused = true)]
async fn batches_are_bounded_and_complete() {
    let feed = Feed::new(4 * BATCH);
    (0..1000_u64).for_each(|n| feed.push(n, 1000));
    feed.close(End::new("closed", "Done."));
    let mut reader = feed.read(None);
    let mut all = vec![];
    while let Some(batch) = reader.next().await {
        assert_eq!((batch.skipped, batch.first), (0, all.len() as u64));
        assert!(batch.items.len() * 1000 <= BATCH);
        all.extend(batch.items);
    }
    assert_eq!(all, (0..1000).collect::<Vec<_>>());
    // Items without a size are bounded by their number.
    let feed = Feed::new(4 * BATCH);
    (0..FEED_ITEMS as u64 + 5).for_each(|n| feed.push(n, 0));
    assert_eq!(lock(&feed.shared.ring).entries.len(), FEED_ITEMS);
    let batch = feed.read(Some(0)).next().await.unwrap();
    assert_eq!((batch.skipped, batch.items.len()), (5, BATCH_ITEMS));
}

#[tokio::test(start_paused = true)]
async fn a_batch_gathers_for_50_ms_and_a_full_one_goes_at_once() {
    let feed = Arc::new(Feed::new(4 * BATCH));
    let mut reader = feed.read(None);
    let (writer, began) = (feed.clone(), Instant::now());
    tokio::spawn(async move {
        for n in 0..100 {
            tokio::time::sleep(Duration::from_millis(20)).await;
            writer.push(n, 1);
        }
    });
    // Data at 20 ms, more at 40 and 60, the batch at 70.
    assert_eq!(reader.next().await.unwrap().items, [0, 1, 2]);
    assert_eq!(began.elapsed(), Duration::from_millis(70));
    // Dropped in the middle: the next call has it all.
    let short = Duration::from_millis(30);
    assert!(timeout(short, reader.next()).await.is_err());
    assert_eq!(reader.next().await.unwrap().first, 3);
    feed.push(0, BATCH);
    let now = Instant::now();
    assert_eq!(reader.next().await.unwrap().items.len(), 1);
    assert_eq!(now.elapsed(), Duration::ZERO);
}

#[tokio::test(start_paused = true)]
async fn the_end_comes_after_the_last_item() {
    let feed = feed(10, 0..3);
    let mut reader = feed.read(None);
    let end = End::new("closed", "The SSH connection was lost.");
    feed.close(end.clone());
    feed.close(End::new("failed", "Too late."));
    feed.push(3, 1);
    assert_eq!(reader.next().await.unwrap().items, [0, 1, 2]);
    assert!(reader.next().await.is_none());
    assert!(reader.next().await.is_none());
    assert_eq!(reader.end(), Some(end));
    // Also for one that comes later or was waiting.
    assert_eq!(feed.read(None).next().await.unwrap().items, [0, 1, 2]);
    let feed = Feed::<u64>::new(10);
    let mut reader = feed.read(None);
    let waiting = tokio::spawn(async move { (reader.next().await.is_none(), reader.end()) });
    tokio::task::yield_now().await;
    drop(feed);
    assert_eq!(waiting.await.unwrap(), (true, None));
}

#[tokio::test]
async fn the_producer_sees_its_readers_go() {
    let feed = feed(10, 0..1);
    let mut count = feed.readers();
    assert_eq!(*count.borrow_and_update(), 0);
    let (one, two) = (feed.read(None), feed.read(None));
    assert_eq!(*count.borrow_and_update(), 2);
    drop(one);
    let gone = tokio::spawn(async move { count.wait_for(|n| *n == 0).await.is_ok() });
    drop(two);
    assert!(gone.await.unwrap());
}

// Frames

#[tokio::test(start_paused = true)]
async fn frames_have_the_documented_form() {
    let feed = Feed::new(10);
    for text in ["gone", "text", "\"\n\u{0}"] {
        feed.push(("o", text), 5);
    }
    let reader = feed.read(Some(0));
    feed.close(End::new("closed", "The SSH connection was lost."));
    let all: Vec<_> = frames(reader, |batch| lines("log", &batch)).collect().await;
    assert_eq!(
        all,
        [
            r#"{"type":"log","first":1,"skipped":1,"lines":[["o","text"],["o","\"\n\u0000"]]}"#
                .to_owned(),
            json!({"type":"end","code":"closed","message":"The SSH connection was lost."})
                .to_string(),
        ]
    );
    assert_eq!(
        items("stats", &[json!({"id":"a"})]).unwrap(),
        [r#"{"type":"stats","items":[{"id":"a"}]}"#]
    );
    assert_eq!(
        jobs(&[json!({"id":"a"})]).unwrap(),
        [r#"{"type":"job","job":{"id":"a"}}"#]
    );
    // A producer that vanished and a batch without a JSON form.
    let lost: Vec<_> = {
        let reader = Feed::<u8>::new(10).read(None);
        frames(reader, |batch| items("stats", &batch.items))
            .collect()
            .await
    };
    assert_eq!(lost, [End::new("closed", "The stream stopped.").frame()]);
    let feed = self::feed(10, 0..3);
    let bad: Vec<_> = frames(feed.read(None), |_| None).collect().await;
    assert_eq!(bad, [End::failed().frame()]);
    assert_eq!(*feed.readers().borrow(), 0);
}

#[tokio::test(start_paused = true)]
async fn every_job_update_has_a_frame_and_a_lost_one_ends_nothing() {
    let feed = Feed::new(1024);
    let mut all = frames(feed.read(None), |batch| jobs(&batch.items));
    // This one is too large to be kept: a batch with only a count.
    feed.push("lost", 2000);
    let nothing = timeout(Duration::from_secs(1), all.next()).await;
    assert!(nothing.is_err(), "{nothing:?}");
    // These come in one batch.
    feed.push("Pulling a", 9);
    feed.push("Pulling b", 9);
    feed.close(End::new("closed", "Done."));
    let all: Vec<Value> = all
        .map(|f| serde_json::from_str(&f).unwrap())
        .collect()
        .await;
    assert_eq!(
        all,
        [
            json!({"type":"job","job":"Pulling a"}),
            json!({"type":"job","job":"Pulling b"}),
            json!({"type":"end","code":"closed","message":"Done."}),
        ]
    );
}

#[tokio::test(start_paused = true)]
async fn a_producer_of_state_can_answer_a_loss_with_everything() {
    let feed = Feed::new(2);
    let mut all = frames(feed.read(None), |batch| match batch.skipped {
        0 => items("hosts", &batch.items),
        _ => items("hosts", &["all", "of", "it"]),
    });
    feed.push("a", 1);
    assert_eq!(
        all.next().await.unwrap(),
        r#"{"type":"hosts","items":["a"]}"#
    );
    // Lost by size, then by an overflow.
    let whole = r#"{"type":"hosts","items":["all","of","it"]}"#;
    feed.push("large", 3);
    assert_eq!(all.next().await.unwrap(), whole);
    for name in ["b", "c", "d"] {
        feed.push(name, 1);
    }
    assert_eq!(all.next().await.unwrap(), whole);
    // An empty list is no frame.
    assert_eq!(items::<u8>("hosts", &[]).unwrap(), Vec::<String>::new());
}

#[test]
fn the_largest_batch_fits_a_frame() {
    let line = ("o", "2026-12-25T10:00:00.123456789Z", "", "web");
    let worst = [
        lines(
            "log",
            &Batch {
                skipped: u64::MAX,
                first: u64::MAX,
                items: vec![line; BATCH_ITEMS],
            },
        ),
        lines(
            "output",
            &Batch {
                skipped: 0,
                first: 0,
                items: vec!["\u{1}".repeat(BATCH / 64); 64],
            },
        ),
    ];
    for frame in worst {
        assert!(frame.unwrap()[0].len() < SERVER_FRAME);
    }
}

fn text(message: Message) -> Value {
    match message {
        Message::Text(text) => serde_json::from_str(text.as_str()).unwrap(),
        _ => Value::Null,
    }
}
/// A page that takes `room` messages before the sender has to wait.
fn page(room: usize) -> (impl Sink<Message> + Unpin, mpsc::Receiver<Message>) {
    let (out, page) = mpsc::channel(room);
    let out = sink::unfold(out, |out, message| async move {
        out.send(message).await.map(|()| out)
    });
    (Box::pin(out), page)
}
fn start(frames: impl Stream<Item = String> + Send + 'static) -> Start {
    Box::new(move || Box::pin(async move { Box::pin(frames) as Frames }))
}

#[tokio::test(start_paused = true)]
async fn quiet_streams_are_pinged_and_stuck_pages_let_go() {
    let (mut out, mut page) = page(1);
    let began = Instant::now();
    // A start that takes 45 s, then silence.
    let slow: Start = Box::new(|| {
        Box::pin(async {
            tokio::time::sleep(Duration::from_secs(45)).await;
            Box::pin(stream::iter(["{}".to_owned()]).chain(stream::pending())) as Frames
        })
    });
    let task = tokio::spawn(async move { deliver(&mut out, slow).await });
    for (seconds, ping) in [(30, true), (45, false), (60, true), (90, true)] {
        let message = page.recv().await.unwrap();
        assert_eq!(matches!(message, Message::Ping(_)), ping);
        assert_eq!(began.elapsed().as_secs(), seconds);
    }
    // The page reads nothing more. The channel holds one ping, the next waits.
    task.await.unwrap();
    assert_eq!(began.elapsed(), Duration::from_secs(90 + 2 * 30) + SEND);
}

#[tokio::test]
async fn a_frame_that_is_too_large_ends_the_stream() {
    let (mut out, mut page) = page(8);
    let frames = stream::iter(["x".repeat(SERVER_FRAME + 1), "{}".to_owned()]);
    deliver(&mut out, start(frames)).await;
    drop(out);
    let last = text(page.recv().await.unwrap());
    assert!(page.recv().await.is_none());
    assert_eq!(
        (&last["type"], &last["code"]),
        (&json!("end"), &json!("failed"))
    );
}

// Tickets

fn quiet() -> BoxFuture<'static, Frames> {
    Box::pin(async { Box::pin(stream::pending()) as Frames })
}

#[tokio::test(start_paused = true)]
async fn stream_tickets_work_once_for_30_seconds_and_one_stream() {
    let gateway = Gateway::new(Switches::on(&ALL).check());
    let issue = || gateway.issue(Access::Docker, quiet).unwrap();
    let (a, b) = (issue(), issue());
    assert!(a.id != b.id && a.ticket != b.ticket);
    assert!(gateway.take(&a.ticket, &a.id).is_some());
    assert!(gateway.take(&a.ticket, &a.id).is_none());
    assert!(gateway.take("unknown", &b.id).is_none());
    // The wrong stream uses a ticket up.
    assert!(gateway.take(&b.ticket, &a.id).is_none());
    assert!(gateway.take(&b.ticket, &b.id).is_none());
    let (early, late) = (issue(), issue());
    tokio::time::advance(Duration::from_millis(29_999)).await;
    assert!(gateway.take(&early.ticket, &early.id).is_some());
    tokio::time::advance(Duration::from_millis(1)).await;
    assert!(gateway.take(&late.ticket, &late.id).is_none());
    let sent = serde_json::to_value(issue()).unwrap();
    assert_eq!(sent.as_object().unwrap().len(), 2);
    assert!(sent["id"].is_string() && sent["ticket"].is_string());
}

#[tokio::test]
async fn the_permission_is_checked_at_issue_and_at_use() {
    let switches = Switches::on(&[Access::Docker]);
    let gateway = Gateway::new(switches.check());
    let downloads = Downloads::new(switches.check());
    for off in [Access::Terminal, Access::Projects] {
        assert!(gateway.issue(off, quiet).is_none());
        let slot = downloads.slot().unwrap();
        assert!(
            downloads
                .issue(slot, file(off, "a", None, vec![]))
                .is_none()
        );
    }
    assert_eq!(downloads.slots.available_permits(), SLOTS);
    let kept = gateway.issue(Access::Docker, quiet).unwrap();
    let lost = gateway.issue(Access::Docker, quiet).unwrap();
    let slot = downloads.slot().unwrap();
    let link = downloads
        .issue(slot, file(Access::Docker, "a", None, vec![]))
        .unwrap();
    // Another permission does not help.
    switches.set(Access::Terminal, true);
    assert!(gateway.take(&kept.ticket, &kept.id).is_some());
    switches.set(Access::Docker, false);
    assert!(gateway.take(&lost.ticket, &lost.id).is_none());
    assert!(downloads.take(&link).is_none());
    assert_eq!(downloads.slots.available_permits(), SLOTS);
}

#[tokio::test(start_paused = true)]
async fn at_most_64_tickets_wait_and_unused_ones_free_what_they_hold() {
    let gateway = Gateway::new(Switches::on(&ALL).check());
    let feed = Arc::new(feed(10, 0..1));
    let issue = || {
        let reader = feed.read(None);
        gateway.issue(Access::Docker, move || {
            Box::pin(async move { frames(reader, |b| items("stats", &b.items)) })
        })
    };
    let mut tickets: Vec<_> = (0..PENDING).map(|_| issue().unwrap()).collect();
    assert!(issue().is_none());
    let used = tickets.pop().unwrap();
    assert!(gateway.take(&used.ticket, &used.id).is_some());
    assert!(issue().is_some());
    assert!(issue().is_none());
    // Without another request: the readers go, so their producer can stop.
    let mut readers = feed.readers();
    assert_eq!(*readers.borrow(), PENDING);
    let began = Instant::now();
    readers.wait_for(|n| *n == 0).await.unwrap();
    assert_eq!(began.elapsed().as_secs(), STREAM_TICKET.as_secs());
    assert!(issue().is_some());
}

#[test]
fn outside_of_the_runtime_there_are_no_tickets() {
    let gateway = Gateway::new(Switches::on(&ALL).check());
    assert!(gateway.issue(Access::Docker, quiet).is_none());
}

fn file(
    access: Access,
    name: &str,
    length: Option<u64>,
    parts: Vec<io::Result<&'static str>>,
) -> Download {
    Download {
        access,
        name: name.into(),
        content_type: "application/octet-stream",
        length,
        body: Box::new(move || {
            // Each part comes after a pause, as from a disk or a network.
            let parts = stream::iter(parts).then(|part| async {
                tokio::task::yield_now().await;
                part
            });
            Box::pin(async move { Ok(Body::from_stream(parts)) })
        }),
    }
}

#[tokio::test(start_paused = true)]
async fn a_download_slot_is_free_after_60_seconds_or_at_shutdown() {
    let downloads = Downloads::new(Switches::on(&ALL).check());
    let issue = || {
        let slot = downloads.slot()?;
        downloads.issue(slot, file(Access::Terminal, "a", None, vec![]))
    };
    let (one, _two) = (issue().unwrap(), issue().unwrap());
    assert!(downloads.slot().is_none());
    let (_, slot) = downloads.take(&one).unwrap();
    assert!(downloads.take(&one).is_none());
    assert!(downloads.slot().is_none());
    drop(slot);
    drop(downloads.slot().unwrap());
    tokio::time::sleep(Duration::from_millis(60_001)).await;
    assert_eq!(downloads.slots.available_permits(), SLOTS);
    let left = issue().unwrap();
    downloads.clear();
    assert_eq!(downloads.slots.available_permits(), SLOTS);
    assert!(downloads.take(&left).is_none());
    // For good: a request that comes later starts nothing.
    assert!(issue().is_none());
    assert_eq!(downloads.slots.available_permits(), SLOTS);
}

/// A source without an end, in chunks of `size`, and how many it has made.
fn endless(size: usize, length: Option<u64>) -> (Download, Arc<AtomicUsize>) {
    let made = Arc::new(AtomicUsize::new(0));
    let count = made.clone();
    let mut download = file(Access::Terminal, "a", length, vec![]);
    download.body = Box::new(move || {
        let parts = stream::repeat_with(move || {
            count.fetch_add(1, Ordering::SeqCst);
            io::Result::Ok(vec![7_u8; size])
        });
        Box::pin(async { Ok(Body::from_stream(parts)) })
    });
    (download, made)
}

#[tokio::test(start_paused = true)]
async fn a_browser_that_takes_nothing_for_10_minutes_loses_its_slot() {
    let downloads = Downloads::new(Switches::on(&ALL).check());
    let source = (endless(PIECE * 3, None).0.body)().await.unwrap();
    let stop = downloads.stop.subscribe();
    let body = sending(source, None, stop, downloads.slot().unwrap());
    let mut body = body.into_data_stream();
    // One that is slow keeps it.
    for _ in 0..3 {
        assert_eq!(body.next().await.unwrap().unwrap().len(), PIECE);
        tokio::time::sleep(SINK - Duration::from_secs(1)).await;
        assert_eq!(downloads.slots.available_permits(), SLOTS - 1);
    }
    let began = Instant::now();
    drop(downloads.slots.acquire_many(SLOTS as u32).await.unwrap());
    assert!(began.elapsed() <= SINK);
    // What was ready still comes, then an error and not a clean end.
    for _ in 0..PIECES {
        assert!(body.next().await.unwrap().is_ok());
    }
    assert!(body.next().await.unwrap().is_err());
    assert!(body.next().await.is_none());
}

#[tokio::test]
async fn large_chunks_arrive_whole() {
    let downloads = Downloads::new(Switches::on(&ALL).check());
    let data: Vec<u8> = (0..PIECE * PIECES * 2 + 5)
        .map(|n| (n % 251) as u8)
        .collect();
    let body = sending(
        Body::from(data.clone()),
        Some(data.len() as u64),
        downloads.stop.subscribe(),
        downloads.slot().unwrap(),
    );
    let mut body = body.into_data_stream();
    let mut sent = vec![];
    while let Some(piece) = body.next().await {
        sent.extend_from_slice(&piece.unwrap());
    }
    assert!(sent == data);
    assert_eq!(downloads.slots.available_permits(), SLOTS);
}

#[test]
fn file_names_are_safe_in_the_header() {
    for (name, wanted) in [
        (
            "a b.txt",
            "filename=\"a b.txt\"; filename*=UTF-8''a%20b.txt",
        ),
        (
            "é\".txt",
            "filename=\"__.txt\"; filename*=UTF-8''%C3%A9%22.txt",
        ),
        (
            "../x\r\ny",
            "filename=\".._x__y\"; filename*=UTF-8''.._x__y",
        ),
        (
            "a\u{202e}txt.exe",
            "filename=\"atxt.exe\"; filename*=UTF-8''atxt.exe",
        ),
        ("..", "filename=\"download\"; filename*=UTF-8''download"),
        ("", "filename=\"download\"; filename*=UTF-8''download"),
    ] {
        assert_eq!(attachment(name), format!("attachment; {wanted}"));
    }
    let long = attachment(&"\u{1f600}".repeat(5000));
    assert!(long.len() < 4096 && long.parse::<header::HeaderValue>().is_ok());
    assert_eq!(content_type("text/html"), "application/octet-stream");
}

// Over HTTP

struct Lab {
    app: App,
    address: SocketAddr,
    switches: Switches,
    stop: oneshot::Sender<()>,
    served: tokio::task::JoinHandle<io::Result<()>>,
    _dir: tempfile::TempDir,
}
impl Lab {
    async fn new() -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let switches = Switches::on(&ALL);
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("hosts.sqlite3");
        // The catalog works on threads of its own, and paused time would run on
        // past its timeouts meanwhile. It stands still while this task blocks.
        let mut app = tokio::task::spawn_blocking(move || {
            tokio::runtime::Handle::current().block_on(crate::tests::state_at(&path, true))
        })
        .await
        .unwrap()
        .0;
        app.authority = address.to_string();
        app.streams = Gateway::new(switches.check());
        app.downloads = Downloads::new(switches.check());
        let router = routes()
            .layer(middleware::from_fn_with_state(app.clone(), crate::guard))
            .with_state(app.clone());
        let (stop, stopped) = oneshot::channel::<()>();
        let served = tokio::spawn(async move {
            axum::serve(listener, router)
                .with_graceful_shutdown(async move {
                    let _ = stopped.await;
                })
                .await
        });
        Self {
            app,
            address,
            switches,
            stop,
            served,
            _dir: dir,
        }
    }
    /// As the runtime stops: every slot is free and the server ends by itself.
    async fn shut_down(self) {
        self.app.downloads.clear();
        self.stop.send(()).unwrap();
        timeout(Duration::from_secs(5), self.served)
            .await
            .expect("the server still waits for a connection")
            .unwrap()
            .unwrap();
        assert_eq!(self.app.downloads.slots.available_permits(), SLOTS);
    }
    /// Send one request and read the head of the reply.
    async fn request(&self, method: &str, path: &str, headers: &str) -> (u16, String, Wire) {
        let mut wire = Wire(TcpStream::connect(self.address).await.unwrap());
        let host = &self.app.authority;
        let head = format!("{method} {path} HTTP/1.1\r\nhost: {host}\r\n{headers}\r\n");
        wire.0.write_all(head.as_bytes()).await.unwrap();
        let mut reply = vec![];
        while !reply.ends_with(b"\r\n\r\n") {
            reply.push(wire.0.read_u8().await.unwrap());
        }
        let reply = String::from_utf8(reply).unwrap().to_lowercase();
        let status = reply.split(' ').nth(1).unwrap().parse().unwrap();
        (status, reply, wire)
    }
    async fn upgrade(&self, id: &str, origin: Option<&str>) -> (u16, Wire) {
        let origin = origin.map_or_else(String::new, |o| format!("origin: {o}\r\n"));
        let headers = format!(
            "connection: Upgrade\r\nupgrade: websocket\r\nsec-websocket-version: 13\r\nsec-websocket-key: dGhlIHNhbXBsZSBub25jZQ==\r\n{origin}"
        );
        let path = format!("/api/stream/{id}");
        let (status, _, wire) = self.request("GET", &path, &headers).await;
        (status, wire)
    }
    async fn open(&self, id: &str) -> Wire {
        let origin = format!("http://{}", self.app.authority);
        let (status, wire) = self.upgrade(id, Some(&origin)).await;
        assert_eq!(status, 101);
        wire
    }
    async fn link(&self, download: Download) -> String {
        let slot = self.app.downloads.slot().unwrap();
        let ticket = self.app.downloads.issue(slot, download).unwrap();
        format!("/api/files/download/{ticket}")
    }
    /// All sockets are closed again.
    async fn idle(&self) {
        let all = self.app.streams.sockets.acquire_many(SOCKETS as u32);
        drop(
            timeout(Duration::from_secs(20), all)
                .await
                .unwrap()
                .unwrap(),
        );
    }
}
const PAGE: &str = "connection: close\r\nsec-fetch-site: same-origin\r\n";

/// The page's end of a connection.
struct Wire(TcpStream);
impl Wire {
    async fn send(&mut self, first: u8, payload: &[u8]) {
        assert!(payload.len() < 126);
        // A mask of zeros leaves the payload as it is.
        let mut frame = vec![first, 0x80 | payload.len() as u8, 0, 0, 0, 0];
        frame.extend(payload);
        self.0.write_all(&frame).await.unwrap();
    }
    /// The next frame: its kind and payload. Nothing when the socket is closed.
    async fn frame(&mut self) -> Option<(u8, Vec<u8>)> {
        let kind = self.0.read_u8().await.ok()? & 0x0f;
        let length = match self.0.read_u8().await.ok()? {
            126 => self.0.read_u16().await.ok()?.into(),
            127 => self.0.read_u64().await.ok()?,
            n => n.into(),
        };
        let mut payload = vec![0; length as usize];
        self.0.read_exact(&mut payload).await.ok()?;
        Some((kind, payload))
    }
    async fn json(&mut self) -> Value {
        let (kind, payload) = self.frame().await.unwrap();
        assert_eq!(kind, 1);
        serde_json::from_slice(&payload).unwrap()
    }
    /// The server closes without a word.
    async fn refused(mut self) {
        let closed = async {
            assert_eq!(self.frame().await.unwrap().0, 8);
            self.send(0x88, &[]).await;
            assert!(self.frame().await.is_none());
        };
        timeout(Duration::from_secs(5), closed).await.unwrap();
    }
    async fn rest(mut self) -> Vec<u8> {
        let mut bytes = vec![];
        // A broken connection may end with a reset.
        let _ = self.0.read_to_end(&mut bytes).await;
        bytes
    }
}

#[tokio::test]
async fn a_socket_gets_the_items_and_the_end() {
    let lab = Lab::new().await;
    let feed = Arc::new(Feed::new(2 * 1024 * 1024));
    let source = feed.clone();
    let ticket = lab
        .app
        .streams
        .issue(Access::Docker, move || {
            let reader = source.read(None);
            Box::pin(async move { frames(reader, |b| lines("output", &b)) })
        })
        .unwrap();
    let mut page = lab.open(&ticket.id).await;
    assert_eq!(*feed.readers().borrow(), 0);
    page.send(0x81, ticket.ticket.as_bytes()).await;
    feed.push("x".repeat(70_000), 70_000);
    let sent = page.json().await;
    assert_eq!(
        (&sent["type"], &sent["first"]),
        (&json!("output"), &json!(0))
    );
    assert_eq!(sent["lines"][0].as_str().unwrap().len(), 70_000);
    // A pong is no message.
    page.send(0x8a, &[]).await;
    feed.push("last".into(), 4);
    feed.close(End::new("closed", "Done."));
    assert_eq!(page.json().await["lines"], json!(["last"]));
    assert_eq!(
        page.json().await,
        json!({"type":"end","code":"closed","message":"Done."})
    );
    page.refused().await;
    lab.idle().await;
}

#[tokio::test]
async fn a_page_that_leaves_or_talks_stops_the_stream() {
    let lab = Lab::new().await;
    let feed = Arc::new(feed(10, 0..1));
    for case in 0..4 {
        let source = feed.clone();
        let ticket = lab
            .app
            .streams
            .issue(Access::Projects, move || {
                let reader = source.read(None);
                Box::pin(async move { frames(reader, |b| lines("output", &b)) })
            })
            .unwrap();
        let mut page = lab.open(&ticket.id).await;
        page.send(0x81, ticket.ticket.as_bytes()).await;
        page.json().await;
        assert_eq!(*feed.readers().borrow(), 1);
        match case {
            0 => drop(page),
            1 => {
                page.send(0x88, &[]).await;
                page.rest().await;
            }
            2 => {
                page.send(0x81, b"hello").await;
                page.refused().await;
            }
            _ => {
                page.send(0x82, &[0]).await;
                page.refused().await;
            }
        }
        let mut readers = feed.readers();
        let gone = readers.wait_for(|n| *n == 0);
        timeout(Duration::from_secs(5), gone)
            .await
            .unwrap()
            .unwrap();
    }
    lab.idle().await;
}

#[tokio::test]
async fn an_upgrade_needs_the_origin_and_a_fresh_ticket() {
    let lab = Lab::new().await;
    let gateway = &lab.app.streams;
    let ticket = gateway.issue(Access::Terminal, quiet).unwrap();
    let port = lab.address.port();
    for origin in [
        None,
        Some("null".to_owned()),
        Some("http://evil.test".to_owned()),
        Some(format!("https://127.0.0.1:{port}")),
        Some(format!("http://localhost:{port}")),
    ] {
        assert_eq!(lab.upgrade(&ticket.id, origin.as_deref()).await.0, 403);
    }
    // No ticket, a wrong one, a binary one, one for another stream, a used one.
    let mut page = lab.open(&ticket.id).await;
    page.send(0x81, b"").await;
    page.refused().await;
    let mut page = lab.open(&ticket.id).await;
    page.send(0x81, b"Bearer synthetic").await;
    page.refused().await;
    let mut page = lab.open(&ticket.id).await;
    page.send(0x82, ticket.ticket.as_bytes()).await;
    page.refused().await;
    let other = gateway.issue(Access::Terminal, quiet).unwrap();
    let mut page = lab.open(&ticket.id).await;
    page.send(0x81, other.ticket.as_bytes()).await;
    page.refused().await;
    // The refused attempts have not touched the ticket.
    let mut live = lab.open(&ticket.id).await;
    live.send(0x81, ticket.ticket.as_bytes()).await;
    timeout(Duration::from_secs(5), async {
        while !lock(&gateway.tickets.pending).is_empty() {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .unwrap();
    let mut page = lab.open(&ticket.id).await;
    page.send(0x81, ticket.ticket.as_bytes()).await;
    page.refused().await;
    // A permission that went away since the ticket was issued.
    let late = gateway.issue(Access::Docker, quiet).unwrap();
    lab.switches.set(Access::Docker, false);
    let mut page = lab.open(&late.id).await;
    page.send(0x81, late.ticket.as_bytes()).await;
    page.refused().await;
    ALL.iter().for_each(|a| lab.switches.set(*a, false));
    let origin = format!("http://{}", lab.app.authority);
    assert_eq!(lab.upgrade(&late.id, Some(&origin)).await.0, 403);
    // Neither is a normal request an upgrade.
    assert!((400..500).contains(&lab.request("GET", "/api/stream/a", PAGE).await.0));
}

#[tokio::test(start_paused = true)]
async fn a_page_without_a_ticket_is_dropped_after_10_seconds() {
    let lab = Lab::new().await;
    let began = Instant::now();
    let mut page = lab.open("a").await;
    assert_eq!(page.frame().await.unwrap().0, 8);
    // Not at once either. The clock may run on while the page reads.
    assert!((FIRST_FRAME..=FIRST_FRAME + CLOSE).contains(&began.elapsed()));
    lab.idle().await;
}

#[tokio::test]
async fn at_most_64_sockets_are_open() {
    let lab = Lab::new().await;
    let mut pages = vec![];
    for _ in 0..SOCKETS {
        pages.push(lab.open("a").await);
    }
    let origin = format!("http://{}", lab.app.authority);
    assert_eq!(lab.upgrade("a", Some(&origin)).await.0, 429);
    drop(pages);
    lab.idle().await;
    lab.open("a").await;
}

#[tokio::test]
async fn a_download_link_works_once_and_not_for_head() {
    let lab = Lab::new().await;
    let parts = vec![Ok("one "), Ok("two")];
    let link = lab
        .link(file(Access::Terminal, "a é.txt", Some(7), parts))
        .await;
    // None of these uses it up.
    let (status, head, _) = lab.request("HEAD", &link, PAGE).await;
    assert_eq!(status, 405);
    assert!(head.contains("allow: get\r\n"));
    for headers in [
        "origin: http://evil.test\r\n",
        "sec-fetch-site: cross-site\r\n",
    ] {
        assert_eq!(lab.request("GET", &link, headers).await.0, 403);
    }
    let (status, head, wire) = lab.request("GET", &link, PAGE).await;
    assert_eq!(status, 200);
    for line in [
        "content-length: 7\r\n",
        "content-type: application/octet-stream\r\n",
        "content-disposition: attachment; filename=\"a _.txt\"; filename*=utf-8''a%20%c3%a9.txt\r\n",
    ] {
        assert!(head.contains(line), "{head}");
    }
    assert_eq!(wire.rest().await, b"one two");
    let (status, _, wire) = lab.request("GET", &link, PAGE).await;
    assert_eq!(status, 404);
    let (body, ticket) = (wire.rest().await, link.rsplit('/').next().unwrap());
    assert!(!String::from_utf8(body).unwrap().contains(ticket));
    assert_eq!(lab.app.downloads.slots.available_permits(), SLOTS);
    // The guard still wants a token everywhere else.
    assert_eq!(lab.request("GET", "/api/files", PAGE).await.0, 401);
}

#[tokio::test(start_paused = true)]
async fn a_download_link_ends_after_60_seconds() {
    let lab = Lab::new().await;
    let link = lab.link(file(Access::Docker, "a", None, vec![])).await;
    tokio::time::sleep(DOWNLOAD_TICKET).await;
    assert_eq!(lab.request("GET", &link, PAGE).await.0, 404);
    assert_eq!(lab.app.downloads.slots.available_permits(), SLOTS);
}

#[tokio::test]
async fn a_failed_body_breaks_the_connection() {
    let lab = Lab::new().await;
    let broken = || Err(io::Error::other("remote-secret"));
    for (length, parts) in [
        (Some(100), vec![Ok("part"), broken()]),
        (Some(100), vec![Ok("part")]),
        (Some(6), vec![Ok("part"), Ok("and more")]),
        (None, vec![Ok("part"), broken()]),
    ] {
        let link = lab.link(file(Access::Docker, "a", length, parts)).await;
        // Keep the connection alive: only the failure can end it.
        let (status, head, wire) = lab.request("GET", &link, "").await;
        assert_eq!(status, 200);
        let body = timeout(Duration::from_secs(5), wire.rest()).await.unwrap();
        let body = String::from_utf8(body).unwrap();
        assert!(!body.contains("secret"));
        match length {
            Some(length) => assert!((body.len() as u64) < length),
            None => {
                assert!(head.contains("transfer-encoding: chunked"));
                assert!(!body.contains("0\r\n\r\n"), "{body:?}");
            }
        }
    }
    // One that never starts still has a proper answer, without the reason.
    let mut never = file(Access::Docker, "a", None, vec![]);
    never.body = Box::new(|| Box::pin(async { anyhow::bail!("remote-secret") }));
    let link = lab.link(never).await;
    let (status, _, wire) = lab.request("GET", &link, PAGE).await;
    assert_eq!(status, 502);
    assert!(
        !String::from_utf8(wire.rest().await)
            .unwrap()
            .contains("secret")
    );
    assert_eq!(lab.app.downloads.slots.available_permits(), SLOTS);
}

#[tokio::test]
async fn a_slot_is_held_until_the_download_ends() {
    let lab = Lab::new().await;
    let endless = || {
        let mut download = file(Access::Terminal, "a", None, vec![]);
        download.body = Box::new(|| {
            let parts = stream::iter([io::Result::Ok("part")]).chain(stream::pending());
            Box::pin(async { Ok(Body::from_stream(parts)) })
        });
        download
    };
    let (first, second) = (lab.link(endless()).await, lab.link(endless()).await);
    let (_, _, one) = lab.request("GET", &first, PAGE).await;
    let (_, _, two) = lab.request("GET", &second, PAGE).await;
    assert!(lab.app.downloads.slot().is_none());
    let freed = |n| {
        timeout(
            Duration::from_secs(5),
            lab.app.downloads.slots.acquire_many(n),
        )
    };
    // The browser cancels one, the shutdown breaks off the other.
    drop(one);
    drop(freed(1).await.unwrap().unwrap());
    assert_eq!(lab.app.downloads.slots.available_permits(), 1);
    lab.app.downloads.clear();
    drop(freed(2).await.unwrap().unwrap());
    let body = String::from_utf8(two.rest().await).unwrap();
    assert!(body.contains("part") && !body.contains("0\r\n\r\n"));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_shutdown_ends_downloads_that_the_browser_paused() {
    let cases = [
        (1024, None),
        (PIECE, Some(1 << 40)),
        (1024 * 1024, None),
        (1024 * 1024, Some(1 << 40)),
    ];
    futures_util::future::join_all(cases.map(|(size, length)| async move {
        let lab = Lab::new().await;
        let (download, made) = endless(size, length);
        let link = lab.link(download).await;
        let (status, _, _wire) = lab.request("GET", &link, "").await;
        assert_eq!(status, 200);
        // The buffers fill up, since the page reads nothing more.
        let mut before = 0;
        loop {
            tokio::time::sleep(Duration::from_millis(500)).await;
            let now = made.load(Ordering::SeqCst);
            if now > 0 && now == before {
                break;
            }
            before = now;
        }
        lab.shut_down().await;
    }))
    .await;
}

#[tokio::test]
async fn a_shutdown_ends_a_download_that_is_still_starting() {
    let lab = Lab::new().await;
    let mut slow = file(Access::Terminal, "a", None, vec![]);
    let (began, begun) = oneshot::channel();
    slow.body = Box::new(move || {
        let _ = began.send(());
        Box::pin(std::future::pending())
    });
    let link = lab.link(slow).await;
    let request = async {
        let (status, _, _) = lab.request("GET", &link, "").await;
        assert_eq!(status, 503);
    };
    let clear = async {
        begun.await.unwrap();
        lab.app.downloads.clear();
    };
    timeout(Duration::from_secs(5), async {
        tokio::join!(request, clear)
    })
    .await
    .unwrap();
    // Neither does a later request say that its link was used.
    assert_eq!(lab.request("GET", &link, PAGE).await.0, 503);
    lab.shut_down().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_page_that_leaves_frees_an_endless_download() {
    let lab = Lab::new().await;
    let link = lab.link(endless(PIECE, None).0).await;
    let (_, _, wire) = lab.request("GET", &link, PAGE).await;
    assert_eq!(lab.app.downloads.slots.available_permits(), SLOTS - 1);
    drop(wire);
    let all = lab.app.downloads.slots.acquire_many(SLOTS as u32);
    drop(timeout(Duration::from_secs(5), all).await.unwrap().unwrap());
}

#[tokio::test(flavor = "multi_thread")]
async fn of_many_requests_for_one_link_one_wins() {
    let lab = Lab::new().await;
    for _ in 0..20 {
        let link = lab
            .link(file(Access::Docker, "a", None, vec![Ok("x")]))
            .await;
        let tries = (0..8).map(|_| async {
            let (status, _, wire) = lab.request("GET", &link, PAGE).await;
            wire.rest().await;
            status
        });
        let mut all = futures_util::future::join_all(tries).await;
        all.sort_unstable();
        assert_eq!(all, [200, 404, 404, 404, 404, 404, 404, 404]);
    }
}

static PANICS: AtomicUsize = AtomicUsize::new(0);

#[tokio::test]
async fn random_frames_never_panic() {
    // A panic in the task of a socket would otherwise go unseen.
    let before = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        if info
            .location()
            .is_none_or(|l| !l.file().ends_with("tests.rs"))
        {
            PANICS.fetch_add(1, Ordering::SeqCst);
        }
        before(info);
    }));
    let lab = Lab::new().await;
    let feed = Arc::new(feed(10, 0..1));
    let mut seed = 0x9e37_79b9_7f4a_7c15_u64;
    let mut random = move || {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        seed
    };
    for round in 0..300 {
        let source = feed.clone();
        let ticket = lab
            .app
            .streams
            .issue(Access::Docker, move || {
                let reader = source.read(None);
                Box::pin(async move { frames(reader, |b| lines("log", &b)) })
            })
            .unwrap();
        let mut page = lab.open(&ticket.id).await;
        // Half of them as the first frame, half after a valid ticket.
        if round % 2 == 0 {
            page.send(0x81, ticket.ticket.as_bytes()).await;
        } else {
            lab.app.streams.take(&ticket.ticket, "");
        }
        let mut bytes: Vec<u8> = (0..random() % 200).map(|_| random() as u8).collect();
        // Every third one gets a valid header, so that it reaches our code.
        if round % 3 == 0 {
            bytes.truncate(100);
            let kind = [0x81, 0x82, 0x88, 0x89, 0x8a, 0x01][random() as usize % 6];
            page.send(kind, &bytes).await;
        } else {
            page.0.write_all(&bytes).await.unwrap();
        }
    }
    lab.idle().await;
    assert_eq!(*feed.readers().borrow(), 0);
    assert_eq!(PANICS.load(Ordering::SeqCst), 0);
}
