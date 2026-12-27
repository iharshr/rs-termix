//! On-demand access to a local Docker CLI or the one on a trusted SSH server.
//! The browser has a separate permission because Docker can control its host.
mod backup;
mod compose;
mod containers;
mod discovery;
mod engine;
#[cfg(all(test, unix))]
mod engine_tests;
mod exec;
mod failure;
mod guard;
mod images;
mod inspect;
mod jobs;
mod listing;
mod logline;
mod logs;
#[cfg(all(test, unix))]
mod manage_tests;
mod networks;
mod project;
mod prune;
mod resolve;
mod sample;
mod select;
mod space;
mod stack;
mod stats;
mod values;
mod volume;

#[cfg(not(feature = "desktop"))]
use self::project::StackVerb;
use self::{
    jobs::{Ended, Jobs, Object, Refusal, Spec, Stopped},
    listing::{ContainerRow, ImageRow, NetworkRow, VolumeRow},
    prune::{Cleanup, GroupKind},
    resolve::{Env, Found, Selected},
    select::{DockerEngine, EngineInfo, Flavor},
    values::{
        ComposeFile, ContainerId, Driver, NetworkId, NewName, ProjectName, Subnet, VolumeName,
    },
};
// For the desktop's pages.
#[cfg(feature = "desktop")]
pub(crate) use self::{exec::ExecRequest, logline::Source, logs::LogsRequest, project::StackVerb};
use super::{App, Bytes, IntoResponse, Json, Response, State, StatusCode, error};
use crate::busy::Busy;
use crate::ssh::{self, Engine, EngineChoice, Interaction, Lease, Purpose, SshError};
use anyhow::{Context, Result, bail, ensure};
use axum::{Router, extract::DefaultBodyLimit, routing::post};
use rs_termix_core::{Endpoint, Store};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    collections::HashMap,
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};
use tokio::{sync::Semaphore, time::timeout};
use uuid::Uuid;

#[derive(Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Request {
    pub host: Option<Endpoint>,
    pub op: Op,
    pub ticket: Option<String>,
}

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "action", rename_all = "lowercase", deny_unknown_fields)]
pub enum Op {
    List,
    Compose,
    Volumes,
    Deploy {
        id: String,
        file: String,
        local: bool,
        remote: bool,
    },
    Rollback {
        id: String,
        file: String,
    },
    VolumeBackup {
        name: String,
        local: bool,
        remote: bool,
        live: bool,
    },
    VolumeRestore {
        file: String,
        remote: bool,
        name: String,
    },
    Backups,
    Logs {
        id: String,
    },
    Diagnose {
        id: String,
    },
    Pull {
        image: String,
    },
    Start {
        id: String,
    },
    Stop {
        id: String,
    },
    Restart {
        id: String,
    },
    Backup {
        id: String,
        local: bool,
        remote: bool,
    },
    Update {
        id: String,
        image: String,
        local: bool,
        remote: bool,
    },
    Restore {
        file: String,
        remote: bool,
    },
    Status {
        job: String,
    },
    Cancel {
        job: String,
    },
    /// The engine in use and the others that can be chosen.
    Engines,
    Use {
        engine: DockerEngine,
    },
    /// The running and recent jobs of a target.
    Jobs,
    Keepwaiting {
        job: String,
    },
    Containers,
    Images,
    Networks,
    /// One container in detail. `reveal` shows the masked values.
    Inspect {
        id: String,
        #[serde(default)]
        reveal: bool,
    },
    Pause {
        id: String,
    },
    Unpause {
        id: String,
    },
    Rename {
        id: String,
        name: String,
    },
    Kill {
        id: String,
    },
    Bulk {
        verb: BulkVerb,
        ids: Vec<String>,
    },
    Networkcreate {
        name: String,
        driver: String,
        #[serde(default)]
        subnet: Option<String>,
        #[serde(default)]
        internal: bool,
    },
    /// Images by ID, volumes by name.
    Remove {
        kind: RemoveKind,
        ids: Vec<String>,
        /// Also stop running containers.
        #[serde(default)]
        force: bool,
        /// Also delete the anonymous volumes of containers.
        #[serde(default)]
        volumes: bool,
        /// The name of a volume, typed to approve its removal.
        #[serde(default)]
        typed: Option<String>,
    },
    /// A whole Compose project. `volumes` also removes them on Down.
    Stack {
        verb: StackVerb,
        project: String,
        #[serde(default)]
        volumes: bool,
    },
    /// Add a project from one Compose file on the target.
    Stackopen {
        path: String,
    },
    Stackforget {
        project: String,
    },
    /// Remove the volume that a failed restore left.
    Partial {
        volume: String,
    },
    Backupdelete {
        file: String,
        remote: bool,
    },
    /// What a clean up could remove.
    Reclaimable,
    Prune {
        groups: Vec<GroupKind>,
        /// The second confirmation, which volumes need.
        #[serde(default)]
        confirm: bool,
    },
}

#[derive(Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum BulkVerb {
    Start,
    Stop,
    Restart,
    Pause,
    Unpause,
}

impl BulkVerb {
    fn word(self) -> &'static str {
        match self {
            Self::Start => "start",
            Self::Stop => "stop",
            Self::Restart => "restart",
            Self::Pause => "pause",
            Self::Unpause => "unpause",
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum RemoveKind {
    Container,
    Image,
    Volume,
    Network,
}

/// At most this many objects in one request.
const BULK: usize = 100;

impl Op {
    /// The action as it was reviewed, without what is typed to approve it.
    fn unconfirmed(&self) -> Self {
        let mut op = self.clone();
        match &mut op {
            Self::Remove { typed, .. } => *typed = None,
            Self::Prune { confirm, .. } => *confirm = false,
            _ => {}
        }
        op
    }

    /// Every value of a request, before anything is signed in to.
    fn check(&self) -> Result<()> {
        let many = |count: usize| {
            ensure!(
                (1..=BULK).contains(&count),
                "Choose between 1 and {BULK} items"
            );
            Ok(())
        };
        match self {
            Self::Start { id }
            | Self::Stop { id }
            | Self::Restart { id }
            | Self::Pause { id }
            | Self::Unpause { id }
            | Self::Kill { id }
            | Self::Inspect { id, .. } => engine::valid_container(id)?,
            Self::Rename { id, name } => {
                engine::valid_container(id)?;
                NewName::parse(name)?;
            }
            Self::Pull { image } => valid_reference(image)?,
            Self::Bulk { ids, .. } => {
                many(ids.len())?;
                ids.iter().try_for_each(|id| engine::valid_container(id))?;
            }
            Self::Networkcreate { name, subnet, .. } => {
                NewName::parse(name)?;
                subnet.as_deref().map(Subnet::parse).transpose()?;
            }
            Self::Remove { kind, ids, .. } => {
                many(ids.len())?;
                for id in ids {
                    match kind {
                        RemoveKind::Container => engine::valid_container(id)?,
                        RemoveKind::Image => {
                            values::ImageId::parse(id)?;
                        }
                        RemoveKind::Network => {
                            NetworkId::parse(id)?;
                        }
                        RemoveKind::Volume => {
                            VolumeName::parse(id)?;
                        }
                    }
                }
                ensure!(
                    *kind != RemoveKind::Volume || ids.len() == 1,
                    "Delete one volume at a time"
                );
            }
            Self::Prune { groups, .. } => {
                ensure!(!groups.is_empty(), "Choose what to clean up");
            }
            Self::Stack {
                verb,
                project,
                volumes,
            } => {
                ProjectName::parse(project)?;
                ensure!(
                    !volumes || *verb == StackVerb::Down,
                    "Only Down can remove volumes"
                );
            }
            Self::Stackforget { project } => {
                ProjectName::parse(project)?;
            }
            Self::Stackopen { path } => {
                ComposeFile::parse(path)?;
            }
            Self::Partial { volume } => {
                VolumeName::parse(volume)?;
            }
            Self::Backupdelete { file, .. } => {
                backup::parts(file)?;
            }
            _ => {}
        }
        Ok(())
    }
}

/// What one click does at once and what is reviewed first.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Risk {
    Read,
    Direct,
    Review,
}

pub(super) fn risk(op: &Op) -> Risk {
    match op {
        Op::List
        | Op::Compose
        | Op::Volumes
        | Op::Backups
        | Op::Logs { .. }
        | Op::Diagnose { .. }
        | Op::Status { .. }
        | Op::Engines
        | Op::Jobs
        | Op::Containers
        | Op::Images
        | Op::Networks
        | Op::Inspect { .. }
        | Op::Reclaimable => Risk::Read,
        Op::Start { .. }
        | Op::Stop { .. }
        | Op::Restart { .. }
        | Op::Pull { .. }
        | Op::Pause { .. }
        | Op::Unpause { .. }
        | Op::Rename { .. }
        | Op::Bulk { .. }
        | Op::Networkcreate { .. }
        | Op::Cancel { .. }
        | Op::Keepwaiting { .. }
        | Op::Use { .. }
        | Op::Stackopen { .. }
        | Op::Stackforget { .. } => Risk::Direct,
        Op::Stack { verb, .. } => match verb {
            StackVerb::Up | StackVerb::Down => Risk::Review,
            _ => Risk::Direct,
        },
        Op::Deploy { .. }
        | Op::Rollback { .. }
        | Op::VolumeBackup { .. }
        | Op::VolumeRestore { .. }
        | Op::Backup { .. }
        | Op::Update { .. }
        | Op::Restore { .. }
        | Op::Kill { .. }
        | Op::Partial { .. }
        | Op::Backupdelete { .. }
        | Op::Remove { .. }
        | Op::Prune { .. } => Risk::Review,
    }
}

/// The reviewed Compose update and the archives were verified with Docker only.
fn docker_only(op: &Op) -> bool {
    matches!(
        op,
        Op::Deploy { .. }
            | Op::Rollback { .. }
            | Op::VolumeBackup { .. }
            | Op::VolumeRestore { .. }
            | Op::Backup { .. }
            | Op::Update { .. }
            | Op::Restore { .. }
    )
}

#[derive(Clone, Default, Serialize)]
pub struct Row {
    pub kind: String,
    pub id: String,
    pub name: String,
    pub image: String,
    pub status: String,
    pub file: String,
    pub recovery: bool,
}

#[derive(Default, Serialize)]
pub struct Reply {
    pub rows: Vec<Row>,
    pub detail: String,
    pub ticket: Option<String>,
    pub job: Option<String>,
    pub running: bool,
    /// Of the SSH engine, if it is why a finished job failed.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub code: Option<&'static str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) engine: Option<EngineInfo>,
    /// The engine is reached over TCP without TLS.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub(crate) unencrypted: bool,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub(crate) engines: Vec<Found>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub(crate) containers: Vec<ContainerRow>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub(crate) jobs: Vec<jobs::View>,
    /// What the job in `job` is doing.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) progress: Option<jobs::Progress>,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub(crate) stalled: bool,
    /// Comes with every ticket.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) review: Option<Review>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub(crate) images: Vec<ImageRow>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub(crate) volumes: Vec<VolumeRow>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub(crate) networks: Vec<NetworkRow>,
    /// That a new network can use.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub(crate) drivers: Vec<Driver>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) inspect: Option<Box<inspect::Inspection>>,
    /// Valid rows of a listing, including those that were cut.
    #[serde(skip_serializing_if = "is_zero")]
    pub(crate) total: usize,
    /// Lines of a listing that could not be used.
    #[serde(skip_serializing_if = "is_zero")]
    pub(crate) skipped: usize,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub(crate) groups: Vec<prune::Group>,
    /// Of several objects, in the order they were tried.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub(crate) results: Vec<jobs::Outcome>,
    /// Compose projects, also those without containers.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub(crate) stacks: Vec<stack::StackRow>,
    /// The project that Open Compose file added.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) project: Option<String>,
    /// Archives, newest first.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub(crate) backups: Vec<backup::BackupRow>,
    /// A volume that a failed restore left behind and that can be removed.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) partial: Option<String>,
}

fn is_zero(count: &usize) -> bool {
    *count == 0
}

#[derive(Clone, Debug, Serialize)]
pub(crate) struct Review {
    /// Of everything that the review shows and binds.
    pub(crate) digest: String,
    pub(crate) lines: Vec<String>,
    pub(crate) warnings: Vec<String>,
}

/// A request that is refused for a reason of its own.
#[derive(Debug)]
pub(super) struct Refused {
    status: StatusCode,
    code: &'static str,
    message: String,
    engines: Vec<resolve::Found>,
}

impl Refused {
    fn new(status: StatusCode, code: &'static str, message: impl Into<String>) -> Self {
        Self {
            status,
            code,
            message: message.into(),
            engines: Vec::new(),
        }
    }

    /// The engine, or its address, cannot be used.
    pub(super) fn engine(message: impl Into<String>) -> Self {
        Self::new(StatusCode::BAD_REQUEST, "unsupported-engine", message)
    }

    /// Keeps the fixed message of an engine check.
    pub(super) fn from_engine(error: anyhow::Error) -> anyhow::Error {
        Self::engine(error.to_string()).into()
    }
}

impl std::fmt::Display for Refused {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message)
    }
}
impl std::error::Error for Refused {}

struct Target {
    host: Option<Endpoint>,
    identity: Option<crate::identity::Identity>,
    /// Set when the built-in engine serves this host. Without it, a remote
    /// command is a system OpenSSH process. Its channels never ask the user:
    /// they open inside operation timeouts.
    lease: Option<Lease>,
    /// What `lease` is signed in to, to sign in again after a lost connection.
    route: Option<(Engine, ssh::Target)>,
    dir: PathBuf,
    env: Env,
    /// Every command names it. See [`Target::resolve`].
    engine: Option<Selected>,
    job: jobs::JobContext,
}

impl Target {
    /// This target on a new connection, if its own is gone. Never asks.
    async fn reconnected(&self) -> Option<Self> {
        self.lease.as_ref()?.closed().borrow().as_ref()?;
        let (engine, destination) = self.route.as_ref()?;
        let lease = engine.connect(destination, Interaction::Silent).await;
        Some(Self {
            host: self.host.clone(),
            identity: None,
            lease: Some(lease.ok()?),
            route: self.route.clone(),
            dir: self.dir.clone(),
            env: self.env.clone(),
            engine: self.engine.clone(),
            job: self.job.clone(),
        })
    }

    /// A target without a connection, on a made-up default engine.
    #[cfg(test)]
    fn test(host: Option<Endpoint>) -> Self {
        Self {
            host,
            identity: None,
            lease: None,
            route: None,
            dir: PathBuf::from("docker-backups"),
            env: Env::default(),
            engine: Some(Selected {
                info: EngineInfo {
                    label: "Docker".into(),
                    flavor: Flavor::Docker,
                    endpoint: "unix:///var/run/docker.sock".into(),
                    version: "29.1.0".into(),
                    rootless: false,
                    compose: None,
                    buildx: None,
                    flags: vec!["--context".into(), "default".into()],
                },
                program: "docker",
                path: Some("/nonexistent/docker".into()),
                unencrypted: false,
                choice: DockerEngine::Auto,
            }),
            job: jobs::JobContext::default(),
        }
    }

    /// A review, under who it acts as and on which engine.
    fn headed(&self, action: &str) -> Result<String> {
        let actor = match &self.host {
            None => "this machine".to_string(),
            Some(h) => format!("{}@{} on port {}", h.username, h.address, h.port),
        };
        let engine = &self.selected()?.info.label;
        Ok(format!("Docker · {actor} · {engine}\n{action}"))
    }

    fn review(&self, op: &Op) -> Result<String> {
        let action = match op {
            Op::VolumeBackup { .. } | Op::VolumeRestore { .. } => volume::review(self, op)?,
            Op::Start { id } | Op::Stop { id } | Op::Restart { id } => {
                engine::valid_container(id)?;
                let verb = match op {
                    Op::Start { .. } => "Start",
                    Op::Stop { .. } => "Stop",
                    _ => "Restart",
                };
                format!("{verb} container {id}")
            }
            Op::Pull { image } => {
                valid_reference(image)?;
                let default = !image.rsplit('/').next().unwrap_or("").contains([':', '@']);
                let suffix = if default { ":latest" } else { "" };
                format!(
                    "Pull {image}{suffix}. This can move an existing tag. Running containers and their data stay unchanged."
                )
            }
            Op::Backup { id, local, remote }
            | Op::Update {
                id, local, remote, ..
            } => {
                ensure!(
                    engine::valid_image(id),
                    "Choose an image by its full SHA-256 ID"
                );
                ensure!(*local || *remote, "Choose a backup destination");
                ensure!(
                    !remote || self.remote(),
                    "A remote copy requires an SSH server"
                );
                let mut places = Vec::new();
                if *local {
                    places.push(format!("this machine ({})", self.dir.display()));
                }
                if *remote {
                    places.push("the SSH server (~/.local/share/rs-termix/docker-backups)".into());
                }
                let mut message = format!(
                    "Save {id} to {}. The archive is unencrypted. It excludes tags, volumes and container writes.",
                    places.join(" and ")
                );
                if let Op::Update { image, .. } = op {
                    valid_reference(image)?;
                    ensure!(
                        !image.contains('@')
                            && image
                                .rsplit('/')
                                .next()
                                .is_some_and(|part| part.contains(':') && !part.ends_with(':')),
                        "Choose a single tagged image"
                    );
                    message.push_str(&format!(
                        "\nAfter verification, pull {image}. Running containers stay unchanged."
                    ));
                }
                message
            }
            Op::Backupdelete { file, remote } => {
                backup::parts(file)?;
                ensure!(
                    !remote || self.remote(),
                    "A remote copy requires an SSH server"
                );
                let place = if *remote {
                    "the SSH server"
                } else {
                    "this machine"
                };
                format!("Delete the archive {file} from {place}. This cannot be undone.")
            }
            Op::Restore { file, remote } => {
                ensure!(
                    backup::valid_name(file),
                    "Choose a valid Docker image backup"
                );
                ensure!(
                    !remote || self.remote(),
                    "A remote copy requires an SSH server"
                );
                let source = if *remote {
                    "SSH server"
                } else {
                    "runtime machine"
                };
                format!(
                    "Verify and load {file} from the {source}. Only load trusted archives. This imports images into the selected engine without starting containers or restoring volumes."
                )
            }
            _ => bail!("Not a Docker modification"),
        };
        self.headed(&action)
    }
}

fn valid_reference(image: &str) -> Result<()> {
    ensure!(
        image.len() <= 512
            && image
                .as_bytes()
                .first()
                .is_some_and(u8::is_ascii_alphanumeric)
            && image
                .bytes()
                .all(|c| c.is_ascii_alphanumeric() || b"._-/:@".contains(&c))
            && !image.contains("//")
            && !image.contains(".."),
        "Enter a Docker image name with an optional tag or digest"
    );
    Ok(())
}

struct Pending {
    created: Instant,
    host: Option<Endpoint>,
    op: Op,
    plan: Option<Plan>,
    /// What was reviewed runs only on the same engine.
    engine: EngineInfo,
}

/// What a review looked at and its approval runs.
enum Plan {
    Compose(Box<compose::Plan>),
    Kill {
        name: String,
    },
    Cleanup(Box<Cleanup>),
    Up(Box<project::Up>),
    Down(Box<project::Down>),
    /// The files of a project whose images are pulled.
    Pull(Box<project::Files>),
    /// What an archive action is warned about.
    Notes(Vec<String>),
}

impl Plan {
    fn confirmed(&self, op: &Op) -> Result<()> {
        let Plan::Cleanup(plan) = self else {
            return Ok(());
        };
        let missing = match op {
            Op::Remove { typed, .. } => plan
                .volume()
                .filter(|name| typed.as_deref() != Some(*name))
                .map(|_| "Type the name of the volume to delete it."),
            Op::Prune { confirm, .. } => (plan.has_volumes() && !confirm)
                .then_some("Confirm that the volumes and their data will be deleted."),
            _ => None,
        };
        match missing {
            Some(message) => {
                Err(Refused::new(StatusCode::CONFLICT, "confirm-required", message).into())
            }
            None => Ok(()),
        }
    }
}

/// A resolved engine of one target, until it is old or its connection ends.
struct Cached {
    host: Option<Endpoint>,
    at: Instant,
    closed: Option<Box<dyn Fn() -> bool + Send + Sync>>,
    engine: Selected,
}

#[derive(Default)]
struct Registry {
    pending: HashMap<String, Pending>,
    jobs: Jobs,
    engines: Vec<Cached>,
}

#[derive(Clone)]
pub struct Manager {
    pub(super) enabled: bool,
    dir: PathBuf,
    registry: Arc<Mutex<Registry>>,
    readers: Arc<Semaphore>,
    engine: Option<Engine>,
    env: Env,
    /// How long a one-click action is waited for before it becomes a job.
    direct: Duration,
    stop: Duration,
}

/// For every review that a person reads.
const REVIEW: Duration = Duration::from_secs(600);
const RESOLVED: Duration = Duration::from_secs(60);
const UNKNOWN: &str =
    "Check the engine and backup list before retrying. The remote operation may have completed.";

impl Manager {
    pub fn new(db_path: &Path, enabled: bool) -> Self {
        Self {
            enabled,
            dir: db_path.with_file_name("docker-backups"),
            registry: Arc::default(),
            readers: Arc::new(Semaphore::new(8)),
            engine: None,
            env: Env::process(),
            direct: Duration::from_secs(10),
            stop: jobs::STOP_WAIT,
        }
    }

    /// The jobs that change something, for the question before the app closes.
    #[cfg_attr(not(feature = "desktop"), allow(dead_code))]
    pub(crate) fn busy(&self) -> Vec<Busy> {
        let nouns = self.registry.lock().unwrap().jobs.busy();
        nouns
            .into_iter()
            .map(|label| Busy {
                kind: "docker",
                label: label.into(),
            })
            .collect()
    }

    /// A job that changes something and runs until the sender is used or dropped.
    #[cfg(all(test, feature = "desktop"))]
    pub(crate) fn hold_job(&self) -> tokio::sync::oneshot::Sender<()> {
        let (release, held) = tokio::sync::oneshot::channel::<()>();
        let spec = jobs::Spec {
            host: None,
            engine: "test".into(),
            object: jobs::Object::Images,
            label: "Pull held".into(),
            busy: "a Docker image pull",
            watched: false,
        };
        let jobs = &mut self.registry.lock().unwrap().jobs;
        let started = jobs.start(spec, self.stop, move |_| async move {
            let _ = held.await;
            jobs::Ended::stopped("released".into())
        });
        assert!(started.is_ok());
        release
    }

    /// Use the built-in engine for the hosts routed to it. Without this every
    /// remote operation runs through system OpenSSH.
    pub(crate) fn with_engine(mut self, engine: Engine) -> Self {
        self.engine = Some(engine);
        self
    }

    /// Sign in, or prepare the key for system OpenSSH. A sign-in can ask the
    /// user, so call this before starting an operation timeout.
    async fn target(&self, store: &Store, host: Option<Endpoint>) -> Result<Target> {
        let (mut identity, mut lease, mut route) = (None, None, None);
        if let Some(remote) = &host {
            let builtin = match &self.engine {
                Some(engine) => {
                    let destination = ssh::Target::saved(remote)?;
                    (engine.route(&destination).await? == EngineChoice::Builtin)
                        .then_some((engine, destination))
                }
                None => None,
            };
            match builtin {
                Some((engine, destination)) => {
                    let connected = engine
                        .connect(&destination, Interaction::Ask(Purpose::Docker))
                        .await
                        .map_err(|e| failure::Failure::from_ssh(e, None))?;
                    // A second lease on the same connection that cannot ask.
                    // An extra connection, when this one has no free session,
                    // would otherwise prompt inside an operation timeout.
                    let silent = engine
                        .connect(&destination, Interaction::Silent)
                        .await
                        .map_err(|e| failure::Failure::from_ssh(e, None))?;
                    drop(connected);
                    lease = Some(silent);
                    route = Some((engine.clone(), destination));
                }
                None => {
                    identity = crate::identity::resolve(store, remote)
                        .await
                        .context("Check the SSH profile and its private key.")?;
                }
            }
        }
        Ok(Target {
            host,
            identity,
            lease,
            route,
            dir: self.dir.clone(),
            env: self.env.clone(),
            engine: None,
            job: jobs::JobContext::default(),
        })
    }

    /// Point the target at its engine: the stored choice, else the account's
    /// own. `fresh` asks again, as an approval does.
    async fn select(&self, store: &Store, target: &mut Target, fresh: bool) -> Result<()> {
        let choice = store
            .docker_engine(target.host.as_ref())
            .await
            .context("Cannot read the chosen Docker engine")?
            .and_then(|stored| serde_json::from_str(&stored).ok())
            .unwrap_or(DockerEngine::Auto);
        if !fresh {
            let mut registry = self.registry.lock().unwrap();
            registry.engines.retain(|c| {
                c.at.elapsed() < RESOLVED && !c.closed.as_ref().is_some_and(|closed| closed())
            });
            let known = registry
                .engines
                .iter()
                .find(|c| c.host == target.host && c.engine.choice == choice);
            if let Some(known) = known {
                target.engine = Some(known.engine.clone());
                return Ok(());
            }
        }
        self.forget(&target.host);
        target.resolve(&choice).await?;
        self.remember(target);
        Ok(())
    }

    fn remember(&self, target: &Target) {
        let Some(engine) = &target.engine else { return };
        let closed = target.lease.as_ref().map(|lease| {
            let closed = lease.closed();
            Box::new(move || closed.borrow().is_some()) as Box<dyn Fn() -> bool + Send + Sync>
        });
        self.forget(&target.host);
        self.registry.lock().unwrap().engines.push(Cached {
            host: target.host.clone(),
            at: Instant::now(),
            closed,
            engine: engine.clone(),
        });
    }

    fn forget(&self, host: &Option<Endpoint>) {
        let mut registry = self.registry.lock().unwrap();
        registry.engines.retain(|c| c.host != *host);
    }

    /// Questions about jobs, which need no connection.
    fn jobs(&self, host: &Option<Endpoint>, op: &Op) -> Result<Reply> {
        let mut registry = self.registry.lock().unwrap();
        let id = match op {
            Op::Status { job } => job,
            Op::Cancel { job } => {
                registry.jobs.cancel(host, job);
                job
            }
            Op::Keepwaiting { job } => {
                registry.jobs.keep_waiting(host, job);
                job
            }
            _ => {
                return Ok(Reply {
                    jobs: registry.jobs.list(host),
                    ..Reply::default()
                });
            }
        };
        let view = registry
            .jobs
            .view(host, id)
            .context("Docker job unavailable for this target")?;
        Ok(Reply {
            running: view.running,
            job: Some(view.id),
            detail: view.detail,
            code: view.code,
            progress: Some(view.progress),
            stalled: view.stalled,
            results: view.results,
            partial: view.partial,
            ..Reply::default()
        })
    }

    /// What a review has to look up before it can be shown.
    async fn plan(&self, target: &Target, store: &Store, op: &Op) -> Result<Option<Plan>> {
        let found = match op {
            Op::Stack {
                verb: StackVerb::Up,
                project,
                ..
            } => Plan::Up(Box::new(project::Up::review(target, store, project).await?)),
            Op::Stack {
                project, volumes, ..
            } => Plan::Down(Box::new(
                project::Down::review(target, store, project, *volumes).await?,
            )),
            Op::Partial { volume } => {
                let engine = &target.selected()?.info.endpoint;
                let token = {
                    let registry = self.registry.lock().unwrap();
                    registry.jobs.left_behind(&target.host, engine, volume)
                };
                let token = token.context(
                    "Only a volume that a failed restore of this run left can be removed here.",
                )?;
                let found = volume::details(target).await?.rows;
                ensure!(
                    found.iter().any(|row| row.name.as_str() == volume
                        && row.restore.as_deref() == Some(token.as_str())),
                    "That volume is not the one the restore created. It is kept."
                );
                let ids = std::slice::from_ref(volume);
                let kind = RemoveKind::Volume;
                Plan::Cleanup(Box::new(
                    Cleanup::remove(target, kind, ids, false, false).await?,
                ))
            }
            Op::Backup { .. }
            | Op::Update { .. }
            | Op::VolumeBackup { .. }
            | Op::VolumeRestore { .. } => Plan::Notes(space::warnings(target, op).await),
            Op::Deploy { .. } | Op::Rollback { .. } => {
                let plan = compose::Plan::new(target, op);
                Plan::Compose(Box::new(
                    timeout(Duration::from_secs(45), plan)
                        .await
                        .context("Compose preview timed out")??,
                ))
            }
            Op::Kill { id } => {
                let rows = containers::all(target).await?.rows;
                let row = rows.into_iter().find(|row| row.id.as_str() == id);
                let row = row.context("No such container on this engine. Refresh the list.")?;
                Plan::Kill { name: row.name }
            }
            Op::Remove {
                kind,
                ids,
                force,
                volumes,
                ..
            } => Plan::Cleanup(Box::new(
                Cleanup::remove(target, *kind, ids, *force, *volumes).await?,
            )),
            Op::Prune { groups, .. } => {
                Plan::Cleanup(Box::new(Cleanup::prune(target, groups).await?))
            }
            _ => return Ok(None),
        };
        Ok(Some(found))
    }

    /// Keep an action until the user confirms it with the returned ticket.
    fn review(&self, target: Target, op: Op, plan: Option<Plan>) -> Result<Reply> {
        let op = op.unconfirmed();
        let mut warnings = Vec::new();
        let mut objects = serde_json::Value::Null;
        let detail = match &plan {
            Some(Plan::Compose(plan)) => plan.review(&target),
            Some(Plan::Kill { name }) => {
                warnings.push("Unsaved data can be lost.".into());
                target.headed(&format!(
                    "Kill {name}? The container stops at once without shutting down cleanly."
                ))?
            }
            Some(Plan::Cleanup(plan)) => {
                warnings.clone_from(&plan.warnings);
                objects = serde_json::to_value(plan)?;
                let mut lines = plan.lines.clone();
                lines.extend(plan.warnings.iter().cloned());
                target.headed(&lines.join("\n"))?
            }
            Some(Plan::Up(plan)) => {
                let (lines, found) = plan.lines();
                warnings = found;
                objects = serde_json::to_value(plan)?;
                target.headed(&lines.join("\n"))?
            }
            Some(Plan::Down(plan)) => {
                warnings.clone_from(&plan.warnings);
                objects = serde_json::to_value(plan)?;
                target.headed(&plan.lines.join("\n"))?
            }
            Some(Plan::Notes(notes)) => {
                warnings.clone_from(notes);
                let mut detail = target.review(&op)?;
                for note in notes {
                    detail.push('\n');
                    detail.push_str(note);
                }
                detail
            }
            Some(Plan::Pull(_)) | None => target.review(&op)?,
        };
        let engine = target.selected()?.info.clone();
        let host = target.host.as_ref().map(|h| {
            (
                h.id.as_str(),
                h.address.as_str(),
                h.port,
                h.username.as_str(),
            )
        });
        // Only what `same_engine` compares. `compose` and `buildx` are filled
        // in later, by the engines request.
        let used = (&engine.endpoint, engine.flavor);
        let bound = serde_json::to_vec(&(&op, host, used, &detail, objects))?;
        let review = Review {
            digest: format!("{:x}", Sha256::digest(bound)),
            lines: detail.lines().map(str::to_owned).collect(),
            warnings,
        };
        let mut registry = self.registry.lock().unwrap();
        registry.pending.retain(|_, p| p.created.elapsed() < REVIEW);
        ensure!(
            registry.pending.len() < 64,
            "Too many pending reviews. Finish or close one first."
        );
        let key = Uuid::new_v4().to_string();
        registry.pending.insert(
            key.clone(),
            Pending {
                created: Instant::now(),
                host: target.host,
                op,
                plan,
                engine,
            },
        );
        Ok(Reply {
            detail,
            ticket: Some(key),
            review: Some(review),
            ..Reply::default()
        })
    }

    /// Use up a ticket. Call this when the confirmation arrives and before
    /// signing in: a question may stay open for longer than the ticket lasts.
    fn approve(&self, host: &Option<Endpoint>, op: &Op, ticket: &str) -> Result<Pending> {
        let mut registry = self.registry.lock().unwrap();
        registry.pending.retain(|_, p| p.created.elapsed() < REVIEW);
        let bound = op.unconfirmed();
        // A missing confirmation leaves the review open.
        if let Some(review) = registry.pending.get(ticket)
            && review.host == *host
            && review.op == bound
            && let Some(plan) = &review.plan
        {
            plan.confirmed(op)?;
        }
        let review = registry.pending.remove(ticket).ok_or_else(|| {
            Refused::new(
                StatusCode::CONFLICT,
                "review-expired",
                "Review expired or already used. Review the action again.",
            )
        })?;
        ensure!(
            review.host == *host && review.op == bound,
            "Target or action changed. Review it again."
        );
        Ok(review)
    }

    /// Run an action as a job.
    fn launch(&self, target: Target, op: Op, plan: Option<Plan>) -> Result<jobs::Started> {
        let spec = spec(&target, &op)?;
        let mut registry = self.registry.lock().unwrap();
        registry
            .jobs
            .start(spec, self.stop, move |context| {
                let mut target = target;
                target.job = context;
                perform(target, op, plan)
            })
            .map_err(|refusal| {
                let message = match refusal {
                    Refusal::Locked(label) => format!(
                        "\"{label}\" is still running on this engine. Wait for it or cancel it."
                    ),
                    Refusal::TooMany => "Too many active Docker jobs".into(),
                };
                Refused::new(StatusCode::CONFLICT, "job-running", message).into()
            })
    }

    /// One click: run now, and hand back a job if it takes longer.
    async fn direct(&self, target: Target, op: Op, plan: Option<Plan>) -> Result<Reply> {
        let jobs::Started { id, mut result } = self.launch(target, op, plan)?;
        let ended = timeout(self.direct, result.wait_for(Option::is_some)).await;
        let ended = match ended {
            Ok(ended) => ended.ok().and_then(|e| e.clone()),
            Err(_) => {
                return Ok(Reply {
                    running: true,
                    job: Some(id),
                    detail: "Docker operation started.".into(),
                    ..Reply::default()
                });
            }
        };
        let ended = ended.context(jobs::INTERNAL)?;
        if let Some(cause) = ended.ssh {
            return Err(cause.into());
        }
        // A stopped bulk action keeps its result for each object.
        if ended.failed && ended.results.is_empty() {
            return Err(match ended.code {
                Some(code) => Refused {
                    status: StatusCode::BAD_REQUEST,
                    code,
                    message: ended.detail,
                    engines: ended.engines,
                }
                .into(),
                None => anyhow::anyhow!(ended.detail),
            });
        }
        Ok(Reply {
            job: Some(id),
            detail: ended.detail,
            containers: ended.rows,
            results: ended.results,
            ..Reply::default()
        })
    }

    pub async fn apply(&self, store: &Store, req: Request) -> Result<Reply> {
        ensure!(
            self.enabled,
            "Start the browser runtime with --enable-docker to use Docker."
        );
        let Request { host, op, ticket } = req;
        let class = risk(&op);
        ensure!(
            ticket.is_none() || class == Risk::Review,
            "Unexpected review ticket"
        );
        if matches!(
            op,
            Op::Status { .. } | Op::Cancel { .. } | Op::Jobs | Op::Keepwaiting { .. }
        ) {
            return self.jobs(&host, &op);
        }
        if let Some(endpoint) = &host {
            let current = store
                .get_host(&endpoint.id)
                .await
                .context("Cannot read SSH profile")?;
            ensure!(
                current.as_ref().map(Endpoint::from).as_ref() == Some(endpoint),
                "SSH profile changed. Select the host again."
            );
        }
        // Refused before any sign-in.
        op.check()?;
        if let Some(ticket) = ticket {
            let approved = self.approve(&host, &op, &ticket)?;
            let mut target = self.target(store, host).await?;
            self.select(store, &mut target, true).await?;
            if !target.selected()?.info.same_engine(&approved.engine) {
                return Err(Refused::new(
                    StatusCode::CONFLICT,
                    "engine-changed",
                    select::ENGINE_CHANGED,
                )
                .into());
            }
            self.keep_project(store, &target, approved.plan.as_ref())
                .await?;
            let jobs::Started { id, .. } = self.launch(target, approved.op, approved.plan)?;
            return Ok(Reply {
                running: true,
                job: Some(id),
                detail: "Docker operation started.".into(),
                ..Reply::default()
            });
        }
        let mut target = self.target(store, host).await?;
        if let Op::Use { engine } = &op {
            return self.choose(store, target, engine).await;
        }
        if op == Op::Engines {
            return self.engines(store, target).await;
        }
        // Listing the archives needs no engine.
        // Deleting one is bound to the engine like every review.
        if op != Op::Backups {
            self.select(store, &mut target, false).await?;
        }
        if docker_only(&op) && target.selected()?.info.flavor == Flavor::Podman {
            return Err(Refused::engine("Not available with Podman.").into());
        }
        match class {
            Risk::Direct => {
                match &op {
                    Op::Stackopen { path } => {
                        let _permit = self.reader().await?;
                        return timeout(
                            Duration::from_secs(45),
                            project::open(&target, store, path),
                        )
                        .await
                        .context("Reading the Compose file timed out")?;
                    }
                    Op::Stackforget { project } => {
                        return project::forget(&target, store, project).await;
                    }
                    _ => {}
                }
                let mut plan = None;
                if let Op::Stack {
                    verb: StackVerb::Pull,
                    project,
                    ..
                } = &op
                {
                    let _permit = self.reader().await?;
                    let files = project::pull_files(&target, store, project).await?;
                    plan = Some(Plan::Pull(Box::new(files)));
                }
                // Refused before a job starts, with the engine's own list.
                if let Op::Networkcreate { driver, .. } = &op {
                    let _permit = self.reader().await?;
                    networks::check_driver(&target, driver).await?;
                }
                self.direct(target, op, plan).await
            }
            Risk::Read => {
                let _permit = self.reader().await?;
                let reply = timeout(Duration::from_secs(35), self.query(&target, store, &op))
                    .await
                    .context("Docker inspection timed out. Check that the engine or SSH server is responding.")?;
                if reply.is_err() {
                    // The engine may have moved or stopped.
                    self.forget(&target.host);
                }
                reply
            }
            Risk::Review => {
                let plan = {
                    let _permit = self.reader().await?;
                    timeout(Duration::from_secs(90), self.plan(&target, store, &op))
                        .await
                        .context("Docker inspection timed out")??
                };
                self.review(target, op, plan)
            }
        }
    }

    /// A read. Compose also lists whole projects, and with Podman only those.
    async fn query(&self, target: &Target, store: &Store, op: &Op) -> Result<Reply> {
        if *op != Op::Compose {
            return target.query(op).await;
        }
        let rows = target.query(op).await;
        // The older rows stand without the projects.
        let stacks = project::list(target, store).await;
        let podman = target.selected()?.info.flavor == Flavor::Podman;
        match (rows, stacks) {
            (Ok(mut reply), stacks) => {
                reply.stacks = stacks.unwrap_or_default();
                Ok(reply)
            }
            (Err(_), Ok(stacks)) if podman => Ok(Reply {
                stacks,
                ..Reply::default()
            }),
            (Err(error), _) => Err(error),
        }
    }

    /// Remember a project before its containers go, or when it comes up.
    async fn keep_project(
        &self,
        store: &Store,
        target: &Target,
        plan: Option<&Plan>,
    ) -> Result<()> {
        let (name, directory, files) = match plan {
            Some(Plan::Up(plan)) => (
                &plan.files.project,
                Some(&plan.files.directory),
                &plan.files.files,
            ),
            Some(Plan::Down(plan)) => (plan.project(), plan.directory.as_ref(), &plan.files),
            _ => return Ok(()),
        };
        let endpoint = &target.selected()?.info.endpoint;
        let host = target.host.as_ref();
        project::remember(store, host, endpoint, name, directory, files).await
    }

    /// A copy of an archive of this machine where the user chose, for the
    /// desktop's "Save archive as". It is checked while it is copied, and
    /// nothing incomplete stays.
    #[cfg_attr(not(feature = "desktop"), allow(dead_code))]
    pub(crate) async fn save_archive_as(&self, file: &str, destination: &Path) -> Result<()> {
        use futures_util::TryStreamExt;
        use tokio::io::AsyncWriteExt;
        let (input, _, digest) = backup::open(&self.dir, file).await?;
        let folder = destination.parent().context("Choose where to save")?;
        let partial = folder.join(format!(".{}.partial", Uuid::new_v4().simple()));
        let copy = async {
            let mut output = tokio::fs::File::create_new(&partial).await?;
            let mut input = std::pin::pin!(backup::checked(input, digest));
            while let Some(chunk) = input.try_next().await? {
                output.write_all(&chunk).await?;
            }
            output.sync_all().await?;
            tokio::fs::rename(&partial, destination).await
        };
        let copied = copy.await;
        if copied.is_err() {
            let _ = tokio::fs::remove_file(&partial).await;
        }
        copied.context("Cannot save the archive")
    }

    async fn reader(&self) -> Result<tokio::sync::SemaphorePermit<'_>> {
        timeout(Duration::from_secs(5), self.readers.acquire())
            .await
            .context("Too many Docker requests")?
            .context("Docker is shutting down")
    }

    /// The engine in use, what it can do, and the others.
    async fn engines(&self, store: &Store, mut target: Target) -> Result<Reply> {
        let _permit = self.reader().await?;
        let mut reply = Reply::default();
        match self.select(store, &mut target, false).await {
            Ok(()) => {
                target.capabilities().await;
                self.remember(&target);
                let engine = target.selected()?;
                reply.engine = Some(engine.info.clone());
                reply.unencrypted = engine.unencrypted;
            }
            Err(error) if ssh_error(&error).is_some() => return Err(error),
            // The list is what helps then.
            Err(error) => reply.detail = error.to_string(),
        }
        reply.engines = target.found().await;
        Ok(reply)
    }

    /// Store an engine that was listed, once it answers.
    async fn choose(
        &self,
        store: &Store,
        mut target: Target,
        choice: &DockerEngine,
    ) -> Result<Reply> {
        let _permit = self.reader().await?;
        let (mut contexts, mut sockets) = (Vec::new(), Vec::new());
        for found in target.found().await {
            match found.choice {
                DockerEngine::Context { name } => contexts.push(values::ContextName::parse(&name)?),
                DockerEngine::Socket { path } => sockets.push(path),
                DockerEngine::Auto => {}
            }
        }
        if !choice.listed(&contexts, &sockets) {
            return Err(
                Refused::engine("That engine is not there any more. Refresh the list.").into(),
            );
        }
        target.resolve(choice).await?;
        let stored = match choice {
            DockerEngine::Auto => None,
            choice => Some(serde_json::to_string(choice)?),
        };
        store
            .set_docker_engine(target.host.as_ref(), stored.as_deref())
            .await
            .context("Cannot save the chosen Docker engine")?;
        self.remember(&target);
        let engine = target.selected()?;
        Ok(Reply {
            detail: format!("Using {}.", engine.info.label),
            engine: Some(engine.info.clone()),
            unencrypted: engine.unencrypted,
            ..Reply::default()
        })
    }
}

/// What a job is called and what it locks.
fn spec(target: &Target, op: &Op) -> Result<Spec> {
    use containers::short;
    let one = |id: &str| Object::Items(vec![id.into()]);
    let (label, busy, object, watched) = match op {
        Op::Start { id } => (
            format!("Start container {}", short(id)),
            "a container start",
            one(id),
            false,
        ),
        Op::Stop { id } => (
            format!("Stop container {}", short(id)),
            "a container stop",
            one(id),
            false,
        ),
        Op::Restart { id } => (
            format!("Restart container {}", short(id)),
            "a container restart",
            one(id),
            false,
        ),
        Op::Pause { id } => (
            format!("Pause container {}", short(id)),
            "a container pause",
            one(id),
            false,
        ),
        Op::Unpause { id } => (
            format!("Unpause container {}", short(id)),
            "a container unpause",
            one(id),
            false,
        ),
        Op::Rename { id, .. } => (
            format!("Rename container {}", short(id)),
            "a container rename",
            one(id),
            false,
        ),
        Op::Kill { id } => (
            format!("Kill container {}", short(id)),
            "a container kill",
            one(id),
            false,
        ),
        Op::Bulk { verb, ids } => (
            format!("Bulk {} of containers ({})", verb.word(), ids.len()),
            "a change to several containers",
            Object::Items(ids.clone()),
            false,
        ),
        Op::Networkcreate { name, .. } => (
            format!("Create network {name}"),
            "a network creation",
            one(name),
            false,
        ),
        Op::Remove { kind, ids, .. } => (
            match ids.len() {
                1 => "Remove 1 item".into(),
                count => format!("Remove {count} items"),
            },
            "a Docker removal",
            match kind {
                RemoveKind::Image => Object::Images,
                _ => Object::Items(ids.clone()),
            },
            false,
        ),
        Op::Stack { verb, project, .. } => (
            format!("{} Compose project {project}", title(verb.word())),
            match verb {
                StackVerb::Start => "a Compose project start",
                StackVerb::Stop => "a Compose project stop",
                StackVerb::Restart => "a Compose project restart",
                StackVerb::Pull => "a Compose image pull",
                StackVerb::Up => "a Compose up",
                StackVerb::Down => "a Compose down",
            },
            Object::Project(project.clone()),
            *verb == StackVerb::Pull,
        ),
        Op::Partial { volume } => (
            format!("Remove partial volume {volume}"),
            "a volume removal",
            one(volume),
            false,
        ),
        Op::Backupdelete { file, .. } => (
            "Delete a backup".into(),
            "a backup removal",
            one(file),
            false,
        ),
        Op::Prune { .. } => (
            "Clean up".into(),
            "a Docker clean up",
            Object::Engine,
            false,
        ),
        Op::Pull { image } => (
            format!("Pull {image}"),
            "a Docker image pull",
            Object::Images,
            true,
        ),
        Op::Backup { id, .. } => (
            format!("Back up image {}", short(id)),
            "a Docker image backup",
            Object::Engine,
            true,
        ),
        Op::Update { image, .. } => (
            format!("Back up and pull {image}"),
            "a Docker image update",
            Object::Engine,
            true,
        ),
        Op::Restore { .. } => (
            "Load an image archive".into(),
            "a Docker image restore",
            Object::Engine,
            true,
        ),
        Op::VolumeBackup { name, .. } => (
            format!("Back up volume {name}"),
            "a volume backup",
            Object::Engine,
            true,
        ),
        Op::VolumeRestore { name, .. } => (
            format!("Restore volume {name}"),
            "a volume restore",
            Object::Engine,
            true,
        ),
        Op::Deploy { .. } => (
            "Update a Compose service".into(),
            "a Compose service update",
            Object::Engine,
            false,
        ),
        Op::Rollback { .. } => (
            "Roll back a Compose service".into(),
            "a Compose rollback",
            Object::Engine,
            false,
        ),
        _ => bail!("Not a Docker modification"),
    };
    let info = &target.selected()?.info;
    Ok(Spec {
        host: target.host.clone(),
        engine: info.endpoint.clone(),
        object,
        label,
        busy,
        watched,
    })
}

fn title(word: &str) -> String {
    let mut chars = word.chars();
    let first = chars.next().map(|c| c.to_ascii_uppercase());
    first.into_iter().chain(chars).collect()
}

/// The work of one job.
async fn perform(target: Target, op: Op, plan: Option<Plan>) -> Ended {
    match plan {
        Some(Plan::Compose(plan)) => return plan.run(&target).await,
        Some(Plan::Cleanup(plan)) => return plan.run(&target).await,
        Some(Plan::Up(plan)) => return plan.run(&target).await,
        Some(Plan::Down(plan)) => return plan.run(&target).await,
        Some(Plan::Kill { .. } | Plan::Pull(_) | Plan::Notes(_)) | None => {}
    }
    let pulled = match plan {
        Some(Plan::Pull(files)) => Some(files),
        _ => None,
    };
    if let Op::Bulk { verb, ids } = &op {
        return containers::bulk(&target, *verb, ids).await;
    }
    let unbounded = matches!(
        op,
        Op::Pull { .. }
            | Op::Backup { .. }
            | Op::Update { .. }
            | Op::Restore { .. }
            | Op::VolumeBackup { .. }
            | Op::VolumeRestore { .. }
            | Op::Stack {
                verb: StackVerb::Pull,
                ..
            }
    );
    let project = match &op {
        Op::Stack { project, .. } => Some(project.clone()),
        _ => None,
    };
    let changed = match &op {
        Op::Start { id }
        | Op::Stop { id }
        | Op::Restart { id }
        | Op::Pause { id }
        | Op::Unpause { id }
        | Op::Rename { id, .. }
        | Op::Kill { id } => ContainerId::parse(id).ok(),
        _ => None,
    };
    let cancelled = format!("Cancelled. {UNKNOWN}");
    let work = async {
        let run = async {
            match &pulled {
                Some(files) => project::pull(&target, files).await,
                None => target.execute(op).await,
            }
        };
        let done = if unbounded {
            Ok(run.await)
        } else {
            timeout(Duration::from_secs(7200), run).await
        };
        match done {
            Ok(Ok(detail)) => Ended::done(format!("Completed. {detail}")),
            Ok(Err(e)) => match e.downcast_ref::<Stopped>() {
                Some(Stopped::Cancelled) => Ended::stopped(cancelled.clone()),
                Some(stopped) => Ended::stopped(stopped.to_string()),
                None => Ended::failed(format!("Failed. {e} {UNKNOWN}"), &e),
            },
            Err(_) => Ended::stopped(format!("Timed out. {UNKNOWN}")),
        }
    };
    let mut ended = jobs::drive(
        &target.job,
        Ended::stopped(cancelled.clone()),
        Ended::stopped(Stopped::Unconfirmed.to_string()),
        work,
    )
    .await;
    if let Some(name) = target.job.take_helper()
        && target.job.cancelled()
    {
        // Ending the CLI leaves its container running.
        let remove = ["container", "rm", "--force", &name];
        let _ = timeout(Duration::from_secs(15), target.read(&remove, false)).await;
    }
    if !ended.failed
        && let Some(id) = changed
    {
        ended.rows = timeout(Duration::from_secs(10), target.container(&id))
            .await
            .ok()
            .flatten()
            .into_iter()
            .collect();
    }
    if let Some(project) = project {
        ended.rows = project::rows(&target, &project).await;
    }
    ended
}

const OFF: &str = "Docker is disabled. Start rs-termix serve --enable-docker to enable it.";

pub(super) fn routes() -> Router<App> {
    Router::new()
        .route(
            "/api/docker",
            post(handle).layer(DefaultBodyLimit::max(16 * 1024)),
        )
        .route(
            "/api/docker/download",
            post(download).layer(DefaultBodyLimit::max(1024)),
        )
        .merge(logs::routes())
        .merge(stats::routes())
        .merge(exec::routes())
}
pub async fn handle(State(app): State<App>, bytes: Bytes) -> Response {
    if !app.docker.enabled {
        return error(StatusCode::FORBIDDEN, OFF);
    }
    let Ok(request) = serde_json::from_slice(&bytes) else {
        return error(StatusCode::BAD_REQUEST, "Invalid Docker request");
    };
    match app.docker.apply(&app.store, request).await {
        Ok(result) => Json(result).into_response(),
        Err(e) => refusal(&e),
    }
}

/// The failure of the built-in SSH engine behind an error of [`Manager::apply`]
/// or of a job, if that is the reason.
pub(crate) fn ssh_error(failed: &anyhow::Error) -> Option<&SshError> {
    failed.downcast_ref::<SshError>().or_else(|| {
        let failure = failed.downcast_ref::<failure::Failure>()?;
        failure.ssh.as_ref()
    })
}

/// An engine failure also carries its code and, for a changed host key, both
/// fingerprints.
fn refusal(failed: &anyhow::Error) -> Response {
    if let Some(cause) = ssh_error(failed) {
        return ssh::http::failure(StatusCode::BAD_REQUEST, cause);
    }
    let (status, code, engines) = if let Some(refused) = failed.downcast_ref::<Refused>() {
        (refused.status, refused.code, refused.engines.clone())
    } else if let Some(failure) = failed.downcast_ref::<failure::Failure>() {
        (
            StatusCode::BAD_REQUEST,
            failure.kind.code(),
            failure.engines.clone(),
        )
    } else {
        return error(StatusCode::BAD_REQUEST, failed.to_string());
    };
    let mut body = serde_json::json!({"error": failed.to_string(), "code": code});
    if !engines.is_empty() {
        body["engines"] = serde_json::json!(engines);
    }
    (status, Json(body)).into_response()
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Download {
    file: String,
    /// Always true: the answer is a one-use link for the browser.
    link: bool,
}
pub async fn download(State(app): State<App>, bytes: Bytes) -> Response {
    if !app.docker.enabled {
        return error(StatusCode::FORBIDDEN, OFF);
    }
    let Ok(Download { file, link: true }) = serde_json::from_slice(&bytes) else {
        return error(StatusCode::BAD_REQUEST, "Invalid download request");
    };
    download_link(&app, file).await
}

/// The ticket route that Files uses too. It sends at once and checks the digest
/// while it does.
async fn download_link(app: &App, file: String) -> Response {
    let length = match backup::open(&app.docker.dir, &file).await {
        Ok((_, length, _)) => length,
        Err(e) => return error(StatusCode::BAD_REQUEST, e.to_string()),
    };
    let busy = || error(StatusCode::TOO_MANY_REQUESTS, "Too many downloads");
    let Some(slot) = app.downloads.slot() else {
        return busy();
    };
    let (dir, name) = (app.docker.dir.clone(), file.clone());
    let download = crate::streams::Download {
        access: crate::streams::Access::Docker,
        name: file,
        content_type: "application/x-tar",
        length: Some(length),
        body: Box::new(move || {
            Box::pin(async move {
                let (input, _, digest) = backup::open(&dir, &name).await?;
                Ok(axum::body::Body::from_stream(backup::checked(
                    input, digest,
                )))
            })
        }),
    };
    match app.downloads.issue(slot, download) {
        Some(ticket) => {
            let url = format!("/api/files/download/{ticket}");
            Json(serde_json::json!({ "url": url })).into_response()
        }
        None => busy(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tests::{app_enabled, call};
    use serde_json::json;

    fn target() -> Target {
        Target::test(None)
    }

    #[test]
    fn previews_reject_unscoped_or_unsafe_parameters() {
        for name in [
            "",
            "--all-tags",
            "demo;id",
            "a/b\nnext",
            "demo:latest --platform",
            "a'$(id)",
            "bad$input",
        ] {
            assert!(valid_reference(name).is_err());
        }
        for image in [
            "redis",
            "localhost:5000/demo/api:v1.0",
            "registry.example/app:stable",
        ] {
            assert!(
                target()
                    .review(&Op::Pull {
                        image: image.into()
                    })
                    .is_ok()
            );
        }
        let id = format!("sha256:{}", "b".repeat(64));
        for (local, remote) in [(false, false), (true, true), (false, true)] {
            assert!(
                target()
                    .review(&Op::Backup {
                        id: id.clone(),
                        local,
                        remote
                    })
                    .is_err()
            );
        }
        assert!(
            target()
                .review(&Op::Update {
                    id,
                    image: "alpine".into(),
                    local: true,
                    remote: false
                })
                .is_err()
        );
    }

    #[test]
    fn confirmation_is_one_use_and_bound_to_action_and_target() {
        let manager = Manager::new(Path::new("unused.sqlite"), true);
        let op = Op::Pull {
            image: "synthetic:stable".into(),
        };
        let review = || {
            let reply = manager.review(target(), op.clone(), None).unwrap();
            reply.ticket.unwrap()
        };
        let ticket = review();
        let changed = Op::Pull {
            image: "changed:tag".into(),
        };
        assert!(manager.approve(&None, &changed, &ticket).is_err());
        assert!(manager.approve(&None, &op, &ticket).is_err());
        let other = Some(Endpoint {
            id: "fixture".into(),
            address: "127.0.0.1".into(),
            username: "demo".into(),
            port: 22,
        });
        assert!(manager.approve(&other, &op, &review()).is_err());
        let ticket = review();
        manager
            .registry
            .lock()
            .unwrap()
            .pending
            .get_mut(&ticket)
            .unwrap()
            .created -= REVIEW;
        assert!(manager.approve(&None, &op, &ticket).is_err());
        let ticket = review();
        assert!(manager.approve(&None, &op, &ticket).is_ok());
        assert!(manager.approve(&None, &op, &ticket).is_err());
    }

    #[test]
    fn a_long_listing_keeps_its_count() {
        let rows: String = (0..5000)
            .map(|n| {
                format!(
                    "[\"{n:064x}\",\"c{n}\",\"demo:v1\",\"running\",\"Up\",\"\",\"2026-12-25 12:28:16 +0000 UTC\",\"\",\"\"]\n"
                )
            })
            .collect();
        let listed = listing::containers(&rows);
        assert_eq!((listed.rows.len(), listed.skipped), (5000, 0));
        let shown = listed.shown();
        assert_eq!((shown.rows.len(), shown.total), (1000, 5000));
    }

    #[test]
    fn only_listed_actions_are_one_click() {
        let image = format!("sha256:{}", "b".repeat(64));
        assert_eq!(risk(&Op::Stop { id: image.clone() }), Risk::Direct);
        assert_eq!(
            risk(&Op::Pull {
                image: "demo".into()
            }),
            Risk::Direct
        );
        let backup = Op::Backup {
            id: image,
            local: true,
            remote: false,
        };
        assert_eq!(risk(&backup), Risk::Review);
        assert_eq!(risk(&Op::Engines), Risk::Read);
    }

    /// A fake CLI on this device, and nothing else on its `PATH`.
    #[cfg(unix)]
    pub(super) struct Local {
        pub(super) lab: crate::ssh::testing::Lab,
        pub(super) home: tempfile::TempDir,
        pub(super) manager: Manager,
    }

    #[cfg(unix)]
    const DOCKER: &str = r#"#!/bin/sh
echo "$*" >>"$HOME/calls"
for last do :; done
case "$*" in
--version) echo "Docker version 29.1.0, build 0";;
"context inspect"*) if [ "$last" = nas ]; then echo "nas plain tcp://nas:2375"
  else IFS= read -r line <"$HOME/context"; echo "$line"; fi;;
"context ls"*) echo '"default"'; echo '"nas"';;
*" version "*) echo '["29.1.0","Engine"]';;
*) exit 9;; esac
"#;

    #[cfg(unix)]
    const PODMAN: &str = r#"#!/bin/sh
echo "$*" >>"$HOME/calls"
case "$*" in
--version) echo "podman version 6.2.1";;
--help) IFS= read -r line <"$HOME/help"; echo "$line";;
"system connection list"*) echo "ssh://demo@nas";;
"info "*) echo '[false,true,"6.2.1","/run/user/1000/podman/podman.sock"]';;
*) exit 9;; esac
"#;

    #[cfg(unix)]
    impl Local {
        pub(super) async fn new(cli: &str, vars: &[(&'static str, &str)]) -> Self {
            let lab = crate::ssh::testing::Lab::new(crate::ssh::testing::options()).await;
            let home = tempfile::tempdir().unwrap();
            let bin = home.path().join("bin");
            std::fs::create_dir(&bin).unwrap();
            super::engine_tests::executable(&bin.join("docker"), cli);
            std::fs::write(
                home.path().join("context"),
                "default plain unix:///var/run/docker.sock\n",
            )
            .unwrap();
            let mut all = vec![
                ("PATH", bin.to_str().unwrap()),
                ("HOME", home.path().to_str().unwrap()),
            ];
            all.extend_from_slice(vars);
            let mut manager = Manager::new(&lab.db(), true);
            manager.env = Env::only(&all);
            Self { lab, home, manager }
        }

        pub(super) async fn apply(&self, op: Op, ticket: Option<String>) -> Result<Reply> {
            let request = Request {
                host: None,
                op,
                ticket,
            };
            self.manager.apply(&self.lab.store, request).await
        }

        pub(super) fn calls(&self) -> String {
            std::fs::read_to_string(self.home.path().join("calls")).unwrap_or_default()
        }
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn the_engine_of_this_device_is_named_on_every_command() {
        let docker = Local::new(DOCKER, &[]).await;
        let reply = docker.apply(Op::Engines, None).await.unwrap();
        let engine = reply.engine.unwrap();
        assert_eq!(engine.flags, ["--context", "default"]);
        assert_eq!((engine.compose, reply.unencrypted), (Some(false), false));
        assert!(docker.calls().contains("--context default version"));
        assert_eq!(reply.engines.len(), 2);

        // Only a listed engine can be chosen, and the choice is kept.
        let gone = DockerEngine::Context {
            name: "other".into(),
        };
        assert!(docker.apply(Op::Use { engine: gone }, None).await.is_err());
        let nas = DockerEngine::Context { name: "nas".into() };
        let used = docker.apply(Op::Use { engine: nas }, None).await.unwrap();
        assert!(used.unencrypted);
        assert_eq!(used.engine.unwrap().flags, ["--context", "nas"]);
        assert_eq!(
            docker.lab.store.docker_engine(None).await.unwrap().unwrap(),
            r#"{"kind":"context","name":"nas"}"#
        );

        let remote = Local::new(DOCKER, &[("DOCKER_HOST", "tcp://build:2375")]).await;
        let engine = remote.apply(Op::Engines, None).await.unwrap().engine;
        assert_eq!(engine.unwrap().flags, ["--host", "tcp://build:2375"]);

        let ssh = Local::new(DOCKER, &[("DOCKER_HOST", "ssh://demo@nas")]).await;
        let error = ssh.apply(Op::List, None).await.err().unwrap();
        assert_eq!(error.to_string(), values::SSH_ENDPOINT);
        assert_eq!(ssh.calls(), "");
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn an_approval_needs_the_reviewed_engine() {
        let docker = Local::new(DOCKER, &[]).await;
        let op = Op::Backup {
            id: format!("sha256:{}", "b".repeat(64)),
            local: true,
            remote: false,
        };
        let review = docker.apply(op.clone(), None).await.unwrap();
        assert_eq!(review.review.unwrap().digest.len(), 64);
        std::fs::write(
            docker.home.path().join("context"),
            "default plain unix:///run/user/1000/docker.sock\n",
        )
        .unwrap();
        let error = docker.apply(op, review.ticket).await.err().unwrap();
        assert_eq!(error.to_string(), select::ENGINE_CHANGED);
        assert_eq!(refusal(&error).status(), StatusCode::CONFLICT);
        assert!(!docker.calls().contains("save"));
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn podman_gets_no_engine_flag_and_no_connection_over_ssh() {
        let podman = Local::new(PODMAN, &[]).await;
        let help = podman.home.path().join("help");
        std::fs::write(&help, "--cgroup-manager string\n").unwrap();
        let engine = podman.apply(Op::Engines, None).await.unwrap().engine;
        let engine = engine.unwrap();
        assert_eq!(engine.flavor, Flavor::Podman);
        assert!(engine.flags.is_empty());
        let op = Op::VolumeBackup {
            name: "data".into(),
            local: true,
            remote: false,
            live: false,
        };
        let error = podman.apply(op, None).await.err().unwrap();
        assert_eq!(error.to_string(), "Not available with Podman.");

        let remote = Local::new(PODMAN, &[]).await;
        std::fs::write(remote.home.path().join("help"), "--url string\n").unwrap();
        let error = remote.apply(Op::List, None).await.err().unwrap();
        assert_eq!(error.to_string(), values::SSH_ENDPOINT);
        assert!(!remote.calls().contains("info"));
    }

    /// The runner with a local process in place of an SSH channel, as the
    /// system engine has it.
    #[cfg(target_os = "linux")]
    #[tokio::test]
    async fn run_cancellable_stops_an_archive_before_it_is_published() {
        use guard::testing::{Bin, shells};
        let bin = Bin::new();
        bin.script("docker", "#!/bin/sh\necho part\nexec sleep 30\n");
        let prefix = values::ArchivePrefix::volume(&values::VolumeName::parse("data").unwrap());
        let token = values::Token::parse(&"c".repeat(32)).unwrap();
        let body = guard::save_archive(&guard::Command::new("docker"), &prefix, &token);
        let mut command = tokio::process::Command::from(bin.command(&shells()[0]));
        command.args(["-c", &body.script()]).kill_on_drop(true);
        let target = Target::test(Some(Endpoint {
            id: "fixture".into(),
            address: "127.0.0.1".into(),
            username: "demo".into(),
            port: 22,
        }));
        let (cancel, cancelled) = tokio::sync::watch::channel(false);
        let folder = bin.path("home/.local/share/rs-termix/docker-backups");
        let mut ignore = |_: &str| {};
        let run = target.run_cancellable(
            engine::Invocation::Local(command),
            "Save failed",
            &cancelled,
            &mut ignore,
        );
        let stop = async {
            while std::fs::read_dir(&folder).map_or(0, |d| d.count()) == 0 {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
            cancel.send(true).unwrap();
        };
        let (ended, ()) = tokio::join!(run, stop);
        assert_eq!(
            ended.unwrap_err().downcast_ref::<Stopped>(),
            Some(&Stopped::Cancelled)
        );
        assert_eq!(std::fs::read_dir(&folder).unwrap().count(), 0);
        assert!(bin.left().is_empty(), "{:?}", bin.left());
    }

    #[tokio::test]
    async fn docker_access_is_separate_from_terminal_permission() {
        let (app, token, path) = app_enabled(true).await;
        for url in ["/api/docker", "/api/docker/download"] {
            let data = json!({"host":null,"op":{"action":"list"}});
            assert_eq!(
                call(&app, "invalid", "POST", url, data.clone()).await.0,
                StatusCode::UNAUTHORIZED
            );
            let (status, reply) = call(&app, &token, "POST", url, data).await;
            assert_eq!(status, StatusCode::FORBIDDEN);
            assert!(reply["error"].as_str().unwrap().contains("--enable-docker"));
        }
        drop(app);
        let _ = std::fs::remove_file(path);
    }
}
