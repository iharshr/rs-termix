//! Interactive terminals. The built-in engine opens a shell channel on a shared
//! connection and reconnects it. System OpenSSH runs in a local PTY instead.
use crate::{
    identity::Identity,
    ssh::{
        Backoff, Broker, Engine, EngineChoice, Exit, Interaction, Purpose, Shell, ShellControl,
        ShellRequest, SshError, Target,
    },
};
use axum::extract::ws::{Message, WebSocket};
use futures_util::{Sink, SinkExt, Stream, StreamExt};
use portable_pty::{CommandBuilder, MasterPty, PtySize, native_pty_system};
use rs_termix_core::{Endpoint, Host, PreparedScript};
use serde::Deserialize;
use std::{
    collections::VecDeque,
    io::{Read, Write},
    path::PathBuf,
    sync::{Arc, Mutex, OnceLock, mpsc as blocking},
    time::{Duration, Instant},
};
use tokio::sync::{mpsc, watch};

/// Pieces of input waiting for the remote side. A full queue makes `send` wait.
const INPUT_QUEUE: usize = 256;
const OUTPUT_QUEUE: usize = 16;
/// Input is passed on in pieces of this size.
const PIECE: usize = 32 * 1024;
/// Input the gateway takes from the socket ahead of the remote side. Reading on
/// is what notices a closed browser tab.
const READ_AHEAD: usize = 4 * 1024 * 1024;
/// The largest WebSocket message a browser may send, such as one paste.
pub(super) const MESSAGE_LIMIT: usize = 4 * 1024 * 1024;
/// A ConPTY stays open after its process has ended, so on Windows the process
/// itself is checked. Elsewhere the end of its output reports the end.
const CHILD_POLL: Duration = if cfg!(windows) {
    Duration::from_millis(200)
} else {
    Duration::from_secs(3600)
};

// Set once by the local CLI, never from a saved profile or an HTTP request.
static SSH_FLAGS: OnceLock<Vec<String>> = OnceLock::new();

fn ssh_path(path: PathBuf) -> anyhow::Result<String> {
    let path = std::path::absolute(path)?;
    anyhow::ensure!(path.is_file(), "SSH file does not exist");
    let value = path
        .to_str()
        .ok_or_else(|| anyhow::anyhow!("Invalid SSH path"))?;
    #[cfg(windows)]
    let value = value.replace('\\', "/");
    anyhow::ensure!(
        !value.contains(['"', '%', '$', '\\']) && !value.chars().any(char::is_control),
        "Unsupported characters in SSH file path"
    );
    Ok(value.to_string())
}

pub(super) fn configure(identity: Option<PathBuf>, known: Option<PathBuf>) -> anyhow::Result<()> {
    let mut args = Vec::new();
    if let Some(path) = identity {
        args.extend([
            "-i".into(),
            ssh_path(path)?,
            "-oIdentitiesOnly=yes".into(),
            "-oIdentityAgent=none".into(),
        ]);
    }
    if let Some(path) = known {
        args.extend([
            format!("-oUserKnownHostsFile=\"{}\"", ssh_path(path)?),
            "-oGlobalKnownHostsFile=none".into(),
            "-oStrictHostKeyChecking=yes".into(),
            "-oUpdateHostKeys=no".into(),
        ]);
    }
    SSH_FLAGS
        .set(args)
        .map_err(|_| anyhow::anyhow!("SSH is already configured"))
}

pub(super) fn flags() -> &'static [String] {
    SSH_FLAGS.get().map(Vec::as_slice).unwrap_or_default()
}

#[cfg(unix)]
pub(super) fn ssh_binary() -> &'static str {
    "/usr/bin/ssh"
}
#[cfg(windows)]
pub(super) fn ssh_binary() -> &'static str {
    r"C:\Windows\System32\OpenSSH\ssh.exe"
}

/// OpenSSH joins its remote arguments and passes them through the account's
/// login shell. Keep the path out of that shell's syntax entirely. POSIX printf
/// decodes the UTF-8 bytes once inside /bin/sh. Never type into an auth prompt.
fn directory_command(directory: &str) -> anyhow::Result<String> {
    use std::fmt::Write as _;
    anyhow::ensure!(
        rs_termix_core::valid_directory(directory),
        "Invalid remote directory"
    );
    // A relative name such as "-P" must remain a path even for a shell
    // without "cd --". Physical resolution follows SFTP symlink/.. semantics.
    let prefix = if directory.starts_with('/') { "" } else { "./" };
    let mut encoded = String::with_capacity(5 * (prefix.len() + directory.len()));
    for byte in prefix.bytes().chain(directory.bytes()) {
        write!(encoded, "\\0{byte:03o}")?;
    }
    Ok(format!(
        r#"exec /bin/sh -c 'dir=$(printf "%b" "$1") && [ -n "$dir" ] && CDPATH= cd -P "$dir" && exec "${{SHELL:-/bin/sh}}" -i' rs-termix '{encoded}'"#
    ))
}

fn ssh_command(
    host: &Host,
    directory: Option<&str>,
    identity: Option<&Identity>,
) -> anyhow::Result<CommandBuilder> {
    ssh_with_remote_command(
        host,
        directory.map(directory_command).transpose()?,
        identity,
    )
}

// Send the reviewed source as a single, quoted argument to the remote shell.
// Never write it to a PTY where a host-key or password prompt could consume it.
// A separate outer shell reports status even when the script uses "exit".
fn script_command(body: &str) -> String {
    let quoted = body.replace('\'', "'\\''");
    format!(
        r#"exec /bin/sh -c '/bin/sh -c "$1" rs-termix; status=$?; printf "\n[rs-termix] Exit status %s\n" "$status"; exit "$status"' rs-termix '{quoted}'"#
    )
}

fn ssh_with_remote_command(
    host: &Host,
    remote: Option<String>,
    identity: Option<&Identity>,
) -> anyhow::Result<CommandBuilder> {
    anyhow::ensure!(
        rs_termix_core::valid_address(&host.address)
            && rs_termix_core::valid_username(&host.username)
            && host.port > 0,
        "Invalid profile"
    );
    // Fixed system location avoids PATH hijacking. An empty environment prevents
    // service credentials, tokens, and loader overrides reaching the subprocess.
    let mut cmd = CommandBuilder::new(ssh_binary());
    cmd.env_clear();
    cmd.env("TERM", "xterm-256color");
    // Only the local agent is available for authentication. Forwarding stays off.
    if let Some(socket) = std::env::var_os("SSH_AUTH_SOCK") {
        cmd.env("SSH_AUTH_SOCK", socket);
    }
    #[cfg(unix)]
    cmd.env("PATH", "/usr/bin:/bin");
    #[cfg(windows)]
    {
        cmd.env("SystemRoot", r"C:\Windows");
        cmd.env("WINDIR", r"C:\Windows");
        cmd.env("PATH", r"C:\Windows\System32");
    }
    cmd.args(crate::identity::flags(identity));
    if remote.is_some() {
        // OpenSSH normally disables PTYs when given a remote command.
        cmd.arg("-t");
    }
    cmd.args([
        "-F",
        "none",
        "-o",
        "StrictHostKeyChecking=ask",
        "-o",
        "ForwardAgent=no",
        "-o",
        "ClearAllForwardings=yes",
        "-o",
        "PermitLocalCommand=no",
        // Notice a dead connection within about 45 seconds.
        "-o",
        "ServerAliveInterval=15",
        "-o",
        "ServerAliveCountMax=2",
        "-o",
        "EscapeChar=none",
        "-l",
        &host.username,
        "-p",
        &host.port.to_string(),
        "--",
        &host.address,
    ]);
    if let Some(remote) = remote {
        cmd.arg(remote);
    }
    Ok(cmd)
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Resize {
    cols: u16,
    rows: u16,
}

pub(super) enum Launch {
    Shell { directory: Option<String> },
    Script(PreparedScript),
}
impl Launch {
    fn command(&self, host: &Host) -> Result<Option<String>, SshError> {
        match self {
            Self::Shell { directory } => directory
                .as_deref()
                .map(directory_command)
                .transpose()
                .map_err(|_| SshError::HostInvalid),
            Self::Script(script) => match script.command_for(host) {
                Ok(body) => Ok(Some(script_command(body))),
                Err(_) => Err(SshError::HostChanged),
            },
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub(super) enum State {
    Connecting,
    Open,
    /// Waiting for, or making, this automatic attempt. Enter starts one now.
    Reconnecting {
        attempt: u32,
        delay_ms: u64,
    },
    /// No more automatic attempts. Enter starts one that may ask the user.
    Lost(SshError),
    /// The remote side ended. The exit code is missing after a signal.
    Ended {
        exit: Option<u32>,
    },
    Failed(SshError),
}
impl State {
    fn last(&self) -> bool {
        matches!(self, Self::Ended { .. } | Self::Failed(_))
    }
    /// The control message for the browser.
    fn frame(&self) -> serde_json::Value {
        use serde_json::json;
        let problem = |state: &str, error: &SshError| {
            let mut frame = json!({
                "type": "state", "state": state,
                "code": error.code(), "message": error.message(),
            });
            if let Some(key) = crate::ssh::http::host_key(error) {
                frame["hostKey"] = key;
            }
            frame
        };
        match self {
            Self::Connecting => json!({"type": "state", "state": "connecting"}),
            Self::Open => json!({"type": "state", "state": "open"}),
            Self::Reconnecting { attempt, delay_ms } => json!({
                "type": "state", "state": "reconnecting",
                "attempt": attempt, "delayMs": delay_ms,
            }),
            Self::Lost(error) => problem("lost", error),
            Self::Ended { exit } => json!({"type": "state", "state": "ended", "exit": exit}),
            Self::Failed(error) => problem("failed", error),
        }
    }
}

enum Event {
    /// The output of the process ended.
    Closed,
    /// The session was dropped.
    Stop,
}
enum Backend {
    /// A local OpenSSH process and the thread that waits for it.
    Child {
        events: blocking::Sender<Event>,
        supervisor: Option<std::thread::JoinHandle<()>>,
    },
    Task(tokio::task::AbortHandle),
}
impl Drop for Backend {
    fn drop(&mut self) {
        match self {
            // Returns once the process is reaped.
            Self::Child { events, supervisor } => {
                let _ = events.send(Event::Stop);
                if let Some(supervisor) = supervisor.take() {
                    let _ = supervisor.join();
                }
            }
            Self::Task(task) => task.abort(),
        }
    }
}

/// One owner per tab. Dropping it ends the shell, also while it is still
/// connecting. The output ends after the last state was published.
pub(super) struct Session {
    input: mpsc::Sender<Vec<u8>>,
    size: watch::Sender<(u16, u16)>,
    state: watch::Receiver<State>,
    _backend: Backend,
}
impl Session {
    /// Another way to the same input, for a task that outlives its borrow.
    /// It does not keep the session's input open.
    #[cfg(any(feature = "desktop", test))]
    pub(super) fn writer(&self) -> Writer {
        Writer(self.input.downgrade())
    }
    pub(super) fn state(&self) -> watch::Receiver<State> {
        self.state.clone()
    }
    /// For callers that cannot wait. False if the input was not taken.
    #[cfg(any(feature = "desktop", test))]
    pub(super) fn write(&self, bytes: Vec<u8>) -> bool {
        queue(&self.input, bytes)
    }
    /// Waits until there is room. False once the session is over.
    pub(super) async fn send(&self, bytes: Vec<u8>) -> bool {
        for piece in bytes.chunks(PIECE) {
            if self.input.send(piece.to_vec()).await.is_err() {
                return false;
            }
        }
        true
    }
    /// Only the latest size counts, so this never has to wait.
    pub(super) fn resize(&self, cols: u16, rows: u16) -> bool {
        cols > 0 && rows > 0 && self.size.send((cols, rows)).is_ok()
    }
}

#[cfg(any(feature = "desktop", test))]
fn queue(input: &mpsc::Sender<Vec<u8>>, bytes: Vec<u8>) -> bool {
    bytes.len() <= 65536 && input.try_send(bytes).is_ok()
}

/// Writes the input of a session from elsewhere. Everything fails once the
/// session is dropped. The sender is weak because a local process's input
/// thread only ends when the channel closes.
#[cfg(any(feature = "desktop", test))]
#[derive(Clone)]
pub(super) struct Writer(mpsc::WeakSender<Vec<u8>>);
#[cfg(any(feature = "desktop", test))]
impl Writer {
    /// Never waits, for replies to the program. False if the bytes were not
    /// queued: the queue is full, they are too many or the session is over.
    pub(super) fn write(&self, bytes: Vec<u8>) -> bool {
        self.0.upgrade().is_some_and(|input| queue(&input, bytes))
    }
    /// Waits until there is room, for large pastes. False once the session is
    /// over; a part may have been sent by then.
    pub(super) async fn send(&self, bytes: Vec<u8>) -> bool {
        for piece in bytes.chunks(PIECE) {
            // Upgraded for each piece, so a long paste does not hold it open.
            let Some(input) = self.0.upgrade() else {
                return false;
            };
            if input.send(piece.to_vec()).await.is_err() {
                return false;
            }
        }
        true
    }
    /// Waits until nothing is queued, so that `write` has all of the room again.
    /// False once the session is over.
    pub(super) async fn drained(&self) -> bool {
        let Some(input) = self.0.upgrade() else {
            return false;
        };
        input.reserve_many(INPUT_QUEUE).await.is_ok()
    }
}

/// The far end of a session's channels.
struct Ports {
    input: mpsc::Receiver<Vec<u8>>,
    size: watch::Receiver<(u16, u16)>,
    output: mpsc::Sender<Vec<u8>>,
    state: watch::Sender<State>,
}

/// Returns at once; the connection proceeds in the background. Dropping the
/// session cancels it, including any open question.
pub(super) fn connect(
    engine: Engine,
    host: Host,
    launch: Launch,
) -> (Session, mpsc::Receiver<Vec<u8>>) {
    let (session, output, mut ports) = wires();
    let task = tokio::spawn(async move {
        let result = drive(&engine, host, launch, &mut ports).await;
        ports.end(result);
    });
    (session(task.abort_handle()), output)
}

type Attach = Box<dyn FnOnce(tokio::task::AbortHandle) -> Session + Send>;
/// Both ends of a session. The first part waits for the task that serves it.
fn wires() -> (Attach, mpsc::Receiver<Vec<u8>>, Ports) {
    let (input, input_rx) = mpsc::channel(INPUT_QUEUE);
    let (size, size_rx) = watch::channel((80, 24));
    let (output_tx, output) = mpsc::channel(OUTPUT_QUEUE);
    let (state_tx, state) = watch::channel(State::Connecting);
    let ports = Ports {
        input: input_rx,
        size: size_rx,
        output: output_tx,
        state: state_tx,
    };
    let session = |task| Session {
        input,
        size,
        state,
        _backend: Backend::Task(task),
    };
    (Box::new(session), output, ports)
}
/// A session whose input nobody reads, until the test does.
#[cfg(all(test, feature = "desktop"))]
pub(super) fn unread() -> (Session, mpsc::Receiver<Vec<u8>>) {
    let (session, _output, ports) = wires();
    let task = tokio::spawn(std::future::pending::<()>());
    (session(task.abort_handle()), ports.input)
}
impl Ports {
    /// The last state, then the end of the output.
    fn end(self, result: Result<Option<u32>, SshError>) {
        self.state.send_replace(match result {
            Ok(exit) => State::Ended { exit },
            Err(error) => State::Failed(error),
        });
    }
}

async fn drive(
    engine: &Engine,
    host: Host,
    launch: Launch,
    ports: &mut Ports,
) -> Result<Option<u32>, SshError> {
    let target = Target::new(&host)?;
    match engine.route(&target).await? {
        EngineChoice::Builtin => {
            let opener = Opener {
                engine,
                target: &target,
                command: launch.command(&host)?,
                script: matches!(launch, Launch::Script(_)),
            };
            builtin(&opener, ports).await
        }
        EngineChoice::System => system(engine, &target, host, launch, ports).await,
    }
}

/// A shell in a container, ready to start. `target` and `script` run it on a
/// server, `local` on this device.
#[derive(Clone)]
pub(crate) struct ContainerLaunch {
    pub target: Option<Host>,
    pub local: Option<CommandBuilder>,
    pub script: Option<String>,
    /// For the tab's title.
    pub label: String,
}

/// An image without a shell, or without the program, ends like this at once.
const NO_PROGRAM_WITHIN: Duration = Duration::from_secs(2);
const NO_PROGRAM: &str = "[rs-termix] This container has no shell. Enter another program to run.";

/// OpenSSH runs in a terminal from the start, so the time of signing in cannot
/// be told from the time of the program. The server measures it instead.
fn timed_on_server(script: &str) -> String {
    let limit = NO_PROGRAM_WITHIN.as_secs();
    let body = format!(
        "s=$(date +%s); ({script}); c=$?; case $c in 126|127) \
         [ $(($(date +%s) - s)) -lt {limit} ] && printf '\\n%s\\n' '{NO_PROGRAM}';; esac; exit $c"
    );
    format!("exec /bin/sh -c '{}'", body.replace('\'', "'\\''"))
}

/// Like [`connect`]. Like a script, it is never reconnected by itself.
pub(super) fn connect_container(
    engine: Engine,
    launch: ContainerLaunch,
) -> (Session, mpsc::Receiver<Vec<u8>>) {
    let (session, output, mut ports) = wires();
    let task = tokio::spawn(async move {
        let mut states = ports.state.subscribe();
        let mut opened = None;
        let mut server_tells = false;
        let result = {
            let run = drive_container(&engine, launch, &mut ports, &mut server_tells);
            tokio::pin!(run);
            loop {
                tokio::select! {
                    biased;
                    result = &mut run => break result,
                    _ = states.wait_for(|s| *s == State::Open), if opened.is_none() => {
                        opened = Some(Instant::now());
                    }
                }
            }
        };
        // It can end before it was seen as open.
        let quick = match opened {
            Some(at) => at.elapsed() < NO_PROGRAM_WITHIN,
            None => *states.borrow() == State::Open,
        };
        if quick && !server_tells && matches!(result, Ok(Some(126 | 127))) {
            let line = format!("\r\n{NO_PROGRAM}\r\n");
            let _ = ports.output.send(line.into_bytes()).await;
        }
        ports.end(result);
    });
    (session(task.abort_handle()), output)
}

async fn drive_container(
    engine: &Engine,
    launch: ContainerLaunch,
    ports: &mut Ports,
    server_tells: &mut bool,
) -> Result<Option<u32>, SshError> {
    if let Some(command) = launch.local {
        let started = tokio::task::spawn_blocking(move || start(command, None));
        let Ok(Ok((session, output))) = started.await else {
            let line = b"\r\nCannot start the Docker CLI on this device.\r\n".to_vec();
            let _ = ports.output.send(line).await;
            return Err(SshError::Internal);
        };
        return Ok(attached(session, output, ports).await);
    }
    let (Some(host), Some(script)) = (launch.target, launch.script) else {
        return Err(SshError::Internal);
    };
    let target = Target::new(&host)?;
    match engine.route(&target).await? {
        EngineChoice::Builtin => {
            let opener = Opener {
                engine,
                target: &target,
                command: Some(script),
                script: true,
            };
            builtin(&opener, ports).await
        }
        EngineChoice::System => {
            let identity = resolve_identity(engine, &target, &host).await?;
            *server_tells = true;
            let script = timed_on_server(&script);
            let started = tokio::task::spawn_blocking(move || {
                let command = ssh_with_remote_command(&host, Some(script), identity.as_ref())?;
                start(command, identity)
            });
            openssh(started.await, ports).await
        }
    }
}

/// Input typed while there is no shell is dropped, never replayed.
async fn discard(input: &mut mpsc::Receiver<Vec<u8>>) {
    while input.recv().await.is_some() {}
    std::future::pending().await
}
/// The Enter key alone, so that a paste does not reconnect by accident.
async fn enter(input: &mut mpsc::Receiver<Vec<u8>>) {
    while let Some(bytes) = input.recv().await {
        if matches!(bytes.as_slice(), b"\r" | b"\n" | b"\r\n") {
            return;
        }
    }
    std::future::pending().await
}

enum Remote {
    Shell(ShellControl),
    Child(OffRuntime),
}
impl Remote {
    async fn write(&self, bytes: Vec<u8>) -> bool {
        match self {
            Self::Shell(shell) => shell.write(bytes).await.is_ok(),
            Self::Child(child) => child.session().send(bytes).await,
        }
    }
    async fn resize(&self, (cols, rows): (u16, u16)) -> bool {
        match self {
            Self::Shell(shell) => shell.resize(cols, rows).await.is_ok(),
            Self::Child(child) => child.session().resize(cols, rows),
        }
    }
}
/// Ending a process blocks, so it never happens on a runtime thread.
struct OffRuntime(Option<Session>, tokio::runtime::Handle);
impl OffRuntime {
    fn new(session: Session) -> Self {
        Self(Some(session), tokio::runtime::Handle::current())
    }
    fn session(&self) -> &Session {
        self.0.as_ref().expect("taken only on drop")
    }
}
impl Drop for OffRuntime {
    fn drop(&mut self) {
        let session = self.0.take();
        self.1.spawn_blocking(move || drop(session));
    }
}

/// Copy until the output ends. Input, sizes and output wait independently: a
/// program that echoes a large paste needs its output read meanwhile.
async fn pump(ports: &mut Ports, output: &mut mpsc::Receiver<Vec<u8>>, remote: &Remote) {
    let Ports {
        input,
        size,
        output: screen,
        ..
    } = ports;
    let outgoing = async {
        while let Some(bytes) = output.recv().await {
            if screen.send(bytes).await.is_err() {
                return;
            }
        }
    };
    let incoming = async {
        while let Some(bytes) = input.recv().await {
            if !remote.write(bytes).await {
                break;
            }
        }
        std::future::pending::<()>().await
    };
    let sizes = async {
        while size.changed().await.is_ok() {
            let latest = *size.borrow_and_update();
            if !remote.resize(latest).await {
                break;
            }
        }
        std::future::pending::<()>().await
    };
    tokio::select! {
        _ = outgoing => {}
        _ = incoming => {}
        _ = sizes => {}
    }
}

struct Opened {
    shell: Shell,
    closed: watch::Receiver<Option<SshError>>,
    notice: Option<&'static str>,
}

/// Everything needed to open the same shell again.
struct Opener<'a> {
    engine: &'a Engine,
    target: &'a Target,
    command: Option<String>,
    script: bool,
}
impl Opener<'_> {
    async fn open(
        &self,
        size: &mut watch::Receiver<(u16, u16)>,
        ask: Interaction,
    ) -> Result<Opened, SshError> {
        let mut again = !self.script;
        loop {
            let lease = self.engine.connect(self.target, ask).await?;
            let (cols, rows) = *size.borrow_and_update();
            let request = ShellRequest {
                cols,
                rows,
                command: self.command.clone(),
            };
            match lease.shell(request).await {
                Ok(shell) => {
                    return Ok(Opened {
                        shell,
                        closed: lease.closed(),
                        notice: lease.notice(),
                    });
                }
                // The shared connection had just ended. A script is not tried
                // twice, because it may have started.
                Err(SshError::Closed) if again => again = false,
                Err(error) => return Err(error),
            }
        }
    }
}

/// Undo what a program that lost its terminal may have left behind, then mark
/// where the new shell starts, directly below the old text.
///
/// Leaving the alternate screen restores the cursor saved on the main screen,
/// even if the main screen is already active (xterm.js), hence the first save.
/// Resetting the scroll region moves the cursor, hence the second.
const SEPARATOR: &[u8] = b"\x1b7\x1b[?1049l\x1b7\x1b[r\x1b[?6l\x1b8\x1b[0m\x1b(B\
\x1b[4l\x1b[?1l\x1b>\x1b[?7h\x1b[?25h\
\x1b[?1000l\x1b[?1002l\x1b[?1003l\x1b[?1004l\x1b[?1006l\x1b[?2004l\
\r\n\x1b[J--- Reconnected. This is a new shell. ---\r\n";

async fn builtin(opener: &Opener<'_>, ports: &mut Ports) -> Result<Option<u32>, SshError> {
    let ask = Interaction::Ask(Purpose::Terminal);
    let mut opened = tokio::select! {
        opened = opener.open(&mut ports.size, ask) => opened?,
        _ = discard(&mut ports.input) => return Err(SshError::Cancelled),
    };
    let mut backoff = Backoff::terminal();
    loop {
        if let Some(notice) = opened.notice {
            let line = format!("[rs-termix] {notice}\r\n").into_bytes();
            let _ = ports.output.send(line).await;
        }
        ports.state.send_replace(State::Open);
        let since = Instant::now();
        let mut shell = opened.shell;
        let remote = Remote::Shell(shell.control.clone());
        pump(ports, &mut shell.output, &remote).await;
        if ports.output.is_closed() {
            return Err(SshError::Cancelled);
        }
        if let Ok(exit) = shell.exit.await {
            return Ok(match exit {
                Exit::Code(code) => Some(code),
                Exit::Signal(_) | Exit::Unknown => None,
            });
        }
        let error = opened.closed.borrow().clone().unwrap_or(SshError::Closed);
        log::warn!(
            "terminal connection lost: {} (host {})",
            error.code(),
            opener.target.host_id.as_deref().unwrap_or("quick")
        );
        if opener.script {
            return Err(error);
        }
        backoff.lasted(since.elapsed());
        opened = reconnect(opener, &mut backoff, error, ports).await;
        let _ = ports.output.send(SEPARATOR.to_vec()).await;
    }
}

/// Automatic attempts are silent and stop at the first error that needs the
/// user. Enter starts an attempt that may ask. If that one finds the server
/// still away, the automatic attempts go on where they were.
async fn reconnect(
    opener: &Opener<'_>,
    backoff: &mut Backoff,
    mut error: SshError,
    ports: &mut Ports,
) -> Opened {
    let Ports {
        input, size, state, ..
    } = ports;
    loop {
        let unused = backoff.clone();
        let delay = if error.retryable() {
            backoff.next()
        } else {
            None
        };
        let silent = if let Some(delay) = delay {
            state.send_replace(State::Reconnecting {
                attempt: backoff.attempt(),
                delay_ms: delay.as_millis().try_into().unwrap_or(u64::MAX),
            });
            let delay = if cfg!(test) { delay / 20 } else { delay };
            let attempt = async {
                tokio::time::sleep(delay).await;
                opener.open(size, Interaction::Silent).await
            };
            tokio::select! {
                result = attempt => Some(result),
                _ = enter(input) => {
                    // Pressing Enter often must not use up the attempts.
                    *backoff = unused;
                    None
                }
            }
        } else {
            state.send_replace(State::Lost(error));
            enter(input).await;
            None
        };
        let result = match silent {
            Some(result) => result,
            None => {
                state.send_replace(State::Connecting);
                let result = tokio::select! {
                    result = opener.open(size, Interaction::Ask(Purpose::Terminal)) => result,
                    _ = discard(input) => Err(SshError::Cancelled),
                };
                if result.is_ok() {
                    *backoff = Backoff::terminal();
                }
                result
            }
        };
        match result {
            Ok(opened) => return opened,
            Err(e) => error = e,
        }
    }
}

/// OpenSSH asks its own questions inside the terminal.
async fn system(
    engine: &Engine,
    target: &Target,
    host: Host,
    launch: Launch,
    ports: &mut Ports,
) -> Result<Option<u32>, SshError> {
    let identity = resolve_identity(engine, target, &host).await?;
    let started = tokio::task::spawn_blocking(move || start_openssh(&host, &launch, identity));
    openssh(started.await, ports).await
}
/// The key of the saved host, ready for OpenSSH.
async fn resolve_identity(
    engine: &Engine,
    target: &Target,
    host: &Host,
) -> Result<Option<Identity>, SshError> {
    Ok(if let Some(id) = &target.host_id {
        let endpoint = Endpoint::from(host);
        let identity = crate::identity::resolve(engine.store(), &endpoint).await;
        // Resolving also fails for a removed or retargeted host. Checked last,
        // so that a change in between is not reported as a locked key.
        let saved = engine.store().get_host(id).await;
        let saved = saved.map_err(|_| SshError::Internal)?;
        if saved.is_none_or(|saved| Endpoint::from(&saved) != endpoint) {
            return Err(SshError::HostChanged);
        }
        identity.map_err(|_| SshError::KeyLocked)?
    } else {
        None
    })
}
type Started = anyhow::Result<(Session, mpsc::Receiver<Vec<u8>>)>;
async fn openssh(
    started: Result<Started, tokio::task::JoinError>,
    ports: &mut Ports,
) -> Result<Option<u32>, SshError> {
    let Ok(Ok((session, output))) = started else {
        let _ = ports
            .output
            .send(
                b"\r\nCannot start OpenSSH. Check that it is installed on this device.\r\n"
                    .to_vec(),
            )
            .await;
        return Err(SshError::Internal);
    };
    Ok(attached(session, output, ports).await)
}
fn start_openssh(
    host: &Host,
    launch: &Launch,
    identity: Option<Identity>,
) -> anyhow::Result<(Session, mpsc::Receiver<Vec<u8>>)> {
    match launch {
        Launch::Shell { directory } => open(host, directory.as_deref(), identity),
        Launch::Script(script) => open_script(host, script, identity),
    }
}
/// Run a local process as this session until it ends.
async fn attached(
    session: Session,
    mut output: mpsc::Receiver<Vec<u8>>,
    ports: &mut Ports,
) -> Option<u32> {
    let mut state = session.state();
    let (cols, rows) = *ports.size.borrow_and_update();
    session.resize(cols, rows);
    let remote = Remote::Child(OffRuntime::new(session));
    ports.state.send_replace(State::Open);
    pump(ports, &mut output, &remote).await;
    if ports.output.is_closed() {
        return None;
    }
    match state.wait_for(State::last).await.as_deref() {
        Ok(State::Ended { exit }) => *exit,
        _ => None,
    }
}

pub(super) fn open(
    host: &Host,
    directory: Option<&str>,
    identity: Option<Identity>,
) -> anyhow::Result<(Session, mpsc::Receiver<Vec<u8>>)> {
    start(ssh_command(host, directory, identity.as_ref())?, identity)
}

pub(super) fn open_script(
    host: &Host,
    script: &PreparedScript,
    identity: Option<Identity>,
) -> anyhow::Result<(Session, mpsc::Receiver<Vec<u8>>)> {
    let command = script_command(script.command_for(host)?);
    start(
        ssh_with_remote_command(host, Some(command), identity.as_ref())?,
        identity,
    )
}

fn start(
    command: CommandBuilder,
    identity: Option<Identity>,
) -> anyhow::Result<(Session, mpsc::Receiver<Vec<u8>>)> {
    start_polled(command, identity, CHILD_POLL)
}

type Master = Arc<Mutex<Option<Box<dyn MasterPty + Send>>>>;

fn start_polled(
    command: CommandBuilder,
    identity: Option<Identity>,
    poll: Duration,
) -> anyhow::Result<(Session, mpsc::Receiver<Vec<u8>>)> {
    let pair = native_pty_system().openpty(PtySize {
        rows: 24,
        cols: 80,
        pixel_width: 0,
        pixel_height: 0,
    })?;
    let mut reader = pair.master.try_clone_reader()?;
    let mut writer = pair.master.take_writer()?;
    let child = pair.slave.spawn_command(command)?;
    drop(pair.slave);
    let master: Master = Arc::new(Mutex::new(Some(pair.master)));
    let (events, happened) = blocking::channel();
    let (state_tx, state) = watch::channel(State::Open);
    let supervisor = {
        let master = master.clone();
        std::thread::spawn(move || {
            let exit = supervise(child, &happened, poll);
            // The process is gone and needs its key no longer.
            drop(identity);
            // Closing a ConPTY is what ends its output. That can wait for a slow
            // reader, which must not hold up whoever drops the session.
            let pty = master.lock().unwrap_or_else(|e| e.into_inner()).take();
            state_tx.send_replace(State::Ended { exit });
            if cfg!(windows) {
                std::thread::spawn(move || drop(pty));
            }
        })
    };
    let (output_tx, output_rx) = mpsc::channel::<Vec<u8>>(OUTPUT_QUEUE);
    let closed = events.clone();
    tokio::task::spawn_blocking(move || {
        let mut buf = [0; 8192];
        loop {
            match reader.read(&mut buf) {
                Ok(0) | Err(_) => break,
                Ok(n) => {
                    if output_tx.blocking_send(buf[..n].to_vec()).is_err() {
                        break;
                    }
                }
            }
        }
        let _ = closed.send(Event::Closed);
    });
    let (input, mut input_rx) = mpsc::channel::<Vec<u8>>(INPUT_QUEUE);
    tokio::task::spawn_blocking(move || {
        while let Some(bytes) = input_rx.blocking_recv() {
            if writer
                .write_all(&bytes)
                .and_then(|_| writer.flush())
                .is_err()
            {
                break;
            }
        }
    });
    let (size, mut sizes) = watch::channel((80, 24));
    tokio::spawn(async move {
        while sizes.changed().await.is_ok() {
            let (cols, rows) = *sizes.borrow_and_update();
            let master = master.lock().unwrap_or_else(|e| e.into_inner());
            let Some(master) = master.as_ref() else {
                break;
            };
            let _ = master.resize(PtySize {
                rows,
                cols,
                pixel_width: 0,
                pixel_height: 0,
            });
        }
    });
    Ok((
        Session {
            input,
            size,
            state,
            _backend: Backend::Child {
                events,
                supervisor: Some(supervisor),
            },
        },
        output_rx,
    ))
}

/// Wait for the process, or end it with the session. None if it was killed.
fn supervise(
    mut child: Box<dyn portable_pty::Child + Send + Sync>,
    events: &blocking::Receiver<Event>,
    poll: Duration,
) -> Option<u32> {
    let mut closed: Option<Instant> = None;
    loop {
        let wait = if closed.is_some() {
            poll.min(Duration::from_millis(20))
        } else {
            poll
        };
        match events.recv_timeout(wait) {
            Ok(Event::Closed) => closed = Some(Instant::now()),
            Err(blocking::RecvTimeoutError::Timeout) => {}
            Ok(Event::Stop) | Err(blocking::RecvTimeoutError::Disconnected) => break,
        }
        match child.try_wait() {
            Ok(Some(status)) => return Some(status.exit_code()),
            Ok(None) => {}
            Err(_) => break,
        }
        // Without a terminal there is nothing left to wait for.
        if closed.is_some_and(|at| at.elapsed() > Duration::from_secs(2)) {
            break;
        }
    }
    stop_child(&mut *child);
    None
}

/// Serve a browser through the engine.
pub(super) async fn run(
    socket: WebSocket,
    engine: Engine,
    host: Host,
    directory: Option<String>,
    script: Option<PreparedScript>,
) {
    let label = Target::new(&host).map(|t| t.label()).unwrap_or_default();
    let launch = match script {
        Some(script) => Launch::Script(script),
        None => Launch::Shell { directory },
    };
    let prompts = engine.prompts().clone();
    let (session, output) = connect(engine, host, launch);
    let (sink, stream) = socket.split();
    bridge(sink, stream, session, output, (prompts, label)).await;
}

/// Serve a browser a shell in a container.
pub(super) async fn run_container(socket: WebSocket, engine: Engine, launch: ContainerLaunch) {
    let host = launch.target.as_ref();
    let label = host.and_then(|host| Target::new(host).ok());
    let label = label.map(|target| target.label()).unwrap_or_default();
    let prompts = engine.prompts().clone();
    let (session, output) = connect_container(engine, launch);
    let (sink, stream) = socket.split();
    bridge(sink, stream, session, output, (prompts, label)).await;
}

/// Connect a socket to a session until either ends. The page also gets control
/// messages: states, and a hint when a question for this destination is open.
async fn bridge(
    mut sink: impl Sink<Message> + Unpin,
    stream: impl Stream<Item = Result<Message, axum::Error>> + Unpin,
    session: Session,
    mut output: mpsc::Receiver<Vec<u8>>,
    questions: (Broker, String),
) {
    tokio::select! {
        _ = to_browser(&mut sink, &session, &mut output, questions) => {}
        _ = from_browser(stream, &session) => {}
    }
    drop(output);
    let _ = tokio::task::spawn_blocking(move || drop(session)).await;
    let _ = tokio::time::timeout(Duration::from_secs(1), sink.close()).await;
}

fn text(value: serde_json::Value) -> Message {
    Message::Text(value.to_string().into())
}

/// A slow browser slows the remote side down. It never ends the session.
async fn to_browser<S: Sink<Message> + Unpin>(
    sink: &mut S,
    session: &Session,
    output: &mut mpsc::Receiver<Vec<u8>>,
    questions: (Broker, String),
) -> Result<(), S::Error> {
    let mut state = session.state();
    let (broker, label) = questions;
    let mut asked = broker.subscribe();
    let mut hinted = std::collections::HashSet::new();
    // Fails once the browser is gone, even while no input can be read.
    let every = Duration::from_secs(30);
    let mut alive = tokio::time::interval_at(tokio::time::Instant::now() + every, every);
    alive.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    state.mark_changed();
    loop {
        // A question can be older than this session, or appear with a state.
        asked.borrow_and_update();
        let open = *state.borrow() == State::Open;
        let ids: Vec<_> = broker
            .list()
            .into_iter()
            .filter(|p| !open && p.target == label)
            .map(|p| p.id)
            .collect();
        for id in ids {
            if hinted.insert(id) {
                sink.send(text(serde_json::json!({"type": "prompt"})))
                    .await?;
            }
        }
        tokio::select! {
            bytes = output.recv() => match bytes {
                Some(bytes) => sink.send(Message::Binary(bytes.into())).await?,
                None => break,
            },
            Ok(()) = state.changed() => {
                let now = state.borrow_and_update().clone();
                // The last state follows the last output.
                if !now.last() {
                    sink.send(text(now.frame())).await?;
                }
            }
            Ok(()) = asked.changed() => {}
            _ = alive.tick() => sink.send(Message::Ping(Default::default())).await?,
        }
    }
    let last = state.wait_for(State::last).await.map(|s| s.frame());
    if let Ok(frame) = last {
        sink.send(text(frame)).await?;
    }
    Ok(())
}

/// Ends with the socket, the session or a malformed message. Pings are answered
/// by the WebSocket library.
async fn from_browser(
    mut stream: impl Stream<Item = Result<Message, axum::Error>> + Unpin,
    session: &Session,
) {
    let mut queue = VecDeque::<Vec<u8>>::new();
    let mut queued = 0;
    let mut sending = None;
    loop {
        if sending.is_none()
            && let Some(bytes) = queue.pop_front()
        {
            queued -= bytes.len();
            sending = Some(Box::pin(session.send(bytes)));
        }
        tokio::select! {
            sent = async {
                match &mut sending {
                    Some(sending) => sending.await,
                    None => std::future::pending().await,
                }
            } => {
                sending = None;
                if !sent {
                    // The session is over. Its last output still has to arrive.
                    std::future::pending::<()>().await;
                }
            }
            message = stream.next(), if queued < READ_AHEAD => match message {
                Some(Ok(Message::Binary(bytes))) if bytes.is_empty() => {}
                Some(Ok(Message::Binary(bytes))) => {
                    queued += bytes.len();
                    queue.push_back(bytes.to_vec());
                }
                Some(Ok(Message::Text(text))) if text.len() <= 128 => {
                    match serde_json::from_str::<Resize>(&text) {
                        Ok(Resize { cols: cols @ 1..=1000, rows: rows @ 1..=1000 }) => {
                            session.resize(cols, rows);
                        }
                        _ => return,
                    }
                }
                Some(Ok(Message::Ping(_) | Message::Pong(_))) => {}
                _ => return,
            }
        }
    }
}

fn stop_child(child: &mut dyn portable_pty::Child) {
    let _ = child.kill();
    let _ = child.wait();
}

#[cfg(test)]
mod tests {
    use super::*;
    /// What OpenSSH runs for a container shell: the server says that there is
    /// no shell, however long signing in took.
    #[cfg(unix)]
    #[test]
    fn the_server_times_a_missing_shell() {
        for (script, told) in [
            ("exec sh -c 'exit 126'", true),
            ("exec sh -c 'exit 3'", false),
            ("exec sh -c 'sleep 4; exit 127'", false),
        ] {
            let run = std::process::Command::new("/bin/sh")
                .args(["-c", &timed_on_server(script)])
                .output()
                .unwrap();
            let shown = String::from_utf8_lossy(&run.stdout);
            assert_eq!(shown.contains(NO_PROGRAM), told, "{script}: {shown}");
            assert_ne!(run.status.code(), Some(0), "{script}");
        }
    }
    #[cfg(unix)]
    #[tokio::test]
    async fn script_runs_exact_body_in_its_directory_and_reports_status() {
        use rs_termix_core::{NewHost, NewScript, ScriptRun, Store};
        let root = std::env::temp_dir().join(format!("termix-script-{}", uuid::Uuid::new_v4()));
        let folder = "-雪's $folder";
        std::fs::create_dir_all(root.join(folder)).unwrap();
        let store = Store::open(&root.join("test.sqlite")).await.unwrap();
        let host = store
            .add_host(NewHost {
                name: "Demo".into(),
                address: "example.invalid".into(),
                username: "user".into(),
                port: 22,
                folder: String::new(),
                tags: vec![],
                pinned: false,
            })
            .await
            .unwrap();
        let script = store
            .save_script(
                &host,
                None,
                NewScript {
                    name: "Directory".into(),
                    directory: folder.into(),
                    command: "pwd -P\nprintf '%s' \"$RS_label\"\nexit 7".into(),
                },
            )
            .await
            .unwrap();
        let value = "one's $HOME; $(echo changed) * \\ \"";
        let values = vec![value.to_owned()];
        let preview = script.preview(&values).unwrap();
        let run = ScriptRun {
            id: script.id,
            revision: script.revision,
            values,
            preview,
        };
        let script = store.prepare_script(&host, &run).await.unwrap();
        let remote = script_command(script.command_for(&host).unwrap());
        let argv = ssh_with_remote_command(&host, Some(remote.clone()), None).unwrap();
        assert!(argv.get_argv().iter().any(|arg| arg == "-t"));
        assert_eq!(argv.get_argv().last().unwrap().to_string_lossy(), remote);
        let run = || {
            std::process::Command::new("/bin/sh")
                .env_clear()
                .current_dir(&root)
                .arg("-c")
                .arg(&remote)
                .output()
                .unwrap()
        };
        let output = run();
        assert_eq!(output.status.code(), Some(7));
        assert_eq!(
            String::from_utf8(output.stdout).unwrap(),
            format!(
                "{}\n{value}\n[rs-termix] Exit status 7\n",
                root.join(folder).canonicalize().unwrap().display()
            )
        );
        std::fs::remove_dir(root.join(folder)).unwrap();
        let missing = run();
        assert_eq!(missing.status.code(), Some(1));
        assert_eq!(missing.stdout, b"\n[rs-termix] Exit status 1\n");
        drop(store);
        std::fs::remove_dir_all(root).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn starting_directory_preserves_literal_bytes_or_refuses_to_open() {
        use std::process::{Command, Stdio};
        let root = std::env::temp_dir().join(format!("termix-cd-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir(&root).unwrap();
        let run = |path: &str| {
            // Exercise the fixed command with a clean, local POSIX shell. No
            // OpenSSH configuration, user shell profile or real host is used.
            let mut shell = Command::new("/bin/sh")
                .env_clear()
                .env("SHELL", "/bin/sh")
                .env("CDPATH", "/")
                .current_dir(&root)
                .arg("-c")
                .arg(directory_command(path).unwrap())
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .stderr(Stdio::null())
                .spawn()
                .unwrap();
            let _ = shell.stdin.take().unwrap().write_all(b"pwd -P\nexit\n");
            shell.wait_with_output().unwrap()
        };
        for leaf in ["  a'b$HOME; (雪) \"*\"  ", "-P", "-", r#"a\b $(echo hi)"#] {
            let folder = root.join(leaf);
            std::fs::create_dir(&folder).unwrap();
            for path in [leaf, folder.to_str().unwrap()] {
                let output = run(path);
                assert!(output.status.success());
                assert_eq!(
                    String::from_utf8(output.stdout).unwrap(),
                    format!("{}\n", folder.canonicalize().unwrap().display())
                );
            }
        }
        let missing = run("missing");
        assert!(!missing.status.success());
        assert!(missing.stdout.is_empty());
        std::fs::remove_dir_all(root).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn local_child_is_killed_and_reaped() {
        let pair = native_pty_system()
            .openpty(PtySize {
                rows: 24,
                cols: 80,
                pixel_width: 0,
                pixel_height: 0,
            })
            .unwrap();
        let mut cmd = CommandBuilder::new("/bin/sleep");
        cmd.arg("30");
        let mut child = pair.slave.spawn_command(cmd).unwrap();
        stop_child(&mut *child);
        assert!(child.try_wait().unwrap().is_some());
    }
    #[test]
    fn fixed_binary_and_empty_environment() {
        let h = Host {
            id: "test".into(),
            name: "test".into(),
            address: "example.invalid".into(),
            port: 22,
            username: "root".into(),
            folder: String::new(),
            tags: vec![],
            pinned: false,
        };
        let cmd = ssh_command(&h, None, None).unwrap();
        assert_eq!(
            cmd.get_env("TERM"),
            Some(std::ffi::OsStr::new("xterm-256color"))
        );
        assert!(cmd.get_env("OPENAI_API_KEY").is_none());
        assert!(cmd.get_env("LD_PRELOAD").is_none());
        assert_eq!(cmd.get_argv()[0], ssh_binary());
        assert_eq!(cmd.get_argv().last().unwrap(), "example.invalid");
        assert!(!cmd.get_argv().iter().any(|arg| arg == "-t"));
        let in_folder = ssh_command(&h, Some("a folder"), None).unwrap();
        let args = in_folder.get_argv();
        assert!(args.iter().any(|arg| arg == "-t"));
        assert_eq!(args[args.len() - 2], "example.invalid");
        assert_eq!(
            args.last().unwrap().to_string_lossy(),
            directory_command("a folder").unwrap()
        );
        assert!(ssh_command(&h, Some("/bad\npath"), None).is_err());
        let mut invalid = h;
        invalid.address = "user@host".into();
        assert!(ssh_command(&invalid, None, None).is_err());
    }

    /// Sizes are in pieces of input, the unit of the queue.
    #[tokio::test]
    async fn a_writer_never_blocks_sends_in_order_and_ends_with_its_session() {
        let (attach, _output, mut ports) = wires();
        let session = attach(tokio::spawn(async {}).abort_handle());
        let writer = session.writer();

        for _ in 0..INPUT_QUEUE {
            assert!(writer.write(b"r".to_vec()));
        }
        assert!(!writer.write(b"full".to_vec()));
        for _ in 0..INPUT_QUEUE {
            assert_eq!(ports.input.try_recv().unwrap(), b"r");
        }
        assert!(ports.input.try_recv().is_err());

        // More than the queue holds.
        let paste: Vec<u8> = (0..(INPUT_QUEUE + 3) * PIECE)
            .map(|i| (i % 251) as u8)
            .collect();
        let sending = tokio::spawn({
            let (writer, paste) = (writer.clone(), paste.clone());
            async move { writer.send(paste).await }
        });
        let mut got = Vec::new();
        while got.len() < paste.len() {
            got.extend(ports.input.recv().await.unwrap());
        }
        assert!(sending.await.unwrap());
        assert!(got == paste);

        drop(session);
        assert!(!writer.write(b"late".to_vec()));
        assert!(!writer.send(b"late".to_vec()).await);
        // The writer does not hold the channel open.
        assert_eq!(ports.input.recv().await, None);
    }

    /// Against the desktop's terminal core. The web has the same cases in
    /// xterm.js.
    #[cfg(feature = "desktop")]
    #[test]
    fn the_separator_goes_directly_below_the_old_text() {
        use rs_termix_term::{Core, Palette, Rgb, Rgba, Size};
        const MARK: &str = "--- Reconnected. This is a new shell. ---";
        let palette = Palette {
            background: Rgb::default(),
            foreground: Rgb::default(),
            cursor: Rgb::default(),
            cursor_text: Rgb::default(),
            selection: Rgba::default(),
            selection_text: Rgb::default(),
            matched: Rgba::default(),
            match_line: Rgb::default(),
            match_current: Rgb::default(),
            match_current_text: Rgb::default(),
            ansi: [Rgb::default(); 16],
        };
        let size = Size {
            columns: 80,
            rows: 10,
            cell: (8, 17),
        };
        let after = |left_behind: &str| {
            let mut core = Core::new(size, 20, palette.clone());
            core.feed(left_behind.as_bytes());
            core.feed(SEPARATOR);
            // As in a new terminal: main screen, no mouse, focus or paste modes.
            let fresh = Core::new(size, 20, palette.clone()).modes();
            assert_eq!(core.modes(), fresh, "{left_behind:?}");
            core
        };
        let program = "\x1b[H\x1b[2Jfull screen\x1b[3;7r\x1b[?1000h\x1b[?2004h\x1b[10;1Hstatus";
        for (case, left_behind) in [
            ("half full", "one\r\ntwo".to_owned()),
            ("scroll region", "one\r\ntwo\x1b[3;7r\x1b[2;4H".to_owned()),
            ("1049", format!("one\r\ntwo\x1b[?1049h{program}")),
            ("47", format!("one\r\ntwo\x1b[?47h{program}")),
        ] {
            let text = after(&left_behind).text();
            assert_eq!(text, format!("one\ntwo\n{MARK}"), "{case}");
        }

        let lines: String = (0..100).map(|i| format!("\r\nline {i}")).collect();
        let core = after(&lines);
        assert_eq!(core.scrolled(), (0, 20), "full history");
        let text = core.text();
        assert!(
            text.ends_with(&format!("line 98\nline 99\n{MARK}")),
            "{text}"
        );
    }

    use crate::ssh::{
        Answer, AuthChange, Prompt, PromptKind, decode,
        testing::{Account, Lab, Reply, Server, agreeable, eventually, options, secret},
    };

    const LIMIT: Duration = Duration::from_secs(20);
    const PASS: &str = "synthetic";
    const PLAIN: &str = include_str!("ssh/testdata/openssh_ed25519");
    const PROTECTED: &str = include_str!("ssh/testdata/openssh_ed25519_encrypted");

    fn shell() -> Launch {
        Launch::Shell { directory: None }
    }
    async fn reach(state: &mut watch::Receiver<State>, what: impl Fn(&State) -> bool) -> State {
        match tokio::time::timeout(LIMIT, state.wait_for(|s| what(s))).await {
            Ok(Ok(state)) => return state.clone(),
            Ok(Err(_)) => {}
            Err(_) => {}
        }
        panic!("last state: {:?}", *state.borrow());
    }
    /// Reads until the text appears and returns everything.
    async fn until(output: &mut mpsc::Receiver<Vec<u8>>, text: &str) -> String {
        let mut all = vec![];
        loop {
            let bytes = tokio::time::timeout(LIMIT, output.recv()).await;
            all.extend(bytes.expect("output in time").expect("more output"));
            let seen = String::from_utf8_lossy(&all);
            if seen.contains(text) {
                return seen.into_owned();
            }
        }
    }
    async fn rest(output: &mut mpsc::Receiver<Vec<u8>>) -> Vec<u8> {
        let mut all = vec![];
        while let Some(bytes) = tokio::time::timeout(LIMIT, output.recv()).await.unwrap() {
            all.extend(bytes);
        }
        all
    }

    #[tokio::test]
    async fn password_shell_resizes_and_reports_its_exit() {
        let server = Server::start(Account::password("right")).await;
        let lab = Lab::new(options()).await;
        let host = lab.trusted(&server).await;
        let _user = lab.answer(|prompt| {
            assert!(matches!(prompt.kind, PromptKind::Password { .. }));
            Some(secret("right", false))
        });
        let (session, mut output) = connect(lab.engine.clone(), host, shell());
        let mut state = session.state();
        assert_eq!(*state.borrow(), State::Connecting);
        // Before there is a connection. Used for the request itself.
        assert!(session.resize(132, 43));
        assert!(!session.resize(0, 43));
        reach(&mut state, |s| *s == State::Open).await;
        assert_eq!(server.count("pty xterm-256color 132x43"), 1);
        for cols in 90..=100 {
            session.resize(cols, 30);
        }
        eventually("the last size", || server.count("resize 100x30") == 1).await;
        assert!(session.write(b"hello".to_vec()));
        until(&mut output, "hello").await;
        assert!(session.send(vec![4]).await);
        assert_eq!(rest(&mut output).await, b"");
        assert_eq!(*state.borrow(), State::Ended { exit: Some(0) });
        assert!(!session.send(b"late".to_vec()).await);
    }

    #[tokio::test]
    async fn keys_sign_in_with_and_without_a_passphrase() {
        for (pem, passphrase) in [(PLAIN, None), (PROTECTED, Some(PASS))] {
            let public = decode(pem, passphrase).unwrap().public_key().clone();
            let server = Server::start(Account::key(&public)).await;
            let lab = Lab::new(options()).await;
            lab.trust(&server).await;
            let change = AuthChange {
                key: Some(zeroize::Zeroizing::new(pem.into())),
                ..Default::default()
            };
            let saved = lab.engine.save_host(None, server.draft(), change);
            let host = saved.await.unwrap().host;
            let user = lab.answer(|prompt| {
                assert!(matches!(prompt.kind, PromptKind::Passphrase { .. }));
                Some(secret(PASS, false))
            });
            let (session, _output) = connect(lab.engine.clone(), host, shell());
            reach(&mut session.state(), |s| *s == State::Open).await;
            assert_eq!(user.asked(), usize::from(passphrase.is_some()));
        }
    }

    #[tokio::test]
    async fn new_host_keys_need_an_answer_and_changed_ones_are_refused() {
        let server = Server::start(Account::password("right")).await;
        let lab = Lab::new(options()).await;
        let host = lab.store.add_host(server.draft()).await.unwrap();
        let refuse = lab.answer(|prompt: &Prompt| {
            assert!(matches!(prompt.kind, PromptKind::HostKey { .. }));
            Some(Answer::Cancel)
        });
        let (session, mut output) = connect(lab.engine.clone(), host.clone(), shell());
        assert_eq!(rest(&mut output).await, b"");
        assert_eq!(
            *session.state().borrow(),
            State::Failed(SshError::Cancelled)
        );
        assert_eq!(server.count("password ok") + server.count("none"), 0);
        drop(refuse);

        let _user = lab.answer(agreeable("right"));
        let (session, _output) = connect(lab.engine.clone(), host.clone(), shell());
        reach(&mut session.state(), |s| *s == State::Open).await;
        drop(session);

        server.rotate_host_key();
        server.drop_connections();
        eventually("the old connection to end", || server.live() == 0).await;
        // The pool may still hand out the connection that just ended.
        tokio::time::sleep(Duration::from_millis(200)).await;
        let asked = _user.asked();
        let (session, mut output) = connect(lab.engine.clone(), host, shell());
        rest(&mut output).await;
        let state = session.state().borrow().clone();
        let State::Failed(SshError::HostKeyChanged { offered, .. }) = &state else {
            panic!("{state:?}");
        };
        assert_eq!(offered.fingerprint, server.fingerprint());
        let frame = state.frame();
        assert_eq!(frame["code"], "host-key-changed");
        assert_eq!(
            frame["hostKey"]["offered"]["fingerprint"],
            server.fingerprint()
        );
        assert_eq!(_user.asked(), asked, "a changed key is never a question");
        assert_eq!(server.count("shell"), 1);
    }

    #[tokio::test]
    async fn lost_shells_reconnect_in_place_without_replaying_input() {
        let server = Server::start(Account::password("right")).await;
        let lab = Lab::new(options()).await;
        let host = lab.trusted(&server).await;
        let user = lab.answer(agreeable("right"));
        let (session, mut output) = connect(lab.engine.clone(), host, shell());
        let mut state = session.state();
        reach(&mut state, |s| *s == State::Open).await;
        assert!(session.send(b"before".to_vec()).await);
        until(&mut output, "before").await;
        session.resize(101, 31);
        eventually("the size", || server.count("resize 101x31") == 1).await;

        server.drop_connections();
        let lost = reach(&mut state, |s| *s != State::Open).await;
        let first = State::Reconnecting {
            attempt: 1,
            delay_ms: 1000,
        };
        assert_eq!(lost, first);
        assert!(session.send(b"offline".to_vec()).await);
        reach(&mut state, |s| *s == State::Open).await;
        assert!(session.send(b"after".to_vec()).await);
        let seen = until(&mut output, "after").await;
        assert!(seen.contains("--- Reconnected. This is a new shell. ---"));
        assert!(!seen.contains("offline"), "{seen}");
        assert_eq!(server.count("shell"), 2);
        assert_eq!(server.count("pty xterm-256color 101x31"), 1);
        assert_eq!(user.asked(), 1, "the reconnect was silent");

        // A rejected sign-in ends the automatic attempts. Enter may ask.
        server.set_account(Account::password("new"));
        server.drop_connections();
        reach(&mut state, |s| matches!(s, State::Lost(_))).await;
        drop(user);
        let user = lab.answer(agreeable("new"));
        assert!(session.send(b"rm -r\rx".to_vec()).await);
        tokio::time::sleep(Duration::from_millis(100)).await;
        assert!(matches!(*state.borrow(), State::Lost(_)));
        assert!(session.send(b"\r".to_vec()).await);
        reach(&mut state, |s| *s == State::Open).await;
        assert!(user.asked() >= 1);
        assert_eq!(server.count("shell"), 3);
        // Ending the shell is not a lost connection.
        assert!(session.send(vec![4]).await);
        rest(&mut output).await;
        assert_eq!(*state.borrow(), State::Ended { exit: Some(0) });
    }

    #[tokio::test]
    async fn an_unreachable_server_is_given_up_after_six_attempts() {
        let server = Server::start(Account::password("right")).await;
        let lab = Lab::new(options()).await;
        let host = lab.trusted(&server).await;
        let _user = lab.answer(agreeable("right"));
        let (session, _output) = connect(lab.engine.clone(), host, shell());
        let mut state = session.state();
        reach(&mut state, |s| *s == State::Open).await;
        drop(server);
        reach(&mut state, |s| {
            matches!(
                s,
                State::Reconnecting {
                    attempt: 6,
                    delay_ms: 30000
                }
            )
        })
        .await;
        let end = reach(&mut state, |s| matches!(s, State::Lost(_))).await;
        assert_eq!(end, State::Lost(SshError::Refused));
    }

    /// Passes connections on to a server, or cuts them while it is "down".
    struct Relay {
        port: u16,
        up: watch::Sender<bool>,
        cut: Arc<std::sync::atomic::AtomicUsize>,
        task: tokio::task::JoinHandle<()>,
    }
    impl Relay {
        async fn start(to: u16) -> Self {
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let port = listener.local_addr().unwrap().port();
            let (up, is_up) = watch::channel(true);
            let cut = Arc::new(std::sync::atomic::AtomicUsize::new(0));
            let count = cut.clone();
            let task = tokio::spawn(async move {
                while let Ok((mut client, _)) = listener.accept().await {
                    if !*is_up.borrow() {
                        count.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                        continue;
                    }
                    tokio::spawn(async move {
                        let address = ("127.0.0.1", to);
                        let mut server = tokio::net::TcpStream::connect(address).await.unwrap();
                        let _ = tokio::io::copy_bidirectional(&mut client, &mut server).await;
                    });
                }
            });
            Self {
                port,
                up,
                cut,
                task,
            }
        }
        fn cut(&self) -> usize {
            self.cut.load(std::sync::atomic::Ordering::SeqCst)
        }
    }
    impl Drop for Relay {
        fn drop(&mut self) {
            self.task.abort();
        }
    }

    #[tokio::test]
    async fn enter_during_an_outage_keeps_the_automatic_attempts() {
        let server = Server::start(Account::password("right")).await;
        let relay = Relay::start(server.port()).await;
        let lab = Lab::new(options()).await;
        let mut draft = server.draft();
        draft.port = relay.port;
        let host = lab.store.add_host(draft).await.unwrap();
        let _user = lab.answer(agreeable("right"));
        let (session, _output) = connect(lab.engine.clone(), host, shell());
        let mut state = session.state();
        reach(&mut state, |s| *s == State::Open).await;

        relay.up.send_replace(false);
        server.drop_connections();
        // More often than there are automatic attempts.
        for _ in 0..8 {
            let now = reach(&mut state, |s| {
                matches!(s, State::Reconnecting { .. } | State::Lost(_))
            })
            .await;
            assert!(matches!(now, State::Reconnecting { .. }), "{now:?}");
            let before = relay.cut();
            assert!(session.send(b"\r".to_vec()).await);
            eventually("a refused attempt", || relay.cut() > before).await;
        }
        relay.up.send_replace(true);
        let end = reach(&mut state, |s| matches!(s, State::Open | State::Lost(_))).await;
        assert_eq!(end, State::Open);
        assert_eq!(server.count("shell"), 2);
    }

    #[tokio::test]
    async fn system_ssh_tells_a_changed_host_from_a_locked_key() {
        use rs_termix_core::KeyChange;
        let lab = Lab::new(options()).await;
        let draft = |port| rs_termix_core::NewHost {
            name: "Demo".into(),
            address: "127.0.0.1".into(),
            username: "user".into(),
            port,
            folder: String::new(),
            tags: vec![],
            pinned: false,
        };
        // Refused before any process starts.
        let refused = async |host: &Host| {
            let (_, _output, mut ports) = wires();
            let target = Target::new(host).unwrap();
            system(&lab.engine, &target, host.clone(), shell(), &mut ports).await
        };
        let damaged = |_: &Host| Ok(KeyChange::Replace(vec![1; 80]));
        let host = lab.store.save_host(None, draft(9), damaged).await.unwrap();
        assert_eq!(refused(&host).await, Err(SshError::KeyLocked));
        lab.store.update_host(&host.id, draft(10)).await.unwrap();
        assert_eq!(refused(&host).await, Err(SshError::HostChanged));
        let host = lab.store.add_host(draft(11)).await.unwrap();
        lab.store.delete_host(&host.id).await.unwrap();
        assert_eq!(refused(&host).await, Err(SshError::HostChanged));
    }

    #[tokio::test]
    async fn a_silent_server_counts_as_lost() {
        let server = Server::start(Account::password("right")).await;
        let mut short = options();
        short.limits.keepalive = Duration::from_millis(100);
        short.limits.handshake = Duration::from_millis(300);
        let lab = Lab::new(short).await;
        let host = lab.trusted(&server).await;
        let _user = lab.answer(agreeable("right"));
        let (session, _output) = connect(lab.engine.clone(), host, shell());
        let mut state = session.state();
        reach(&mut state, |s| *s == State::Open).await;
        server.freeze();
        reach(&mut state, |s| matches!(s, State::Reconnecting { .. })).await;
    }

    #[tokio::test]
    async fn a_script_is_never_run_twice() {
        let server = Server::start(Account::password("right")).await;
        server.on_exec(|_| Reply {
            exit: crate::ssh::testing::End::Hang,
            ..Reply::text("started")
        });
        let lab = Lab::new(options()).await;
        let host = lab.trusted(&server).await;
        let _user = lab.answer(agreeable("right"));
        let new = rs_termix_core::NewScript {
            name: "Once".into(),
            directory: String::new(),
            command: "echo once".into(),
        };
        let script = lab.store.save_script(&host, None, new).await.unwrap();
        let run = rs_termix_core::ScriptRun {
            id: script.id.clone(),
            revision: script.revision.clone(),
            values: vec![],
            preview: script.preview(&[]).unwrap(),
        };
        let prepared = lab.store.prepare_script(&host, &run).await.unwrap();
        let (session, mut output) = connect(lab.engine.clone(), host, Launch::Script(prepared));
        until(&mut output, "started").await;
        server.drop_connections();
        rest(&mut output).await;
        let state = session.state().borrow().clone();
        assert!(matches!(state, State::Failed(_)), "{state:?}");
        let runs = || {
            server
                .log()
                .iter()
                .filter(|e| e.starts_with("exec"))
                .count()
        };
        tokio::time::sleep(Duration::from_millis(300)).await;
        assert_eq!(runs(), 1);
    }

    #[tokio::test]
    async fn dropping_the_session_ends_the_shell_or_the_question() {
        let server = Server::start(Account::password("right")).await;
        let lab = Lab::new(options()).await;
        let host = lab.trusted(&server).await;
        let (session, _output) = connect(lab.engine.clone(), host.clone(), shell());
        let prompts = lab.engine.prompts().clone();
        eventually("the question", || prompts.list().len() == 1).await;
        drop(session);
        eventually("no question", || prompts.list().is_empty()).await;
        let _user = lab.answer(agreeable("right"));
        let (session, _output) = connect(lab.engine.clone(), host, shell());
        reach(&mut session.state(), |s| *s == State::Open).await;
        drop(session);
        eventually("the shell to close", || server.count("close") == 1).await;
    }

    /// The browser's side of a bridge.
    struct Page {
        send: mpsc::UnboundedSender<Message>,
        receive: mpsc::Receiver<Message>,
        bridge: tokio::task::JoinHandle<()>,
    }
    impl Page {
        fn open(
            session: Session,
            output: mpsc::Receiver<Vec<u8>>,
            questions: (Broker, String),
        ) -> Self {
            let (sender, receive) = mpsc::channel(1);
            let (send, incoming) = mpsc::unbounded_channel();
            let sink = futures_util::sink::unfold(sender, |sender, message| async move {
                sender.send(message).await.map(|_| sender)
            });
            let stream = futures_util::stream::unfold(incoming, |mut incoming| async move {
                incoming.recv().await.map(|m| (Ok(m), incoming))
            });
            let bridge = tokio::spawn(async move {
                bridge(Box::pin(sink), Box::pin(stream), session, output, questions).await
            });
            Self {
                send,
                receive,
                bridge,
            }
        }
        async fn next(&mut self) -> Option<Message> {
            tokio::time::timeout(LIMIT, self.receive.recv())
                .await
                .expect("a message in time")
        }
        /// The next control message. Terminal bytes are added to `screen`.
        async fn control(&mut self, screen: &mut Vec<u8>) -> Option<serde_json::Value> {
            loop {
                match self.next().await? {
                    Message::Text(text) => return Some(serde_json::from_str(&text).unwrap()),
                    Message::Binary(bytes) => screen.extend_from_slice(&bytes),
                    _ => {}
                }
            }
        }
        async fn state(&mut self, name: &str, screen: &mut Vec<u8>) -> serde_json::Value {
            loop {
                let frame = self.control(screen).await.expect("an open socket");
                if frame["state"] == name {
                    return frame;
                }
            }
        }
    }

    #[tokio::test]
    async fn a_page_gets_hints_states_and_the_whole_echo_of_a_large_paste() {
        let server = Server::start(Account::password("right")).await;
        let lab = Lab::new(options()).await;
        let host = lab.trusted(&server).await;
        // The fixture's shell drops parts of large writes; its "cat" does not.
        let (session, output, mut ports) = wires();
        let engine = lab.engine.clone();
        let task = tokio::spawn(async move {
            let opener = Opener {
                engine: &engine,
                target: &Target::new(&host).unwrap(),
                command: Some("cat".into()),
                script: false,
            };
            let result = builtin(&opener, &mut ports).await;
            ports.end(result);
        });
        let session = session(task.abort_handle());
        let mut page = Page::open(
            session,
            output,
            (lab.engine.prompts().clone(), server.target().label()),
        );
        let mut screen = vec![];
        let frame = page.control(&mut screen).await.unwrap();
        let mut seen = vec![frame];
        while seen.len() < 2 {
            seen.push(page.control(&mut screen).await.unwrap());
        }
        assert!(seen.contains(&serde_json::json!({"type": "state", "state": "connecting"})));
        assert!(seen.contains(&serde_json::json!({"type": "prompt"})));
        let _user = lab.answer(agreeable("right"));
        page.state("open", &mut screen).await;

        // One message, more than every queue and window on the way. The page
        // starts reading late.
        let paste: Vec<u8> = (0..1024 * 1024).map(|i| b'a' + (i % 23) as u8).collect();
        page.send
            .send(Message::Binary(paste.clone().into()))
            .unwrap();
        page.send
            .send(Message::Text(r#"{"cols":99,"rows":33}"#.into()))
            .unwrap();
        eventually("a resize during the paste", || {
            server.count("resize 99x33") == 1
        })
        .await;
        while screen.len() < paste.len() {
            if let Some(Message::Binary(bytes)) = page.next().await {
                screen.extend_from_slice(&bytes);
            }
        }
        assert!(screen == paste);
        // A malformed message ends the session.
        page.send.send(Message::Text("{}".into())).unwrap();
        assert!(page.control(&mut screen).await.is_none());
        page.bridge.await.unwrap();
        eventually("the channel to close", || server.count("close") == 1).await;
    }

    #[tokio::test]
    async fn a_flood_waits_for_a_slow_page_and_arrives_before_the_end() {
        let size = 5 * 1024 * 1024;
        let server = Server::start(Account::password("right")).await;
        server.on_exec(move |_| Reply {
            stdout: vec![b'z'; size],
            ..Reply::fail(7, "")
        });
        let lab = Lab::new(options()).await;
        let host = lab.trusted(&server).await;
        let _user = lab.answer(agreeable("right"));
        let launch = Launch::Shell {
            directory: Some("/srv".into()),
        };
        let (session, output) = connect(lab.engine.clone(), host, launch);
        let mut page = Page::open(
            session,
            output,
            (lab.engine.prompts().clone(), server.target().label()),
        );
        let mut screen = vec![];
        page.state("open", &mut screen).await;
        // Longer than the send limit that used to end the session here.
        tokio::time::sleep(Duration::from_secs(6)).await;
        assert!(!page.bridge.is_finished());
        let frame = page.state("ended", &mut screen).await;
        assert_eq!(frame["exit"], 7);
        assert_eq!(screen.len(), size);
    }

    #[tokio::test]
    async fn a_closed_page_ends_a_session_that_takes_no_input() {
        let server = Server::start(Account::password("right")).await;
        server.on_exec(|_| Reply {
            exit: crate::ssh::testing::End::Hang,
            ..Reply::default()
        });
        let lab = Lab::new(options()).await;
        let host = lab.trusted(&server).await;
        let _user = lab.answer(agreeable("right"));
        let launch = Launch::Shell {
            directory: Some("/srv".into()),
        };
        let (session, output) = connect(lab.engine.clone(), host, launch);
        let mut page = Page::open(
            session,
            output,
            (lab.engine.prompts().clone(), server.target().label()),
        );
        let paste = vec![b'x'; 3 * 1024 * 1024];
        page.send.send(Message::Binary(paste.into())).unwrap();
        eventually("the command", || {
            server.log().iter().any(|e| e.starts_with("exec"))
        })
        .await;
        page.send.send(Message::Close(None)).unwrap();
        // Only the states that were on their way.
        while page.next().await.is_some() {}
        page.bridge.await.unwrap();
        eventually("the channel to close", || server.count("close") == 1).await;
    }

    #[cfg(unix)]
    fn local(script: &str) -> CommandBuilder {
        let mut cmd = CommandBuilder::new("/bin/sh");
        cmd.env_clear();
        cmd.env("PATH", "/usr/bin:/bin");
        cmd.args(["-c", script]);
        cmd
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn local_processes_report_their_exit_and_take_large_input() {
        let script = "stty raw -echo; printf ready; head -c 1048576 | wc -c; stty size; exit 5";
        let (session, output) = start(local(script), None).unwrap();
        let (input, input_rx) = mpsc::channel(4);
        let (size, size_rx) = watch::channel((111, 22));
        let (output_tx, mut screen) = mpsc::channel(1);
        let (state_tx, _) = watch::channel(State::Connecting);
        let mut ports = Ports {
            input: input_rx,
            size: size_rx,
            output: output_tx,
            state: state_tx,
        };
        let task = tokio::spawn(async move { attached(session, output, &mut ports).await });
        until(&mut screen, "ready").await;
        for _ in 0..32 {
            input.send(vec![b'x'; 32768]).await.unwrap();
        }
        let seen = String::from_utf8(rest(&mut screen).await).unwrap();
        assert!(seen.contains("1048576"), "{seen}");
        assert!(seen.contains("22 111"), "{seen}");
        assert_eq!(task.await.unwrap(), Some(5));
        drop(size);
    }

    /// What Windows needs: its terminal stays open after the process ended.
    #[cfg(unix)]
    #[tokio::test]
    async fn an_ended_process_is_noticed_while_its_terminal_stays_open() {
        let script = "trap '' HUP; sleep 3 & exit 3";
        let poll = Duration::from_millis(20);
        let (session, _output) = start_polled(local(script), None, poll).unwrap();
        let started = Instant::now();
        let end = reach(&mut session.state(), State::last).await;
        assert_eq!(end, State::Ended { exit: Some(3) });
        assert!(started.elapsed() < Duration::from_secs(2));
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn dropping_a_local_session_reaps_a_stubborn_process() {
        let (session, mut output) = start(
            local("trap '' HUP; echo $$; while :; do sleep 1; done"),
            None,
        )
        .unwrap();
        let seen = until(&mut output, "\n").await;
        let state = session.state();
        tokio::task::spawn_blocking(move || drop(session))
            .await
            .unwrap();
        assert_eq!(*state.borrow(), State::Ended { exit: None });
        #[cfg(target_os = "linux")]
        assert!(!std::path::Path::new(&format!("/proc/{}", seen.trim())).exists());
        let _ = seen;
    }
}
