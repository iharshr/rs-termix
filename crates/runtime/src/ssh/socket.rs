//! The socket below russh, which keeps a connection reading while it writes.
//!
//! russh has one task for each connection. It writes everything it has prepared
//! before it reads again. When both peers work like that and data flows both
//! ways, each can wait for the other to read: the socket buffers of both
//! directions are full, and nobody empties them. No buffer size rules that out.
//!
//! So a write never waits here. What the network does not take is kept and sent
//! while the task waits for input, which it always does next. Memory stays
//! bounded because every channel waits at the [`Gate`] before it hands russh
//! more data.
use axum::body::Bytes;
use std::{
    collections::VecDeque,
    io,
    pin::Pin,
    sync::{
        Arc, Mutex,
        atomic::{AtomicUsize, Ordering},
    },
    task::{Context, Poll, ready},
    time::Duration,
};
use tokio::{
    io::{AsyncRead, AsyncWrite, ReadBuf},
    sync::{Notify, OwnedSemaphorePermit, oneshot},
    time::Sleep,
};

use super::connect::lock;

/// Channels wait while this much is kept.
const ROOM: usize = 256 * 1024;
/// Channels alone never get here. A peer that asks for answers and does not read
/// them would: it is not read either until it does.
const PAUSE: usize = 64 * 1024 * 1024;
/// How long a finished connection may still send what is kept.
const GOODBYE: Duration = Duration::from_secs(1);

/// What a connection still has to send, seen from its channels.
#[derive(Default)]
pub(super) struct Gate {
    kept: AtomicUsize,
    room: Notify,
    /// Of data that russh has encrypted but not yet written.
    encrypted: Mutex<Vec<OwnedSemaphorePermit>>,
}
impl Gate {
    pub(super) async fn room(&self) {
        loop {
            // Before the check, so that no change is missed.
            let mut changed = std::pin::pin!(self.room.notified());
            changed.as_mut().enable();
            if self.kept.load(Ordering::Acquire) < ROOM {
                return;
            }
            changed.await;
        }
    }
    /// russh has written everything it had encrypted.
    fn written(&self, kept: usize) {
        drop(std::mem::take(&mut *lock(&self.encrypted)));
        if self.kept.swap(kept, Ordering::AcqRel) >= ROOM && kept < ROOM {
            self.room.notify_waiters();
        }
    }
}

/// Channel data on its way through russh. Its channel gets the permit back once
/// the data has left russh, not already when it is encrypted.
struct Chunk {
    data: Vec<u8>,
    permit: Option<OwnedSemaphorePermit>,
    gate: Arc<Gate>,
}
impl AsRef<[u8]> for Chunk {
    fn as_ref(&self) -> &[u8] {
        &self.data
    }
}
impl Drop for Chunk {
    fn drop(&mut self) {
        lock(&self.gate.encrypted).extend(self.permit.take());
    }
}
pub(super) fn chunk(data: Vec<u8>, permit: OwnedSemaphorePermit, gate: Arc<Gate>) -> Bytes {
    Bytes::from_owner(Chunk {
        data,
        permit: Some(permit),
        gate,
    })
}

/// It also ends what russh would wait for without end: during a key exchange
/// the session task does not notice that its handle is gone.
pub(super) struct Socket<S> {
    inner: S,
    kept: VecDeque<u8>,
    gate: Arc<Gate>,
    kill: oneshot::Receiver<()>,
    killed: bool,
    /// For the network to take anything at all.
    limit: Duration,
    stalled: Option<Pin<Box<Sleep>>>,
    goodbye: Option<Pin<Box<Sleep>>>,
}
impl<S: AsyncRead + AsyncWrite + Unpin> Socket<S> {
    /// Dropping the sender of `kill` closes the socket.
    pub(super) fn new(
        inner: S,
        gate: Arc<Gate>,
        kill: oneshot::Receiver<()>,
        limit: Duration,
    ) -> Self {
        Self {
            inner,
            kept: VecDeque::new(),
            gate,
            kill,
            killed: false,
            limit,
            stalled: None,
            goodbye: None,
        }
    }
    fn check(&mut self, cx: &mut Context<'_>) -> io::Result<()> {
        // A finished receiver must not be polled again.
        self.killed = self.killed || Pin::new(&mut self.kill).poll(cx).is_ready();
        match self.killed {
            true => Err(io::ErrorKind::ConnectionAborted.into()),
            false => Ok(()),
        }
    }
    fn write(&mut self, cx: &mut Context<'_>, data: &[u8]) -> Poll<io::Result<usize>> {
        match ready!(Pin::new(&mut self.inner).poll_write(cx, data))? {
            0 => Poll::Ready(Err(io::ErrorKind::WriteZero.into())),
            n => {
                self.stalled = None;
                Poll::Ready(Ok(n))
            }
        }
    }
    /// Ready once nothing is kept.
    fn send(&mut self, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        while !self.kept.is_empty() {
            let mut kept = std::mem::take(&mut self.kept);
            let written = self.write(cx, kept.as_slices().0);
            if let Poll::Ready(Ok(n)) = written {
                kept.drain(..n);
            }
            self.kept = kept;
            match written {
                Poll::Ready(result) => result?,
                Poll::Pending => {
                    let limit = self.limit;
                    let stalled = self
                        .stalled
                        .get_or_insert_with(|| Box::pin(tokio::time::sleep(limit)));
                    ready!(stalled.as_mut().poll(cx));
                    return Poll::Ready(Err(io::ErrorKind::TimedOut.into()));
                }
            };
        }
        // Do not hold on to the memory of one busy moment.
        if self.kept.capacity() > 2 * ROOM {
            self.kept = VecDeque::new();
        }
        Poll::Ready(Ok(()))
    }
}
impl<S: AsyncRead + AsyncWrite + Unpin> AsyncRead for Socket<S> {
    fn poll_read(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        self.check(cx)?;
        if let Poll::Ready(sent) = self.send(cx) {
            sent?;
        }
        self.gate.written(self.kept.len());
        if self.kept.len() > PAUSE {
            return Poll::Pending;
        }
        Pin::new(&mut self.inner).poll_read(cx, buf)
    }
}
impl<S: AsyncRead + AsyncWrite + Unpin> AsyncWrite for Socket<S> {
    /// Takes everything at once.
    fn poll_write(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &[u8],
    ) -> Poll<io::Result<usize>> {
        self.check(cx)?;
        let mut rest = buf;
        while self.kept.is_empty() && !rest.is_empty() {
            let Poll::Ready(written) = self.write(cx, rest) else {
                break;
            };
            rest = &rest[written?..];
        }
        self.kept.extend(rest);
        // Also asks to be woken when the network takes more.
        if let Poll::Ready(sent) = self.send(cx) {
            sent?;
        }
        self.gate.written(self.kept.len());
        Poll::Ready(Ok(buf.len()))
    }
    /// Waiting here would be the deadlock again. Reading sends the rest.
    fn poll_flush(self: Pin<&mut Self>, _: &mut Context<'_>) -> Poll<io::Result<()>> {
        Poll::Ready(Ok(()))
    }
    fn poll_shutdown(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        self.check(cx)?;
        if !self.kept.is_empty() {
            let goodbye = self
                .goodbye
                .get_or_insert_with(|| Box::pin(tokio::time::sleep(GOODBYE)));
            if goodbye.as_mut().poll(cx).is_ready() {
                return Poll::Ready(Err(io::ErrorKind::TimedOut.into()));
            }
            ready!(self.send(cx))?;
        }
        Pin::new(&mut self.inner).poll_shutdown(cx)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::{
        io::{AsyncReadExt, AsyncWriteExt},
        net::{TcpListener, TcpStream},
        time::timeout,
    };

    const SOON: Duration = Duration::from_millis(100);
    const LIMIT: Duration = Duration::from_secs(20);

    struct End {
        socket: Socket<TcpStream>,
        gate: Arc<Gate>,
        kill: oneshot::Sender<()>,
    }
    fn end(stream: TcpStream, limit: Duration) -> End {
        let (kill, killed) = oneshot::channel();
        let gate = Arc::<Gate>::default();
        End {
            socket: Socket::new(stream, gate.clone(), killed, limit),
            gate,
            kill,
        }
    }
    async fn pair() -> (TcpStream, TcpStream) {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let (client, server) = tokio::join!(TcpStream::connect(address), listener.accept());
        (client.unwrap(), server.unwrap().0)
    }

    /// Two russh peers at their worst: more than all socket buffers in both
    /// directions, and neither reads before its write has ended.
    #[tokio::test]
    async fn both_ends_can_write_before_they_read() {
        const SIZE: usize = 24 << 20;
        let (a, b) = pair().await;
        let work = [a, b].map(|stream| {
            tokio::spawn(async move {
                let mut end = end(stream, LIMIT);
                end.socket.write_all(&vec![7; SIZE]).await.unwrap();
                end.socket.flush().await.unwrap();
                // Channels wait meanwhile, and go on once the peer has read.
                assert!(timeout(SOON, end.gate.room()).await.is_err());
                let gate = end.gate.clone();
                let room = tokio::spawn(async move { gate.room().await });
                let mut data = vec![0; SIZE];
                end.socket.read_exact(&mut data).await.unwrap();
                assert!(data.iter().all(|b| *b == 7));
                // Its last bytes leave while it waits for more input.
                let more = timeout(SOON, end.socket.read_u8());
                assert!(more.await.is_err());
                room.await.unwrap();
                assert!(end.socket.kept.is_empty() && end.socket.kept.capacity() <= 2 * ROOM);
                end
            })
        });
        for end in timeout(LIMIT, futures_util::future::join_all(work))
            .await
            .expect("both ends wait for each other")
        {
            end.unwrap();
        }
    }

    #[tokio::test]
    async fn a_peer_that_reads_nothing_is_given_up_and_not_read() {
        let (client, mut server) = pair().await;
        let mut end = end(client, Duration::from_millis(300));
        server.write_all(b"more").await.unwrap();
        end.socket
            .write_all(&vec![0; PAUSE + (32 << 20)])
            .await
            .unwrap();
        // The input is there, but nobody gets to ask for even more answers.
        let error = timeout(LIMIT, end.socket.read_u8()).await.unwrap();
        assert_eq!(error.unwrap_err().kind(), io::ErrorKind::TimedOut);
        // Nor does it hold up the end for long.
        let error = timeout(LIMIT, end.socket.shutdown()).await.unwrap();
        assert_eq!(error.unwrap_err().kind(), io::ErrorKind::TimedOut);
    }

    #[tokio::test]
    async fn what_is_kept_is_sent_before_the_end_and_dropped_when_killed() {
        const SIZE: usize = 12 << 20;
        let (client, mut server) = pair().await;
        let mut client = end(client, LIMIT);
        client.socket.write_all(&vec![1; SIZE]).await.unwrap();
        let mut data = vec![];
        let (sent, read) = tokio::join!(client.socket.shutdown(), server.read_to_end(&mut data));
        sent.unwrap();
        read.unwrap();
        assert_eq!(data.len(), SIZE);

        let (client, _server) = pair().await;
        let End {
            mut socket, kill, ..
        } = end(client, LIMIT);
        socket.write_all(&vec![1; SIZE]).await.unwrap();
        let reading = tokio::spawn(async move { socket.read_u8().await });
        tokio::time::sleep(SOON).await;
        drop(kill);
        let error = timeout(LIMIT, reading).await.unwrap().unwrap();
        assert_eq!(error.unwrap_err().kind(), io::ErrorKind::ConnectionAborted);
    }
}
