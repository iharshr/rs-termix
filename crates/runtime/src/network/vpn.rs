//! Authentication and the device vault stay in the user session. Only the
//! authenticated tunnel crosses into NetworkManager or the OS helper.
mod material;
#[cfg(target_os = "linux")]
mod nm;
mod openconnect;
mod openvpn;
mod status;
mod supervisor;
#[cfg(any(windows, target_os = "macos", test))]
mod tunnel;
#[cfg(any(windows, target_os = "macos"))]
pub(crate) use platform::service_main;
#[cfg(any(windows, target_os = "macos"))]
pub(crate) use tunnel::tunnel_helper;
#[cfg(windows)]
mod windows;
#[cfg(windows)]
use windows as platform;
#[cfg(target_os = "macos")]
mod macos;
#[cfg(target_os = "macos")]
use macos as platform;
mod vault;
use super::{NetworkKind, NetworkSpec, Outcome, Status, oneshot, watch};
use crate::ssh::{Answer, AskError, Broker, Interaction, PromptKind, Subject};
use futures_util::future::BoxFuture;
pub(crate) use material::sweep;
pub(super) use material::{check_passphrase, open, seal};
#[cfg(feature = "desktop")]
pub(crate) use openconnect::PROTOCOLS;
pub(super) use openvpn::import;
use rs_termix_core::{NetworkProfile, vpn_material::Bundle};
#[cfg(test)]
pub(crate) use status::ErrorView;
pub(crate) use status::{Need, Routing, Stage, VpnError, VpnStatus, setup};
#[cfg(target_os = "linux")]
use std::path::Path;
use std::{
    net::IpAddr,
    path::PathBuf,
    process::Stdio,
    sync::{Arc, Mutex, MutexGuard},
    time::Duration,
};
pub(super) use supervisor::Supervisor;
pub(crate) use supervisor::{Connect, ConnectRefusal};
#[cfg(any(test, target_os = "linux"))]
use tokio::time::sleep;
use tokio::{process::Command, time::timeout};
pub(super) use vault::{Permit, check_edit, current, forget, remember, remember_passphrase};
use zeroize::Zeroizing;

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(|e| e.into_inner())
}

// ---- One VPN, whichever client brings it up. ----

/// Where a backend reports its progress. It never reports `Connected`.
pub(super) type StageSender = watch::Sender<Stage>;

pub(super) trait VpnBackend: Send + Sync + 'static {
    /// Everything from sign-in to a configured interface. Dropping the future undoes it, and
    /// [`Attempt::stage`] tells the supervisor when that is done.
    fn connect(
        &self,
        attempt: Attempt,
    ) -> impl Future<Output = Result<Box<dyn Tunnel>, VpnError>> + Send;
}

/// Dropping it starts the teardown without waiting.
pub(super) trait Tunnel: Send {
    fn info(&self) -> TunnelInfo;
    /// Safe to cancel.
    fn next(&mut self) -> BoxFuture<'_, TunnelEvent>;
    /// Bytes in and out.
    fn traffic(&self) -> Option<(u64, u64)>;
    /// Returns once the teardown is confirmed.
    fn stop(self: Box<Self>, keep_session: bool) -> BoxFuture<'static, Result<(), VpnError>>;
    /// OpenConnect only, for a reconnect.
    fn session(&self) -> Option<Session>;
}
pub(super) enum TunnelEvent {
    Info(TunnelInfo),
    Interrupted,
    Resumed,
    Lost(VpnError),
}
#[derive(Clone, Default, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(super) struct TunnelInfo {
    pub address: Option<IpAddr>,
    pub address6: Option<IpAddr>,
    pub server: String,
    pub interface: Option<String>,
    /// Linux only. Not part of the broker protocol.
    #[serde(skip)]
    pub routing: Option<Routing>,
}

/// A signed-in OpenConnect session. In memory only, and without `Debug`.
#[derive(Clone)]
pub(super) struct Session {
    pub cookie: Zeroizing<String>,
    pub connect_url: Zeroizing<String>,
    pub fingerprint: Zeroizing<String>,
    pub resolve: Option<Zeroizing<String>>,
}

/// A server certificate the user accepted.
#[derive(Clone, PartialEq, Eq)]
pub(super) struct Pin {
    pub server: String,
    /// Unknown if the client did not name it. Such a pin is never saved.
    pub port: Option<u16>,
    pub fingerprint: String,
}

pub(super) struct Attempt {
    pub profile: NetworkProfile,
    /// Typed, remembered in memory, then the keyring.
    pub login: vault::Login,
    pub material: Option<Bundle>,
    /// "Trust once" answers of this run.
    pub trusted_once: Vec<Pin>,
    /// Use this instead of signing in. The attempt then has no password and may not ask: if
    /// the server refuses the session, report it, and the supervisor signs in again.
    pub session: Option<Session>,
    pub ask: Asker,
    /// What still has to be undone after the attempt was dropped or has failed keeps a clone.
    /// The supervisor waits for the last one before it says "disconnected", starts another
    /// VPN or lets the program end. `Failed` as the last stage: not confirmed.
    pub stage: StageSender,
}

/// Puts the questions of one attempt to the user, or refuses them if it is silent.
#[derive(Clone)]
pub(super) struct Asker {
    pub broker: Broker,
    pub profile_id: String,
    pub target: String,
    pub interaction: Interaction,
    /// Shared with the supervisor, which keeps what the user said after a success.
    pub answers: Arc<Mutex<Answers>>,
}
/// What the user answered during one attempt. No `Debug`: it carries secrets.
#[derive(Default)]
pub(super) struct Answers {
    pub trusted_once: Vec<Pin>,
    /// To be saved.
    pub pins: Vec<Pin>,
    /// The last one, and whether to remember it.
    pub password: Option<(Password, bool)>,
    pub passphrase: Option<(Password, bool)>,
    /// The group or gateway to remember.
    pub group: Option<String>,
    /// A one-time code or another question that has to be asked every time.
    pub code: bool,
    /// The server refused a password of this attempt.
    pub refused: bool,
}
/// While the window is hidden, and for every certificate.
const PATIENT: Duration = Duration::from_secs(600);

impl Asker {
    pub(super) fn new(
        broker: Broker,
        profile_id: String,
        target: String,
        interaction: Interaction,
    ) -> Self {
        Self {
            broker,
            profile_id,
            target,
            interaction,
            answers: Arc::default(),
        }
    }

    /// Silent: `NeedsSignIn(need)`. Otherwise waits for the user, while the backend's own
    /// deadlines are paused. Whether an answer can be remembered is decided here.
    pub(super) async fn ask(&self, need: Need, kind: PromptKind) -> Result<Answer, VpnError> {
        let patient = matches!(kind, PromptKind::Certificate { .. }) || self.broker.hidden();
        self.put(need, kind, patient.then_some(PATIENT)).await
    }

    /// The same for an answer that is useless later, whether or not a window is open.
    pub(super) async fn ask_within(
        &self,
        need: Need,
        kind: PromptKind,
        limit: Duration,
    ) -> Result<Answer, VpnError> {
        self.put(need, kind, Some(limit)).await
    }

    async fn put(
        &self,
        need: Need,
        mut kind: PromptKind,
        limit: Option<Duration>,
    ) -> Result<Answer, VpnError> {
        if matches!(kind, PromptKind::Password { retry: true, .. }) {
            lock(&self.answers).refused = true;
        }
        let Interaction::Ask(purpose) = self.interaction else {
            return Err(VpnError::NeedsSignIn(need));
        };
        match &mut kind {
            PromptKind::Password { can_remember, .. }
            | PromptKind::Passphrase { can_remember, .. } => {
                *can_remember = *can_remember && crate::credentials::available().await;
            }
            PromptKind::Certificate {
                can_remember, port, ..
            } => {
                *can_remember =
                    *can_remember && port.is_some() && crate::credentials::available().await;
            }
            _ => (),
        }
        let subject = Subject {
            host_id: None,
            profile_id: Some(self.profile_id.clone()),
            target: self.target.clone(),
        };
        let answer = self
            .broker
            .ask_about(subject, purpose, kind.clone(), limit)
            .await
            .map_err(|error| match error {
                AskError::Timeout => VpnError::PromptTimeout,
                AskError::Cancelled if matches!(kind, PromptKind::Certificate { .. }) => {
                    VpnError::CertificateRefused
                }
                AskError::Cancelled => VpnError::Cancelled,
            })?;
        self.record(need, &kind, &answer);
        Ok(answer)
    }

    fn record(&self, need: Need, kind: &PromptKind, answer: &Answer) {
        let mut answers = lock(&self.answers);
        match (kind, answer) {
            (
                PromptKind::Certificate {
                    server,
                    port,
                    fingerprint,
                    ..
                },
                Answer::Trust | Answer::TrustOnce,
            ) => {
                let pin = Pin {
                    server: server.clone(),
                    port: *port,
                    fingerprint: fingerprint.clone(),
                };
                if matches!(answer, Answer::Trust) {
                    answers.pins.push(pin);
                } else {
                    answers.trusted_once.push(pin);
                }
            }
            (PromptKind::Password { .. }, Answer::Secret { value, remember })
                if need == Need::Password =>
            {
                answers.password = Some((Password(value.0.to_string()), *remember));
            }
            (PromptKind::Passphrase { .. }, Answer::Secret { value, remember }) => {
                answers.passphrase = Some((Password(value.0.to_string()), *remember));
            }
            (PromptKind::Choice { choices, .. }, Answer::Choice { index, remember }) => {
                answers.group = choices.get(*index).filter(|_| *remember).cloned();
            }
            _ => answers.code |= need == Need::Code,
        }
    }
}

/// What a click on Connect runs.
pub(super) enum Backend {
    OpenConnect,
    OpenVpn,
    /// The sign-in dialog of the operating system, instead of our own questions.
    Desktop,
}
impl Backend {
    /// `system`: the user asked for the sign-in of the desktop.
    pub(super) fn of(kind: NetworkKind, system: bool) -> Self {
        match kind {
            NetworkKind::Openvpn => Self::OpenVpn,
            _ if system => Self::Desktop,
            _ => Self::OpenConnect,
        }
    }
}
impl VpnBackend for Backend {
    async fn connect(&self, attempt: Attempt) -> Result<Box<dyn Tunnel>, VpnError> {
        match self {
            Self::OpenConnect => openconnect::OpenConnect.connect(attempt).await,
            Self::OpenVpn => openvpn::OpenVpn.connect(attempt).await,
            Self::Desktop => work(attempt).await,
        }
    }
}

/// A connection that a task of its own brings up, keeps and removes.
struct Worker {
    status: watch::Receiver<Status>,
    stop: Option<oneshot::Sender<()>>,
    task: tokio::task::JoinHandle<Outcome>,
    /// The task is over, and whether it cleaned up.
    ended: Option<Result<(), VpnError>>,
    server: String,
}
impl Worker {
    /// How the task ended. Safe to cancel.
    async fn end(&mut self) -> Outcome {
        let result = (&mut self.task).await.unwrap_or(Err(CLEANUP));
        let unclean = |e: &VpnError| *e == VpnError::Cleanup;
        self.ended = Some(result.map_err(failure).or_else(|e| match unclean(&e) {
            true => Err(e),
            false => Ok(()),
        }));
        result
    }
}
impl Tunnel for Worker {
    fn info(&self) -> TunnelInfo {
        TunnelInfo {
            server: self.server.clone(),
            ..Default::default()
        }
    }
    fn next(&mut self) -> BoxFuture<'_, TunnelEvent> {
        Box::pin(async {
            if self.ended.is_some() {
                std::future::pending::<()>().await;
            }
            // Without an error, it was stopped from outside rs-termix.
            let error = self.end().await.err().map(failure);
            TunnelEvent::Lost(match error {
                // It was up, so this is no failed activation.
                Some(VpnError::Activation) => VpnError::Lost,
                error => error.unwrap_or(VpnError::Cancelled),
            })
        })
    }
    fn traffic(&self) -> Option<(u64, u64)> {
        None
    }
    fn stop(mut self: Box<Self>, _keep_session: bool) -> BoxFuture<'static, Result<(), VpnError>> {
        Box::pin(async move {
            drop(self.stop.take());
            if self.ended.is_none() {
                let _ = self.end().await;
            }
            self.ended.unwrap_or(Ok(()))
        })
    }
    fn session(&self) -> Option<Session> {
        None
    }
}

/// The error behind a text of `manage` or `system_sign_in`.
fn failure(text: &'static str) -> VpnError {
    match text {
        CLEANUP => VpnError::Cleanup,
        t if t.starts_with("VPN disconnected") => VpnError::Lost,
        _ => VpnError::Activation,
    }
}

/// The task of a [`Worker`]. It goes on when the attempt is dropped, and the supervisor waits
/// for it through `stage`.
fn supervised(
    stage: StageSender,
    work: impl Future<Output = Outcome> + Send + 'static,
) -> tokio::task::JoinHandle<Outcome> {
    tokio::spawn(async move {
        let outcome = work.await;
        if outcome.map_err(failure) == Err(VpnError::Cleanup) {
            stage.send_replace(Stage::Failed);
        }
        outcome
    })
}

/// The sign-in of the desktop. It asks in its own window, so never for a silent attempt.
async fn work(attempt: Attempt) -> Result<Box<dyn Tunnel>, VpnError> {
    if attempt.ask.interaction == Interaction::Silent {
        return Err(VpnError::NeedsSignIn(Need::Password));
    }
    let (stop, cancel) = oneshot::channel();
    let (tx, status) = watch::channel(Status::Starting);
    let spec = attempt.profile.spec;
    let mut worker = Worker {
        status,
        stop: Some(stop),
        ended: None,
        server: supervisor::server(&spec),
        task: supervised(attempt.stage.clone(), async move {
            system_sign_in(&spec, &tx, cancel).await
        }),
    };
    attempt.stage.send_replace(Stage::SigningIn);
    while !matches!(*worker.status.borrow_and_update(), Status::Running) {
        // The sender goes with the task.
        if worker.status.changed().await.is_err() {
            let error = worker.end().await.err();
            return Err(error.map_or(VpnError::Cancelled, failure));
        }
    }
    Ok(Box::new(worker))
}

#[cfg(target_os = "linux")]
const NMCLI: &str = "/usr/bin/nmcli";
pub(super) const KEYRING_LABEL: &str = if cfg!(windows) {
    "Windows Credential Manager"
} else if cfg!(target_os = "macos") {
    "macOS Keychain"
} else {
    "OS keyring"
};

pub(super) fn executable() -> Option<PathBuf> {
    #[cfg(target_os = "linux")]
    return ["/usr/bin/openconnect", "/usr/sbin/openconnect"]
        .into_iter()
        .map(PathBuf::from)
        .find(|p| p.is_file());
    #[cfg(any(windows, target_os = "macos"))]
    return platform::executable();
    #[cfg(not(any(windows, target_os = "macos", target_os = "linux")))]
    None
}

// A password submitted to this connection, deliberately neither serializable nor printable.
#[derive(Clone, serde::Deserialize, zeroize::ZeroizeOnDrop)]
pub struct Password(pub String);

impl Password {
    pub(super) fn validate(&self) -> anyhow::Result<()> {
        anyhow::ensure!(
            !self.0.is_empty() && self.0.len() <= 1024 && !self.0.contains(['\n', '\r', '\0']),
            "Enter a single-line VPN password (up to 1024 bytes)."
        );
        Ok(())
    }
}

/// Name a VPN after its server: `host`, then `host (username)`, then `host 2`.
pub(super) fn default_name(spec: &mut NetworkSpec, taken: &[&str]) {
    if !spec.kind.is_vpn() || !spec.name.trim().is_empty() {
        return;
    }
    let address = supervisor::server(spec);
    let host = match address.rsplit_once(':') {
        Some((host, port)) if port.parse::<u16>().is_ok() => host,
        _ => &address,
    };
    let host: String = host.trim_matches(['[', ']']).chars().take(90).collect();
    let user = Some(&spec.username).filter(|u| !u.is_empty());
    spec.name = std::iter::once(host.clone())
        .chain(user.map(|user| format!("{host} ({user})")))
        .chain((2..).map(|n| format!("{host} {n}")))
        .find(|name| name.len() <= 100 && !taken.contains(&name.as_str()))
        .unwrap_or_default();
}
#[cfg(target_os = "linux")]
const ID: &str = "/usr/bin/id";
const CLEANUP: &str =
    "VPN cleanup unconfirmed. Check the rs-termix connection in the OS network panel.";
#[cfg(any(test, target_os = "linux"))]
const AUTH: &str =
    "VPN activation failed. Check the gateway, OS sign-in and NetworkManager permissions.";

// Explicit, catalog-free diagnostics. Never consult a keyring or connect to a gateway.
pub(crate) async fn check_installation() -> anyhow::Result<String> {
    // The files only: package checks run where NetworkManager does not.
    #[cfg(target_os = "linux")]
    let setup = Setup::installed();
    #[cfg(not(target_os = "linux"))]
    let setup = Setup::check().await;
    let note = readiness(setup)?;
    let mut command =
        Command::new(executable().ok_or_else(|| anyhow::anyhow!("Missing OpenConnect CLI."))?);
    command.env_clear().env("LC_ALL", "C");
    #[cfg(any(windows, target_os = "macos"))]
    platform::prepare(&mut command, false);
    let status = timeout(
        Duration::from_secs(10),
        command
            .arg("--version")
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .kill_on_drop(true)
            .status(),
    )
    .await??;
    anyhow::ensure!(status.success(), "OpenConnect could not start.");
    #[cfg(any(windows, target_os = "macos"))]
    if platform::installed() {
        timeout(Duration::from_secs(20), tunnel::probe()).await??;
        return Ok("Bundled OpenConnect and VPN service ready.".into());
    }
    Ok(note)
}

#[cfg(any(test, target_os = "linux"))]
fn add_args(spec: &NetworkSpec, id: &str, user: &str) -> Vec<String> {
    let gateway = spec
        .gateway
        .strip_prefix("https://")
        .unwrap_or(&spec.gateway);
    let data = format!(
        "gateway={gateway},protocol={},cookie-flags=2,gateway-flags=2,gwcert-flags=2",
        spec.protocol
    );
    let mut args = [
        "--wait",
        "5",
        "connection",
        "add",
        "save",
        "no",
        "type",
        "vpn",
        "ifname",
        "*",
        "con-name",
        &format!("rs-termix-{id}"),
        "autoconnect",
        "no",
        "vpn-type",
        "openconnect",
        "connection.uuid",
        id,
        "connection.permissions",
        &format!("user:{user}"),
        "vpn.data",
        &data,
    ]
    .map(str::to_owned)
    .to_vec();
    if !spec.username.is_empty() {
        args.extend(["vpn.user-name".into(), spec.username.clone()]);
    }
    args
}

#[cfg(target_os = "linux")]
async fn execute(program: &str, args: Vec<String>) -> Result<String, ()> {
    let output = Command::new(program)
        .env_clear()
        .env("LC_ALL", "C")
        .env("PATH", "/usr/bin:/bin")
        .args(args)
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .kill_on_drop(true)
        .output()
        .await
        .map_err(|_| ())?;
    if !output.status.success() {
        return Err(());
    }
    Ok(String::from_utf8(output.stdout)
        .map_err(|_| ())?
        .trim()
        .to_owned())
}

/// The sign-in dialog of NetworkManager's OpenConnect plugin.
async fn system_sign_in(
    spec: &NetworkSpec,
    status: &watch::Sender<Status>,
    cancel: oneshot::Receiver<()>,
) -> Outcome {
    #[cfg(target_os = "linux")]
    return manage(spec, status, cancel, &local_user().await?, |args| {
        execute(NMCLI, args)
    })
    .await;
    #[cfg(not(target_os = "linux"))]
    {
        let _ = (spec, status, cancel);
        Err("Use Connect to sign in to this VPN.")
    }
}

/// What the review of a VPN adds because of where this program runs.
pub(super) fn review_note() -> Option<&'static str> {
    #[cfg(windows)]
    return platform::remote_desktop();
    #[cfg(not(windows))]
    None
}

/// Whether [`system_sign_in`] can work here.
pub(super) fn system_sign_in_available() -> bool {
    #[cfg(target_os = "linux")]
    return Path::new(NMCLI).is_file()
        && [
            "/usr/libexec/nm-openconnect-auth-dialog",
            "/usr/lib/NetworkManager/nm-openconnect-auth-dialog",
            "/usr/lib/nm-openconnect-auth-dialog",
        ]
        .iter()
        .any(|path| Path::new(path).is_file());
    #[cfg(not(target_os = "linux"))]
    false
}

/// The answer of `--check-vpn`. It fails if OpenConnect, which every package brings, is not
/// ready, and names what OpenVPN lacks.
fn readiness(setup: Setup) -> anyhow::Result<String> {
    if let Some(text) = setup.openconnect {
        anyhow::bail!("{text}");
    }
    Ok(match setup.openvpn {
        None => "VPN files for OpenConnect and OpenVPN are installed.".into(),
        Some(text) => format!("OpenConnect is installed. OpenVPN: {text}"),
    })
}

/// What is missing for each kind of VPN, as one of the texts in [`setup`].
#[derive(Clone, Copy, Default, serde::Serialize)]
pub(crate) struct Setup {
    pub openvpn: Option<&'static str>,
    pub openconnect: Option<&'static str>,
}
impl Setup {
    pub(super) fn of(&self, kind: NetworkKind) -> Option<&'static str> {
        match kind {
            NetworkKind::Openvpn => self.openvpn,
            _ => self.openconnect,
        }
    }
    /// NetworkManager's plugin is not enough for OpenConnect: we sign in with its program.
    #[cfg(target_os = "linux")]
    fn with_client(mut self, found: bool) -> Self {
        let missing = (!found).then_some(setup::NO_OPENCONNECT);
        self.openconnect = self.openconnect.or(missing);
        self
    }
    /// Like [`Setup::check`], without asking whether NetworkManager runs.
    #[cfg(target_os = "linux")]
    fn installed() -> Self {
        let text = |service| match nm::installed(service) {
            Err(VpnError::ClientMissing(text)) => Some(text),
            _ => None,
        };
        Self {
            openvpn: text("org.freedesktop.NetworkManager.openvpn"),
            openconnect: text(nm::OPENCONNECT),
        }
        .with_client(executable().is_some())
    }
    /// Starts nothing and signs in nowhere.
    async fn check() -> Self {
        #[cfg(target_os = "linux")]
        {
            let text = |service| async move {
                match nm::available(service).await {
                    Ok(()) => None,
                    Err(VpnError::ClientMissing(text)) => Some(text),
                    Err(_) => Some(setup::NO_NETWORK_MANAGER),
                }
            };
            let (openvpn, openconnect) = tokio::join!(
                text("org.freedesktop.NetworkManager.openvpn"),
                text("org.freedesktop.NetworkManager.openconnect")
            );
            Self {
                openvpn,
                openconnect,
            }
            .with_client(executable().is_some())
        }
        #[cfg(any(windows, target_os = "macos"))]
        {
            let text = |openvpn| match tunnel::available(openvpn) {
                Ok(()) => None,
                Err(VpnError::ClientMissing(text)) => Some(text),
                Err(_) => Some(setup::NOT_INSTALLED),
            };
            Self {
                openvpn: text(true),
                openconnect: text(false),
            }
        }
        #[cfg(not(any(windows, target_os = "macos", target_os = "linux")))]
        Self {
            openvpn: Some(setup::NOT_INSTALLED),
            openconnect: Some(setup::NOT_INSTALLED),
        }
    }
}

#[cfg(target_os = "linux")]
async fn local_user() -> Result<String, &'static str> {
    // Restrict the temporary profile to the OS account, independently of the
    // optional VPN user hint. Never use an HTTP-supplied connection UUID.
    timeout(Duration::from_secs(3), execute(ID, vec!["-un".into()]))
        .await
        .ok()
        .and_then(Result::ok)
        .filter(|u| {
            !u.is_empty()
                && u.bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b"_-.".contains(&b))
        })
        .ok_or("Unable to determine the local desktop account.")
}

#[cfg(any(test, target_os = "linux"))]
async fn manage<F, Fut>(
    spec: &NetworkSpec,
    status: &watch::Sender<Status>,
    mut cancel: oneshot::Receiver<()>,
    user: &str,
    nmcli: F,
) -> Outcome
where
    F: Fn(Vec<String>) -> Fut,
    Fut: Future<Output = Result<String, ()>>,
{
    if cancel.try_recv().is_ok() {
        return Ok(());
    }
    let id = uuid::Uuid::new_v4().to_string();
    let short = Duration::from_secs(8);
    let remove = || {
        nmcli(
            ["--wait", "5", "connection", "delete", "uuid", &id]
                .map(str::to_owned)
                .to_vec(),
        )
    };
    // Do not interrupt add halfway through. Resolve ownership before handling
    // cancellation so an authorization dialog cannot strand a new profile.
    match timeout(short, nmcli(add_args(spec, &id, user))).await {
        Ok(Ok(_)) => {}
        Ok(Err(())) => {
            return Err(
                "NetworkManager refused the temporary VPN. Check desktop permissions and the OpenConnect plugin.",
            );
        }
        Err(_) => {
            return match timeout(short, remove()).await {
                Ok(Ok(_)) => Err("Timed out creating a VPN profile."),
                _ => Err(CLEANUP),
            };
        }
    }
    let connected = async {
        let up = ["--wait", "90", "connection", "up", "uuid", &id]
            .map(str::to_owned)
            .to_vec();
        timeout(Duration::from_secs(95), nmcli(up))
            .await
            .map_err(|_| AUTH)?
            .map_err(|_| AUTH)?;
        status.send_replace(Status::Running);
        loop {
            sleep(Duration::from_secs(4)).await;
            let check = [
                "--get-values",
                "GENERAL.STATE",
                "connection",
                "show",
                "uuid",
                &id,
            ]
            .map(str::to_owned)
            .to_vec();
            if !matches!(timeout(short,nmcli(check)).await,Ok(Ok(s)) if s=="activated") {
                return Err("VPN disconnected or unavailable. Check NetworkManager.");
            }
        }
    };
    let result = tokio::select! {
        biased;
        _ = cancel => Ok(()),
        outcome = connected => outcome,
    };
    // Deleting the owned in-memory profile also disconnects it, including
    // when the secret agent or activation is still pending.
    if !matches!(timeout(short, remove()).await, Ok(Ok(_))) {
        return Err(CLEANUP);
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;

    #[test]
    fn the_kind_picks_the_backend_and_only_openconnect_has_the_desktop_sign_in() {
        use NetworkKind::{Openconnect, Openvpn};
        for system in [false, true] {
            assert!(matches!(Backend::of(Openvpn, system), Backend::OpenVpn));
        }
        assert!(matches!(
            Backend::of(Openconnect, false),
            Backend::OpenConnect
        ));
        assert!(matches!(Backend::of(Openconnect, true), Backend::Desktop));
    }

    #[test]
    fn the_installation_check_says_what_the_setup_says() {
        let openconnect = Setup {
            openvpn: None,
            openconnect: Some(setup::NO_NETWORK_MANAGER),
        };
        let error = readiness(openconnect).unwrap_err();
        assert_eq!(error.to_string(), setup::NO_NETWORK_MANAGER);
        let openvpn = Setup {
            openvpn: Some(setup::NO_OPENVPN_PLUGIN),
            openconnect: None,
        };
        assert!(
            readiness(openvpn)
                .unwrap()
                .contains(setup::NO_OPENVPN_PLUGIN)
        );
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn a_missing_client_is_not_reported_as_a_missing_plugin() {
        let plugins = Setup::default();
        assert_eq!(
            plugins.with_client(false).openconnect,
            Some(setup::NO_OPENCONNECT)
        );
        assert_eq!(plugins.with_client(true).openconnect, None);
    }

    fn spec() -> NetworkSpec {
        serde_json::from_value(serde_json::json!({
            "kind":"openconnect","name":"Office","username":"person@example.org",
            "gateway":"https://vpn.example.invalid:8443/team","protocol":"gp"
        }))
        .unwrap()
    }

    #[test]
    fn temporary_connection_is_restricted_and_non_persistent() {
        let profile = spec();
        profile.validate().unwrap();
        assert_eq!(profile.kind, NetworkKind::Openconnect);
        let args = add_args(&profile, "test-id", "test-person");
        for pair in [
            ["save", "no"],
            ["autoconnect", "no"],
            ["con-name", "rs-termix-test-id"],
            ["connection.uuid", "test-id"],
            ["connection.permissions", "user:test-person"],
            ["vpn-type", "openconnect"],
            ["vpn.user-name", "person@example.org"],
            [
                "vpn.data",
                "gateway=vpn.example.invalid:8443/team,protocol=gp,cookie-flags=2,gateway-flags=2,gwcert-flags=2",
            ],
        ] {
            assert!(args.windows(2).any(|p| p == pair));
        }
        assert!(
            !args
                .iter()
                .any(|arg| matches!(arg.as_str(), "vpn.secrets" | "--ask"))
        );
    }

    #[tokio::test]
    async fn a_worker_reports_how_it_ended_and_cleans_up_when_dropped() {
        let worker = |result: Outcome| {
            let (stop, cancel) = oneshot::channel::<()>();
            let (tx, status) = watch::channel(Status::Running);
            let (cleaned, clean) = oneshot::channel();
            let worker = Worker {
                status,
                stop: Some(stop),
                ended: None,
                server: "vpn.invalid".into(),
                task: tokio::spawn(async move {
                    let _tx = tx;
                    if result != Ok(()) && result != Err(CLEANUP) {
                        return result;
                    }
                    let _ = cancel.await;
                    let _ = cleaned.send(());
                    result
                }),
            };
            (Box::new(worker), clean)
        };
        let (idle, _clean) = worker(Ok(()));
        assert!(idle.info().server == "vpn.invalid" && idle.traffic().is_none());
        assert_eq!(idle.stop(false).await, Ok(()));
        let (unclean, _clean) = worker(Err(CLEANUP));
        assert_eq!(unclean.stop(false).await, Err(VpnError::Cleanup));
        let (dropped, clean) = worker(Ok(()));
        drop(dropped);
        clean.await.unwrap();
        for (text, error) in [
            (
                "VPN disconnected or unavailable. Check NetworkManager.",
                VpnError::Lost,
            ),
            ("something else", VpnError::Lost),
        ] {
            let (mut lost, _clean) = worker(Err(text));
            assert!(matches!(lost.next().await, TunnelEvent::Lost(e) if e == error));
            assert_eq!(lost.stop(true).await, Ok(()));
        }
        assert_eq!(failure(CLEANUP), VpnError::Cleanup);
        assert_eq!(failure(AUTH), VpnError::Activation);
    }

    /// What the desktop sign-in leaves behind when it is cancelled in the system's dialog.
    #[tokio::test]
    async fn the_supervisor_can_wait_for_a_dropped_worker() {
        for clean in [true, false] {
            let (stop, cancel) = oneshot::channel();
            let (tx, status) = watch::channel(Status::Starting);
            let (stage, mut stages) = watch::channel(Stage::SigningIn);
            let (delete, deleted) = oneshot::channel::<()>();
            let deleted = Arc::new(Mutex::new(Some(deleted)));
            let (upped, up) = oneshot::channel();
            let upped = Arc::new(Mutex::new(Some(upped)));
            let task = supervised(stage, async move {
                let nmcli = |args: Vec<String>| {
                    let (deleted, upped) = (deleted.clone(), upped.clone());
                    async move {
                        match &*args[3] {
                            "up" => {
                                let _ = lock(&upped).take().unwrap().send(());
                                std::future::pending().await
                            }
                            "delete" => {
                                let deleted = lock(&deleted).take().unwrap();
                                let _ = deleted.await;
                                clean.then(String::new).ok_or(())
                            }
                            _ => Ok(String::new()),
                        }
                    }
                };
                manage(&spec(), &tx, cancel, "localuser", nmcli).await
            });
            let worker = Worker {
                status,
                stop: Some(stop),
                task,
                ended: None,
                server: String::new(),
            };
            up.await.unwrap();
            drop(worker);
            let early = timeout(Duration::from_millis(50), stages.changed()).await;
            assert!(early.is_err(), "ended before the connection was deleted");
            delete.send(()).unwrap();
            while stages.changed().await.is_ok() {}
            let failed = *stages.borrow() == Stage::Failed;
            assert_eq!(failed, !clean);
        }
    }

    #[tokio::test]
    async fn a_dynamic_challenge_keeps_its_own_limit() {
        let broker = Broker::new(Duration::from_secs(120));
        broker.set_hidden(true);
        let ask = Asker::new(
            broker.clone(),
            "1".into(),
            "Office".into(),
            Interaction::Ask(crate::ssh::Purpose::Vpn),
        );
        let kind = || PromptKind::Interactive {
            title: "The server asks:".into(),
            instructions: String::new(),
            fields: vec![],
        };
        let limit = Duration::from_secs(110);
        let mut asked = Box::pin(ask.ask_within(Need::Code, kind(), limit));
        while broker.list().is_empty() {
            assert!(futures_util::poll!(&mut asked).is_pending());
        }
        let left = broker.list()[0].expires_in_ms;
        assert!((100_000..=110_000).contains(&left), "{left}");
        // Dropping the attempt withdraws the question.
        drop(asked);
        assert!(broker.list().is_empty());
        let late = ask.ask_within(Need::Code, kind(), Duration::from_millis(5));
        assert_eq!(late.await.err(), Some(VpnError::PromptTimeout));
    }

    #[tokio::test]
    async fn stop_and_failed_authorization_only_delete_the_owned_profile() {
        for failure in [None, Some("add"), Some("up"), Some("delete")] {
            let calls = RefCell::new(Vec::<Vec<String>>::new());
            let (stop, cancel) = oneshot::channel();
            let (status, mut changes) = watch::channel(Status::Starting);
            let profile = spec();
            let worker = manage(&profile, &status, cancel, "localuser", |args| {
                let rejected = failure.is_some_and(|verb| verb == args[3]);
                calls.borrow_mut().push(args);
                std::future::ready(if rejected { Err(()) } else { Ok(String::new()) })
            });
            tokio::pin!(worker);
            if matches!(failure, None | Some("delete")) {
                tokio::select! {
                    _ = changes.changed() => assert!(matches!(*changes.borrow(),Status::Running)),
                    _ = &mut worker => panic!("stopped before activation"),
                }
                stop.send(()).unwrap();
            }
            let result = worker.await;
            let calls = calls.borrow();
            assert_eq!(calls[0][3], "add");
            assert_eq!(result.is_err(), failure.is_some());
            if failure == Some("add") {
                assert_eq!(calls.len(), 1);
                continue;
            }
            assert_eq!(calls.len(), 3);
            let id = &calls[0][calls[0]
                .iter()
                .position(|arg| arg == "connection.uuid")
                .unwrap()
                + 1];
            assert!(uuid::Uuid::parse_str(id).is_ok());
            assert_eq!(&calls[1][3..], ["up", "uuid", id]);
            assert_eq!(&calls[2][3..], ["delete", "uuid", id]);
            if failure == Some("delete") {
                assert_eq!(result, Err(CLEANUP))
            }
        }
    }

    #[tokio::test]
    async fn cancel_during_os_prompt_discards_the_temporary_connection() {
        let profile = spec();
        let (tx, _) = watch::channel(Status::Starting);
        let (stop, cancel) = oneshot::channel();
        let calls = RefCell::new(Vec::new());
        let worker = manage(&profile, &tx, cancel, "localuser", |args| {
            calls.borrow_mut().push(args[3].clone());
            async move {
                if args[3] == "up" {
                    std::future::pending::<()>().await;
                }
                Ok(String::new())
            }
        });
        tokio::pin!(worker);
        assert!(futures_util::poll!(&mut worker).is_pending());
        stop.send(()).unwrap();
        worker.await.unwrap();
        assert_eq!(*calls.borrow(), ["add", "up", "delete"]);
    }
}
