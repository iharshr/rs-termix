//! Shells, commands, SFTP and forwards on a leased connection. Each channel has
//! one task that reads it, so a remote end is noticed even while a writer waits
//! for the remote window. That task also closes the channel.
use super::{
    Lease, SshError,
    connect::{Connection, Forward, lock},
    pool::SESSIONS,
    socket::{self, Gate},
};
use russh::{
    Channel, ChannelMsg, ChannelOpenFailure, ChannelReadHalf, ChannelWriteHalf, client::Msg,
};
use std::{
    io,
    net::SocketAddr,
    pin::Pin,
    sync::{Arc, atomic::Ordering},
    task::{Context, Poll},
    time::Duration,
};
use tokio::{
    io::{AsyncRead, AsyncWrite, AsyncWriteExt, DuplexStream, ReadBuf},
    sync::{Semaphore, mpsc, oneshot, watch},
    time::timeout,
};

const PIPE: usize = 64 * 1024;
/// Also the largest packet that servers usually take.
const CHUNK: usize = 32 * 1024;
/// Chunks of one channel that have not left russh.
const CHUNKS: usize = 2;
const LISTENER_QUEUE: usize = 64;
type WriteHalf = Arc<ChannelWriteHalf<Msg>>;
type Reader = Box<dyn AsyncRead + Send + Unpin>;
type Writer = Box<dyn AsyncWrite + Send + Unpin>;

/// Data to a channel. All of it goes through here: it waits for the window of
/// the channel, for earlier chunks of the same channel and for the network, and
/// so neither fills the memory nor holds up another channel.
#[derive(Clone)]
struct Input {
    write: WriteHalf,
    gate: Arc<Gate>,
    chunks: Arc<Semaphore>,
}
impl Input {
    fn new(write: &WriteHalf, connection: &Connection) -> Self {
        Self {
            write: write.clone(),
            gate: connection.gate.clone(),
            chunks: Arc::new(Semaphore::new(CHUNKS)),
        }
    }
    /// At most `CHUNK`. Done once russh has it.
    async fn send(self, data: Vec<u8>) -> Result<(), russh::Error> {
        let permit = self.chunks.acquire_owned().await;
        let permit = permit.map_err(|_| russh::Error::SendError)?;
        self.gate.room().await;
        let data = socket::chunk(data, permit, self.gate);
        self.write.data_bytes(data).await
    }
}

/// Dropping a russh channel does not close it. This does, from any thread, and
/// keeps the connection until the message is queued.
struct ChannelGuard {
    write: WriteHalf,
    lease: Lease,
    session: bool,
    /// By the server.
    closed: watch::Receiver<bool>,
}
impl Drop for ChannelGuard {
    fn drop(&mut self) {
        lock(&self.lease.connection.closes).remove(&self.write.id());
        let (write, lease, session) = (self.write.clone(), self.lease.clone(), self.session);
        self.lease.connection.runtime.spawn(async move {
            let _ = timeout(Duration::from_secs(10), write.close()).await;
            if session {
                lease.connection.sessions.fetch_sub(1, Ordering::AcqRel);
            }
        });
    }
}
/// A counted session until a guard takes over.
struct Slot(Option<Arc<Connection>>);
impl Slot {
    fn take(connection: &Arc<Connection>) -> Option<Self> {
        connection
            .sessions
            .try_update(Ordering::AcqRel, Ordering::Acquire, |n| {
                (n < SESSIONS).then_some(n + 1)
            })
            .ok()?;
        Some(Self(Some(connection.clone())))
    }
}
impl Drop for Slot {
    fn drop(&mut self) {
        if let Some(connection) = self.0.take() {
            connection.sessions.fetch_sub(1, Ordering::AcqRel);
        }
    }
}

struct Open {
    read: ChannelReadHalf,
    guard: ChannelGuard,
    /// Data that arrived before the answer to a request.
    early: Vec<ChannelMsg>,
}
impl Open {
    fn new(channel: Channel<Msg>, lease: Lease, session: bool) -> Self {
        // The handler may not have got this far yet.
        let closed = lock(&lease.connection.closes)
            .entry(channel.id())
            .or_default()
            .subscribe();
        let (read, write) = channel.split();
        Self {
            read,
            guard: ChannelGuard {
                write: Arc::new(write),
                lease,
                session,
                closed,
            },
            early: vec![],
        }
    }

    /// Wait for the answer to a request that was just sent.
    async fn confirm(
        &mut self,
        sent: impl Future<Output = Result<(), russh::Error>>,
    ) -> Result<(), SshError> {
        let limit = self.guard.lease.engine.inner.options.limits.channel_open;
        let answer = async {
            sent.await.map_err(|e| SshError::from_russh(&e))?;
            loop {
                match self.read.wait().await {
                    Some(ChannelMsg::Success) => return Ok(()),
                    Some(ChannelMsg::Failure | ChannelMsg::Close) => {
                        return Err(SshError::ChannelRefused);
                    }
                    Some(message) => self.early.push(message),
                    None if self.guard.lease.connection.alive() => {
                        return Err(SshError::ChannelRefused);
                    }
                    None => return Err(SshError::Closed),
                }
            }
        };
        match timeout(limit, answer).await {
            Ok(answer) => answer,
            Err(_) => Err(late(&self.guard.lease.connection)),
        }
    }
}

/// An answer that did not come in time. `Timeout` means that the connection
/// that was asked is still there, so asking it again may not help. If it is
/// gone the error is `Closed`, and a new connection can.
fn late(connection: &Connection) -> SshError {
    match connection.alive() {
        true => SshError::Timeout,
        false => SshError::Closed,
    }
}

enum Kind {
    Session(Slot),
    Tcp {
        host: String,
        port: u16,
        origin: SocketAddr,
    },
}
enum Unopened {
    /// By the server, with its reason.
    Refused(ChannelOpenFailure),
    Failed(SshError),
}
/// Open in a task of its own: a channel that is confirmed after the caller gave
/// up would otherwise stay open on the server.
async fn open(lease: &Lease, kind: Kind) -> Result<Open, Unopened> {
    let (sender, receiver) = oneshot::channel();
    let limit = lease.engine.inner.options.limits.channel_open;
    let connection = lease.connection.clone();
    let lease = lease.clone();
    tokio::spawn(async move {
        let handle = &lease.connection.handle;
        let result = match kind {
            Kind::Session(mut slot) => handle.channel_open_session().await.map(|channel| {
                slot.0 = None;
                Open::new(channel, lease.clone(), true)
            }),
            Kind::Tcp { host, port, origin } => handle
                .channel_open_direct_tcpip(
                    host,
                    port.into(),
                    origin.ip().to_string(),
                    origin.port().into(),
                )
                .await
                .map(|channel| Open::new(channel, lease.clone(), false)),
        };
        let _ = sender.send(result);
    });
    match timeout(limit, receiver).await {
        Err(_) => Err(Unopened::Failed(late(&connection))),
        Ok(Err(_)) => Err(Unopened::Failed(SshError::Closed)),
        Ok(Ok(Ok(open))) => Ok(open),
        Ok(Ok(Err(russh::Error::ChannelOpenFailure(reason)))) => Err(Unopened::Refused(reason)),
        Ok(Ok(Err(error))) => Err(Unopened::Failed(SshError::from_russh(&error))),
    }
}

/// A session channel, on another connection if this one has no room. A passive
/// lease has only its own connection, because another one could mean dialing.
async fn session(lease: &Lease) -> Result<Open, SshError> {
    let mut lease = lease.clone();
    let mut tried = vec![];
    let mut refused_alone = false;
    loop {
        if let Some(slot) = Slot::take(&lease.connection) {
            let alone = lease.connection.sessions.load(Ordering::Acquire) == 1;
            match open(&lease, Kind::Session(slot)).await {
                Ok(open) => return Ok(open),
                Err(Unopened::Refused(_)) => {
                    // Once can be a session that the server is still ending.
                    // Twice means that no connection gets one.
                    if alone && refused_alone {
                        return Err(SshError::ChannelRefused);
                    }
                    refused_alone |= alone;
                }
                Err(Unopened::Failed(error)) => return Err(error),
            }
        }
        if lease.passive {
            return Err(SshError::ChannelRefused);
        }
        tried.push(lease.connection.clone());
        lease = lease.another(&tried).await?;
    }
}

/// Of a channel or its connection: from then on writing is pointless.
#[derive(Clone)]
struct Ended {
    /// The reading task has finished, which also closes the channel.
    done: watch::Receiver<bool>,
    /// The server has closed the channel. Its output may still be unread.
    remote: watch::Receiver<bool>,
    closed: watch::Receiver<Option<SshError>>,
}
impl Ended {
    fn new(guard: &ChannelGuard, done: watch::Receiver<bool>) -> Self {
        Self {
            done,
            remote: guard.closed.clone(),
            closed: guard.lease.closed(),
        }
    }
    async fn wait(mut self) {
        tokio::select! {
            _ = self.done.wait_for(|done| *done) => {}
            _ = self.remote.wait_for(|closed| *closed) => {}
            _ = self.closed.wait_for(Option::is_some) => {}
        }
    }
}

type Sending = Pin<Box<dyn Future<Output = Result<(), russh::Error>> + Send>>;

/// Bytes to the channel. Shutting it down, or dropping it, sends EOF.
struct ChannelWriter {
    input: Input,
    /// The current chunk and its length, or the EOF.
    sending: Option<(Sending, usize)>,
    over: Pin<Box<dyn Future<Output = ()> + Send>>,
    dead: bool,
    finished: bool,
    runtime: tokio::runtime::Handle,
    _alive: Option<mpsc::Sender<()>>,
}
impl ChannelWriter {
    fn check(&mut self, cx: &mut Context<'_>) -> io::Result<()> {
        self.dead = self.dead || self.over.as_mut().poll(cx).is_ready();
        match self.dead {
            true => Err(io::ErrorKind::BrokenPipe.into()),
            false => Ok(()),
        }
    }
    /// Ready with its length once the current chunk is on its way.
    fn sent(&mut self, cx: &mut Context<'_>) -> Poll<io::Result<usize>> {
        let Some((sending, length)) = &mut self.sending else {
            return Poll::Ready(Ok(0));
        };
        let length = *length;
        let result = std::task::ready!(sending.as_mut().poll(cx));
        self.sending = None;
        Poll::Ready(match result {
            Ok(()) => Ok(length),
            Err(_) => Err(io::ErrorKind::BrokenPipe.into()),
        })
    }
}
impl AsyncWrite for ChannelWriter {
    /// Like any other writer that waits, it must be called again with the same
    /// data.
    fn poll_write(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &[u8],
    ) -> Poll<io::Result<usize>> {
        self.check(cx)?;
        if buf.is_empty() {
            return Poll::Ready(Ok(0));
        }
        if self.sending.is_none() {
            let data = buf[..buf.len().min(CHUNK)].to_vec();
            let length = data.len();
            self.sending = Some((Box::pin(self.input.clone().send(data)), length));
        }
        // Never more than this call offered, whatever an earlier one did.
        let sent = std::task::ready!(self.sent(cx))?;
        Poll::Ready(Ok(sent.min(buf.len())))
    }
    fn poll_flush(self: Pin<&mut Self>, _: &mut Context<'_>) -> Poll<io::Result<()>> {
        Poll::Ready(Ok(()))
    }
    fn poll_shutdown(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        if self.finished || self.check(cx).is_err() {
            return Poll::Ready(Ok(()));
        }
        loop {
            // The EOF is the only one without a length.
            let last = matches!(self.sending, Some((_, 0)));
            std::task::ready!(self.sent(cx))?;
            if last {
                self.finished = true;
                return Poll::Ready(Ok(()));
            }
            let write = self.input.write.clone();
            self.sending = Some((Box::pin(async move { write.eof().await }), 0));
        }
    }
}
impl Drop for ChannelWriter {
    fn drop(&mut self) {
        if !self.finished && !self.dead {
            let write = self.input.write.clone();
            self.runtime.spawn(async move {
                let _ = timeout(Duration::from_secs(10), write.eof()).await;
            });
        }
    }
}
struct ChannelReader {
    inner: DuplexStream,
    _alive: Option<mpsc::Sender<()>>,
}
impl AsyncRead for ChannelReader {
    fn poll_read(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        Pin::new(&mut self.inner).poll_read(cx, buf)
    }
}

/// How the remote side ended a command or shell.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Exit {
    Code(u32),
    Signal(String),
    Unknown,
}
fn signal(signal: russh::Sig) -> Exit {
    // Shown to the user, so accept only what a signal name looks like.
    let name = match signal {
        russh::Sig::Custom(name) => name,
        known => format!("{known:?}"),
    };
    let plain = |c: char| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '@' | '.');
    Exit::Signal(name.chars().filter(|c| plain(*c)).take(64).collect())
}

/// Where a channel's output goes. A stream nobody reads any more is discarded.
enum Sink {
    Pipes {
        stdout: Option<DuplexStream>,
        stderr: Option<DuplexStream>,
    },
    Screen(mpsc::Sender<Vec<u8>>),
}
impl Sink {
    async fn take(&mut self, data: &[u8], error: bool) {
        match self {
            Self::Screen(output) => {
                let _ = output.send(data.to_vec()).await;
            }
            Self::Pipes { stdout, stderr } => {
                let pipe = if error { stderr } else { stdout };
                if let Some(open) = pipe
                    && open.write_all(data).await.is_err()
                {
                    *pipe = None;
                }
            }
        }
    }
    /// The remote side sends no more output.
    fn eof(&mut self) {
        if let Self::Pipes { stdout, stderr } = self {
            *stdout = None;
            *stderr = None;
        }
    }
}

struct Pump {
    open: Open,
    sink: Sink,
    /// Ends when nobody holds the other half: the channel is closed then.
    alive: mpsc::Receiver<()>,
    done: watch::Sender<bool>,
    exit: Option<oneshot::Sender<Exit>>,
}
impl Pump {
    async fn run(self) {
        let Self {
            open:
                Open {
                    mut read,
                    guard,
                    early,
                },
            mut sink,
            mut alive,
            done,
            exit,
        } = self;
        // The queue still delivers what arrived before a lost connection. Only
        // an explicit close or an exit status is an end of the remote command.
        let copy = async {
            let mut early = early.into_iter();
            let mut status = None;
            loop {
                let message = match early.next() {
                    Some(message) => Some(message),
                    None => read.wait().await,
                };
                match message {
                    Some(ChannelMsg::Data { data }) => sink.take(&data, false).await,
                    Some(ChannelMsg::ExtendedData { data, ext: 1 }) => sink.take(&data, true).await,
                    Some(ChannelMsg::ExitStatus { exit_status }) => {
                        status = Some(Exit::Code(exit_status));
                    }
                    Some(ChannelMsg::ExitSignal { signal_name, .. }) => {
                        status = Some(signal(signal_name));
                    }
                    Some(ChannelMsg::Eof) => sink.eof(),
                    Some(ChannelMsg::Close) => return Some(status.unwrap_or(Exit::Unknown)),
                    Some(_) => {}
                    None => return status,
                }
            }
        };
        let ended = tokio::select! {
            ended = copy => ended,
            _ = alive.recv() => None,
        };
        if let (Some(exit), Some(ended)) = (exit, ended) {
            let _ = exit.send(ended);
        }
        let _ = done.send(true);
        drop(sink);
        drop(guard);
    }
}

/// Start the reading task. The returned sender keeps the channel open.
fn start(open: Open, sink: Sink, exit: Option<oneshot::Sender<Exit>>) -> (mpsc::Sender<()>, Ended) {
    let (keep, alive) = mpsc::channel(1);
    let (done, finished) = watch::channel(false);
    let ended = Ended::new(&open.guard, finished);
    let pump = Pump {
        open,
        sink,
        alive,
        done,
        exit,
    };
    tokio::spawn(pump.run());
    (keep, ended)
}

fn writer(
    write: &WriteHalf,
    connection: &Connection,
    ended: &Ended,
    alive: Option<mpsc::Sender<()>>,
) -> ChannelWriter {
    ChannelWriter {
        input: Input::new(write, connection),
        sending: None,
        over: Box::pin(ended.clone().wait()),
        dead: false,
        finished: false,
        runtime: connection.runtime.clone(),
        _alive: alive,
    }
}

/// Both directions as byte streams, closed once both are dropped.
fn stream(open: Open) -> (ChannelReader, ChannelWriter, Ended) {
    let write = open.guard.write.clone();
    let connection = open.guard.lease.connection.clone();
    let (stdout, inner) = tokio::io::duplex(PIPE);
    let sink = Sink::Pipes {
        stdout: Some(stdout),
        stderr: None,
    };
    let (keep, ended) = start(open, sink, None);
    (
        ChannelReader {
            inner,
            _alive: Some(keep.clone()),
        },
        writer(&write, &connection, &ended, Some(keep)),
        ended,
    )
}

pub(crate) struct ShellRequest {
    pub cols: u16,
    pub rows: u16,
    /// None: the login shell. Some: this command inside the terminal.
    pub command: Option<String>,
}
pub(crate) struct Shell {
    /// Dropping it closes the shell.
    pub output: mpsc::Receiver<Vec<u8>>,
    pub control: ShellControl,
    /// Fails if the connection was lost before the shell ended.
    pub exit: oneshot::Receiver<Exit>,
}
#[derive(Clone)]
pub(crate) struct ShellControl {
    input: Input,
    /// Keeps each write in one piece without holding up a resize.
    order: Arc<tokio::sync::Mutex<()>>,
    ended: Ended,
}
impl ShellControl {
    async fn send(
        &self,
        request: impl Future<Output = Result<(), russh::Error>>,
    ) -> Result<(), SshError> {
        tokio::select! {
            biased;
            _ = self.ended.clone().wait() => Err(SshError::Closed),
            result = request => result.map_err(|e| SshError::from_russh(&e)),
        }
    }
    /// Waits until the server takes the input.
    pub(crate) async fn write(&self, bytes: Vec<u8>) -> Result<(), SshError> {
        self.send(async {
            let _order = self.order.lock().await;
            for chunk in bytes.chunks(CHUNK) {
                self.input.clone().send(chunk.to_vec()).await?;
            }
            Ok(())
        })
        .await
    }
    pub(crate) async fn resize(&self, cols: u16, rows: u16) -> Result<(), SshError> {
        let write = &self.input.write;
        self.send(write.window_change(cols.into(), rows.into(), 0, 0))
            .await
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum StderrMode {
    Pipe,
    #[cfg(test)]
    Discard,
}
#[derive(Clone, Copy, Debug)]
pub(crate) struct ExecOptions {
    pub stdin: bool,
    pub stderr: StderrMode,
}
/// A remote command. Dropping it closes the channel, whatever was taken out.
pub(crate) struct Exec {
    /// Shutting it down or dropping it sends EOF.
    pub stdin: Option<Writer>,
    pub stdout: Option<Reader>,
    pub stderr: Option<Reader>,
    exit: Option<oneshot::Receiver<Exit>>,
    ended: Option<Result<Exit, SshError>>,
    _alive: mpsc::Sender<()>,
}
impl Exec {
    /// `Closed` if the connection was lost first. Read or drop the output
    /// streams, or a command with more output never ends.
    pub(crate) async fn wait(&mut self) -> Result<Exit, SshError> {
        if let Some(exit) = &mut self.exit {
            let ended = exit.await.map_err(|_| SshError::Closed);
            self.exit = None;
            self.ended = Some(ended);
        }
        self.ended.clone().unwrap_or(Err(SshError::Closed))
    }
}

pub(crate) struct SftpStream {
    pub input: Writer,
    pub output: Reader,
    /// Some once the connection that carries this channel is gone. It is not
    /// always the one of the lease, which can have had no room.
    pub closed: watch::Receiver<Option<SshError>>,
}

/// One forwarded TCP connection.
pub(crate) struct ForwardStream {
    reader: ChannelReader,
    writer: ChannelWriter,
    ended: Ended,
}
impl ForwardStream {
    fn new(open: Open) -> Self {
        let (reader, writer, ended) = stream(open);
        Self {
            reader,
            writer,
            ended,
        }
    }
    /// Resolves once the channel is closed or its connection lost, when writing
    /// is pointless and fails. Output that came before can still be read, and
    /// nobody has to read it for this to resolve. An end of the
    /// remote output alone is not a close. Independent of the stream, so it can
    /// be taken before the stream is split.
    pub(crate) fn closed(&self) -> impl Future<Output = ()> + Send + 'static {
        self.ended.clone().wait()
    }
}
impl AsyncRead for ForwardStream {
    fn poll_read(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        Pin::new(&mut self.reader).poll_read(cx, buf)
    }
}
impl AsyncWrite for ForwardStream {
    fn poll_write(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &[u8],
    ) -> Poll<io::Result<usize>> {
        Pin::new(&mut self.writer).poll_write(cx, buf)
    }
    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.writer).poll_flush(cx)
    }
    fn poll_shutdown(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.writer).poll_shutdown(cx)
    }
}

/// A listener on the server. Dropping it cancels the forward.
pub(crate) struct RemoteForward {
    /// Ends when the connection is lost.
    pub incoming: mpsc::Receiver<ForwardStream>,
    /// The port the server listens on, also if it chose one.
    #[cfg_attr(not(test), allow(dead_code))] // Tunnels name their port themselves.
    pub port: u16,
}
/// The entry that routes a listener's channels.
struct Listener {
    lease: Lease,
    port: u32,
}
impl Listener {
    /// Waits while an earlier forward of the same port is still being cancelled.
    /// One that is in use is not shared.
    async fn register(
        lease: &Lease,
        port: u32,
        channels: &mpsc::Sender<Channel<Msg>>,
        user: &mpsc::Sender<ForwardStream>,
    ) -> Result<Self, SshError> {
        let forwards = &lease.connection.forwards;
        loop {
            // Before the check, so that no release is missed.
            let released = forwards.released.notified();
            {
                let mut ports = lock(&forwards.ports);
                match ports.get(&port) {
                    None => {
                        let entry = Forward {
                            channels: channels.clone(),
                            user: user.downgrade(),
                        };
                        ports.insert(port, entry);
                        return Ok(Self {
                            lease: lease.clone(),
                            port,
                        });
                    }
                    Some(other) if other.user.upgrade().is_some_and(|u| !u.is_closed()) => {
                        return Err(SshError::ForwardDenied);
                    }
                    Some(_) => {}
                }
            }
            released.await;
        }
    }
}
impl Drop for Listener {
    fn drop(&mut self) {
        let forwards = &self.lease.connection.forwards;
        lock(&forwards.ports).remove(&self.port);
        forwards.released.notify_waiters();
    }
}

impl Lease {
    pub(crate) async fn shell(&self, request: ShellRequest) -> Result<Shell, SshError> {
        let mut open = session(self).await?;
        let write = open.guard.write.clone();
        let (cols, rows) = (request.cols.max(1).into(), request.rows.max(1).into());
        open.confirm(write.request_pty(true, "xterm-256color", cols, rows, 0, 0, &[]))
            .await?;
        match request.command {
            Some(command) => open.confirm(write.exec(true, command)).await?,
            None => open.confirm(write.request_shell(true)).await?,
        }
        let input = Input::new(&write, &open.guard.lease.connection);
        let (screen, output) = mpsc::channel(32);
        let (exit, status) = oneshot::channel();
        let watched = screen.clone();
        let (keep, ended) = start(open, Sink::Screen(screen), Some(exit));
        // The receiver is the shell's lifetime: end the reader with it. Not when
        // the server closes the channel, which can be before the last output.
        let mut over = ended.done.clone();
        tokio::spawn(async move {
            tokio::select! {
                _ = watched.closed() => {}
                _ = over.wait_for(|done| *done) => {}
            }
            drop(keep);
        });
        Ok(Shell {
            output,
            control: ShellControl {
                input,
                order: Default::default(),
                ended,
            },
            exit: status,
        })
    }

    pub(crate) async fn exec(&self, command: &str, options: ExecOptions) -> Result<Exec, SshError> {
        let mut open = session(self).await?;
        let write = open.guard.write.clone();
        open.confirm(write.exec(true, command)).await?;
        let connection = open.guard.lease.connection.clone();
        let (stdout, output) = tokio::io::duplex(PIPE);
        let (stderr, errors) = if options.stderr == StderrMode::Pipe {
            let (writer, reader) = tokio::io::duplex(PIPE);
            (Some(writer), Some(Box::new(reader) as Reader))
        } else {
            (None, None)
        };
        let sink = Sink::Pipes {
            stdout: Some(stdout),
            stderr,
        };
        let (exit, status) = oneshot::channel();
        let (alive, ended) = start(open, sink, Some(exit));
        // Without input the writer is dropped here, which sends EOF.
        let stdin = writer(&write, &connection, &ended, None);
        Ok(Exec {
            stdin: options.stdin.then(|| Box::new(stdin) as Writer),
            stdout: Some(Box::new(output)),
            stderr: errors,
            exit: Some(status),
            ended: None,
            _alive: alive,
        })
    }

    /// The channel closes once both halves are dropped. `ChannelRefused` means
    /// that there is no session, `SftpRefused` that there is one without SFTP.
    /// `Closed` means that the connection that was tried is gone, `Timeout` that
    /// it is still there and did not answer.
    pub(crate) async fn sftp(&self) -> Result<SftpStream, SshError> {
        let mut open = session(self).await?;
        let write = open.guard.write.clone();
        let request = open.confirm(write.request_subsystem(true, "sftp"));
        request.await.map_err(|error| match error {
            SshError::ChannelRefused => SshError::SftpRefused,
            error => error,
        })?;
        let closed = open.guard.lease.closed();
        let (output, input, _) = stream(open);
        Ok(SftpStream {
            input: Box::new(input),
            output: Box::new(output),
            closed,
        })
    }

    pub(crate) async fn direct_tcpip(
        &self,
        host: &str,
        port: u16,
        origin: SocketAddr,
    ) -> Result<ForwardStream, SshError> {
        let kind = Kind::Tcp {
            host: host.into(),
            port,
            origin,
        };
        match open(self, kind).await {
            Ok(open) => Ok(ForwardStream::new(open)),
            Err(Unopened::Refused(reason)) => Err(match reason {
                ChannelOpenFailure::ConnectFailed => SshError::TargetUnreachable,
                ChannelOpenFailure::ResourceShortage => SshError::ChannelRefused,
                _ => SshError::ForwardDenied,
            }),
            Err(Unopened::Failed(error)) => Err(error),
        }
    }

    /// Listens on 127.0.0.1 of the server. Port 0 lets the server choose.
    pub(crate) async fn remote_forward(&self, port: u16) -> Result<RemoteForward, SshError> {
        let limit = self.engine.inner.options.limits.channel_open;
        // Dropping `incoming` ends the forward, also while it is being requested.
        let (streams, incoming) = mpsc::channel(LISTENER_QUEUE);
        let (reply, granted) = oneshot::channel();
        // In a task of its own, like `open`: a forward that is granted after the
        // caller gave up has to be cancelled.
        tokio::spawn(forward(self.clone(), port, streams, reply));
        let port = timeout(limit, granted)
            .await
            .map_err(|_| late(&self.connection))?
            .map_err(|_| SshError::Closed)??;
        Ok(RemoteForward { incoming, port })
    }
}

/// Request a remote forward, deliver its channels until nobody wants them, and
/// cancel it.
async fn forward(
    lease: Lease,
    port: u16,
    streams: mpsc::Sender<ForwardStream>,
    reply: oneshot::Sender<Result<u16, SshError>>,
) {
    const LOOPBACK: &str = "127.0.0.1";
    let limit = lease.engine.inner.options.limits.channel_open;
    let handle = &lease.connection.handle;
    let cancel = async |port: u16| {
        let _ = timeout(limit, handle.cancel_tcpip_forward(LOOPBACK, port.into())).await;
    };
    let (sender, mut channels) = mpsc::channel(LISTENER_QUEUE);
    let register = async |port: u16| {
        tokio::select! {
            listener = Listener::register(&lease, port.into(), &sender, &streams) => listener,
            _ = streams.closed() => Err(SshError::Cancelled),
        }
    };
    // Before the request: the first connection can follow it at once.
    let mut listener = None;
    if port != 0 {
        match register(port).await {
            Ok(registered) => listener = Some(registered),
            Err(error) => {
                let _ = reply.send(Err(error));
                return;
            }
        }
    }
    // Longer than the caller waits, so that a late answer is still seen.
    let request = handle.tcpip_forward(LOOPBACK, port.into());
    let port = match timeout(limit * 2, request).await {
        Ok(Ok(chosen)) if port == 0 => u16::try_from(chosen).unwrap_or(0),
        Ok(Ok(_)) => port,
        Ok(Err(error)) => {
            // The port is free again before the caller knows.
            drop(listener);
            let _ = reply.send(Err(match SshError::from_russh(&error) {
                SshError::Closed => SshError::Closed,
                _ => SshError::ForwardDenied,
            }));
            return;
        }
        // The caller is gone. It may still be granted.
        Err(_) => {
            if port != 0 {
                cancel(port).await;
            }
            return;
        }
    };
    if port == 0 {
        let _ = reply.send(Err(SshError::ForwardDenied));
        return;
    }
    let listener = match listener {
        Some(listener) => listener,
        None => match register(port).await {
            Ok(listener) => listener,
            Err(error) => {
                cancel(port).await;
                let _ = reply.send(Err(error));
                return;
            }
        },
    };
    // Without a caller, `streams` is closed and the loop ends at once.
    let _ = reply.send(Ok(port));
    let mut closed = lease.closed();
    loop {
        let channel = tokio::select! {
            channel = channels.recv() => channel,
            _ = streams.closed() => None,
            _ = closed.wait_for(Option::is_some) => None,
        };
        let Some(channel) = channel else {
            break;
        };
        let open = Open::new(channel, lease.clone(), false);
        if streams.send(ForwardStream::new(open)).await.is_err() {
            break;
        }
    }
    cancel(port).await;
    // Close what was accepted meanwhile instead of only dropping it.
    channels.close();
    while let Some(channel) = channels.recv().await {
        drop(Open::new(channel, lease.clone(), false));
    }
    drop(listener);
}
