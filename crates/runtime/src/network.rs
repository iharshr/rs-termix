//! Explicitly reviewed connections owned by the local runtime, independent of
//! terminal panes. SQLite stores the definitions only, never the active state.
mod forward;
mod socks;
mod ssh;
mod vpn;
pub(crate) use vpn::check_installation;
#[cfg(any(windows, target_os = "macos"))]
pub(crate) use vpn::{service_main, tunnel_helper};

use super::{App, Bytes, IntoResponse, Json, Response, State, StatusCode, error};
use crate::ssh::{Engine, EngineChoice, SshError, Target};
use anyhow::{Result, anyhow, ensure};
use rs_termix_core::{Endpoint, NetworkKind, NetworkProfile, NetworkSpec, Store};
use serde::{Deserialize, Serialize};
use std::{collections::HashMap, path::Path, sync::Arc};
use tokio::sync::{Mutex, mpsc, oneshot, watch};
pub use vpn::Password;

#[derive(Deserialize)]
#[serde(tag = "action", rename_all = "lowercase", deny_unknown_fields)]
pub enum Action {
    List,
    Save {
        id: Option<String>,
        revision: Option<String>,
        spec: NetworkSpec,
    },
    Remove {
        id: String,
        revision: String,
    },
    Start {
        id: String,
        revision: String,
        review: String,
    },
    #[serde(rename = "connectVpn")]
    ConnectVpn {
        id: Option<String>,
        revision: Option<String>,
        spec: NetworkSpec,
        password: Password,
        #[serde(default)]
        remember: bool,
    },
    #[serde(rename = "connectSavedVpn")]
    ConnectSavedVpn {
        id: String,
        revision: String,
    },
    #[serde(rename = "forgetVpn")]
    ForgetVpn {
        id: String,
        revision: String,
    },
    Trust {
        id: String,
        revision: String,
        challenge: String,
        #[serde(default)]
        remember: bool,
    },
    Stop {
        id: String,
        revision: String,
    },
}

#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Listing {
    pub rows: Vec<Row>,
    pub vpn_available: bool,
    pub vpn_password_available: bool,
    pub vpn_os_login: bool,
    pub keyring_label: &'static str,
    pub keyring_available: bool,
    pub tunnels_enabled: bool,
    pub vpn_note: String,
}

#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Row {
    pub profile: NetworkProfile,
    pub review: String,
    pub state: String,
    pub detail: String,
    pub can_start: bool,
    pub running: bool,
    pub saved_password: bool,
    pub saved_pins: u8,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub certificate: Option<Certificate>,
    /// Only for tunnels of the built-in SSH engine.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub traffic: Option<forward::TrafficView>,
    /// The stable code of the SSH error that ended the tunnel.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub code: Option<&'static str>,
    /// Both fingerprints after a changed host key, as in other SSH errors.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub host_key: Option<serde_json::Value>,
}

#[derive(Clone, Serialize)]
pub struct Certificate {
    pub token: String,
    pub server: String,
    pub fingerprint: String,
    pub reason: &'static str,
    pub changed: bool,
    pub port: Option<u16>,
}

#[derive(Clone)]
pub struct Manager {
    db: Arc<Path>,
    tunnels_enabled: bool,
    vpn_enabled: bool,
    registry: Arc<Mutex<Registry>>,
    engine: Option<Engine>,
}

#[derive(Default)]
struct Registry {
    jobs: HashMap<String, Job>,
    closing: bool,
}

#[derive(Clone)]
enum Status {
    Starting,
    Verify(Certificate),
    Running,
    RunningWarning(&'static str),
    /// The connection was lost. The number of attempts so far.
    Reconnecting(u32),
    Stopped,
    /// An automatic reconnect would have had to ask the user.
    NeedsLogin,
    Failed(&'static str),
    Refused(SshError),
}
impl Status {
    fn active(&self) -> bool {
        matches!(
            self,
            Self::Starting
                | Self::Verify(_)
                | Self::Running
                | Self::RunningWarning(_)
                | Self::Reconnecting(_)
        )
    }
}

struct Job {
    profile: NetworkProfile,
    status: watch::Receiver<Status>,
    stop: Option<oneshot::Sender<()>>,
    trust: mpsc::Sender<(String, bool)>,
    task: tokio::task::JoinHandle<()>,
    traffic: Arc<forward::Traffic>,
}

type Outcome = Result<(), &'static str>;

/// The built-in engine with the destination, or None for system OpenSSH.
async fn builtin(
    engine: Option<Engine>,
    spec: &NetworkSpec,
) -> Result<Option<(Engine, Target)>, SshError> {
    let Some(engine) = engine else {
        return Ok(None);
    };
    let target = Target::saved(spec.host.as_ref().ok_or(SshError::HostInvalid)?)?;
    Ok(match engine.route(&target).await? {
        EngineChoice::Builtin => Some((engine, target)),
        EngineChoice::System => None,
    })
}

impl Job {
    fn launch(
        profile: NetworkProfile,
        store: Store,
        login: Option<vpn::Login>,
        engine: Option<Engine>,
    ) -> Self {
        let spec = profile.spec.clone();
        let (stop, cancel) = oneshot::channel();
        let (trust, approvals) = mpsc::channel(1);
        let (tx, status) = watch::channel(Status::Starting);
        let traffic = Arc::<forward::Traffic>::default();
        let counters = traffic.clone();
        let task = tokio::spawn(async move {
            let ended = |result: Outcome| match result {
                Ok(()) => Status::Stopped,
                Err(message) => Status::Failed(message),
            };
            let end = if spec.kind == NetworkKind::Openconnect {
                ended(vpn::run(&spec, &tx, cancel, login, approvals).await)
            } else {
                match builtin(engine, &spec).await {
                    Ok(Some((engine, target))) => {
                        forward::run(&spec, &tx, cancel, &engine, target, counters).await
                    }
                    Ok(None) => ended(ssh::run(&spec, &tx, cancel, &store).await),
                    Err(error) => Status::Refused(error),
                }
            };
            tx.send_replace(end);
        });
        Self {
            profile,
            status,
            stop: Some(stop),
            trust,
            task,
            traffic,
        }
    }

    fn status(&self) -> Status {
        let state = self.status.borrow().clone();
        if state.active() && self.task.is_finished() {
            // It may have ended between the two.
            let last = self.status.borrow().clone();
            if last.active() {
                return Status::Failed(
                    "Worker exited. Check the OS network panel before reconnecting.",
                );
            }
            return last;
        }
        state
    }

    fn active(&self) -> bool {
        self.status().active()
    }

    fn stop(&mut self) {
        if let Some(stop) = self.stop.take() {
            let _ = stop.send(());
        }
    }
}

fn address(value: &str) -> String {
    if value.contains(':') {
        format!("[{value}]")
    } else {
        value.to_owned()
    }
}

fn description(spec: &NetworkSpec) -> String {
    let Some(host) = &spec.host else {
        let hint = if spec.username.is_empty() {
            String::new()
        } else {
            format!(" as {}", spec.username)
        };
        return format!(
            "OpenConnect ({}) · {}{} on this device",
            spec.protocol, spec.gateway, hint
        );
    };
    let via = format!("{}@{}:{}", host.username, address(&host.address), host.port);
    let listen = format!("127.0.0.1:{}", spec.listen_port);
    let target = format!("{}:{}", address(&spec.target), spec.target_port);
    match spec.kind {
        NetworkKind::Local => format!("Local · this device {listen} → {target} via {via}"),
        NetworkKind::Remote => {
            format!("Remote · {via} listens on {listen} → {target} from this device")
        }
        NetworkKind::Dynamic => format!("SOCKS · this device {listen} via {via}"),
        NetworkKind::Openconnect => unreachable!("validated VPN has no SSH host"),
    }
}

fn review(spec: &NetworkSpec) -> String {
    let warning = match spec.kind {
        NetworkKind::Openconnect if cfg!(target_os = "linux") => {
            "System routes and DNS may change. Sign in through your OS."
        }
        NetworkKind::Openconnect => {
            "This connection can change system routes and DNS on the runtime computer."
        }
        NetworkKind::Remote => "Server GatewayPorts can expose this listener beyond loopback.",
        NetworkKind::Local | NetworkKind::Dynamic => {
            "Other users on this device may reach this listener."
        }
    };
    format!("{}\n{warning}", description(spec))
}

fn conflicts(a: &NetworkSpec, b: &NetworkSpec) -> bool {
    use NetworkKind::*;
    match (a.kind, b.kind) {
        (Openconnect, Openconnect) => true,
        (Local | Dynamic, Local | Dynamic) => a.listen_port == b.listen_port,
        (Remote, Remote) => {
            a.listen_port == b.listen_port
                && a.host.as_ref().zip(b.host.as_ref()).is_some_and(|(x, y)| {
                    x.address.eq_ignore_ascii_case(&y.address) && x.port == y.port
                })
        }
        _ => false,
    }
}

async fn current_host(store: &Store, spec: &NetworkSpec) -> Result<bool> {
    let Some(expected) = &spec.host else {
        return Ok(true);
    };
    Ok(store
        .get_host(&expected.id)
        .await?
        .as_ref()
        .map(Endpoint::from)
        .as_ref()
        == Some(expected))
}

impl Manager {
    pub fn new(db: &Path, tunnels_enabled: bool, vpn_enabled: bool) -> Self {
        Self {
            db: db.into(),
            tunnels_enabled,
            vpn_enabled,
            registry: Arc::default(),
            engine: None,
        }
    }

    /// Tunnels use this engine unless their host prefers system OpenSSH.
    pub(crate) fn with_engine(mut self, engine: Engine) -> Self {
        self.engine = Some(engine);
        self
    }

    pub async fn shutdown(&self) {
        let mut registry = self.registry.lock().await;
        registry.closing = true;
        let mut jobs = std::mem::take(&mut registry.jobs);
        drop(registry);
        for job in jobs.values_mut() {
            job.stop();
        }
        for job in jobs.into_values() {
            let _ = job.task.await;
        }
    }

    pub async fn apply(&self, store: &Store, action: Action) -> Result<Listing> {
        let (vpn_available, vpn_note) = vpn::capability(self.vpn_enabled);
        let vpn_password_available = vpn_available && vpn::executable().is_some();
        let vpn_os_login = vpn_available && cfg!(target_os = "linux");
        // Before the lock, because this asks the session bus.
        let keyring_available = vpn_password_available && crate::credentials::available().await;
        // Serialize check + launch with edits and other starts. Workers never
        // take this lock, so a pending connection cannot block cancellation.
        let mut registry = self.registry.lock().await;
        ensure!(!registry.closing, "Runtime is shutting down");
        let jobs = &mut registry.jobs;
        match action {
            Action::List => {}
            Action::Save {
                id,
                revision,
                mut spec,
            } => {
                vpn::default_name(&mut spec);
                ensure!(
                    id.is_some() == revision.is_some(),
                    "Missing profile revision"
                );
                if let Some(id) = &id {
                    ensure_idle(jobs, id)?;
                    spec.validate()?;
                    vpn::check_edit(store, id, revision.as_deref(), &spec).await?;
                }
                let profile = store
                    .save_network_profile(id.as_deref().zip(revision.as_deref()), spec)
                    .await?;
                jobs.remove(&profile.id);
            }
            Action::Remove { id, revision } => {
                ensure_idle(jobs, &id)?;
                if store.vpn_logins().await?.contains_key(&id) {
                    ensure!(
                        self.vpn_enabled,
                        "Enable VPN and forget the saved login before removing this profile."
                    );
                    vpn::forget(store, &self.db, &id, &revision).await?;
                }
                store.remove_network_profile(&id, &revision).await?;
                jobs.remove(&id);
            }
            Action::Start {
                id,
                revision,
                review: expected,
            } => {
                ensure_idle(jobs, &id)?;
                let profile = store
                    .list_network_profiles()
                    .await?
                    .into_iter()
                    .find(|p| p.id == id && p.revision == revision)
                    .ok_or_else(|| anyhow!("Profile changed. Refresh and review again."))?;
                let spec = &profile.spec;
                spec.validate()?;
                ensure!(
                    review(spec) == expected,
                    "Review the current connection before starting"
                );
                if spec.kind == NetworkKind::Openconnect {
                    ensure!(vpn_available, "{vpn_note}");
                    ensure!(vpn_os_login, "Use Connect to sign in to this VPN.");
                } else {
                    ensure!(
                        self.tunnels_enabled,
                        "Start serve with --enable-terminal to enable SSH tunnels"
                    );
                    ensure!(
                        current_host(store, spec).await?,
                        "SSH destination changed. Edit the profile and reselect its host."
                    );
                }
                ensure!(
                    !jobs
                        .values()
                        .any(|j| j.active() && conflicts(&j.profile.spec, spec)),
                    "This listener or VPN is already active. Stop it before starting another."
                );
                if matches!(spec.kind, NetworkKind::Local | NetworkKind::Dynamic) {
                    std::net::TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, spec.listen_port))
                        .map_err(|e| anyhow!(forward::bind_failure(&e, spec.listen_port)))?;
                }
                jobs.insert(
                    id,
                    Job::launch(profile, store.clone(), None, self.engine.clone()),
                );
            }
            Action::ConnectVpn {
                id,
                revision,
                mut spec,
                password,
                remember,
            } => {
                ensure!(vpn_password_available, "{vpn_note}");
                ensure!(
                    !remember || keyring_available,
                    "The OS credential store is unavailable. Turn off Remember password or check your installation."
                );
                ensure!(
                    id.is_some() == revision.is_some(),
                    "Missing profile revision"
                );
                ensure!(
                    spec.kind == NetworkKind::Openconnect && !spec.username.is_empty(),
                    "Enter a VPN username."
                );
                password.validate()?;
                vpn::default_name(&mut spec);
                spec.validate()?;
                if let Some(id) = &id {
                    ensure_idle(jobs, id)?;
                    vpn::check_edit(store, id, revision.as_deref(), &spec).await?;
                }
                ensure!(
                    !jobs
                        .values()
                        .any(|j| j.active() && conflicts(&j.profile.spec, &spec)),
                    "Disconnect the active VPN before connecting another."
                );
                // The submitted profile is the exact destination on the sign-in form.
                // Save only its metadata. Passwords never enter the storage/sync model.
                let profile = store
                    .save_network_profile(id.as_deref().zip(revision.as_deref()), spec)
                    .await?;
                let login = vpn::Login {
                    db: self.db.clone(),
                    store: store.clone(),
                    profile: profile.clone(),
                    password: Some(password),
                    remember,
                };
                jobs.insert(
                    profile.id.clone(),
                    Job::launch(profile, store.clone(), Some(login), None),
                );
            }
            Action::ConnectSavedVpn { id, revision } => {
                ensure!(vpn_password_available, "{vpn_note}");
                ensure_idle(jobs, &id)?;
                let profile = vpn::current(store, &id, &revision).await?;
                ensure!(
                    !jobs
                        .values()
                        .any(|j| j.active() && conflicts(&j.profile.spec, &profile.spec)),
                    "Disconnect the active VPN before connecting another."
                );
                ensure!(
                    store
                        .vpn_logins()
                        .await?
                        .get(&id)
                        .is_some_and(|m| m.has_password),
                    "Enter your VPN password first."
                );
                let login = vpn::Login {
                    db: self.db.clone(),
                    store: store.clone(),
                    profile: profile.clone(),
                    password: None,
                    remember: false,
                };
                jobs.insert(id, Job::launch(profile, store.clone(), Some(login), None));
            }
            Action::ForgetVpn { id, revision } => {
                ensure!(self.vpn_enabled, "{vpn_note}");
                ensure_idle(jobs, &id)?;
                vpn::forget(store, &self.db, &id, &revision).await?;
                jobs.remove(&id);
            }
            Action::Trust {
                id,
                revision,
                challenge,
                remember,
            } => {
                ensure!(
                    !remember || keyring_available,
                    "The OS keyring is unavailable. Use Trust once."
                );
                let job = jobs
                    .get(&id)
                    .filter(|j| {
                        j.profile.revision == revision
                            && j.stop.is_some()
                            && matches!(j.status(), Status::Verify(c) if c.token == challenge && (!remember || c.port.is_some()))
                    })
                    .ok_or_else(|| {
                        anyhow!("Certificate request expired. Check the connection again.")
                    })?;
                job.trust
                    .try_send((challenge, remember))
                    .map_err(|_| anyhow!("Certificate request already answered."))?;
            }
            Action::Stop { id, revision } => {
                let job = jobs
                    .get_mut(&id)
                    .filter(|j| j.profile.revision == revision)
                    .ok_or_else(|| anyhow!("Connection changed. Refresh to see its status."))?;
                job.stop();
            }
        }

        let mut profiles = store.list_network_profiles().await?;
        // An external edit must never hide a live worker or retarget its Stop.
        jobs.retain(|id, j| {
            j.active()
                || profiles
                    .iter()
                    .any(|p| p.id == *id && p.revision == j.profile.revision)
        });
        for job in jobs.values().filter(|j| j.active()) {
            if let Some(p) = profiles.iter_mut().find(|p| p.id == job.profile.id) {
                p.clone_from(&job.profile);
            } else {
                profiles.push(job.profile.clone());
            }
        }
        let mut rows = Vec::with_capacity(profiles.len());
        let logins = store.vpn_logins().await?;
        for profile in profiles {
            let spec = &profile.spec;
            spec.validate()?;
            let job = jobs
                .get(&profile.id)
                .filter(|j| j.profile.revision == profile.revision);
            let state = job.map_or(Status::Stopped, Job::status);
            let running = state.active();
            let mut certificate = None;
            let (mut code, mut host_key) = (None, None);
            let blocked = if spec.kind == NetworkKind::Openconnect {
                (!vpn_available).then_some(vpn_note)
            } else if !self.tunnels_enabled {
                Some("Start serve with --enable-terminal to enable SSH tunnels.")
            } else if !running && !current_host(store, spec).await? {
                Some("SSH destination changed. Edit the profile and select a saved host.")
            } else {
                None
            };
            let (state, detail) = match state {
                _ if running && job.is_some_and(|j| j.stop.is_none()) => {
                    ("stopping", description(spec))
                }
                Status::Stopped => (
                    "stopped",
                    blocked
                        .map(str::to_owned)
                        .unwrap_or_else(|| description(spec)),
                ),
                Status::Starting => ("starting", description(spec)),
                Status::Verify(c) => {
                    certificate = Some(c);
                    ("verify", description(spec))
                }
                Status::Running => ("running", description(spec)),
                Status::RunningWarning(warning) => ("running", warning.to_owned()),
                Status::Reconnecting(attempt) => {
                    let last = job.and_then(|j| j.traffic.last_error());
                    let reason = last.unwrap_or("The SSH connection was lost.");
                    let detail = format!("{reason} Reconnecting automatically, attempt {attempt}.");
                    ("reconnecting", detail)
                }
                Status::NeedsLogin => {
                    let error = SshError::AuthNeeded(vec![]);
                    code = Some(error.code());
                    ("needs-login", error.message().to_owned())
                }
                Status::Failed(reason) => ("failed", reason.to_owned()),
                Status::Refused(error)
                    if match &self.engine {
                        Some(engine) => !engine.still_refused(&error).await,
                        None => false,
                    } =>
                {
                    let detail = "The stored host key was removed or changed. Start again to check the server's key.";
                    ("failed", detail.to_owned())
                }
                Status::Refused(error) => {
                    code = Some(error.code());
                    host_key = crate::ssh::http::host_key(&error);
                    ("failed", error.message().to_owned())
                }
            };
            rows.push(Row {
                saved_password: logins.get(&profile.id).is_some_and(|m| m.has_password),
                saved_pins: logins.get(&profile.id).map_or(0, |m| m.pin_count),
                review: review(spec),
                profile,
                state: state.into(),
                detail,
                can_start: !running && blocked.is_none(),
                running,
                certificate,
                traffic: job.and_then(|j| j.traffic.view()),
                code,
                host_key,
            });
        }
        Ok(Listing {
            rows,
            vpn_available,
            vpn_password_available,
            vpn_os_login,
            keyring_label: vpn::KEYRING_LABEL,
            keyring_available,
            tunnels_enabled: self.tunnels_enabled,
            vpn_note: vpn_note.into(),
        })
    }
}

fn ensure_idle(jobs: &HashMap<String, Job>, id: &str) -> Result<()> {
    ensure!(
        !jobs.get(id).is_some_and(Job::active),
        "Stop the connection before changing or restarting it"
    );
    Ok(())
}

pub(super) async fn handle(State(app): State<App>, body: Bytes) -> Response {
    let Ok(action) = serde_json::from_slice::<Action>(&body) else {
        return error(
            StatusCode::BAD_REQUEST,
            "Invalid network request. Check the profile and port fields.",
        );
    };
    match app.network.apply(&app.store, action).await {
        Ok(listing) => Json(listing).into_response(),
        Err(e) => error(StatusCode::BAD_REQUEST, e.to_string()),
    }
}
