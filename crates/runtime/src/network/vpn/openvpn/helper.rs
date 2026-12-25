//! The broker's side of OpenVPN on Windows and macOS. It runs with administrator rights and
//! trusts nothing it receives: neither the request, nor what the client says, nor who connects
//! to the management address. Nothing the client writes leaves it, only codes.
#[cfg(any(windows, target_os = "macos"))]
use super::super::{platform, tunnel::Host};
use super::{
    super::{
        Command, Need, Stdio, TunnelInfo,
        tunnel::protocol::{FromBroker, ToBroker},
    },
    options::{DynamicChallenge, Platform, configuration},
    *,
};
use anyhow::Result;
#[cfg(any(windows, test))]
use std::net::SocketAddr;
use std::{ffi::OsString, net::IpAddr, path::Path};
use tokio::{
    io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt, ReadHalf, WriteHalf},
    process::Child,
    sync::mpsc,
    time::{Instant, sleep_until},
};

/// The longest line of the client that is read. A longer one ends the session.
const LINE: usize = 8 * 1024;

struct Limits {
    /// Until the client has read its configuration and connected to the management address.
    start: Duration,
    /// Until the tunnel is up, without the time in which the user is asked.
    configure: Duration,
    /// After a stop, for a client that is changing routes and DNS.
    settle: Duration,
    /// After `signal SIGTERM`.
    terminate: Duration,
    /// After the operating system's interrupt.
    interrupt: Duration,
    write: Duration,
}
impl Default for Limits {
    fn default() -> Self {
        let seconds = Duration::from_secs;
        Self {
            start: seconds(20),
            configure: seconds(90),
            settle: seconds(10),
            terminate: seconds(10),
            interrupt: seconds(5),
            write: seconds(5),
        }
    }
}

/// What the operating system does for the client process.
trait Owner {
    /// Called before the client gets any input, so before it can do anything.
    fn started(&mut self, child: &Child) -> Result<()>;
    /// Interrupts it and waits. True if it ended by itself.
    fn interrupt(&self, child: &mut Child) -> impl Future<Output = bool>;
}
/// The management address. We listen on it, and the client connects.
trait Door {
    type Stream: AsyncRead + AsyncWrite;
    /// The values of `--management`.
    fn address(&self) -> Vec<OsString>;
    /// The one connection, which must come from this process.
    fn accept(self, pid: u32) -> impl Future<Output = Result<Self::Stream>>;
}

#[cfg(any(windows, target_os = "macos"))]
impl Owner for platform::Lease {
    fn started(&mut self, child: &Child) -> Result<()> {
        Host::started(self, child)
    }
    async fn interrupt(&self, child: &mut Child) -> bool {
        Host::stop(self, child, false).await
    }
}

/// Run one client until it ends. `request` is `ToBroker::OpenVpn`. `commands` brings
/// `Answer` and `Stop`; its end means `Stop`. The last report is `Failed` or `Down`.
#[cfg(any(windows, target_os = "macos"))]
pub(in crate::network::vpn) async fn run(
    request: ToBroker,
    commands: mpsc::Receiver<ToBroker>,
    reports: mpsc::Sender<FromBroker>,
) {
    #[cfg(windows)]
    let found = platform::openvpn().map(|program| (program, None::<std::path::PathBuf>));
    #[cfg(target_os = "macos")]
    let found = platform::openvpn().map(|(program, dns)| (program, Some(dns)));
    let Some((program, dns)) = found else {
        return fail(&reports, &VpnError::missing()).await;
    };
    // Nothing is damaged here: another VPN of rs-termix can still be ending.
    let Ok(owner) = platform::Lease::take().await else {
        return fail(&reports, &VpnError::Activation).await;
    };
    #[cfg(windows)]
    let door = Loopback::open(connection_owner).await;
    #[cfg(target_os = "macos")]
    let door = Socket::open(Path::new("/private/var/run"));
    let Ok(door) = door else {
        return fail(&reports, &VpnError::Activation).await;
    };
    let mut command = Command::new(program);
    command.env_clear().env("LC_ALL", "C");
    platform::prepare(&mut command, false);
    // It has to share our private console, or Ctrl+C would not reach it.
    #[cfg(windows)]
    command.creation_flags(0);
    command.args(arguments(&door.address(), dns.as_deref()));
    let kind = if cfg!(windows) {
        Platform::Windows
    } else {
        Platform::MacOs
    };
    let limits = Limits::default();
    drive(
        command, kind, request, owner, door, commands, reports, limits,
    )
    .await;
}

/// What one step of the dialogue leads to.
type Reply = std::result::Result<(), VpnError>;

async fn fail(reports: &mpsc::Sender<FromBroker>, error: &VpnError) {
    let code = error.code().into();
    let _ = reports.send(FromBroker::Failed { code }).await;
}

/// Everything here is fixed. The arguments after `--config` win over the configuration.
fn arguments(address: &[OsString], dns_updown: Option<&Path>) -> Vec<OsString> {
    let mut args: Vec<OsString> = ["--config", "stdin", "--management"].map(Into::into).into();
    args.extend_from_slice(address);
    args.extend(
        [
            "--management-client",
            "--management-hold",
            "--management-query-passwords",
            "--auth-retry",
            "interact",
            "--auth-nocache",
            "--script-security",
            // 1: only programs of the system, such as `route`. 2: also the one named here.
            if dns_updown.is_some() { "2" } else { "1" },
        ]
        .map(Into::into),
    );
    if let Some(program) = dns_updown {
        args.extend(["--dns-updown".into(), program.into()]);
    }
    args
}

// ---- The management address. ----

/// A socket in a new folder that only this user, root, can enter.
#[cfg(any(target_os = "macos", all(test, unix)))]
struct Socket {
    listener: tokio::net::UnixListener,
    folder: tempfile::TempDir,
}
#[cfg(any(target_os = "macos", all(test, unix)))]
impl Socket {
    const NAME: &str = "management";
    fn open(base: &Path) -> Result<Self> {
        use std::os::unix::fs::PermissionsExt;
        let folder = tempfile::Builder::new()
            .prefix("rs-termix-openvpn-")
            .permissions(std::fs::Permissions::from_mode(0o700))
            .tempdir_in(base)?;
        let listener = tokio::net::UnixListener::bind(folder.path().join(Self::NAME))?;
        Ok(Self { listener, folder })
    }
}
#[cfg(any(target_os = "macos", all(test, unix)))]
impl Door for Socket {
    type Stream = tokio::net::UnixStream;
    fn address(&self) -> Vec<OsString> {
        vec![self.folder.path().join(Self::NAME).into(), "unix".into()]
    }
    async fn accept(self, pid: u32) -> Result<Self::Stream> {
        let (stream, _) = self.listener.accept().await?;
        let peer = stream.peer_cred()?.pid();
        anyhow::ensure!(
            peer.and_then(|peer| u32::try_from(peer).ok()) == Some(pid),
            "Unexpected management client"
        );
        Ok(stream)
    }
}

/// A random port of this computer, which any local program can reach. So only the
/// connection of the client itself is used, and it is held until then.
#[cfg(any(windows, test))]
struct Loopback {
    listener: tokio::net::TcpListener,
    /// The process that owns the connection from the first to the second address.
    owner: fn(SocketAddr, SocketAddr) -> Option<u32>,
}
#[cfg(any(windows, test))]
impl Loopback {
    async fn open(owner: fn(SocketAddr, SocketAddr) -> Option<u32>) -> Result<Self> {
        let listener = tokio::net::TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, 0)).await?;
        Ok(Self { listener, owner })
    }
}
#[cfg(any(windows, test))]
impl Door for Loopback {
    type Stream = tokio::net::TcpStream;
    fn address(&self) -> Vec<OsString> {
        // Without a port the client fails to start.
        let port = self.listener.local_addr().map_or(0, |a| a.port());
        vec!["127.0.0.1".into(), port.to_string().into()]
    }
    async fn accept(self, pid: u32) -> Result<Self::Stream> {
        loop {
            // A stranger gets nothing, and must not keep the client out, not even with a
            // connection that it resets before it is taken. The caller limits the wait.
            let accepted = self.listener.accept().await;
            let Ok((stream, peer)) = accepted else {
                tokio::time::sleep(Duration::from_millis(50)).await;
                continue;
            };
            let local = stream.local_addr();
            if local.is_ok_and(|local| (self.owner)(peer, local) == Some(pid)) {
                return Ok(stream);
            }
        }
    }
}

/// Reads the table of IPv4 connections.
#[cfg(windows)]
fn connection_owner(from: SocketAddr, to: SocketAddr) -> Option<u32> {
    use windows_sys::Win32::{
        NetworkManagement::IpHelper::{
            GetExtendedTcpTable, MIB_TCPROW_OWNER_PID, TCP_TABLE_OWNER_PID_CONNECTIONS,
        },
        Networking::WinSock::AF_INET,
    };
    let (SocketAddr::V4(from), SocketAddr::V4(to)) = (from, to) else {
        return None;
    };
    let mut size = 0u32;
    // The table can grow between two calls.
    for _ in 0..8 {
        // 32-bit units keep the rows aligned.
        let mut table = vec![0u32; (size as usize).div_ceil(4)];
        let place = if table.is_empty() {
            std::ptr::null_mut()
        } else {
            table.as_mut_ptr().cast()
        };
        // SAFETY: the buffer is at least `size` bytes long.
        let result = unsafe {
            GetExtendedTcpTable(
                place,
                &mut size,
                0,
                u32::from(AF_INET),
                TCP_TABLE_OWNER_PID_CONNECTIONS,
                0,
            )
        };
        // ERROR_INSUFFICIENT_BUFFER
        if result == 122 {
            continue;
        }
        if result != 0 || table.is_empty() {
            return None;
        }
        const ROW: usize = std::mem::size_of::<MIB_TCPROW_OWNER_PID>() / 4;
        let rows = table[1..].as_chunks::<ROW>().0;
        for row in rows.iter().take(table[0] as usize) {
            // SAFETY: a row is six 32-bit numbers, and the chunk holds exactly those.
            let row = unsafe { &*row.as_ptr().cast::<MIB_TCPROW_OWNER_PID>() };
            // Addresses and ports are in network order, a port in the lower half.
            let end = |address: u32, port: u32| {
                let port = u16::from_be(port as u16);
                (std::net::Ipv4Addr::from(u32::from_be(address)), port)
            };
            if end(row.dwLocalAddr, row.dwLocalPort) == (*from.ip(), from.port())
                && end(row.dwRemoteAddr, row.dwRemotePort) == (*to.ip(), to.port())
            {
                return Some(row.dwOwningPid);
            }
        }
        return None;
    }
    None
}

// ---- The dialogue. ----

/// A line of the client that matters. Its text goes no further, except a question of the
/// server.
enum Line {
    Hold,
    NeedAuth,
    NeedKey,
    /// Another password that we do not know.
    NeedOther,
    AuthFailed(Zeroizing<String>),
    KeyFailed,
    State(State),
    Fatal,
    Traffic(u64, u64),
    /// It refused one of our lines, and may quote it.
    Refused,
}
#[derive(Debug, PartialEq)]
enum State {
    Resolving,
    /// No answer of the server so far.
    Contacting,
    SigningIn,
    /// Waits for the server's settings. Nothing of this computer is changed yet.
    Pulling,
    Configuring,
    Connected(TunnelEnds),
    NotConfigured,
    Reconnecting(Reason),
    Exiting(Reason),
}
#[derive(Debug, PartialEq)]
struct TunnelEnds {
    address: Option<IpAddr>,
    address6: Option<IpAddr>,
    server: Option<IpAddr>,
}
#[derive(Clone, Copy, Debug, PartialEq)]
enum Reason {
    Auth,
    Tls,
    Other,
}

fn parse(line: &str) -> Option<Line> {
    if line.starts_with("ERROR:") {
        return Some(Line::Refused);
    }
    let (kind, rest) = line.strip_prefix('>')?.split_once(':')?;
    Some(match kind {
        "HOLD" => Line::Hold,
        "FATAL" => Line::Fatal,
        "BYTECOUNT" => {
            let (received, sent) = rest.split_once(',')?;
            Line::Traffic(received.parse().ok()?, sent.parse().ok()?)
        }
        "PASSWORD" => {
            if let Some(what) = rest.strip_prefix("Need '") {
                match what.split('\'').next() {
                    Some("Auth") => Line::NeedAuth,
                    Some("Private Key") => Line::NeedKey,
                    _ => Line::NeedOther,
                }
            } else {
                let what = rest.strip_prefix("Verification Failed: '")?;
                match what.split_once('\'')? {
                    ("Auth", reason) => {
                        // ` ['REASON']`, written by the server.
                        let reason = reason.trim().strip_prefix("['");
                        let reason = reason.and_then(|r| r.strip_suffix("']"));
                        Line::AuthFailed(Zeroizing::new(reason.unwrap_or_default().into()))
                    }
                    ("Private Key", _) => Line::KeyFailed,
                    _ => return None,
                }
            }
        }
        "STATE" => {
            // TIME,NAME,DETAIL,IPV4,SERVER,PORT,LOCAL,PORT,IPV6
            let fields: Vec<&str> = rest.split(',').collect();
            let detail = fields.get(2).copied().unwrap_or_default();
            let ip = |index: usize| fields.get(index)?.parse::<IpAddr>().ok();
            let reason = match detail {
                "auth-failure" => Reason::Auth,
                "tls-error" => Reason::Tls,
                _ => Reason::Other,
            };
            Line::State(match *fields.get(1)? {
                "RESOLVE" => State::Resolving,
                "TCP_CONNECT" | "WAIT" => State::Contacting,
                "AUTH" => State::SigningIn,
                "GET_CONFIG" => State::Pulling,
                "ASSIGN_IP" | "ADD_ROUTES" => State::Configuring,
                "CONNECTED" if detail == "SUCCESS" => State::Connected(TunnelEnds {
                    address: ip(3).filter(IpAddr::is_ipv4),
                    address6: ip(8).filter(IpAddr::is_ipv6),
                    server: ip(4),
                }),
                // Also another word for "with errors".
                "CONNECTED" => State::NotConfigured,
                "RECONNECTING" => State::Reconnecting(reason),
                "EXITING" => State::Exiting(reason),
                _ => return None,
            })
        }
        _ => return None,
    })
}

/// `NAME "TYPE" "VALUE"` with the client's escapes. None: the value cannot be sent.
fn answer(name: &str, kind: &str, value: &str) -> Option<Zeroizing<String>> {
    fits(value).ok()?;
    // The full size up front, so that no copy of the value is left behind.
    let size = name.len() + kind.len() + 2 * value.len() + 7;
    let mut line = Zeroizing::new(String::with_capacity(size));
    line.extend([name, " \"", kind, "\" \""]);
    for c in value.chars() {
        if matches!(c, '"' | '\\') {
            line.push('\\');
        }
        line.push(c);
    }
    line.push_str("\"\n");
    Some(line)
}

/// Lines of the client. An error is the end of them, or a line that is too long.
struct Lines<S> {
    input: ReadHalf<S>,
    /// What was read and not returned yet. It can quote a password.
    buffer: Zeroizing<Vec<u8>>,
}
impl<S: AsyncRead> Lines<S> {
    fn new(input: ReadHalf<S>) -> Self {
        let buffer = Zeroizing::new(Vec::with_capacity(2 * LINE));
        Self { input, buffer }
    }
    /// Safe to cancel.
    async fn next(&mut self) -> std::result::Result<Zeroizing<String>, ()> {
        loop {
            if let Some(end) = self.buffer.iter().position(|b| *b == b'\n') {
                if end > LINE {
                    return Err(());
                }
                let line = self.buffer[..end].strip_suffix(b"\r");
                let line = line.unwrap_or(&self.buffer[..end]);
                let line = Zeroizing::new(String::from_utf8_lossy(line).into_owned());
                self.buffer.drain(..=end);
                return Ok(line);
            }
            if self.buffer.len() > LINE {
                return Err(());
            }
            let mut chunk = Zeroizing::new([0u8; 1024]);
            match self.input.read(&mut *chunk).await {
                Ok(n @ 1..) => self.buffer.extend_from_slice(&chunk[..n]),
                _ => return Err(()),
            }
        }
    }
}

/// Why the dialogue is over. The client may still run.
enum End {
    /// The user, or the end of the channel.
    Stop,
    Failed(VpnError),
}
use End::{Failed, Stop};

/// Returns when the client has to stop. The end of the channel means that too.
async fn stop_command(commands: &mut mpsc::Receiver<ToBroker>) {
    while let Some(ToBroker::Answer { .. }) = commands.recv().await {}
}

#[allow(clippy::too_many_arguments)]
async fn drive<D: Door>(
    mut command: Command,
    platform: Platform,
    request: ToBroker,
    mut owner: impl Owner,
    door: D,
    mut commands: mpsc::Receiver<ToBroker>,
    reports: mpsc::Sender<FromBroker>,
    limits: Limits,
) {
    let ToBroker::OpenVpn {
        spec,
        material,
        username,
        password,
        passphrase,
    } = request
    else {
        return fail(&reports, &VpnError::Internal).await;
    };
    let username = username.map(Zeroizing::new);
    let given = [
        username.as_ref().map(|u| u.as_str()),
        password.as_ref().map(|p| p.as_str()),
        passphrase.as_ref().map(|p| p.as_str()),
    ];
    if given.into_iter().flatten().any(|v| fits(v).is_err()) {
        return fail(&reports, &VpnError::Internal).await;
    }
    let text = match configuration(&spec, &material, platform) {
        Ok(text) => text,
        Err(error) => return fail(&reports, &error.into()).await,
    };
    drop(material);
    command
        .stdin(Stdio::piped())
        // Its log can quote the server, and nobody reads it.
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .kill_on_drop(true);
    let Ok(mut child) = command.spawn() else {
        return fail(&reports, &VpnError::Activation).await;
    };
    let (Ok(()), Some(mut input), Some(pid)) =
        (owner.started(&child), child.stdin.take(), child.id())
    else {
        // It has no configuration yet, so it did nothing.
        let _ = child.kill().await;
        return fail(&reports, &VpnError::Activation).await;
    };

    let connect = async {
        input.write_all(text.as_bytes()).await?;
        input.shutdown().await?;
        drop(input);
        door.accept(pid).await
    };
    let stream = tokio::select! {
        biased;
        () = stop_command(&mut commands) => Err(Stop),
        stream = timeout(limits.start, connect) => match stream {
            Ok(Ok(stream)) => Ok(stream),
            _ => Err(Failed(VpnError::Activation)),
        },
        _ = child.wait() => Err(Failed(VpnError::Activation)),
    };
    drop(text);
    let stream = match stream {
        Ok(stream) => stream,
        Err(end) => {
            // It waits until we release it, so even after a kill there is nothing to undo.
            finish::<D::Stream>(&mut child, None, &owner, &limits).await;
            return match end {
                Stop => drop(reports.send(FromBroker::Down { clean: true }).await),
                Failed(error) => fail(&reports, &error).await,
            };
        }
    };

    let (input, output) = tokio::io::split(stream);
    let mut session = Session {
        lines: Lines::new(input),
        output,
        reports: &reports,
        limits: &limits,
        code: spec.challenge.is_some(),
        username,
        password,
        passphrase,
        remotes: spec.remotes,
        stage: None,
        info: None,
        waiting: false,
        configuring: false,
        sent: false,
        question: None,
        reply: None,
        asked: false,
        held: false,
        wanted: false,
        answered: false,
        failures: 0,
    };
    let end = session.run(&mut commands).await;
    let settled = !matches!(end, Stop) || session.settle().await;
    let Session { lines, output, .. } = session;
    let stream = Some((lines.input, output));
    let clean = finish(&mut child, stream, &owner, &limits).await && settled;
    match end {
        Stop => drop(reports.send(FromBroker::Down { clean }).await),
        // Routes and DNS that may be left matter more than the reason.
        Failed(_) if !clean => fail(&reports, &VpnError::Cleanup).await,
        Failed(error) => fail(&reports, &error).await,
    }
}

/// True if the client ended by itself, and so undid its routes and DNS.
async fn finish<S: AsyncRead + AsyncWrite>(
    child: &mut Child,
    stream: Option<(ReadHalf<S>, WriteHalf<S>)>,
    owner: &impl Owner,
    limits: &Limits,
) -> bool {
    let connected = stream.is_some();
    // The client blocks if nobody reads what it says.
    let talk = async {
        if let Some((mut input, mut output)) = stream {
            let stop = output.write_all(b"signal SIGTERM\n");
            let mut nowhere = tokio::io::sink();
            let _ = tokio::join!(stop, tokio::io::copy(&mut input, &mut nowhere));
        }
        std::future::pending::<()>().await;
    };
    let ladder = async {
        if connected && let Ok(Ok(status)) = timeout(limits.terminate, child.wait()).await {
            // Its code says nothing, but a crash has none, or a negative one on Windows.
            return status.code().is_some_and(|code| code >= 0);
        }
        if let Ok(ended) = timeout(limits.interrupt, owner.interrupt(child)).await {
            return ended;
        }
        let _ = child.start_kill();
        let _ = timeout(limits.interrupt, child.wait()).await;
        false
    };
    tokio::select! {
        ended = ladder => ended,
        () = talk => false,
    }
}

/// The dialogue with one client. No `Debug`: it carries secrets, which it keeps to the end
/// because the client asks again after each reconnect of its own.
struct Session<'a, S> {
    lines: Lines<S>,
    output: WriteHalf<S>,
    reports: &'a mpsc::Sender<FromBroker>,
    limits: &'a Limits,
    username: Option<Zeroizing<String>>,
    password: Option<Zeroizing<String>>,
    passphrase: Option<Zeroizing<String>>,
    /// Signing in takes a one-time code, so the password works only once.
    code: bool,
    remotes: Vec<Remote>,
    /// The last one reported.
    stage: Option<Stage>,
    /// Set as soon as the tunnel is up.
    info: Option<TunnelInfo>,
    /// It was up and reconnects.
    waiting: bool,
    /// It is changing routes and DNS.
    configuring: bool,
    /// The password was given at least once.
    sent: bool,
    /// The user is being asked. Until the answer, the client is held.
    question: Option<DynamicChallenge>,
    /// The username and password that answer the server's question.
    reply: Option<(Zeroizing<String>, Zeroizing<String>)>,
    /// The server has asked a question.
    asked: bool,
    /// The client waits for a release, or for the password.
    held: bool,
    wanted: bool,
    /// The current server has said something.
    answered: bool,
    /// Servers that answered, but without a secure connection.
    failures: usize,
}
impl<S: AsyncRead + AsyncWrite> Session<'_, S> {
    async fn run(&mut self, commands: &mut mpsc::Receiver<ToBroker>) -> End {
        for line in ["state on\n", "bytecount 2\n", "hold release\n"] {
            if let Err(error) = self.send(line).await {
                return Failed(error);
            }
        }
        let mut deadline = Instant::now() + self.limits.configure;
        loop {
            let done = tokio::select! {
                biased;
                command = commands.recv() => match command {
                    Some(ToBroker::Answer { value }) => {
                        deadline = Instant::now() + self.limits.configure;
                        self.answered(&value).await
                    }
                    _ => return Stop,
                },
                line = self.lines.next() => match line {
                    Ok(line) => self.line(&line).await,
                    // The end of the client, or a line that is too long.
                    Err(()) => Err(self.over()),
                },
                () = sleep_until(deadline), if self.info.is_none() && self.question.is_none() => {
                    Err(VpnError::Timeout)
                }
            };
            if let Err(error) = done {
                return Failed(error);
            }
        }
    }

    /// After a stop. Interrupting a client that changes routes and DNS could leave them.
    /// False: it did not finish in time.
    async fn settle(&mut self) -> bool {
        let finished = async {
            while self.configuring {
                match self.lines.next().await.map(|line| parse(&line)) {
                    // Up, or it gave up on this server or altogether.
                    Ok(Some(Line::State(
                        State::Connected(_)
                        | State::NotConfigured
                        | State::Reconnecting(_)
                        | State::Exiting(_),
                    ))) => self.configuring = false,
                    Ok(_) => (),
                    Err(()) => return,
                }
            }
        };
        timeout(self.limits.settle, finished).await.is_ok()
    }

    /// The end of the client without a better reason.
    fn over(&self) -> VpnError {
        if self.info.is_some() {
            VpnError::Lost
        } else {
            VpnError::Activation
        }
    }
    /// The server refused what was sent.
    fn refused(&self) -> VpnError {
        if self.info.is_some() && self.code {
            // The code was right once, and works only once.
            VpnError::NeedsSignIn(Need::Code)
        } else {
            VpnError::Rejected
        }
    }

    async fn send(&mut self, line: &str) -> Reply {
        let write = self.output.write_all(line.as_bytes());
        match timeout(self.limits.write, write).await {
            Ok(Ok(())) => Ok(()),
            _ => Err(self.over()),
        }
    }
    async fn send_answer(&mut self, name: &str, kind: &str, value: &str) -> Reply {
        let line = answer(name, kind, value).ok_or(VpnError::Internal)?;
        self.send(&line).await
    }
    async fn report(&self, report: FromBroker) {
        let _ = self.reports.send(report).await;
    }
    async fn enter(&mut self, stage: Stage) {
        if self.info.is_none() && self.stage.replace(stage) != Some(stage) {
            self.report(FromBroker::Stage(stage)).await;
        }
    }

    /// What the client waits for, unless the user is still being asked.
    async fn proceed(&mut self) -> Reply {
        if self.question.is_some() {
            return Ok(());
        }
        if std::mem::take(&mut self.held) {
            self.send("hold release\n").await?;
        }
        if !std::mem::take(&mut self.wanted) {
            return Ok(());
        }
        let (username, password) = match self.reply.take() {
            Some(reply) => reply,
            None if self.code && self.sent => return Err(VpnError::NeedsSignIn(Need::Code)),
            None => self
                .username
                .clone()
                .zip(self.password.clone())
                .ok_or(VpnError::NeedsSignIn(Need::Password))?,
        };
        self.sent = true;
        self.send_answer("username", "Auth", &username).await?;
        self.send_answer("password", "Auth", &password).await
    }
    /// The user's answer. One that nobody waits for any more is dropped.
    async fn answered(&mut self, value: &str) -> Reply {
        let Some(question) = self.question.take() else {
            return Ok(());
        };
        let username = Zeroizing::new(question.username.clone());
        self.reply = Some((username, question.password(value)?));
        self.proceed().await
    }

    /// The server asks something after it saw the password.
    async fn challenge(&mut self, text: &str) -> Reply {
        if self.info.is_some() {
            return Err(VpnError::NeedsSignIn(Need::Code));
        }
        // Again: the code was wrong.
        if std::mem::replace(&mut self.asked, true) {
            return Err(VpnError::Rejected);
        }
        let question = DynamicChallenge::parse(text)?;
        self.code = true;
        if !question.required {
            let username = Zeroizing::new(question.username.clone());
            self.reply = Some((username, question.password("")?));
            return Ok(());
        }
        self.report(FromBroker::Challenge {
            text: question.text.clone(),
            echo: question.echo,
        })
        .await;
        self.question = Some(question);
        Ok(())
    }

    async fn line(&mut self, line: &str) -> Reply {
        let Some(line) = parse(line) else {
            return Ok(());
        };
        match line {
            Line::Hold => {
                self.held = true;
                self.proceed().await?;
            }
            Line::NeedAuth => {
                self.wanted = true;
                self.proceed().await?;
            }
            Line::NeedKey => {
                let passphrase = self.passphrase.clone().ok_or(VpnError::PassphraseWrong)?;
                self.send_answer("password", "Private Key", &passphrase)
                    .await?;
            }
            Line::NeedOther => return Err(VpnError::PromptUnknown(String::new())),
            Line::KeyFailed => return Err(VpnError::PassphraseWrong),
            Line::AuthFailed(reason) if reason.starts_with("CRV1:") => {
                self.challenge(&reason).await?;
            }
            // The server is busy, or its own session token is too old. The client goes on.
            Line::AuthFailed(reason)
                if reason.starts_with("TEMP") || reason.starts_with("SESSION:") => {}
            Line::AuthFailed(_) => return Err(self.refused()),
            // It waits for another answer, for ever.
            Line::Fatal | Line::Refused => return Err(self.over()),
            Line::Traffic(r#in, out) => {
                if self.info.is_some() {
                    self.report(FromBroker::Traffic { r#in, out }).await;
                }
            }
            Line::State(state) => self.state(state).await?,
        }
        Ok(())
    }

    async fn state(&mut self, state: State) -> Reply {
        match state {
            State::Resolving => self.enter(Stage::Resolving).await,
            State::Contacting => self.enter(Stage::SigningIn).await,
            State::SigningIn => {
                self.answered = true;
                self.enter(Stage::SigningIn).await;
            }
            // The server can take long, and a stop need not wait for it.
            State::Pulling => self.enter(Stage::Configuring).await,
            State::Configuring => {
                self.configuring = true;
                self.enter(Stage::Configuring).await;
            }
            State::Connected(ends) => {
                self.configuring = false;
                self.connected(ends).await;
            }
            State::NotConfigured => {
                self.configuring = false;
                return Err(VpnError::Configuration);
            }
            State::Reconnecting(reason) => {
                self.configuring = false;
                let answered = std::mem::take(&mut self.answered);
                if self.info.is_some() {
                    if !std::mem::replace(&mut self.waiting, true) {
                        self.report(FromBroker::Interrupted).await;
                    }
                } else if reason == Reason::Tls && answered {
                    // Without an answer it is a timeout. The next server may be better.
                    self.failures += 1;
                    if self.failures >= self.remotes.len() {
                        return Err(VpnError::Tls);
                    }
                }
            }
            State::Exiting(Reason::Auth) => return Err(self.refused()),
            State::Exiting(Reason::Tls) if self.info.is_none() => return Err(VpnError::Tls),
            State::Exiting(_) => return Err(self.over()),
        }
        Ok(())
    }

    async fn connected(&mut self, ends: TunnelEnds) {
        let host = &self.remotes[0].host;
        let server = if self.remotes.iter().all(|remote| remote.host == *host) {
            host.clone()
        } else {
            // The client does not say which name it used.
            ends.server.map(|ip| ip.to_string()).unwrap_or_default()
        };
        let info = TunnelInfo {
            address: ends.address,
            address6: ends.address6,
            server,
            ..TunnelInfo::default()
        };
        let Some(before) = self.info.replace(info.clone()) else {
            return self.report(FromBroker::Up(info)).await;
        };
        if std::mem::take(&mut self.waiting) {
            self.report(FromBroker::Resumed).await;
        }
        let shown = |info: &TunnelInfo| (info.address, info.address6, info.server.clone());
        if shown(&before) != shown(&info) {
            self.report(FromBroker::Info(info)).await;
        }
    }
}

/// The scripted client is a shell.
#[cfg(all(test, unix))]
mod tests;
#[cfg(test)]
mod address_tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering::SeqCst};

    #[test]
    fn the_arguments_are_fixed() {
        let text = |args: Vec<OsString>| {
            let args: Vec<_> = args.into_iter().map(|a| a.into_string().unwrap()).collect();
            args.join(" ")
        };
        let common = "--management-client --management-hold --management-query-passwords \
            --auth-retry interact --auth-nocache --script-security";
        assert_eq!(
            text(arguments(&["127.0.0.1".into(), "4242".into()], None)),
            format!("--config stdin --management 127.0.0.1 4242 {common} 1")
        );
        assert_eq!(
            text(arguments(
                &["/run/x".into(), "unix".into()],
                Some(Path::new("/fixed/dns"))
            )),
            format!("--config stdin --management /run/x unix {common} 2 --dns-updown /fixed/dns")
        );
    }

    #[tokio::test]
    async fn only_the_client_itself_gets_the_management_port() {
        // The first one belongs to somebody else and is dropped without a word.
        static CALLS: AtomicUsize = AtomicUsize::new(0);
        let door = Loopback::open(|_, _| {
            Some(if CALLS.fetch_add(1, SeqCst) == 0 {
                7
            } else {
                8
            })
        })
        .await
        .unwrap();
        let address = door.address();
        let port: u16 = address[1].to_str().unwrap().parse().unwrap();
        assert!(address[0] == "127.0.0.1" && port != 0);
        let mut stranger = tokio::net::TcpStream::connect(("127.0.0.1", port))
            .await
            .unwrap();
        let client = tokio::net::TcpStream::connect(("127.0.0.1", port))
            .await
            .unwrap();
        let accepted = timeout(Duration::from_secs(10), door.accept(8))
            .await
            .unwrap()
            .unwrap();
        assert_eq!(accepted.peer_addr().unwrap(), client.local_addr().unwrap());
        let mut byte = [0];
        assert!(matches!(stranger.read(&mut byte).await, Ok(0) | Err(_)));
    }

    #[cfg(windows)]
    #[tokio::test]
    async fn the_system_knows_the_owner_of_a_connection() {
        let door = Loopback::open(connection_owner).await.unwrap();
        let address = door.listener.local_addr().unwrap();
        let client = tokio::net::TcpStream::connect(address).await.unwrap();
        let own = std::process::id();
        assert_eq!(
            connection_owner(client.local_addr().unwrap(), address),
            Some(own)
        );
        assert!(door.accept(own).await.is_ok());
        assert_eq!(connection_owner(address, address), None);
    }
}
