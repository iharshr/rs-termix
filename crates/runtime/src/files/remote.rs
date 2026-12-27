//! One operation set over SFTP and FTP, and how an SFTP session is opened.
//!
//! `ftp::Ftp` implements [`Remote`] as well. Everything above this module works
//! with `Arc<dyn Remote>`, so it does not care which protocol carries a request.
use super::{
    Abilities, CLEANUP, Entry, FileFailure, IDLE, Meter, Protocol, Publish, Result,
    ftp::{Aside, Ftp, Login, Place},
    lock,
    sftp::Sftp,
    tree::Snapshot,
};
use crate::ssh::{Engine as Ssh, EngineChoice, Interaction, Lease, Purpose, SshError, Target};
use rs_termix_core::{Endpoint, FileEndpoint, FileProtocol, Store};
use std::{
    collections::{HashMap, VecDeque},
    future::Future,
    pin::Pin,
    sync::{
        Arc, Mutex, Weak,
        atomic::{AtomicU64, Ordering},
    },
    time::Duration,
};
use tokio::{
    io::{AsyncRead, AsyncReadExt, AsyncWrite},
    process::{Child, ChildStderr, Command},
    sync::{oneshot, watch},
    time::Instant,
};
use zeroize::Zeroizing;

/// Only the end of SSH's diagnostics matters, and it must stay bounded.
const STDERR_TAIL: usize = 8192;
/// For OpenSSH to exit and say why, once its pipes have ended.
const EXIT: Duration = Duration::from_secs(5);
/// How long a session outlives the last tab or editor, and the last request.
pub(super) const LINGER: Duration = Duration::from_secs(60);
/// How often idle sessions are looked for.
const SWEEP: Duration = Duration::from_secs(5);
/// How long the pages of a listing can be asked for.
const SNAPSHOT_AGE: Duration = Duration::from_secs(5 * 60);
/// Listings kept for each session.
const SNAPSHOTS: usize = 4;
const PUT_BACK: &str = "The file could not be replaced. The original is still in place.";
const STALE: FileFailure =
    FileFailure::Unsupported("The folder list is out of date. Open the folder again.");

pub(crate) type Call<'a, T> = Pin<Box<dyn Future<Output = Result<T>> + Send + 'a>>;
pub(crate) type Rows<'a> = &'a mut (dyn FnMut(Vec<Entry>) -> Result<()> + Send);

/// What Files can do on a server. Each method behaves as the SFTP client's
/// method of the same name documents it.
pub(crate) trait Remote: Send + Sync {
    /// Whether the session is known to be gone. A change is begun only on one
    /// that is not, and is never repeated.
    fn closed(&self) -> Pin<Box<dyn Future<Output = bool> + Send + '_>>;
    fn can(&self) -> Abilities;
    fn home(&self) -> Call<'_, String>;
    fn resolve<'a>(&'a self, path: &'a str) -> Call<'a, String>;
    /// FTP: whether a folder is what its path says. SFTP knows a link from its
    /// attributes and is not asked.
    fn place<'a>(&'a self, _folder: &'a str) -> Call<'a, Place> {
        Box::pin(std::future::ready(Ok(Place::Unknown)))
    }
    /// The stored target of a link. None where the protocol cannot tell.
    fn readlink<'a>(&'a self, path: &'a str) -> Call<'a, Option<String>>;
    /// A row can come again with `link_folder` set, replacing the earlier one.
    fn list<'a>(&'a self, path: &'a str, sink: Rows<'a>) -> Call<'a, ()>;
    /// None: there is nothing.
    fn stat<'a>(&'a self, path: &'a str, follow: bool) -> Call<'a, Option<Entry>>;
    fn space<'a>(&'a self, path: &'a str) -> Call<'a, Option<u64>>;
    /// Whether this user may write the file, without changing it. None: the
    /// protocol cannot tell.
    fn writable<'a>(&'a self, _path: &'a str) -> Call<'a, Option<bool>> {
        Box::pin(std::future::ready(Ok(None)))
    }
    fn mkdir<'a>(&'a self, path: &'a str) -> Call<'a, ()>;
    fn rename<'a>(&'a self, from: &'a str, to: &'a str, replace: bool) -> Call<'a, ()>;
    fn remove_file<'a>(&'a self, path: &'a str) -> Call<'a, ()>;
    /// Empty only.
    fn remove_folder<'a>(&'a self, path: &'a str) -> Call<'a, ()>;
    fn chmod<'a>(&'a self, path: &'a str, mode: u32) -> Call<'a, ()>;
    /// For a walk that has just listed the folder and knows this is no link.
    fn chmod_listed<'a>(&'a self, path: &'a str, mode: u32) -> Call<'a, ()> {
        self.chmod(path, mode)
    }
    /// [`Remote::chmod_listed`] for a folder that may have become a link since
    /// the walk. FTP looks at it again and changes it only if it is still the
    /// same folder. SFTP has seen its attributes and is not asked.
    fn chmod_folder<'a>(&'a self, path: &'a str, mode: u32) -> Call<'a, Place> {
        Box::pin(async move {
            self.chmod_listed(path, mode).await?;
            Ok(Place::Same)
        })
    }
    /// SFTP, where a lost partial file is removed over a new SSH channel. FTP
    /// deals with its own.
    fn sftp(&self) -> bool {
        false
    }
    /// Only a temporary file of ours.
    fn remove_partial<'a>(&'a self, path: &'a str) -> Call<'a, ()>;
    /// FTP: the latest partial file, or old copy of a finished replacement, that
    /// stayed.
    fn leftover(&self) -> Option<String> {
        None
    }
    fn read<'a>(
        &'a self,
        path: &'a str,
        sink: &'a mut (dyn AsyncWrite + Send + Unpin),
        meter: &'a Meter,
    ) -> Call<'a, u64>;
    /// Read [`Meter::leftover`] afterwards, with a new meter for each file.
    fn write<'a>(
        &'a self,
        path: &'a str,
        source: &'a mut (dyn AsyncRead + Send + Unpin),
        how: Publish,
        meter: &'a Meter,
    ) -> Call<'a, ()>;
}

/// An SFTP session: a channel of the built-in engine, or a system OpenSSH
/// process, whose end is explained by its exit status.
pub(crate) struct SftpRemote {
    sftp: Sftp,
    process: Option<Process>,
}
impl SftpRemote {
    pub(super) async fn explain(&self, failure: FileFailure) -> FileFailure {
        match &self.process {
            Some(process) if self.sftp.closed() => process.explain(failure).await,
            _ => failure,
        }
    }
    async fn explained<T>(&self, result: Result<T>) -> Result<T> {
        match result {
            Ok(value) => Ok(value),
            Err(failure) => Err(self.explain(failure).await),
        }
    }
}

macro_rules! explained {
    ($self:ident, $step:expr) => {
        Box::pin(async move { $self.explained($step.await).await })
    };
}
impl Remote for SftpRemote {
    fn sftp(&self) -> bool {
        true
    }
    fn closed(&self) -> Pin<Box<dyn Future<Output = bool> + Send + '_>> {
        Box::pin(std::future::ready(self.sftp.closed()))
    }
    fn can(&self) -> Abilities {
        self.sftp.can()
    }
    fn home(&self) -> Call<'_, String> {
        explained!(self, self.sftp.home())
    }
    fn resolve<'a>(&'a self, path: &'a str) -> Call<'a, String> {
        explained!(self, self.sftp.resolve(path))
    }
    fn readlink<'a>(&'a self, path: &'a str) -> Call<'a, Option<String>> {
        Box::pin(async move {
            let target = self.sftp.readlink(path).await;
            self.explained(target.map(Some)).await
        })
    }
    fn list<'a>(&'a self, path: &'a str, sink: Rows<'a>) -> Call<'a, ()> {
        explained!(self, self.sftp.list(path, sink))
    }
    fn stat<'a>(&'a self, path: &'a str, follow: bool) -> Call<'a, Option<Entry>> {
        explained!(self, self.sftp.stat(path, follow))
    }
    fn space<'a>(&'a self, path: &'a str) -> Call<'a, Option<u64>> {
        explained!(self, self.sftp.space(path))
    }
    fn writable<'a>(&'a self, path: &'a str) -> Call<'a, Option<bool>> {
        Box::pin(async move {
            let may = self.sftp.may_write(path).await;
            self.explained(may.map(Some)).await
        })
    }
    fn mkdir<'a>(&'a self, path: &'a str) -> Call<'a, ()> {
        explained!(self, self.sftp.mkdir(path))
    }
    fn rename<'a>(&'a self, from: &'a str, to: &'a str, replace: bool) -> Call<'a, ()> {
        explained!(self, self.sftp.rename(from, to, replace))
    }
    fn remove_file<'a>(&'a self, path: &'a str) -> Call<'a, ()> {
        explained!(self, self.sftp.remove_file(path))
    }
    fn remove_folder<'a>(&'a self, path: &'a str) -> Call<'a, ()> {
        explained!(self, self.sftp.remove_folder(path))
    }
    fn chmod<'a>(&'a self, path: &'a str, mode: u32) -> Call<'a, ()> {
        explained!(self, self.sftp.chmod(path, mode))
    }
    fn remove_partial<'a>(&'a self, path: &'a str) -> Call<'a, ()> {
        explained!(self, self.sftp.remove_partial(path))
    }
    fn read<'a>(
        &'a self,
        path: &'a str,
        sink: &'a mut (dyn AsyncWrite + Send + Unpin),
        meter: &'a Meter,
    ) -> Call<'a, u64> {
        explained!(self, self.sftp.read(path, sink, meter))
    }
    fn write<'a>(
        &'a self,
        path: &'a str,
        source: &'a mut (dyn AsyncRead + Send + Unpin),
        how: Publish,
        meter: &'a Meter,
    ) -> Call<'a, ()> {
        explained!(self, self.sftp.write(path, source, how, meter))
    }
}

/// The FTP server that was chosen for a host.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub(super) struct Server {
    pub(super) protocol: Protocol,
    pub(super) port: u16,
    /// The one that is signed in with.
    pub(super) username: String,
}
impl Server {
    pub(super) fn of(endpoint: &Endpoint, chosen: &FileEndpoint) -> Self {
        Self {
            protocol: match chosen.protocol {
                FileProtocol::Ftps => Protocol::Ftps,
                FileProtocol::Ftp => Protocol::Ftp,
            },
            port: chosen.port,
            username: match chosen.username.as_str() {
                "" => endpoint.username.clone(),
                own => own.to_owned(),
            },
        }
    }
}

/// An FTP session that repairs what a failed or dropped change left behind, on
/// a new connection.
pub(super) struct FtpRemote {
    ftp: Ftp,
    repair: Repair,
}
#[derive(Clone)]
struct Repair {
    login: Arc<Login>,
    store: Store,
}
impl FtpRemote {
    pub(super) async fn connect(login: Login, store: &Store) -> Result<Self> {
        let ftp = Ftp::connect(&login, store).await?;
        let repair = Repair {
            login: Arc::new(login),
            store: store.clone(),
        };
        Ok(Self { ftp, repair })
    }
}

impl Repair {
    /// First the original that a replacement moved aside, which is put back and
    /// never removed. Only then the partial file. The path of an original that
    /// is still aside is returned.
    async fn run(
        &self,
        displaced: Option<(String, String)>,
        meter: Option<&Meter>,
    ) -> Option<String> {
        let part = meter
            .and_then(Meter::leftover)
            .filter(super::Leftover::disposable);
        if displaced.is_none() && part.is_none() {
            return None;
        }
        let mut aside = displaced.as_ref().map(|(aside, _)| aside.clone());
        let work = async {
            let ftp = Ftp::connect(&self.login, &self.store).await?;
            if let Some((from, to)) = &displaced {
                let gone = match ftp.stat(to, false).await? {
                    None => ftp.rename(from, to, false).await.is_ok(),
                    Some(_) => matches!(ftp.stat(from, false).await, Ok(None)),
                };
                if !gone {
                    return Ok(());
                }
                aside = None;
            }
            if let (Some(part), Some(meter)) = (&part, meter) {
                Remote::remove_partial(&ftp, &part.path).await?;
                meter.set_leftover(None);
            }
            Ok::<_, FileFailure>(())
        };
        if !matches!(tokio::time::timeout(CLEANUP, work).await, Ok(Ok(()))) {
            log::warn!("an ftp temporary or set-aside file may remain");
        }
        aside
    }
}

/// Repairs after a change whose future was dropped.
struct Dropped<'a> {
    remote: &'a FtpRemote,
    meter: Option<&'a Meter>,
    /// Of this operation only: others share the session.
    note: &'a Aside,
    armed: bool,
}
impl Drop for Dropped<'_> {
    fn drop(&mut self) {
        if !self.armed {
            return;
        }
        let displaced = lock(self.note).clone();
        let meter = self.meter.cloned();
        let repair = self.remote.repair.clone();
        if let Ok(runtime) = tokio::runtime::Handle::try_current() {
            runtime.spawn(async move {
                // Nobody is left to be told, so the log names it.
                if let Some(aside) = repair.run(displaced, meter.as_ref()).await {
                    log::warn!("an original that was set aside over ftp stays at {aside:?}");
                }
            });
        }
    }
}

impl FtpRemote {
    /// Run a change, and repair if it failed.
    async fn changing(
        &self,
        meter: Option<&Meter>,
        note: &Aside,
        change: impl Future<Output = Result<()>>,
    ) -> Result<()> {
        let mut dropped = Dropped {
            remote: self,
            meter,
            note,
            armed: true,
        };
        let result = change.await;
        let result = match result {
            Ok(()) => Ok(()),
            Err(failure) => {
                let displaced = lock(note).clone();
                let moved = displaced.is_some();
                match self.repair.run(displaced, meter).await {
                    Some(aside) => Err(FileFailure::Displaced(aside)),
                    None if moved => Err(FileFailure::Unsupported(PUT_BACK)),
                    None => Err(failure),
                }
            }
        };
        dropped.armed = false;
        result
    }
}

impl Remote for FtpRemote {
    fn closed(&self) -> Pin<Box<dyn Future<Output = bool> + Send + '_>> {
        Remote::closed(&self.ftp)
    }
    fn can(&self) -> Abilities {
        Remote::can(&self.ftp)
    }
    fn home(&self) -> Call<'_, String> {
        Remote::home(&self.ftp)
    }
    fn resolve<'a>(&'a self, path: &'a str) -> Call<'a, String> {
        Remote::resolve(&self.ftp, path)
    }
    fn place<'a>(&'a self, folder: &'a str) -> Call<'a, Place> {
        Remote::place(&self.ftp, folder)
    }
    fn readlink<'a>(&'a self, path: &'a str) -> Call<'a, Option<String>> {
        Remote::readlink(&self.ftp, path)
    }
    fn list<'a>(&'a self, path: &'a str, sink: Rows<'a>) -> Call<'a, ()> {
        Remote::list(&self.ftp, path, sink)
    }
    fn stat<'a>(&'a self, path: &'a str, follow: bool) -> Call<'a, Option<Entry>> {
        Remote::stat(&self.ftp, path, follow)
    }
    fn space<'a>(&'a self, path: &'a str) -> Call<'a, Option<u64>> {
        Remote::space(&self.ftp, path)
    }
    fn mkdir<'a>(&'a self, path: &'a str) -> Call<'a, ()> {
        Remote::mkdir(&self.ftp, path)
    }
    fn rename<'a>(&'a self, from: &'a str, to: &'a str, replace: bool) -> Call<'a, ()> {
        Box::pin(async move {
            let note = Aside::default();
            let rename = self.ftp.rename_noting(from, to, replace, &note);
            self.changing(None, &note, rename).await
        })
    }
    fn remove_file<'a>(&'a self, path: &'a str) -> Call<'a, ()> {
        Remote::remove_file(&self.ftp, path)
    }
    fn remove_folder<'a>(&'a self, path: &'a str) -> Call<'a, ()> {
        Remote::remove_folder(&self.ftp, path)
    }
    fn chmod<'a>(&'a self, path: &'a str, mode: u32) -> Call<'a, ()> {
        Remote::chmod(&self.ftp, path, mode)
    }
    fn chmod_listed<'a>(&'a self, path: &'a str, mode: u32) -> Call<'a, ()> {
        Box::pin(self.ftp.chmod_listed(path, mode))
    }
    fn chmod_folder<'a>(&'a self, path: &'a str, mode: u32) -> Call<'a, Place> {
        Box::pin(self.ftp.chmod_folder(path, mode))
    }
    fn remove_partial<'a>(&'a self, path: &'a str) -> Call<'a, ()> {
        Remote::remove_partial(&self.ftp, path)
    }
    fn leftover(&self) -> Option<String> {
        self.ftp.leftover()
    }
    fn read<'a>(
        &'a self,
        path: &'a str,
        sink: &'a mut (dyn AsyncWrite + Send + Unpin),
        meter: &'a Meter,
    ) -> Call<'a, u64> {
        Remote::read(&self.ftp, path, sink, meter)
    }
    fn write<'a>(
        &'a self,
        path: &'a str,
        source: &'a mut (dyn AsyncRead + Send + Unpin),
        how: Publish,
        meter: &'a Meter,
    ) -> Call<'a, ()> {
        Box::pin(async move {
            let note = Aside::default();
            let write = self.ftp.write_noting(path, source, how, meter, &note);
            self.changing(Some(meter), &note, write).await
        })
    }
}

/// A session with the engine that is selected for the host, and the lease that
/// keeps its connection. The system engine has none, and cannot ask.
///
/// `ask` may wait for the user, so no time limit of ours is around it.
pub(super) async fn open(
    engine: &Ssh,
    endpoint: &Endpoint,
    target: &Target,
    choice: EngineChoice,
    ask: Interaction,
) -> Result<(SftpRemote, Option<Lease>)> {
    if choice != EngineChoice::Builtin {
        let identity =
            tokio::time::timeout(IDLE, crate::identity::resolve(engine.store(), endpoint))
                .await
                .map_err(|_| FileFailure::Timeout)?
                .map_err(|e| FileFailure::other(&e.to_string()))?;
        let command = system_command(endpoint, identity.as_ref());
        return Ok((over_process(command).await?, None));
    }
    let mut retried = false;
    loop {
        let lease = engine
            .connect(target, ask)
            .await
            .map_err(FileFailure::Ssh)?;
        let opened = match lease.sftp().await {
            Ok(stream) => Sftp::open_session(stream.input, stream.output, stream.closed).await,
            Err(error) => Err(FileFailure::Ssh(error)),
        };
        match opened {
            Ok(sftp) => {
                let remote = SftpRemote {
                    sftp,
                    process: None,
                };
                return Ok((remote, Some(lease)));
            }
            // A pooled connection that had died unnoticed. Nothing was begun.
            Err(FileFailure::Ssh(SshError::Closed)) if !retried => retried = true,
            Err(failure) => return Err(failure),
        }
    }
}

/// The fallback engine: the system's OpenSSH with the `sftp` subsystem.
pub(super) fn system_command(
    host: &Endpoint,
    identity: Option<&crate::identity::Identity>,
) -> Command {
    #[cfg(windows)]
    let binary = r"C:\Windows\System32\OpenSSH\ssh.exe";
    #[cfg(not(windows))]
    let binary = "/usr/bin/ssh";
    let mut cmd = Command::new(binary);
    cmd.env_clear();
    for key in [
        "HOME",
        "USERPROFILE",
        "SSH_AUTH_SOCK",
        "SystemRoot",
        "WINDIR",
    ] {
        if let Some(v) = std::env::var_os(key) {
            cmd.env(key, v);
        }
    }
    cmd.args(crate::identity::flags(identity));
    cmd.args([
        "-F",
        "none",
        "-o",
        "BatchMode=yes",
        "-o",
        "StrictHostKeyChecking=yes",
        "-o",
        "ForwardAgent=no",
        "-o",
        "ClearAllForwardings=yes",
        "-o",
        "PermitLocalCommand=no",
        "-o",
        "ConnectTimeout=10",
        "-o",
        "ServerAliveInterval=10",
        "-o",
        "ServerAliveCountMax=2",
        "-p",
        &host.port.to_string(),
        "-l",
        &host.username,
        "-s",
        "--",
        &host.address,
        "sftp",
    ]);
    #[cfg(windows)]
    cmd.creation_flags(0x08000000); // CREATE_NO_WINDOW
    cmd
}

/// The process behind a session of the system engine. Dropping it ends it.
struct Process {
    /// The exit code, once there is one. None inside: ended by a signal.
    exit: watch::Receiver<Option<Option<i32>>>,
    /// The end of what it wrote to standard error, once that is closed.
    diagnostics: Mutex<watch::Receiver<Option<String>>>,
    _stop: oneshot::Sender<()>,
    /// Kept, so that the client does not take the process for a lost connection.
    _closed: watch::Sender<Option<SshError>>,
}
impl Process {
    fn watch(
        mut child: Child,
        stderr: ChildStderr,
        closed: watch::Sender<Option<SshError>>,
    ) -> Self {
        let (ended, exit) = watch::channel(None);
        let (said, diagnostics) = watch::channel(None);
        let (stop, stopped) = oneshot::channel::<()>();
        // Drain concurrently so a chatty server can never block SSH on a pipe.
        tokio::spawn(async move { said.send_replace(Some(tail(stderr).await)) });
        tokio::spawn(async move {
            let status = tokio::select! {
                status = child.wait() => status,
                _ = stopped => {
                    let _ = child.kill().await;
                    return;
                }
            };
            ended.send_replace(Some(status.ok().and_then(|status| status.code())));
        });
        Self {
            exit,
            diagnostics: Mutex::new(diagnostics),
            _stop: stop,
            _closed: closed,
        }
    }
    /// Why the connection itself failed, from SSH's exit status and diagnostics.
    async fn explain(&self, failure: FileFailure) -> FileFailure {
        let ended = matches!(
            failure,
            FileFailure::Other(_) | FileFailure::Unfinished(_) | FileFailure::Ssh(_)
        );
        if !ended {
            return failure;
        }
        let mut exit = self.exit.clone();
        let code = tokio::time::timeout(EXIT, exit.wait_for(Option::is_some)).await;
        let code = code.ok().and_then(|exit| exit.ok().and_then(|exit| *exit));
        let Some(code) = code else {
            return failure;
        };
        if matches!(failure, FileFailure::Unfinished(_)) {
            // 255 is SSH's own failure, which after the greeting is a lost
            // connection. Any other status is the remote server's.
            let lost = code == Some(255);
            return FileFailure::Unfinished(lost.then_some(SshError::Closed));
        }
        if code == Some(0) {
            return failure;
        }
        let mut diagnostics = lock(&self.diagnostics).clone();
        let said = diagnostics.wait_for(Option::is_some);
        let text = tokio::time::timeout(Duration::from_secs(1), said)
            .await
            .ok()
            .and_then(|said| said.ok().and_then(|said| said.clone()))
            .unwrap_or_default();
        FileFailure::from_ssh(code, &text)
    }
}

/// Run `command`, which speaks SFTP on its pipes, and greet it.
async fn over_process(mut command: Command) -> Result<SftpRemote> {
    let failed = || FileFailure::other("the OpenSSH client could not be started");
    let mut child = command
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .kill_on_drop(true)
        .spawn()
        .map_err(|_| failed())?;
    let (Some(input), Some(output), Some(stderr)) =
        (child.stdin.take(), child.stdout.take(), child.stderr.take())
    else {
        return Err(failed());
    };
    let (closed, told) = watch::channel(None);
    let process = Process::watch(child, stderr, closed);
    match Sftp::open_session(input, output, told).await {
        Ok(sftp) => Ok(SftpRemote {
            sftp,
            process: Some(process),
        }),
        Err(failure) => Err(process.explain(failure).await),
    }
}

async fn tail(mut stderr: ChildStderr) -> String {
    let mut kept = Vec::new();
    let mut chunk = [0; 1024];
    let mut cut = false;
    while let Ok(n @ 1..) = stderr.read(&mut chunk).await {
        kept.extend_from_slice(chunk.get(..n).unwrap_or_default());
        if kept.len() > STDERR_TAIL {
            kept.drain(..kept.len() - STDERR_TAIL);
            cut = true;
        }
    }
    let text = String::from_utf8_lossy(&kept);
    // Half a line could hide the word that marks the rest of it as sensitive.
    match text.split_once('\n') {
        Some((_, rest)) if cut => rest.to_owned(),
        _ if cut => String::new(),
        _ => text.into_owned(),
    }
}

/// One browse session for each host, kept while a Files tab or editor is open,
/// with the listings that pages come from.
pub(super) struct Cache {
    pub(super) engine: Ssh,
    peers: Mutex<Peers>,
    /// FTP passwords, for this run only.
    passwords: Mutex<HashMap<Account, Zeroizing<String>>>,
    /// Counts forgotten certificates. An FTP session from before one is not
    /// used again.
    forgotten: AtomicU64,
    linger: Duration,
}
#[derive(Clone, PartialEq, Eq, Hash)]
struct Account {
    host_id: String,
    address: String,
    server: Server,
}
impl Account {
    fn new(endpoint: &Endpoint, server: &Server) -> Self {
        Self {
            host_id: endpoint.id.clone(),
            address: endpoint.address.clone(),
            server: server.clone(),
        }
    }
}
/// What a browse session is connected to.
#[derive(Clone, PartialEq, Eq)]
enum Route {
    Ssh {
        choice: EngineChoice,
        /// What it signed in with. Another one means sign in again.
        credentials: String,
    },
    Ftp {
        address: String,
        server: Server,
        forgotten: u64,
    },
}
#[derive(Default)]
struct Peers {
    by_target: HashMap<Target, Peer>,
    sweeping: bool,
    stopped: bool,
}
struct Peer {
    /// Tabs and editors that are open.
    holds: usize,
    /// Requests that are running.
    calls: usize,
    quiet_since: Instant,
    session: Arc<Session>,
}
impl Peer {
    fn new() -> Self {
        Self {
            holds: 0,
            calls: 0,
            quiet_since: Instant::now(),
            session: Arc::default(),
        }
    }
}
#[derive(Default)]
pub(super) struct Session {
    browse: tokio::sync::Mutex<Option<Browse>>,
    snapshots: Mutex<VecDeque<Kept>>,
}
struct Browse {
    remote: Arc<dyn Remote>,
    route: Route,
    /// Keeps the connection, so that no code is asked for again after a pause.
    _lease: Option<Lease>,
}
struct Kept {
    path: String,
    read_at: Instant,
    snapshot: Arc<Snapshot>,
}

/// Keeps the session of a host while it exists. Can be dropped on any thread.
pub(crate) struct Hold {
    inner: Weak<Cache>,
    target: Option<Target>,
}
impl Drop for Hold {
    fn drop(&mut self) {
        let (Some(inner), Some(target)) = (self.inner.upgrade(), &self.target) else {
            return;
        };
        if let Some(peer) = lock(&inner.peers).by_target.get_mut(target) {
            peer.holds = peer.holds.saturating_sub(1);
            peer.quiet_since = Instant::now();
        }
    }
}

/// A request that is running. Its session is not swept away meanwhile.
pub(super) struct Active {
    inner: Arc<Cache>,
    pub(super) target: Target,
    endpoint: Endpoint,
    pub(super) session: Arc<Session>,
}
impl Drop for Active {
    fn drop(&mut self) {
        if let Some(peer) = lock(&self.inner.peers).by_target.get_mut(&self.target) {
            peer.calls = peer.calls.saturating_sub(1);
            peer.quiet_since = Instant::now();
        }
    }
}

impl Session {
    pub(super) fn keep(&self, path: String, snapshot: Arc<Snapshot>) {
        let mut kept = lock(&self.snapshots);
        kept.push_back(Kept {
            path,
            read_at: Instant::now(),
            snapshot,
        });
        while kept.len() > SNAPSHOTS {
            kept.pop_front();
        }
    }
    /// The listing that gave out `cursor`.
    pub(super) fn kept(&self, path: &str, cursor: &str) -> Result<Arc<Snapshot>> {
        let mut kept = lock(&self.snapshots);
        kept.retain(|kept| kept.read_at.elapsed() < SNAPSHOT_AGE);
        kept.iter()
            .find(|kept| kept.path == path && kept.snapshot.owns(cursor))
            .map(|kept| kept.snapshot.clone())
            .ok_or(STALE)
    }
}

impl Cache {
    /// Drop every session and refuse new requests.
    pub(super) fn stop(&self) {
        let peers = {
            let mut peers = lock(&self.peers);
            peers.stopped = true;
            std::mem::take(&mut peers.by_target)
        };
        drop(peers);
        lock(&self.passwords).clear();
    }

    pub(super) fn new(engine: Ssh, linger: Duration) -> Self {
        Self {
            engine,
            peers: Mutex::default(),
            passwords: Mutex::default(),
            forgotten: AtomicU64::new(0),
            linger,
        }
    }

    /// Keep the session of this host until the guard is dropped. Connects
    /// nothing by itself.
    pub(super) fn hold(self: &Arc<Self>, target: &Endpoint) -> Hold {
        let target = Target::saved(target).ok();
        if let Some(target) = &target {
            let mut peers = lock(&self.peers);
            if !peers.stopped {
                let peer = peers
                    .by_target
                    .entry(target.clone())
                    .or_insert_with(Peer::new);
                peer.holds += 1;
            }
        }
        Hold {
            inner: Arc::downgrade(self),
            target,
        }
    }

    /// The saved host must still be the one the user sees. What a getter of the
    /// store does not find for another destination must not be read as "SFTP".
    pub(super) async fn chosen(&self, target: &Endpoint) -> Result<Option<FileEndpoint>> {
        let store = self.engine.store();
        let unreadable = |_| FileFailure::other("the saved host could not be read");
        let current = async || match store.get_host(&target.id).await {
            Ok(Some(host)) if Endpoint::from(&host) == *target => Ok(()),
            Ok(_) => Err(FileFailure::Ssh(SshError::HostChanged)),
            Err(e) => Err(unreadable(e)),
        };
        current().await?;
        let chosen = store.file_endpoint(target).await.map_err(unreadable)?;
        current().await?;
        Ok(chosen)
    }

    /// The FTP server of this host. None: SFTP.
    pub(super) async fn server(&self, target: &Endpoint) -> Result<Option<Server>> {
        let chosen = self.chosen(target).await?;
        Ok(chosen.map(|chosen| Server::of(target, &chosen)))
    }

    pub(super) async fn protocol(&self, target: &Endpoint) -> Result<Protocol> {
        let server = self.server(target).await?;
        Ok(server.map_or(Protocol::Sftp, |server| server.protocol))
    }

    /// Everything that a new FTP connection needs, or what has to be asked for.
    async fn login(&self, endpoint: &Endpoint) -> Result<(Server, Login)> {
        let chosen = self.chosen(endpoint).await?;
        let chosen = chosen.ok_or(FileFailure::Ssh(SshError::HostChanged))?;
        let server = Server::of(endpoint, &chosen);
        let password = lock(&self.passwords)
            .get(&Account::new(endpoint, &server))
            .cloned();
        let login = Login {
            address: endpoint.address.clone(),
            port: server.port,
            username: server.username.clone(),
            password: password.clone().unwrap_or_default(),
            protocol: server.protocol,
        };
        if login.needs_consent(chosen.plain_accepted) {
            return Err(FileFailure::PlainUnconfirmed);
        }
        if password.is_none() {
            return Err(FileFailure::PasswordRequired);
        }
        Ok((server, login))
    }

    /// A connection of its own, for a transfer.
    pub(super) async fn ftp(&self, endpoint: &Endpoint) -> Result<(Server, FtpRemote)> {
        let (server, login) = self.login(endpoint).await?;
        let remote = FtpRemote::connect(login, self.engine.store()).await?;
        Ok((server, remote))
    }

    pub(super) fn set_password(
        &self,
        endpoint: &Endpoint,
        server: &Server,
        password: Zeroizing<String>,
    ) {
        let account = Account::new(endpoint, server);
        lock(&self.passwords).insert(account, password);
    }
    /// Forget the passwords of a host, but not the one for `keep`.
    pub(super) fn forget_passwords(&self, endpoint: &Endpoint, keep: Option<&Server>) {
        let keep = keep.map(|server| Account::new(endpoint, server));
        lock(&self.passwords)
            .retain(|account, _| account.host_id != endpoint.id || Some(account) == keep.as_ref());
    }

    fn sessions(&self, target: Option<&Target>) -> Vec<Arc<Session>> {
        let peers = lock(&self.peers);
        let chosen = peers.by_target.iter();
        chosen
            .filter(|(key, _)| target.is_none_or(|target| *key == target))
            .map(|(_, peer)| peer.session.clone())
            .collect()
    }
    /// Drop the browse session and listings of a host, whose file connection was
    /// chosen anew. A session that is just connecting is replaced by the next
    /// request, which compares where it leads.
    pub(super) fn drop_session(&self, endpoint: &Endpoint) -> Result<()> {
        let target = Target::saved(endpoint).map_err(FileFailure::Ssh)?;
        for session in self.sessions(Some(&target)) {
            if let Ok(mut browse) = session.browse.try_lock() {
                *browse = None;
            }
            lock(&session.snapshots).clear();
        }
        Ok(())
    }
    /// Drop the FTPS sessions of a server. One that is busy or just connecting is
    /// replaced by the next request, so this never waits for another host.
    pub(super) fn drop_ftps(&self, address: &str, port: u16) {
        self.forgotten.fetch_add(1, Ordering::SeqCst);
        for session in self.sessions(None) {
            let Ok(mut browse) = session.browse.try_lock() else {
                continue;
            };
            if let Some(Browse {
                route:
                    Route::Ftp {
                        address: theirs,
                        server,
                        ..
                    },
                ..
            }) = browse.as_ref()
                && server.protocol == Protocol::Ftps
                && server.port == port
                && theirs.eq_ignore_ascii_case(address)
            {
                *browse = None;
            }
        }
    }

    pub(super) fn enter(self: &Arc<Self>, endpoint: &Endpoint) -> Result<Active> {
        let target = Target::saved(endpoint).map_err(FileFailure::Ssh)?;
        let mut peers = lock(&self.peers);
        if peers.stopped {
            return Err(FileFailure::Cancelled);
        }
        let peer = peers
            .by_target
            .entry(target.clone())
            .or_insert_with(Peer::new);
        peer.calls += 1;
        let session = peer.session.clone();
        if !std::mem::replace(&mut peers.sweeping, true) {
            tokio::spawn(sweep(Arc::downgrade(self), self.linger));
        }
        Ok(Active {
            inner: self.clone(),
            target,
            endpoint: endpoint.clone(),
            session,
        })
    }

    /// The browse session, connected again first if it is known to be gone.
    pub(super) async fn session(&self, active: &Active) -> Result<Arc<dyn Remote>> {
        let engine = &self.engine;
        let mut browse = active.session.browse.lock().await;
        // Before the pin is read, which happens while connecting.
        let forgotten = self.forgotten.load(Ordering::SeqCst);
        let ftp = match self.server(&active.endpoint).await? {
            None => None,
            Some(_) => Some(self.login(&active.endpoint).await?),
        };
        let mut route = match &ftp {
            Some((server, login)) => Route::Ftp {
                address: login.address.clone(),
                server: server.clone(),
                forgotten,
            },
            None => Route::Ssh {
                choice: engine
                    .route(&active.target)
                    .await
                    .map_err(FileFailure::Ssh)?,
                credentials: engine
                    .stamp(&active.target)
                    .await
                    .map_err(FileFailure::Ssh)?,
            },
        };
        if let Some(current) = browse.as_ref()
            && current.route == route
            && !current.remote.closed().await
        {
            return Ok(current.remote.clone());
        }
        // What was read with other credentials is not paged out any more.
        if browse.take().is_some_and(|current| current.route != route) {
            lock(&active.session.snapshots).clear();
        }
        let (remote, lease): (Arc<dyn Remote>, _) = match (ftp, &route) {
            (Some((server, login)), _) => {
                match FtpRemote::connect(login, engine.store()).await {
                    Ok(remote) => (Arc::new(remote), None),
                    Err(failure) => {
                        // Never tried twice: servers lock accounts.
                        if failure == FileFailure::LoginRejected {
                            let account = Account::new(&active.endpoint, &server);
                            lock(&self.passwords).remove(&account);
                        }
                        return Err(failure);
                    }
                }
            }
            (None, Route::Ssh { choice, .. }) => {
                let ask = Interaction::Ask(Purpose::Files);
                let (remote, lease) =
                    open(engine, &active.endpoint, &active.target, *choice, ask).await?;
                (Arc::new(remote), lease)
            }
            // Without a login the route is always an SSH one.
            (None, Route::Ftp { .. }) => return Err(FileFailure::Cancelled),
        };
        // A secret that this sign-in remembered is part of what it signed in with.
        if let (Route::Ssh { credentials, .. }, Some(lease)) = (&mut route, &lease) {
            *credentials = lease.stamp().to_owned();
        }
        *browse = Some(Browse {
            remote: remote.clone(),
            route,
            _lease: lease,
        });
        Ok(remote)
    }

    /// Run a step that changes nothing, once more if its connection was lost.
    pub(super) async fn reading<T, F>(
        &self,
        active: &Active,
        step: impl Fn(Arc<dyn Remote>) -> F,
    ) -> Result<T>
    where
        F: Future<Output = Result<T>>,
    {
        let remote = self.session(active).await?;
        match step(remote.clone()).await {
            // A server that stays silent is not asked again.
            Err(failure) if failure != FileFailure::Timeout && remote.closed().await => {
                step(self.session(active).await?).await
            }
            result => result,
        }
    }
}

/// Drop sessions that nothing holds or uses any more. Ends when none is left.
async fn sweep(inner: Weak<Cache>, linger: Duration) {
    let pause = SWEEP.min(linger / 4).max(Duration::from_millis(10));
    loop {
        tokio::time::sleep(pause).await;
        let Some(inner) = inner.upgrade() else {
            return;
        };
        let mut peers = lock(&inner.peers);
        peers.by_target.retain(|_, peer| {
            lock(&peer.session.snapshots).retain(|kept| kept.read_at.elapsed() < SNAPSHOT_AGE);
            peer.holds > 0 || peer.calls > 0 || peer.quiet_since.elapsed() < linger
        });
        if peers.by_target.is_empty() {
            peers.sweeping = false;
            return;
        }
    }
}

/// A shell script stands in for SSH.
#[cfg(all(test, unix))]
mod tests {
    use super::*;

    fn fake(script: &str) -> Command {
        let mut command = Command::new("/bin/sh");
        command.args(["-c", script]);
        command
    }
    /// Greets like a server and ends as soon as the first request arrives.
    fn ends_at_the_first_request(end: &str) -> Command {
        fake(&format!(
            "head -c 9 >/dev/null; printf '\\000\\000\\000\\005\\002\\000\\000\\000\\003'; head -c 4 >/dev/null; {end}"
        ))
    }

    #[tokio::test]
    async fn failed_ssh_is_explained_from_its_exit_and_stderr() {
        let command = fake(
            "yes banner | head -c 100000 >&2; echo 'Host key verification failed.' >&2; exit 255",
        );
        let error = over_process(command).await.err().unwrap();
        assert_eq!(error, FileFailure::HostKeyUnknown);
    }
    #[tokio::test]
    async fn an_interrupted_change_over_system_ssh_may_be_incomplete() {
        let lost = "echo 'Timeout, server example.test not responding.' >&2; exit 255";
        for (end, reason) in [
            (lost, Some(SshError::Closed)),
            // The remote SFTP server itself.
            ("exit 1", None),
            ("exit 0", None),
        ] {
            let remote = over_process(ends_at_the_first_request(end)).await.unwrap();
            let error = remote.mkdir("/d/notes").await.unwrap_err();
            assert_eq!(error, FileFailure::Unfinished(reason), "{end}");
            let shown = error.to_string();
            assert!(
                shown.ends_with("Check the destination before retrying."),
                "{shown}"
            );
            assert!(remote.closed().await);
        }
        // Reading changes nothing, and keeps the client's explanation.
        let remote = over_process(ends_at_the_first_request(lost)).await.unwrap();
        let error = remote.resolve("/d/notes").await.unwrap_err();
        assert_eq!(error, FileFailure::Timeout);
    }
    #[tokio::test(start_paused = true)]
    async fn a_silent_server_times_out() {
        let error = over_process(fake("exec sleep 30")).await.err().unwrap();
        assert_eq!(error, FileFailure::Timeout);
    }
}
