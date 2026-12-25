//! Signs in with `openconnect --authenticate`, which runs without any rights of its own, and
//! hands the session to the system's tunnel. The client's questions go to the user.
use super::{
    super::{
        Asker, Attempt, BoxFuture, Command, Interaction, Need, NetworkSpec, Password, Pin, Session,
        Stage, StageSender, Stdio, Tunnel, VpnBackend, VpnError, executable, lock,
        material::PrivateFiles, vault,
    },
    form::{self, Certificate, Event, Reader, Signal, signal},
    helper, trust,
};
use crate::ssh::{Answer, Field, PromptKind, plain};
use futures_util::{StreamExt, stream::FuturesUnordered};
use rs_termix_core::{
    valid_vpn_group, valid_vpn_username,
    vpn_material::{Bundle, KeyState, Material},
};
use std::{
    collections::HashMap,
    io,
    net::IpAddr,
    path::{Path, PathBuf},
    sync::{Arc, LazyLock, Mutex},
    time::{Duration, SystemTime},
};
use tokio::{
    io::{AsyncRead, AsyncReadExt, AsyncWriteExt},
    net::TcpStream,
    process::{Child, ChildStderr, ChildStdin, ChildStdout},
    time::{Instant, sleep_until, timeout},
};
use zeroize::Zeroizing;

/// Bytes of the client's standard output, and of its help.
const OUTPUT: usize = 64 * 1024;
/// Questions to the user in one attempt.
const QUESTIONS: usize = 10;
/// Clients that may send a password in one attempt.
const PASSWORDS: usize = 3;
/// Passphrases for one client.
const PASSPHRASES: usize = 3;
/// The server's text above a question. `plain` keeps no more.
const CONTEXT: usize = 500;

#[derive(Clone, Copy)]
struct Limits {
    resolve: Duration,
    connect: Duration,
    /// Between the first tries of two addresses of one server.
    stagger: Duration,
    help: Duration,
    verify: Duration,
    /// Text that stays unfinished for so long is a question.
    idle: Duration,
    /// The same for text that is none.
    unknown: Duration,
    /// Without any output, unless the user is asked.
    quiet: Duration,
    /// For the client to exit after its last output.
    end: Duration,
}
impl Default for Limits {
    fn default() -> Self {
        Self {
            resolve: Duration::from_secs(10),
            connect: Duration::from_secs(10),
            stagger: Duration::from_millis(250),
            help: Duration::from_secs(10),
            verify: Duration::from_secs(10),
            idle: Duration::from_millis(300),
            unknown: Duration::from_secs(3),
            quiet: Duration::from_secs(45),
            end: Duration::from_secs(5),
        }
    }
}

/// Starts the tunnel of a session that is signed in.
type Start = Arc<
    dyn Fn(
            NetworkSpec,
            Session,
            Asker,
            StageSender,
        ) -> BoxFuture<'static, Result<Box<dyn Tunnel>, VpnError>>
        + Send
        + Sync,
>;

/// Whether the system's tunnel could start at all.
type Ready = Arc<dyn Fn() -> BoxFuture<'static, Result<(), VpnError>> + Send + Sync>;

pub(super) struct Client {
    ready: Ready,
    program: Option<PathBuf>,
    roots: trust::Roots,
    limits: Limits,
    tunnel: Start,
}
impl Default for Client {
    fn default() -> Self {
        Self {
            ready: Arc::new(|| Box::pin(ready())),
            program: executable(),
            roots: trust::Roots::System,
            limits: Limits::default(),
            tunnel: Arc::new(|spec, session, ask, stage| {
                Box::pin(async move { tunnel(&spec, session, ask, &stage).await })
            }),
        }
    }
}
impl VpnBackend for Client {
    async fn connect(&self, attempt: Attempt) -> Result<Box<dyn Tunnel>, VpnError> {
        let Attempt {
            profile,
            login,
            material,
            trusted_once,
            session,
            ask,
            stage,
        } = attempt;
        let spec = profile.spec;
        stage.send_replace(Stage::Resolving);
        // Before a password is sent for a session that nothing could use.
        (self.ready)().await?;
        let (url, address) = match &session {
            Some(session) => (session.connect_url.as_str(), resolved(session)),
            None => (spec.gateway.as_str(), None),
        };
        let (host, port) = helper::endpoint(url).ok_or(VpnError::Internal)?;
        reach(host, port, address, &self.limits).await?;
        let mut sign_in = SignIn {
            client: self,
            spec: &spec,
            login: &login,
            material: material.filter(|_| !spec.needs.is_empty()),
            ask: &ask,
            stage: &stage,
            username: Some(spec.username.clone()).filter(|user| !user.is_empty()),
            password: login.password.clone(),
            passphrase: login.passphrase.clone(),
            group: Some(spec.group.clone()).filter(|group| !group.is_empty()),
            group_gone: false,
            doubt: false,
            chosen: vec![],
            trusted: trusted_once,
            verified: vec![],
            questions: 0,
            refusals: 0,
            wrong_code: false,
        };
        let session = match session {
            Some(session) => session,
            None => sign_in.run().await?,
        };
        sign_in.check_last_server(&session)?;
        drop(sign_in);
        (self.tunnel)(spec, session, ask, stage).await
    }
}

async fn ready() -> Result<(), VpnError> {
    #[cfg(target_os = "linux")]
    return super::super::nm::available(super::super::nm::OPENCONNECT).await;
    #[cfg(any(windows, target_os = "macos"))]
    return super::super::tunnel::available(false);
    #[cfg(not(any(windows, target_os = "macos", target_os = "linux")))]
    Err(VpnError::missing())
}

#[cfg(target_os = "linux")]
async fn tunnel(
    spec: &NetworkSpec,
    session: Session,
    ask: Asker,
    stage: &StageSender,
) -> Result<Box<dyn Tunnel>, VpnError> {
    use super::super::nm;
    let (request, secrets) = nm::openconnect(&spec.protocol, &spec.gateway, &session);
    let tunnel = nm::activate(request, secrets, ask, stage).await?;
    Ok(Box::new(tunnel.with_session(session)))
}
#[cfg(any(windows, target_os = "macos"))]
async fn tunnel(
    spec: &NetworkSpec,
    session: Session,
    ask: Asker,
    stage: &StageSender,
) -> Result<Box<dyn Tunnel>, VpnError> {
    use super::super::tunnel::protocol::{ToBroker, start};
    // The tunnel keeps the session for a reconnect.
    let request = ToBroker::OpenConnect {
        protocol: spec.protocol.clone(),
        cookie: session.cookie,
        connect_url: session.connect_url,
        fingerprint: session.fingerprint,
        resolve: session.resolve,
    };
    start(request, ask, stage).await
}
#[cfg(not(any(windows, target_os = "macos", target_os = "linux")))]
async fn tunnel(
    _spec: &NetworkSpec,
    _session: Session,
    _ask: Asker,
    _stage: &StageSender,
) -> Result<Box<dyn Tunnel>, VpnError> {
    Err(VpnError::missing())
}

// ---- Before the client starts. ----

/// The address that the session is bound to.
fn resolved(session: &Session) -> Option<IpAddr> {
    session.resolve.as_ref()?.split_once(':')?.1.parse().ok()
}

/// The client describes every network problem in its own words, so look first.
async fn reach(
    host: &str,
    port: u16,
    address: Option<IpAddr>,
    limits: &Limits,
) -> Result<(), VpnError> {
    let addresses: Vec<_> = match address {
        Some(address) => vec![(address, port).into()],
        None => timeout(limits.resolve, tokio::net::lookup_host((host, port)))
            .await
            .ok()
            .and_then(Result::ok)
            .ok_or(VpnError::Dns)?
            .take(8)
            .collect(),
    };
    if addresses.is_empty() {
        return Err(VpnError::Dns);
    }
    let started = Instant::now();
    let mut tries: FuturesUnordered<_> = (0u32..)
        .zip(addresses)
        .map(|(place, address)| async move {
            sleep_until(started + limits.stagger * place).await;
            TcpStream::connect(address).await
        })
        .collect();
    let mut refused = false;
    let connected = timeout(limits.connect, async {
        while let Some(result) = tries.next().await {
            match result {
                Ok(_) => return true,
                Err(error) => refused |= error.kind() == io::ErrorKind::ConnectionRefused,
            }
        }
        false
    });
    match connected.await {
        Ok(true) => Ok(()),
        _ if refused => Err(VpnError::Refused),
        _ => Err(VpnError::Unreachable),
    }
}

fn command(program: &Path) -> Command {
    let mut command = Command::new(program);
    command.env_clear().env("LC_ALL", "C");
    #[cfg(target_os = "linux")]
    command.env("PATH", "/usr/bin:/usr/sbin:/bin");
    #[cfg(any(windows, target_os = "macos"))]
    super::super::platform::prepare(&mut command, false);
    command
}

fn missing() -> VpnError {
    #[cfg(target_os = "linux")]
    return VpnError::ClientMissing(super::super::setup::NO_OPENCONNECT);
    #[cfg(not(target_os = "linux"))]
    VpnError::missing()
}

/// Without this option a server could open any address in the user's browser. Asks each
/// installed file once.
async fn check_client(program: &Path, limit: Duration) -> Result<(), VpnError> {
    type Version = (u64, Option<SystemTime>);
    static GOOD: LazyLock<Mutex<HashMap<PathBuf, Version>>> = LazyLock::new(Default::default);
    let file = std::fs::metadata(program).map_err(|_| missing())?;
    let version = (file.len(), file.modified().ok());
    if lock(&GOOD).get(program) == Some(&version) {
        return Ok(());
    }
    let mut child = command(program)
        .arg("--help")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true)
        .spawn()
        .map_err(|_| missing())?;
    let (stdout, stderr) = (child.stdout.take(), child.stderr.take());
    let both = async { tokio::join!(guarded(stdout), guarded(stderr)) };
    match timeout(limit, both).await {
        Ok((false, false)) => Err(missing()),
        Ok(_) => {
            let _ = timeout(limit, child.wait()).await;
            lock(&GOOD).insert(program.to_owned(), version);
            Ok(())
        }
        Err(_) => Err(missing()),
    }
}

async fn guarded(help: Option<impl AsyncRead + Unpin>) -> bool {
    let mut text = Vec::new();
    if let Some(help) = help {
        let _ = help.take(OUTPUT as u64).read_to_end(&mut text).await;
    }
    String::from_utf8_lossy(&text).contains("--external-browser")
}

// ---- One client process. ----

/// Dropping it ends the client, and only then deletes the private files. Until both are done
/// it holds the stage, so the supervisor waits.
struct Process {
    input: ChildStdin,
    errors: ChildStderr,
    output: Output,
    rest: Option<Rest>,
}
/// Its standard output, which holds the session.
struct Output {
    pipe: ChildStdout,
    bytes: Zeroizing<Vec<u8>>,
    length: usize,
    closed: bool,
}
impl Output {
    /// Safe to cancel.
    async fn read(&mut self) {
        match self.pipe.read(&mut self.bytes[self.length..]).await {
            Ok(n @ 1..) => self.length += n,
            _ => self.closed = true,
        }
    }
}
/// Dropped in this order.
struct Rest {
    child: Child,
    _files: Option<PrivateFiles>,
    _stage: StageSender,
}
impl Rest {
    async fn end(&mut self) {
        // Fails if it has already ended.
        let _ = self.child.start_kill();
        let _ = self.child.wait().await;
    }
}
impl Drop for Process {
    fn drop(&mut self) {
        if let Some(mut rest) = self.rest.take()
            && let Ok(runtime) = tokio::runtime::Handle::try_current()
        {
            // Now, and not when the task runs for the first time.
            let _ = rest.child.start_kill();
            runtime.spawn(async move { rest.end().await });
        }
    }
}
impl Process {
    fn start(
        mut command: Command,
        files: Option<PrivateFiles>,
        stage: StageSender,
    ) -> Result<Self, VpnError> {
        let mut child = command
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true)
            .spawn()
            .map_err(|_| missing())?;
        let pipes = (child.stdin.take(), child.stderr.take(), child.stdout.take());
        let (Some(input), Some(errors), Some(pipe)) = pipes else {
            return Err(VpnError::Internal);
        };
        Ok(Self {
            input,
            errors,
            output: Output {
                pipe,
                bytes: Zeroizing::new(vec![0; OUTPUT]),
                length: 0,
                closed: false,
            },
            rest: Some(Rest {
                child,
                _files: files,
                _stage: stage,
            }),
        })
    }

    /// One line. If the client has ended, its output says why.
    async fn send(&mut self, text: &str) {
        let mut line = Zeroizing::new(String::with_capacity(text.len() + 1));
        line.push_str(text);
        line.push('\n');
        let _ = self.input.write_all(line.as_bytes()).await;
        let _ = self.input.flush().await;
    }

    /// After its last message: whether it succeeded.
    async fn finish(&mut self, limit: Duration) -> Result<bool, VpnError> {
        let ended = async {
            while !self.output.closed {
                self.output.read().await;
            }
            let rest = self.rest.as_mut()?;
            rest.child.wait().await.ok()
        };
        let status = timeout(limit, ended).await.map_err(|_| VpnError::Timeout)?;
        Ok(status.ok_or(VpnError::Internal)?.success())
    }

    /// Returns when the client is gone and its files are deleted.
    async fn end(&mut self) {
        if let Some(rest) = &mut self.rest {
            rest.end().await;
        }
        self.rest = None;
    }
}

// ---- The dialogue. ----

/// How one client ended.
enum End {
    Session(Session),
    /// The server refused what was sent. The flags: a password, and a code after it.
    Refused {
        password: bool,
        code: bool,
    },
    /// The server does not know the saved group. `unsure`: it only refused a password that
    /// was sent with it, so either of the two can be wrong.
    GroupGone {
        password: bool,
        unsure: bool,
    },
    /// The server still offers the saved group, or none: the password was wrong.
    GroupKept,
    /// The server closed the connection while the user looked at its certificate.
    Stale,
}
enum Reply {
    Send(Zeroizing<String>),
    End(End),
}
/// What one client got so far.
#[derive(Default)]
struct Sent {
    /// `--no-system-trust` was passed.
    pinned: bool,
    /// `--authgroup` was passed.
    group: bool,
    /// The password is the first line of its input, so it answers the first password field.
    ready: bool,
    /// Requests to the server so far.
    requests: usize,
    /// The password or a code was typed at a prompt, after so many requests.
    typed: Option<usize>,
    code: Option<usize>,
    username: bool,
    asked_username: bool,
    passphrases: usize,
    /// The labels of the lists that were answered.
    lists: Vec<String>,
    /// The user was asked about a certificate, and nothing was asked after that.
    looked: bool,
}
impl Sent {
    fn password(&self) -> bool {
        self.ready || self.typed.is_some()
    }
    fn count(&mut self, lines: &[String]) {
        self.requests += lines.iter().filter(|l| requests(l)).count();
    }
    /// Whether the server can have refused something. Before that, the same words are part of
    /// a banner, which stays in view for every field of its form.
    fn submitted(&self, at: At) -> bool {
        let after = |typed: Option<usize>| typed.is_some_and(|before| self.requests > before);
        // A client that still has to ask who signs in, or for which group, has not used the
        // password it holds.
        let used = match at {
            At::End => return true,
            At::Username => self.username,
            At::List => self.group || !self.lists.is_empty(),
            // Where the client used the password it holds is not seen. Only a second request
            // for a password shows that it was refused: any other field can be the next
            // one of the first form, below a banner with the same words.
            At::Field { password } => password,
        };
        after(self.typed) || after(self.code) || self.ready && used && self.requests > 1
    }
}
/// The client reports a request that it sends.
fn requests(line: &str) -> bool {
    line.starts_with("POST https://") || line.starts_with("GET https://")
}
#[derive(Clone, Copy, PartialEq)]
enum At {
    Username,
    List,
    /// `password`: the label asks for one.
    Field {
        password: bool,
    },
    End,
}

struct SignIn<'a> {
    client: &'a Client,
    spec: &'a NetworkSpec,
    login: &'a vault::Login,
    material: Option<Bundle>,
    ask: &'a Asker,
    stage: &'a StageSender,
    username: Option<String>,
    password: Option<Password>,
    passphrase: Option<Password>,
    group: Option<String>,
    group_gone: bool,
    /// The next client offers the list of groups and gets no secret before it is seen.
    doubt: bool,
    /// Lists that the user answered, by label.
    chosen: Vec<(String, String)>,
    /// Certificates that the user accepted in this run, the newest last.
    trusted: Vec<Pin>,
    /// Certificates that the system trusts. Only for this attempt, and no pins.
    verified: Vec<Pin>,
    questions: usize,
    /// Clients whose password was refused.
    refusals: usize,
    /// The last client was refused after a code.
    wrong_code: bool,
}
impl SignIn<'_> {
    fn silent(&self) -> bool {
        self.ask.interaction == Interaction::Silent
    }

    /// One client after the other, because a server can refuse the right password after a
    /// wrong one in the same process.
    async fn run(&mut self) -> Result<Session, VpnError> {
        let kinds = self.material.as_ref().map(Bundle::kinds);
        let kinds = kinds.unwrap_or_default();
        if self.spec.needs.iter().any(|kind| !kinds.contains(kind)) {
            return Err(VpnError::MaterialMissing);
        }
        let program = self.client.program.as_deref().ok_or_else(missing)?;
        self.stage.send_replace(Stage::SigningIn);
        check_client(program, self.client.limits.help).await?;
        let mut stale = false;
        loop {
            match self.process(program).await? {
                End::Session(session) => return Ok(session),
                End::Stale if !std::mem::replace(&mut stale, true) => (),
                End::Stale => return Err(VpnError::Tls),
                End::GroupGone {
                    password,
                    unsure: true,
                } => {
                    self.refusals += usize::from(password);
                    if self.refusals >= PASSWORDS {
                        return Err(VpnError::Rejected);
                    }
                    self.doubt = true;
                }
                End::GroupKept => {
                    self.doubt = false;
                    if self.silent() || self.refusals >= PASSWORDS {
                        return Err(VpnError::Rejected);
                    }
                    self.password = Some(self.ask_password(true).await?);
                }
                End::GroupGone { password, .. } => {
                    self.refusals += usize::from(password);
                    if self.silent() {
                        return Err(VpnError::NeedsSignIn(Need::Choice));
                    }
                    if self.refusals >= PASSWORDS {
                        return Err(VpnError::Rejected);
                    }
                    self.group = None;
                    self.group_gone = true;
                }
                End::Refused { password, code } => {
                    self.refusals += 1;
                    let nothing = !password && !code;
                    if nothing || self.silent() || self.refusals >= PASSWORDS {
                        return Err(VpnError::Rejected);
                    }
                    // The password was probably right, so ask for another code first.
                    if code && !std::mem::replace(&mut self.wrong_code, true) {
                        continue;
                    }
                    self.wrong_code = false;
                    self.password = Some(self.ask_password(true).await?);
                }
            }
        }
    }

    /// 5.1 of the contract. No secret is ever an argument.
    fn arguments(&self, command: &mut Command, sent: &Sent, files: Option<&PrivateFiles>) {
        let spec = self.spec;
        // A dead path: otherwise a server could open any address in the user's browser.
        command.args(["--authenticate", "--external-browser=/nonexistent"]);
        if sent.pinned {
            // The client then stops at every server, also at one the system trusts.
            command.arg("--no-system-trust");
        }
        if sent.ready {
            command.arg("--passwd-on-stdin");
        }
        command.args(["--protocol", &spec.protocol]);
        if let Some(username) = &self.username {
            command.args(["--user", username]);
        }
        if let Some(group) = self.group.as_ref().filter(|_| sent.group) {
            command.args(["--authgroup", group]);
        }
        if let Some(paths) = files.map(PrivateFiles::paths) {
            let certificate = paths.get(&Material::Pkcs12).or(paths.get(&Material::Cert));
            for (option, path) in [
                ("--certificate", certificate),
                ("--sslkey", paths.get(&Material::Key)),
            ] {
                if let Some(path) = path {
                    command.arg(option).arg(path);
                }
            }
        }
        if !spec.os.is_empty() {
            command.args(["--os", &spec.os]);
        }
        command.args(["--", &spec.gateway]);
    }

    async fn process(&mut self, program: &Path) -> Result<End, VpnError> {
        let key = self.material.as_ref().and_then(Bundle::key_state);
        let mut sent = Sent {
            pinned: !self.login.pins.is_empty() || !self.trusted.is_empty(),
            group: self.group.is_some() && !self.doubt,
            // The client would try the password as the passphrase of a locked key.
            ready: self.password.is_some()
                && !self.doubt
                && !matches!(key, Some(KeyState::Encrypted | KeyState::Unknown)),
            username: self.username.is_some(),
            ..Default::default()
        };
        let files = match &self.material {
            Some(bundle) => Some(PrivateFiles::create(&self.login.db, bundle)?),
            None => None,
        };
        let mut command = command(program);
        self.arguments(&mut command, &sent, files.as_ref());
        let mut process = Process::start(command, files, self.stage.clone())?;
        if let Some(password) = self.password.as_ref().filter(|_| sent.ready) {
            process.send(&password.0).await;
        }
        let end = self.talk(&mut process, &mut sent).await;
        process.end().await;
        end
    }

    async fn talk(&mut self, process: &mut Process, sent: &mut Sent) -> Result<End, VpnError> {
        let limits = self.client.limits;
        let mut reader = Reader::default();
        let mut buffer = Zeroizing::new([0u8; 4096]);
        // The last output, or our last answer: the client's time does not run while the user
        // is asked.
        let mut last = Instant::now();
        // When unfinished text is looked at.
        let mut look = None;
        loop {
            let event = tokio::select! {
                biased;
                read = process.errors.read(&mut *buffer) => {
                    let Ok(n @ 1..) = read else {
                        break;
                    };
                    last = Instant::now();
                    look = Some(last + limits.idle);
                    let event = reader.push(&buffer[..n]);
                    if signal(reader.lines(), reader.context()) == Some(Signal::Browser) {
                        return Err(VpnError::SsoUnsupported);
                    }
                    match event {
                        Some(Event::Unknown) => return Err(unknown(&reader.unfinished())),
                        Some(event) => event,
                        None => continue,
                    }
                }
                () = process.output.read(), if !process.output.closed => {
                    last = Instant::now();
                    continue;
                }
                () = sleep_until(look.unwrap_or(last)), if look.is_some() => {
                    look = None;
                    match reader.idle() {
                        Some(Event::Unknown) if last.elapsed() >= limits.unknown => {
                            return Err(unknown(&reader.unfinished()));
                        }
                        // The rest of the line may still come.
                        Some(Event::Unknown) => {
                            look = Some(last + limits.unknown);
                            continue;
                        }
                        Some(event) => event,
                        None => continue,
                    }
                }
                () = sleep_until(last + limits.quiet) => return Err(VpnError::Timeout),
            };
            match self.answer(event, &reader, sent).await? {
                Reply::Send(text) => process.send(&text).await,
                Reply::End(end) => return Ok(end),
            }
            last = Instant::now();
            look = None;
        }
        if process.finish(limits.end).await? {
            let output = &process.output;
            let session = helper::session(&output.bytes[..output.length]);
            return session.map(End::Session).ok_or(VpnError::Internal);
        }
        match self.found(reader.lines(), reader.context()) {
            Some(Signal::DecryptFailed) => Err(VpnError::PassphraseWrong),
            found => match self.verdict(found, sent, At::End)? {
                Some(end) => Ok(end),
                None if sent.looked && !secure(reader.lines()) => Ok(End::Stale),
                None => Err(failure(reader.lines())),
            },
        }
    }

    /// [`signal`], and what only the protocol tells.
    fn found(&self, lines: &[String], context: &[String]) -> Option<Signal> {
        // GlobalProtect refuses a sign-in with status 512. The client only reports the
        // status, and asks for the password again without another request. After the
        // portal it tries the gateway by itself: if that gets the 512, it fetches the
        // gateway's own form first, whose questions are new ones.
        let refused = || {
            let at = lines
                .iter()
                .rposition(|l| l == "Unexpected 512 result from server");
            at.is_some_and(|at| !lines[at..].iter().any(|l| requests(l)))
        };
        let gp = self.spec.protocol == "gp";
        signal(lines, context).or_else(|| (gp && refused()).then_some(Signal::Rejected))
    }

    /// What the lines before a prompt, or before the end, say about what was sent.
    fn verdict(&self, found: Option<Signal>, sent: &Sent, at: At) -> Result<Option<End>, VpnError> {
        let (password, code) = (sent.password(), sent.code.is_some());
        let refused = Some(End::Refused { password, code });
        Ok(match found {
            Some(Signal::Browser) => return Err(VpnError::SsoUnsupported),
            Some(Signal::NoCertificate) => return Err(VpnError::CertificateNeeded),
            // The client asks for the group itself, or has given up.
            Some(Signal::GroupGone) if at == At::End && sent.group => Some(End::GroupGone {
                password,
                unsure: false,
            }),
            // OpenConnect 9.21 says the same for an unknown group and for a wrong code.
            Some(Signal::Unauthorized) if sent.group && !code => Some(End::GroupGone {
                password,
                unsure: password,
            }),
            Some(Signal::Rejected | Signal::Unauthorized) if sent.submitted(at) => refused,
            _ => None,
        })
    }

    async fn answer(
        &mut self,
        event: Event,
        reader: &Reader,
        sent: &mut Sent,
    ) -> Result<Reply, VpnError> {
        let found = self.found(reader.lines(), reader.context());
        sent.count(reader.lines());
        let send = |text: &str| Ok(Reply::Send(Zeroizing::new(text.to_owned())));
        match event {
            Event::Certificate(certificate) => {
                self.certificate(certificate, sent).await?;
                send("yes")
            }
            Event::Select { label, choices } => {
                sent.looked = false;
                if let Some(end) = self.verdict(found, sent, At::List)? {
                    return Ok(Reply::End(end));
                }
                let gone = found == Some(Signal::GroupGone);
                if gone && !sent.lists.is_empty() {
                    // It was no single choice, but part of a name with `|`.
                    return Err(unknown(&label));
                }
                self.group_gone |= gone;
                if std::mem::take(&mut self.doubt) {
                    if self.group.as_ref().is_some_and(|g| choices.contains(g)) {
                        return Ok(Reply::End(End::GroupKept));
                    }
                    (self.group, self.group_gone) = (None, true);
                }
                let choice = self.choice(&label, choices, sent).await?;
                sent.lists.push(label);
                send(&choice)
            }
            Event::Input { label, .. } if form::for_key(&label) => {
                sent.looked = false;
                let failed = found == Some(Signal::DecryptFailed) && sent.passphrases > 0;
                self.passphrase(failed, sent).await?;
                let passphrase = self.passphrase.as_ref().ok_or(VpnError::Internal)?;
                send(&passphrase.0)
            }
            Event::Input { label, context } => {
                sent.looked = false;
                let word: String = label.split_whitespace().collect();
                let username = word.eq_ignore_ascii_case("username:");
                let at = if username {
                    At::Username
                } else {
                    At::Field {
                        password: word.to_ascii_lowercase().contains("password"),
                    }
                };
                if let Some(end) = self.verdict(found, sent, at)? {
                    return Ok(Reply::End(end));
                }
                if username {
                    // `--user` answers only the first form.
                    if self.username.is_none() || sent.asked_username {
                        self.username = Some(self.ask_username(&label).await?);
                    }
                    (sent.username, sent.asked_username) = (true, true);
                    return send(self.username.as_deref().unwrap_or_default());
                }
                // A secret is wanted and there was no list: the group was not the reason.
                if self.doubt {
                    return Ok(Reply::End(End::GroupKept));
                }
                if !sent.password() {
                    if self.password.is_none() {
                        self.password = Some(self.ask_password(false).await?);
                    }
                    sent.typed = Some(sent.requests);
                    let password = self.password.as_ref().ok_or(VpnError::Internal)?;
                    return send(&password.0);
                }
                let code = self.ask_code(&label, &context).await?;
                sent.code = Some(sent.requests);
                Ok(Reply::Send(code))
            }
            Event::Unknown => Err(unknown(&reader.unfinished())),
        }
    }

    // ---- Questions. ----

    /// `about`: the server's words, in case there are too many questions.
    async fn ask(&mut self, need: Need, kind: PromptKind, about: &str) -> Result<Answer, VpnError> {
        if !self.silent() {
            self.questions += 1;
            if self.questions > QUESTIONS {
                return Err(unknown(about));
            }
        }
        self.ask.ask(need, kind).await
    }

    async fn ask_password(&mut self, retry: bool) -> Result<Password, VpnError> {
        let can_remember = true;
        let kind = PromptKind::Password {
            retry,
            can_remember,
        };
        self.secret(Need::Password, kind).await
    }
    async fn secret(&mut self, need: Need, kind: PromptKind) -> Result<Password, VpnError> {
        loop {
            let Answer::Secret { value, .. } = self.ask(need, kind.clone(), "Password:").await?
            else {
                return Err(VpnError::Internal);
            };
            let secret = Password(value.0.to_string());
            // A line end would answer the next question too.
            if secret.validate().is_ok() {
                return Ok(secret);
            }
        }
    }

    /// The saved one or the one the user typed, once, and then another.
    async fn passphrase(&mut self, failed: bool, sent: &mut Sent) -> Result<(), VpnError> {
        if sent.passphrases >= PASSPHRASES || failed && self.silent() {
            return Err(VpnError::PassphraseWrong);
        }
        if failed || self.passphrase.is_none() {
            let kind = PromptKind::Passphrase {
                retry: failed,
                can_remember: true,
            };
            self.passphrase = Some(self.secret(Need::Passphrase, kind).await?);
        }
        sent.passphrases += 1;
        Ok(())
    }

    async fn ask_field(
        &mut self,
        need: Need,
        title: &str,
        label: &str,
        context: &[String],
        echo: bool,
    ) -> Result<Zeroizing<String>, VpnError> {
        let kind = PromptKind::Interactive {
            title: title.into(),
            instructions: plain(&tail(context)),
            fields: vec![Field {
                label: plain(label),
                echo,
            }],
        };
        loop {
            let answer = self.ask(need, kind.clone(), label).await?;
            let Answer::Fields { values } = answer else {
                return Err(VpnError::Internal);
            };
            let Some(value) = values.into_iter().next() else {
                return Err(VpnError::Internal);
            };
            if !value.0.chars().any(char::is_control) {
                return Ok(value.0);
            }
        }
    }
    async fn ask_username(&mut self, label: &str) -> Result<String, VpnError> {
        loop {
            let title = "Sign in to this VPN";
            let typed = self.ask_field(Need::Username, title, label, &[], true);
            let typed = typed.await?.trim().to_owned();
            if !typed.is_empty() && valid_vpn_username(&typed) {
                return Ok(typed);
            }
        }
    }
    /// Never stored and never sent twice.
    async fn ask_code(
        &mut self,
        label: &str,
        context: &[String],
    ) -> Result<Zeroizing<String>, VpnError> {
        let title = if self.wrong_code {
            "The server refused the last answer and asks again:"
        } else {
            "The server asks:"
        };
        self.ask_field(Need::Code, title, label, context, false)
            .await
    }

    async fn choice(
        &mut self,
        label: &str,
        choices: Vec<String>,
        sent: &Sent,
    ) -> Result<String, VpnError> {
        // The server did not take the first answer if it asks again.
        if !sent.lists.iter().any(|known| known == label) {
            let chosen = self.chosen.iter().find(|(known, _)| known == label);
            let known = chosen.map(|(_, choice)| choice);
            let saved = self.group.as_ref().filter(|_| !self.group_gone);
            if let Some(choice) = known.or(saved).filter(|c| choices.contains(c)) {
                return Ok(choice.clone());
            }
        }
        let before = lock(&self.ask.answers).group.clone();
        let kind = PromptKind::Choice {
            title: plain(label),
            choices: choices.iter().map(|choice| plain(choice)).collect(),
            can_remember: true,
        };
        let Answer::Choice { index, remember } = self.ask(Need::Choice, kind, label).await? else {
            return Err(VpnError::Internal);
        };
        let choice = choices.get(index).ok_or(VpnError::Internal)?.clone();
        // What the client understands, and not what was shown. A group that is gone is
        // replaced in any case.
        let keep = (remember || self.group_gone) && valid_vpn_group(&choice);
        lock(&self.ask.answers).group = if keep { Some(choice.clone()) } else { before };
        self.chosen.retain(|(known, _)| known != label);
        self.chosen.push((label.to_owned(), choice.clone()));
        Ok(choice)
    }

    // ---- Certificates. ----

    /// The fingerprint that this server has to have.
    fn expected(&self, server: &str, port: u16) -> Option<&str> {
        let same = |pin: &&Pin| pin.server.eq_ignore_ascii_case(server) && pin.port == Some(port);
        let trusted = self.trusted.iter().rev().find(same);
        trusted
            .map(|pin| pin.fingerprint.as_str())
            .or_else(|| self.login.pin(server, port))
    }

    /// Ok if the client may go on.
    async fn certificate(&mut self, found: Certificate, sent: &mut Sent) -> Result<(), VpnError> {
        let pin = Pin {
            server: found.server.to_ascii_lowercase(),
            port: found.port,
            fingerprint: found.fingerprint.clone(),
        };
        let same = |known: &Pin| {
            known.server.eq_ignore_ascii_case(&pin.server)
                && (known.port, &known.fingerprint) == (pin.port, &pin.fingerprint)
        };
        let expected = match found.port {
            Some(port) => self.expected(&found.server, port),
            // The client did not say which port. A pin of our own gateway still warns.
            None if self.trusted.iter().any(same) => return Ok(()),
            None => helper::endpoint(&self.spec.gateway)
                .filter(|(host, _)| host.eq_ignore_ascii_case(&found.server))
                .and_then(|(host, port)| self.expected(host, port))
                .filter(|expected| *expected != found.fingerprint),
        };
        let changed = expected.is_some_and(|expected| expected != found.fingerprint);
        if !changed && (expected.is_some() || self.verified.iter().any(same)) {
            return Ok(());
        }
        let mut reason = found.reason;
        if changed {
            reason = "This is not the certificate that was trusted before.";
        } else if let (true, Some(ip), Some(port)) = (sent.pinned, found.address, found.port) {
            // Because of the pins the client did not ask the system, so do that here.
            let client = self.client;
            let (server, limit) = (&found.server, client.limits.verify);
            let address = (ip, port).into();
            match trust::check(address, server, &pin.fingerprint, &client.roots, limit).await {
                Ok(()) => {
                    self.verified.push(pin);
                    return Ok(());
                }
                Err(why) => reason = why,
            }
        }
        let need = if changed {
            Need::ChangedCertificate
        } else {
            Need::Certificate
        };
        let kind = PromptKind::Certificate {
            server: found.server,
            port: found.port,
            fingerprint: found.fingerprint,
            reason,
            changed,
            can_remember: found.port.is_some(),
        };
        match self.ask(need, kind, &pin.server).await? {
            Answer::Trust | Answer::TrustOnce => {
                self.trusted.push(pin);
                sent.looked = true;
                Ok(())
            }
            _ => Err(VpnError::CertificateRefused),
        }
    }

    /// A server can imitate the client's question, but not the result.
    fn check_last_server(&self, session: &Session) -> Result<(), VpnError> {
        let (host, port) = helper::endpoint(&session.connect_url).ok_or(VpnError::Internal)?;
        // Where the client named no port, the user was asked about the profile's gateway and
        // accepted exactly this certificate.
        let gateway = helper::endpoint(&self.spec.gateway)
            .is_some_and(|(name, number)| name.eq_ignore_ascii_case(host) && number == port);
        let accepted = |pin: &Pin| {
            pin.port.is_none()
                && pin.server.eq_ignore_ascii_case(host)
                && pin.fingerprint == session.fingerprint.as_str()
        };
        if gateway && self.trusted.iter().any(accepted) {
            return Ok(());
        }
        match self.expected(host, port) {
            Some(expected) if expected != session.fingerprint.as_str() => {
                Err(VpnError::CertificateChanged)
            }
            _ => Ok(()),
        }
    }
}

/// Whether the client got through the TLS handshake after its last question.
fn secure(lines: &[String]) -> bool {
    lines
        .iter()
        .any(|line| line.starts_with("Connected to HTTPS on "))
}

fn unknown(text: &str) -> VpnError {
    VpnError::PromptUnknown(plain(text))
}

/// The last lines, because the one about the question comes last.
fn tail(context: &[String]) -> String {
    let mut left = CONTEXT;
    let fits = |line: &&String| {
        let length = line.chars().count() + 1;
        let fits = length <= left;
        left = left.saturating_sub(length);
        fits
    };
    let mut lines: Vec<_> = context.iter().rev().take_while(fits).collect();
    lines.reverse();
    if lines.is_empty() {
        // One long line. `plain` cuts it.
        return context.last().cloned().unwrap_or_default();
    }
    let lines: Vec<&str> = lines.into_iter().map(String::as_str).collect();
    lines.join("\n")
}

/// Why the client gave up, if the server did not refuse anything. The first test already
/// passed for our gateway, but it can lead to another one.
fn failure(lines: &[String]) -> VpnError {
    let has = |text: &str| lines.iter().any(|line| line.contains(text));
    if has("getaddrinfo failed for host") {
        VpnError::Dns
    } else if has("Connection refused") {
        VpnError::Refused
    } else if has("Network is unreachable") || has("No route to host") {
        VpnError::Unreachable
    } else if lines
        .iter()
        .any(|l| l.starts_with("SSL connection failure"))
    {
        VpnError::Tls
    } else if has("Failed to connect to ") {
        VpnError::Unreachable
    } else {
        VpnError::Internal
    }
}

#[cfg(test)]
mod tests;
