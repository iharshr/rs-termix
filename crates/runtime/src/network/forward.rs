//! SSH tunnels on the built-in engine. A tunnel leases the pooled connection of
//! its host, so any number of tunnels, terminals and file views share one
//! sign-in. Everything belongs to the future of [`run`]: dropping it closes the
//! listener, withdraws an open question and closes the channels. There are no
//! child processes.
use super::{NetworkKind, NetworkSpec, Status, socks};
use crate::ssh::{
    Backoff, Engine, ForwardStream, Interaction, Lease, Purpose, RemoteForward, SshError, Target,
};
use serde::Serialize;
use std::{
    io::{self, ErrorKind},
    net::{Ipv4Addr, SocketAddr},
    pin::pin,
    sync::{
        Arc, Mutex, PoisonError,
        atomic::{AtomicBool, AtomicU64, Ordering::Relaxed},
    },
    time::Duration,
};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::{TcpListener, TcpStream},
    sync::{Notify, oneshot, watch},
    task::JoinSet,
    time::{Instant, sleep, timeout},
};

/// Sockets open at the same time in one tunnel.
const CONNECTIONS: usize = 256;
/// For a connection from this device to the target of a remote forward.
const TARGET: Duration = Duration::from_secs(10);
/// For each direction of a connection, so at most 32 MiB for a full tunnel.
/// Chosen by measurement: faster than 8 and 16 KiB, for one and for fifty busy
/// connections.
const BUFFER: usize = 64 * 1024;
/// How long a socket whose channel is closed may still send: until it pauses,
/// and at most this long.
const QUIET: Duration = Duration::from_millis(500);
const LINGER: Duration = Duration::from_secs(30);
const TARGET_UNREACHABLE: &str = "This device could not reach the forwarding target.";

pub(super) fn bind_failure(error: &io::Error, port: u16) -> &'static str {
    match error.kind() {
        ErrorKind::AddrInUse => {
            "Local port unavailable: it is already in use. Choose a different listen port."
        }
        ErrorKind::PermissionDenied if cfg!(unix) && port < 1024 => {
            "Local port unavailable: this port needs administrator rights. Choose a port above 1023."
        }
        // Windows has no privileged ports, but reserves ranges for virtual
        // machines and containers.
        ErrorKind::PermissionDenied => {
            "Local port unavailable: it is reserved or in use by another program. Choose a different listen port."
        }
        _ => "Local port unavailable. Choose a different listen port.",
    }
}

/// What went through a tunnel since it was started. Shared with the listing.
#[derive(Default)]
pub(super) struct Traffic {
    /// Set by the built-in engine only. OpenSSH does not report any of this.
    measured: AtomicBool,
    open: AtomicU64,
    total: AtomicU64,
    sent: AtomicU64,
    received: AtomicU64,
    last_error: Mutex<Option<&'static str>>,
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TrafficView {
    /// Connections open now.
    pub connections: u64,
    /// Connections accepted since the start.
    pub total: u64,
    /// Bytes from this device into the tunnel.
    pub sent: u64,
    pub received: u64,
    /// The most recent problem, also if the tunnel has recovered from it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub last_error: Option<&'static str>,
}
impl Traffic {
    fn fail(&self, message: &'static str) {
        *self
            .last_error
            .lock()
            .unwrap_or_else(PoisonError::into_inner) = Some(message);
    }
    pub(super) fn last_error(&self) -> Option<&'static str> {
        *self
            .last_error
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
    }
    pub(super) fn view(&self) -> Option<TrafficView> {
        self.measured.load(Relaxed).then(|| TrafficView {
            connections: self.open.load(Relaxed),
            total: self.total.load(Relaxed),
            sent: self.sent.load(Relaxed),
            received: self.received.load(Relaxed),
            last_error: self.last_error(),
        })
    }
}

/// One forwarded connection, counted while it exists.
struct Counted(Arc<Traffic>);
impl Counted {
    fn new(traffic: &Arc<Traffic>) -> Self {
        traffic.open.fetch_add(1, Relaxed);
        traffic.total.fetch_add(1, Relaxed);
        Self(traffic.clone())
    }
}
impl Drop for Counted {
    fn drop(&mut self) {
        self.0.open.fetch_sub(1, Relaxed);
    }
}

/// Where connections come from while the tunnel is up.
enum Source<'a> {
    Local(&'a TcpListener),
    Remote(RemoteForward),
}
enum Incoming {
    Socket(TcpStream, SocketAddr),
    Channel(ForwardStream),
}
impl Source<'_> {
    /// None once the SSH connection is gone.
    async fn next(&mut self) -> Option<Incoming> {
        match self {
            Self::Local(listener) => {
                let (socket, peer) = accept(listener).await;
                Some(Incoming::Socket(socket, peer))
            }
            Self::Remote(forward) => forward.incoming.recv().await.map(Incoming::Channel),
        }
    }
}
async fn accept(listener: &TcpListener) -> (TcpStream, SocketAddr) {
    loop {
        match listener.accept().await {
            Ok(accepted) => return accepted,
            // Out of descriptors, or the client has left again.
            Err(_) => sleep(Duration::from_millis(100)).await,
        }
    }
}
/// Close connections at once while there is no server to carry them.
async fn turn_away(listener: Option<&TcpListener>) -> std::convert::Infallible {
    match listener {
        Some(listener) => loop {
            drop(accept(listener).await);
        },
        None => std::future::pending().await,
    }
}

/// What the task of one connection needs.
#[derive(Clone)]
struct Shared {
    spec: Arc<NetworkSpec>,
    status: watch::Sender<Status>,
    traffic: Arc<Traffic>,
}
impl Shared {
    /// One connection reached its target or did not. The tunnel runs on. Only
    /// called while it is up: the tasks end before another state is published.
    fn outcome(&self, problem: Option<&'static str>) {
        if let Some(problem) = problem {
            self.traffic.fail(problem);
        }
        self.status.send_if_modified(|status| {
            let next = match (&status, problem) {
                (Status::Running | Status::RunningWarning(_), Some(problem)) => {
                    Status::RunningWarning(problem)
                }
                (Status::RunningWarning(_), None) => Status::Running,
                _ => return false,
            };
            *status = next;
            true
        });
    }

    async fn channel(
        &self,
        lease: &Lease,
        host: &str,
        port: u16,
        peer: SocketAddr,
    ) -> Result<ForwardStream, SshError> {
        let result = lease.direct_tcpip(host, port, peer).await;
        match &result {
            Ok(_) => self.outcome(None),
            // The connection is lost, which `carry` reports.
            Err(SshError::Closed) => {}
            Err(error) => self.outcome(Some(error.message())),
        }
        result
    }

    /// Ends when both sides have, when the channel is closed and its output
    /// delivered, or when the socket fails. A half-closed connection keeps
    /// working in the other direction.
    async fn copy(&self, mut socket: TcpStream, stream: ForwardStream) {
        let traffic = &self.traffic;
        let (mut input, mut output) = socket.split();
        // Of the channel. An end of the remote output alone is not enough.
        let mut closed = pin!(stream.closed());
        let (mut from_channel, mut to_channel) = tokio::io::split(stream);
        let delivered = Notify::new();
        let upload = async {
            let mut buffer = vec![0; BUFFER];
            loop {
                let count = tokio::select! {
                    _ = &mut closed => break,
                    count = input.read(&mut buffer) => count?,
                };
                if count == 0 {
                    let _ = to_channel.shutdown().await;
                    return Ok(());
                }
                if to_channel.write_all(&buffer[..count]).await.is_err() {
                    break;
                }
                traffic.sent.fetch_add(count as u64, Relaxed);
            }
            // Nobody takes the input any more, but output can still be on its
            // way. Closing a socket with unread input resets it, which discards
            // that output, so read on until the client has had time to take it.
            let discard = async {
                while input.read(&mut buffer).await? > 0 {}
                io::Result::Ok(())
            };
            tokio::select! {
                ended = discard => return ended,
                _ = delivered.notified() => {}
            }
            let quiet =
                async { while let Ok(Ok(1..)) = timeout(QUIET, input.read(&mut buffer)).await {} };
            let _ = timeout(LINGER, quiet).await;
            Ok(())
        };
        let download = async {
            let mut buffer = vec![0; BUFFER];
            // The engine ends the stream after the last byte also when the
            // channel was closed.
            while let Ok(count @ 1..) = from_channel.read(&mut buffer).await {
                output.write_all(&buffer[..count]).await?;
                traffic.received.fetch_add(count as u64, Relaxed);
            }
            output.shutdown().await?;
            delivered.notify_one();
            Ok(())
        };
        let _: io::Result<_> = tokio::try_join!(upload, download);
    }

    async fn serve(self, lease: Lease, incoming: Incoming) {
        let _counted = Counted::new(&self.traffic);
        let spec = &self.spec;
        match incoming {
            Incoming::Channel(stream) => {
                let target = (spec.target.as_str(), spec.target_port);
                match timeout(TARGET, TcpStream::connect(target)).await {
                    Ok(Ok(socket)) => {
                        self.outcome(None);
                        let _ = socket.set_nodelay(true);
                        self.copy(socket, stream).await;
                    }
                    _ => self.outcome(Some(TARGET_UNREACHABLE)),
                }
            }
            Incoming::Socket(mut socket, peer) => {
                let _ = socket.set_nodelay(true);
                if spec.kind == NetworkKind::Local {
                    let opened = self
                        .channel(&lease, &spec.target, spec.target_port, peer)
                        .await;
                    if let Ok(stream) = opened {
                        self.copy(socket, stream).await;
                    }
                    return;
                }
                let request = timeout(socks::HANDSHAKE, socks::negotiate(&mut socket)).await;
                let Ok(Some((host, port))) = request else {
                    return;
                };
                match self.channel(&lease, &host, port, peer).await {
                    Ok(stream) => {
                        if socks::reply(&mut socket, socks::SUCCEEDED).await.is_ok() {
                            self.copy(socket, stream).await;
                        }
                    }
                    Err(error) => {
                        let code = match error {
                            SshError::TargetUnreachable => socks::REFUSED,
                            _ => socks::FAILED,
                        };
                        socks::refuse(&mut socket, code).await;
                    }
                }
            }
        }
    }
}

struct Tunnel<'a> {
    shared: Shared,
    engine: &'a Engine,
    target: Target,
    listener: Option<TcpListener>,
}
impl Tunnel<'_> {
    /// Sign in, and ask the server to listen if this is a remote forward.
    async fn open(&self, ask: Interaction) -> Result<(Lease, Source<'_>), SshError> {
        let lease = self.engine.connect(&self.target, ask).await?;
        let source = match &self.listener {
            Some(listener) => Source::Local(listener),
            None => Source::Remote(lease.remote_forward(self.shared.spec.listen_port).await?),
        };
        Ok((lease, source))
    }

    /// Serve connections until the SSH connection is lost.
    async fn carry(
        &self,
        lease: Lease,
        mut source: Source<'_>,
        tasks: &mut JoinSet<()>,
    ) -> SshError {
        let mut closed = lease.closed();
        // Remote channels are already open, so those over the limit are closed.
        // Local ones wait in the queue of the listener.
        let waits = matches!(source, Source::Local(_));
        loop {
            let incoming = tokio::select! {
                reason = closed.wait_for(Option::is_some) => {
                    let reason = reason.ok().and_then(|reason| reason.clone());
                    return reason.unwrap_or(SshError::Closed);
                }
                Some(_) = tasks.join_next() => continue,
                incoming = source.next(), if !waits || tasks.len() < CONNECTIONS => incoming,
            };
            let Some(incoming) = incoming else {
                return SshError::Closed;
            };
            if tasks.len() < CONNECTIONS {
                tasks.spawn(self.shared.clone().serve(lease.clone(), incoming));
            }
        }
    }

    /// Whether to go on after this error. The first attempt was the user's, who
    /// is there to read about it.
    fn recoverable(&self, error: &SshError) -> bool {
        // After an outage the server may hold the port for the old connection
        // until it notices that nobody is there.
        let held = *error == SshError::ForwardDenied && self.listener.is_none();
        error.retryable() || held
    }

    /// The state that ends the tunnel.
    async fn supervise(&self, tasks: &mut JoinSet<()>) -> Status {
        let Shared {
            status, traffic, ..
        } = &self.shared;
        let host = self.target.host_id.as_deref().unwrap_or("quick");
        let mut backoff = Backoff::tunnel();
        let mut ask = Interaction::Ask(Purpose::Tunnel);
        loop {
            let opened = tokio::select! {
                opened = self.open(ask) => opened,
                never = turn_away(self.listener.as_ref()) => match never {},
            };
            let error = match opened {
                Ok((lease, source)) => {
                    ask = Interaction::Silent;
                    status.send_replace(match lease.notice() {
                        Some(notice) => Status::RunningWarning(notice),
                        None => Status::Running,
                    });
                    let since = Instant::now();
                    let error = self.carry(lease, source, tasks).await;
                    // Before the next state, which they must not overwrite.
                    tasks.shutdown().await;
                    backoff.lasted(since.elapsed());
                    error
                }
                Err(error) => {
                    let error = match error {
                        // This attempt asked nothing. It waited for one that did,
                        // whose question somebody dismissed.
                        SshError::Cancelled | SshError::PromptTimeout
                            if ask == Interaction::Silent =>
                        {
                            SshError::AuthNeeded(vec![])
                        }
                        error => error,
                    };
                    if ask != Interaction::Silent || !self.recoverable(&error) {
                        log::warn!("ssh tunnel ended: {} (host {host})", error.code());
                        traffic.fail(error.message());
                        return match error {
                            SshError::AuthNeeded(_) => Status::NeedsLogin,
                            error => Status::Refused(error),
                        };
                    }
                    error
                }
            };
            log::warn!("ssh tunnel interrupted: {} (host {host})", error.code());
            traffic.fail(error.message());
            let delay = backoff.next().unwrap_or(Duration::from_secs(30));
            status.send_replace(Status::Reconnecting(backoff.attempt()));
            tokio::select! {
                _ = sleep(delay) => {}
                never = turn_away(self.listener.as_ref()) => match never {},
            }
        }
    }
}

/// Runs until it is cancelled or cannot go on, and returns the final state. The
/// local port is free again by then.
pub(super) async fn run(
    spec: &NetworkSpec,
    status: &watch::Sender<Status>,
    cancel: oneshot::Receiver<()>,
    engine: &Engine,
    target: Target,
    traffic: Arc<Traffic>,
) -> Status {
    traffic.measured.store(true, Relaxed);
    let listener = match spec.kind {
        NetworkKind::Remote => None,
        // Loopback only, whatever the profile says.
        _ => match TcpListener::bind((Ipv4Addr::LOCALHOST, spec.listen_port)).await {
            Ok(listener) => Some(listener),
            Err(error) => return Status::Failed(bind_failure(&error, spec.listen_port)),
        },
    };
    let tunnel = Tunnel {
        shared: Shared {
            spec: Arc::new(spec.clone()),
            status: status.clone(),
            traffic,
        },
        engine,
        target,
        listener,
    };
    let mut tasks = JoinSet::new();
    let end = tokio::select! {
        biased;
        _ = cancel => Status::Stopped,
        end = tunnel.supervise(&mut tasks) => end,
    };
    // Their sockets are closed when this returns.
    tasks.shutdown().await;
    end
}

#[cfg(test)]
mod tests {
    use super::super::{Action, Endpoint, Manager, Row, builtin};
    use super::*;
    use crate::ssh::{
        Answer, AuthPreference, EngineChoice, PromptKind,
        testing::{Account, Lab, Server, agreeable, eventually, options},
    };
    use rs_termix_core::Host;
    use serde_json::json;
    use std::sync::atomic::AtomicU16;

    /// Below the range that outgoing connections use, so that no other test
    /// takes the port in between.
    fn free_port() -> u16 {
        static NEXT: AtomicU16 = AtomicU16::new(0);
        let mut start = [0; 2];
        getrandom::fill(&mut start).unwrap();
        let _ = NEXT.compare_exchange(0, u16::from_le_bytes(start) % 9000 + 1, Relaxed, Relaxed);
        loop {
            let port = 20_000 + NEXT.fetch_add(1, Relaxed) % 10_000;
            if std::net::TcpListener::bind((Ipv4Addr::LOCALHOST, port)).is_ok() {
                return port;
            }
        }
    }

    /// Greets with one byte, then echoes until the client is done.
    async fn echo() -> (u16, tokio::task::JoinHandle<()>) {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let task = tokio::spawn(async move {
            while let Ok((mut socket, _)) = listener.accept().await {
                tokio::spawn(async move {
                    let (mut read, mut write) = socket.split();
                    let _ = write.write_all(b"!").await;
                    let _ = tokio::io::copy(&mut read, &mut write).await;
                });
            }
        });
        (port, task)
    }

    struct Rig {
        server: Server,
        lab: Lab,
        manager: Manager,
        host: Host,
    }
    impl Rig {
        async fn new() -> Self {
            let server = Server::start(Account::password("right")).await;
            let lab = Lab::new(options()).await;
            let host = lab.trusted(&server).await;
            let manager = Manager::new(&lab.db(), true, false).with_engine(lab.engine.clone());
            Self {
                server,
                lab,
                manager,
                host,
            }
        }
        fn spec(&self, kind: &str, listen: u16, target: u16) -> NetworkSpec {
            let mut value = json!({
                "kind": kind, "name": format!("{kind} {listen}"), "listenPort": listen,
                "host": Endpoint::from(&self.host),
            });
            if kind != "dynamic" {
                value["target"] = json!("127.0.0.1");
                value["targetPort"] = json!(target);
            }
            serde_json::from_value(value).unwrap()
        }
        async fn save(&self, spec: NetworkSpec) -> Row {
            let action = Action::Save {
                id: None,
                revision: None,
                spec: Box::new(spec.clone()),
            };
            let listing = self.manager.apply(&self.lab.store, action).await.unwrap();
            let saved = |r: &Row| r.profile.spec.name == spec.name;
            listing.rows.into_iter().find(saved).unwrap()
        }
        async fn try_start(&self, row: &Row) -> anyhow::Result<()> {
            let action = Action::Start {
                id: row.profile.id.clone(),
                revision: row.profile.revision.clone(),
                review: row.review.clone(),
            };
            self.manager.apply(&self.lab.store, action).await.map(drop)
        }
        async fn start(&self, spec: NetworkSpec) -> Row {
            let row = self.save(spec).await;
            self.try_start(&row).await.unwrap();
            row
        }
        async fn stop(&self, row: &Row) {
            let action = Action::Stop {
                id: row.profile.id.clone(),
                revision: row.profile.revision.clone(),
            };
            self.manager.apply(&self.lab.store, action).await.unwrap();
        }
        async fn row(&self, row: &Row) -> Row {
            let listing = self.manager.apply(&self.lab.store, Action::List).await;
            let mut rows = listing.unwrap().rows.into_iter();
            rows.find(|r| r.profile.id == row.profile.id).unwrap()
        }
        async fn until(&self, row: &Row, what: &str, done: impl Fn(&Row) -> bool) -> Row {
            for _ in 0..1000 {
                let now = self.row(row).await;
                if done(&now) {
                    return now;
                }
                sleep(Duration::from_millis(10)).await;
            }
            let now = self.row(row).await;
            panic!("not {what}: {} ({})", now.state, now.detail);
        }
        async fn state(&self, row: &Row, state: &str) -> Row {
            self.until(row, state, |r| r.state == state).await
        }
    }

    /// Send through the tunnel, end the input and compare what comes back.
    async fn exchange(mut socket: TcpStream, data: &[u8]) {
        let mut back = vec![];
        let (mut read, mut write) = socket.split();
        let (sent, received) = tokio::join!(
            async {
                write.write_all(data).await?;
                write.shutdown().await
            },
            read.read_to_end(&mut back)
        );
        sent.unwrap();
        received.unwrap();
        assert!(back[..1] == *b"!" && back[1..] == *data);
    }
    async fn dial(port: u16) -> TcpStream {
        TcpStream::connect((Ipv4Addr::LOCALHOST, port))
            .await
            .unwrap()
    }
    /// Closed or reset without a byte.
    async fn silent(mut socket: TcpStream) -> bool {
        let mut byte = [0];
        let read = timeout(Duration::from_secs(5), socket.read(&mut byte)).await;
        matches!(read, Ok(Ok(0) | Err(_)))
    }
    /// Ask for a destination over SOCKS5 and return the reply code.
    async fn socks_to(port: u16, address: &[u8], target: u16) -> (TcpStream, u8) {
        let mut socket = dial(port).await;
        socket.write_all(&[5, 1, 0]).await.unwrap();
        let mut method = [0; 2];
        socket.read_exact(&mut method).await.unwrap();
        assert_eq!(method, [5, 0]);
        let request = [&[5, 1, 0][..], address, &target.to_be_bytes()].concat();
        socket.write_all(&request).await.unwrap();
        let mut reply = [0; 10];
        socket.read_exact(&mut reply).await.unwrap();
        assert_eq!((reply[0], &reply[2..]), (5, &[0, 1, 0, 0, 0, 0, 0, 0][..]));
        (socket, reply[1])
    }

    #[tokio::test]
    async fn every_kind_carries_data_over_one_shared_connection() {
        let rig = Rig::new().await;
        let user = rig.lab.answer(agreeable("right"));
        let (target, _echo) = echo().await;
        let (local, remote, dynamic) = (free_port(), free_port(), free_port());
        // All at once: they wait for one sign-in and one question.
        let mut rows = vec![];
        for (kind, port) in [("local", local), ("remote", remote), ("dynamic", dynamic)] {
            rows.push(rig.start(rig.spec(kind, port, target)).await);
        }
        for row in &rows {
            let row = rig.state(row, "running").await;
            assert!(row.running && !row.can_start && row.code.is_none());
        }
        assert_eq!((rig.server.accepted(), user.asked()), (1, 1));

        // More than any window or buffer on the way.
        let data: Vec<u8> = (0..3_u32 << 20).map(|n| (n % 251) as u8).collect();
        exchange(dial(local).await, &data).await;
        exchange(dial(remote).await, &data).await;
        for address in [
            &[1, 127, 0, 0, 1][..],
            b"\x03\x09127.0.0.1",
            b"\x03\x09localhost",
        ] {
            let (socket, code) = socks_to(dynamic, address, target).await;
            assert_eq!(code, 0);
            exchange(socket, &data).await;
        }
        let size = data.len() as u64;
        // Bytes from this device into the tunnel. In a remote forward the
        // greeting is among them.
        for (row, (total, sent, received)) in rows.iter().zip([
            (1, size, size + 1),
            (1, size + 1, size),
            (3, 3 * size, 3 * (size + 1)),
        ]) {
            let quiet = |r: &Row| r.traffic.as_ref().is_some_and(|t| t.connections == 0);
            let traffic = rig.until(row, "quiet", quiet).await.traffic.unwrap();
            assert_eq!(
                (traffic.total, traffic.sent, traffic.received),
                (total, sent, received)
            );
            assert_eq!(traffic.last_error, None);
        }
        assert_eq!(rig.server.accepted(), 1);

        // Stopped tunnels give their ports back and leave the others alone.
        rig.stop(&rows[0]).await;
        rig.stop(&rows[1]).await;
        rig.state(&rows[0], "stopped").await;
        rig.state(&rows[1], "stopped").await;
        assert!(TcpStream::connect(("127.0.0.1", local)).await.is_err());
        let cancelled = format!("cancel {remote}");
        eventually("the end of the listener", || {
            rig.server.count(&cancelled) == 1
        })
        .await;
        let (socket, _) = socks_to(dynamic, &[1, 127, 0, 0, 1], target).await;
        exchange(socket, b"still here").await;
        rig.manager.shutdown().await;
        std::net::TcpListener::bind((Ipv4Addr::LOCALHOST, dynamic)).unwrap();
    }

    #[tokio::test]
    async fn fifty_connections_share_one_tunnel() {
        let rig = Rig::new().await;
        let _user = rig.lab.answer(agreeable("right"));
        let (target, _echo) = echo().await;
        for kind in ["local", "remote"] {
            let port = free_port();
            let row = rig.start(rig.spec(kind, port, target)).await;
            rig.state(&row, "running").await;
            let mut sockets = vec![];
            for _ in 0..50 {
                let mut socket = dial(port).await;
                socket.write_all(b"hello").await.unwrap();
                sockets.push(socket);
            }
            // All of them are open and answer.
            for socket in &mut sockets {
                let mut back = [0; 6];
                socket.read_exact(&mut back).await.unwrap();
                assert_eq!(&back, b"!hello");
            }
            assert_eq!(rig.row(&row).await.traffic.unwrap().connections, 50);
            let block = vec![9; 200_000];
            futures_util::future::join_all(sockets.into_iter().map(|mut socket| {
                let block = &block;
                async move {
                    let (mut read, mut write) = socket.split();
                    let mut back = vec![];
                    let (sent, received) = tokio::join!(
                        async {
                            write.write_all(block).await?;
                            write.shutdown().await
                        },
                        read.read_to_end(&mut back)
                    );
                    sent.unwrap();
                    received.unwrap();
                    assert!(back == *block);
                }
            }))
            .await;
        }
        assert_eq!(rig.server.accepted(), 1);
    }

    #[tokio::test]
    async fn a_tunnel_has_a_limit_and_serves_waiting_connections_later() {
        let rig = Rig::new().await;
        let _user = rig.lab.answer(agreeable("right"));
        let port = free_port();
        let row = rig.start(rig.spec("dynamic", port, 0)).await;
        rig.state(&row, "running").await;
        let mut sockets = vec![];
        for _ in 0..CONNECTIONS + 1 {
            sockets.push(dial(port).await);
        }
        let full = |r: &Row| r.traffic.as_ref().is_some_and(|t| t.connections == 256);
        rig.until(&row, "full", full).await;
        sleep(Duration::from_millis(50)).await;
        assert_eq!(rig.row(&row).await.traffic.unwrap().total, 256);
        let mut last = sockets.pop().unwrap();
        last.write_all(&[5, 1, 0]).await.unwrap();
        drop(sockets.remove(0));
        let mut method = [0; 2];
        last.read_exact(&mut method).await.unwrap();
        assert_eq!(method, [5, 0]);
    }

    #[tokio::test]
    async fn a_port_in_use_is_named_before_and_after_the_start() {
        let rig = Rig::new().await;
        let taken = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = taken.local_addr().unwrap().port();
        let row = rig.save(rig.spec("local", port, 80)).await;
        let error = rig.try_start(&row).await.unwrap_err().to_string();
        assert!(error.contains("already in use"), "{error}");
        // Taken between the check and the start.
        let (status, _) = watch::channel(Status::Starting);
        let (_stop, cancel) = oneshot::channel();
        let target = Target::saved(&Endpoint::from(&rig.host)).unwrap();
        let end = run(
            &row.profile.spec,
            &status,
            cancel,
            &rig.lab.engine,
            target,
            Arc::default(),
        )
        .await;
        assert!(matches!(end, Status::Failed(text) if text.contains("already in use")));
        // Neither attempt reached the server.
        assert_eq!(rig.server.accepted(), 0);

        // On the server it is the server's answer.
        let _user = rig.lab.answer(agreeable("right"));
        let row = rig.start(rig.spec("remote", port, 80)).await;
        let row = rig.state(&row, "failed").await;
        assert_eq!(row.code, Some("forward-denied"));
        assert!(row.can_start && !row.running);
    }

    #[tokio::test]
    async fn a_dropped_server_is_reconnected_without_questions() {
        let rig = Rig::new().await;
        let user = rig.lab.answer(agreeable("right"));
        let (target, _echo) = echo().await;
        let (local, remote) = (free_port(), free_port());
        let rows = [
            rig.start(rig.spec("local", local, target)).await,
            rig.start(rig.spec("remote", remote, target)).await,
        ];
        for row in &rows {
            rig.state(row, "running").await;
        }
        let mut open = dial(local).await;
        let mut byte = [0];
        open.read_exact(&mut byte).await.unwrap();
        rig.server.drop_connections();
        for row in &rows {
            let row = rig.state(row, "reconnecting").await;
            assert!(row.running && !row.can_start);
            assert_eq!(
                row.detail,
                "The SSH connection was lost. Reconnecting automatically, attempt 1."
            );
        }
        // The old connection ends. The port stays ours, and new ones end at once.
        assert!(silent(open).await);
        assert!(std::net::TcpListener::bind((Ipv4Addr::LOCALHOST, local)).is_err());
        assert!(silent(dial(local).await).await);
        for (row, port) in rows.iter().zip([local, remote]) {
            let row = rig.state(row, "running").await;
            let error = row.traffic.unwrap().last_error;
            assert_eq!(error, Some("The SSH connection was lost."));
            exchange(dial(port).await, b"after the outage").await;
        }
        assert_eq!((rig.server.accepted(), user.asked()), (2, 1));

        // Stopping also ends the wait for the next attempt.
        rig.server.drop_connections();
        rig.state(&rows[0], "reconnecting").await;
        rig.stop(&rows[0]).await;
        rig.state(&rows[0], "stopped").await;
        std::net::TcpListener::bind((Ipv4Addr::LOCALHOST, local)).unwrap();
        rig.state(&rows[1], "running").await;
    }

    #[tokio::test]
    async fn a_server_that_still_holds_the_port_is_asked_again() {
        let rig = Rig::new().await;
        let _user = rig.lab.answer(agreeable("right"));
        let (target, _echo) = echo().await;
        let port = free_port();
        let row = rig.start(rig.spec("remote", port, target)).await;
        rig.state(&row, "running").await;
        rig.server.deny_forwards(true);
        rig.server.drop_connections();
        let denied = |r: &Row| r.detail.contains("refused the forward");
        let waiting = rig.until(&row, "denied", denied).await;
        assert_eq!(waiting.state, "reconnecting");
        rig.server.deny_forwards(false);
        rig.state(&row, "running").await;
        exchange(dial(port).await, b"back").await;
    }

    #[tokio::test]
    async fn reconnecting_stops_where_a_user_has_to_decide() {
        // A one-time code cannot be replayed.
        let server = Server::start(Account::question("Code", "123456")).await;
        let lab = Lab::new(options()).await;
        let host = lab.trusted(&server).await;
        let manager = Manager::new(&lab.db(), true, false).with_engine(lab.engine.clone());
        let rig = Rig {
            server,
            lab,
            manager,
            host,
        };
        let user = rig.lab.answer(agreeable("123456"));
        let row = rig.start(rig.spec("local", free_port(), 80)).await;
        rig.state(&row, "running").await;
        rig.server.drop_connections();
        let stopped = rig.state(&row, "needs-login").await;
        assert!(stopped.can_start && !stopped.running);
        assert_eq!((stopped.code, user.asked()), (Some("auth-needed"), 1));

        // The user starts it again, and then the server's key changes.
        rig.try_start(&row).await.unwrap();
        rig.state(&row, "running").await;
        rig.server.rotate_host_key();
        rig.server.drop_connections();
        let refused = rig.state(&row, "failed").await;
        assert_eq!((refused.code, user.asked()), (Some("host-key-changed"), 2));
        assert!(refused.detail.contains("CHANGED"));
        let keys = refused.host_key.unwrap();
        assert_eq!(keys["offered"]["fingerprint"], rig.server.fingerprint());
        assert_eq!(keys["stored"].as_array().unwrap().len(), 1);
        // Starting again does not get around it and asks nothing.
        rig.try_start(&row).await.unwrap();
        let refused = rig.state(&row, "failed").await;
        assert_eq!(user.asked(), 2);
        assert!(refused.host_key.is_some());
        // Once the old key is gone, its warning is out of date.
        let port = rig.server.port();
        let forgotten = rig.lab.engine.forget_host_key("127.0.0.1", port).await;
        assert_eq!(forgotten.unwrap(), 1);
        let row = rig.row(&row).await;
        assert_eq!(row.state, "failed");
        assert!(row.can_start && row.host_key.is_none() && row.code.is_none());
        assert!(row.detail.contains("removed or changed"));
    }

    #[tokio::test]
    async fn the_first_attempt_reports_its_error_and_does_not_retry() {
        let rig = Rig::new().await;
        let port = free_port();
        let row = rig.start(rig.spec("local", port, 80)).await;
        eventually("the question", || {
            rig.lab.engine.prompts().list().len() == 1
        })
        .await;
        let prompt = rig.lab.engine.prompts().list().remove(0);
        assert!(matches!(prompt.kind, PromptKind::Password { .. }));
        assert_eq!(prompt.purpose, Purpose::Tunnel);
        // Nobody can be served yet.
        assert_eq!(rig.row(&row).await.state, "starting");
        assert!(silent(dial(port).await).await);
        rig.lab
            .engine
            .prompts()
            .answer(&prompt.id, Answer::Cancel)
            .ok()
            .unwrap();
        assert_eq!(rig.state(&row, "failed").await.code, Some("cancelled"));

        let user = rig.lab.answer(agreeable("wrong"));
        rig.try_start(&row).await.unwrap();
        let failed = rig.state(&row, "failed").await;
        assert_eq!((failed.code, user.asked()), (Some("auth-failed"), 3));
        std::net::TcpListener::bind((Ipv4Addr::LOCALHOST, port)).unwrap();
    }

    #[tokio::test]
    async fn stopping_withdraws_a_question_and_an_unanswered_dial() {
        let rig = Rig::new().await;
        let prompts = rig.lab.engine.prompts().clone();
        let port = free_port();
        let row = rig.start(rig.spec("local", port, 80)).await;
        eventually("the question", || prompts.list().len() == 1).await;
        rig.stop(&row).await;
        rig.state(&row, "stopped").await;
        assert!(prompts.list().is_empty());
        std::net::TcpListener::bind((Ipv4Addr::LOCALHOST, port)).unwrap();

        // A server that accepts and never says anything.
        rig.server.freeze();
        let before = rig.server.accepted();
        rig.try_start(&row).await.unwrap();
        eventually("the dial", || rig.server.accepted() > before).await;
        assert_eq!(rig.row(&row).await.state, "starting");
        rig.stop(&row).await;
        timeout(Duration::from_secs(1), rig.state(&row, "stopped"))
            .await
            .unwrap();

        // The same for a runtime that shuts down.
        rig.try_start(&row).await.unwrap();
        timeout(Duration::from_secs(2), rig.manager.shutdown())
            .await
            .unwrap();
        std::net::TcpListener::bind((Ipv4Addr::LOCALHOST, port)).unwrap();
    }

    #[tokio::test]
    async fn a_dead_target_is_a_warning_until_it_answers() {
        let rig = Rig::new().await;
        let _user = rig.lab.answer(agreeable("right"));
        let (target, dynamic) = (free_port(), free_port());
        let ports = [free_port(), free_port()];
        let mut rows = vec![];
        for (kind, port, text) in [
            ("local", ports[0], SshError::TargetUnreachable.message()),
            ("remote", ports[1], TARGET_UNREACHABLE),
        ] {
            let row = rig.start(rig.spec(kind, port, target)).await;
            rig.state(&row, "running").await;
            assert!(silent(dial(port).await).await);
            let warned = rig.until(&row, "warned", |r| r.detail == text).await;
            assert_eq!(warned.state, "running");
            assert_eq!(warned.traffic.unwrap().last_error, Some(text));
            rows.push(row);
        }
        let row = rig.start(rig.spec("dynamic", dynamic, 0)).await;
        rig.state(&row, "running").await;
        let (socket, code) = socks_to(dynamic, &[1, 127, 0, 0, 1], target).await;
        assert_eq!(code, socks::REFUSED);
        assert!(silent(socket).await);
        rig.server.deny_forwards(true);
        let (_, code) = socks_to(dynamic, &[1, 127, 0, 0, 1], target).await;
        assert_eq!(code, socks::FAILED);
        rig.server.deny_forwards(false);

        let listener = TcpListener::bind(("127.0.0.1", target)).await.unwrap();
        for (row, port) in rows.iter().zip(ports) {
            let _socket = dial(port).await;
            listener.accept().await.unwrap();
            let clean = |r: &Row| r.detail.contains("127.0.0.1");
            rig.until(row, "clean", clean).await;
        }
    }

    #[tokio::test]
    async fn the_host_chooses_the_engine_and_a_changed_host_is_refused() {
        let rig = Rig::new().await;
        let engine = &rig.lab.engine;
        let spec = rig.spec("local", free_port(), 80);
        let chosen = builtin(Some(engine.clone()), &spec).await.unwrap();
        assert_eq!(chosen.unwrap().1.host_id.as_ref(), Some(&rig.host.id));
        assert!(builtin(None, &spec).await.unwrap().is_none());
        engine
            .set_preferences(&rig.host.id, AuthPreference::Auto, EngineChoice::System)
            .await
            .unwrap();
        let system = builtin(Some(engine.clone()), &spec).await.unwrap();
        assert!(system.is_none());
        engine
            .set_preferences(&rig.host.id, AuthPreference::Auto, EngineChoice::Builtin)
            .await
            .unwrap();

        // The approved destination is gone when the connection comes back.
        let _user = rig.lab.answer(agreeable("right"));
        let row = rig.start(spec).await;
        rig.state(&row, "running").await;
        let mut draft = rig.server.draft();
        draft.username = "someone-else".into();
        rig.lab
            .store
            .update_host(&rig.host.id, draft)
            .await
            .unwrap();
        rig.server.drop_connections();
        let refused = rig.state(&row, "failed").await;
        assert_eq!(refused.code, Some("host-changed"));
    }

    #[tokio::test]
    async fn output_that_arrived_before_the_channel_closed_is_delivered() {
        let rig = Rig::new().await;
        let _user = rig.lab.answer(agreeable("right"));
        let data: Vec<u8> = (0..60_000_u32).map(|n| (n % 251) as u8).collect();
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let target = Target::saved(&Endpoint::from(&rig.host)).unwrap();
        let ask = Interaction::Ask(Purpose::Tunnel);
        let lease = rig.lab.engine.connect(&target, ask).await.unwrap();
        let peer = listener.local_addr().unwrap();
        let mut stream = lease.direct_tcpip("127.0.0.1", port, peer).await.unwrap();
        let (mut remote, _) = listener.accept().await.unwrap();
        remote.write_all(&data).await.unwrap();
        drop(remote);
        // The server closes the channel after both ends. All output is in the
        // engine's buffer then, and nothing can be sent.
        stream.shutdown().await.unwrap();
        timeout(Duration::from_secs(5), stream.closed())
            .await
            .unwrap();

        let shared = Shared {
            spec: Arc::new(rig.spec("local", 1, port)),
            status: watch::Sender::new(Status::Running),
            traffic: Arc::default(),
        };
        let mut client = dial(port).await;
        let (socket, _) = listener.accept().await.unwrap();
        client.write_all(b"more input").await.unwrap();
        let mut back = vec![];
        let (_, read) = tokio::join!(shared.copy(socket, stream), client.read_to_end(&mut back));
        read.unwrap();
        assert!(back == data, "{} bytes", back.len());
        let traffic = &shared.traffic;
        assert_eq!(traffic.received.load(Relaxed), 60_000);
        assert_eq!(traffic.sent.load(Relaxed), 0);
    }

    #[tokio::test]
    async fn an_early_answer_reaches_a_client_that_keeps_sending() {
        let rig = Rig::new().await;
        let _user = rig.lab.answer(agreeable("right"));
        // Fits the window of the channel, so the server can pass all of it on
        // before the client reads.
        let data: Vec<u8> = (0..1_500_000_u32).map(|n| (n % 251) as u8).collect();
        for kind in ["local", "dynamic"] {
            let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
            let target = listener.local_addr().unwrap().port();
            let port = free_port();
            let row = rig.start(rig.spec(kind, port, target)).await;
            rig.state(&row, "running").await;
            let client = match kind {
                "local" => dial(port).await,
                _ => socks_to(port, &[1, 127, 0, 0, 1], target).await.0,
            };
            let (mut remote, _) = listener.accept().await.unwrap();
            let (mut read, mut write) = client.into_split();
            let sender = tokio::spawn(async move {
                while write.write_all(&[7; 4096]).await.is_ok() {
                    sleep(Duration::from_millis(1)).await;
                }
            });
            remote.write_all(&data).await.unwrap();
            // Time for the server to pass it on. Then close with unread input.
            sleep(Duration::from_millis(500)).await;
            drop(remote);
            sleep(Duration::from_millis(200)).await;
            let mut back = vec![];
            let mut part = vec![0; 32 * 1024];
            loop {
                match read.read(&mut part).await {
                    Ok(0) => break,
                    Ok(count) => back.extend_from_slice(&part[..count]),
                    Err(error) => panic!("{kind}: {error} after {} bytes", back.len()),
                }
                sleep(Duration::from_millis(5)).await;
            }
            assert!(back == data, "{kind}: {} bytes", back.len());
            sender.abort();
            let _ = sender.await;
            let quiet = |r: &Row| r.traffic.as_ref().is_some_and(|t| t.connections == 0);
            rig.until(&row, "quiet", quiet).await;
        }
    }

    #[tokio::test]
    async fn a_closed_channel_frees_its_connection_but_a_half_close_does_not() {
        let rig = Rig::new().await;
        let _user = rig.lab.answer(agreeable("right"));
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let target = listener.local_addr().unwrap().port();
        let port = free_port();
        let row = rig.start(rig.spec("local", port, target)).await;
        rig.state(&row, "running").await;
        let open = |n| move |r: &Row| r.traffic.as_ref().is_some_and(|t| t.connections == n);

        // Only the output ends. The input still arrives, also much later.
        let mut client = dial(port).await;
        let (mut remote, _) = listener.accept().await.unwrap();
        remote.write_all(b"bye").await.unwrap();
        remote.shutdown().await.unwrap();
        let mut back = vec![];
        client.read_to_end(&mut back).await.unwrap();
        assert_eq!(back, b"bye");
        sleep(QUIET + Duration::from_millis(200)).await;
        assert!(open(1)(&rig.row(&row).await));
        client.write_all(b"late").await.unwrap();
        client.shutdown().await.unwrap();
        let mut late = vec![];
        remote.read_to_end(&mut late).await.unwrap();
        assert_eq!(late, b"late");
        rig.until(&row, "quiet", open(0)).await;

        // The target is gone. The client neither sends nor closes.
        let mut client = dial(port).await;
        client.write_all(b"x").await.unwrap();
        let (remote, _) = listener.accept().await.unwrap();
        assert_eq!(remote.peek(&mut [0]).await.unwrap(), 1);
        // With unread input this is a reset, which ends the channel.
        drop(remote);
        rig.until(&row, "freed", open(0)).await;
        assert_eq!(rig.row(&row).await.traffic.unwrap().total, 2);
        assert!(silent(client).await);
    }

    #[tokio::test]
    async fn a_question_dismissed_elsewhere_leaves_the_tunnel_needing_a_login() {
        let server = Server::start(Account::question("Code", "123456")).await;
        let lab = Lab::new(options()).await;
        let host = lab.trusted(&server).await;
        let manager = Manager::new(&lab.db(), true, false).with_engine(lab.engine.clone());
        let rig = Rig {
            server,
            lab,
            manager,
            host,
        };
        let user = rig.lab.answer(agreeable("123456"));
        let row = rig.start(rig.spec("local", free_port(), 80)).await;
        rig.state(&row, "running").await;
        drop(user);
        rig.server.drop_connections();
        rig.state(&row, "reconnecting").await;
        // A terminal asks first, and the tunnel waits for it.
        let engine = rig.lab.engine.clone();
        let target = Target::saved(&Endpoint::from(&rig.host)).unwrap();
        let terminal = tokio::spawn(async move {
            let ask = Interaction::Ask(Purpose::Terminal);
            engine.connect(&target, ask).await.map(drop)
        });
        let prompts = rig.lab.engine.prompts();
        eventually("the question", || prompts.list().len() == 1).await;
        // Longer than the first delay of the tunnel.
        sleep(Duration::from_secs(3)).await;
        assert_eq!(rig.row(&row).await.state, "reconnecting");
        let id = prompts.list().remove(0).id;
        prompts.answer(&id, Answer::Cancel).ok().unwrap();
        assert_eq!(terminal.await.unwrap(), Err(SshError::Cancelled));
        let ended = rig.state(&row, "needs-login").await;
        assert_eq!(ended.code, Some("auth-needed"));
        assert!(ended.can_start && !ended.running);
    }

    #[test]
    fn a_forbidden_port_is_explained() {
        let denied = io::Error::from(ErrorKind::PermissionDenied);
        assert_eq!(
            bind_failure(&denied, 80).contains("administrator"),
            cfg!(unix)
        );
        for port in [1024, 50_000] {
            assert!(bind_failure(&denied, port).contains("reserved or in use"));
        }
    }
}
