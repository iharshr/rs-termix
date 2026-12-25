//! Explicitly reviewed connections owned by the local runtime, independent of
//! terminal panes. SQLite stores the definitions only, never the active state.
mod forward;
mod profiles;
mod socks;
mod ssh;
mod vpn;
pub(crate) use vpn::check_installation;
#[cfg(any(windows, target_os = "macos"))]
pub(crate) use vpn::{service_main, tunnel_helper};

use super::{App, Bytes, IntoResponse, Json, Response, State, StatusCode, error};
use crate::ssh::{Broker, Engine, EngineChoice, SshError, Target};
use anyhow::{Result, anyhow, ensure};
pub(crate) use profiles::Refusal;
#[allow(unused_imports)] // scaffold: removed by desktop-ui, which fills these
pub use profiles::{Certificates, DataFile, Import, ProfileFile, SaveVpn};
use profiles::{approve, missing, review};
use rs_termix_core::{Endpoint, NetworkKind, NetworkProfile, NetworkSpec, Store};
use serde::{Deserialize, Serialize};
use std::{collections::HashMap, path::Path, sync::Arc, time::Duration};
use tokio::sync::{Mutex, mpsc, oneshot, watch};
pub use vpn::Password;
pub(crate) use vpn::sweep;
#[allow(unused_imports)] // scaffold: removed by desktop-ui
pub(crate) use vpn::{Connect, ConnectRefusal, ErrorView, Setup, Stage, VpnError, VpnStatus};

#[derive(Deserialize)]
#[serde(
    tag = "action",
    rename_all = "lowercase",
    rename_all_fields = "camelCase",
    deny_unknown_fields
)]
pub enum Action {
    List,
    /// The same, after looking again for the VPN clients of this computer.
    Refresh,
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
        /// Not needed for a destination that was approved on this device.
        #[serde(default)]
        review: String,
    },
    /// Only through HTTP. Others call [`Import::preview`].
    #[serde(rename = "importVpn")]
    ImportVpn(Import),
    #[serde(rename = "saveVpn")]
    SaveVpn(Box<SaveVpn>),
    Connect {
        id: String,
        revision: String,
        password: Option<Password>,
        passphrase: Option<Password>,
        #[serde(default)]
        remember: bool,
        #[serde(default)]
        replace: bool,
        review: Option<String>,
    },
    Disconnect {
        id: String,
    },
    #[serde(rename = "vpnOptions")]
    VpnOptions {
        id: String,
        reconnect: bool,
        on_launch: bool,
    },
    #[serde(rename = "addVpnFile")]
    AddVpnFile {
        id: String,
        revision: String,
        import: Import,
        /// Needed once if the profile came from a sync.
        review: Option<String>,
    },
    /// Password, passphrase and server certificates.
    #[serde(rename = "forgetVpnLogin")]
    ForgetVpnLogin {
        id: String,
    },
    #[serde(rename = "desktopSignIn")]
    DesktopSignIn {
        id: String,
        revision: String,
        review: Option<String>,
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
    /// Saved profiles that need a newer version of rs-termix.
    pub unreadable: usize,
    /// NetworkManager's own sign-in dialog can be used.
    pub desktop_sign_in: bool,
    pub(crate) setup: Setup,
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
    /// These four only for a VPN.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) vpn: Option<VpnStatus>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub options: Option<RowOptions>,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub saved_passphrase: bool,
    /// Certificates and keys that this device lacks.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub missing: Vec<String>,
}

#[derive(Clone, Copy, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RowOptions {
    pub reconnect: bool,
    pub on_launch: bool,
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
    /// Of the engine, if there is one.
    prompts: Broker,
    supervisor: vpn::Supervisor,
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
    fn launch(profile: NetworkProfile, store: Store, engine: Option<Engine>) -> Self {
        let spec = profile.spec.clone();
        let (stop, cancel) = oneshot::channel();
        let (tx, status) = watch::channel(Status::Starting);
        let traffic = Arc::<forward::Traffic>::default();
        let counters = traffic.clone();
        let task = tokio::spawn(async move {
            let ended = |result: Outcome| match result {
                Ok(()) => Status::Stopped,
                Err(message) => Status::Failed(message),
            };
            let end = match builtin(engine, &spec).await {
                Ok(Some((engine, target))) => {
                    forward::run(&spec, &tx, cancel, &engine, target, counters).await
                }
                Ok(None) => ended(ssh::run(&spec, &tx, cancel, &store).await),
                Err(error) => Status::Refused(error),
            };
            tx.send_replace(end);
        });
        Self {
            profile,
            status,
            stop: Some(stop),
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
        if let Some(openvpn) = &spec.openvpn {
            let servers: Vec<_> = openvpn
                .remotes
                .iter()
                .map(|r| format!("{}:{}", address(&r.host), r.port))
                .collect();
            return format!("OpenVPN · {}{hint} on this device", servers.join(", "));
        }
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
        NetworkKind::Openconnect | NetworkKind::Openvpn => {
            unreachable!("validated VPN has no SSH host")
        }
    }
}

fn conflicts(a: &NetworkSpec, b: &NetworkSpec) -> bool {
    use NetworkKind::*;
    match (a.kind, b.kind) {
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

/// An old form waits this long for a teardown, then shows that it goes on.
const STOPPING: Duration = Duration::from_secs(1);

impl Manager {
    pub fn new(db: &Path, tunnels_enabled: bool, vpn_enabled: bool) -> Self {
        Self {
            db: db.into(),
            tunnels_enabled,
            vpn_enabled,
            registry: Arc::default(),
            engine: None,
            prompts: Broker::new(Duration::from_secs(120)),
            supervisor: Default::default(),
        }
    }

    /// Tunnels use this engine unless their host prefers system OpenSSH. VPNs ask their
    /// questions through its broker.
    pub(crate) fn with_engine(mut self, engine: Engine) -> Self {
        if self.vpn_enabled {
            engine.prompts().allow_vpn();
        }
        self.prompts = engine.prompts().clone();
        self.engine = Some(engine);
        self
    }
    fn prompts(&self) -> Broker {
        self.prompts.clone()
    }

    pub async fn shutdown(&self) {
        let mut registry = self.registry.lock().await;
        registry.closing = true;
        let mut jobs = std::mem::take(&mut registry.jobs);
        drop(registry);
        for job in jobs.values_mut() {
            job.stop();
        }
        let tunnels = async {
            for job in jobs.into_values() {
                let _ = job.task.await;
            }
        };
        tokio::join!(tunnels, self.supervisor.shutdown());
    }

    fn require_vpn(&self) -> Result<(), Refusal> {
        if self.vpn_enabled {
            return Ok(());
        }
        Err(ConnectRefusal::Unavailable(vpn::setup::DISABLED).into())
    }
    fn vpn_idle(&self, id: &str) -> Result<()> {
        ensure!(
            self.supervisor.active().is_none_or(|s| s.id != id),
            "Stop the connection before changing or restarting it"
        );
        Ok(())
    }
    /// Password, passphrase and pins.
    async fn forget_login(&self, store: &Store, id: &str, revision: &str) -> Result<()> {
        self.vpn_idle(id)?;
        vpn::forget(store, &self.db, id, revision).await?;
        self.supervisor.forget(id);
        Ok(())
    }

    /// What concerns a VPN, without the lock of the tunnels. None: done.
    async fn vpn_action(&self, store: &Store, action: Action) -> Result<Option<Action>> {
        let connect = |id, revision, password, remember, review| Connect {
            id,
            revision,
            password,
            passphrase: None,
            remember,
            replace: false,
            review,
        };
        // The old actions know only one kind of error.
        let plain = |refusal: ConnectRefusal| anyhow!(refusal.to_string());
        match action {
            Action::Refresh => self.supervisor.check_setup_again(),
            Action::ImportVpn(_) => anyhow::bail!("Nothing to list for an import"),
            Action::SaveVpn(save) => {
                self.save_vpn(store, *save).await?;
            }
            Action::Connect {
                id,
                revision,
                password,
                passphrase,
                remember,
                replace,
                review,
            } => {
                let request = Connect {
                    id,
                    revision,
                    password,
                    passphrase,
                    remember,
                    replace,
                    review,
                };
                let result = self.vpn_connect(store, request).await;
                result.map_err(Refusal::from)?;
            }
            Action::Disconnect { id } => {
                // A slow teardown goes on, and the status shows it.
                let _ = tokio::time::timeout(STOPPING, self.vpn_disconnect(&id)).await;
            }
            Action::VpnOptions {
                id,
                reconnect,
                on_launch,
            } => {
                self.require_vpn()?;
                store.set_vpn_options(&id, reconnect, on_launch).await?;
            }
            Action::AddVpnFile {
                id,
                revision,
                import,
                review,
            } => {
                self.require_vpn()?;
                self.add_vpn_file(store, &id, &revision, import, review.as_deref())
                    .await?;
            }
            Action::ForgetVpnLogin { id } => {
                let profiles = store.list_network_profiles().await?.profiles;
                let profile = profiles.into_iter().find(|p| p.id == id);
                let profile = profile.ok_or(ConnectRefusal::Changed);
                let revision = profile.map_err(Refusal::from)?.revision;
                self.forget_login(store, &id, &revision).await?;
            }
            Action::DesktopSignIn {
                id,
                revision,
                review,
            } => {
                self.require_vpn()?;
                let openconnect = vpn::current(store, &id, &revision)
                    .await
                    .is_ok_and(|p| p.spec.kind == NetworkKind::Openconnect);
                ensure!(
                    openconnect && vpn::system_sign_in_available(),
                    "The sign-in of the desktop is not available for this VPN."
                );
                let request = connect(id, revision, None, false, review);
                let result = self.vpn_start(store, request, true).await;
                result.map_err(Refusal::from)?;
            }

            // ---- The old actions, until both front ends use the ones above. ----
            Action::ConnectVpn {
                id,
                revision,
                mut spec,
                password,
                remember,
            } => {
                ensure!(self.vpn_enabled, vpn::setup::DISABLED);
                ensure!(
                    !remember || crate::credentials::available().await,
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
                name_vpn(store, id.as_deref(), &mut spec).await?;
                spec.validate()?;
                if let Some(id) = &id {
                    self.vpn_idle(id)?;
                    vpn::check_edit(store, id, revision.as_deref(), &spec).await?;
                }
                if let Some(VpnStatus { id, name, .. }) = self.supervisor.active() {
                    return Err(plain(ConnectRefusal::VpnActive { id, name }));
                }
                // The submitted profile is the exact destination on the sign-in form.
                // Save only its metadata. Passwords never enter the storage/sync model.
                let profile = store
                    .save_network_profile(id.as_deref().zip(revision.as_deref()), spec)
                    .await?;
                self.supervisor.forget(&profile.id);
                let request = connect(profile.id, profile.revision, Some(password), remember, None);
                self.vpn_connect(store, request).await.map_err(plain)?;
            }
            Action::ConnectSavedVpn { id, revision } => {
                ensure!(self.vpn_enabled, vpn::setup::DISABLED);
                ensure!(
                    store
                        .vpn_logins()
                        .await?
                        .get(&id)
                        .is_some_and(|m| m.has_password),
                    "Enter your VPN password first."
                );
                let request = connect(id, revision, None, false, None);
                self.vpn_connect(store, request).await.map_err(plain)?;
            }
            Action::ForgetVpn { id, revision } => {
                ensure!(self.vpn_enabled, vpn::setup::DISABLED);
                self.forget_login(store, &id, &revision).await?;
            }
            Action::Trust {
                id,
                revision,
                challenge,
                remember,
            } => {
                ensure!(
                    !remember || crate::credentials::available().await,
                    "The OS keyring is unavailable. Use Trust once."
                );
                let active = self.supervisor.active_profile();
                let open = active.is_some_and(|p| p.id == id && p.revision == revision);
                let question = self.supervisor.question().lock();
                let question = question.unwrap_or_else(|e| e.into_inner());
                let (_, answer) = question
                    .as_ref()
                    .filter(|(c, _)| {
                        open && c.token == challenge && (!remember || c.port.is_some())
                    })
                    .ok_or_else(|| {
                        anyhow!("Certificate request expired. Check the connection again.")
                    })?;
                answer
                    .try_send((challenge, remember))
                    .map_err(|_| anyhow!("Certificate request already answered."))?;
            }
            Action::Start {
                id,
                revision,
                review,
            } => {
                let Ok(profile) = vpn::current(store, &id, &revision).await else {
                    return Ok(Some(Action::Start {
                        id,
                        revision,
                        review,
                    }));
                };
                let review = Some(review).filter(|r| !r.is_empty());
                // For OpenConnect, this was always the sign-in of the desktop.
                let system = profile.spec.kind == NetworkKind::Openconnect;
                ensure!(
                    !system || cfg!(target_os = "linux"),
                    "Use Connect to sign in to this VPN."
                );
                let request = connect(id, revision, None, false, review);
                self.vpn_start(store, request, system)
                    .await
                    .map_err(plain)?;
            }
            Action::Stop { id, .. } if self.supervisor.status(&id).is_some() => {
                let _ = tokio::time::timeout(STOPPING, self.vpn_disconnect(&id)).await;
            }
            other => return Ok(Some(other)),
        }
        Ok(None)
    }

    pub async fn apply(&self, store: &Store, action: Action) -> Result<Listing> {
        ensure!(
            !self.registry.lock().await.closing,
            "Runtime is shutting down"
        );
        let action = self.vpn_action(store, action).await?;
        self.vpn_polled();
        let (vpn_available, vpn_note) = vpn::capability(self.vpn_enabled);
        let vpn_password_available = vpn_available && vpn::executable().is_some();
        // Before the lock, because these ask the buses.
        let keyring_available = vpn_password_available && crate::credentials::available().await;
        let setup = if self.vpn_enabled {
            self.supervisor.setup().await
        } else {
            let disabled = Some(vpn::setup::DISABLED);
            Setup {
                openvpn: disabled,
                openconnect: disabled,
            }
        };
        // Serialize check + launch with edits and other starts. Workers never
        // take this lock, so a pending connection cannot block cancellation.
        let mut registry = self.registry.lock().await;
        ensure!(!registry.closing, "Runtime is shutting down");
        let jobs = &mut registry.jobs;
        match action.unwrap_or(Action::List) {
            Action::Save {
                id,
                revision,
                mut spec,
            } => {
                name_vpn(store, id.as_deref(), &mut spec).await?;
                ensure!(
                    id.is_some() == revision.is_some(),
                    "Missing profile revision"
                );
                if let Some(id) = &id {
                    ensure_idle(jobs, id)?;
                    self.vpn_idle(id)?;
                    spec.validate()?;
                    vpn::check_edit(store, id, revision.as_deref(), &spec).await?;
                }
                let profile = store
                    .save_network_profile(id.as_deref().zip(revision.as_deref()), spec)
                    .await?;
                jobs.remove(&profile.id);
                self.supervisor.forget(&profile.id);
            }
            Action::Remove { id, revision } => {
                ensure_idle(jobs, &id)?;
                self.vpn_idle(&id)?;
                if store.vpn_logins().await?.contains_key(&id)
                    || store.vpn_passphrase(&id).await?.is_some()
                {
                    ensure!(
                        self.vpn_enabled,
                        "Enable VPN and forget the saved login before removing this profile."
                    );
                    vpn::forget(store, &self.db, &id, &revision).await?;
                }
                store.remove_network_profile(&id, &revision).await?;
                jobs.remove(&id);
                self.supervisor.forget(&id);
            }
            Action::Start {
                id,
                revision,
                review: accepted,
            } => {
                ensure_idle(jobs, &id)?;
                let profile = store
                    .list_network_profiles()
                    .await?
                    .profiles
                    .into_iter()
                    .find(|p| p.id == id && p.revision == revision && !p.spec.kind.is_vpn())
                    .ok_or_else(|| anyhow!("Profile changed. Refresh and review again."))?;
                let spec = &profile.spec;
                spec.validate()?;
                ensure!(
                    accepted.is_empty()
                        || review(spec, store.vpn_options().await?.get(&id)) == accepted,
                    "Review the current connection before starting"
                );
                ensure!(
                    self.tunnels_enabled,
                    "Start serve with --enable-terminal to enable SSH tunnels"
                );
                ensure!(
                    current_host(store, spec).await?,
                    "SSH destination changed. Edit the profile and reselect its host."
                );
                let accepted = Some(accepted.as_str()).filter(|r| !r.is_empty());
                approve(store, &profile, accepted)
                    .await
                    .map_err(Refusal::from)?;
                ensure!(
                    !jobs
                        .values()
                        .any(|j| j.active() && conflicts(&j.profile.spec, spec)),
                    "This listener is already active. Stop it before starting another."
                );
                if matches!(spec.kind, NetworkKind::Local | NetworkKind::Dynamic) {
                    std::net::TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, spec.listen_port))
                        .map_err(|e| anyhow!(forward::bind_failure(&e, spec.listen_port)))?;
                }
                jobs.insert(id, Job::launch(profile, store.clone(), self.engine.clone()));
            }
            Action::Stop { id, revision } => {
                let job = jobs
                    .get_mut(&id)
                    .filter(|j| j.profile.revision == revision)
                    .ok_or_else(|| anyhow!("Connection changed. Refresh to see its status."))?;
                job.stop();
            }
            // Everything else was done before the lock.
            _ => (),
        }

        let rs_termix_core::NetworkProfiles {
            mut profiles,
            unreadable,
        } = store.list_network_profiles().await?;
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
        if let Some(active) = self.supervisor.active_profile()
            && !profiles.iter().any(|p| p.id == active.id)
        {
            profiles.push(active);
        }
        let mut rows = Vec::with_capacity(profiles.len());
        let logins = store.vpn_logins().await?;
        let options = store.vpn_options().await?;
        let kinds = store.vpn_material_kinds().await?;
        for profile in profiles {
            let spec = &profile.spec;
            spec.validate()?;
            let id = &profile.id;
            let mut row = Row {
                saved_password: logins.get(id).is_some_and(|m| m.has_password),
                saved_pins: logins.get(id).map_or(0, |m| m.pin_count),
                review: review(spec, options.get(id)),
                state: "stopped".into(),
                detail: description(spec),
                can_start: false,
                running: false,
                certificate: None,
                traffic: None,
                code: None,
                host_key: None,
                vpn: None,
                options: None,
                saved_passphrase: false,
                missing: vec![],
                profile: profile.clone(),
            };
            if spec.kind.is_vpn() {
                let options = options.get(id).cloned().unwrap_or_default();
                row.options = Some(RowOptions {
                    reconnect: options.reconnect,
                    on_launch: options.on_launch,
                });
                row.missing = missing(spec, kinds.get(id));
                row.saved_passphrase =
                    kinds.contains_key(id) && store.vpn_passphrase(id).await?.is_some();
                let blocked = match spec.kind {
                    NetworkKind::Openvpn => setup.openvpn,
                    _ => (!vpn_available).then_some(vpn_note),
                };
                self.vpn_row(&mut row, blocked);
                rows.push(row);
                continue;
            }
            let job = jobs
                .get(id)
                .filter(|j| j.profile.revision == profile.revision);
            let state = job.map_or(Status::Stopped, Job::status);
            row.running = state.active();
            let blocked = if !self.tunnels_enabled {
                Some("Start serve with --enable-terminal to enable SSH tunnels.")
            } else if !row.running && !current_host(store, spec).await? {
                Some("SSH destination changed. Edit the profile and select a saved host.")
            } else {
                None
            };
            let (state, detail) = match state {
                _ if row.running && job.is_some_and(|j| j.stop.is_none()) => {
                    ("stopping", description(spec))
                }
                Status::Stopped => (
                    "stopped",
                    blocked
                        .map(str::to_owned)
                        .unwrap_or_else(|| description(spec)),
                ),
                // Only a VPN asks about a certificate.
                Status::Starting | Status::Verify(_) => ("starting", description(spec)),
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
                    row.code = Some(error.code());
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
                    row.code = Some(error.code());
                    row.host_key = crate::ssh::http::host_key(&error);
                    ("failed", error.message().to_owned())
                }
            };
            row.state = state.into();
            row.detail = detail;
            row.can_start = !row.running && blocked.is_none();
            row.traffic = job.and_then(|j| j.traffic.view());
            rows.push(row);
        }
        Ok(Listing {
            rows,
            vpn_available,
            vpn_password_available,
            vpn_os_login: vpn_available && cfg!(target_os = "linux"),
            keyring_label: vpn::KEYRING_LABEL,
            keyring_available,
            tunnels_enabled: self.tunnels_enabled,
            vpn_note: vpn_note.into(),
            unreadable,
            desktop_sign_in: self.vpn_enabled && vpn::system_sign_in_available(),
            setup,
        })
    }

    /// The status of a VPN, and the same in the fields that the old front ends read.
    fn vpn_row(&self, row: &mut Row, blocked: Option<&'static str>) {
        let spec = &row.profile.spec;
        let status = self.supervisor.status(&row.profile.id);
        let status = status.unwrap_or_else(|| VpnStatus::off(&row.profile.id, &spec.name));
        let message = status.error.as_ref().map(|e| e.message.clone());
        row.running = status.active();
        if row.running {
            let question = self.supervisor.question().lock();
            let question = question.unwrap_or_else(|e| e.into_inner());
            row.certificate = question.as_ref().map(|(c, _)| c.clone());
        }
        row.state = match status.stage {
            _ if row.certificate.is_some() => "verify",
            Stage::Off => "stopped",
            Stage::Connected => "running",
            Stage::Reconnecting => "reconnecting",
            Stage::Disconnecting => "stopping",
            // The button of this state would open the sign-in of the desktop.
            Stage::NeedsSignIn if spec.kind == NetworkKind::Openvpn => "needs-login",
            Stage::NeedsSignIn | Stage::Failed => "failed",
            _ => "starting",
        }
        .into();
        let text = match status.stage {
            Stage::Off => blocked.map(str::to_owned),
            Stage::Connected => status.notice.as_ref().map(|n| n.to_string()),
            Stage::NeedsSignIn | Stage::Failed | Stage::Reconnecting => message,
            _ => None,
        };
        if let Some(text) = text {
            row.detail = text;
        }
        row.can_start = !row.running && blocked.is_none();
        row.vpn = Some(status);
    }
}

/// Fill an empty name of a VPN.
async fn name_vpn(store: &Store, id: Option<&str>, spec: &mut NetworkSpec) -> Result<()> {
    if spec.kind.is_vpn() && spec.name.trim().is_empty() {
        let profiles = store.list_network_profiles().await?.profiles;
        let others = profiles.iter().filter(|p| Some(p.id.as_str()) != id);
        let names: Vec<_> = others.map(|p| p.spec.name.as_str()).collect();
        vpn::default_name(spec, &names);
    }
    Ok(())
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
    // The body can hold passwords and keys.
    drop(body);
    let action = match action {
        Action::ImportVpn(file) => {
            // Up to 256 KiB of text that somebody else wrote.
            let read = tokio::task::spawn_blocking(move || file.preview()).await;
            return match read {
                Ok(Ok(imported)) => Json(imported).into_response(),
                Ok(Err(e)) => error(StatusCode::BAD_REQUEST, e.to_string()),
                Err(_) => error(StatusCode::INTERNAL_SERVER_ERROR, "Could not read the file"),
            };
        }
        action => action,
    };
    match app.network.apply(&app.store, action).await {
        Ok(listing) => Json(listing).into_response(),
        Err(e) => failed(&e),
    }
}

fn failed(e: &anyhow::Error) -> Response {
    match e.downcast_ref::<Refusal>() {
        Some(refusal) => refused(refusal),
        None => error(StatusCode::BAD_REQUEST, e.to_string()),
    }
}

fn refused(refusal: &Refusal) -> Response {
    let mut body = serde_json::json!({ "error": refusal.to_string() });
    let status = match &refusal.reason {
        ConnectRefusal::VpnActive { id, name } => {
            body["code"] = "vpn-active".into();
            body["id"] = id.as_str().into();
            body["name"] = name.as_str().into();
            StatusCode::CONFLICT
        }
        ConnectRefusal::ReviewNeeded { review } => {
            body["code"] = "review-needed".into();
            body["review"] = review.as_str().into();
            StatusCode::CONFLICT
        }
        ConnectRefusal::Unavailable(vpn::setup::DISABLED) => StatusCode::FORBIDDEN,
        _ => StatusCode::BAD_REQUEST,
    };
    if let Some(id) = &refusal.saved {
        body["saved"] = id.as_str().into();
    }
    (status, Json(body)).into_response()
}

#[cfg(test)]
pub(crate) mod testing {
    use sqlx::{Connection, SqliteConnection, sqlite::SqliteConnectOptions};
    use std::path::Path;

    async fn open(db: &Path) -> SqliteConnection {
        let options = SqliteConnectOptions::new().filename(db);
        SqliteConnection::connect_with(&options).await.unwrap()
    }
    /// Profiles as a newer version could have saved them.
    pub(crate) async fn add_unreadable(db: &Path, count: usize) {
        let mut db = open(db).await;
        for i in 0..count {
            sqlx::query("INSERT INTO network_profiles(id,revision,name,spec) VALUES (?,'r',?,?)")
                .bind(format!("future-{i}"))
                .bind(format!("Future {i}"))
                .bind(r#"{"name":"Future","kind":"synthetic-future"}"#)
                .execute(&mut db)
                .await
                .unwrap();
        }
        db.close().await.unwrap();
    }
    pub(crate) async fn remove_unreadable(db: &Path) {
        let mut db = open(db).await;
        sqlx::query("DELETE FROM network_profiles WHERE id LIKE 'future-%'")
            .execute(&mut db)
            .await
            .unwrap();
        db.close().await.unwrap();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn a_profile_of_a_newer_version_is_counted_and_kept() {
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("test.db");
        let store = Store::open(&db).await.unwrap();
        let manager = Manager::new(&db, true, true);
        let spec: NetworkSpec = serde_json::from_value(serde_json::json!({
            "name": "Office", "kind": "openconnect", "gateway": "vpn.invalid",
            "protocol": "anyconnect"
        }))
        .unwrap();
        let save = |profile: Option<&NetworkProfile>, name: &str| Action::Save {
            id: profile.map(|p| p.id.clone()),
            revision: profile.map(|p| p.revision.clone()),
            spec: NetworkSpec {
                name: name.into(),
                ..spec.clone()
            },
        };
        let first = manager.apply(&store, save(None, "Office")).await.unwrap();
        assert_eq!((first.rows.len(), first.unreadable), (1, 0));
        testing::add_unreadable(&db, 1).await;
        let listed = manager.apply(&store, Action::List).await.unwrap();
        assert_eq!((listed.rows.len(), listed.unreadable), (1, 1));
        let renamed = save(Some(&listed.rows[0].profile), "Renamed");
        let saved = manager.apply(&store, renamed).await.unwrap();
        assert_eq!((saved.rows.len(), saved.unreadable), (1, 1));
        assert_eq!(saved.rows[0].profile.spec.name, "Renamed");
        assert_eq!(serde_json::to_value(&saved).unwrap()["unreadable"], 1);
    }

    #[tokio::test]
    async fn openvpn_profiles_are_listed_with_their_state() {
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("test.db");
        let store = Store::open(&db).await.unwrap();
        let manager = Manager::new(&db, true, true);
        let spec: NetworkSpec = serde_json::from_value(serde_json::json!({
            "name": "Office", "kind": "openvpn", "username": "tester",
            "openvpn": {
                "remotes": [
                    {"host": "vpn.invalid", "port": 1194, "proto": "udp"},
                    {"host": "2001:db8::1", "port": 443, "proto": "tcp"}
                ],
                "needs": ["ca"], "password": true, "routing": "all",
                "options": {"remote-cert-tls": "server"}
            }
        }))
        .unwrap();
        let save = Action::Save {
            id: None,
            revision: None,
            spec,
        };
        let listing = manager.apply(&store, save).await.unwrap();
        assert_eq!(listing.unreadable, 0);
        let row = &listing.rows[0];
        assert!(!row.running);
        // Depends on the computer, but not on the kind of the profile.
        let setup = manager.supervisor.setup().await.openvpn;
        assert_eq!(row.can_start, setup.is_none());
        if let Some(text) = setup {
            assert_eq!(row.detail, text);
        }
        assert!(
            row.review
                .starts_with("OpenVPN · vpn.invalid:1194, [2001:db8::1]:443 as tester on")
        );
        assert_eq!(row.missing, ["ca"]);
        let json = serde_json::to_value(&listing).unwrap();
        let json = &json["rows"][0];
        assert_eq!(json["vpn"]["stage"], "off");
        let options = serde_json::json!({"reconnect": true, "onLaunch": false});
        assert_eq!(json["options"], options);
        // Stopping what does not run is no error.
        manager.vpn_disconnect(&row.profile.id).await.unwrap();
        assert!(manager.vpn_status().borrow().is_none());
    }

    const CERTIFICATE: &str = "-----BEGIN CERTIFICATE-----\nMAA=\n-----END CERTIFICATE-----\n";
    const KEY: &str = include_str!("ssh/testdata/pkcs8_rsa_encrypted");
    fn parse(json: serde_json::Value) -> Action {
        serde_json::from_value(json).ok().unwrap()
    }
    fn encoded(data: &str) -> String {
        use base64::{Engine as _, engine::general_purpose::STANDARD};
        STANDARD.encode(data)
    }
    async fn lab(vpn: bool) -> (tempfile::TempDir, Store, Manager) {
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("test.db");
        let store = Store::open(&db).await.unwrap();
        let manager = Manager::new(&db, true, vpn);
        (dir, store, manager)
    }
    async fn reply(response: Response) -> (StatusCode, serde_json::Value) {
        let status = response.status();
        let body = axum::body::to_bytes(response.into_body(), 1 << 20).await;
        (status, serde_json::from_slice(&body.unwrap()).unwrap())
    }

    #[tokio::test]
    async fn without_the_flag_everything_that_acts_is_forbidden_and_saving_is_not() {
        let (_dir, store, manager) = lab(false).await;
        let spec = serde_json::json!({
            "name": "", "kind": "openconnect", "gateway": "https://vpn.invalid:8443/x",
            "protocol": "gp", "username": "tester"
        });
        let save = serde_json::json!({"action": "saveVpn", "spec": spec, "remember": false,
            "connect": false});
        let listing = manager.apply(&store, parse(save.clone())).await.unwrap();
        let profile = &listing.rows[0].profile;
        assert_eq!(profile.spec.name, "vpn.invalid");
        assert_eq!(listing.setup.openvpn, Some(vpn::setup::DISABLED));
        assert!(!listing.desktop_sign_in);
        let (id, revision) = (&profile.id, &profile.revision);
        let file = serde_json::json!({"file": {"name": "a.ovpn", "text": "remote a"}});
        let mut requests = vec![
            serde_json::json!({"action": "connect", "id": id, "revision": revision}),
            serde_json::json!({"action": "connect", "id": id, "revision": revision,
                "password": "planted"}),
            serde_json::json!({"action": "desktopSignIn", "id": id, "revision": revision}),
            serde_json::json!({"action": "vpnOptions", "id": id, "reconnect": true,
                "onLaunch": true}),
            serde_json::json!({"action": "addVpnFile", "id": id, "revision": revision,
                "import": file}),
        ];
        for (field, value) in [
            ("connect", serde_json::json!(true)),
            ("remember", true.into()),
            ("password", "planted".into()),
            ("passphrase", "planted".into()),
        ] {
            let mut request = save.clone();
            request[field] = value;
            requests.push(request);
        }
        for request in requests {
            let error = manager.apply(&store, parse(request.clone())).await.err();
            let (status, body) = reply(failed(&error.unwrap())).await;
            assert_eq!(status, StatusCode::FORBIDDEN, "{request}");
            assert_eq!(body["error"], vpn::setup::DISABLED);
        }
        let listing = manager.apply(&store, Action::List).await.unwrap();
        assert_eq!(listing.rows.len(), 1);
        for quiet in [
            serde_json::json!({"action": "disconnect", "id": id}),
            serde_json::json!({"action": "forgetVpnLogin", "id": id}),
            serde_json::json!({"action": "refresh"}),
        ] {
            manager.apply(&store, parse(quiet)).await.unwrap();
        }
    }

    #[tokio::test]
    async fn refusals_have_codes_and_say_what_was_saved() {
        let review = ConnectRefusal::ReviewNeeded { review: "R".into() };
        let (status, body) = reply(failed(&Refusal::from(review).into())).await;
        assert_eq!(status, StatusCode::CONFLICT);
        assert_eq!(
            (&body["code"], &body["review"]),
            (&"review-needed".into(), &"R".into())
        );
        let active = Refusal {
            reason: ConnectRefusal::VpnActive {
                id: "1".into(),
                name: "Office".into(),
            },
            saved: Some("2".into()),
        };
        let (status, body) = reply(failed(&active.into())).await;
        assert_eq!(status, StatusCode::CONFLICT);
        assert_eq!(body["code"], "vpn-active");
        assert_eq!(
            (&body["id"], &body["name"]),
            (&"1".into(), &"Office".into())
        );
        assert_eq!(body["saved"], "2");
        let text = body["error"].as_str().unwrap();
        assert!(text.starts_with("The VPN was saved"));
        let missing = ConnectRefusal::Unavailable(vpn::setup::NOT_INSTALLED);
        let (status, _) = reply(failed(&Refusal::from(missing).into())).await;
        assert_eq!(status, StatusCode::BAD_REQUEST);
    }

    #[tokio::test]
    async fn an_imported_file_is_reviewed_saved_and_added_on_another_device() {
        let (_dir, store, manager) = lab(true).await;
        let text = format!(
            "client\ndev tun\nremote vpn.invalid 1194 udp\nauth-user-pass\n<ca>\n{CERTIFICATE}</ca>\n<cert>\n{CERTIFICATE}</cert>\n<key>\n{KEY}</key>\n"
        );
        let import = serde_json::json!({"file": {"name": "Office.ovpn", "text": text}});
        let file: Import = serde_json::from_value(import.clone()).ok().unwrap();
        let seen = serde_json::to_value(file.preview().unwrap()).unwrap();
        assert_eq!(seen["hasPassword"], false);
        assert_eq!(seen["review"]["servers"].as_array().unwrap().len(), 1);
        assert!(!seen.to_string().contains("BEGIN"));

        let mut chosen = seen["openvpn"].clone();
        chosen["routing"] = "vpn-only".into();
        // Only the routing and the server check count.
        chosen["remotes"][0]["host"] = "attacker.invalid".into();
        let spec = serde_json::json!({"name": "", "kind": "openvpn", "username": "tester",
            "openvpn": chosen});
        let save = |extra: serde_json::Value| {
            let mut json = serde_json::json!({"action": "saveVpn", "spec": spec,
                "import": import, "remember": false, "connect": false});
            for (key, value) in extra.as_object().unwrap() {
                json[key] = value.clone();
            }
            parse(json)
        };
        // Before anything is stored.
        let wrong = save(serde_json::json!({"passphrase": "wrong"}));
        let error = manager.apply(&store, wrong).await.err().unwrap();
        assert_eq!(error.downcast_ref(), Some(&VpnError::PassphraseWrong));
        let stored = store.list_network_profiles().await.unwrap();
        assert!(stored.profiles.is_empty());

        let right = serde_json::json!({"passphrase": "synthetic", "remember": true,
            "password": "planted"});
        let right = save(right);
        let listing = manager.apply(&store, right).await.unwrap();
        let row = &listing.rows[0];
        let openvpn = row.profile.spec.openvpn.as_ref().unwrap();
        assert_eq!(openvpn.remotes[0].host, "vpn.invalid");
        assert_eq!(openvpn.routing, rs_termix_core::openvpn::Routing::VpnOnly);
        assert!(openvpn.checks_server() && row.missing.is_empty());
        assert!(row.saved_password && row.saved_passphrase);
        let json = serde_json::to_string(&listing).unwrap();
        assert!(!json.contains("planted") && !json.contains("BEGIN"));

        // Forgetting keeps the profile and its keys.
        let id = row.profile.id.clone();
        let forget = Action::ForgetVpnLogin { id: id.clone() };
        let listing = manager.apply(&store, forget).await.unwrap();
        let row = &listing.rows[0];
        assert!(!row.saved_password && !row.saved_passphrase && row.missing.is_empty());

        // On a second device the profile exists without its files.
        let (_dir, store, manager) = lab(true).await;
        let profile = store
            .save_network_profile(None, row.profile.spec.clone())
            .await
            .unwrap();
        let add = |import: serde_json::Value| {
            parse(serde_json::json!({"action": "addVpnFile", "id": profile.id,
                "revision": profile.revision, "import": import}))
        };
        let listing = manager.apply(&store, Action::List).await.unwrap();
        assert_eq!(listing.rows[0].missing, ["ca", "cert", "key"]);
        let other = text.replace("vpn.invalid", "other.invalid");
        let other = serde_json::json!({"file": {"name": "a.ovpn", "text": other}});
        let error = manager.apply(&store, add(other)).await.err().unwrap();
        assert!(error.to_string().contains("another VPN"), "{error}");
        let listing = manager.apply(&store, add(import)).await.unwrap();
        assert!(listing.rows[0].missing.is_empty());
        assert_eq!(listing.rows[0].profile, profile);
    }

    #[tokio::test]
    async fn a_client_certificate_is_split_kept_and_removed() {
        let (_dir, store, manager) = lab(true).await;
        let spec = serde_json::json!({"name": "", "kind": "openconnect",
            "gateway": "vpn.invalid", "protocol": "anyconnect", "username": "tester"});
        let request = |row: Option<&Row>, extra: serde_json::Value| {
            let mut json = serde_json::json!({"action": "saveVpn", "spec": spec,
                "remember": false, "connect": false});
            if let Some(row) = row {
                json["id"] = row.profile.id.as_str().into();
                json["revision"] = row.profile.revision.as_str().into();
                json["spec"]["name"] = row.profile.spec.name.as_str().into();
            }
            for (key, value) in extra.as_object().unwrap() {
                json[key] = value.clone();
            }
            parse(json)
        };
        let files = |data: &[&str]| {
            let files: Vec<_> = data
                .iter()
                .map(|data| serde_json::json!({"name": "a.pem", "data": encoded(data)}))
                .collect();
            serde_json::json!({"certificate": {"files": files}})
        };
        for incomplete in [&[CERTIFICATE][..], &[KEY], &["text"], &[]] {
            let request = request(None, files(incomplete));
            assert!(manager.apply(&store, request).await.is_err());
        }
        let both = format!("comment\n{CERTIFICATE}{KEY}");
        let first = request(None, files(&[&both]));
        let listing = manager.apply(&store, first).await.unwrap();
        let row = &listing.rows[0];
        assert_eq!(row.profile.spec.needs, ["cert", "key"]);
        assert!(row.missing.is_empty());
        // Default names do not collide.
        for name in ["vpn.invalid (tester)", "vpn.invalid 2"] {
            let next = request(None, files(&[CERTIFICATE, KEY]));
            let listing = manager.apply(&store, next).await.unwrap();
            let mut names = listing.rows.iter().map(|r| &r.profile.spec.name);
            assert!(names.any(|n| n == name), "{name}");
        }
        // An edit that says nothing about the certificate keeps it.
        let edit = request(Some(row), serde_json::json!({}));
        let listing = manager.apply(&store, edit).await.unwrap();
        let find = |listing: &Listing| {
            let mut rows = listing.rows.iter();
            rows.find(|r| r.profile.id == row.profile.id)
                .unwrap()
                .clone()
        };
        assert_eq!(find(&listing).profile.spec.needs, ["cert", "key"]);
        let remove = serde_json::json!({"removeCertificate": true});
        let remove = request(Some(&find(&listing)), remove);
        let listing = manager.apply(&store, remove).await.unwrap();
        assert!(find(&listing).profile.spec.needs.is_empty());
        assert!(store.vpn_material(&row.profile.id).await.unwrap().is_none());
    }
}
