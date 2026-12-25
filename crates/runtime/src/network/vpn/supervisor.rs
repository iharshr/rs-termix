//! The one VPN of this runtime. A single task owns the attempt or the tunnel and the secrets
//! of the run, so every command finds one clear state: connect, switch, disconnect, resume.
use super::{
    Answers, Asker, Attempt, Backend, BoxFuture, Need, Password, Permit, Pin, Session, Setup,
    Stage, Tunnel, TunnelEvent, VpnBackend, VpnError, VpnStatus, check_passphrase, lock, material,
    oneshot, setup, timeout, vault, watch,
};
use crate::{
    network::Manager,
    ssh::{Answer, Broker, Interaction, PromptKind, Purpose},
};
use rs_termix_core::{
    NetworkProfile, NetworkSpec, Store,
    vpn_material::{Bundle, KeyState},
};
use std::{
    collections::BTreeMap,
    net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr, UdpSocket},
    path::Path,
    sync::{Arc, Mutex},
    time::{Duration, SystemTime, UNIX_EPOCH},
};
use tokio::{
    sync::{Notify, mpsc},
    task::JoinHandle,
    time::Instant,
};

const fn seconds(n: u64) -> Duration {
    Duration::from_secs(n)
}
/// While connected: sleep, address and counters.
const TICK: Duration = seconds(5);
/// While waiting for the next attempt.
const WAIT_TICK: Duration = seconds(2);
const TRAFFIC: Duration = seconds(2);
/// How long a page that polls counts as looking.
const LOOKING: Duration = seconds(10);
/// More wall-clock time between two ticks means that the computer slept.
const SLEPT: Duration = seconds(20);
/// For the first byte after the network changed.
const QUIET: Duration = seconds(15);
/// How long the client may recover by itself.
const RECOVER: Duration = seconds(60);
/// The same if we would have to ask for a code, or cannot tell an outage from silence.
const RECOVER_LONG: Duration = seconds(300);
/// A connection that lasted this long ends the series of attempts.
const STABLE: Duration = seconds(60);
const WAITS: [u64; 7] = [1, 2, 5, 10, 20, 30, 60];
/// No teardown takes longer. After it, the state of the system is unknown.
const TEARDOWN: Duration = seconds(60);
const SETUP: Duration = seconds(30);
const PASSPHRASES: usize = 3;

const CLOSED: &str = "Runtime is shutting down";
const NOT_SAVED: &str = "Could not save the sign-in in the system keyring.";
const UNREADABLE: &str = "The saved sign-in could not be read. Unlock your keyring.";
const PINS_UNREADABLE: &str = "The saved server certificate could not be read. Unlock your keyring, or forget the sign-in and check the certificate again.";
const BUSY: &str = "This VPN is already on. Disconnect it before you sign in again.";

/// The first server of a VPN as the profile has it: a host, mostly with a port.
pub(super) fn server(spec: &NetworkSpec) -> String {
    if let Some(remote) = spec.openvpn.as_ref().and_then(|o| o.remotes.first()) {
        return if remote.host.contains(':') {
            format!("[{}]:{}", remote.host, remote.port)
        } else {
            format!("{}:{}", remote.host, remote.port)
        };
    }
    let gateway = spec.gateway.strip_prefix("https://");
    let gateway = gateway.unwrap_or(&spec.gateway);
    gateway.split('/').next().unwrap_or_default().to_owned()
}

/// 0.8 to 1.2 of the step, so that many devices do not come back at once.
fn delay(attempt: u32) -> Duration {
    let step = WAITS[(attempt.max(1) as usize - 1).min(WAITS.len() - 1)];
    let mut byte = [128];
    let _ = getrandom::fill(&mut byte);
    seconds(step).mul_f64(0.8 + 0.4 * f64::from(byte[0]) / 255.0)
}

/// Time, which tests move by hand: with a paused tokio clock, every wait for the database
/// would let hours pass.
#[derive(Clone, Default)]
struct Clock {
    #[cfg(test)]
    manual: Option<Arc<tests::Time>>,
}
impl Clock {
    fn now(&self) -> Instant {
        #[cfg(test)]
        if let Some(time) = &self.manual {
            return time.now();
        }
        Instant::now()
    }
    fn wall(&self) -> SystemTime {
        #[cfg(test)]
        if let Some(time) = &self.manual {
            return time.wall();
        }
        SystemTime::now()
    }
    async fn sleep_until(&self, at: Instant) {
        #[cfg(test)]
        if let Some(time) = &self.manual {
            return time.sleep_until(at).await;
        }
        tokio::time::sleep_until(at).await;
    }
}

type Lookup = BoxFuture<'static, Option<SocketAddr>>;
/// What depends on the computer.
struct System {
    clock: Clock,
    /// The address of `HOST:PORT`.
    resolve: Box<dyn Fn(String) -> Lookup + Send + Sync>,
    /// The local address that packets to a server would have. Sends nothing.
    local: Box<dyn Fn(SocketAddr) -> Option<IpAddr> + Send + Sync>,
    /// `Interrupted` is a guess from the counters, as on Linux. A transfer in one direction
    /// looks the same.
    guessed: bool,
    #[cfg(test)]
    setup: Option<Setup>,
}
impl Default for System {
    fn default() -> Self {
        Self {
            clock: Clock::default(),
            resolve: Box::new(|name| {
                Box::pin(async {
                    let lookup = timeout(seconds(10), tokio::net::lookup_host(name)).await;
                    lookup.ok()?.ok()?.next()
                })
            }),
            local: Box::new(|server| {
                let any: IpAddr = match server {
                    SocketAddr::V4(_) => Ipv4Addr::UNSPECIFIED.into(),
                    SocketAddr::V6(_) => Ipv6Addr::UNSPECIFIED.into(),
                };
                let socket = UdpSocket::bind((any, 0)).ok()?;
                socket.connect(server).ok()?;
                Some(socket.local_addr().ok()?.ip())
            }),
            guessed: cfg!(target_os = "linux"),
            #[cfg(test)]
            setup: None,
        }
    }
}

struct Shared {
    status: watch::Sender<Option<VpnStatus>>,
    system: System,
    /// The profile of the current run, in case a sync removes it meanwhile.
    profile: Mutex<Option<NetworkProfile>>,
    /// Somebody shows the byte counts, and when a page last polled.
    looking: Mutex<(bool, Option<Instant>)>,
    look: Notify,
    setup: Mutex<Option<(Instant, Setup)>>,
    permits: vault::Permits,
}
impl Shared {
    /// What is routed is only shown while the tunnel works.
    fn publish(&self, change: impl FnOnce(&mut VpnStatus)) {
        self.status.send_if_modified(|status| {
            let Some(status) = status else {
                return false;
            };
            let before = status.clone();
            change(status);
            status.routing = status.routing.filter(|_| status.stage == Stage::Connected);
            *status != before
        });
    }
    fn watched(&self, now: Instant) -> bool {
        let (shown, polled) = *lock(&self.looking);
        shown || polled.is_some_and(|at| now.saturating_duration_since(at) < LOOKING)
    }
}

/// The part of [`Manager`] that belongs to the VPN. Clones share it.
#[derive(Clone)]
pub(in crate::network) struct Supervisor {
    shared: Arc<Shared>,
    commands: mpsc::UnboundedSender<Command>,
    /// Starts the task, on first use.
    task: Arc<Mutex<Option<Task>>>,
}
type Task = Box<dyn FnOnce() + Send>;
/// The backend for a profile. The second argument asks for the sign-in of the desktop.
type Choose<B> = dyn Fn(&NetworkSpec, bool) -> B + Send + Sync;
impl Default for Supervisor {
    fn default() -> Self {
        Self::new(System::default(), |spec, system| {
            Backend::of(spec.kind, system)
        })
    }
}
impl Supervisor {
    fn new<B: VpnBackend>(
        system: System,
        backend: impl Fn(&NetworkSpec, bool) -> B + Send + Sync + 'static,
    ) -> Self {
        let shared = Arc::new(Shared {
            status: watch::Sender::new(None),
            system,
            profile: Mutex::default(),
            looking: Mutex::default(),
            look: Notify::new(),
            setup: Mutex::default(),
            permits: vault::Permits::default(),
        });
        let (commands, receiver) = mpsc::unbounded_channel();
        // It ends with the last `Supervisor`, which has the only sender.
        let actor = Actor {
            shared: shared.clone(),
            commands: receiver,
            backend: Box::new(backend),
            memory: None,
            saving: None,
        };
        let task: Task = Box::new(move || {
            tokio::spawn(actor.run());
        });
        Self {
            shared,
            commands,
            task: Arc::new(Mutex::new(Some(task))),
        }
    }

    fn send(&self, command: Command) -> Result<(), &'static str> {
        if let Some(task) = lock(&self.task).take() {
            task();
        }
        self.commands.send(command).map_err(|_| CLOSED)
    }

    /// Returns when the run began, which can be after the end of another one.
    pub(in crate::network) async fn start(&self, start: Start) -> Result<(), ConnectRefusal> {
        let (reply, answer) = oneshot::channel();
        let closed = || ConnectRefusal::Invalid(CLOSED.into());
        self.send(Command::Start(Box::new(start), reply))
            .map_err(|_| closed())?;
        answer.await.unwrap_or_else(|_| Err(closed()))
    }

    /// Returns after the teardown.
    pub(in crate::network) async fn stop(&self, id: &str) -> Result<(), VpnError> {
        if lock(&self.task).is_some() {
            return Ok(());
        }
        let (reply, answer) = oneshot::channel();
        // Without a task there is no VPN either.
        if self.send(Command::Stop(id.into(), reply)).is_err() {
            return Ok(());
        }
        answer.await.unwrap_or(Ok(()))
    }

    /// Stop everything and refuse new connections.
    pub(in crate::network) async fn shutdown(&self) {
        let (reply, answer) = oneshot::channel();
        if self.send(Command::Shutdown(reply)).is_ok() {
            let _ = answer.await;
        }
    }

    /// Drop what this run remembers of a VPN that is not active: it was edited, its sign-in
    /// was forgotten, or it was removed.
    pub(in crate::network) fn forget(&self, id: &str) {
        if lock(&self.task).is_none() {
            let _ = self.send(Command::Forget(id.into()));
        }
    }

    /// To save the sign-in of this VPN. Taken as soon as the user asks for it.
    pub(in crate::network) fn permit(&self, id: &str) -> Permit {
        self.shared.permits.get(id)
    }
    /// Before its sign-in is forgotten: no save that began earlier stores anything any more.
    pub(in crate::network) async fn withdraw(&self, id: &str) {
        self.shared.permits.withdraw(id).await;
    }

    pub(in crate::network) fn status(&self, id: &str) -> Option<VpnStatus> {
        self.shared.status.borrow().clone().filter(|s| s.id == id)
    }
    /// The one that runs, is about to, or is being stopped.
    pub(in crate::network) fn active(&self) -> Option<VpnStatus> {
        self.shared
            .status
            .borrow()
            .clone()
            .filter(VpnStatus::active)
    }
    pub(in crate::network) fn active_profile(&self) -> Option<NetworkProfile> {
        let id = self.active()?.id;
        lock(&self.shared.profile).clone().filter(|p| p.id == id)
    }
    /// What is missing on this computer. Remembered for 30 seconds.
    pub(in crate::network) async fn setup(&self) -> Setup {
        #[cfg(test)]
        if let Some(setup) = self.shared.system.setup {
            return setup;
        }
        let now = Instant::now();
        if let Some((at, setup)) = *lock(&self.shared.setup)
            && now.saturating_duration_since(at) < SETUP
        {
            return setup;
        }
        let setup = Setup::check().await;
        *lock(&self.shared.setup) = Some((now, setup));
        setup
    }
    pub(in crate::network) fn check_setup_again(&self) {
        *lock(&self.shared.setup) = None;
    }

    fn look(&self, shown: Option<bool>) {
        let now = self.shared.system.clock.now();
        let before = self.shared.watched(now);
        {
            let mut looking = lock(&self.shared.looking);
            match shown {
                Some(shown) => looking.0 = shown,
                None => looking.1 = Some(now),
            }
        }
        if !before && self.shared.watched(now) {
            self.shared.look.notify_one();
        }
    }
}

/// No `Debug`: it carries what the user typed.
pub(crate) struct Connect {
    pub id: String,
    pub revision: String,
    pub password: Option<Password>,
    pub passphrase: Option<Password>,
    pub remember: bool,
    /// Stop another active VPN first.
    pub replace: bool,
    /// The review text the user accepted.
    pub review: Option<String>,
}
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum ConnectRefusal {
    VpnActive { id: String, name: String },
    ReviewNeeded { review: String },
    Unavailable(&'static str),
    Changed,
    Invalid(String),
}
impl std::fmt::Display for ConnectRefusal {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::VpnActive { name, .. } => write!(
                f,
                "Disconnect the active VPN before connecting another. {name} is active."
            ),
            Self::ReviewNeeded { .. } => {
                f.write_str("This connection was changed. Review it before connecting.")
            }
            Self::Unavailable(text) => f.write_str(text),
            Self::Changed => f.write_str("Profile changed. Refresh and review again."),
            Self::Invalid(text) => f.write_str(text),
        }
    }
}
impl std::error::Error for ConnectRefusal {}

/// One checked request to connect. No `Debug`: it carries what the user typed.
pub(in crate::network) struct Start {
    pub store: Store,
    pub db: Arc<Path>,
    pub broker: Broker,
    pub profile: NetworkProfile,
    pub password: Option<Password>,
    pub passphrase: Option<Password>,
    pub remember: bool,
    pub replace: bool,
    /// Connect on launch: silent, and patient with a network that is still starting.
    pub launch: bool,
    /// The sign-in dialog of the operating system.
    pub system: bool,
    /// From when the user asked, for what was typed.
    pub permit: Permit,
}

type Started = oneshot::Sender<Result<(), ConnectRefusal>>;
type Stopped = oneshot::Sender<Result<(), VpnError>>;
enum Command {
    Start(Box<Start>, Started),
    Stop(String, Stopped),
    Forget(String),
    #[cfg_attr(not(target_os = "linux"), allow(dead_code))] // See `Manager::watch_sleep`.
    Resumed,
    Shutdown(oneshot::Sender<()>),
}
/// Why a run is over although nothing went wrong.
enum End {
    /// All owners are gone.
    Dropped,
    Stop(Stopped),
    Switch(Box<Start>, Started),
    /// The user wants this VPN now, while a silent attempt runs or waits.
    Again(Box<Start>, Started),
    Shutdown(oneshot::Sender<()>),
}
enum Event {
    End(End),
    /// The user wants this VPN, which has not ended.
    Again(Box<Start>, Started),
    /// The computer woke up.
    Resumed,
}

/// The next command that concerns this run. Refusals are answered here. Safe to cancel.
async fn command(commands: &mut mpsc::UnboundedReceiver<Command>, id: &str, name: &str) -> Event {
    loop {
        match commands.recv().await {
            None => return Event::End(End::Dropped),
            Some(Command::Stop(other, reply)) if other != id => {
                let _ = reply.send(Ok(()));
            }
            Some(Command::Stop(_, reply)) => return Event::End(End::Stop(reply)),
            Some(Command::Start(start, reply)) if start.profile.id == id => {
                if !start.launch {
                    return Event::Again(start, reply);
                }
                let _ = reply.send(Ok(()));
            }
            Some(Command::Start(start, reply)) if start.replace => {
                return Event::End(End::Switch(start, reply));
            }
            Some(Command::Start(_, reply)) => {
                let _ = reply.send(Err(ConnectRefusal::VpnActive {
                    id: id.into(),
                    name: name.into(),
                }));
            }
            // An active VPN keeps what it needs to reconnect. Nothing typed before that gets
            // saved, because its permit was withdrawn.
            Some(Command::Forget(_)) => (),
            Some(Command::Resumed) => return Event::Resumed,
            Some(Command::Shutdown(reply)) => return Event::End(End::Shutdown(reply)),
        }
    }
}

/// The VPN is up, or the user is being asked already. What was typed must not get lost.
fn busy(start: &Start, reply: Started) {
    let typed = start.password.is_some() || start.passphrase.is_some() || start.system;
    let _ = reply.send(if typed {
        Err(ConnectRefusal::Invalid(BUSY.into()))
    } else {
        Ok(())
    });
}

/// The secrets of a run. In memory only, until Disconnect or another VPN.
struct Memory {
    spec: NetworkSpec,
    /// With whether the keyring holds the same one.
    password: Option<(Password, bool)>,
    passphrase: Option<(Password, bool)>,
    /// None: the keyring was not read yet.
    pins: Option<BTreeMap<String, String>>,
    /// The keyring could not be read. It is not tried again before the next click.
    unreadable: bool,
    passphrase_unreadable: bool,
    trusted_once: Vec<Pin>,
    /// The sign-in used a one-time code.
    code: bool,
    /// The saved password was refused together with a one-time code, so either was wrong.
    doubted: bool,
    /// The user wants what was typed to be saved after the first success. With the permit of
    /// that request, so a sign-in that was forgotten since is not saved.
    keep_password: Option<Permit>,
    keep_passphrase: Option<Permit>,
}
impl Memory {
    fn new(spec: NetworkSpec) -> Self {
        Self {
            spec,
            password: None,
            passphrase: None,
            pins: None,
            unreadable: false,
            passphrase_unreadable: false,
            trusted_once: vec![],
            code: false,
            doubted: false,
            keep_password: None,
            keep_passphrase: None,
        }
    }
    fn saved(&mut self, shared: &Shared, saved: Saved) {
        if let Some((_, in_keyring)) = &mut self.password {
            *in_keyring |= saved.password;
        }
        if let Some((_, in_keyring)) = &mut self.passphrase {
            *in_keyring |= saved.passphrase;
        }
        if let Some(notice) = saved.notice {
            shared.publish(|status| status.notice = Some(notice));
        }
    }
}

struct Run {
    store: Store,
    db: Arc<Path>,
    broker: Broker,
    id: String,
    name: String,
    server: String,
    system: bool,
    session: Option<Session>,
    network: Network,
}

/// Whether the network of the computer changed under the VPN.
struct Network {
    /// Resolved in the background, because the name may not resolve through the tunnel.
    server: Arc<Mutex<Option<SocketAddr>>>,
    lookup: Option<JoinHandle<()>>,
    /// The server had an address at the last look.
    resolved: bool,
    local: Option<IpAddr>,
    wall: SystemTime,
}
impl Network {
    fn look_up(&mut self, system: &System, server: &str) {
        if lock(&self.server).is_some() || self.lookup.as_ref().is_some_and(|t| !t.is_finished()) {
            return;
        }
        let name = match server.rsplit_once(':') {
            Some((host, port))
                if port.parse::<u16>().is_ok() && (!host.contains(':') || host.ends_with(']')) =>
            {
                server.to_owned()
            }
            _ => format!("{server}:443"),
        };
        let found = self.server.clone();
        let lookup = (system.resolve)(name);
        self.lookup = Some(tokio::spawn(async move {
            if let Some(address) = lookup.await {
                *lock(&found) = Some(address);
            }
        }));
    }
    fn local(&self, system: &System) -> Option<IpAddr> {
        let server = *lock(&self.server);
        (system.local)(server?)
    }
    fn begin(&mut self, system: &System) {
        self.wall = system.clock.wall();
        self.resolved = lock(&self.server).is_some();
        self.local = self.local(system);
    }
    /// Another address, or a sleep since the last call. While the VPN is up, losing the
    /// address counts too, and learning the address of the server does not.
    fn moved(&mut self, system: &System, up: bool) -> bool {
        let wall = system.clock.wall();
        let slept = wall
            .duration_since(self.wall)
            .is_ok_and(|passed| passed > SLEPT);
        self.wall = wall;
        let local = self.local(system);
        let before = std::mem::replace(&mut self.local, local);
        let resolved = lock(&self.server).is_some();
        let learned = resolved && !std::mem::replace(&mut self.resolved, resolved);
        let changed = before != local;
        slept || (changed && if up { !learned } else { local.is_some() })
    }
}
impl Drop for Network {
    fn drop(&mut self) {
        if let Some(lookup) = &self.lookup {
            lookup.abort();
        }
    }
}

/// Work on the keyring that can wait for the user, one after the other. Commands, attempts
/// and tunnels do not wait for it, except an attempt that has to read the result.
struct Saving {
    id: String,
    task: JoinHandle<Saved>,
    permit: Permit,
}
impl Saving {
    /// `job` gets what the unfinished work before it for the same VPN led to.
    fn queue<F: Future<Output = Saved> + Send + 'static>(
        saving: &mut Option<Self>,
        id: &str,
        permit: Permit,
        job: impl FnOnce(Saved) -> F + Send + 'static,
    ) {
        let before = saving.take();
        let (name, allowed) = (id.to_owned(), permit.clone());
        let task = tokio::spawn(async move {
            let mut last = Saved::default();
            if let Some(mut before) = before {
                let saved = before.result().await;
                if before.id == name {
                    last = saved;
                }
            }
            // The sign-in was forgotten while this waited.
            if allowed.withdrawn() {
                return Saved::default();
            }
            job(last).await
        });
        *saving = Some(Self {
            id: id.into(),
            task,
            permit,
        });
    }
    /// Whether it may still change what is saved for this VPN.
    fn concerns(&self, id: &str) -> bool {
        self.id == id && !self.permit.withdrawn()
    }
    /// Once. Nothing, if the sign-in was forgotten since. Safe to cancel.
    async fn result(&mut self) -> Saved {
        let saved = (&mut self.task).await.unwrap_or_default();
        if self.permit.withdrawn() {
            return Saved::default();
        }
        saved
    }
}

/// What saving after a sign-in led to.
#[derive(Default)]
struct Saved {
    password: bool,
    passphrase: bool,
    notice: Option<std::borrow::Cow<'static, str>>,
}
/// What a successful sign-in leaves behind.
struct Save {
    store: Store,
    db: Arc<Path>,
    profile: NetworkProfile,
    group: Option<String>,
    password: Option<Password>,
    passphrase: Option<Password>,
    pins: Vec<Pin>,
    /// The server refused the saved password, or accepted it.
    rejected: Option<bool>,
    permit: Permit,
}
impl Save {
    async fn run(mut self, mut saved: Saved) -> Saved {
        if let Some(group) = self.group.take().filter(|g| *g != self.profile.spec.group) {
            // The user has just chosen it, so this approves the profile again.
            let spec = NetworkSpec {
                group,
                ..self.profile.spec.clone()
            };
            let previous = Some((&*self.profile.id, &*self.profile.revision));
            if let Ok(profile) = self.store.save_network_profile(previous, spec).await {
                self.profile = profile;
            }
        }
        let mut failed = false;
        if self.password.is_some() || !self.pins.is_empty() {
            let result = vault::remember(
                &self.store,
                &self.db,
                &self.profile,
                self.password.as_ref(),
                &self.pins,
                &self.permit,
            );
            let result = result.await;
            failed = result.is_err();
            if result.is_ok() && self.password.is_some() {
                saved.password = true;
                self.rejected = Some(false);
            }
        }
        if let Some(passphrase) = &self.passphrase {
            let result = vault::remember_passphrase(
                &self.store,
                &self.db,
                &self.profile.id,
                passphrase,
                &self.permit,
            );
            let result = result.await;
            saved.passphrase |= result.is_ok();
            failed |= result.is_err();
        }
        if let Some(rejected) = self.rejected
            && let Ok(_storing) = self.permit.hold().await
        {
            let _ = self
                .store
                .set_vpn_rejected(&self.profile.id, rejected)
                .await;
        }
        saved.notice = if failed {
            Some(NOT_SAVED.into())
        } else {
            // An earlier failure must not get lost.
            match saved.notice {
                None => other_vpn().await,
                earlier => earlier,
            }
        };
        saved
    }
}
async fn other_vpn() -> Option<std::borrow::Cow<'static, str>> {
    #[cfg(target_os = "linux")]
    if !cfg!(test)
        && let Some(name) = super::nm::other_vpn().await
    {
        let name = crate::ssh::plain(&name);
        return Some(format!("Another VPN ({name}) is also active on this computer.").into());
    }
    None
}

/// How a tunnel that was up ended.
enum Over {
    End(End),
    /// The user or the system stopped it elsewhere, or it was lost. Already torn down.
    Lost(VpnError),
}

struct Actor<B> {
    shared: Arc<Shared>,
    commands: mpsc::UnboundedReceiver<Command>,
    backend: Box<Choose<B>>,
    memory: Option<(String, Memory)>,
    saving: Option<Saving>,
}
impl<B: VpnBackend> Actor<B> {
    async fn run(mut self) {
        let mut next = None;
        loop {
            let (start, reply) = match next.take() {
                Some(start) => start,
                None => match self.idle().await {
                    None => return,
                    Some(Command::Start(start, reply)) => (start, reply),
                    Some(Command::Stop(id, reply)) => {
                        self.reset(&id);
                        let _ = reply.send(Ok(()));
                        continue;
                    }
                    Some(Command::Forget(id)) => {
                        self.reset(&id);
                        continue;
                    }
                    Some(Command::Resumed) => continue,
                    Some(Command::Shutdown(reply)) => {
                        drop(self);
                        let _ = reply.send(());
                        return;
                    }
                },
            };
            let _ = reply.send(Ok(()));
            let shared = self.shared.clone();
            match self.supervise(*start).await {
                None => (),
                Some(End::Dropped) => return,
                // Only after the teardown was confirmed.
                Some(End::Switch(start, reply) | End::Again(start, reply)) => {
                    next = Some((start, reply));
                }
                Some(End::Stop(reply)) => {
                    let _ = reply.send(Ok(()));
                }
                Some(End::Shutdown(reply)) => {
                    drop(self);
                    *lock(&shared.profile) = None;
                    let _ = reply.send(());
                    return;
                }
            }
        }
    }

    /// The next command. Meanwhile, a failed run learns what became of its save.
    async fn idle(&mut self) -> Option<Command> {
        loop {
            tokio::select! {
                biased;
                command = self.commands.recv() => return command,
                (id, saved) = done(&mut self.saving) => self.saved(&id, saved),
            }
        }
    }
    fn saved(&mut self, id: &str, saved: Saved) {
        if let Some((active, memory)) = &mut self.memory
            && id == active
        {
            memory.saved(&self.shared, saved);
        }
    }

    /// Nothing is left of the last run of this VPN.
    fn reset(&mut self, id: &str) {
        self.memory = self.memory.take().filter(|(other, _)| other != id);
        self.shared.publish(|status| {
            if status.id == id {
                *status = VpnStatus::off(id, &status.name);
            }
        });
    }

    /// Keep what the user typed, and show that this VPN starts.
    fn begin(&mut self, start: Start) -> Run {
        let spec = &start.profile.spec;
        let mut memory = self
            .memory
            .take()
            .filter(|(id, memory)| *id == start.profile.id && memory.spec.same_vpn(spec))
            .map_or_else(|| Memory::new(spec.clone()), |(_, memory)| memory);
        let run = Run {
            server: server(spec),
            store: start.store,
            db: start.db,
            broker: start.broker,
            id: start.profile.id.clone(),
            name: spec.name.clone(),
            system: start.system,
            session: None,
            network: Network {
                server: Arc::default(),
                lookup: None,
                resolved: false,
                local: None,
                wall: self.shared.system.clock.wall(),
            },
        };
        if std::mem::take(&mut memory.unreadable) {
            memory.pins = None;
        }
        memory.passphrase_unreadable = false;
        if let Some(password) = start.password {
            memory.password = Some((password, false));
            memory.keep_password = start.remember.then(|| start.permit.clone());
            // Whether the keyring holds the same one is not known.
            memory.pins = None;
        }
        if let Some(passphrase) = start.passphrase {
            memory.passphrase = Some((passphrase, false));
            memory.keep_passphrase = start.remember.then_some(start.permit);
        }
        self.memory = Some((run.id.clone(), memory));
        *lock(&self.shared.profile) = Some(start.profile);
        self.shared.status.send_replace(Some(VpnStatus {
            stage: Stage::Resolving,
            ..VpnStatus::off(&run.id, &run.name)
        }));
        run
    }

    /// The user connects the VPN that is trying silently.
    fn take_over(&mut self, run: Run, start: Start, reply: Started) -> Run {
        let _ = reply.send(Ok(()));
        let same = self
            .memory
            .as_ref()
            .is_some_and(|(_, memory)| memory.spec.same_vpn(&start.profile.spec));
        let keep = same && start.password.is_none() && !start.system;
        let mut next = self.begin(start);
        next.session = run.session.filter(|_| keep);
        next
    }

    /// One VPN from its first attempt to its end. None: it ended by itself, and the status
    /// says why. Otherwise everything is torn down and the caller answers.
    async fn supervise(&mut self, start: Start) -> Option<End> {
        let launch = start.launch;
        let mut run = self.begin(start);
        let mut interaction = if launch {
            Interaction::Silent
        } else {
            Interaction::Ask(Purpose::Vpn)
        };
        // Since the last stable connection.
        let mut attempts = 0;
        let mut connected = false;
        let mut pause = false;
        loop {
            if std::mem::take(&mut pause) {
                match self.wait(&mut run, delay(attempts)).await {
                    None => (),
                    Some(End::Again(start, reply)) => {
                        run = self.take_over(run, *start, reply);
                        interaction = Interaction::Ask(Purpose::Vpn);
                    }
                    Some(end) => return self.off(end),
                }
            }
            let silent = interaction == Interaction::Silent;
            // While reconnecting, the reason stays in view.
            let quiet = silent && attempts > 0;
            let error = match self.attempt(&mut run, interaction, quiet).await {
                Err(End::Again(start, reply)) => {
                    run = self.take_over(run, *start, reply);
                    interaction = Interaction::Ask(Purpose::Vpn);
                    continue;
                }
                Err(end) => return self.off(end),
                Ok(Ok(tunnel)) => {
                    connected = true;
                    let clock = &self.shared.system.clock;
                    let since = clock.now();
                    match self.connected(&mut run, tunnel).await {
                        Over::End(end) => return self.off(end),
                        Over::Lost(error) => {
                            let clock = &self.shared.system.clock;
                            if clock.now().saturating_duration_since(since) >= STABLE {
                                attempts = 0;
                            }
                            interaction = Interaction::Silent;
                            error
                        }
                    }
                }
                Ok(Err(error)) => error,
            };
            let silent = interaction == Interaction::Silent;
            let again = if connected {
                // Stopped elsewhere, on purpose.
                if error == VpnError::Cancelled {
                    self.reset(&run.id);
                    return None;
                }
                error.retryable() && self.reconnects(&run).await
            } else {
                launch
                    && matches!(
                        error,
                        VpnError::Dns | VpnError::Unreachable | VpnError::Timeout
                    )
            };
            if !again {
                self.fail(&error, silent);
                return None;
            }
            if run.system {
                self.fail(&VpnError::NeedsSignIn(Need::Password), silent);
                return None;
            }
            interaction = Interaction::Silent;
            pause = true;
            attempts += 1;
            self.shared.publish(|status| {
                *status = VpnStatus {
                    stage: Stage::Reconnecting,
                    attempt: attempts,
                    server: status.server.take(),
                    notice: status.notice.take(),
                    error: Some((&error).into()),
                    ..VpnStatus::off(&status.id, &status.name)
                };
            });
        }
    }

    async fn reconnects(&self, run: &Run) -> bool {
        let options = run.store.vpn_options().await;
        options.is_ok_and(|mut all| all.remove(&run.id).unwrap_or_default().reconnect)
    }

    /// The user ended the run.
    fn off(&mut self, end: End) -> Option<End> {
        if let Some((id, _)) = self.memory.take() {
            self.reset(&id);
        }
        Some(end)
    }

    fn fail(&mut self, error: &VpnError, silent: bool) {
        log::info!("VPN ended: {}", error.code());
        let sign_in = match error {
            VpnError::NeedsSignIn(_) | VpnError::ApprovalNeeded => true,
            VpnError::CertificateChanged | VpnError::Rejected | VpnError::ProfileChanged => silent,
            _ => false,
        };
        if matches!(error, VpnError::ClientMissing(_)) {
            *lock(&self.shared.setup) = None;
        }
        self.shared.publish(|status| {
            *status = VpnStatus {
                stage: if sign_in {
                    Stage::NeedsSignIn
                } else {
                    Stage::Failed
                },
                notice: status.notice.take(),
                error: Some(error.into()),
                ..VpnStatus::off(&status.id, &status.name)
            };
        });
    }

    /// Before the next attempt. Ends early when the network is back.
    async fn wait(&mut self, run: &mut Run, delay: Duration) -> Option<End> {
        let shared = self.shared.clone();
        let system = &shared.system;
        let until = system.clock.now() + delay;
        let mut tick = system.clock.now() + WAIT_TICK;
        run.network.begin(system);
        loop {
            let left = until.saturating_duration_since(system.clock.now());
            shared.publish(|status| {
                status.retry_in_ms = Some(left.as_millis().try_into().unwrap_or(u64::MAX));
            });
            tokio::select! {
                biased;
                event = command(&mut self.commands, &run.id, &run.name) => match event {
                    Event::End(end) => return Some(end),
                    Event::Again(start, reply) => return Some(End::Again(start, reply)),
                    Event::Resumed => break,
                },
                (id, saved) = done(&mut self.saving) => self.saved(&id, saved),
                () = system.clock.sleep_until(tick.min(until)) => {
                    let now = system.clock.now();
                    if now >= until || run.network.moved(system, false) {
                        break;
                    }
                    run.network.look_up(system, &run.server);
                    tick = now + WAIT_TICK;
                }
            }
        }
        shared.publish(|status| status.retry_in_ms = None);
        None
    }

    /// The outer error is a command that ends the run, or this attempt. Without a tunnel,
    /// it returns after the teardown of what the attempt began.
    async fn attempt(
        &mut self,
        run: &mut Run,
        interaction: Interaction,
        quiet: bool,
    ) -> Result<Result<Box<dyn Tunnel>, VpnError>, End> {
        let (stage, mut stages) = watch::channel(Stage::Resolving);
        let target = format!("{} · {}", run.name, run.server);
        let ask = Asker::new(run.broker.clone(), run.id.clone(), target, interaction);
        let answers = ask.answers.clone();
        let (id, name, broker) = (run.id.clone(), run.name.clone(), run.broker.clone());
        // For what the user answers in this attempt.
        let permit = self.shared.permits.get(&id);
        let mut prompts = broker.subscribe();
        let memory = &mut self.memory.as_mut().expect("set for every run").1;
        let mut used = None;
        let result = {
            let attempt = SignIn {
                shared: &self.shared,
                backend: &*self.backend,
                saving: &mut self.saving,
                run,
                memory,
            };
            let attempt = attempt.run(ask, stage, &mut used);
            tokio::pin!(attempt);
            loop {
                tokio::select! {
                    // Disconnect wins over everything. Dropping the attempt undoes it.
                    biased;
                    event = command(&mut self.commands, &id, &name) => match event {
                        Event::End(end) => break Err(end),
                        Event::Again(start, reply) if interaction == Interaction::Silent => {
                            break Err(End::Again(start, reply));
                        }
                        Event::Again(start, reply) => busy(&start, reply),
                        Event::Resumed => (),
                    },
                    result = &mut attempt => break Ok(result),
                    Ok(()) = stages.changed() => {
                        let stage = *stages.borrow_and_update();
                        if !quiet && stage != Stage::Failed {
                            self.shared.publish(|status| status.stage = stage);
                        }
                    }
                    Ok(()) = prompts.changed() => {
                        prompts.borrow_and_update();
                        let open = broker.list();
                        let asking = open.iter().any(|p| p.profile_id.as_ref() == Some(&id));
                        self.shared.publish(|status| status.asking = asking);
                    }
                }
            }
        };
        self.shared.publish(|status| status.asking = false);
        let answers = std::mem::take(&mut *lock(&answers));
        let outcome = result.as_ref().ok().map(|r| r.as_ref().err());
        self.settle(run, answers, used, outcome, permit).await;
        if matches!(result, Ok(Ok(_))) {
            return result;
        }
        if matches!(result, Err(End::Stop(_) | End::Switch(..))) {
            self.disconnecting();
        }
        if undone(stages).await {
            return result;
        }
        match result {
            Err(end) => match self.unconfirmed(end) {
                Some(end) => Err(end),
                None => Ok(Err(VpnError::Cleanup)),
            },
            Ok(_) => Ok(Err(VpnError::Cleanup)),
        }
    }

    fn disconnecting(&self) {
        self.shared.publish(|status| {
            *status = VpnStatus {
                stage: Stage::Disconnecting,
                ..VpnStatus::off(&status.id, &status.name)
            }
        });
    }

    /// Nobody knows whether the VPN is gone, so nothing else starts. Quitting goes on.
    fn unconfirmed(&mut self, end: End) -> Option<End> {
        match end {
            End::Stop(reply) => {
                let _ = reply.send(Err(VpnError::Cleanup));
            }
            End::Switch(_, reply) | End::Again(_, reply) => {
                let text = VpnError::Cleanup.message().into_owned();
                let _ = reply.send(Err(ConnectRefusal::Invalid(text)));
            }
            end => return Some(end),
        }
        self.memory = None;
        None
    }

    /// Keep or drop what the attempt used. `outcome` is None if the user ended it, and
    /// holds None after a success. Never waits for the keyring.
    async fn settle(
        &mut self,
        run: &mut Run,
        answers: Answers,
        used: Option<Used>,
        outcome: Option<Option<&VpnError>>,
        permit: Permit,
    ) {
        // It ended before the profile was read, or used a session.
        let Some(used) = used else {
            return;
        };
        let rejected = outcome == Some(Some(&VpnError::Rejected));
        let challenge = used.profile.spec.openvpn.as_ref();
        let challenge = challenge.is_some_and(|o| o.challenge.is_some());
        // A code that is asked after the password mostly shows that the password was right.
        let refused = answers.refused || (rejected && (challenge || !answers.code));
        if outcome != Some(None) {
            if refused || rejected {
                self.refused(run, used.saved, refused).await;
            }
            if outcome == Some(Some(&VpnError::PassphraseWrong)) {
                self.wrong_passphrase(run);
            }
            return;
        }
        let memory = &mut self.memory.as_mut().expect("set for every run").1;
        memory.code |= answers.code;
        memory.doubted = false;
        // If the permit of an earlier request is still valid, `permit` is the same one.
        let valid = |keep: Option<Permit>| keep.is_some_and(|permit| !permit.withdrawn());
        let mut keep = valid(memory.keep_password.take());
        if let Some((password, remember)) = answers.password {
            memory.password = Some((password, false));
            keep = remember;
        }
        let mut keep_passphrase = valid(memory.keep_passphrase.take());
        if let Some((passphrase, remember)) = answers.passphrase {
            memory.passphrase = Some((passphrase, false));
            keep_passphrase = remember;
        }
        let known = memory.pins.get_or_insert_default();
        for pin in &answers.pins {
            if let Some(port) = pin.port {
                known.insert(vault::peer(&pin.server, port), pin.fingerprint.clone());
            }
        }
        memory.trusted_once.extend(answers.trusted_once);
        let unsaved = |value: &Option<(Password, bool)>, keep: bool| {
            let value = value.as_ref().filter(|(_, saved)| keep && !saved);
            value.map(|(value, _)| value.clone())
        };
        let accepted = memory.password.as_ref().is_some_and(|(_, saved)| *saved);
        let save = Save {
            store: run.store.clone(),
            db: run.db.clone(),
            password: unsaved(&memory.password, keep),
            passphrase: unsaved(&memory.passphrase, keep_passphrase),
            pins: answers.pins,
            group: answers.group,
            rejected: if used.saved && refused {
                Some(true)
            } else {
                (accepted && used.rejected).then_some(false)
            },
            profile: used.profile,
            permit: permit.clone(),
        };
        // The keyring can wait for an unlock, and the tunnel is up already.
        Saving::queue(&mut self.saving, &run.id, permit, |saved| save.run(saved));
    }

    fn drop_password(&mut self, run: &mut Run) {
        run.session = None;
        if let Some((_, memory)) = &mut self.memory {
            memory.password = None;
            memory.keep_password = None;
            // It may be the saved one that has to be read again.
            memory.pins = None;
        }
    }

    /// The server refused the sign-in. `saved`: with the password of the keyring. `sure`:
    /// because of the password, and not of a one-time code.
    async fn refused(&mut self, run: &mut Run, saved: bool, sure: bool) {
        self.drop_password(run);
        // It may be on its way to the keyring.
        let pending = self.saving.as_ref().is_some_and(|s| s.concerns(&run.id));
        if !saved && !pending {
            return;
        }
        if let Some((_, memory)) = &mut self.memory
            && !std::mem::replace(&mut memory.doubted, true)
            && !sure
        {
            return;
        }
        if saved {
            let _ = run.store.set_vpn_rejected(&run.id, true).await;
        }
        if pending {
            let (store, id) = (run.store.clone(), run.id.clone());
            let permit = self.shared.permits.get(&id);
            let allowed = permit.clone();
            Saving::queue(
                &mut self.saving,
                &run.id,
                permit,
                async move |before: Saved| {
                    if before.password
                        && let Ok(_storing) = allowed.hold().await
                    {
                        let _ = store.set_vpn_rejected(&id, true).await;
                    }
                    before
                },
            );
        }
    }

    fn wrong_passphrase(&mut self, run: &Run) {
        let Some((_, memory)) = &mut self.memory else {
            return;
        };
        memory.keep_passphrase = None;
        let saved = memory.passphrase.take().is_some_and(|(_, saved)| saved);
        let pending = self.saving.as_ref().is_some_and(|s| s.concerns(&run.id));
        if !saved && !pending {
            return;
        }
        // Nothing locks an account here, but without this it would be tried for ever.
        let (store, db, id) = (run.store.clone(), run.db.clone(), run.id.clone());
        let permit = self.shared.permits.get(&id);
        Saving::queue(
            &mut self.saving,
            &run.id,
            permit,
            async move |mut before: Saved| {
                if saved || std::mem::take(&mut before.passphrase) {
                    let _ = vault::forget_passphrase(&store, &db, &id).await;
                }
                before
            },
        );
    }

    /// While the tunnel is up.
    async fn connected(&mut self, run: &mut Run, mut tunnel: Box<dyn Tunnel>) -> Over {
        let shared = self.shared.clone();
        let system = &shared.system;
        let long = system.guessed || self.memory.as_ref().is_some_and(|(_, m)| m.code);
        let code = self.memory.as_ref().is_some_and(|(_, m)| m.code);
        let info = tunnel.info();
        if let Ok(server) = info.server.parse() {
            *lock(&run.network.server) = Some(server);
        }
        let since = system.clock.wall().duration_since(UNIX_EPOCH);
        shared.publish(|status| {
            *status = VpnStatus {
                stage: Stage::Connected,
                since: since.ok().and_then(|d| d.as_millis().try_into().ok()),
                notice: status.notice.take(),
                ..VpnStatus::off(&status.id, &status.name)
            };
            describe(status, &info);
        });
        run.network.begin(system);
        let mut quiet = Quiet {
            received: received(&*tunnel),
            asked: None,
            interrupted: None,
            moved: false,
        };
        let mut tick = system.clock.now() + TICK;
        let mut sample = system.clock.now();
        loop {
            let limit = if code || (long && !quiet.moved) {
                RECOVER_LONG
            } else {
                RECOVER
            };
            let watched = shared.watched(system.clock.now());
            let at = [
                Some(tick),
                watched.then_some(sample),
                quiet.asked.map(|t| t + QUIET),
                quiet.interrupted.map(|t| t + limit),
            ];
            let at = at.into_iter().flatten().min().unwrap_or(tick);
            tokio::select! {
                biased;
                event = command(&mut self.commands, &run.id, &run.name) => match event {
                    Event::End(end) => return self.leave(tunnel, end).await,
                    Event::Again(start, reply) => busy(&start, reply),
                    Event::Resumed => {
                        quiet.moved = true;
                        quiet.ask(system.clock.now(), received(&*tunnel));
                    }
                },
                event = tunnel.next() => match event {
                    TunnelEvent::Info(info) => shared.publish(|status| describe(status, &info)),
                    TunnelEvent::Interrupted => {
                        quiet.received = received(&*tunnel);
                        quiet.asked = None;
                        quiet.interrupted.get_or_insert(system.clock.now());
                        shared.publish(|status| status.stage = Stage::Reconnecting);
                    }
                    TunnelEvent::Resumed => {
                        quiet.back();
                        shared.publish(|status| works(status, &*tunnel));
                    }
                    TunnelEvent::Lost(mut error) => {
                        run.session = tunnel.session();
                        // A restarted server no longer knows the session, and the client
                        // reports that as a request to sign in. The reconnect does so
                        // silently, and ends there if it needs the user (8.1).
                        if error == VpnError::NeedsSignIn(Need::Password)
                            && run.session.take().is_some()
                        {
                            error = VpnError::Lost;
                        }
                        // The client may have signed in again by itself.
                        match error {
                            VpnError::Rejected => {
                                let password = self.memory.as_ref();
                                let password = password.and_then(|(_, m)| m.password.as_ref());
                                let saved = password.is_some_and(|(_, saved)| *saved);
                                self.refused(run, saved, !code).await;
                            }
                            VpnError::PassphraseWrong => self.wrong_passphrase(run),
                            _ => (),
                        }
                        return self.lost(tunnel, error).await;
                    }
                },
                (id, saved) = done(&mut self.saving) => self.saved(&id, saved),
                () = shared.look.notified() => (),
                () = system.clock.sleep_until(at) => {
                    let now = system.clock.now();
                    if watched && now >= sample {
                        sample = now + TRAFFIC;
                        let bytes = tunnel.traffic().unzip();
                        shared.publish(|status| (status.bytes_in, status.bytes_out) = bytes);
                    }
                    if now >= tick {
                        tick = now + TICK;
                        if run.network.moved(system, true) {
                            quiet.moved = true;
                            quiet.ask(now, received(&*tunnel));
                        }
                    }
                    if quiet.answered(received(&*tunnel)) {
                        shared.publish(|status| works(status, &*tunnel));
                    }
                    if quiet.asked.is_some_and(|t| now >= t + QUIET) {
                        // The time that passed counts.
                        let asked = quiet.asked.take();
                        quiet.interrupted = quiet.interrupted.or(asked);
                        shared.publish(|status| status.stage = Stage::Reconnecting);
                    }
                    if quiet.interrupted.is_some_and(|t| now >= t + limit) {
                        run.session = tunnel.session();
                        return self.lost(tunnel, VpnError::Lost).await;
                    }
                }
            }
        }
    }

    /// Remove what is left of a lost tunnel. A session stays valid for the next attempt.
    async fn lost(&mut self, tunnel: Box<dyn Tunnel>, error: VpnError) -> Over {
        self.shared.publish(|status| {
            status.stage = Stage::Reconnecting;
            status.since = None;
        });
        Over::Lost(tear_down(tunnel, true).await.err().unwrap_or(error))
    }

    /// The user ends the run. Another VPN starts only after a confirmed teardown.
    async fn leave(&mut self, tunnel: Box<dyn Tunnel>, end: End) -> Over {
        self.disconnecting();
        let Err(error) = tear_down(tunnel, false).await else {
            return Over::End(end);
        };
        match self.unconfirmed(end) {
            Some(end) => Over::End(end),
            None => Over::Lost(error),
        }
    }
}

/// The end of a save, and of which VPN. Without one, never. Safe to cancel.
async fn done(saving: &mut Option<Saving>) -> (String, Saved) {
    let Some(running) = saving else {
        return std::future::pending().await;
    };
    let saved = running.result().await;
    let id = std::mem::take(&mut running.id);
    *saving = None;
    (id, saved)
}

/// Whether everything that an ended attempt left behind is gone. See [`Attempt::stage`].
async fn undone(mut stages: watch::Receiver<Stage>) -> bool {
    let gone = async { while stages.changed().await.is_ok() {} };
    timeout(TEARDOWN, gone).await.is_ok() && *stages.borrow() != Stage::Failed
}

/// A channel for one of several attempts that share `outer`. What is left of it keeps `outer`
/// open as well, also if nobody waits. The task ends with the last sender, and says whether
/// the teardown was clean.
fn forward(outer: &watch::Sender<Stage>) -> (watch::Sender<Stage>, JoinHandle<bool>) {
    let (own, mut stages) = watch::channel(*outer.borrow());
    let outer = outer.clone();
    let task = tokio::spawn(async move {
        while stages.changed().await.is_ok() {
            outer.send_replace(*stages.borrow_and_update());
        }
        *stages.borrow() != Stage::Failed
    });
    (own, task)
}

async fn tear_down(tunnel: Box<dyn Tunnel>, keep_session: bool) -> Result<(), VpnError> {
    let stop = timeout(TEARDOWN, tunnel.stop(keep_session)).await;
    // Whatever went wrong, the state of routes and DNS is not known.
    match stop {
        Ok(Ok(())) => Ok(()),
        _ => Err(VpnError::Cleanup),
    }
}

fn received(tunnel: &dyn Tunnel) -> Option<u64> {
    tunnel.traffic().map(|(received, _)| received)
}
fn describe(status: &mut VpnStatus, info: &super::TunnelInfo) {
    let address = info.address.or(info.address6);
    status.address = address.map(|a| a.to_string());
    status.server = Some(info.server.clone()).filter(|s| !s.is_empty());
    status.routing = info.routing;
}
/// After an interruption.
fn works(status: &mut VpnStatus, tunnel: &dyn Tunnel) {
    status.stage = Stage::Connected;
    status.routing = tunnel.info().routing;
}

/// Whether anything still comes through the tunnel.
struct Quiet {
    received: Option<u64>,
    /// The network changed, and since then nothing was received.
    asked: Option<Instant>,
    interrupted: Option<Instant>,
    moved: bool,
}
impl Quiet {
    /// Without counters there is nothing to watch, and the client has to notice it.
    fn ask(&mut self, now: Instant, received: Option<u64>) {
        if self.interrupted.is_none() && received.is_some() {
            self.received = received;
            self.asked = Some(now);
        }
    }
    fn back(&mut self) {
        (self.asked, self.interrupted, self.moved) = (None, None, false);
    }
    /// True if this ends an interruption.
    fn answered(&mut self, received: Option<u64>) -> bool {
        let more = received > self.received && self.received.is_some();
        self.received = received;
        if !more {
            return false;
        }
        let interrupted = self.interrupted.is_some();
        self.back();
        interrupted
    }
}

/// What an attempt used of this device.
struct Used {
    profile: NetworkProfile,
    /// The password came from the keyring.
    saved: bool,
    /// Its flag before the attempt.
    rejected: bool,
}

/// One attempt, from the stored profile to a tunnel. Nothing in it waits for the user if it
/// is silent.
struct SignIn<'a, B> {
    shared: &'a Shared,
    backend: &'a Choose<B>,
    saving: &'a mut Option<Saving>,
    run: &'a mut Run,
    memory: &'a mut Memory,
}
impl<B: VpnBackend> SignIn<'_, B> {
    /// What is still being written has to be there before the keyring is read.
    async fn written(&mut self) {
        let id = &self.run.id;
        if self.saving.as_ref().is_some_and(|s| s.concerns(id)) {
            let (_, saved) = done(self.saving).await;
            self.memory.saved(self.shared, saved);
        }
    }

    async fn run(
        mut self,
        ask: Asker,
        stage: watch::Sender<Stage>,
        used: &mut Option<Used>,
    ) -> Result<Box<dyn Tunnel>, VpnError> {
        if self.memory.pins.is_none() && !self.run.system {
            self.written().await;
        }
        let Self {
            shared, backend, ..
        } = self;
        let (run, memory) = (&mut *self.run, &mut *self.memory);
        let silent = ask.interaction == Interaction::Silent;
        let internal = |_| VpnError::Internal;
        // Read every time: a sync may have changed it, and that needs a review.
        let profiles = run.store.list_network_profiles().await.map_err(internal)?;
        let mut profiles = profiles.profiles.into_iter();
        let profile = profiles
            .find(|p| p.id == run.id && p.spec.kind.is_vpn())
            .ok_or(VpnError::ProfileChanged)?;
        let options = run
            .store
            .vpn_options()
            .await
            .map_err(internal)?
            .remove(&run.id);
        let options = options.unwrap_or_default();
        let spec = &profile.spec;
        if options.approved != spec.approval() {
            return Err(VpnError::ProfileChanged);
        }
        spec.validate().map_err(|_| VpnError::ProfileChanged)?;
        if !memory.spec.same_vpn(spec) {
            *memory = Memory::new(spec.clone());
            run.session = None;
        }
        let backend = backend(spec, run.system);
        let attempt = |ask: Asker, session: Option<Session>| Attempt {
            login: vault::Login {
                db: run.db.clone(),
                password: None,
                passphrase: None,
                pins: BTreeMap::new(),
            },
            profile: profile.clone(),
            material: None,
            trusted_once: vec![],
            session,
            ask,
            stage: stage.clone(),
        };

        // The keyring once for each run: later, the screen may be locked.
        let uses_password = !run.system && spec.openvpn.as_ref().is_none_or(|o| o.password);
        if memory.pins.is_none() && !run.system {
            let read = async {
                // A silent attempt must not open the unlock dialog of the system.
                if silent && !vault::unlocked(&run.store, &run.db, &run.id).await? {
                    anyhow::bail!("Locked");
                }
                vault::read(&run.store, &run.db, &profile).await
            };
            match read.await {
                Ok(saved) => {
                    let saved = saved.unwrap_or_default();
                    let password = saved.password.clone().map(Password);
                    match (&mut memory.password, password) {
                        (Some((typed, in_keyring)), Some(saved)) => {
                            *in_keyring = typed.0 == saved.0
                        }
                        // A refused one is not sent again.
                        (none @ None, Some(saved)) if uses_password && !options.rejected => {
                            *none = Some((saved, true));
                        }
                        _ => (),
                    }
                    memory.pins = Some(saved.pins.clone());
                }
                Err(_) => {
                    let logins = run.store.vpn_logins().await.map_err(internal)?;
                    // Without its pin, a changed certificate would look like a new one.
                    if logins.get(&run.id).is_some_and(|l| l.pin_count > 0) {
                        shared.publish(|status| status.notice = Some(PINS_UNREADABLE.into()));
                        return Err(VpnError::NeedsSignIn(if silent {
                            Need::Password
                        } else {
                            Need::Certificate
                        }));
                    }
                    shared.publish(|status| status.notice = Some(UNREADABLE.into()));
                    memory.unreadable = true;
                    memory.pins = Some(BTreeMap::new());
                }
            }
        }
        let mut login = attempt(ask, None);
        login.login.pins = memory.pins.clone().unwrap_or_default();
        login.trusted_once = memory.trusted_once.clone();

        if let Some(session) = run.session.clone() {
            let ask = Asker::new(
                login.ask.broker.clone(),
                run.id.clone(),
                login.ask.target.clone(),
                Interaction::Silent,
            );
            let mut resume = attempt(ask, Some(session));
            resume.login.pins = login.login.pins.clone();
            resume.trusted_once = login.trusted_once.clone();
            // Its own channel: a sign-in may only follow once nothing is left of it.
            let (own, clean) = forward(&stage);
            resume.stage = own;
            run.network.look_up(&shared.system, &run.server);
            match backend.connect(resume).await {
                Err(VpnError::Cleanup) => return Err(VpnError::Cleanup),
                Err(error) if !error.retryable() => {
                    if !matches!(timeout(TEARDOWN, clean).await, Ok(Ok(true))) {
                        return Err(VpnError::Cleanup);
                    }
                    run.session = None;
                }
                result => return result,
            }
        }

        if silent
            && uses_password
            && memory.password.is_none()
            && (options.rejected || memory.unreadable || spec.openvpn.is_some())
        {
            // Without contacting the server.
            return Err(VpnError::NeedsSignIn(Need::Password));
        }
        let needs = spec.openvpn.as_ref().map_or(&spec.needs, |o| &o.needs);
        if !needs.is_empty() {
            let bundle = material::open(&run.store, &run.id).await?;
            let bundle = bundle.ok_or(VpnError::MaterialMissing)?;
            let kinds = bundle.kinds();
            if needs.iter().any(|kind| !kinds.contains(kind)) {
                return Err(VpnError::MaterialMissing);
            }
            login.login.passphrase = self.unlock(&bundle, &login.ask).await?;
            login.material = Some(bundle);
        }
        let (run, memory) = (&mut *self.run, &mut *self.memory);
        if uses_password {
            login.login.password = memory.password.as_ref().map(|(p, _)| p.clone());
        }
        *used = Some(Used {
            profile: profile.clone(),
            saved: memory.password.as_ref().is_some_and(|(_, saved)| *saved),
            rejected: options.rejected,
        });
        run.network.look_up(&shared.system, &run.server);
        backend.connect(login).await
    }

    /// The passphrase of the key, checked wherever that is possible.
    async fn unlock(&mut self, bundle: &Bundle, ask: &Asker) -> Result<Option<Password>, VpnError> {
        let state = bundle.key_state();
        if !matches!(state, Some(KeyState::Encrypted | KeyState::Unknown)) {
            return Ok(None);
        }
        if self.memory.passphrase.is_none() {
            self.written().await;
        }
        let silent = ask.interaction == Interaction::Silent;
        let (run, memory) = (&*self.run, &mut *self.memory);
        if memory.passphrase.is_none() && !memory.passphrase_unreadable {
            let read = async {
                if silent && !vault::passphrase_unlocked(&run.store, &run.db, &run.id).await? {
                    anyhow::bail!("Locked");
                }
                vault::passphrase(&run.store, &run.db, &run.id).await
            };
            match read.await {
                Ok(saved) => memory.passphrase = saved.map(|saved| (saved, true)),
                Err(_) => {
                    memory.passphrase_unreadable = true;
                    let notice = Some(UNREADABLE.into());
                    self.shared.publish(|status| status.notice = notice);
                }
            }
        }
        if state == Some(KeyState::Unknown) {
            // Only the client can tell whether it needs one.
            return Ok(memory.passphrase.as_ref().map(|(p, _)| p.clone()));
        }
        if let Some((passphrase, saved)) = &memory.passphrase {
            if check_passphrase(bundle, passphrase).await != Some(false) {
                return Ok(Some(passphrase.clone()));
            }
            let saved = *saved;
            memory.passphrase = None;
            if !saved {
                memory.keep_passphrase = None;
                return Err(VpnError::PassphraseWrong);
            }
        }
        for attempt in 0..PASSPHRASES {
            let kind = PromptKind::Passphrase {
                retry: attempt > 0,
                can_remember: true,
            };
            let Answer::Secret { value, .. } = ask.ask(Need::Passphrase, kind).await? else {
                return Err(VpnError::Internal);
            };
            let passphrase = Password(value.0.to_string());
            if check_passphrase(bundle, &passphrase).await != Some(false) {
                return Ok(Some(passphrase));
            }
        }
        Err(VpnError::PassphraseWrong)
    }
}

impl Manager {
    pub(crate) async fn vpn_connect(
        &self,
        store: &Store,
        request: Connect,
    ) -> Result<(), ConnectRefusal> {
        self.vpn_start(store, request, false, None).await
    }

    /// `system`: with the sign-in dialog of the operating system. `permit`: from when the user
    /// asked, if that was before this call.
    pub(in crate::network) async fn vpn_start(
        &self,
        store: &Store,
        request: Connect,
        system: bool,
        permit: Option<Permit>,
    ) -> Result<(), ConnectRefusal> {
        // Before the first wait.
        let permit = permit.unwrap_or_else(|| self.supervisor.permit(&request.id));
        if !self.vpn_enabled {
            return Err(ConnectRefusal::Unavailable(setup::DISABLED));
        }
        // An empty field means that nothing was typed.
        let typed = |value: Option<Password>| {
            let value = value.filter(|value| !value.0.is_empty());
            if let Some(value) = &value {
                let invalid = |e: anyhow::Error| ConnectRefusal::Invalid(e.to_string());
                value.validate().map_err(invalid)?;
            }
            Ok(value)
        };
        let (password, passphrase) = (typed(request.password)?, typed(request.passphrase)?);
        let profile = vault::current(store, &request.id, &request.revision)
            .await
            .map_err(|_| ConnectRefusal::Changed)?;
        if let Some(text) = self.supervisor.setup().await.of(profile.spec.kind) {
            return Err(ConnectRefusal::Unavailable(text));
        }
        crate::network::approve(store, &profile, request.review.as_deref()).await?;
        let start = Start {
            store: store.clone(),
            db: self.db.clone(),
            broker: self.prompts(),
            profile,
            password,
            passphrase,
            remember: request.remember,
            replace: request.replace,
            launch: false,
            system,
            permit,
        };
        self.supervisor.start(start).await
    }

    /// Stops this VPN, or cancels its attempt. Returns after the teardown.
    pub(crate) async fn vpn_disconnect(&self, id: &str) -> anyhow::Result<()> {
        Ok(self.supervisor.stop(id).await?)
    }

    /// Connect on launch, silently. What it needs from the user shows in the status.
    pub(crate) async fn vpn_launch(&self, store: &Store) {
        if !self.vpn_enabled {
            return;
        }
        let (Ok(options), Ok(list)) = (
            store.vpn_options().await,
            store.list_network_profiles().await,
        ) else {
            return;
        };
        let on_launch = |id: &String| options.get(id).is_some_and(|o| o.on_launch);
        let mut profiles = list.profiles.into_iter();
        let Some(profile) = profiles.find(|p| p.spec.kind.is_vpn() && on_launch(&p.id)) else {
            return;
        };
        let start = Start {
            permit: self.supervisor.permit(&profile.id),
            store: store.clone(),
            db: self.db.clone(),
            broker: self.prompts(),
            profile,
            password: None,
            passphrase: None,
            remember: false,
            replace: false,
            launch: true,
            system: false,
        };
        // The user may have been faster.
        let _ = self.supervisor.start(start).await;
    }

    #[cfg_attr(not(target_os = "linux"), allow(dead_code))] // See `watch_sleep`.
    /// The computer may have slept or changed its network.
    pub(crate) fn resumed(&self) {
        if lock(&self.supervisor.task).is_none() {
            let _ = self.supervisor.send(Command::Resumed);
        }
    }

    /// Calls [`Manager::resumed`] as soon as the system says that it woke up. Without such a
    /// message, the clock of the supervisor notices it a few seconds later.
    pub(crate) fn watch_sleep(&self) {
        #[cfg(target_os = "linux")]
        if self.vpn_enabled {
            let (manager, mut status) = (self.clone(), self.vpn_status());
            tokio::spawn(async move {
                let active = |s: &Option<VpnStatus>| s.as_ref().is_some_and(VpnStatus::active);
                // Listens only while a VPN is on.
                while status.wait_for(active).await.is_ok() {
                    tokio::select! {
                        woken = super::nm::woken() => match woken {
                            Ok(()) => manager.resumed(),
                            Err(_) => return,
                        },
                        _ = status.wait_for(|s| !active(s)) => (),
                    }
                }
            });
        }
    }

    /// The active or last VPN of this run. The single source for every front end.
    pub(crate) fn vpn_status(&self) -> watch::Receiver<Option<VpnStatus>> {
        self.supervisor.shared.status.subscribe()
    }

    /// Whether a window shows the byte counts.
    #[cfg_attr(not(feature = "desktop"), allow(dead_code))] // The window's.
    pub(crate) fn vpn_traffic(&self, shown: bool) {
        self.supervisor.look(Some(shown));
    }
    /// A page asked for the status. The bytes are counted for the next ten seconds.
    pub(crate) fn vpn_polled(&self) {
        self.supervisor.look(None);
    }
}

#[cfg(test)]
#[path = "supervisor/tests.rs"]
mod tests;
