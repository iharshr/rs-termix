//! Linux tunnels: one volatile NetworkManager connection each, bound to a bus connection
//! of its own. NetworkManager removes it when that bus connection ends, however it ends.
//! Secrets go only through our own secret agent, never into the settings: NetworkManager
//! writes those to a file.
use super::{
    Asker, BoxFuture, Duration, Interaction, Need, Routing, Session, Stage, StageSender, Tunnel,
    TunnelEvent, TunnelInfo, VpnError, oneshot, openvpn::IpOptions, status::setup, timeout,
};
use futures_util::StreamExt;
use std::{
    collections::{BTreeMap, BTreeSet, HashMap},
    io::Read,
    net::IpAddr,
    path::{Path, PathBuf},
    sync::{Arc, Mutex, MutexGuard},
    time::SystemTime,
};
use tokio::{
    sync::{Notify, mpsc},
    task::JoinHandle,
    time::{Instant, Interval, MissedTickBehavior},
};
use zbus::{
    Connection, MatchRule, Message, MessageStream,
    message::{Header, Type as MessageType},
    zvariant::{
        self, DynamicType, ObjectPath, OwnedObjectPath, OwnedValue, Signature, Type, Value,
    },
};
use zeroize::Zeroizing;

const NM: &str = "org.freedesktop.NetworkManager";
const ROOT: &str = "/org/freedesktop/NetworkManager";
const ACTIVE: &str = "org.freedesktop.NetworkManager.Connection.Active";
const VPN: &str = "org.freedesktop.NetworkManager.VPN.Connection";
const AGENT: &str = "/org/freedesktop/NetworkManager/SecretAgent";
const AGENTS: &str = "/org/freedesktop/NetworkManager/AgentManager";
const PROPERTIES: &str = "org.freedesktop.DBus.Properties";
const LOGIND: &str = "org.freedesktop.login1";
pub(super) const OPENCONNECT: &str = "org.freedesktop.NetworkManager.openconnect";
const OPENVPN: &str = "org.freedesktop.NetworkManager.openvpn";
const DYNAMIC_CHALLENGE: &str = "x-dynamic-challenge";
const MESSAGE: &str = "x-vpn-message:";
/// Every secret of OpenConnect. OpenVPN's keys and flags come with its options.
const SESSION_KEYS: [&str; 4] = ["cookie", "gateway", "gwcert", "resolve"];

/// One ordinary call.
const REPLY: Duration = Duration::from_secs(5);
/// A call that NetworkManager answers only after polkit did. polkit 122 (Debian 12) now and
/// then takes 15 s for an answer, its limit for one rule.
const CHECKED: Duration = Duration::from_secs(25);
/// The activation call, which can wait for the system's dialog.
const DIALOG: Duration = Duration::from_secs(300);
const ACTIVATE: Duration = Duration::from_secs(30);
/// NetworkManager ignores an answer after 120 s.
const ANSWER: Duration = Duration::from_secs(110);
/// Without any signal. NetworkManager's own limit for a connection is 60 s.
const QUIET: Duration = Duration::from_secs(180);
/// For NetworkManager to end an attempt that we refused.
const REFUSED: Duration = Duration::from_secs(5);
const GONE: Duration = Duration::from_secs(10);
/// For NetworkManager to begin with a call whose answer nobody waited for.
const SETTLE: Duration = Duration::from_secs(1);
const DETAILS: Duration = Duration::from_secs(2);
const SAMPLE: Duration = Duration::from_secs(5);
const SILENT: Duration = Duration::from_secs(20);
/// A tick can come a moment early, measured from a late one. Without this allowance the
/// silence is noticed one whole sample later, at random.
const JITTER: Duration = Duration::from_secs(1);

/// One volatile VPN connection. It never contains a secret.
pub(super) struct Request {
    pub service: &'static str,
    /// `vpn.data`
    pub data: HashMap<String, String>,
    pub ip: IpOptions,
}
type Answers = HashMap<String, Zeroizing<String>>;
pub(super) trait Secrets: Send {
    /// One request of NetworkManager for our connection.
    fn answer<'a>(
        &'a mut self,
        hints: &'a [String],
    ) -> BoxFuture<'a, Result<HashMap<String, Zeroizing<String>>, VpnError>>;
    /// The password contained a one-time code, so it cannot be used again.
    fn has_code(&self) -> bool {
        false
    }
    /// A passphrase is supplied that could not be checked before.
    fn unchecked_passphrase(&self) -> bool {
        false
    }
}

pub(super) async fn activate(
    request: Request,
    secrets: Box<dyn Secrets>,
    ask: Asker,
    stage: &StageSender,
) -> Result<NmTunnel, VpnError> {
    // A dynamic challenge is asked by `secrets`, which has its own `Asker`.
    let silent = ask.interaction == Interaction::Silent;
    activate_on(System::default(), request, secrets, silent, stage).await
}

/// Whether NetworkManager runs and has a plugin for `service`.
pub(super) async fn available(service: &str) -> Result<(), VpnError> {
    System::default().available(service).await
}

/// Whether a plugin for `service` is installed, running NetworkManager or not.
pub(super) fn installed(service: &str) -> Result<(), VpnError> {
    System::default().plugin(service).map(drop)
}

/// Whether the installed plugin for `service` knows this option.
pub(super) fn plugin_supports(service: &str, option: &str) -> bool {
    Plugin::find(&System::default().plugins, service).is_some_and(|p| p.supports(option))
}

/// The name of another VPN that NetworkManager has up. Only for a notice.
#[cfg_attr(test, allow(dead_code))] // The supervisor's tests do not read a real bus.
pub(super) async fn other_vpn() -> Option<String> {
    let bus = System::default().open().await.ok()?;
    let name = other_in(&objects(&bus).await?);
    let _ = bus.close().await;
    name
}

/// An OpenConnect tunnel for a session that is already signed in.
pub(super) fn openconnect(
    protocol: &str,
    gateway: &str,
    session: &Session,
) -> (Request, Box<dyn Secrets>) {
    struct Once(Answers);
    impl Secrets for Once {
        fn answer<'a>(
            &'a mut self,
            _hints: &'a [String],
        ) -> BoxFuture<'a, Result<Answers, VpnError>> {
            Box::pin(async { Ok(std::mem::take(&mut self.0)) })
        }
    }
    let mut secrets = Answers::from([
        ("cookie".into(), session.cookie.clone()),
        ("gateway".into(), session.connect_url.clone()),
        ("gwcert".into(), session.fingerprint.clone()),
    ]);
    if let Some(resolve) = &session.resolve {
        secrets.insert("resolve".into(), resolve.clone());
    }
    let request = Request {
        service: OPENCONNECT,
        data: HashMap::from([
            ("gateway".into(), gateway.to_owned()),
            ("protocol".into(), protocol.to_owned()),
        ]),
        ip: IpOptions::default(),
    };
    (request, Box::new(Once(secrets)))
}

// ---- Which bus, and what is installed. ----

#[derive(Clone)]
struct System {
    /// None: the system bus.
    address: Option<String>,
    plugins: Vec<PathBuf>,
    /// The kernel's routing tables.
    routes: PathBuf,
}
impl Default for System {
    fn default() -> Self {
        Self {
            address: None,
            plugins: ["/etc/NetworkManager/VPN", "/usr/lib/NetworkManager/VPN"]
                .map(PathBuf::from)
                .to_vec(),
            routes: "/proc/net".into(),
        }
    }
}
impl System {
    async fn open(&self) -> Result<Connection, VpnError> {
        let builder = match &self.address {
            Some(address) => zbus::connection::Builder::address(address.as_str()),
            None => zbus::connection::Builder::system(),
        };
        let open = async { builder?.build().await };
        let missing = VpnError::ClientMissing(setup::NO_NETWORK_MANAGER);
        timeout(REPLY, open)
            .await
            .map_err(|_| missing.clone())?
            .map_err(|_| missing)
    }

    async fn available(&self, service: &str) -> Result<(), VpnError> {
        let bus = self.open().await?;
        let owner = owner(&bus).await;
        let _ = bus.close().await;
        owner.ok_or(VpnError::ClientMissing(setup::NO_NETWORK_MANAGER))?;
        self.plugin(service).map(drop)
    }

    fn plugin(&self, service: &str) -> Result<Plugin, VpnError> {
        Plugin::find(&self.plugins, service).ok_or(VpnError::ClientMissing(no_plugin(service)))
    }
}
fn no_plugin(service: &str) -> &'static str {
    match service {
        OPENCONNECT => setup::NO_OPENCONNECT_PLUGIN,
        _ => setup::NO_OPENVPN_PLUGIN,
    }
}

/// What a `*.name` file says about one plugin.
struct Plugin {
    program: PathBuf,
}
impl Plugin {
    fn find(folders: &[PathBuf], service: &str) -> Option<Self> {
        folders
            .iter()
            .filter_map(|folder| std::fs::read_dir(folder).ok())
            .flat_map(|entries| entries.flatten())
            .map(|entry| entry.path())
            .filter(|path| path.extension().is_some_and(|e| e == "name"))
            .filter_map(|path| read_at_most(&path, 64 * 1024))
            .find_map(|text| Self::parse(&String::from_utf8_lossy(&text), service))
    }
    fn parse(text: &str, service: &str) -> Option<Self> {
        let (mut ours, mut found, mut program) = (false, false, PathBuf::new());
        for line in text.lines().map(str::trim) {
            if line.starts_with('[') {
                ours = line == "[VPN Connection]";
            } else if let Some((key, value)) = line.split_once('=').filter(|_| ours) {
                match key.trim() {
                    "service" => found = value.trim() == service,
                    "program" => program = value.trim().into(),
                    _ => (),
                }
            }
        }
        found.then_some(Self { program })
    }

    /// Looks for the name in the program itself. There is no other way to ask it.
    fn supports(&self, option: &str) -> bool {
        type Cache = Mutex<HashMap<PathBuf, (Option<SystemTime>, Arc<Vec<u8>>)>>;
        static CACHE: std::sync::OnceLock<Cache> = std::sync::OnceLock::new();
        if !self.program.is_absolute() {
            return false;
        }
        let changed = std::fs::metadata(&self.program)
            .and_then(|m| m.modified())
            .ok();
        let mut cache = lock(CACHE.get_or_init(Cache::default));
        let bytes = match cache.get(&self.program) {
            Some((time, bytes)) if *time == changed => bytes.clone(),
            _ => {
                let Some(bytes) = read_at_most(&self.program, 4 * 1024 * 1024) else {
                    return false;
                };
                let bytes = Arc::new(bytes);
                cache.insert(self.program.clone(), (changed, bytes.clone()));
                bytes
            }
        };
        drop(cache);
        mentions(&bytes, option)
    }
}
fn read_at_most(path: &Path, limit: u64) -> Option<Vec<u8>> {
    let mut bytes = Vec::new();
    let file = std::fs::File::open(path).ok()?;
    file.take(limit).read_to_end(&mut bytes).ok()?;
    Some(bytes)
}
/// The end of the name must match, because `data-ciphers` is not `data-ciphers-fallback`.
/// Its start need not: a linker can store `auth` as the end of `tls-auth`.
fn mentions(program: &[u8], option: &str) -> bool {
    let name = option.as_bytes();
    !name.is_empty()
        && program.windows(name.len() + 1).any(|w| {
            w.starts_with(name)
                && !(w[name.len()].is_ascii_alphanumeric() || b"-_".contains(&w[name.len()]))
        })
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(|e| e.into_inner())
}

// ---- Calls. ----

async fn call<B: serde::Serialize + DynamicType>(
    bus: &Connection,
    destination: &str,
    path: &str,
    interface: &str,
    method: &str,
    body: &B,
) -> Option<zbus::Result<Message>> {
    call_within(REPLY, bus, destination, path, interface, method, body).await
}
async fn call_within<B: serde::Serialize + DynamicType>(
    limit: Duration,
    bus: &Connection,
    destination: &str,
    path: &str,
    interface: &str,
    method: &str,
    body: &B,
) -> Option<zbus::Result<Message>> {
    let reply = bus.call_method(Some(destination), path, Some(interface), method, body);
    timeout(limit, reply).await.ok()
}
/// The unique name of NetworkManager on this bus. Starts nothing.
async fn owner(bus: &Connection) -> Option<String> {
    let bus_name = "org.freedesktop.DBus";
    let reply = call(
        bus,
        bus_name,
        "/org/freedesktop/DBus",
        bus_name,
        "GetNameOwner",
        &NM,
    )
    .await?
    .ok()?;
    reply.body().deserialize().ok()
}
async fn property(
    bus: &Connection,
    destination: &str,
    path: &str,
    interface: &str,
    name: &str,
) -> Option<zbus::Result<OwnedValue>> {
    let reply = call(
        bus,
        destination,
        path,
        PROPERTIES,
        "Get",
        &(interface, name),
    )
    .await?;
    Some(reply.and_then(|r| r.body().deserialize()))
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Permission {
    Granted,
    /// The system wants to ask the user.
    Dialog,
}
/// Decided before the activation, because NetworkManager may drop the main interface after
/// a call that is refused.
async fn permission(bus: &Connection, silent: bool) -> Result<Permission, VpnError> {
    // Only an answer can refuse. A call that fails or gets no reply says nothing about rights.
    let reply = call_within(CHECKED, bus, NM, ROOT, NM, "GetPermissions", &())
        .await
        .ok_or(VpnError::Activation)?
        .map_err(|error| refused(&error))?;
    let answers: HashMap<String, String> = reply
        .body()
        .deserialize()
        .map_err(|_| VpnError::Activation)?;
    let answers = ["network-control", "settings.modify.own"]
        .map(|name| answers.get(&format!("{NM}.{name}")).map(String::as_str));
    if answers == [Some("yes"); 2] {
        return Ok(Permission::Granted);
    }
    if !answers
        .iter()
        .all(|a| matches!(a, Some("yes") | Some("auth")))
    {
        return Err(VpnError::Permission);
    }
    if silent {
        return Err(VpnError::ApprovalNeeded);
    }
    // Without a desktop no dialog could appear and the call would be refused.
    if !on_a_desktop(bus).await {
        return Err(VpnError::Permission);
    }
    Ok(Permission::Dialog)
}
/// Whether this process belongs to a local, active, graphical session. A desktop starts
/// programs outside the session's own scope. Then the user's display session counts, as
/// it does for polkit.
async fn on_a_desktop(bus: &Connection) -> bool {
    async fn check(bus: &Connection) -> Option<bool> {
        let manager = "org.freedesktop.login1.Manager";
        let path = "/org/freedesktop/login1";
        let by_pid = call(
            bus,
            LOGIND,
            path,
            manager,
            "GetSessionByPID",
            &std::process::id(),
        )
        .await?;
        let session = match by_pid {
            Ok(reply) => reply.body().deserialize::<OwnedObjectPath>().ok()?,
            Err(_) => {
                let uid = rustix::process::getuid().as_raw();
                let user = call(bus, LOGIND, path, manager, "GetUser", &uid)
                    .await?
                    .ok()?;
                let user: OwnedObjectPath = user.body().deserialize().ok()?;
                let display = property(
                    bus,
                    LOGIND,
                    user.as_str(),
                    "org.freedesktop.login1.User",
                    "Display",
                )
                .await?
                .ok()?;
                <(String, OwnedObjectPath)>::try_from(display).ok()?.1
            }
        };
        let get = async |name| {
            property(
                bus,
                LOGIND,
                session.as_str(),
                "org.freedesktop.login1.Session",
                name,
            )
            .await?
            .ok()
        };
        let remote = bool::try_from(get("Remote").await?).ok()?;
        let active = bool::try_from(get("Active").await?).ok()?;
        let kind = String::try_from(get("Type").await?).ok()?;
        Some(!remote && active && ["x11", "wayland", "mir"].contains(&kind.as_str()))
    }
    check(bus).await.unwrap_or(false)
}
/// The system account, for the connection's permissions.
async fn account() -> Option<String> {
    let id = tokio::process::Command::new("/usr/bin/id")
        .env_clear()
        .arg("-un")
        .stdin(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .kill_on_drop(true)
        .output();
    let output = timeout(REPLY, id).await.ok()?.ok()?;
    let name = String::from_utf8(output.stdout).ok()?.trim().to_owned();
    (output.status.success()
        && !name.is_empty()
        && !name.contains(|c: char| c == ':' || c.is_control()))
    .then_some(name)
}

// ---- The secret agent. ----

/// What the agent learned about this activation.
#[derive(Default)]
struct Record {
    /// Wins over NetworkManager's reason.
    cause: Option<VpnError>,
    given: BTreeSet<String>,
    connected: bool,
}
#[derive(Default)]
struct Shared {
    record: Mutex<Record>,
    refused: Notify,
    /// Signed in with a session, not with a password.
    session: bool,
}
impl Shared {
    fn cause(&self) -> Option<VpnError> {
        lock(&self.record).cause.clone()
    }
    /// What the agent recorded wins over NetworkManager's reason.
    fn verdict(&self, reason: VpnError) -> VpnError {
        match self.cause().unwrap_or(reason) {
            // A refused session says nothing about the password.
            VpnError::Rejected if self.session => VpnError::NeedsSignIn(Need::Password),
            error => error,
        }
    }
}

struct Question {
    hints: Vec<String>,
    reply: oneshot::Sender<Option<Reply>>,
}
/// Serialised as the value of `vpn.secrets` without another copy.
struct Reply(Answers);
impl Type for Reply {
    const SIGNATURE: &'static Signature = &Signature::Variant;
}
impl serde::Serialize for Reply {
    fn serialize<S: serde::Serializer>(&self, out: S) -> Result<S::Ok, S::Error> {
        // In a fixed order: zbus serialises twice, first for the length. Another order needs
        // other padding, and then the reply never arrives.
        let secrets: BTreeMap<&str, &str> = self
            .0
            .iter()
            .map(|(key, value)| (key.as_str(), value.as_str()))
            .collect();
        zvariant::as_value::serialize(&secrets, out)
    }
}

#[derive(Debug, zbus::DBusError)]
#[zbus(prefix = "org.freedesktop.NetworkManager.SecretAgent")]
enum Refusal {
    #[zbus(error)]
    ZBus(zbus::Error),
    NotAuthorized(String),
    /// Hands the question to another agent. Never for our connection.
    NoSecrets(String),
    UserCanceled(String),
    AgentCanceled(String),
}

/// It runs on the bus connection's own thread, so it only passes questions on.
struct Agent {
    /// The unique name of NetworkManager.
    owner: String,
    uuid: String,
    questions: mpsc::Sender<Question>,
    cancelled: Arc<Notify>,
}
impl Agent {
    fn check(&self, header: &Header<'_>) -> Result<(), Refusal> {
        if header.sender().is_some_and(|s| s.as_str() == self.owner) {
            return Ok(());
        }
        Err(Refusal::NotAuthorized("Not NetworkManager.".into()))
    }
}
#[zbus::interface(name = "org.freedesktop.NetworkManager.SecretAgent")]
impl Agent {
    async fn get_secrets(
        &self,
        #[zbus(header)] header: Header<'_>,
        connection: HashMap<String, HashMap<String, OwnedValue>>,
        _path: OwnedObjectPath,
        setting: String,
        hints: Vec<String>,
        _flags: u32,
    ) -> Result<HashMap<&'static str, HashMap<&'static str, Reply>>, Refusal> {
        self.check(&header)?;
        let uuid = connection
            .get("connection")
            .and_then(|c| c.get("uuid"))
            .and_then(|v| v.downcast_ref::<&str>().ok());
        if uuid != Some(self.uuid.as_str()) {
            return Err(Refusal::NoSecrets("Another connection.".into()));
        }
        let cancelled = || Refusal::UserCanceled("No secrets.".into());
        if setting != "vpn" {
            return Err(cancelled());
        }
        let withdrawn = self.cancelled.notified();
        let (reply, answer) = oneshot::channel();
        self.questions
            .send(Question { hints, reply })
            .await
            .map_err(|_| cancelled())?;
        tokio::select! {
            answer = answer => {
                let secrets = answer.ok().flatten().ok_or_else(cancelled)?;
                Ok(HashMap::from([("vpn", HashMap::from([("secrets", secrets)]))]))
            }
            () = withdrawn => Err(Refusal::AgentCanceled("Withdrawn.".into())),
        }
    }
    async fn cancel_get_secrets(
        &self,
        #[zbus(header)] header: Header<'_>,
        _path: OwnedObjectPath,
        _setting: String,
    ) -> Result<(), Refusal> {
        self.check(&header)?;
        self.cancelled.notify_waiters();
        Ok(())
    }
    /// Nothing is ever stored through NetworkManager.
    async fn save_secrets(
        &self,
        _connection: HashMap<String, HashMap<String, OwnedValue>>,
        _path: OwnedObjectPath,
    ) {
    }
    async fn delete_secrets(
        &self,
        _connection: HashMap<String, HashMap<String, OwnedValue>>,
        _path: OwnedObjectPath,
    ) {
    }
}

/// Answers the agent's questions where timers and the user's questions work.
async fn keep(
    mut secrets: Box<dyn Secrets>,
    mut questions: mpsc::Receiver<Question>,
    shared: Arc<Shared>,
    dynamic: bool,
) {
    while let Some(Question { hints, mut reply }) = questions.recv().await {
        let result = tokio::select! {
            result = supply(&mut *secrets, &hints, &shared, dynamic, ANSWER) => result,
            // Dropping the answer also withdraws a question to the user.
            () = reply.closed() => continue,
        };
        let answer = match result {
            Ok(answers) => Some(Reply(answers)),
            Err(error) => {
                lock(&shared.record).cause.get_or_insert(error);
                shared.refused.notify_one();
                None
            }
        };
        let _ = reply.send(answer);
    }
}
async fn supply(
    secrets: &mut dyn Secrets,
    hints: &[String],
    shared: &Shared,
    dynamic: bool,
    limit: Duration,
) -> Result<Answers, VpnError> {
    let message = hints.iter().find_map(|h| h.strip_prefix(MESSAGE));
    // `x-dynamic-challenge:challenge-response` asks for `challenge-response`.
    let wanted: Vec<&str> = hints
        .iter()
        .filter(|h| !h.starts_with(MESSAGE))
        .map(|h| h.rsplit_once(':').map_or(h.as_str(), |(_, key)| key))
        .collect();
    {
        let record = lock(&shared.record);
        if let Some(cause) = &record.cause {
            return Err(cause.clone());
        }
        let again = |key: &str| wanted.contains(&key) && record.given.contains(key);
        if wanted.is_empty() && !record.given.is_empty() {
            return Err(VpnError::NeedsSignIn(Need::Password));
        }
        if record.given.iter().any(|key| again(key)) {
            // A second request is the rejection.
            return Err(if again("cert-pass") {
                VpnError::PassphraseWrong
            } else if record.connected && secrets.has_code() {
                VpnError::NeedsSignIn(Need::Code)
            } else if !dynamic && message.is_some_and(|m| m != "A password is required.") {
                // Plugin 1.10 puts the server's question in place of its own text.
                VpnError::ChallengeUnsupported
            } else {
                VpnError::Rejected
            });
        }
    }
    let mut answers = timeout(limit, secrets.answer(hints))
        .await
        .map_err(|_| VpnError::PromptTimeout)??;
    let mut record = lock(&shared.record);
    answers.retain(|key, _| !record.given.contains(key));
    if answers.is_empty() {
        return Err(VpnError::NeedsSignIn(Need::Password));
    }
    record.given.extend(answers.keys().cloned());
    Ok(answers)
}

// ---- Signals. ----

enum Signal {
    Vpn {
        path: String,
        state: u32,
        reason: u32,
    },
    Active {
        path: String,
        state: u32,
    },
    /// NetworkManager or the bus is gone.
    Gone,
}
struct Signals {
    vpn: MessageStream,
    active: MessageStream,
    owner: MessageStream,
}
impl Signals {
    async fn subscribe(bus: &Connection, owner: &str) -> zbus::Result<Self> {
        let rule = |interface: &'static str, member: &'static str| {
            MatchRule::builder()
                .msg_type(MessageType::Signal)
                .interface(interface)?
                .member(member)
        };
        let vpn = rule(VPN, "VpnStateChanged")?.sender(owner)?.build();
        let active = rule(ACTIVE, "StateChanged")?.sender(owner)?.build();
        let gone = rule("org.freedesktop.DBus", "NameOwnerChanged")?
            .sender("org.freedesktop.DBus")?
            .add_arg(NM)?
            .build();
        Ok(Self {
            vpn: MessageStream::for_match_rule(vpn, bus, None).await?,
            active: MessageStream::for_match_rule(active, bus, None).await?,
            owner: MessageStream::for_match_rule(gone, bus, None).await?,
        })
    }
    /// Safe to cancel. Every stream has to be read, or a full one blocks the others.
    async fn next(&mut self) -> Signal {
        let parts = |message: zbus::Result<Message>| {
            let message = message.ok()?;
            let path = message.header().path()?.to_string();
            let (state, reason) = message.body().deserialize::<(u32, u32)>().ok()?;
            Some((path, state, reason))
        };
        loop {
            tokio::select! {
                biased;
                signal = self.vpn.next() => match signal {
                    None => return Signal::Gone,
                    Some(message) => if let Some((path, state, reason)) = parts(message) {
                        return Signal::Vpn { path, state, reason };
                    }
                },
                signal = self.active.next() => match signal {
                    None => return Signal::Gone,
                    Some(message) => if let Some((path, state, _)) = parts(message) {
                        return Signal::Active { path, state };
                    }
                },
                _ = self.owner.next() => return Signal::Gone,
            }
        }
    }
}

const ACTIVATED: u32 = 5;
fn ended(state: u32) -> bool {
    matches!(state, 6 | 7)
}
/// NetworkManager's reason, if the agent did not record a better one.
fn reason(
    code: u32,
    connected: bool,
    unchecked_passphrase: bool,
    missing: &'static str,
) -> VpnError {
    match code {
        // Stopped elsewhere, or its connection was deleted: off, without a reconnect.
        2 | 11 => VpnError::Cancelled,
        3 => VpnError::Lost,
        5 => VpnError::Configuration,
        6 => VpnError::Timeout,
        9 => VpnError::NeedsSignIn(Need::Password),
        10 => VpnError::Rejected,
        _ if connected => VpnError::Lost,
        7 => VpnError::ClientMissing(missing),
        // The `.name` file was there when we started.
        8 => VpnError::PluginOutdated,
        0 if unchecked_passphrase => VpnError::PassphraseWrong,
        _ => VpnError::Activation,
    }
}

// ---- The connection. ----

/// The bus connection that the VPN is bound to. Dropping it ends the VPN.
struct Link {
    bus: Connection,
    keeper: Option<JoinHandle<()>>,
    /// From the activation call until the tunnel is handed over.
    undo: Option<Undo>,
}
impl Drop for Link {
    fn drop(&mut self) {
        if let Some(keeper) = &self.keeper {
            keeper.abort();
        }
        if let Some(undo) = self.undo.take()
            && let Ok(runtime) = tokio::runtime::Handle::try_current()
        {
            runtime.spawn(undo.run(self.bus.clone()));
        }
        // Streams and the agent hold the connection too, so only closing it is certain.
        // The executor has a thread of its own.
        let bus = self.bus.clone();
        self.bus
            .executor()
            .spawn(
                async move {
                    let _ = bus.close().await;
                },
                "close",
            )
            .detach();
    }
}

/// Confirms the end of an activation that was given up. The supervisor waits for its `stage`.
struct Undo {
    system: System,
    uuid: String,
    /// Known after the call.
    active: Option<OwnedObjectPath>,
    stage: StageSender,
}
impl Undo {
    async fn run(self, bus: Connection) {
        let active = match &self.active {
            Some(path) => Which::Path(path),
            None => Which::Uuid(&self.uuid),
        };
        if close_and_check(&self.system, &bus, active).await.is_err() {
            self.stage.send_replace(Stage::Failed);
        }
    }
}
#[derive(Clone, Copy)]
enum Which<'a> {
    Path(&'a OwnedObjectPath),
    Uuid(&'a str),
}
impl Which<'_> {
    async fn gone(self, observer: &Connection) -> bool {
        match self {
            Self::Path(path) => {
                match property(observer, NM, path.as_str(), ACTIVE, "State").await {
                    // The object does not exist any more, or NetworkManager does not.
                    Some(Err(zbus::Error::MethodError(..))) => true,
                    Some(Ok(state)) => u32::try_from(&state) == Ok(4),
                    _ => false,
                }
            }
            Self::Uuid(uuid) => match objects(observer).await {
                Some(objects) => !has_uuid(&objects, uuid),
                None => owner(observer).await.is_none(),
            },
        }
    }
}
/// Close the bus connection that a VPN is bound to, and wait until the VPN is gone.
async fn close_and_check(
    system: &System,
    bus: &Connection,
    active: Which<'_>,
) -> Result<(), VpnError> {
    let observer = system.open().await.map_err(|_| VpnError::Cleanup)?;
    let _ = timeout(REPLY, bus.clone().close()).await;
    let deadline = Instant::now() + GONE;
    let mut since = None;
    let result = loop {
        let now = Instant::now();
        if active.gone(&observer).await {
            let since = *since.get_or_insert(now);
            if matches!(active, Which::Path(_)) || now - since >= SETTLE {
                break Ok(());
            }
        } else if now >= deadline {
            break Err(VpnError::Cleanup);
        } else {
            since = None;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    };
    let _ = observer.close().await;
    result
}

fn family(
    options: &super::openvpn::options::IpFamily,
    v6: bool,
) -> HashMap<&'static str, Value<'static>> {
    let mut out = HashMap::from([
        ("method", Value::from("auto")),
        ("never-default", Value::from(options.never_default)),
        (
            "ignore-auto-routes",
            Value::from(options.ignore_auto_routes),
        ),
    ]);
    if !options.routes.is_empty() {
        let routes: Vec<HashMap<&str, Value<'static>>> = options
            .routes
            .iter()
            .map(|(network, prefix)| {
                HashMap::from([
                    ("dest", Value::from(network.to_string())),
                    ("prefix", Value::from(u32::from(*prefix))),
                ])
            })
            .collect();
        out.insert("route-data", Value::from(routes));
    }
    // The older form of `dns-data`, which every version reads.
    let v4: Vec<u32> = options
        .dns
        .iter()
        .filter_map(|ip| match ip {
            IpAddr::V4(ip) => Some(u32::from_ne_bytes(ip.octets())),
            IpAddr::V6(_) => None,
        })
        .collect();
    let long: Vec<Vec<u8>> = options
        .dns
        .iter()
        .filter_map(|ip| match ip {
            IpAddr::V6(ip) => Some(ip.octets().to_vec()),
            IpAddr::V4(_) => None,
        })
        .collect();
    if v6 && !long.is_empty() {
        out.insert("dns", Value::from(long));
    } else if !v6 && !v4.is_empty() {
        out.insert("dns", Value::from(v4));
    }
    if !options.dns_search.is_empty() {
        out.insert("dns-search", Value::from(options.dns_search.clone()));
    }
    out
}

/// The server, for display: a name or address without a path, or nothing if there are more.
fn server(request: &Request) -> String {
    let text = |key: &str| request.data.get(key).map_or("", String::as_str);
    if request.service == OPENCONNECT {
        let url = text("gateway");
        let host = url.strip_prefix("https://").unwrap_or(url);
        return host.split('/').next().unwrap_or_default().to_owned();
    }
    let remote = text("remote").trim();
    if remote.contains([',', ' ']) {
        return String::new();
    }
    // `host:port:proto`, where an IPv6 host has brackets or colons of its own.
    let mut parts = remote.rsplitn(3, ':');
    let (last, middle, first) = (parts.next(), parts.next(), parts.next());
    match (first, middle, last) {
        (Some(host), Some(port), Some(_)) if port.parse::<u16>().is_ok() => host,
        _ => remote,
    }
    .trim_matches(['[', ']'])
    .to_owned()
}

async fn activate_on(
    system: System,
    mut request: Request,
    secrets: Box<dyn Secrets>,
    silent: bool,
    stage: &StageSender,
) -> Result<NmTunnel, VpnError> {
    if request.service == OPENCONNECT {
        for key in SESSION_KEYS {
            request.data.insert(format!("{key}-flags"), "2".into());
        }
    }
    let secret = [
        "password",
        "cert-pass",
        "cookie",
        "gwcert",
        "resolve",
        "challenge-response",
    ];
    if secret.iter().any(|key| request.data.contains_key(*key))
        || request
            .data
            .iter()
            .any(|(key, value)| key.chars().chain(value.chars()).any(char::is_control))
    {
        return Err(VpnError::Internal);
    }
    let plugin = system.plugin(request.service)?;
    let missing = no_plugin(request.service);
    let mut link = Link {
        bus: system.open().await?,
        keeper: None,
        undo: None,
    };
    let owner = owner(&link.bus)
        .await
        .ok_or(VpnError::ClientMissing(setup::NO_NETWORK_MANAGER))?;
    let permission = permission(&link.bus, silent).await?;
    let user = account().await.ok_or(VpnError::Internal)?;

    let uuid = uuid::Uuid::new_v4().to_string();
    let shared = Arc::new(Shared {
        session: request.service == OPENCONNECT,
        ..Shared::default()
    });
    let unchecked = secrets.unchecked_passphrase();
    let dynamic = request.service != OPENVPN || plugin.supports(DYNAMIC_CHALLENGE);
    let (questions, waiting) = mpsc::channel(4);
    link.keeper = Some(tokio::spawn(keep(
        secrets,
        waiting,
        shared.clone(),
        dynamic,
    )));
    let agent = Agent {
        owner: owner.clone(),
        uuid: uuid.clone(),
        questions,
        cancelled: Arc::default(),
    };
    let served = link.bus.object_server().at(AGENT, agent).await;
    served.map_err(|_| VpnError::Internal)?;
    // The name has to differ from every other agent of this user. 1: with VPN hints.
    let register = (format!("rs-termix.{uuid}"), 1u32);
    match call_within(
        CHECKED,
        &link.bus,
        NM,
        AGENTS,
        "org.freedesktop.NetworkManager.AgentManager",
        "RegisterWithCapabilities",
        &register,
    )
    .await
    {
        Some(Ok(_)) => (),
        Some(Err(error)) => return Err(refused(&error)),
        None => return Err(VpnError::Activation),
    }
    let signals = timeout(REPLY, Signals::subscribe(&link.bus, &owner))
        .await
        .ok()
        .and_then(Result::ok)
        .ok_or(VpnError::Activation)?;

    link.undo = Some(Undo {
        system: system.clone(),
        uuid: uuid.clone(),
        active: None,
        stage: stage.clone(),
    });
    let settings = HashMap::from([
        (
            "connection",
            HashMap::from([
                ("id", Value::from(format!("rs-termix-{uuid}"))),
                ("uuid", Value::from(uuid)),
                ("type", Value::from("vpn")),
                ("autoconnect", Value::from(false)),
                ("permissions", Value::from(vec![format!("user:{user}:")])),
            ]),
        ),
        (
            "vpn",
            HashMap::from([
                ("service-type", Value::from(request.service)),
                ("data", Value::from(request.data.clone())),
            ]),
        ),
        ("ipv4", family(&request.ip.ipv4, false)),
        ("ipv6", family(&request.ip.ipv6, true)),
    ]);
    let options = HashMap::from([
        ("persist", Value::from("volatile")),
        ("bind-activation", Value::from("dbus-client")),
    ]);
    let any = ObjectPath::from_static_str_unchecked("/");
    let dialog = permission == Permission::Dialog;
    let (shown, limit) = if dialog {
        (Stage::Approval, DIALOG)
    } else {
        (Stage::Configuring, ACTIVATE)
    };
    stage.send_replace(shown);
    let body = (settings, &any, &any, options);
    let reply = link
        .bus
        .call_method(Some(NM), ROOT, Some(NM), "AddAndActivateConnection2", &body);
    let reply = match timeout(limit, reply).await {
        Ok(Ok(reply)) => reply,
        Ok(Err(error)) => {
            if matches!(error, zbus::Error::MethodError(..)) {
                // It did not start anything.
                link.undo = None;
            }
            return Err(shared.verdict(refused(&error)));
        }
        Err(_) if dialog => return Err(shared.verdict(VpnError::PromptTimeout)),
        Err(_) => return Err(shared.verdict(VpnError::Activation)),
    };
    drop(body);
    let (_, active, _): (
        OwnedObjectPath,
        OwnedObjectPath,
        HashMap<String, OwnedValue>,
    ) = reply
        .body()
        .deserialize()
        .map_err(|_| VpnError::Activation)?;
    if let Some(undo) = &mut link.undo {
        undo.active = Some(active.clone());
    }
    stage.send_replace(Stage::Configuring);

    let info = TunnelInfo {
        server: server(&request),
        ..TunnelInfo::default()
    };
    let mut tunnel = NmTunnel::new(system, link, signals, active, shared, dialog, info);
    let mut deadline = Instant::now() + QUIET;
    let error = loop {
        tokio::select! {
            biased;
            signal = tunnel.signals.next() => match signal {
                Signal::Vpn { path, state, reason: code } if path == tunnel.active.as_str() => {
                    if state == ACTIVATED {
                        lock(&tunnel.shared.record).connected = true;
                        tunnel.read_details().await;
                        tunnel.read_routing();
                        tunnel.link.undo = None;
                        return Ok(tunnel);
                    }
                    if ended(state) {
                        tunnel.over = true;
                        break tunnel.shared.verdict(reason(code, false, unchecked, missing));
                    }
                    deadline = deadline.max(Instant::now() + QUIET);
                }
                Signal::Gone => {
                    tunnel.over = true;
                    break tunnel.shared.verdict(VpnError::Lost);
                }
                _ => (),
            },
            // Give NetworkManager a moment to end it by itself.
            () = tunnel.shared.refused.notified() => deadline = Instant::now() + REFUSED,
            () = tokio::time::sleep_until(deadline) => {
                break tunnel.shared.verdict(VpnError::Timeout);
            }
        }
    };
    let ended = tunnel.end().await;
    tunnel.link.undo = None;
    ended.and(Err(error))
}
fn refused(error: &zbus::Error) -> VpnError {
    let zbus::Error::MethodError(name, _, _) = error else {
        return VpnError::Activation;
    };
    match name.rsplit('.').next().unwrap_or_default() {
        "PermissionDenied" | "NotAuthorized" | "AccessDenied" => VpnError::Permission,
        "ServiceUnknown" | "NameHasNoOwner" => VpnError::ClientMissing(setup::NO_NETWORK_MANAGER),
        _ => VpnError::Activation,
    }
}

pub(super) struct NmTunnel {
    system: System,
    link: Link,
    signals: Signals,
    active: OwnedObjectPath,
    shared: Arc<Shared>,
    /// The system asked the user for approval, and would ask again before a stop.
    dialog: bool,
    info: TunnelInfo,
    session: Option<Session>,
    meter: Meter,
    tick: Interval,
    /// Reads left to complete `info`.
    reads: u8,
    /// NetworkManager has ended it.
    over: bool,
    /// The end was reported.
    reported: bool,
    /// The agent refused a question, so NetworkManager should end it by then.
    limit: Option<Instant>,
}
impl NmTunnel {
    fn new(
        system: System,
        link: Link,
        signals: Signals,
        active: OwnedObjectPath,
        shared: Arc<Shared>,
        dialog: bool,
        info: TunnelInfo,
    ) -> Self {
        let mut tick = tokio::time::interval(SAMPLE);
        tick.set_missed_tick_behavior(MissedTickBehavior::Delay);
        Self {
            system,
            link,
            signals,
            active,
            shared,
            dialog,
            info,
            session: None,
            meter: Meter::default(),
            tick,
            reads: 6,
            over: false,
            reported: false,
            limit: None,
        }
    }

    /// Keep the session that this tunnel uses, for a reconnect.
    pub(super) fn with_session(mut self, session: Session) -> Self {
        self.session = Some(session);
        self
    }

    /// What the computer's routes send through this tunnel now. None: not known.
    fn routing(&self) -> Option<Routing> {
        let interface = self.info.interface.as_deref()?;
        let through = |table: &str, v6| routes_everything(table, v6, interface);
        let v4 = std::fs::read_to_string(self.system.routes.join("route")).ok()?;
        // Does not exist if the kernel has no IPv6.
        let v6 = std::fs::read_to_string(self.system.routes.join("ipv6_route"));
        Some(
            match (through(&v4, false), through(&v6.unwrap_or_default(), true)) {
                (true, true) => Routing::All,
                (true, false) => Routing::AllIpv4,
                (false, _) => Routing::VpnOnly,
            },
        )
    }
    /// True if it changed. NetworkManager may set the routes after it reports the tunnel.
    fn read_routing(&mut self) -> bool {
        let routing = self.routing();
        std::mem::replace(&mut self.info.routing, routing) != routing
    }

    /// Address and interface. A failed or slow read changes nothing.
    async fn read_details(&mut self) -> bool {
        self.reads = self.reads.saturating_sub(1);
        let read = timeout(DETAILS, objects(&self.link.bus)).await;
        let Some(objects) = read.ok().flatten() else {
            return false;
        };
        let (address, address6, interface) = details(&objects, self.active.as_str());
        let before = self.info.clone();
        self.info.address = address.or(before.address);
        self.info.address6 = address6.or(before.address6);
        self.info.interface = interface.or(before.interface.clone());
        self.info.address != before.address
            || self.info.address6 != before.address6
            || self.info.interface != before.interface
    }

    fn lost(&mut self, error: VpnError) -> TunnelEvent {
        self.reported = true;
        TunnelEvent::Lost(self.shared.verdict(error))
    }

    /// Returns once NetworkManager has ended the VPN.
    async fn end(&mut self) -> Result<(), VpnError> {
        if self.over {
            return Ok(());
        }
        // Someone who had to approve the start would be asked again. Closing the bus
        // connection needs no permission.
        if !self.dialog {
            let stop = call(
                &self.link.bus,
                NM,
                ROOT,
                NM,
                "DeactivateConnection",
                &self.active,
            );
            if let Some(Ok(_)) = stop.await {
                let gone = async {
                    loop {
                        match self.signals.next().await {
                            Signal::Gone => return,
                            Signal::Vpn { path, state, .. }
                                if path == self.active.as_str() && ended(state) =>
                            {
                                return;
                            }
                            // 4: deactivated
                            Signal::Active { path, state: 4 } if path == self.active.as_str() => {
                                return;
                            }
                            _ => (),
                        }
                    }
                };
                if timeout(GONE, gone).await.is_ok() {
                    self.over = true;
                    return Ok(());
                }
            }
        }
        self.drop_and_check().await
    }
    async fn drop_and_check(&mut self) -> Result<(), VpnError> {
        let active = Which::Path(&self.active);
        close_and_check(&self.system, &self.link.bus, active).await?;
        self.over = true;
        Ok(())
    }
}
impl Tunnel for NmTunnel {
    fn info(&self) -> TunnelInfo {
        self.info.clone()
    }
    fn next(&mut self) -> BoxFuture<'_, TunnelEvent> {
        Box::pin(async {
            if self.reported {
                std::future::pending::<()>().await;
            }
            loop {
                tokio::select! {
                    biased;
                    signal = self.signals.next() => match signal {
                        Signal::Vpn { path, state, reason: code }
                            if path == self.active.as_str() && ended(state) =>
                        {
                            self.over = true;
                            return self.lost(reason(code, true, false, setup::NO_NETWORK_MANAGER));
                        }
                        Signal::Gone => {
                            self.over = true;
                            return self.lost(VpnError::Lost);
                        }
                        _ => (),
                    },
                    () = self.shared.refused.notified() => {
                        self.limit = Some(Instant::now() + REFUSED);
                    }
                    () = tokio::time::sleep_until(self.limit.unwrap_or_else(Instant::now)),
                        if self.limit.is_some() => return self.lost(VpnError::Lost),
                    _ = self.tick.tick() => {
                        if let Some(event) = self.meter.sample(Instant::now(), self.traffic()) {
                            return event;
                        }
                        let found = self.info.interface.is_none() && self.reads > 0
                            && self.read_details().await;
                        if self.read_routing() || found {
                            return TunnelEvent::Info(self.info.clone());
                        }
                    }
                }
            }
        })
    }
    fn traffic(&self) -> Option<(u64, u64)> {
        counters(Path::new("/sys/class/net"), self.info.interface.as_deref()?)
    }
    /// NetworkManager's plugins always log off, so there is no session to keep.
    fn stop(mut self: Box<Self>, _keep_session: bool) -> BoxFuture<'static, Result<(), VpnError>> {
        Box::pin(async move { self.end().await })
    }
    fn session(&self) -> Option<Session> {
        self.session.clone()
    }
}

// ---- Traffic. ----

/// NetworkManager has no signal for a tunnel that passes nothing, so the counters decide.
#[derive(Default)]
struct Meter {
    /// Bytes received and sent, and when they were read.
    last: Option<(u64, u64, Instant)>,
    /// Since when something was sent without any byte coming back.
    unanswered: Option<Instant>,
    interrupted: bool,
}
impl Meter {
    fn sample(&mut self, now: Instant, counts: Option<(u64, u64)>) -> Option<TunnelEvent> {
        let Some((received, sent)) = counts else {
            (self.last, self.unanswered) = (None, None);
            return None;
        };
        let (before_in, before_out, before) = self.last.replace((received, sent, now))?;
        if received != before_in {
            self.unanswered = None;
            return std::mem::take(&mut self.interrupted).then_some(TunnelEvent::Resumed);
        }
        // Nothing has come in since the sample before this one, so the silence counts from it.
        if sent != before_out {
            self.unanswered.get_or_insert(before);
        }
        if !self.interrupted && self.unanswered.is_some_and(|t| now - t + JITTER >= SILENT) {
            self.interrupted = true;
            return Some(TunnelEvent::Interrupted);
        }
        None
    }
}
fn counters(folder: &Path, interface: &str) -> Option<(u64, u64)> {
    if interface.is_empty() || interface.starts_with('.') || interface.contains('/') {
        return None;
    }
    let read = |name: &str| {
        let path = folder.join(interface).join("statistics").join(name);
        std::fs::read_to_string(path).ok()?.trim().parse().ok()
    };
    Some((read("rx_bytes")?, read("tx_bytes")?))
}

/// Whether the kernel's table sends the whole internet through this interface. As in the kernel,
/// the most specific route wins, then the lowest metric: many VPNs leave the default route alone
/// and add two halves, or for IPv6 a few blocks. Routes narrower than a sixteenth are ignored.
fn routes_everything(table: &str, v6: bool, interface: &str) -> bool {
    struct Wide<'a> {
        interface: &'a str,
        /// The first four bits, and how many of them count.
        start: u32,
        length: u32,
        metric: u32,
    }
    let routes: Vec<_> = table
        .lines()
        .filter_map(|line| {
            let fields: Vec<&str> = line.split_whitespace().collect();
            let hex = |field: &str| u32::from_str_radix(field, 16).ok();
            let route = if v6 {
                Wide {
                    interface: fields.get(9)?,
                    start: hex(fields[0].get(..1)?)?,
                    length: hex(fields[1])?,
                    metric: hex(fields[5])?,
                }
            } else {
                // The kernel prints addresses as numbers in its own byte order.
                Wide {
                    interface: fields.first()?,
                    start: u32::from_be(hex(fields.get(1)?)?) >> 28,
                    length: hex(fields.get(7)?)?.count_ones(),
                    metric: fields[6].parse().ok()?,
                }
            };
            (route.length <= 4 && route.interface != "lo").then_some(route)
        })
        .collect();
    // Public addresses: 2000::/3, and everything below the multicast addresses of IPv4.
    let mut internet = if v6 { 2..4 } else { 0..14 };
    internet.all(|block| {
        routes
            .iter()
            .filter(|route| (route.start ^ block) >> (4 - route.length) == 0)
            .min_by_key(|route| (std::cmp::Reverse(route.length), route.metric))
            .is_some_and(|route| route.interface == interface)
    })
}

// ---- NetworkManager's objects. ----

type Objects = HashMap<OwnedObjectPath, HashMap<String, HashMap<String, OwnedValue>>>;
async fn objects(bus: &Connection) -> Option<Objects> {
    let reply = call(
        bus,
        NM,
        "/org/freedesktop",
        "org.freedesktop.DBus.ObjectManager",
        "GetManagedObjects",
        &(),
    )
    .await?
    .ok()?;
    reply.body().deserialize().ok()
}
struct View<'a>(&'a Objects);
impl<'a> View<'a> {
    fn value(&self, path: &str, interface: &str, name: &str) -> Option<&'a Value<'static>> {
        let path = ObjectPath::try_from(path).ok()?;
        self.0.get(&path)?.get(interface)?.get(name).map(|v| &**v)
    }
    fn path(&self, path: &str, interface: &str, name: &str) -> Option<&'a str> {
        match self.value(path, interface, name)? {
            Value::ObjectPath(path) if path.as_str() != "/" => Some(path.as_str()),
            _ => None,
        }
    }
    /// The addresses of an `Ip4Config` or `Ip6Config` property.
    fn addresses(&self, path: &str, interface: &str, v6: bool) -> Vec<IpAddr> {
        let (property, kind) = if v6 {
            ("Ip6Config", "org.freedesktop.NetworkManager.IP6Config")
        } else {
            ("Ip4Config", "org.freedesktop.NetworkManager.IP4Config")
        };
        let Some(Value::Array(list)) = self
            .path(path, interface, property)
            .and_then(|config| self.value(config, kind, "AddressData"))
        else {
            return Vec::new();
        };
        list.iter()
            .filter_map(|entry| match entry {
                Value::Dict(entry) => entry.get::<_, String>(&"address").ok()??.parse().ok(),
                _ => None,
            })
            .filter(|ip: &IpAddr| {
                !matches!(ip, IpAddr::V6(ip) if ip.is_unicast_link_local())
                    && !ip.is_unspecified()
                    && !ip.is_loopback()
            })
            .collect()
    }
}
/// IPv4 and IPv6 address of an active connection, and the interface that has one of them.
fn details(objects: &Objects, active: &str) -> (Option<IpAddr>, Option<IpAddr>, Option<String>) {
    const DEVICE: &str = "org.freedesktop.NetworkManager.Device";
    let view = View(objects);
    let [v4, v6] = [false, true].map(|v6| view.addresses(active, ACTIVE, v6).into_iter().next());
    let interface = objects
        .keys()
        .map(|path| path.as_str())
        .find(|path| {
            [(v4, false), (v6, true)].into_iter().any(|(ip, is_v6)| {
                ip.is_some_and(|ip| view.addresses(path, DEVICE, is_v6).contains(&ip))
            })
        })
        .and_then(|path| match view.value(path, DEVICE, "Interface")? {
            Value::Str(name) => Some(name.to_string()),
            _ => None,
        });
    (v4, v6, interface)
}
/// Whether one that has not ended belongs to this connection.
fn has_uuid(objects: &Objects, uuid: &str) -> bool {
    let view = View(objects);
    objects.keys().any(|path| {
        let get = |name| view.value(path.as_str(), ACTIVE, name);
        matches!(get("Uuid"), Some(Value::Str(id)) if id.as_str() == uuid)
            && !matches!(get("State"), Some(Value::U32(4)))
    })
}
fn other_in(objects: &Objects) -> Option<String> {
    let view = View(objects);
    let text = |path: &str, name: &str| match view.value(path, ACTIVE, name)? {
        Value::Str(text) => Some(text.to_string()),
        _ => None,
    };
    objects.keys().find_map(|path| {
        let path = path.as_str();
        let kind = text(path, "Type")?;
        let id = text(path, "Id")?;
        let up = matches!(view.value(path, ACTIVE, "State"), Some(Value::U32(2)));
        (up && ["vpn", "wireguard"].contains(&kind.as_str()) && !id.starts_with("rs-termix-"))
            .then_some(id)
    })
}

/// Returns when the computer has woken up from sleep, or an error without logind.
pub(super) async fn woken() -> zbus::Result<()> {
    woken_on(&System::default()).await
}
async fn woken_on(system: &System) -> zbus::Result<()> {
    let bus = system
        .open()
        .await
        .map_err(|_| zbus::Error::Failure("no bus".into()))?;
    let rule = MatchRule::builder()
        .msg_type(MessageType::Signal)
        .sender(LOGIND)?
        .path("/org/freedesktop/login1")?
        .interface("org.freedesktop.login1.Manager")?
        .member("PrepareForSleep")?
        .build();
    let mut signals = MessageStream::for_match_rule(rule, &bus, None).await?;
    while let Some(signal) = signals.next().await {
        // true: about to sleep.
        if signal?
            .body()
            .deserialize::<bool>()
            .is_ok_and(|sleeps| !sleeps)
        {
            return Ok(());
        }
    }
    Err(zbus::Error::InputOutput(Arc::new(
        std::io::ErrorKind::ConnectionAborted.into(),
    )))
}

#[cfg(test)]
mod tests;
