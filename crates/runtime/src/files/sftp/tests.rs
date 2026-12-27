use super::{
    server::{Answer, Node, Server, Session},
    *,
};
use crate::files::IDLE;
use std::{
    pin::Pin,
    task::{Context, Poll},
};
use tokio::time::Instant;

const NEW: Publish = Publish::New { mode: Some(0o640) };
const IN_PLACE: &str = "open /d/original 18";
/// Whether the original may be written, without touching it.
const PROBE: &str = "open /d/original 2";
/// Synthetic content without a period that matches a block.
fn bytes(n: usize) -> Vec<u8> {
    (0..n).map(|i| (i % 251) as u8 ^ (i >> 15) as u8).collect()
}
async fn get(sftp: &Sftp, path: &str) -> Done<Vec<u8>> {
    let mut data = vec![];
    let n = sftp.read(path, &mut data, &Meter::default()).await?;
    assert_eq!(n, data.len() as u64);
    Ok(data)
}
async fn put(sftp: &Sftp, path: &str, data: &[u8], how: Publish) -> Done<()> {
    sftp.write(path, &mut &data[..], how, &Meter::default())
        .await
}
async fn rows(sftp: &Sftp, path: &str) -> Vec<Vec<Entry>> {
    let mut batches = vec![];
    let mut sink = |rows| {
        batches.push(rows);
        Ok(())
    };
    sftp.list(path, &mut sink).await.unwrap();
    batches
}
/// Let everything that can run do so.
async fn settle() {
    tokio::time::sleep(Duration::from_secs(1)).await;
}
/// Gives its data and then nothing, not even an end.
struct Stalling<'a>(&'a [u8]);
impl AsyncRead for Stalling<'_> {
    fn poll_read(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut tokio::io::ReadBuf<'_>,
    ) -> Poll<std::io::Result<()>> {
        if self.0.is_empty() {
            return Poll::Pending;
        }
        Pin::new(&mut self.0).poll_read(cx, buf)
    }
}
/// Gives some data and then an error, as when the browser goes away.
#[derive(Default)]
struct Breaking(bool);
impl AsyncRead for Breaking {
    fn poll_read(
        mut self: Pin<&mut Self>,
        _: &mut Context<'_>,
        buf: &mut tokio::io::ReadBuf<'_>,
    ) -> Poll<std::io::Result<()>> {
        if std::mem::replace(&mut self.0, true) {
            return Poll::Ready(Err(std::io::ErrorKind::ConnectionReset.into()));
        }
        buf.put_slice(b"half");
        Poll::Ready(Ok(()))
    }
}

// Reading.

#[tokio::test(start_paused = true)]
async fn data_is_in_order_whatever_the_server_does() {
    for size in [0, 1, BLOCK - 1, BLOCK, BLOCK + 1, 3 << 20] {
        for seed in [None, Some(1), Some(7)] {
            let server = Server::new();
            let data = bytes(size);
            server.file("/d/file", &data);
            server.with(|w| {
                w.shuffle = seed;
                w.short = seed;
                w.delay = Duration::from_millis(1);
            });
            let (sftp, _session) = server.connect().await;
            assert!(get(&sftp, "/d/file").await.unwrap() == data, "{size}");
            // Nothing is asked for twice.
            if seed.is_none() {
                assert_eq!(server.count("read"), size.div_ceil(BLOCK) + 1);
            }
            assert!(server.outstanding_max() <= WINDOW);
            assert_eq!(server.open_handles(), 0);
        }
    }
}
#[tokio::test(start_paused = true)]
async fn the_window_is_used_and_never_exceeded() {
    let server = Server::new();
    server.file("/d/file", &bytes(4 << 20));
    server.with(|w| w.delay = Duration::from_millis(1));
    let (sftp, _session) = server.connect().await;
    get(&sftp, "/d/file").await.unwrap();
    assert_eq!(server.outstanding_max(), WINDOW);

    let server = Server::new();
    server.with(|w| w.delay = Duration::from_millis(1));
    let (sftp, _session) = server.connect().await;
    let data = bytes(4 << 20);
    put(&sftp, "/d/file", &data, NEW).await.unwrap();
    assert!(server.data("/d/file").unwrap() == data);
    assert_eq!(server.outstanding_max(), WINDOW);
}
#[tokio::test(start_paused = true)]
async fn a_file_without_a_size_is_read_one_request_at_a_time() {
    let server = Server::new();
    let data = bytes(100_000);
    server.file("/d/proc", &data);
    server.with(|w| {
        w.items.get_mut(&b"/d/proc"[..]).unwrap().size = Some(0);
        w.delay = Duration::from_millis(1);
    });
    let (sftp, _session) = server.connect().await;
    assert!(get(&sftp, "/d/proc").await.unwrap() == data);
    assert_eq!(server.outstanding_max(), 1);
}
#[tokio::test]
async fn a_file_that_changes_its_size_is_read_to_its_end() {
    let server = Server::new();
    let data = bytes(5 * BLOCK + 9);
    for size in [1, BLOCK as u64, 90 * BLOCK as u64] {
        server.file("/d/file", &data);
        server.with(|w| w.items.get_mut(&b"/d/file"[..]).unwrap().size = Some(size));
        let (sftp, _session) = server.connect().await;
        assert!(get(&sftp, "/d/file").await.unwrap() == data);
    }
}
#[tokio::test(start_paused = true)]
async fn nothing_but_regular_files_is_opened() {
    let server = Server::new();
    server.add("/d/fifo", Node::Fifo);
    server.file("/d/file", b"x");
    server.add("/d/link", Node::Link("/d/file".into()));
    let (sftp, _session) = server.connect().await;
    for path in ["/d/fifo", "/d/link", "/d"] {
        assert_eq!(get(&sftp, path).await, Err(NOT_REGULAR), "{path}");
        let replaced = put(&sftp, path, b"new", Publish::Replace).await;
        assert_eq!(replaced, Err(NOT_REGULAR), "{path}");
        let new = put(&sftp, path, b"new", NEW).await;
        assert_eq!(new, Err(FileFailure::Exists), "{path}");
    }
    assert!(!server.fifo_opened());
    assert!(!server.log().iter().any(|entry| entry.starts_with("open ")));
    assert_eq!(get(&sftp, "/d/file").await.unwrap(), b"x");
}
/// Takes what it is given once in each `pause`.
struct Slow {
    pause: Duration,
    wait: Pin<Box<tokio::time::Sleep>>,
    data: Vec<u8>,
}
impl Slow {
    fn new(pause: Duration) -> Self {
        Self {
            pause,
            wait: Box::pin(tokio::time::sleep(pause)),
            data: vec![],
        }
    }
}
impl AsyncWrite for Slow {
    fn poll_write(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &[u8],
    ) -> Poll<std::io::Result<usize>> {
        std::task::ready!(self.wait.as_mut().poll(cx));
        let next = Instant::now() + self.pause;
        self.wait.as_mut().reset(next);
        self.data.extend(buf);
        Poll::Ready(Ok(buf.len()))
    }
    fn poll_flush(self: Pin<&mut Self>, _: &mut Context<'_>) -> Poll<std::io::Result<()>> {
        Poll::Ready(Ok(()))
    }
    fn poll_shutdown(self: Pin<&mut Self>, _: &mut Context<'_>) -> Poll<std::io::Result<()>> {
        Poll::Ready(Ok(()))
    }
}
#[tokio::test(start_paused = true)]
async fn a_slow_sink_is_waited_for_and_a_stuck_one_is_not() {
    let server = Server::new();
    let data = bytes(5 * BLOCK);
    server.file("/d/file", &data);
    let (sftp, _session) = server.connect().await;
    // Longer than the server may be silent.
    let mut slow = Slow::new(IDLE * 5);
    let read = sftp.read("/d/file", &mut slow, &Meter::default()).await;
    assert_eq!(read, Ok(data.len() as u64));
    assert!(slow.data == data);

    let mut stuck = Slow::new(SINK * 2);
    let began = Instant::now();
    let read = sftp.read("/d/file", &mut stuck, &Meter::default()).await;
    assert_eq!(read, Err(FileFailure::Cancelled));
    assert_eq!(began.elapsed(), SINK);
    settle().await;
    assert_eq!(server.open_handles(), 0);
    assert_eq!(get(&sftp, "/d/file").await.unwrap(), data);
}
#[tokio::test(start_paused = true)]
async fn a_cancelled_read_stops_and_leaves_the_session_usable() {
    let server = Server::new();
    server.file("/d/file", &bytes(4 << 20));
    let (sftp, _session) = server.connect().await;
    let meter = Meter::default();
    let mut slow = Slow::new(Duration::from_secs(5));
    let (read, ()) = tokio::join!(sftp.read("/d/file", &mut slow, &meter), async {
        tokio::time::sleep(Duration::from_secs(12)).await;
        meter.cancel();
    });
    assert_eq!(read, Err(FileFailure::Cancelled));
    assert_eq!(meter.bytes(), 2 * BLOCK as u64);
    settle().await;
    assert_eq!(server.open_handles(), 0);
    assert!(sftp.stat("/d/file", false).await.unwrap().is_some());
}

// The shared channel.

#[tokio::test(start_paused = true)]
async fn silence_ends_every_waiter() {
    let server = Server::new();
    server.file("/d/file", &bytes(1 << 20));
    let (sftp, _session) = server.connect().await;
    server.special(vec![("read", Answer::Late)]);
    let began = Instant::now();
    let (read, stat, list, made) = tokio::join!(
        get(&sftp, "/d/file"),
        async {
            tokio::time::sleep(Duration::from_secs(30)).await;
            sftp.stat("/d/file", false).await.map(drop)
        },
        async {
            tokio::time::sleep(Duration::from_secs(31)).await;
            sftp.list("/d", &mut |_| Ok(())).await
        },
        async {
            tokio::time::sleep(Duration::from_secs(32)).await;
            sftp.mkdir("/d/new").await
        },
    );
    assert_eq!(read, Err(FileFailure::Timeout));
    assert_eq!(stat, Err(FileFailure::Timeout));
    assert_eq!(list, Err(FileFailure::Timeout));
    assert_eq!(made, Err(FileFailure::Timeout));
    assert_eq!(began.elapsed(), IDLE);
    // And nothing is sent any more.
    assert!(sftp.closed());
    let requests = server.requests();
    assert_eq!(sftp.home().await, Err(FileFailure::Timeout));
    assert_eq!(server.requests(), requests);
}
#[tokio::test(start_paused = true)]
async fn an_idle_session_never_times_out() {
    let server = Server::new();
    let (sftp, _session) = server.connect().await;
    tokio::time::sleep(IDLE * 100).await;
    assert_eq!(sftp.home().await.unwrap(), "/d");
    // Slow, but not silent.
    server.file("/d/file", &bytes(10 * BLOCK));
    server.with(|w| w.delay = IDLE / 2);
    get(&sftp, "/d/file").await.unwrap();
    assert!(!sftp.closed());
}
#[tokio::test(start_paused = true)]
async fn a_dropped_caller_disturbs_nobody() {
    let server = Server::new();
    let data = bytes(2 << 20);
    server.file("/d/file", &data);
    server.with(|w| w.delay = Duration::from_millis(1));
    // Room for much less than a frame, so that callers go away in the middle.
    let (sftp, _session) = server.connect_over(1000).await;
    for after in 0..150 {
        let limit = Duration::from_millis(after);
        let _ = tokio::time::timeout(limit, get(&sftp, "/d/file")).await;
        let source = put(&sftp, "/d/new", &data, NEW);
        let _ = tokio::time::timeout(limit, source).await;
        let _ = tokio::time::timeout(limit, sftp.list("/d", &mut |_| Ok(()))).await;
        assert_eq!(sftp.home().await.unwrap(), "/d");
    }
    assert!(get(&sftp, "/d/file").await.unwrap() == data);
    settle().await;
    assert_eq!((server.open_handles(), server.partials()), (0, 0));
}
#[tokio::test(start_paused = true)]
async fn several_operations_share_a_channel() {
    let server = Server::new();
    let (one, two) = (bytes(3 << 20), bytes((2 << 20) + 77));
    server.file("/d/one", &one);
    server.with(|w| {
        w.shuffle = Some(3);
        w.delay = Duration::from_micros(1);
    });
    let (sftp, _session) = server.connect().await;
    let other = sftp.clone();
    let (read, written, listed) = tokio::join!(
        get(&sftp, "/d/one"),
        put(&other, "/d/two", &two, NEW),
        rows(&sftp, "/")
    );
    assert!(read.unwrap() == one);
    written.unwrap();
    assert!(server.data("/d/two").unwrap() == two);
    assert_eq!(listed[0][0].name, "d");
    assert!(server.outstanding_max() > WINDOW);
}
#[tokio::test(start_paused = true)]
async fn the_channel_ends_with_the_last_clone() {
    let server = Server::new();
    let (sftp, session) = server.connect().await;
    let other = sftp.clone();
    drop(sftp);
    other.home().await.unwrap();
    drop(other);
    session.finished().await;
}
#[tokio::test(start_paused = true)]
async fn a_lost_connection_is_explained() {
    for (reason, reading, changing) in [
        (
            Some(SshError::Closed),
            FileFailure::Ssh(SshError::Closed),
            FileFailure::Unfinished(Some(SshError::Closed)),
        ),
        (
            None,
            FileFailure::other("the SFTP session ended unexpectedly"),
            FileFailure::Unfinished(None),
        ),
    ] {
        for (step, change) in [("opendir", false), ("mkdir", true), ("write", true)] {
            let server = Server::new();
            let (sftp, session) = server.connect().await;
            server.special(vec![(step, Answer::Hangup)]);
            session.closed.send_replace(reason.clone());
            let result = match step {
                "opendir" => sftp.list("/d", &mut |_| Ok(())).await,
                "mkdir" => sftp.mkdir("/d/new").await,
                _ => put(&sftp, "/d/new", b"new", NEW).await,
            };
            let expected = if change { &changing } else { &reading };
            assert_eq!(result.as_ref(), Err(expected), "{step}");
            if change {
                let shown = expected.to_string();
                let end = "The change may be incomplete. Check the destination before retrying.";
                assert!(shown.ends_with(end), "{shown}");
            }
            // A change that cannot be sent has not begun.
            let requests = server.requests();
            assert_eq!(sftp.mkdir("/d/other").await.as_ref(), Err(&reading));
            assert_eq!(server.requests(), requests);
        }
    }
}
#[tokio::test(start_paused = true)]
async fn an_unnoticed_loss_is_known_before_the_next_change() {
    let server = Server::new();
    let (sftp, session) = server.connect().await;
    assert!(!sftp.closed());
    session.cut(Some(SshError::Closed));
    assert!(sftp.closed());
}
#[tokio::test(start_paused = true)]
async fn an_ended_channel_is_closed_at_once() {
    // Only the channel ends. The connection lives, so there is no reason yet.
    let server = Server::new();
    let (sftp, session) = server.connect().await;
    session.cut(None);
    tokio::time::sleep(Duration::from_millis(500)).await;
    assert!(sftp.closed());
    // Nothing was sent, so nothing can be unfinished.
    let ended = FileFailure::other("the SFTP session ended unexpectedly");
    assert_eq!(sftp.mkdir("/d/new").await, Err(ended));
    // A reason that comes in time is still told.
    let (sftp, session) = server.connect().await;
    session.cut(None);
    let (made, ()) = tokio::join!(sftp.mkdir("/d/new"), async {
        tokio::time::sleep(Duration::from_millis(500)).await;
        session.closed.send_replace(Some(SshError::Closed));
    });
    // This one was sent before the end was seen.
    assert_eq!(made, Err(FileFailure::Unfinished(Some(SshError::Closed))));
    assert_eq!(server.count("mkdir"), 0);
}
#[tokio::test(start_paused = true)]
async fn a_change_after_a_broken_input_has_not_begun() {
    /// Takes the greeting and nothing else.
    struct Broken(usize);
    impl AsyncWrite for Broken {
        fn poll_write(
            mut self: Pin<&mut Self>,
            _: &mut Context<'_>,
            buf: &[u8],
        ) -> Poll<std::io::Result<usize>> {
            match self.0.checked_sub(buf.len()) {
                Some(left) => {
                    self.0 = left;
                    Poll::Ready(Ok(buf.len()))
                }
                None => Poll::Ready(Err(std::io::ErrorKind::BrokenPipe.into())),
            }
        }
        fn poll_flush(self: Pin<&mut Self>, _: &mut Context<'_>) -> Poll<std::io::Result<()>> {
            Poll::Ready(Ok(()))
        }
        fn poll_shutdown(self: Pin<&mut Self>, _: &mut Context<'_>) -> Poll<std::io::Result<()>> {
            Poll::Ready(Ok(()))
        }
    }
    let (output, mut end) = tokio::io::duplex(1000);
    end.write_all(&[0, 0, 0, 5, 2, 0, 0, 0, 3]).await.unwrap();
    let (_alive, closed) = watch::channel(None);
    let sftp = Sftp::open_session(Broken(9), output, closed).await.unwrap();
    let (first, second) = tokio::join!(sftp.mkdir("/d/one"), sftp.mkdir("/d/two"));
    assert_eq!(first, Err(FileFailure::Unfinished(None)));
    let ended = FileFailure::other("the SFTP session ended unexpectedly");
    assert_eq!(second, Err(ended));
    assert!(sftp.closed());
}
#[tokio::test(start_paused = true)]
async fn a_failed_greeting_is_explained() {
    async fn greet(server: impl AsyncFnOnce(tokio::io::DuplexStream)) -> FileFailure {
        let (client, end) = tokio::io::duplex(1000);
        let (output, input) = tokio::io::split(client);
        let (_alive, closed) = watch::channel(None);
        let (result, ()) = tokio::join!(Sftp::open_session(input, output, closed), server(end));
        result.err().unwrap()
    }
    let silent = greet(async |mut end| {
        let _ = end.read_to_end(&mut vec![]).await;
    });
    assert_eq!(silent.await, FileFailure::Timeout);
    let ended = greet(async |end| drop(end)).await.to_string();
    assert!(ended.contains("Check that SFTP is enabled"), "{ended}");
    for noise in [
        &b"Welcome! password=hunter2\n"[..],
        &[0, 0, 0, 5, 2, 0, 0, 0, 2],
    ] {
        let error = greet(async |mut end| {
            end.write_all(noise).await.unwrap();
        });
        let error = error.await.to_string();
        assert!(error.contains("SFTP version 3"), "{error}");
        assert!(!error.contains("hunter2"));
    }
}
#[tokio::test(start_paused = true)]
async fn broken_replies_end_the_session() {
    // Data nobody asked for: too much, none, and a length beyond the packet.
    for data in [&[7; 40][..], &[]] {
        let (client, mut end) = tokio::io::duplex(1 << 16);
        let (output, input) = tokio::io::split(client);
        let (_alive, closed) = watch::channel(None);
        let answer = async {
            end.read_exact(&mut [0; 9]).await.unwrap();
            end.write_all(&[0, 0, 0, 5, 2, 0, 0, 0, 3]).await.unwrap();
            loop {
                let n = end.read_u32().await.unwrap() as usize;
                let mut packet = vec![0; n];
                end.read_exact(&mut packet).await.unwrap();
                let mut reply = vec![DATA];
                reply.extend(&packet[1..5]);
                match packet[0] {
                    OPEN => {
                        reply[0] = HANDLE;
                        string(&mut reply, b"h");
                    }
                    READ_AT => string(&mut reply, data),
                    _ => {
                        reply[0] = ATTRS;
                        number(&mut reply, 1 | 4);
                        reply.extend(20_u64.to_be_bytes());
                        number(&mut reply, 0o100644);
                    }
                }
                let read = packet[0] == READ_AT;
                end.write_u32(reply.len() as u32).await.unwrap();
                end.write_all(&reply).await.unwrap();
                if read {
                    std::future::pending::<()>().await;
                }
            }
        };
        let client = async {
            let sftp = Sftp::open_session(input, output, closed).await.unwrap();
            let error = get(&sftp, "/d/file").await.unwrap_err().to_string();
            assert!(error.contains("invalid SFTP reply"), "{error}");
            assert!(sftp.closed());
        };
        tokio::select! {
            () = answer => {}
            () = client => {}
        }
    }
}
/// A session with a server that answers every request with what `reply` makes of
/// its kind.
async fn against(
    reply: impl Fn(u8) -> (u8, Vec<u8>) + Send + 'static,
) -> (Sftp, watch::Sender<Option<SshError>>) {
    let (client, end) = tokio::io::duplex(1 << 16);
    tokio::spawn(async move {
        let (mut input, mut output) = tokio::io::split(end);
        input.read_exact(&mut [0; 9]).await.unwrap();
        let version = [0, 0, 0, 5, 2, 0, 0, 0, 3];
        output.write_all(&version).await.unwrap();
        while let Ok(n) = input.read_u32().await {
            let mut packet = vec![0; n as usize];
            input.read_exact(&mut packet).await.unwrap();
            let (kind, body) = reply(packet[0]);
            let mut frame = vec![];
            string(&mut frame, &[&[kind], &packet[1..5], &body].concat());
            if output.write_all(&frame).await.is_err() {
                return;
            }
            // So that paused time moves on.
            tokio::time::sleep(Duration::from_millis(1)).await;
        }
    });
    let (output, input) = tokio::io::split(client);
    let (alive, closed) = watch::channel(None);
    let sftp = Sftp::open_session(input, output, closed).await.unwrap();
    (sftp, alive)
}
#[tokio::test(start_paused = true)]
async fn hostile_lengths_are_refused() {
    let (sftp, _alive) = against(|_| (HANDLE, blob(&[1; LONGEST_HANDLE + 1]))).await;
    assert!(sftp.list("/d", &mut |_| Ok(())).await.is_err());
    assert!(sftp.closed());
    let (sftp, _alive) = against(|kind| match kind {
        OPENDIR => (HANDLE, blob(b"h")),
        _ => (NAME, vec![255; 4]),
    })
    .await;
    assert!(sftp.list("/d", &mut |_| Ok(())).await.is_err());
    let (sftp, _alive) = against(|_| (ATTRS, vec![0; REPLY])).await;
    assert!(sftp.stat("/d", false).await.is_err());
}
#[tokio::test(start_paused = true)]
async fn an_endless_listing_of_dots_is_ended() {
    let (sftp, _alive) = against(|kind| match kind {
        OPENDIR => (HANDLE, blob(b"h")),
        _ => {
            let mut b = vec![];
            number(&mut b, 1);
            string(&mut b, b".");
            string(&mut b, b"");
            number(&mut b, 0);
            (NAME, b)
        }
    })
    .await;
    let mut calls = 0;
    let mut sink = |_| {
        calls += 1;
        Ok(())
    };
    let listing = sftp.list("/d", &mut sink);
    let listed = tokio::time::timeout(IDLE, listing).await.unwrap();
    let error = listed.unwrap_err().to_string();
    assert!(error.contains("invalid SFTP reply"), "{error}");
    assert_eq!(calls, 0);
}

// Folders and names.

#[tokio::test(start_paused = true)]
async fn listings_are_pipelined_and_never_fail_over_a_name() {
    let server = Server::new();
    for n in 0..3000 {
        server.file(&format!("/d/file {n}"), b"abc");
    }
    server.add("/d/to folder", Node::Link("/".into()));
    server.add("/d/to file", Node::Link("/d/file 1".into()));
    server.add("/d/to nothing", Node::Link("/missing".into()));
    server.add("/d/folder", Node::Folder);
    server.add("/d/fifo", Node::Fifo);
    let long = [&b"/d/"[..], &vec![b'x'; PATH + 1]].concat();
    for raw in [
        &b"/d/latin \xe9"[..],
        "/d/a\u{202e}gnp.exe".as_bytes(),
        b"/d/line\nbreak",
        &long,
    ] {
        server.add(raw, Node::File(vec![]));
    }
    server.add("/d/雪 'quote\" 👩\u{200d}💻", Node::File(vec![]));
    server.with(|w| w.delay = Duration::from_millis(1));
    let (sftp, _session) = server.connect().await;
    let mut batches = rows(&sftp, "/d").await;
    assert_eq!(server.outstanding_max(), LISTING);
    // The links with their targets come last, on their own.
    let again = batches.pop().unwrap();
    assert_eq!(again.len(), 1);
    assert!(again[0].name == "to folder" && again[0].link_folder);
    let all = batches.concat();
    assert_eq!(all.len(), 3010);
    let row = |name: &str| all.iter().find(|row| row.name == name).unwrap().clone();
    assert_eq!(
        row("file 7"),
        Entry {
            name: "file 7".into(),
            kind: EntryKind::File,
            size: 3,
            modified: Some(1_700_000_000),
            mode: Some(0o644),
            owner: Some((1000, 1000)),
            link_folder: false,
            usable: true,
        }
    );
    assert_eq!(row("to folder").kind, EntryKind::Link);
    assert!(!row("to folder").link_folder);
    assert_eq!(row("folder").kind, EntryKind::Folder);
    assert_eq!(row("fifo").kind, EntryKind::Other);
    assert!(row("雪 'quote\" 👩\u{200d}💻").usable);
    let bad: Vec<_> = all.iter().filter(|row| !row.usable).collect();
    assert_eq!(bad.len(), 3);
    for row in bad {
        assert!(row.name.chars().count() <= SHOWN && !row.name.contains(disguises));
    }
    // Odd to look at, but it can be addressed, so it stays as it is.
    assert!(row("a\u{202e}gnp.exe").usable);
    let sent = serde_json::to_value(row("folder")).unwrap();
    assert_eq!(sent["linkFolder"], false);
    assert_eq!(sent["kind"], "folder");
    assert_eq!(server.open_handles(), 0);
}
#[tokio::test]
async fn a_name_with_direction_marks_can_be_used() {
    let server = Server::new();
    let path = "/d/\u{200f}שלום.txt";
    server.file(path, b"x");
    let (sftp, _session) = server.connect().await;
    let row = rows(&sftp, "/d").await.concat().remove(0);
    assert!(row.usable);
    assert_eq!(join("/d", &row.name), path);
    assert_eq!(get(&sftp, &join("/d", &row.name)).await.unwrap(), b"x");
}
/// A server follows a link whose path ends with a slash.
#[tokio::test]
async fn a_slash_at_the_end_does_not_reach_through_a_link() {
    let server = Server::new();
    server.add("/d/target", Node::Folder);
    server.add("/d/link", Node::Link("/d/target".into()));
    let (sftp, _session) = server.connect().await;
    for path in ["/d/link", "/d/link/", "/d/link//"] {
        let refused = sftp.chmod(path, 0o700).await.unwrap_err();
        assert_eq!(refused.code(), "unsupported", "{path}");
        let row = sftp.stat(path, false).await.unwrap().unwrap();
        assert_eq!((&*row.name, row.kind), ("link", EntryKind::Link));
        let target = sftp.stat(path, true).await.unwrap().unwrap();
        assert_eq!(target.kind, EntryKind::Folder);
        assert_eq!(sftp.mkdir(path).await, Err(FileFailure::Exists));
    }
    assert_eq!(server.mode("/d/target"), 0o755);
    sftp.rename("/d/link/", "/d/moved/", false).await.unwrap();
    assert!(sftp.remove_folder("/d/moved/").await.is_err());
    sftp.remove_file("/d/moved/").await.unwrap();
    // It still works on folders, and on the root.
    sftp.chmod("/d/target/", 0o700).await.unwrap();
    assert_eq!(server.mode("/d/target"), 0o700);
    sftp.remove_folder("/d/target/").await.unwrap();
    assert_eq!(sftp.stat("//", false).await.unwrap().unwrap().name, "/");
}
#[tokio::test(start_paused = true)]
async fn at_most_a_thousand_links_are_looked_up() {
    let server = Server::new();
    for n in 0..1500 {
        server.add(format!("/d/{n}"), Node::Link("/".into()));
    }
    let (sftp, _session) = server.connect().await;
    let batches = rows(&sftp, "/d").await;
    assert_eq!(batches.last().unwrap().len(), LINKS);
    assert_eq!(server.count("stat"), LINKS);
}
#[tokio::test(start_paused = true)]
async fn a_sink_can_stop_a_listing() {
    let server = Server::new();
    server.with(|w| w.page = 1);
    for n in 0..100 {
        server.file(&format!("/d/{n}"), b"");
    }
    let (sftp, _session) = server.connect().await;
    let stop = &mut |_| Err(FileFailure::Cancelled);
    assert_eq!(sftp.list("/d", stop).await, Err(FileFailure::Cancelled));
    settle().await;
    assert_eq!(server.open_handles(), 0);
    assert_eq!(rows(&sftp, "/d").await.concat().len(), 100);
}
#[tokio::test]
async fn paths_and_attributes() {
    let server = Server::new();
    server.file("/d/file", b"abc");
    server.add("/d/link", Node::Link("/d/file".into()));
    let (sftp, _session) = server.connect().await;
    assert_eq!(sftp.home().await.unwrap(), "/d");
    assert_eq!(sftp.resolve("/d/link").await.unwrap(), "/d/file");
    assert_eq!(sftp.readlink("/d/link").await.unwrap(), "/d/file");
    let link = sftp.stat("/d/link", false).await.unwrap().unwrap();
    assert_eq!((&*link.name, link.kind), ("link", EntryKind::Link));
    let target = sftp.stat("/d/link", true).await.unwrap().unwrap();
    assert_eq!((target.kind, target.size), (EntryKind::File, 3));
    assert_eq!(sftp.stat("/d/none", true).await, Ok(None));
    assert_eq!(sftp.stat("/", true).await.unwrap().unwrap().name, "/");

    assert_eq!(sftp.space("/d").await, Ok(Some(40_960)));
    let all = Abilities {
        chmod: true,
        links: true,
        exclusive_create: true,
        space: true,
    };
    assert_eq!(sftp.can(), all);

    sftp.chmod("/d/file", 0o104_711).await.unwrap();
    assert_eq!(server.mode("/d/file"), 0o4711);
    let refused = sftp.chmod("/d/link", 0o600).await.unwrap_err();
    assert_eq!(refused.code(), "unsupported");
    assert_eq!(server.count("setstat path 4"), 1);

    let requests = server.requests();
    let long = "x".repeat(PATH + 1);
    for bad in ["", "a\nb", "a\0b", &long] {
        let error = sftp.remove_file(bad).await.unwrap_err();
        assert_eq!(error.code(), "unsupported");
        assert!(get(&sftp, bad).await.is_err());
        assert!(put(&sftp, bad, b"", NEW).await.is_err());
        assert!(sftp.rename("/d/file", bad, false).await.is_err());
    }
    assert_eq!(server.requests(), requests);

    server.with(|w| w.extensions.clear());
    let (plain, _session) = server.connect().await;
    assert_eq!(plain.space("/d").await, Ok(None));
    assert!(!plain.can().space);
}
#[tokio::test]
async fn folders_are_made_once_and_removed_empty() {
    let server = Server::new();
    server.add("/d/link", Node::Link("/".into()));
    let (sftp, _session) = server.connect().await;
    sftp.mkdir("/d/new").await.unwrap();
    for taken in ["/d/new", "/d/link"] {
        assert_eq!(sftp.mkdir(taken).await, Err(FileFailure::Exists));
    }
    assert_eq!(sftp.mkdir("/none/new").await, Err(FileFailure::NotFound));
    server.file("/d/new/file", b"");
    let full = sftp.remove_folder("/d/new").await;
    assert_eq!(full, Err(FileFailure::NotEmpty));
    sftp.remove_file("/d/new/file").await.unwrap();
    sftp.remove_folder("/d/new").await.unwrap();
    // The link goes, its target stays.
    let link = sftp.remove_folder("/d/link").await.unwrap_err();
    assert_eq!(link.code(), "other");
    sftp.remove_file("/d/link").await.unwrap();
    assert!(sftp.stat("/", false).await.unwrap().is_some());
    assert_eq!(sftp.stat("/d/link", false).await, Ok(None));
}
#[tokio::test]
async fn renames_overwrite_only_files_and_only_when_asked() {
    let server = Server::new();
    server.file("/d/a", b"a");
    server.file("/d/b", b"b");
    server.add("/d/folder", Node::Folder);
    let (sftp, _session) = server.connect().await;
    let taken = sftp.rename("/d/a", "/d/b", false).await;
    assert_eq!(taken, Err(FileFailure::Exists));
    assert_eq!(server.count("rename"), 0);
    for (from, to) in [("/d/a", "/d/folder"), ("/d/folder", "/d/a")] {
        assert_eq!(sftp.rename(from, to, true).await, Err(NOT_REGULAR));
    }
    let inside = sftp.rename("/d/folder", "/d/folder/x", false).await;
    assert_eq!(inside.unwrap_err().code(), "unsupported");
    sftp.rename("/d/folder", "/d/folder2", false).await.unwrap();
    sftp.rename("/d/a", "/d/b", true).await.unwrap();
    assert_eq!(server.data("/d/b").unwrap(), b"a");
    assert_eq!(server.data("/d/a"), None);

    // A plain failure for no visible reason.
    server.special(vec![("rename", Answer::Status(4))]);
    let moved = sftp.rename("/d/b", "/other", false).await;
    assert_eq!(moved, Err(FileFailure::CrossDevice));
    let missing = sftp.rename("/d/none", "/other", false).await;
    assert_eq!(missing, Err(FileFailure::NotFound));
    let nowhere = sftp.rename("/d/b", "/none/b", false).await.unwrap_err();
    assert_eq!(nowhere.code(), "other");
    server.special(vec![("rename", Answer::Status(3))]);
    let refused = sftp.rename("/d/b", "/other", false).await;
    assert_eq!(refused, Err(FileFailure::PermissionDenied));

    server.with(|w| w.extensions.clear());
    let (plain, _session) = server.connect().await;
    server.file("/d/c", b"c");
    let refused = plain.rename("/d/b", "/d/c", true).await.unwrap_err();
    assert_eq!(refused.code(), "unsupported");
}
#[test]
fn only_our_temporary_names_are_partial() {
    assert!(is_partial(&partial("/d/file")));
    assert!(partial("/d/file").starts_with("/d/.rs-termix-"));
    assert!(!partial("file").contains('/'));
    for name in [
        "/d/.rs-termix-other.part",
        "/d/file",
        "/d/.rs-termix-00000000000000000000000000000000",
        "/d/.rs-termix-0000000000000000000000000000000G.part",
        "/d/.rs-termix-00000000000000000000000000000000.part/..",
    ] {
        assert!(!is_partial(name), "{name}");
    }
}
#[tokio::test]
async fn a_leftover_is_removed_and_other_files_are_spared() {
    let server = Server::new();
    let path = partial("/d/file");
    server.file(&path, b"part");
    server.file("/d/.rs-termix-other.part", b"other");
    let (sftp, _session) = server.connect().await;
    for _ in 0..2 {
        // The second time it is gone already.
        sftp.remove_partial(&path).await.unwrap();
        assert_eq!(server.partials(), 1);
    }
    assert!(
        sftp.remove_partial("/d/.rs-termix-other.part")
            .await
            .is_err()
    );
    assert_eq!(server.partials(), 1);
}
#[test]
fn status_replies_are_typed() {
    let reply = |code: u32, message: &str| {
        let mut b = vec![STATUS, 0, 0, 0, 1];
        number(&mut b, code);
        string(&mut b, message.as_bytes());
        Packet(b)
    };
    for (code, message, writing, expected) in [
        (2, "No such file", false, FileFailure::NotFound),
        (3, "Permission denied", false, FileFailure::PermissionDenied),
        (4, "Failure", true, FileFailure::WriteFailed),
        (4, "No space left on device", true, FileFailure::DiskFull),
        (15, "", true, FileFailure::DiskFull),
        (
            4,
            "Failure",
            false,
            FileFailure::Other("SFTP status 4: Failure".into()),
        ),
    ] {
        assert_eq!(refusal(&reply(code, message), writing), Ok(expected));
    }
    let secret = refusal(&reply(4, "bad\x1b\npassword=hunter2"), false).unwrap();
    assert!(!format!("{secret} {secret:?}").contains("hunter2"));
    let long = refusal(&reply(4, &"word ".repeat(9999)), false).unwrap();
    assert!(long.to_string().len() < 300);
    // Not a refusal, so nothing may be concluded from it.
    for code in [0, 6, 7] {
        assert!(refusal(&reply(code, ""), true).is_err());
    }
}

// Publishing: the rules and tests of the client before this one.

async fn upload(
    replace: bool,
    special: Vec<(&'static str, Answer)>,
) -> (Done<()>, Vec<String>, Server, Meter) {
    let server = Server::new();
    if replace {
        server.file("/d/original", b"original");
    }
    server.special(special);
    let (sftp, session) = server.connect().await;
    let how = if replace { Publish::Replace } else { NEW };
    let meter = Meter::default();
    let mut source = &b"new"[..];
    let result = sftp.write("/d/original", &mut source, how, &meter).await;
    drop(sftp);
    // A late server still works through what it was sent.
    let _ = tokio::time::timeout(IDLE * 10, session.finished()).await;
    (result, server.log(), server, meter)
}
#[tokio::test(start_paused = true)]
async fn a_replacement_is_renamed_over_the_original() {
    let (result, log, server, meter) = upload(true, vec![]).await;
    assert_eq!(result, Ok(()));
    assert_eq!(
        log,
        [
            "lstat",
            "open part 42",
            "fstat",
            "setstat 2",
            "write",
            "setstat 4",
            "fsync",
            "close",
            "posix-rename"
        ]
    );
    assert_eq!(server.data("/d/original").unwrap(), b"new");
    assert_eq!(server.mode("/d/original"), 0o644);
    server.with(|w| assert_eq!(w.items[&b"/d/original"[..]].owner, (1000, 1000)));
    assert_eq!((meter.bytes(), meter.leftover()), (3, None));
}
#[tokio::test(start_paused = true)]
async fn a_new_file_appears_complete() {
    let (result, log, server, _) = upload(false, vec![]).await;
    assert_eq!(result, Ok(()));
    assert_eq!(
        log,
        [
            "lstat",
            "open part 42",
            "write",
            "setstat 4",
            "close",
            "lstat",
            "rename"
        ]
    );
    assert_eq!(server.data("/d/original").unwrap(), b"new");
    assert_eq!(server.mode("/d/original"), 0o640);
    assert_eq!(server.partials(), 0);
    // The temporary file is private until then, and 0644 is the default.
    let (sftp, _session) = server.connect().await;
    let mut stalling = Stalling(b"data");
    let meter = Meter::default();
    let how = Publish::New { mode: None };
    let (result, ()) = tokio::join!(sftp.write("/d/two", &mut stalling, how, &meter), async {
        settle().await;
        server.with(|w| {
            let part = w.items.iter().find(|(k, _)| k.ends_with(b".part"));
            assert_eq!(part.unwrap().1.mode, 0o100600);
        });
        assert_eq!(server.data("/d/two"), None);
        meter.cancel();
    });
    assert_eq!(result, Err(FileFailure::Cancelled));
    assert_eq!((server.partials(), meter.leftover()), (0, None));
    sftp.write("/d/two", &mut &b""[..], how, &Meter::default())
        .await
        .unwrap();
    assert_eq!(server.mode("/d/two"), 0o644);
}
#[tokio::test(start_paused = true)]
async fn a_file_that_appears_meanwhile_is_not_overwritten() {
    let server = Server::new();
    let (sftp, _session) = server.connect().await;
    let (mut far, mut source) = tokio::io::duplex(100);
    let meter = Meter::default();
    let (result, ()) = tokio::join!(sftp.write("/d/file", &mut source, NEW, &meter), async {
        far.write_all(b"mine").await.unwrap();
        settle().await;
        server.file("/d/file", b"theirs");
        drop(far);
    });
    assert_eq!(result, Err(FileFailure::Exists));
    assert_eq!(server.data("/d/file").unwrap(), b"theirs");
    assert_eq!(server.partials(), 0);
}
#[tokio::test(start_paused = true)]
async fn a_temporary_file_is_handed_back_unless_the_server_settled_it() {
    let refused = |refused| Some(refused);
    for (special, expected) in [
        // Refused, and removed: nothing is left.
        (vec![("write", Answer::Status(4))], None),
        // Refused again: another session would not help.
        (
            vec![
                ("write", Answer::Status(4)),
                ("remove part", Answer::Status(3)),
            ],
            refused(true),
        ),
        // Never created.
        (vec![("open part 42", Answer::Status(4))], None),
        (vec![("open part 42", Answer::Status(14))], None),
        // No usable answer.
        (vec![("open part 42", Answer::WrongId)], refused(false)),
        (vec![("write", Answer::WrongId)], refused(false)),
        (
            vec![
                ("write", Answer::Status(4)),
                ("remove part", Answer::WrongId),
            ],
            refused(false),
        ),
        (
            vec![("write", Answer::Status(4)), ("close", Answer::Hangup)],
            refused(false),
        ),
    ] {
        for replace in [true, false] {
            let (result, _, server, meter) = upload(replace, special.clone()).await;
            assert!(result.is_err());
            let leftover = meter.leftover();
            let state = leftover.as_ref().map(|left| left.refused);
            assert_eq!(state, expected, "{special:?}");
            assert!(leftover.is_none_or(|left| is_partial(&left.path)));
            if replace {
                assert_eq!(server.data("/d/original").unwrap(), b"original");
            }
        }
    }
}
#[tokio::test(start_paused = true)]
async fn original_is_never_opened_after_a_stall_or_protocol_error() {
    for answer in [
        Answer::Late,
        Answer::WrongId,
        Answer::WrongKind,
        Answer::Hangup,
        Answer::Status(0),
        Answer::Status(7),
    ] {
        for step in [
            "open part 42",
            "fstat",
            "setstat 2",
            "write",
            "setstat 4",
            "fsync",
            "close",
            "posix-rename",
            PROBE,
        ] {
            // Status 0 is what these steps expect.
            let expected = !matches!(step, "open part 42" | "fstat" | PROBE);
            if matches!(answer, Answer::Status(0)) && expected {
                continue;
            }
            let mut special = vec![(step, answer)];
            if step == PROBE {
                // A genuine refusal selects the fallback, then that goes wrong.
                special.push(("setstat 2", Answer::Status(3)));
            }
            let (result, log, server, meter) = upload(true, special).await;
            let failure = result.unwrap_err();
            let timeout = matches!(answer, Answer::Late);
            assert_eq!(
                failure == FileFailure::Timeout,
                timeout,
                "{step} {answer:?}"
            );
            assert_eq!(log.last().unwrap(), step, "{answer:?} {log:?}");
            assert!(!log.iter().any(|entry| entry == IN_PLACE), "{log:?}");
            assert!(!meter.leftover().unwrap().refused);
            // A rename may have been carried out before the reply went wrong.
            if step != "posix-rename" {
                assert_eq!(server.data("/d/original").unwrap(), b"original");
            }
        }
    }
}
#[tokio::test(start_paused = true)]
async fn a_cleanup_that_goes_wrong_changes_no_result() {
    for answer in [Answer::Late, Answer::WrongId, Answer::Hangup] {
        // The data could not be stored: the original is not opened after that.
        let broken = ("remove part", answer);
        let special = vec![("fsync", Answer::Status(4)), broken];
        let (result, log, server, meter) = upload(true, special).await;
        assert_eq!(result, Err(FileFailure::WriteFailed));
        assert_eq!(log.last().unwrap(), "remove part");
        assert!(!log.iter().any(|entry| entry == IN_PLACE), "{log:?}");
        assert_eq!(server.data("/d/original").unwrap(), b"original");
        assert!(!meter.leftover().unwrap().refused);
        // The change was complete already.
        let special = vec![("setstat 2", Answer::Status(3)), broken];
        let (result, _, server, meter) = upload(true, special).await;
        assert_eq!(result, Ok(()));
        assert_eq!(server.data("/d/original").unwrap(), b"new");
        let left = meter.leftover().unwrap();
        assert!(!left.refused && !left.complete);
    }
}
#[tokio::test(start_paused = true)]
async fn refused_metadata_copies_the_complete_data_over_the_original() {
    for (step, code) in [("fstat", 8), ("setstat 2", 3), ("setstat 2", 4)] {
        for removal in [0, 3] {
            let server = Server::new();
            server.file("/d/original", b"original");
            let (sftp, session) = server.connect().await;
            let mut special = vec![(step, Answer::Status(code))];
            if removal != 0 {
                special.push(("remove part", Answer::Status(removal)));
            }
            server.special(special);
            let meter = Meter::default();
            let mut source = &b"new"[..];
            let result = sftp.write("/d/original", &mut source, Publish::Replace, &meter);
            let result = result.await;
            assert_eq!(result, Ok(()), "{step}");
            drop(sftp);
            session.finished().await;
            let log = server.log();
            let at = |entry| log.iter().position(|e| e == entry).unwrap();
            // Asked for before the data, and truncated only after all of it.
            assert!(at(step) < at(PROBE) && at(PROBE) < at("write"));
            assert!(at("write") < at("open part 1") && at("open part 1") < at(IN_PLACE));
            assert!(at(IN_PLACE) < at("remove part"));
            assert_eq!(log[at(PROBE) - 1], "lstat");
            assert_eq!(log[at(IN_PLACE) - 1], "lstat");
            // The original keeps its owner and mode, so these are not tried.
            assert!(!log.iter().any(|e| e == "setstat 4" || e == "posix-rename"));
            assert_eq!(server.data("/d/original").unwrap(), b"new");
            assert_eq!(server.mode("/d/original"), 0o644);
            assert_eq!(server.open_handles(), 0);
            let refused = meter.leftover().map(|left| left.refused);
            assert_eq!(refused, (removal != 0).then_some(true));
        }
    }
    // No temporary file: only now does the source go straight into the original.
    let (result, log, ..) = upload(true, vec![("open part 42", Answer::Status(3))]).await;
    assert_eq!(result, Ok(()));
    assert_eq!(log[2..], ["lstat", IN_PLACE, "write", "close"]);
}
/// A server that refuses the owner, one without `posix-rename`, and a read-only
/// original that this user may write all the same.
fn without_a_rename() -> [Server; 3] {
    let servers = [Server::new(), Server::new(), Server::new()];
    for server in &servers {
        server.file("/d/original", b"original");
    }
    servers[0].special(vec![("setstat 2", Answer::Status(3))]);
    servers[1].with(|w| w.extensions.clear());
    servers[2].with(|w| {
        w.privileged = true;
        w.items.get_mut(&b"/d/original"[..]).unwrap().mode = 0o100444;
    });
    servers
}
#[tokio::test(start_paused = true)]
async fn the_original_is_not_touched_before_the_upload_is_complete() {
    for server in without_a_rename() {
        let (sftp, _session) = server.connect().await;
        // Cancelled in the middle.
        let meter = Meter::default();
        let mut stalling = Stalling(b"half");
        let write = sftp.write("/d/original", &mut stalling, Publish::Replace, &meter);
        let (result, ()) = tokio::join!(write, async {
            settle().await;
            assert_eq!(server.data("/d/original").unwrap(), b"original");
            meter.cancel();
        });
        assert_eq!(result, Err(FileFailure::Cancelled));
        // Dropped in the middle.
        let meter = Meter::default();
        let mut stalling = Stalling(b"half");
        let write = sftp.write("/d/original", &mut stalling, Publish::Replace, &meter);
        let limit = Duration::from_secs(1);
        assert!(tokio::time::timeout(limit, write).await.is_err());
        // The browser goes away.
        let mut breaking = Breaking::default();
        let meter = Meter::default();
        let write = sftp.write("/d/original", &mut breaking, Publish::Replace, &meter);
        let error = write.await.unwrap_err().to_string();
        assert!(error.contains("could not be read"), "{error}");
        settle().await;
        assert_eq!(server.count(IN_PLACE), 0);
        assert_eq!(server.data("/d/original").unwrap(), b"original");
        assert_eq!((server.partials(), server.open_handles()), (0, 0));
        // And a complete one arrives.
        let data = bytes((3 << 20) + 5);
        let mode = server.mode("/d/original");
        put(&sftp, "/d/original", &data, Publish::Replace)
            .await
            .unwrap();
        assert!(server.data("/d/original").unwrap() == data);
        assert_eq!(server.mode("/d/original"), mode);
        assert_eq!((server.partials(), server.open_handles()), (0, 0));
    }
}
/// Only `PermissionDenied` lets the data go straight into the original. After
/// any other refusal the disk may be full, and emptying the original would lose
/// it. This also holds where the server cannot rename over a file.
#[tokio::test(start_paused = true)]
async fn another_refusal_of_the_temporary_file_spares_the_original() {
    for (code, expected) in [
        (4, FileFailure::TemporaryFailed),
        (14, FileFailure::DiskFull),
        (
            8,
            FileFailure::Unsupported("The server does not support this operation."),
        ),
    ] {
        for posix_rename in [true, false] {
            let server = Server::new();
            server.file("/d/original", b"original");
            server.special(vec![("open part 42", Answer::Status(code))]);
            if !posix_rename {
                server.with(|w| w.extensions.clear());
            }
            let (sftp, _session) = server.connect().await;
            let result = put(&sftp, "/d/original", b"new", Publish::Replace).await;
            assert_eq!(result, Err(expected.clone()), "{code} {posix_rename}");
            assert_eq!(server.data("/d/original").unwrap(), b"original");
            assert_eq!(server.count(IN_PLACE), 0);
        }
    }
}
#[tokio::test(start_paused = true)]
async fn a_refused_original_costs_no_upload() {
    let owner = ("setstat 2", Answer::Status(3));
    let probe = (PROBE, Answer::Status(3));
    let (result, log, server, meter) = upload(true, vec![owner, probe]).await;
    assert_eq!(result, Err(FileFailure::PermissionDenied));
    assert!(!log.iter().any(|entry| entry == "write"), "{log:?}");
    assert_eq!(server.data("/d/original").unwrap(), b"original");
    assert_eq!((server.partials(), meter.leftover()), (0, None));
}
#[tokio::test(start_paused = true)]
async fn a_refused_rename_copies_the_data_over_the_original() {
    for (step, code) in [("posix-rename", 4), ("posix-rename", 3), ("setstat 4", 3)] {
        let server = Server::new();
        server.file("/d/original", b"original");
        server.special(vec![(step, Answer::Status(code))]);
        let (sftp, _session) = server.connect().await;
        // More than fits into one window: the source is read only once.
        let data = bytes((3 << 20) + 5);
        put(&sftp, "/d/original", &data, Publish::Replace)
            .await
            .unwrap();
        assert!(server.data("/d/original").unwrap() == data);
        assert_eq!((server.partials(), server.open_handles()), (0, 0));
        let log = server.log();
        let at = |entry| log.iter().position(|e| e == entry).unwrap();
        assert!(at("open part 1") < at(IN_PLACE) && at(IN_PLACE) < at("remove part"));
        assert_eq!(log[at(IN_PLACE) - 1], "lstat");
    }
}
#[tokio::test(start_paused = true)]
async fn a_copy_over_the_original_is_finished_once_begun() {
    for cancel in [true, false] {
        let server = Server::new();
        server.file("/d/original", b"original");
        server.special(vec![("posix-rename", Answer::Status(4))]);
        server.with(|w| w.delay = Duration::from_millis(1));
        let (sftp, session) = server.connect().await;
        let data = bytes(5 << 20);
        let meter = Meter::default();
        let mut source = &data[..];
        let write = sftp.write("/d/original", &mut source, Publish::Replace, &meter);
        let begun = async {
            while server.count(IN_PLACE) == 0 {
                tokio::time::sleep(Duration::from_millis(1)).await;
            }
            if cancel {
                meter.cancel();
                std::future::pending::<()>().await;
            }
        };
        tokio::select! {
            result = write => assert_eq!(result, Ok(())),
            () = begun => assert!(server.data("/d/original").unwrap() != data),
        }
        drop(sftp);
        session.finished().await;
        assert!(server.data("/d/original").unwrap() == data);
        assert_eq!((server.partials(), server.open_handles()), (0, 0));
    }
}
#[tokio::test(start_paused = true)]
async fn a_failed_copy_over_the_original_says_so() {
    let refused = ("posix-rename", Answer::Status(4));
    // Refused before the original was touched.
    let (result, _, server, _) = upload(true, vec![refused, (IN_PLACE, Answer::Status(3))]).await;
    assert_eq!(result, Err(FileFailure::PermissionDenied));
    assert_eq!(server.data("/d/original").unwrap(), b"original");
    assert_eq!(server.partials(), 0);
    // No answer: it may be truncated.
    for (answer, reason) in [
        (Answer::Late, Some(SshError::Timeout)),
        (Answer::WrongId, None),
    ] {
        let (result, _, _, meter) = upload(true, vec![refused, (IN_PLACE, answer)]).await;
        assert_eq!(result, Err(FileFailure::Unfinished(reason)));
        assert!(meter.leftover().unwrap().complete);
    }
    // The disk fills up. The complete copy is kept, and named.
    let server = Server::new();
    server.file("/d/original", b"original");
    server.special(vec![refused]);
    server.with(|w| w.room = Some(5));
    let (sftp, _session) = server.connect().await;
    let meter = Meter::default();
    let mut source = &b"new"[..];
    let write = sftp.write("/d/original", &mut source, Publish::Replace, &meter);
    assert_eq!(write.await, Err(FileFailure::Unfinished(None)));
    settle().await;
    let left = meter.leftover().unwrap();
    assert!(left.complete && !left.refused);
    assert_eq!(server.data(&left.path).unwrap(), b"new");
    assert_eq!(server.open_handles(), 0);
    // The user can still have it removed.
    sftp.remove_partial(&left.path).await.unwrap();
    assert_eq!(server.partials(), 0);
}
#[tokio::test(start_paused = true)]
async fn an_unfinished_change_in_place_says_so() {
    // The only case left: no temporary file may be created.
    let server = Server::new();
    server.special(vec![("open part 42", Answer::Status(3))]);
    server.file("/d/original", b"original");
    let (sftp, _session) = server.connect().await;
    let meter = Meter::default();
    let mut stalling = Stalling(b"data");
    let write = sftp.write("/d/original", &mut stalling, Publish::Replace, &meter);
    let (result, ()) = tokio::join!(write, async {
        settle().await;
        meter.cancel();
    });
    assert_eq!(result, Err(FileFailure::Unfinished(None)));
    // Read-only: refused without a change.
    server.special(vec![]);
    server.file("/d/fixed", b"fixed");
    server.with(|w| w.items.get_mut(&b"/d/fixed"[..]).unwrap().mode = 0o100444);
    let result = put(&sftp, "/d/fixed", b"new", Publish::Replace).await;
    assert_eq!(result, Err(FileFailure::PermissionDenied));
    assert_eq!(server.data("/d/fixed").unwrap(), b"fixed");
    assert_eq!(server.partials(), 0);
    let missing = put(&sftp, "/d/none", b"new", Publish::Replace).await;
    assert_eq!(missing, Err(FileFailure::NotFound));
}
#[tokio::test(start_paused = true)]
async fn unexplained_refusal_of_the_temporary_file_says_so() {
    let (result, log, ..) = upload(true, vec![("open part 42", Answer::Status(4))]).await;
    assert_eq!(result, Err(FileFailure::TemporaryFailed));
    assert_eq!(log.last().unwrap(), "open part 42");
}
#[tokio::test(start_paused = true)]
async fn failure_to_store_data_removes_the_partial_file() {
    for (step, code) in [("write", 4), ("fsync", 4), ("close", 4), ("setstat 4", 15)] {
        let (result, log, server, meter) = upload(true, vec![(step, Answer::Status(code))]).await;
        assert!(result.unwrap_err().to_string().contains("disk"), "{step}");
        assert_eq!(log[log.len() - 2..], ["close", "remove part"], "{step}");
        assert!(!log.iter().any(|entry| entry == IN_PLACE), "{log:?}");
        assert_eq!(server.data("/d/original").unwrap(), b"original");
        assert_eq!((server.partials(), meter.leftover()), (0, None));
    }
}
#[tokio::test(start_paused = true)]
async fn failed_new_upload_is_removed_only_while_in_step() {
    for step in ["write", "close", "rename"] {
        let (result, log, server, _) = upload(false, vec![(step, Answer::Status(4))]).await;
        assert!(result.is_err());
        assert_eq!(log.last().unwrap(), "remove part");
        assert_eq!(log.iter().filter(|entry| *entry == "close").count(), 1);
        assert_eq!((server.data("/d/original"), server.partials()), (None, 0));
        let (result, log, ..) = upload(false, vec![(step, Answer::Late)]).await;
        assert_eq!(result, Err(FileFailure::Timeout));
        assert_eq!(log.last().unwrap(), step);
    }
    // A server that keeps no permissions still takes the file.
    let (result, ..) = upload(false, vec![("setstat 4", Answer::Status(8))]).await;
    assert_eq!(result, Ok(()));
}
#[tokio::test(start_paused = true)]
async fn a_write_refused_in_the_middle_of_the_window_ends_the_file() {
    for replace in [true, false] {
        let server = Server::new();
        if replace {
            server.file("/d/file", b"original");
        }
        server.with(|w| {
            w.room = Some(100 * BLOCK);
            w.delay = Duration::from_millis(1);
        });
        let (sftp, _session) = server.connect().await;
        let meter = Meter::default();
        let data = bytes(500 * BLOCK);
        let how = if replace { Publish::Replace } else { NEW };
        let result = sftp.write("/d/file", &mut &data[..], how, &meter).await;
        assert_eq!(result, Err(FileFailure::WriteFailed));
        assert_eq!(meter.bytes(), 100 * BLOCK as u64);
        assert!(server.count("write") <= 100 + WINDOW);
        let kept = replace.then(|| b"original".to_vec());
        assert_eq!((server.data("/d/file"), server.partials()), (kept, 0));
        // The session is still in step.
        assert_eq!(sftp.home().await.unwrap(), "/d");
    }
}
#[tokio::test(start_paused = true)]
async fn a_cancelled_or_dropped_write_cleans_up() {
    for replace in [true, false] {
        for cancel in [true, false] {
            let server = Server::new();
            if replace {
                server.file("/d/file", b"original");
            }
            let how = if replace { Publish::Replace } else { NEW };
            let (sftp, session) = server.connect().await;
            let meter = Meter::default();
            let data = bytes(100_000);
            let mut stalling = Stalling(&data);
            {
                let write = sftp.write("/d/file", &mut stalling, how, &meter);
                let stop = async {
                    settle().await;
                    if cancel {
                        meter.cancel();
                        std::future::pending::<()>().await;
                    }
                };
                tokio::select! {
                    result = write => assert_eq!(result, Err(FileFailure::Cancelled)),
                    () = stop => {}
                }
            }
            assert_eq!(meter.leftover().is_some(), !cancel);
            // The cleanup keeps the session until it is done.
            drop(sftp);
            session.finished().await;
            assert_eq!(meter.leftover(), None);
            let kept = replace.then(|| b"original".to_vec());
            assert_eq!((server.data("/d/file"), server.partials()), (kept, 0));
            assert_eq!(server.open_handles(), 0);
        }
    }
}
#[tokio::test(start_paused = true)]
async fn a_connection_lost_while_writing_names_the_leftover() {
    let server = Server::new();
    server.file("/d/file", b"original");
    let (sftp, session) = server.connect().await;
    let meter = Meter::default();
    let mut stalling = Stalling(b"data");
    let write = sftp.write("/d/file", &mut stalling, Publish::Replace, &meter);
    let cut = async {
        settle().await;
        // Nothing is outstanding, and yet it is noticed at the next request.
        session.cut(Some(SshError::Closed));
        settle().await;
        meter.cancel();
    };
    let (result, ()) = tokio::join!(write, cut);
    assert_eq!(result, Err(FileFailure::Cancelled));
    let left = meter.leftover().unwrap();
    assert!(!left.refused && server.partials() == 1);
    assert_eq!(server.data("/d/file").unwrap(), b"original");
    let (again, _session): (Sftp, Session) = server.connect().await;
    again.remove_partial(&left.path).await.unwrap();
    assert_eq!(server.partials(), 0);
}
#[tokio::test]
async fn an_unreadable_source_removes_the_partial_file() {
    struct Broken;
    impl AsyncRead for Broken {
        fn poll_read(
            self: Pin<&mut Self>,
            _: &mut Context<'_>,
            _: &mut tokio::io::ReadBuf<'_>,
        ) -> Poll<std::io::Result<()>> {
            Poll::Ready(Err(std::io::Error::other("password=hunter2")))
        }
    }
    let server = Server::new();
    let (sftp, _session) = server.connect().await;
    let meter = Meter::default();
    let result = sftp.write("/d/file", &mut Broken, NEW, &meter).await;
    let error = result.unwrap_err().to_string();
    assert!(error.contains("could not be read") && !error.contains("hunter2"));
    assert_eq!((server.data("/d/file"), server.partials()), (None, 0));
}
#[test]
fn operations_can_run_in_tasks() {
    fn sendable<T: Send>(_: &T) {}
    fn check(sftp: &Sftp, meter: &Meter) {
        let mut data = vec![];
        sendable(&sftp.read("/", &mut data, meter));
        sendable(&sftp.write("/", &mut &b""[..], NEW, meter));
        sendable(&sftp.list("/", &mut |_| Ok(())));
        sendable(&sftp.rename("/", "/", true));
    }
    let _ = check;
}

/// Against the real server of OpenSSH, over the pipes of its process, wherever it
/// is installed. With `RS_TERMIX_SFTP_SERVER` set to its path it has to be there.
#[cfg(unix)]
mod real {
    use super::*;
    use std::os::unix::{
        ffi::OsStrExt,
        fs::{FileTypeExt, MetadataExt, PermissionsExt, symlink},
    };
    use tokio::process::{Child, Command};

    struct Lab {
        root: tempfile::TempDir,
        _child: Child,
        _closed: watch::Sender<Option<SshError>>,
    }
    impl Lab {
        async fn start() -> Option<(Self, Sftp)> {
            Self::start_as(None).await
        }
        /// None: there is no server to test with.
        async fn start_as(user: Option<u32>) -> Option<(Self, Sftp)> {
            const USUAL: [&str; 3] = [
                "/usr/lib/openssh/sftp-server",
                "/usr/libexec/openssh/sftp-server",
                "/usr/lib/ssh/sftp-server",
            ];
            let usual = || {
                USUAL
                    .iter()
                    .find(|path| std::path::Path::new(path).is_file())
            };
            let named = std::env::var_os("RS_TERMIX_SFTP_SERVER");
            let Some(binary) = named.or_else(|| usual().map(Into::into)) else {
                eprintln!("skipped: no sftp-server is installed");
                return None;
            };
            let root = tempfile::tempdir().unwrap();
            let mut command = Command::new(binary);
            if let Some(user) = user {
                command.uid(user).gid(user);
            }
            let mut child = command
                .env_clear()
                .current_dir(root.path())
                .stdin(std::process::Stdio::piped())
                .stdout(std::process::Stdio::piped())
                .stderr(std::process::Stdio::null())
                .kill_on_drop(true)
                .spawn()
                .unwrap();
            let (input, output) = (child.stdin.take().unwrap(), child.stdout.take().unwrap());
            let (closed, receiver) = watch::channel(None);
            let sftp = Sftp::open_session(input, output, receiver).await.unwrap();
            let lab = Self {
                root,
                _child: child,
                _closed: closed,
            };
            Some((lab, sftp))
        }
        fn path(&self, name: &str) -> String {
            self.root.path().join(name).to_str().unwrap().into()
        }
        fn names(&self) -> usize {
            std::fs::read_dir(self.root.path()).unwrap().count()
        }
    }

    #[tokio::test]
    async fn bytes_survive_in_both_directions() {
        let Some((lab, sftp)) = Lab::start().await else {
            return;
        };
        for size in [0, 1, 32_767, 32_768, 32_769, 9 << 20] {
            let data = bytes(size);
            let path = lab.path(&format!("new {size}"));
            put(&sftp, &path, &data, NEW).await.unwrap();
            assert!(std::fs::read(&path).unwrap() == data, "{size}");
            let mode = std::fs::metadata(&path).unwrap().permissions().mode();
            assert_eq!(mode & 0o7777, 0o640);
            assert!(get(&sftp, &path).await.unwrap() == data, "{size}");
            std::fs::write(&path, b"old").unwrap();
            put(&sftp, &path, &data, Publish::Replace).await.unwrap();
            assert!(std::fs::read(&path).unwrap() == data, "{size}");
        }
        assert_eq!(lab.names(), 6);
        let taken = put(&sftp, &lab.path("new 1"), b"x", NEW).await;
        assert_eq!(taken, Err(FileFailure::Exists));
        // No size, and still content.
        let version = get(&sftp, "/proc/version").await.unwrap();
        assert_eq!(version, std::fs::read("/proc/version").unwrap());
    }
    #[tokio::test]
    async fn replacing_keeps_the_mode_and_makes_a_new_file() {
        let Some((lab, sftp)) = Lab::start().await else {
            return;
        };
        let path = lab.path("notes");
        std::fs::write(&path, b"original").unwrap();
        // A second name keeps the old content only if the file was not rewritten.
        std::fs::hard_link(&path, lab.path("before")).unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o751)).unwrap();
        put(&sftp, &path, b"new", Publish::Replace).await.unwrap();
        assert_eq!(std::fs::read(&path).unwrap(), b"new");
        assert_eq!(std::fs::read(lab.path("before")).unwrap(), b"original");
        let mode = std::fs::metadata(&path).unwrap().permissions().mode();
        assert_eq!(mode & 0o7777, 0o751);
        // A read-only original is written in place, if at all.
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o440)).unwrap();
        let inode = std::fs::metadata(&path).unwrap().ino();
        match put(&sftp, &path, b"other", Publish::Replace).await {
            Ok(()) => assert_eq!(std::fs::read(&path).unwrap(), b"other"),
            Err(error) => assert_eq!(error, FileFailure::PermissionDenied),
        }
        assert_eq!(std::fs::metadata(&path).unwrap().ino(), inode);
        assert_eq!(lab.names(), 2);
    }
    /// Two real users, so this needs root. The server runs as the other one, who
    /// may write the file and the folder, but not give files away.
    #[tokio::test]
    async fn a_file_of_another_user_is_kept_until_the_upload_is_complete() {
        const OTHER: u32 = 65_534;
        let own = tempfile::tempdir().unwrap();
        if std::fs::metadata(own.path()).unwrap().uid() != 0 {
            eprintln!("skipped: not root");
            return;
        }
        let Some((lab, sftp)) = Lab::start_as(Some(OTHER)).await else {
            return;
        };
        let mode = std::fs::Permissions::from_mode;
        std::fs::set_permissions(lab.root.path(), mode(0o777)).unwrap();
        let path = lab.path("shared");
        std::fs::write(&path, b"original").unwrap();
        std::os::unix::fs::chown(&path, Some(0), Some(OTHER)).unwrap();
        std::fs::set_permissions(&path, mode(0o664)).unwrap();
        let before = std::fs::metadata(&path).unwrap();

        let meter = Meter::default();
        let mut stalling = Stalling(b"half");
        let write = sftp.write(&path, &mut stalling, Publish::Replace, &meter);
        let (result, ()) = tokio::join!(write, async {
            while meter.bytes() == 0 && lab.names() < 2 {
                tokio::time::sleep(Duration::from_millis(1)).await;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
            meter.cancel();
        });
        assert_eq!(result, Err(FileFailure::Cancelled));
        assert_eq!(std::fs::read(&path).unwrap(), b"original");
        assert_eq!(lab.names(), 1);

        let data = bytes(3 << 20);
        put(&sftp, &path, &data, Publish::Replace).await.unwrap();
        assert!(std::fs::read(&path).unwrap() == data);
        let after = std::fs::metadata(&path).unwrap();
        assert_eq!(after.ino(), before.ino());
        assert_eq!((after.uid(), after.mode()), (0, before.mode()));
        assert_eq!(lab.names(), 1);

        // Without the right to write it, that is said before the upload.
        std::fs::set_permissions(&path, mode(0o644)).unwrap();
        let meter = Meter::default();
        let mut stalling = Stalling(b"half");
        let write = sftp.write(&path, &mut stalling, Publish::Replace, &meter);
        let limit = Duration::from_secs(10);
        let result = tokio::time::timeout(limit, write).await.unwrap();
        assert_eq!(result, Err(FileFailure::PermissionDenied));
        assert!(std::fs::read(&path).unwrap() == data);
        assert_eq!(lab.names(), 1);
    }
    #[tokio::test]
    async fn odd_names_and_many_of_them() {
        let Some((lab, sftp)) = Lab::start().await else {
            return;
        };
        let odd = [
            "雪 space",
            "quote'\"",
            "-rf",
            "*?[a]",
            "back\\slash",
            "tail ",
        ];
        for name in odd {
            let path = lab.path(name);
            put(&sftp, &path, name.as_bytes(), NEW).await.unwrap();
            assert_eq!(get(&sftp, &path).await.unwrap(), name.as_bytes());
        }
        for raw in [&b"latin \xe9"[..], b"line\nbreak"] {
            std::fs::write(lab.root.path().join(std::ffi::OsStr::from_bytes(raw)), b"").unwrap();
        }
        for n in 0..5000 {
            std::fs::write(lab.path(&format!("n{n}")), b"").unwrap();
        }
        std::fs::create_dir(lab.path("folder")).unwrap();
        symlink("folder", lab.path("to folder")).unwrap();
        symlink("missing", lab.path("to nothing")).unwrap();
        let mut batches = rows(&sftp, &lab.path("")).await;
        let folders = batches.pop().unwrap();
        assert_eq!(folders.len(), 1);
        assert!(folders[0].name == "to folder" && folders[0].link_folder);
        let all = batches.concat();
        assert_eq!(all.len(), 5000 + 6 + 2 + 3);
        assert_eq!(all.iter().filter(|row| !row.usable).count(), 2);
        for name in odd {
            assert!(all.iter().any(|row| row.name == name && row.usable));
        }
        assert_eq!(
            sftp.readlink(&lab.path("to folder")).await.unwrap(),
            "folder"
        );
        let home = lab.root.path().canonicalize().unwrap();
        assert_eq!(sftp.home().await.unwrap(), home.to_str().unwrap());
        let folder = sftp.resolve(&lab.path("to folder")).await.unwrap();
        assert_eq!(folder, home.join("folder").to_str().unwrap());
        assert!(sftp.space(&folder).await.unwrap().is_some());
    }
    #[tokio::test]
    async fn renames_folders_and_permissions() {
        let Some((lab, sftp)) = Lab::start().await else {
            return;
        };
        let (a, b) = (lab.path("a"), lab.path("b"));
        std::fs::write(&a, b"a").unwrap();
        std::fs::write(&b, b"b").unwrap();
        assert_eq!(sftp.rename(&a, &b, false).await, Err(FileFailure::Exists));
        // The server itself refuses as well.
        let raw = sftp.rename_new(&a, &b).await;
        assert!(matches!(raw, Err(Fault::Answered(_))), "{raw:?}");
        assert_eq!(std::fs::read(&b).unwrap(), b"b");
        sftp.rename(&a, &b, true).await.unwrap();
        assert_eq!(std::fs::read(&b).unwrap(), b"a");
        assert_eq!(lab.names(), 1);

        let folder = lab.path("folder");
        sftp.mkdir(&folder).await.unwrap();
        assert_eq!(sftp.mkdir(&folder).await, Err(FileFailure::Exists));
        std::fs::write(lab.path("folder/file"), b"").unwrap();
        std::fs::set_permissions(&folder, std::fs::Permissions::from_mode(0o755)).unwrap();
        let full = sftp.remove_folder(&folder).await;
        assert_eq!(full, Err(FileFailure::NotEmpty));
        symlink("b", lab.path("link")).unwrap();
        assert!(sftp.chmod(&lab.path("link"), 0o777).await.is_err());
        // The server follows this one.
        symlink("folder", lab.path("to folder")).unwrap();
        let before = std::fs::metadata(&folder).unwrap().permissions().mode();
        for path in ["to folder", "to folder/"] {
            assert!(sftp.chmod(&lab.path(path), 0o700).await.is_err());
            let mode = std::fs::metadata(&folder).unwrap().permissions().mode();
            assert_eq!(mode, before, "{path}");
        }
        sftp.remove_file(&lab.path("to folder/")).await.unwrap();
        sftp.chmod(&b, 0o604).await.unwrap();
        let mode = std::fs::metadata(&b).unwrap().permissions().mode();
        assert_eq!(mode & 0o7777, 0o604);
        sftp.remove_file(&lab.path("link")).await.unwrap();
        assert!(std::fs::exists(&b).unwrap());
        sftp.remove_file(&lab.path("folder/file")).await.unwrap();
        sftp.remove_folder(&folder).await.unwrap();
        assert_eq!(
            get(&sftp, &lab.path("none")).await,
            Err(FileFailure::NotFound)
        );
        assert_eq!(sftp.stat(&lab.path("none"), false).await, Ok(None));
    }
    #[tokio::test]
    async fn a_fifo_does_not_block_the_session() {
        let Some((lab, sftp)) = Lab::start().await else {
            return;
        };
        let path = lab.path("fifo");
        let made = Command::new("mkfifo").arg(&path).status().await.unwrap();
        assert!(made.success());
        assert!(std::fs::metadata(&path).unwrap().file_type().is_fifo());
        let limit = Duration::from_secs(5);
        let work = async {
            assert_eq!(get(&sftp, &path).await, Err(NOT_REGULAR));
            let replaced = put(&sftp, &path, b"x", Publish::Replace).await;
            assert_eq!(replaced, Err(NOT_REGULAR));
            sftp.home().await.unwrap();
        };
        tokio::time::timeout(limit, work).await.unwrap();
    }
    #[tokio::test]
    async fn cancelling_leaves_nothing() {
        let Some((lab, sftp)) = Lab::start().await else {
            return;
        };
        let meter = Meter::default();
        let data = bytes(1 << 20);
        let mut stalling = Stalling(&data);
        let path = lab.path("new");
        let stop = async {
            while meter.bytes() < 900_000 {
                tokio::time::sleep(Duration::from_millis(1)).await;
            }
            assert_eq!(lab.names(), 1);
            meter.cancel();
        };
        let (result, ()) = tokio::join!(sftp.write(&path, &mut stalling, NEW, &meter), stop);
        assert_eq!(result, Err(FileFailure::Cancelled));
        assert_eq!((lab.names(), meter.leftover()), (0, None));
    }
}
