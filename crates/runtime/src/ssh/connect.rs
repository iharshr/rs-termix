//! One SSH connection: dial, key exchange with the host-key decision, sign-in.
use super::{
    AuthPreference, Inner, Interaction, SecretKind, SshError, Target,
    auth::{self, Stop},
    channel::ForwardStream,
    error::internal,
    hostkey::{self, Verdict},
    prompt::{OpensshRecord, PromptKind},
    secrets,
    socket::{Gate, Socket},
};
use rs_termix_core::HostKey;
use russh::{
    Channel, ChannelId, ChannelOpenFailure, Disconnect,
    client::{self, ChannelOpenHandle, DisconnectReason, Handle, Msg},
    keys::{Algorithm, PublicKey, PublicKeyOrCertificate},
};
use std::{
    borrow::Cow,
    collections::HashMap,
    net::SocketAddr,
    path::PathBuf,
    sync::{
        Arc, Mutex, MutexGuard,
        atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering},
    },
    time::Duration,
};
use tokio::{
    net::TcpStream,
    sync::{Notify, mpsc, oneshot, watch},
    time::{Instant, timeout, timeout_at},
};

pub(super) fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(|e| e.into_inner())
}

/// Remote listeners of one connection, by the port the server listens on.
#[derive(Default)]
pub(super) struct Forwards {
    pub ports: Mutex<HashMap<u32, Forward>>,
    /// Signalled whenever a port is given up.
    pub released: Notify,
}
pub(super) struct Forward {
    pub channels: mpsc::Sender<Channel<Msg>>,
    /// Closed once nobody uses the forward and it is only being cancelled.
    pub user: mpsc::WeakSender<ForwardStream>,
}

/// Where trust comes from for this connection.
struct Trust {
    address: String,
    port: u16,
    stored: Vec<HostKey>,
    file: Option<PathBuf>,
}
/// Whether the server has closed a channel, for each one in use. Known before
/// the channel's output has been read, unlike the message in its queue.
pub(super) type Closes = Arc<Mutex<HashMap<ChannelId, watch::Sender<bool>>>>;
type Offer = Arc<Mutex<Option<(PublicKey, Verdict)>>>;

pub(super) struct Client {
    trust: Arc<Trust>,
    offer: Offer,
    forwards: Arc<Forwards>,
    closes: Closes,
    closed: watch::Sender<Option<SshError>>,
}
impl Client {
    fn end(&self) {
        self.closed.send_if_modified(|closed| {
            let first = closed.is_none();
            closed.get_or_insert(SshError::Closed);
            first
        });
    }
}
impl Drop for Client {
    fn drop(&mut self) {
        self.end();
    }
}
// Anything not handled here keeps its default, which is to refuse: agent, X11
// and unknown channels, and a different host key when keys are renegotiated.
// The banner is discarded.
impl client::Handler for Client {
    type Error = russh::Error;

    async fn check_server_key(
        &mut self,
        key: &PublicKeyOrCertificate,
    ) -> Result<bool, Self::Error> {
        let key = key.public_key();
        let trust = self.trust.clone();
        let offered = key.clone();
        let verdict = tokio::task::spawn_blocking(move || match &trust.file {
            Some(file) => hostkey::judge_file(file, &trust.address, trust.port, &offered),
            None => hostkey::judge(&trust.address, trust.port, &trust.stored, &offered),
        })
        .await
        .map_err(|_| russh::Error::Inconsistent)?;
        let accepted = verdict == Verdict::Accept;
        *lock(&self.offer) = Some((key, verdict));
        Ok(accepted)
    }

    async fn server_channel_open_forwarded_tcpip(
        &mut self,
        channel: Channel<Msg>,
        _: &str,
        port: u32,
        _: &str,
        _: u32,
        reply: ChannelOpenHandle,
        _: &mut client::Session,
    ) -> Result<(), Self::Error> {
        let listener = lock(&self.forwards.ports)
            .get(&port)
            .map(|f| f.channels.clone());
        match listener.as_ref().map(|l| l.try_reserve()) {
            Some(Ok(slot)) => {
                lock(&self.closes).entry(channel.id()).or_default();
                reply.accept().await;
                slot.send(channel);
            }
            Some(Err(_)) => reply.reject(ChannelOpenFailure::ResourceShortage).await,
            None => {
                reply
                    .reject(ChannelOpenFailure::AdministrativelyProhibited)
                    .await
            }
        }
        Ok(())
    }

    async fn channel_open_confirmation(
        &mut self,
        channel: ChannelId,
        _: u32,
        _: u32,
        _: &mut client::Session,
    ) -> Result<(), Self::Error> {
        lock(&self.closes).entry(channel).or_default();
        Ok(())
    }

    async fn channel_close(
        &mut self,
        channel: ChannelId,
        _: &mut client::Session,
    ) -> Result<(), Self::Error> {
        if let Some(closed) = lock(&self.closes).get(&channel) {
            closed.send_replace(true);
        }
        Ok(())
    }

    async fn disconnected(&mut self, _: DisconnectReason<Self::Error>) -> Result<(), Self::Error> {
        self.end();
        Ok(())
    }
}

/// Dropping it closes the socket at once.
pub(super) struct Connection {
    pub handle: Handle<Client>,
    pub target: Target,
    pub method: &'static str,
    pub stamp: String,
    /// The accepted one.
    host_key: PublicKey,
    pub closed: watch::Receiver<Option<SshError>>,
    pub forwards: Arc<Forwards>,
    pub closes: Closes,
    pub gate: Arc<Gate>,
    pub runtime: tokio::runtime::Handle,
    /// Open shells, commands and SFTP sessions.
    pub sessions: AtomicUsize,
    /// Without the passive ones.
    pub leases: AtomicUsize,
    /// The pool does not offer it any more, so it ends with its last lease.
    retired: AtomicBool,
    /// When the last lease ended, in milliseconds after `opened`.
    idle: AtomicU64,
    opened: Instant,
    notice: Mutex<Option<&'static str>>,
    kill: Mutex<Option<oneshot::Sender<()>>>,
}
impl Connection {
    pub(super) fn alive(&self) -> bool {
        self.closed.borrow().is_none() && !self.handle.is_closed()
    }
    pub(super) fn touch(&self) {
        let now = self.opened.elapsed().as_millis();
        self.idle
            .store(now.try_into().unwrap_or(u64::MAX), Ordering::Release);
    }
    pub(super) fn idle_since(&self) -> Instant {
        self.opened + Duration::from_millis(self.idle.load(Ordering::Acquire))
    }
    pub(super) fn take_notice(&self) -> Option<&'static str> {
        lock(&self.notice).take()
    }
    /// Not offered any more. Its leases keep it, a passive one alone does not.
    /// Here and in `released`, either the count or the flag is seen.
    pub(super) fn retire(&self) {
        self.retired.store(true, Ordering::SeqCst);
        if self.leases.load(Ordering::SeqCst) == 0 {
            lock(&self.kill).take();
        }
    }
    /// A lease ended. True if it was the last one.
    pub(super) fn released(&self) -> bool {
        self.touch();
        let last = self.leases.fetch_sub(1, Ordering::SeqCst) == 1;
        if last && self.retired.load(Ordering::SeqCst) {
            lock(&self.kill).take();
        }
        last
    }
    /// Say goodbye, then close the socket after `grace` whatever the server does.
    pub(super) async fn close(&self, grace: Duration) {
        let mut closed = self.closed.clone();
        let _ = timeout(grace, async {
            let _ = self
                .handle
                .disconnect(Disconnect::ByApplication, "", "")
                .await;
            let _ = closed.wait_for(Option::is_some).await;
        })
        .await;
        lock(&self.kill).take();
    }
}

/// russh counts how many messages a channel holds and stops the whole connection
/// when one is full. Consecutive data counts once, but a window update between
/// two pieces of data starts a new one. With the default of 100, a channel that
/// uploads while nobody takes its output ends up there. The channel's window
/// already limits the bytes.
const MESSAGES: usize = 1 << 16;

/// `known` are the types of the host keys that would be accepted.
fn config(limits: &super::Limits, known: &[String]) -> client::Config {
    let mut config = client::Config::default();
    config.nodelay = true;
    config.channel_buffer_size = MESSAGES;
    config.inactivity_timeout = None;
    config.keepalive_interval = Some(limits.keepalive);
    config.keepalive_max = limits.keepalive_max;
    // SHA-1 signatures are out. Ask for a known key first, so that an honest
    // server does not present one of a type that was never stored.
    let mut keys: Vec<Algorithm> = config.preferred.key.to_vec();
    keys.retain(|a| !matches!(a, Algorithm::Rsa { hash: None }));
    keys.sort_by_key(|a| !known.contains(&hostkey::name(a)));
    config.preferred.key = Cow::Owned(keys);
    config
}

async fn dial(target: &Target, limits: &super::Limits) -> Result<TcpStream, SshError> {
    let end = Instant::now() + limits.dial * 2;
    let addresses: Vec<SocketAddr> = timeout_at(
        end,
        tokio::net::lookup_host((target.address.as_str(), target.port)),
    )
    .await
    .map_err(|_| SshError::Dns)?
    .map_err(|_| SshError::Dns)?
    .collect();
    let mut failure = SshError::Dns;
    for address in addresses {
        let limit = end.min(Instant::now() + limits.dial);
        match timeout_at(limit, TcpStream::connect(address)).await {
            Ok(Ok(stream)) => {
                let _ = stream.set_nodelay(true);
                return Ok(stream);
            }
            Ok(Err(error)) => failure = SshError::from_io(&error),
            Err(_) => failure = SshError::Timeout,
        }
        if Instant::now() >= end {
            break;
        }
    }
    Err(failure)
}

struct Fresh {
    handle: Handle<Client>,
    host_key: PublicKey,
    closed: watch::Receiver<Option<SshError>>,
    forwards: Arc<Forwards>,
    closes: Closes,
    gate: Arc<Gate>,
    kill: oneshot::Sender<()>,
}
enum Refusal {
    /// First use. The connection is already closed again.
    Unknown(Box<PublicKey>),
    Failed(SshError),
}
impl From<SshError> for Refusal {
    fn from(error: SshError) -> Self {
        Self::Failed(error)
    }
}

async fn handshake(engine: &Inner, target: &Target) -> Result<Fresh, Refusal> {
    let limits = &engine.options.limits;
    let file = engine.options.known_hosts.clone();
    let (stored, known) = match file.clone() {
        Some(file) => {
            let (address, port) = (target.address.clone(), target.port);
            let known =
                tokio::task::spawn_blocking(move || hostkey::known_types(&file, &address, port));
            (vec![], known.await.map_err(|_| SshError::Internal)?)
        }
        None => {
            let stored = engine.store.host_keys(&target.address, target.port).await;
            let stored = stored.map_err(internal)?;
            let known = stored.iter().map(|k| k.algorithm.clone()).collect();
            (stored, known)
        }
    };
    let config = config(limits, &known);
    let stream = dial(target, limits).await?;
    let (kill, killed) = oneshot::channel();
    let gate = Arc::<Gate>::default();
    let limit = limits.keepalive * (limits.keepalive_max as u32 + 1);
    let socket = Socket::new(stream, gate.clone(), killed, limit);
    let offer = Offer::default();
    let forwards = Arc::<Forwards>::default();
    let closes = Closes::default();
    let (sender, closed) = watch::channel(None);
    let client = Client {
        trust: Arc::new(Trust {
            address: target.address.clone(),
            port: target.port,
            stored,
            file,
        }),
        offer: offer.clone(),
        forwards: forwards.clone(),
        closes: closes.clone(),
        closed: sender,
    };
    let result = timeout(
        limits.handshake,
        client::connect_stream(Arc::new(config), socket, client),
    )
    .await;
    let offered = lock(&offer).take();
    match (result, offered) {
        (Ok(Ok(handle)), Some((host_key, Verdict::Accept))) => Ok(Fresh {
            handle,
            host_key,
            closed,
            forwards,
            closes,
            gate,
            kill,
        }),
        (_, Some((key, Verdict::Unknown))) => Err(Refusal::Unknown(Box::new(key))),
        (_, Some((key, Verdict::Changed(stored)))) => Err(SshError::HostKeyChanged {
            offered: hostkey::info(&target.address, target.port, &key),
            stored,
        }
        .into()),
        (Ok(Ok(_)), _) => Err(SshError::Internal.into()),
        (Ok(Err(error)), _) => Err(SshError::from_russh(&error).into()),
        (Err(_), _) => Err(SshError::Timeout.into()),
    }
}

/// Ask about a first-use key. The server is not kept waiting meanwhile.
async fn trust(
    engine: &Inner,
    target: &Target,
    ask: Interaction,
    key: &PublicKey,
) -> Result<(), SshError> {
    let info = hostkey::info(&target.address, target.port, key);
    let Interaction::Ask(purpose) = ask else {
        return Err(SshError::HostKeyUnknown(info));
    };
    if engine.options.known_hosts.is_some() {
        return Err(SshError::HostKeyUnknown(info));
    }
    let openssh = match engine.options.home.clone() {
        None => OpensshRecord::None,
        Some(home) => {
            let (target, key) = (target.clone(), key.clone());
            tokio::task::spawn_blocking(move || {
                hostkey::openssh_record(&home, &target.address, target.port, &key)
            })
            .await
            .unwrap_or(OpensshRecord::None)
        }
    };
    engine
        .prompts
        .ask(
            target,
            purpose,
            PromptKind::HostKey {
                algorithm: info.algorithm.clone(),
                fingerprint: info.fingerprint,
                openssh,
            },
        )
        .await?;
    let line = hostkey::line(key).ok_or(SshError::Internal)?;
    if let Err(error) = engine
        .store
        .trust_host_key(&target.address, target.port, &info.algorithm, &line)
        .await
    {
        // Another window stored a key first. The next handshake is judged by it.
        let stored = engine
            .store
            .host_keys(&target.address, target.port)
            .await
            .map_err(internal)?;
        if stored.is_empty() {
            return Err(internal(error));
        }
    }
    Ok(())
}

pub(super) async fn establish(
    engine: &Inner,
    target: &Target,
    ask: Interaction,
) -> Result<Connection, SshError> {
    let before = engine.credentials(target).await?;
    let mut sign_in = auth::SignIn::new(engine, target, ask, &before);
    let result = sign_in_with_redial(engine, target, ask, &mut sign_in).await;
    let (accepted, remember) = (sign_in.accepted, sign_in.remember);
    let result = match result {
        Err(error) if accepted.is_empty() => return Err(error),
        result => result,
    };
    // Until the end: nobody changes the secrets of this host between the check
    // and what follows from it.
    let _changing = match &target.host_id {
        Some(id) => Some(engine.memory.change(id).await),
        None => None,
    };
    // The profile or its credentials may have been edited during a prompt.
    let verified = engine.credentials(target).await;
    let unchanged = verified.as_ref().is_ok_and(|v| v.stamp() == before.stamp());
    // Also after a failure: a password need not be typed again because of a
    // mistyped code.
    let kept = unchanged && engine.memory.commit(target, before.edits, accepted);
    let (fresh, method) = result?;
    let mut verified = verified?;
    if !kept {
        return Err(SshError::HostChanged);
    }
    let mut notice = None;
    for (kind, value) in remember {
        let Some(host) = target.endpoint() else {
            continue;
        };
        match secrets::save(&engine.store, &engine.db, &host, kind, &value).await {
            Ok(marker) => verified.markers[kind as usize] = marker,
            Err(_) => {
                log::warn!("ssh keyring write failed for host {}", host.id);
                notice = Some(match kind {
                    SecretKind::Password => secrets::NOT_SAVED_PASSWORD,
                    SecretKind::Passphrase => secrets::NOT_SAVED_PASSPHRASE,
                });
            }
        }
    }
    let connection = Connection {
        handle: fresh.handle,
        target: target.clone(),
        method,
        // Not read again: an edit since the check must not look signed in.
        stamp: verified.stamp(),
        host_key: fresh.host_key,
        closed: fresh.closed,
        forwards: fresh.forwards,
        closes: fresh.closes,
        gate: fresh.gate,
        runtime: tokio::runtime::Handle::current(),
        sessions: AtomicUsize::new(0),
        leases: AtomicUsize::new(0),
        retired: AtomicBool::new(false),
        idle: AtomicU64::new(0),
        opened: Instant::now(),
        notice: Mutex::new(notice),
        kill: Mutex::new(Some(fresh.kill)),
    };
    connection.touch();
    Ok(connection)
}

/// Until the server has accepted, with one more connection if it hangs up.
async fn sign_in_with_redial(
    engine: &Inner,
    target: &Target,
    ask: Interaction,
    sign_in: &mut auth::SignIn<'_>,
) -> Result<(Fresh, &'static str), SshError> {
    let mut asked = false;
    let mut redials = 1;
    loop {
        let mut fresh = match handshake(engine, target).await {
            Ok(fresh) => fresh,
            Err(Refusal::Failed(error)) => return Err(error),
            Err(Refusal::Unknown(_)) if asked => return Err(SshError::Internal),
            Err(Refusal::Unknown(key)) => {
                trust(engine, target, ask, &key).await?;
                asked = true;
                continue;
            }
        };
        match sign_in.run(&mut fresh.handle).await {
            Ok(method) => return Ok((fresh, method)),
            Err(Stop::Failed(error)) => return Err(error),
            Err(Stop::Lost) if redials > 0 => {
                redials -= 1;
                sign_in.redial();
            }
            // Servers hang up after too many attempts.
            Err(Stop::Lost) if sign_in.rejected => return Err(SshError::AuthFailed),
            Err(Stop::Lost) => return Err(SshError::Closed),
        }
    }
}
/// Whether the key that this connection accepted is still stored. Asked once it
/// can be found by `Engine::forget_host_key`, so that one of the two notices.
pub(super) async fn still_trusted(engine: &Inner, connection: &Connection) -> Result<(), SshError> {
    if engine.options.known_hosts.is_some() {
        return Ok(());
    }
    let (target, key) = (&connection.target, &connection.host_key);
    let stored = engine.store.host_keys(&target.address, target.port).await;
    match hostkey::judge(
        &target.address,
        target.port,
        &stored.map_err(internal)?,
        key,
    ) {
        Verdict::Accept => Ok(()),
        Verdict::Unknown => Err(SshError::HostKeyUnknown(hostkey::info(
            &target.address,
            target.port,
            key,
        ))),
        Verdict::Changed(stored) => Err(SshError::HostKeyChanged {
            offered: hostkey::info(&target.address, target.port, key),
            stored,
        }),
    }
}

/// What a saved host signs in with, read again for every connect.
pub(super) struct Credentials {
    /// Changes with the attached key, the preferences and every entered secret.
    pub base: String,
    /// Of `Memory`, when this was read.
    pub edits: u64,
    /// By `SecretKind`.
    pub markers: Vec<String>,
    pub attached: bool,
    pub preference: AuthPreference,
}
impl Credentials {
    pub(super) fn stamp(&self) -> String {
        format!("{}/{}", self.base, self.markers.join("/"))
    }
}
