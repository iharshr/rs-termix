//! Explicitly reviewed connections owned by the local runtime, independent of
//! terminal panes. SQLite stores the definitions only, never the active state.
mod ssh;
mod vpn;

use super::{App, Bytes, IntoResponse, Json, Response, State, StatusCode, error};
use anyhow::{Result, anyhow, ensure};
use rs_termix_core::{Endpoint, NetworkKind, NetworkProfile, NetworkSpec, Store};
use serde::{Deserialize, Serialize};
use std::{collections::HashMap, sync::Arc};
use tokio::sync::{Mutex, oneshot, watch};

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
}

#[derive(Clone)]
pub struct Manager {
    tunnels_enabled: bool,
    vpn_enabled: bool,
    registry: Arc<Mutex<Registry>>,
}

#[derive(Default)]
struct Registry {
    jobs: HashMap<String, Job>,
    closing: bool,
}

#[derive(Clone, Copy)]
enum Status {
    Starting,
    Running,
    Stopped,
    Failed(&'static str),
}

struct Job {
    profile: NetworkProfile,
    status: watch::Receiver<Status>,
    stop: Option<oneshot::Sender<()>>,
    task: tokio::task::JoinHandle<()>,
}

type Outcome = Result<(), &'static str>;

impl Job {
    fn launch(profile: NetworkProfile, store: Store) -> Self {
        let spec = profile.spec.clone();
        let (stop, cancel) = oneshot::channel();
        let (tx, status) = watch::channel(Status::Starting);
        let task = tokio::spawn(async move {
            let result = if spec.kind == NetworkKind::Openconnect {
                vpn::run(&spec, &tx, cancel).await
            } else {
                ssh::run(&spec, &tx, cancel, &store).await
            };
            tx.send_replace(match result {
                Ok(()) => Status::Stopped,
                Err(message) => Status::Failed(message),
            });
        });
        Self {
            profile,
            status,
            stop: Some(stop),
            task,
        }
    }

    fn status(&self) -> Status {
        match *self.status.borrow() {
            Status::Starting | Status::Running if self.task.is_finished() => {
                Status::Failed("Worker exited. Check the OS network panel before reconnecting.")
            }
            state => state,
        }
    }

    fn active(&self) -> bool {
        matches!(self.status(), Status::Starting | Status::Running)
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
        NetworkKind::Openconnect => "System routes and DNS may change. Sign in through your OS.",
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
    pub fn new(tunnels_enabled: bool, vpn_enabled: bool) -> Self {
        Self {
            tunnels_enabled,
            vpn_enabled,
            registry: Arc::default(),
        }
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
        // Serialize check + launch with edits and other starts. Workers never
        // take this lock, so a pending connection cannot block cancellation.
        let mut registry = self.registry.lock().await;
        ensure!(!registry.closing, "Runtime is shutting down");
        let jobs = &mut registry.jobs;
        let (vpn_available, vpn_note) = vpn::capability(self.vpn_enabled);
        match action {
            Action::List => {}
            Action::Save { id, revision, spec } => {
                ensure!(
                    id.is_some() == revision.is_some(),
                    "Missing profile revision"
                );
                if let Some(id) = &id {
                    ensure_idle(jobs, id)?;
                }
                let profile = store
                    .save_network_profile(id.as_deref().zip(revision.as_deref()), spec)
                    .await?;
                jobs.remove(&profile.id);
            }
            Action::Remove { id, revision } => {
                ensure_idle(jobs, &id)?;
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
                        .map_err(|_| {
                            anyhow!("Local port unavailable. Choose a different listen port.")
                        })?;
                }
                jobs.insert(id, Job::launch(profile, store.clone()));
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
        for profile in profiles {
            let spec = &profile.spec;
            spec.validate()?;
            let job = jobs
                .get(&profile.id)
                .filter(|j| j.profile.revision == profile.revision);
            let state = job.map_or(Status::Stopped, Job::status);
            let running = matches!(state, Status::Running | Status::Starting);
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
                Status::Running => ("running", description(spec)),
                Status::Failed(reason) => ("failed", reason.to_owned()),
            };
            rows.push(Row {
                review: review(spec),
                profile,
                state: state.into(),
                detail,
                can_start: !running && blocked.is_none(),
                running,
            });
        }
        Ok(Listing {
            rows,
            vpn_available,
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
