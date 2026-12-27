//! An SSH server inside the test process, for every test that needs one. It
//! listens on loopback only and uses generated keys and throwaway directories.
//!
//! ```ignore
//! let server = Server::start(Account::password("right")).await;
//! let lab = Lab::new(options()).await;        // store, engine, temporary directory
//! let host = lab.trusted(&server).await;      // saved host with a trusted host key
//! let _answers = lab.answer(|prompt| ...);    // plays the user
//! ```
use super::{Answer, Engine, Limits, Options, Prompt, PromptKind, Target, hostkey, socket::Socket};
use rs_termix_core::{Host, NewHost, Store};
use russh::{
    Channel, ChannelId, ChannelMsg, ChannelOpenFailure, ChannelReadHalf, ChannelWriteHalf,
    MethodKind, MethodSet, Pty, Sig,
    keys::{Algorithm, PrivateKey, PublicKey, ssh_key::private::Ed25519Keypair},
    server::{self, Auth, ChannelOpenHandle, Msg, Session, VerifiedPublicKey},
};
use russh_sftp::protocol as sftp;
use std::{
    collections::{HashMap, HashSet, VecDeque},
    io,
    path::{Path, PathBuf},
    pin::Pin,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicU16, AtomicUsize, Ordering},
    },
    task::{Context, Poll},
    time::Duration,
};
use tokio::{
    io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt, ReadBuf},
    net::{TcpListener, TcpSocket, TcpStream},
    sync::{mpsc, watch},
    time::{Instant, Sleep},
};

pub(crate) const USER: &str = "tester";

/// With `RS_TERMIX_TEST_SHOTS` set, the window test writes images that must not
/// differ from run to run. Then the n-th server takes this port plus n, and
/// its host keys come from fixed seeds. Both are for tests only.
const SHOTS_PORT: u16 = 47922;
fn shots() -> bool {
    std::env::var_os("RS_TERMIX_TEST_SHOTS").is_some()
}
fn server_key() -> PrivateKey {
    static NEXT: AtomicU16 = AtomicU16::new(1);
    if !shots() {
        return ed25519();
    }
    let seed = [NEXT.fetch_add(1, Ordering::SeqCst) as u8; 32];
    PrivateKey::from(Ed25519Keypair::from_seed(&seed))
}

pub(crate) fn random_key(algorithm: Algorithm) -> PrivateKey {
    PrivateKey::random(&mut russh::keys::key::safe_rng(), algorithm).unwrap()
}
pub(crate) fn ed25519() -> PrivateKey {
    random_key(Algorithm::Ed25519)
}
pub(crate) fn ecdsa() -> PrivateKey {
    random_key(Algorithm::Ecdsa {
        curve: russh::keys::EcdsaCurve::NistP256,
    })
}

/// What the server accepts. Methods without a value are not offered.
#[derive(Clone, Default)]
pub(crate) struct Account {
    pub password: Option<String>,
    pub keys: Vec<PublicKey>,
    /// Label and expected answer of one keyboard-interactive question.
    pub question: Option<(String, String)>,
    /// A key first, then the password.
    pub both: bool,
    /// No sign-in at all.
    pub open: bool,
}
impl Account {
    pub(crate) fn password(value: &str) -> Self {
        Self {
            password: Some(value.into()),
            ..Self::default()
        }
    }
    pub(crate) fn key(key: &PublicKey) -> Self {
        Self {
            keys: vec![key.clone()],
            ..Self::default()
        }
    }
    pub(crate) fn question(label: &str, answer: &str) -> Self {
        Self {
            question: Some((label.into(), answer.into())),
            ..Self::default()
        }
    }
}

/// The outcome of a scripted command.
#[derive(Clone, Debug, Default)]
pub(crate) struct Reply {
    pub stdout: Vec<u8>,
    pub stderr: Vec<u8>,
    pub exit: End,
    /// Read all input first. It is kept in [`Server::inputs`].
    pub stdin: bool,
}
type Pieces = Arc<tokio::sync::Mutex<mpsc::Receiver<Piece>>>;
/// A part of the output of a command that streams.
#[derive(Clone, Debug)]
pub(crate) enum Piece {
    Out(Vec<u8>),
    Err(Vec<u8>),
}
#[derive(Clone, Debug)]
pub(crate) enum End {
    Code(u32),
    Signal(&'static str),
    /// Close the channel without a status.
    Silent,
    /// Send the output and never end.
    Hang,
    /// Send the output and then more, see [`Reply::stream`].
    Stream(Pieces),
}
impl Default for End {
    fn default() -> Self {
        Self::Code(0)
    }
}
impl Reply {
    /// Sends each piece as it comes, and ends with status 0 when the sender is
    /// dropped, or when the client closes the channel. The end of its input is logged as
    /// `eof COMMAND`. With `stdin` that also ends the command, with status 143
    /// like the guard of a remote job. One command takes the pieces.
    pub(crate) fn stream(pieces: mpsc::Receiver<Piece>) -> Self {
        Self {
            exit: End::Stream(Arc::new(tokio::sync::Mutex::new(pieces))),
            ..Self::default()
        }
    }
    pub(crate) fn text(stdout: &str) -> Self {
        Self {
            stdout: stdout.into(),
            ..Self::default()
        }
    }
    pub(crate) fn fail(code: u32, stderr: &str) -> Self {
        Self {
            stderr: stderr.into(),
            exit: End::Code(code),
            ..Self::default()
        }
    }
}
type Script = Arc<dyn Fn(&str) -> Reply + Send + Sync>;
type InputScript = Arc<dyn Fn(&str, &[u8]) -> Reply + Send + Sync>;

/// Round trips of one connection: the longest chain in which each request can
/// have waited for the answer to the one before.
#[derive(Default)]
struct Rounds {
    /// The longest chain whose last answer can have reached the client.
    heard: usize,
    /// Answers that were sent a moment ago, with their chains.
    sent: Vec<(Instant, usize)>,
    longest: usize,
}
#[derive(Clone)]
struct Trips {
    state: Arc<State>,
    rounds: Arc<Mutex<Rounds>>,
}
impl Trips {
    /// A request that the client waits for. Give the result to `answer`.
    fn request(&self) -> usize {
        let latency = *self.state.latency.lock().unwrap();
        let now = Instant::now();
        let mut rounds = self.rounds.lock().unwrap();
        let rounds = &mut *rounds;
        rounds.sent.retain(|(at, chain)| {
            let heard = *at + latency <= now;
            if heard {
                rounds.heard = rounds.heard.max(*chain);
            }
            !heard
        });
        let chain = rounds.heard + 1;
        rounds.longest = rounds.longest.max(chain);
        chain
    }
    /// Call it before the answer goes out.
    fn answer(&self, chain: usize) {
        let sent = (Instant::now(), chain);
        self.rounds.lock().unwrap().sent.push(sent);
    }
}

/// Controls and counters of the SFTP subsystem.
#[derive(Default)]
struct Sftp {
    delay: Mutex<Duration>,
    requests: AtomicUsize,
    outstanding_max: AtomicUsize,
    /// File data that may still be written.
    room: Mutex<Option<u64>>,
    /// File data until every connection is cut.
    fuse: Mutex<Option<u64>>,
    /// Folder and name.
    raw: Mutex<Vec<(PathBuf, Vec<u8>)>>,
    /// What REALPATH "." says instead of "/".
    home: Mutex<Option<String>>,
    /// Cut every connection instead of answering the next RENAME.
    lose_rename: AtomicBool,
}

struct State {
    account: Mutex<Account>,
    keys: Mutex<Vec<PrivateKey>>,
    script: Mutex<Script>,
    log: Mutex<Vec<String>>,
    inputs: Mutex<Vec<(String, Vec<u8>)>>,
    accepted: AtomicUsize,
    live: AtomicUsize,
    sessions: AtomicUsize,
    blocking: AtomicBool,
    no_sftp: AtomicBool,
    max_attempts: AtomicUsize,
    deny_forwards: AtomicBool,
    forward_delay: Mutex<Duration>,
    hold_passwords: watch::Sender<bool>,
    frozen: AtomicBool,
    grace: Mutex<Option<Duration>>,
    epoch: watch::Sender<u64>,
    input_script: Mutex<Option<InputScript>>,
    latency: Mutex<Duration>,
    /// By connection, in the order they were accepted.
    rounds: Mutex<Vec<Arc<Mutex<Rounds>>>>,
    sftp: Sftp,
    root: tempfile::TempDir,
}
impl State {
    /// Account for file data. False if it must not be moved.
    fn moved(&self, bytes: usize) -> bool {
        let mut fuse = self.sftp.fuse.lock().unwrap();
        match fuse.map(|left| left.checked_sub(bytes as u64)) {
            Some(None) => {
                *fuse = None;
                self.epoch.send_modify(|n| *n += 1);
                false
            }
            Some(left) => {
                *fuse = left;
                true
            }
            None => true,
        }
    }
    fn fits(&self, bytes: usize) -> bool {
        let mut room = self.sftp.room.lock().unwrap();
        match room.map(|left| left.checked_sub(bytes as u64)) {
            Some(None) => false,
            Some(left) => {
                *room = left;
                true
            }
            None => true,
        }
    }
    fn note(&self, text: impl Into<String>) {
        self.log.lock().unwrap().push(text.into());
    }
}

pub(crate) struct Server {
    port: u16,
    state: Arc<State>,
    accept: tokio::task::JoinHandle<()>,
}
impl Drop for Server {
    fn drop(&mut self) {
        self.accept.abort();
        self.drop_connections();
    }
}
impl Server {
    pub(crate) async fn start(account: Account) -> Self {
        Self::listen(account, TcpSocket::new_v4().unwrap())
    }
    /// With small socket buffers, which fill up long before a channel window.
    pub(crate) async fn narrow(account: Account) -> Self {
        let socket = TcpSocket::new_v4().unwrap();
        // Accepted connections inherit both.
        socket.set_recv_buffer_size(128 * 1024).unwrap();
        socket.set_send_buffer_size(128 * 1024).unwrap();
        Self::listen(account, socket)
    }
    fn listen(account: Account, socket: TcpSocket) -> Self {
        static NEXT: AtomicU16 = AtomicU16::new(SHOTS_PORT);
        let wanted = if shots() {
            // An earlier run may have left connections on the port behind.
            socket.set_reuseaddr(true).unwrap();
            NEXT.fetch_add(1, Ordering::SeqCst)
        } else {
            0
        };
        let taken = format!("port {wanted} for the test images is not free");
        socket.bind(([127, 0, 0, 1], wanted).into()).expect(&taken);
        let listener = socket.listen(1024).expect(&taken);
        let port = listener.local_addr().unwrap().port();
        let state = Arc::new(State {
            account: Mutex::new(account),
            keys: Mutex::new(vec![server_key()]),
            script: Mutex::new(Arc::new(|_| Reply::fail(127, "command not found\n"))),
            log: Default::default(),
            inputs: Default::default(),
            accepted: Default::default(),
            live: Default::default(),
            sessions: AtomicUsize::new(10),
            blocking: Default::default(),
            no_sftp: Default::default(),
            max_attempts: AtomicUsize::new(20),
            deny_forwards: Default::default(),
            forward_delay: Default::default(),
            hold_passwords: watch::Sender::new(false),
            frozen: Default::default(),
            grace: Default::default(),
            epoch: watch::Sender::new(0),
            input_script: Default::default(),
            latency: Default::default(),
            rounds: Default::default(),
            sftp: Default::default(),
            root: tempfile::tempdir().unwrap(),
        });
        let shared = state.clone();
        let accept = tokio::spawn(async move {
            while let Ok((stream, _)) = listener.accept().await {
                shared.accepted.fetch_add(1, Ordering::SeqCst);
                let rounds = Arc::new(Mutex::new(Rounds::default()));
                shared.rounds.lock().unwrap().push(rounds.clone());
                let trips = Trips {
                    state: shared.clone(),
                    rounds,
                };
                tokio::spawn(serve(shared.clone(), stream, trips));
            }
        });
        Self {
            port,
            state,
            accept,
        }
    }

    pub(crate) fn port(&self) -> u16 {
        self.port
    }
    pub(crate) fn draft(&self) -> NewHost {
        NewHost {
            name: "Synthetic".into(),
            address: "127.0.0.1".into(),
            port: self.port,
            username: USER.into(),
            folder: String::new(),
            tags: vec![],
            pinned: false,
        }
    }
    /// Quick Connect, not a saved host.
    pub(crate) fn target(&self) -> Target {
        Target {
            host_id: None,
            address: "127.0.0.1".into(),
            port: self.port,
            username: USER.into(),
        }
    }
    pub(crate) fn host_key(&self) -> PublicKey {
        self.state.keys.lock().unwrap()[0].public_key().clone()
    }
    pub(crate) fn fingerprint(&self) -> String {
        hostkey::fingerprint(&self.host_key())
    }

    // Controls

    pub(crate) fn set_account(&self, account: Account) {
        *self.state.account.lock().unwrap() = account;
    }
    /// Answers commands other than `cat` and `flood`.
    pub(crate) fn on_exec(&self, script: impl Fn(&str) -> Reply + Send + Sync + 'static) {
        *self.state.script.lock().unwrap() = Arc::new(script);
    }
    /// Replaces the answer to commands whose [`Reply`] reads its input, once
    /// that input is complete. For fixed commands such as `/bin/sh -s`, where
    /// only the input tells what is run.
    pub(crate) fn on_input(&self, script: impl Fn(&str, &[u8]) -> Reply + Send + Sync + 'static) {
        *self.state.input_script.lock().unwrap() = Some(Arc::new(script));
    }
    /// Everything that clients send arrives this much later, also on existing
    /// connections, so each round trip takes this long. It does not reduce what
    /// is in flight.
    pub(crate) fn latency(&self, latency: Duration) {
        *self.state.latency.lock().unwrap() = latency;
    }
    /// Cut every connection without a goodbye. New ones are accepted.
    pub(crate) fn drop_connections(&self) {
        self.state.epoch.send_modify(|n| *n += 1);
    }
    /// Existing and new connections stay open and never answer again.
    pub(crate) fn freeze(&self) {
        self.state.frozen.store(true, Ordering::SeqCst);
    }
    /// New connections do not read while they write, like some real servers.
    pub(crate) fn block_on_writes(&self) {
        self.state.blocking.store(true, Ordering::SeqCst);
    }
    /// Refuse the subsystem, not the session.
    pub(crate) fn deny_sftp(&self) {
        self.state.no_sftp.store(true, Ordering::SeqCst);
    }
    /// Answer each SFTP request this much later. Requests that are sent
    /// together are answered together, as over a slow network.
    pub(crate) fn delay_sftp(&self, delay: Duration) {
        *self.state.sftp.delay.lock().unwrap() = delay;
    }
    /// The home folder that SFTP reports.
    pub(crate) fn set_home(&self, path: &str) {
        *self.state.sftp.home.lock().unwrap() = Some(path.into());
    }
    /// Carry out the next SFTP rename, then cut every connection before its
    /// reply leaves.
    pub(crate) fn lose_rename_reply(&self) {
        self.state.sftp.lose_rename.store(true, Ordering::SeqCst);
    }
    /// After this much file data, counted from now, refuse every SFTP write that
    /// does not fit, like a full disk.
    pub(crate) fn fail_after_bytes(&self, n: u64) {
        *self.state.sftp.room.lock().unwrap() = Some(n);
    }
    /// Cut every connection, once, instead of the SFTP read or write that would
    /// bring the file data above this much, counted from now. New connections
    /// are accepted, so a clean-up can be tested.
    pub(crate) fn cut_after_bytes(&self, n: u64) {
        *self.state.sftp.fuse.lock().unwrap() = Some(n);
    }
    /// SFTP listings of this folder end with an empty file of this name, which
    /// can be any bytes. There is no such file on the disk.
    pub(crate) fn add_raw_name(&self, folder: &str, name: &[u8]) {
        let folder = self.root().join(folder.trim_matches('/'));
        let mut raw = self.state.sftp.raw.lock().unwrap();
        raw.push((folder, name.to_vec()));
    }
    pub(crate) fn rotate_host_key(&self) {
        self.set_host_keys(vec![server_key()]);
    }
    pub(crate) fn set_host_keys(&self, keys: Vec<PrivateKey>) {
        *self.state.keys.lock().unwrap() = keys;
    }
    /// Sessions for each connection, like the OpenSSH option.
    pub(crate) fn max_sessions(&self, n: usize) {
        self.state.sessions.store(n, Ordering::SeqCst);
    }
    /// Failed attempts before new connections are cut.
    pub(crate) fn max_attempts(&self, n: usize) {
        self.state.max_attempts.store(n, Ordering::SeqCst);
    }
    /// Cut the next connection if it has not signed in after this time.
    pub(crate) fn login_grace(&self, limit: Duration) {
        *self.state.grace.lock().unwrap() = Some(limit);
    }
    pub(crate) fn deny_forwards(&self, deny: bool) {
        self.state.deny_forwards.store(deny, Ordering::SeqCst);
    }
    /// Answer requests for a remote forward this much after granting them.
    pub(crate) fn delay_forwards(&self, delay: Duration) {
        *self.state.forward_delay.lock().unwrap() = delay;
    }
    /// While true, a password is judged and logged but not answered.
    pub(crate) fn hold_passwords(&self, hold: bool) {
        self.state.hold_passwords.send_replace(hold);
    }

    // Observations

    /// Connections accepted so far.
    pub(crate) fn accepted(&self) -> usize {
        self.state.accepted.load(Ordering::SeqCst)
    }
    /// Connections open right now.
    pub(crate) fn live(&self) -> usize {
        self.state.live.load(Ordering::SeqCst)
    }
    /// What happened: `none`, `password ok`, `password no`, `key ok`, `key no`,
    /// `answer ok`, `answer no`, `pty TERM COLSxROWS`, `resize COLSxROWS`,
    /// `shell`, `exec COMMAND`, `sftp`, `close`, `forward PORT`, `cancel PORT`,
    /// `eof COMMAND` for commands that stream, and `fifo` when SFTP opened one,
    /// which blocks that session for good.
    pub(crate) fn log(&self) -> Vec<String> {
        self.state.log.lock().unwrap().clone()
    }
    pub(crate) fn count(&self, entry: &str) -> usize {
        self.log().iter().filter(|e| *e == entry).count()
    }
    /// Input of commands that read it, by command.
    pub(crate) fn inputs(&self) -> Vec<(String, Vec<u8>)> {
        self.state.inputs.lock().unwrap().clone()
    }
    /// Round trips after the sign-in, for each connection in the order they were
    /// accepted: channels, their requests, forwards, the end of input that a
    /// command waits for, and SFTP requests. Requests that overlap count once if
    /// [`Server::latency`], or for SFTP `delay_sftp`, is longer than it takes to
    /// send them. Without either the number is an upper bound.
    pub(crate) fn round_trips(&self) -> Vec<usize> {
        let rounds = self.state.rounds.lock().unwrap();
        rounds.iter().map(|r| r.lock().unwrap().longest).collect()
    }
    /// SFTP requests received so far, without the greeting.
    pub(crate) fn requests(&self) -> usize {
        self.state.sftp.requests.load(Ordering::SeqCst)
    }
    /// The most requests of one SFTP session that were unanswered at a time.
    pub(crate) fn outstanding_max(&self) -> usize {
        self.state.sftp.outstanding_max.load(Ordering::SeqCst)
    }
    /// The directory that SFTP shows as `/`.
    pub(crate) fn root(&self) -> &Path {
        self.state.root.path()
    }
}

/// Poll until `done`, for effects that arrive over the network.
pub(crate) async fn eventually(what: &str, done: impl Fn() -> bool) {
    for _ in 0..500 {
        if done() {
            return;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    panic!("timed out waiting for: {what}");
}

/// A catalog and an engine in a temporary directory.
pub(crate) struct Lab {
    pub dir: tempfile::TempDir,
    pub store: Store,
    pub engine: Engine,
}
/// No home directory, no agent, and limits short enough to test.
pub(crate) fn options() -> Options {
    Options {
        limits: Limits {
            dial: Duration::from_secs(5),
            handshake: Duration::from_secs(10),
            auth_step: Duration::from_secs(10),
            prompt: Duration::from_secs(10),
            keepalive: Duration::from_secs(5),
            keepalive_max: 2,
            idle: Duration::from_secs(30),
            channel_open: Duration::from_secs(10),
        },
        ..Options::default()
    }
}
impl Lab {
    pub(crate) async fn new(options: Options) -> Self {
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("lab.db");
        let store = Store::open(&db).await.unwrap();
        let engine = Engine::with_options(store.clone(), &db, options);
        Self { dir, store, engine }
    }
    pub(crate) fn db(&self) -> PathBuf {
        self.dir.path().join("lab.db")
    }
    pub(crate) async fn trust(&self, server: &Server) {
        let key = server.host_key();
        self.store
            .trust_host_key(
                "127.0.0.1",
                server.port(),
                &hostkey::name(&key.algorithm()),
                &hostkey::line(&key).unwrap(),
            )
            .await
            .unwrap();
    }
    pub(crate) async fn trusted(&self, server: &Server) -> Host {
        self.trust(server).await;
        self.store.add_host(server.draft()).await.unwrap()
    }
    /// Plays the user until dropped. Questions answered with None stay open.
    pub(crate) fn answer(
        &self,
        mut user: impl FnMut(&Prompt) -> Option<Answer> + Send + 'static,
    ) -> User {
        let prompts = self.engine.prompts().clone();
        let mut changed = prompts.subscribe();
        let asked = Arc::new(AtomicUsize::new(0));
        let count = asked.clone();
        let task = tokio::spawn(async move {
            let mut seen = HashSet::new();
            loop {
                for prompt in prompts.list() {
                    if !seen.insert(prompt.id.clone()) {
                        continue;
                    }
                    count.fetch_add(1, Ordering::SeqCst);
                    if let Some(answer) = user(&prompt) {
                        let _ = prompts.answer(&prompt.id, answer);
                    }
                }
                if changed.changed().await.is_err() {
                    return;
                }
            }
        });
        User { task, asked }
    }
}
pub(crate) struct User {
    task: tokio::task::JoinHandle<()>,
    asked: Arc<AtomicUsize>,
}
impl User {
    /// Questions seen so far.
    pub(crate) fn asked(&self) -> usize {
        self.asked.load(Ordering::SeqCst)
    }
}
impl Drop for User {
    fn drop(&mut self) {
        self.task.abort();
    }
}
pub(crate) fn secret(value: &str, remember: bool) -> Answer {
    Answer::Secret {
        value: value.into(),
        remember,
    }
}
/// Trusts every key and types the same password or answer everywhere.
pub(crate) fn agreeable(value: &'static str) -> impl FnMut(&Prompt) -> Option<Answer> {
    move |prompt| {
        Some(match &prompt.kind {
            PromptKind::HostKey { .. } => Answer::Trust,
            PromptKind::Interactive { fields, .. } => Answer::Fields {
                values: fields.iter().map(|_| value.into()).collect(),
            },
            _ => secret(value, false),
        })
    }
}

// The server

/// The socket with the controls applied below the protocol.
struct Wire {
    inner: TcpStream,
    state: Arc<State>,
    cut: Pin<Box<dyn Future<Output = ()> + Send>>,
    ended: bool,
    /// What has arrived but is still held back. Empty data is the end.
    late: VecDeque<(Instant, Vec<u8>)>,
    /// Nothing more to read below `late`.
    finished: bool,
    wait: Option<Pin<Box<Sleep>>>,
}
/// Held back at most, as a slow network would.
const LATE: usize = 1024;
impl Wire {
    fn poll_late(
        &mut self,
        cx: &mut Context<'_>,
        latency: Duration,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        // Always up to date, so that each piece gets its time of arrival.
        while !self.finished && self.late.len() < LATE {
            let mut data = vec![0; 32768];
            let mut read = ReadBuf::new(&mut data);
            match Pin::new(&mut self.inner).poll_read(cx, &mut read) {
                Poll::Pending => break,
                Poll::Ready(result) => result?,
            }
            let length = read.filled().len();
            data.truncate(length);
            self.finished = length == 0;
            self.late.push_back((Instant::now() + latency, data));
        }
        loop {
            let Some((due, data)) = self.late.front_mut() else {
                // The end was delivered before, or the socket wakes us.
                return match self.finished {
                    true => Poll::Ready(Ok(())),
                    false => Poll::Pending,
                };
            };
            if *due <= Instant::now() {
                let length = data.len().min(buf.remaining());
                buf.put_slice(&data[..length]);
                data.drain(..length);
                if data.is_empty() {
                    self.late.pop_front();
                }
                self.wait = None;
                return Poll::Ready(Ok(()));
            }
            let due = *due;
            let wait = self
                .wait
                .get_or_insert_with(|| Box::pin(tokio::time::sleep_until(due)));
            std::task::ready!(wait.as_mut().poll(cx));
            self.wait = None;
        }
    }
    fn check(&mut self, cx: &mut Context<'_>) -> Option<io::Error> {
        self.ended = self.ended || self.cut.as_mut().poll(cx).is_ready();
        self.ended.then(|| io::ErrorKind::ConnectionReset.into())
    }
    fn frozen(&self) -> bool {
        self.state.frozen.load(Ordering::SeqCst)
    }
}
impl AsyncRead for Wire {
    fn poll_read(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        if let Some(error) = self.check(cx) {
            return Poll::Ready(Err(error));
        }
        if self.frozen() {
            return Poll::Pending;
        }
        let latency = *self.state.latency.lock().unwrap();
        if !latency.is_zero() || !self.late.is_empty() || self.finished {
            return self.poll_late(cx, latency, buf);
        }
        Pin::new(&mut self.inner).poll_read(cx, buf)
    }
}
impl AsyncWrite for Wire {
    fn poll_write(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &[u8],
    ) -> Poll<io::Result<usize>> {
        if let Some(error) = self.check(cx) {
            return Poll::Ready(Err(error));
        }
        if self.frozen() {
            return Poll::Pending;
        }
        Pin::new(&mut self.inner).poll_write(cx, buf)
    }
    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.inner).poll_flush(cx)
    }
    fn poll_shutdown(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.inner).poll_shutdown(cx)
    }
}

async fn serve(state: Arc<State>, stream: TcpStream, trips: Trips) {
    let mut config = server::Config::default();
    config.keys = state.keys.lock().unwrap().clone();
    config.auth_rejection_time = Duration::ZERO;
    config.auth_rejection_time_initial = Some(Duration::ZERO);
    config.max_auth_attempts = state.max_attempts.load(Ordering::SeqCst);
    config.nodelay = true;
    let mut epoch = state.epoch.subscribe();
    let grace = state.grace.lock().unwrap().take();
    let signed_in = Arc::new(AtomicBool::new(false));
    let waiting = signed_in.clone();
    let cut = async move {
        let late = async {
            match grace {
                Some(limit) => tokio::time::sleep(limit).await,
                None => std::future::pending().await,
            }
            if waiting.load(Ordering::SeqCst) {
                std::future::pending::<()>().await;
            }
        };
        tokio::select! {
            _ = epoch.changed() => {}
            _ = late => {}
        }
    };
    let wire = Wire {
        inner: stream,
        state: state.clone(),
        cut: Box::pin(cut),
        ended: false,
        late: VecDeque::new(),
        finished: false,
        wait: None,
    };
    let handler = Handler {
        state: state.clone(),
        trips,
        channels: HashMap::new(),
        open: Default::default(),
        sessions: Default::default(),
        forwards: HashMap::new(),
        keyed: false,
        signed_in,
    };
    state.live.fetch_add(1, Ordering::SeqCst);
    if state.blocking.load(Ordering::SeqCst) {
        run(config, wire, handler).await;
    } else {
        // russh serves like it connects, see `socket.rs`.
        let (_open, kill) = tokio::sync::oneshot::channel();
        let hour = Duration::from_secs(3600);
        let wire = Socket::new(wire, Default::default(), kill, hour);
        run(config, wire, handler).await;
    }
    state.live.fetch_sub(1, Ordering::SeqCst);
}
async fn run<S>(config: server::Config, stream: S, handler: Handler)
where
    S: AsyncRead + AsyncWrite + Unpin + Send + 'static,
{
    if let Ok(session) = server::run_stream(Arc::new(config), stream, handler).await {
        let _ = session.await;
    }
}

struct Handler {
    state: Arc<State>,
    trips: Trips,
    channels: HashMap<ChannelId, Channel<Msg>>,
    open: Sessions,
    sessions: HashSet<ChannelId>,
    forwards: HashMap<u32, tokio::task::AbortHandle>,
    /// The key of an account that wants two methods was accepted.
    keyed: bool,
    signed_in: Arc<AtomicBool>,
}
impl Drop for Handler {
    fn drop(&mut self) {
        for listener in self.forwards.values() {
            listener.abort();
        }
    }
}
impl Handler {
    fn account(&self) -> Account {
        self.state.account.lock().unwrap().clone()
    }
    /// russh would remove the rejected method from the list. OpenSSH does not.
    fn reject(&self, partial: bool) -> Auth {
        let account = self.account();
        let mut methods = MethodSet::empty();
        let keyed = self.keyed || partial;
        if !account.keys.is_empty() && !(account.both && keyed) {
            methods.push(MethodKind::PublicKey);
        }
        if account.password.is_some() && (!account.both || keyed) {
            methods.push(MethodKind::Password);
        }
        if account.question.is_some() {
            methods.push(MethodKind::KeyboardInteractive);
        }
        Auth::Reject {
            proceed_with_methods: Some(methods),
            partial_success: partial,
        }
    }
    fn running(&self, id: ChannelId) -> Running {
        Running {
            id,
            open: self.open.clone(),
        }
    }
    fn judge(&self, what: &str, accepted: bool) -> Auth {
        let result = if accepted { "ok" } else { "no" };
        self.state.note(format!("{what} {result}"));
        if accepted {
            self.signed_in.store(true, Ordering::SeqCst);
            return Auth::Accept;
        }
        self.reject(false)
    }
}

/// The sessions that count. One ends when the client closes it or, like with
/// OpenSSH, when the server does.
type Sessions = Arc<Mutex<HashSet<ChannelId>>>;
struct Running {
    id: ChannelId,
    open: Sessions,
}
impl Drop for Running {
    fn drop(&mut self) {
        self.open.lock().unwrap().remove(&self.id);
    }
}

/// Reads until the client sends EOF or closes.
async fn input(read: &mut ChannelReadHalf) -> Vec<u8> {
    let mut data = vec![];
    let _ = read.make_reader().read_to_end(&mut data).await;
    data
}
async fn finish(
    write: &ChannelWriteHalf<Msg>,
    handle: &server::Handle,
    end: End,
    running: Running,
) {
    let _ = write.eof().await;
    match end {
        End::Code(code) => {
            let _ = write.exit_status(code).await;
        }
        End::Signal(name) => {
            let signal = Sig::Custom(name.into());
            let _ = handle
                .exit_signal_request(write.id(), signal, false, "".into(), "".into())
                .await;
        }
        End::Silent => {}
        // `command` has replaced the latter.
        End::Hang | End::Stream(_) => std::future::pending().await,
    }
    // The client can open the next one as soon as it hears of the end.
    drop(running);
    let _ = write.close().await;
}
async fn command(
    state: Arc<State>,
    channel: Channel<Msg>,
    handle: server::Handle,
    line: String,
    running: Running,
    trips: Trips,
) {
    let (mut read, write) = channel.split();
    match line.as_str() {
        "cat" => {
            let mut out = write.make_writer();
            let _ = tokio::io::copy(&mut read.make_reader(), &mut out).await;
            return finish(&write, &handle, End::Code(0), running).await;
        }
        // More than any window, in 20 MiB.
        "flood" => {
            let block = vec![7; 32768];
            for _ in 0..640 {
                if write.data_bytes(block.clone()).await.is_err() {
                    return;
                }
            }
            return finish(&write, &handle, End::Code(0), running).await;
        }
        _ => {}
    }
    let script = state.script.lock().unwrap().clone();
    let mut reply = script(&line);
    if reply.stdin && !matches!(reply.exit, End::Stream(_)) {
        let data = input(&mut read).await;
        trips.answer(trips.request());
        let script = state.input_script.lock().unwrap().clone();
        if let Some(script) = script {
            reply = script(&line, &data);
        }
        state.inputs.lock().unwrap().push((line.clone(), data));
    }
    if !reply.stdout.is_empty() {
        let _ = write.data_bytes(reply.stdout).await;
    }
    if !reply.stderr.is_empty() {
        let _ = write.extended_data_bytes(1, reply.stderr).await;
    }
    if let End::Stream(pieces) = &reply.exit {
        let ended = stream(&state, &mut read, &write, &line, pieces, reply.stdin).await;
        reply.exit = match ended {
            Streamed::Done => End::Code(0),
            Streamed::Stopped => End::Code(143),
            Streamed::Closed => return,
        };
    }
    finish(&write, &handle, reply.exit, running).await;
}
enum Streamed {
    Done,
    /// By the end of the input.
    Stopped,
    Closed,
}
async fn stream(
    state: &State,
    read: &mut ChannelReadHalf,
    write: &ChannelWriteHalf<Msg>,
    line: &str,
    pieces: &tokio::sync::Mutex<mpsc::Receiver<Piece>>,
    guarded: bool,
) -> Streamed {
    let mut pieces = pieces.lock().await;
    let mut data = vec![];
    loop {
        let piece = tokio::select! {
            piece = pieces.recv() => piece,
            message = read.wait() => match message {
                Some(ChannelMsg::Data { data: more }) => {
                    data.extend_from_slice(&more);
                    continue;
                }
                Some(ChannelMsg::Eof) => {
                    state.note(format!("eof {line}"));
                    let data = std::mem::take(&mut data);
                    state.inputs.lock().unwrap().push((line.into(), data));
                    if guarded {
                        return Streamed::Stopped;
                    }
                    continue;
                }
                Some(ChannelMsg::Close) | None => return Streamed::Closed,
                Some(_) => continue,
            },
        };
        let sent = match piece {
            Some(Piece::Out(data)) => write.data_bytes(data).await,
            Some(Piece::Err(data)) => write.extended_data_bytes(1, data).await,
            None => return Streamed::Done,
        };
        if sent.is_err() {
            return Streamed::Closed;
        }
    }
}
/// Echoes everything. Ctrl-D ends it with status 0.
async fn shell(channel: Channel<Msg>, handle: server::Handle, running: Running) {
    let (mut read, write) = channel.split();
    let mut buffer = vec![0; 4096];
    // One reader throughout: it keeps the rest of a longer message.
    let mut input = read.make_reader();
    loop {
        let read = input.read(&mut buffer).await;
        let Ok(n @ 1..) = read else {
            break;
        };
        if buffer[..n].contains(&4) {
            break;
        }
        if write.data_bytes(buffer[..n].to_vec()).await.is_err() {
            return;
        }
    }
    finish(&write, &handle, End::Code(0), running).await;
}

impl server::Handler for Handler {
    type Error = russh::Error;

    async fn auth_none(&mut self, user: &str) -> Result<Auth, Self::Error> {
        self.state.note("none");
        if self.account().open && user == USER {
            self.signed_in.store(true, Ordering::SeqCst);
            return Ok(Auth::Accept);
        }
        Ok(self.reject(false))
    }
    async fn auth_password(&mut self, user: &str, password: &str) -> Result<Auth, Self::Error> {
        let account = self.account();
        let ready = !account.both || self.keyed;
        let right = account.password.as_deref() == Some(password);
        let answer = self.judge("password", user == USER && ready && right);
        let mut held = self.state.hold_passwords.subscribe();
        let _ = held.wait_for(|held| !*held).await;
        Ok(answer)
    }
    async fn auth_publickey(
        &mut self,
        user: &str,
        key: VerifiedPublicKey<'_>,
    ) -> Result<Auth, Self::Error> {
        let account = self.account();
        let known = account
            .keys
            .iter()
            .any(|k| k.key_data() == key.public_key.key_data());
        if account.both && known && user == USER {
            self.state.note("key ok");
            let next = self.reject(true);
            self.keyed = true;
            return Ok(next);
        }
        Ok(self.judge("key", known && user == USER))
    }
    async fn auth_publickey_offered(
        &mut self,
        _: &str,
        offer: server::PublicKeyOffer<'_>,
    ) -> Result<Auth, Self::Error> {
        let known = self
            .account()
            .keys
            .iter()
            .any(|k| k.key_data() == offer.public_key.key_data());
        if known {
            return Ok(Auth::Accept);
        }
        self.state.note("key no");
        Ok(self.reject(false))
    }
    async fn auth_keyboard_interactive<'a>(
        &'a mut self,
        user: &str,
        _: &str,
        response: Option<server::Response<'a>>,
    ) -> Result<Auth, Self::Error> {
        let Some((label, answer)) = self.account().question else {
            return Ok(self.reject(false));
        };
        let Some(mut response) = response else {
            return Ok(Auth::Partial {
                name: "Synthetic\u{202e} server".into(),
                instructions: "First line\nsecond line".into(),
                prompts: vec![(label.into(), false)].into(),
            });
        };
        let right = response.next().is_some_and(|r| r[..] == *answer.as_bytes());
        Ok(self.judge("answer", right && user == USER))
    }

    async fn channel_open_session(
        &mut self,
        channel: Channel<Msg>,
        reply: ChannelOpenHandle,
        _: &mut Session,
    ) -> Result<(), Self::Error> {
        self.trips.answer(self.trips.request());
        if self.open.lock().unwrap().len() >= self.state.sessions.load(Ordering::SeqCst) {
            reply.reject(ChannelOpenFailure::ResourceShortage).await;
            return Ok(());
        }
        self.open.lock().unwrap().insert(channel.id());
        self.sessions.insert(channel.id());
        self.channels.insert(channel.id(), channel);
        reply.accept().await;
        Ok(())
    }
    async fn channel_close(&mut self, id: ChannelId, _: &mut Session) -> Result<(), Self::Error> {
        self.open.lock().unwrap().remove(&id);
        // Not for forwards. Never called for the answer to our own close.
        if self.sessions.remove(&id) {
            self.state.note("close");
        }
        self.channels.remove(&id);
        Ok(())
    }
    async fn pty_request(
        &mut self,
        id: ChannelId,
        term: &str,
        cols: u32,
        rows: u32,
        _: u32,
        _: u32,
        _: &[(Pty, u32)],
        session: &mut Session,
    ) -> Result<(), Self::Error> {
        self.trips.answer(self.trips.request());
        self.state.note(format!("pty {term} {cols}x{rows}"));
        session.channel_success(id)
    }
    async fn window_change_request(
        &mut self,
        _: ChannelId,
        cols: u32,
        rows: u32,
        _: u32,
        _: u32,
        _: &mut Session,
    ) -> Result<(), Self::Error> {
        self.state.note(format!("resize {cols}x{rows}"));
        Ok(())
    }
    async fn shell_request(
        &mut self,
        id: ChannelId,
        session: &mut Session,
    ) -> Result<(), Self::Error> {
        self.trips.answer(self.trips.request());
        let Some(channel) = self.channels.remove(&id) else {
            return session.channel_failure(id);
        };
        self.state.note("shell");
        session.channel_success(id)?;
        tokio::spawn(shell(channel, session.handle(), self.running(id)));
        Ok(())
    }
    async fn exec_request(
        &mut self,
        id: ChannelId,
        line: &[u8],
        session: &mut Session,
    ) -> Result<(), Self::Error> {
        self.trips.answer(self.trips.request());
        let line = String::from_utf8_lossy(line).into_owned();
        let Some(channel) = self.channels.remove(&id) else {
            return session.channel_failure(id);
        };
        self.state.note(format!("exec {line}"));
        session.channel_success(id)?;
        let (state, handle) = (self.state.clone(), session.handle());
        let (running, trips) = (self.running(id), self.trips.clone());
        tokio::spawn(command(state, channel, handle, line, running, trips));
        Ok(())
    }
    async fn subsystem_request(
        &mut self,
        id: ChannelId,
        name: &str,
        session: &mut Session,
    ) -> Result<(), Self::Error> {
        self.trips.answer(self.trips.request());
        let channel = self
            .channels
            .remove(&id)
            .filter(|_| name == "sftp" && !self.state.no_sftp.load(Ordering::SeqCst));
        let Some(channel) = channel else {
            return session.channel_failure(id);
        };
        self.state.note("sftp");
        session.channel_success(id)?;
        let files = Files {
            root: self.state.root.path().to_owned(),
            state: self.state.clone(),
            raw: Default::default(),
            next: 0,
            open: HashMap::new(),
            _running: self.running(id),
        };
        tokio::spawn(relay(channel, files, self.trips.clone()));
        Ok(())
    }

    async fn channel_open_direct_tcpip(
        &mut self,
        channel: Channel<Msg>,
        host: &str,
        port: u32,
        _: &str,
        _: u32,
        reply: ChannelOpenHandle,
        _: &mut Session,
    ) -> Result<(), Self::Error> {
        let chain = self.trips.request();
        if self.state.deny_forwards.load(Ordering::SeqCst) {
            self.trips.answer(chain);
            reply
                .reject(ChannelOpenFailure::AdministrativelyProhibited)
                .await;
            return Ok(());
        }
        let port = u16::try_from(port).unwrap_or(0);
        let target = TcpStream::connect((host, port)).await;
        self.trips.answer(chain);
        match target {
            Ok(mut target) => {
                reply.accept().await;
                tokio::spawn(async move {
                    let mut stream = channel.into_stream();
                    let _ = tokio::io::copy_bidirectional(&mut stream, &mut target).await;
                });
            }
            Err(_) => reply.reject(ChannelOpenFailure::ConnectFailed).await,
        }
        Ok(())
    }
    async fn tcpip_forward(
        &mut self,
        address: &str,
        port: &mut u32,
        session: &mut Session,
    ) -> Result<bool, Self::Error> {
        self.trips.answer(self.trips.request());
        if self.state.deny_forwards.load(Ordering::SeqCst) || address != "127.0.0.1" {
            return Ok(false);
        }
        let wanted = u16::try_from(*port).unwrap_or(0);
        let Ok(listener) = TcpListener::bind((address, wanted)).await else {
            return Ok(false);
        };
        let bound = listener.local_addr().map_or(0, |a| u32::from(a.port()));
        *port = bound;
        self.state.note(format!("forward {bound}"));
        let handle = session.handle();
        let task = tokio::spawn(async move {
            while let Ok((mut socket, peer)) = listener.accept().await {
                let handle = handle.clone();
                tokio::spawn(async move {
                    let peer_port = u32::from(peer.port());
                    let channel = handle
                        .channel_open_forwarded_tcpip("127.0.0.1", bound, "127.0.0.1", peer_port)
                        .await;
                    if let Ok(channel) = channel {
                        let mut stream = channel.into_stream();
                        let _ = tokio::io::copy_bidirectional(&mut stream, &mut socket).await;
                    }
                });
            }
        });
        self.forwards.insert(bound, task.abort_handle());
        let delay = *self.state.forward_delay.lock().unwrap();
        tokio::time::sleep(delay).await;
        Ok(true)
    }
    async fn cancel_tcpip_forward(
        &mut self,
        _: &str,
        port: u32,
        _: &mut Session,
    ) -> Result<bool, Self::Error> {
        self.trips.answer(self.trips.request());
        self.state.note(format!("cancel {port}"));
        let Some(listener) = self.forwards.remove(&port) else {
            return Ok(false);
        };
        listener.abort();
        Ok(true)
    }
}

async fn packet(input: &mut (impl AsyncRead + Unpin)) -> Option<Vec<u8>> {
    let length = input.read_u32().await.ok()?;
    let mut data = vec![0; length as usize];
    input.read_exact(&mut data).await.ok()?;
    Some(data)
}
async fn pass(output: &mut (impl AsyncWrite + Unpin), packet: &[u8]) -> io::Result<()> {
    let length = u32::try_from(packet.len()).unwrap().to_be_bytes();
    output.write_all(&[&length, packet].concat()).await?;
    output.flush().await
}
/// None for the greeting, which has no ID.
fn request_id(packet: &[u8]) -> Option<u32> {
    let id = packet.get(1..5)?;
    (!matches!(packet[0], 1 | 2)).then(|| u32::from_be_bytes(id.try_into().unwrap()))
}
/// Append names to a list of names, as bytes: russh-sftp would replace what is
/// not UTF-8.
fn append(list: &mut Vec<u8>, names: &[Vec<u8>]) {
    let count = u32::from_be_bytes(list[5..9].try_into().unwrap()) + names.len() as u32;
    list[5..9].copy_from_slice(&count.to_be_bytes());
    for name in names {
        // Also as the long name.
        for _ in 0..2 {
            list.extend((name.len() as u32).to_be_bytes());
            list.extend(name);
        }
        // Size and permissions.
        list.extend(5u32.to_be_bytes());
        list.extend(0u64.to_be_bytes());
        list.extend(0o100644u32.to_be_bytes());
    }
}
/// Between the channel and the SFTP server, which takes one request at a time.
/// Counts, and delays each request without holding up the next.
async fn relay(channel: Channel<Msg>, files: Files, trips: Trips) {
    let (state, raw) = (trips.state.clone(), files.raw.clone());
    let (near, far) = tokio::io::duplex(1 << 20);
    russh_sftp::server::run(far, files).await;
    let (mut replies, mut requests) = tokio::io::split(near);
    let (mut input, mut output) = tokio::io::split(channel.into_stream());
    let waiting = Mutex::new(HashMap::new());
    // The rename whose reply is lost.
    let lost = Mutex::new(None);
    let (sender, mut delayed) = mpsc::unbounded_channel::<(Instant, Vec<u8>)>();
    let receive = async {
        // Moved in, so that the end of the input reaches the server.
        let sender = sender;
        while let Some(packet) = packet(&mut input).await {
            let id = request_id(&packet);
            // SSH_FXP_RENAME.
            if packet.first() == Some(&18) && state.sftp.lose_rename.swap(false, Ordering::SeqCst) {
                *lost.lock().unwrap() = id;
            }
            let outstanding = {
                let mut waiting = waiting.lock().unwrap();
                waiting.insert(id, trips.request());
                waiting.len()
            };
            if id.is_some() {
                let sftp = &state.sftp;
                sftp.requests.fetch_add(1, Ordering::SeqCst);
                sftp.outstanding_max
                    .fetch_max(outstanding, Ordering::SeqCst);
            }
            let delay = *state.sftp.delay.lock().unwrap();
            let _ = sender.send((Instant::now() + delay, packet));
        }
    };
    let forward = async {
        while let Some((due, packet)) = delayed.recv().await {
            // Even a finished sleep takes a millisecond.
            if due > Instant::now() {
                tokio::time::sleep_until(due).await;
            }
            if pass(&mut requests, &packet).await.is_err() {
                break;
            }
        }
        let _ = requests.shutdown().await;
    };
    let answer = async {
        while let Some(mut packet) = packet(&mut replies).await {
            let id = request_id(&packet);
            if id.is_some() && *lost.lock().unwrap() == id {
                state.epoch.send_modify(|n| *n += 1);
                continue;
            }
            let chain = waiting.lock().unwrap().remove(&id);
            if let Some(chain) = chain {
                trips.answer(chain);
            }
            let names = id.and_then(|id| raw.lock().unwrap().remove(&id));
            if let Some(names) = names {
                append(&mut packet, &names);
            }
            // A client that is gone does not undo what it has sent.
            let _ = pass(&mut output, &packet).await;
        }
    };
    tokio::join!(receive, forward, answer);
}

/// What `statvfs` says about every path: 4 KiB blocks, of which 1,000,000 exist,
/// 500,000 are free and 400,000 are free for this user. Then the same for files,
/// the ID, the flags and the longest name.
pub(crate) const SPACE: [u64; 11] = [
    4096, 4096, 1_000_000, 500_000, 400_000, 1000, 500, 400, 1, 0, 255,
];

/// Entries in one reply, like OpenSSH.
const PAGE: usize = 100;

/// SFTP version 3 on a temporary directory, with the OpenSSH extensions that the
/// file browser uses.
struct Files {
    root: PathBuf,
    state: Arc<State>,
    /// Names for the relay to append, by request.
    raw: Arc<Mutex<HashMap<u32, Vec<Vec<u8>>>>>,
    next: u32,
    open: HashMap<Vec<u8>, Opened>,
    _running: Running,
}
enum Opened {
    File(std::fs::File),
    Directory(VecDeque<sftp::File>, Vec<Vec<u8>>),
}
type Status = Result<sftp::Status, sftp::StatusCode>;
fn code(error: io::Error) -> sftp::StatusCode {
    match error.kind() {
        io::ErrorKind::NotFound => sftp::StatusCode::NoSuchFile,
        io::ErrorKind::PermissionDenied => sftp::StatusCode::PermissionDenied,
        _ => sftp::StatusCode::Failure,
    }
}
fn done(id: u32) -> Status {
    Ok(sftp::Status {
        id,
        status_code: sftp::StatusCode::Ok,
        error_message: "Ok".into(),
        language_tag: "en-US".into(),
    })
}
impl Files {
    fn path(&self, path: &str) -> Result<PathBuf, sftp::StatusCode> {
        let mut full = self.root.clone();
        for part in path.split('/') {
            match part {
                "" | "." => {}
                // Never leave the temporary directory.
                ".." => return Err(sftp::StatusCode::PermissionDenied),
                part => full.push(part),
            }
        }
        Ok(full)
    }
    fn keep(&mut self, id: u32, opened: Opened) -> sftp::Handle {
        self.next += 1;
        let handle = self.next.to_be_bytes().to_vec();
        self.open.insert(handle.clone(), opened);
        sftp::Handle {
            id,
            handle: handle.into(),
        }
    }
    fn file(&mut self, handle: &sftp::SftpHandle) -> Result<&mut std::fs::File, sftp::StatusCode> {
        match self.open.get_mut(handle.as_bytes()) {
            Some(Opened::File(file)) => Ok(file),
            _ => Err(sftp::StatusCode::Failure),
        }
    }
}
/// Like SETSTAT itself, it follows links.
fn path_permissions(path: &Path, attrs: &sftp::FileAttributes) -> io::Result<()> {
    let existing = std::fs::metadata(path)?;
    #[cfg(unix)]
    if let Some(mode) = attrs.permissions {
        use std::os::unix::fs::PermissionsExt;
        let mut permissions = existing.permissions();
        permissions.set_mode(mode & 0o7777);
        std::fs::set_permissions(path, permissions)?;
    }
    #[cfg(not(unix))]
    let _ = (existing, attrs);
    Ok(())
}
#[cfg(unix)]
fn fifo(path: &Path) -> bool {
    use std::os::unix::fs::FileTypeExt;
    std::fs::metadata(path).is_ok_and(|data| data.file_type().is_fifo())
}
#[cfg(not(unix))]
fn fifo(_: &Path) -> bool {
    false
}
fn permissions(file: &std::fs::File, attrs: &sftp::FileAttributes) -> io::Result<()> {
    #[cfg(unix)]
    if let Some(mode) = attrs.permissions {
        use std::os::unix::fs::PermissionsExt;
        file.set_permissions(std::fs::Permissions::from_mode(mode & 0o7777))?;
    }
    #[cfg(not(unix))]
    let _ = (file, attrs);
    Ok(())
}
impl russh_sftp::server::Handler for Files {
    type Error = sftp::StatusCode;
    fn unimplemented(&self) -> Self::Error {
        sftp::StatusCode::OpUnsupported
    }
    async fn init(
        &mut self,
        _: u32,
        _: HashMap<String, String>,
    ) -> Result<sftp::Version, Self::Error> {
        let mut version = sftp::Version::new();
        for (name, value) in [
            ("posix-rename@openssh.com", "1"),
            ("fsync@openssh.com", "1"),
            ("statvfs@openssh.com", "2"),
        ] {
            version.extensions.insert(name.into(), value.into());
        }
        Ok(version)
    }
    async fn realpath(
        &mut self,
        id: u32,
        path: sftp::SftpString,
    ) -> Result<sftp::Name, Self::Error> {
        if &*path == "."
            && let Some(home) = self.state.sftp.home.lock().unwrap().clone()
        {
            return Ok(sftp::Name {
                id,
                files: vec![sftp::File::dummy(home)],
            });
        }
        let full = self.path(&path)?;
        let mut text = path.trim_start_matches('.').trim_matches('/').to_owned();
        // Through links, but not out of the directory. What does not exist keeps
        // the name it was given.
        if let (Ok(real), Ok(root)) = (full.canonicalize(), self.root.canonicalize()) {
            let inside = real.strip_prefix(root);
            let inside = inside.map_err(|_| sftp::StatusCode::PermissionDenied)?;
            let parts: Vec<_> = inside.iter().map(|part| part.to_string_lossy()).collect();
            text = parts.join("/");
        }
        Ok(sftp::Name {
            id,
            files: vec![sftp::File::dummy(format!("/{text}"))],
        })
    }
    async fn open(
        &mut self,
        id: u32,
        path: sftp::SftpString,
        flags: sftp::OpenFlags,
        attrs: sftp::FileAttributes,
    ) -> Result<sftp::Handle, Self::Error> {
        let path = self.path(&path)?;
        if fifo(&path) {
            self.state.note("fifo");
            std::future::pending::<()>().await;
        }
        let new = !path.exists();
        let file = std::fs::OpenOptions::from(flags).open(path).map_err(code)?;
        if new {
            permissions(&file, &attrs).map_err(code)?;
        }
        Ok(self.keep(id, Opened::File(file)))
    }
    async fn close(&mut self, id: u32, handle: sftp::SftpHandle) -> Status {
        match self.open.remove(handle.as_bytes()) {
            Some(_) => done(id),
            None => Err(sftp::StatusCode::Failure),
        }
    }
    async fn read(
        &mut self,
        id: u32,
        handle: sftp::SftpHandle,
        offset: u64,
        len: u32,
    ) -> Result<sftp::Data, Self::Error> {
        use std::io::{Read, Seek, SeekFrom};
        let file = self.file(&handle)?;
        file.seek(SeekFrom::Start(offset)).map_err(code)?;
        let mut data = vec![];
        file.take(len.min(65536).into())
            .read_to_end(&mut data)
            .map_err(code)?;
        if data.is_empty() {
            return Err(sftp::StatusCode::Eof);
        }
        if !self.state.moved(data.len()) {
            return Err(sftp::StatusCode::ConnectionLost);
        }
        Ok(sftp::Data { id, data })
    }
    async fn write(
        &mut self,
        id: u32,
        handle: sftp::SftpHandle,
        offset: u64,
        data: Vec<u8>,
    ) -> Status {
        use std::io::{Seek, SeekFrom, Write};
        if !self.state.moved(data.len()) {
            return Err(sftp::StatusCode::ConnectionLost);
        }
        if !self.state.fits(data.len()) {
            return Err(sftp::StatusCode::Failure);
        }
        let file = self.file(&handle)?;
        file.seek(SeekFrom::Start(offset)).map_err(code)?;
        file.write_all(&data).map_err(code)?;
        done(id)
    }
    async fn lstat(&mut self, id: u32, path: sftp::SftpString) -> Result<sftp::Attrs, Self::Error> {
        let data = std::fs::symlink_metadata(self.path(&path)?).map_err(code)?;
        Ok(sftp::Attrs {
            id,
            attrs: (&data).into(),
        })
    }
    async fn stat(&mut self, id: u32, path: sftp::SftpString) -> Result<sftp::Attrs, Self::Error> {
        let data = std::fs::metadata(self.path(&path)?).map_err(code)?;
        Ok(sftp::Attrs {
            id,
            attrs: (&data).into(),
        })
    }
    async fn fstat(
        &mut self,
        id: u32,
        handle: sftp::SftpHandle,
    ) -> Result<sftp::Attrs, Self::Error> {
        let data = self.file(&handle)?.metadata().map_err(code)?;
        Ok(sftp::Attrs {
            id,
            attrs: (&data).into(),
        })
    }
    async fn setstat(
        &mut self,
        id: u32,
        path: sftp::SftpString,
        attrs: sftp::FileAttributes,
    ) -> Status {
        path_permissions(&self.path(&path)?, &attrs).map_err(code)?;
        done(id)
    }
    /// The target as it is stored.
    async fn readlink(
        &mut self,
        id: u32,
        path: sftp::SftpString,
    ) -> Result<sftp::Name, Self::Error> {
        let target = std::fs::read_link(self.path(&path)?).map_err(code)?;
        Ok(sftp::Name {
            id,
            files: vec![sftp::File::dummy(target.to_string_lossy())],
        })
    }
    async fn fsetstat(
        &mut self,
        id: u32,
        handle: sftp::SftpHandle,
        attrs: sftp::FileAttributes,
    ) -> Status {
        permissions(self.file(&handle)?, &attrs).map_err(code)?;
        done(id)
    }
    async fn opendir(
        &mut self,
        id: u32,
        path: sftp::SftpString,
    ) -> Result<sftp::Handle, Self::Error> {
        let path = self.path(&path)?;
        let mut entries = VecDeque::new();
        for entry in std::fs::read_dir(&path).map_err(code)?.flatten() {
            let Ok(data) = entry.path().symlink_metadata() else {
                continue;
            };
            let name = entry.file_name().to_string_lossy().into_owned();
            entries.push_back(sftp::File::new(name, (&data).into()));
        }
        let raw = self.state.sftp.raw.lock().unwrap().clone();
        let raw = raw.into_iter().filter(|(folder, _)| *folder == path);
        let raw = raw.map(|(_, name)| name).collect();
        Ok(self.keep(id, Opened::Directory(entries, raw)))
    }
    async fn readdir(
        &mut self,
        id: u32,
        handle: sftp::SftpHandle,
    ) -> Result<sftp::Name, Self::Error> {
        match self.open.get_mut(handle.as_bytes()) {
            Some(Opened::Directory(entries, raw)) if !(entries.is_empty() && raw.is_empty()) => {
                let files = entries.drain(..entries.len().min(PAGE)).collect();
                if entries.is_empty() && !raw.is_empty() {
                    let names = std::mem::take(raw);
                    self.raw.lock().unwrap().insert(id, names);
                }
                Ok(sftp::Name { id, files })
            }
            Some(Opened::Directory(..)) => Err(sftp::StatusCode::Eof),
            _ => Err(sftp::StatusCode::Failure),
        }
    }
    async fn mkdir(&mut self, id: u32, path: sftp::SftpString, _: sftp::FileAttributes) -> Status {
        std::fs::create_dir(self.path(&path)?).map_err(code)?;
        done(id)
    }
    async fn rmdir(&mut self, id: u32, path: sftp::SftpString) -> Status {
        std::fs::remove_dir(self.path(&path)?).map_err(code)?;
        done(id)
    }
    async fn remove(&mut self, id: u32, path: sftp::SftpString) -> Status {
        std::fs::remove_file(self.path(&path)?).map_err(code)?;
        done(id)
    }
    async fn rename(&mut self, id: u32, from: sftp::SftpString, to: sftp::SftpString) -> Status {
        let (from, to) = (self.path(&from)?, self.path(&to)?);
        // Also a link whose target is missing.
        if to.symlink_metadata().is_ok() {
            return Err(sftp::StatusCode::Failure);
        }
        std::fs::rename(from, to).map_err(code)?;
        done(id)
    }
    async fn extended(
        &mut self,
        id: u32,
        request: String,
        data: Vec<u8>,
    ) -> Result<sftp::Packet, Self::Error> {
        let mut rest = &data[..];
        let mut next = || -> Result<Vec<u8>, sftp::StatusCode> {
            let (len, tail) = rest
                .split_first_chunk::<4>()
                .ok_or(sftp::StatusCode::BadMessage)?;
            let (value, tail) = tail
                .split_at_checked(u32::from_be_bytes(*len) as usize)
                .ok_or(sftp::StatusCode::BadMessage)?;
            rest = tail;
            Ok(value.to_vec())
        };
        match request.as_str() {
            "posix-rename@openssh.com" => {
                let text = |bytes| String::from_utf8(bytes).map_err(|_| sftp::StatusCode::Failure);
                let (from, to) = (text(next()?)?, text(next()?)?);
                std::fs::rename(self.path(&from)?, self.path(&to)?).map_err(code)?;
            }
            "fsync@openssh.com" => {
                let handle = next()?;
                self.file(&handle.into())?.sync_all().map_err(code)?;
            }
            "statvfs@openssh.com" => {
                let path = String::from_utf8(next()?).map_err(|_| sftp::StatusCode::Failure)?;
                std::fs::metadata(self.path(&path)?).map_err(code)?;
                let data = SPACE.iter().flat_map(|n| n.to_be_bytes()).collect();
                return Ok(sftp::Packet::ExtendedReply(sftp::ExtendedReply {
                    id,
                    data,
                }));
            }
            _ => return Err(sftp::StatusCode::OpUnsupported),
        }
        done(id).map(sftp::Packet::Status)
    }
}
