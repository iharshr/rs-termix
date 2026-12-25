//! On-demand access to a local Docker CLI or the one on a trusted SSH server.
//! The browser has a separate permission because Docker can control its host.
mod backup;
mod compose;
mod discovery;
mod engine;
#[cfg(all(test, unix))]
mod engine_tests;
mod failure;
mod volume;

use super::{App, Bytes, IntoResponse, Json, Response, State, StatusCode, error, header};
use crate::ssh::{self, Engine, EngineChoice, Interaction, Lease, Purpose, SshError};
use anyhow::{Context, Result, bail, ensure};
use rs_termix_core::{Endpoint, Store};
use serde::{Deserialize, Serialize};
use std::{
    collections::HashMap,
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};
use tokio::{
    io::AsyncReadExt,
    sync::{Semaphore, oneshot, watch},
    time::timeout,
};
use uuid::Uuid;

#[derive(Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Request {
    pub host: Option<Endpoint>,
    pub op: Op,
    pub ticket: Option<String>,
}

#[derive(Clone, PartialEq, Eq, Deserialize)]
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
}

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
        })
    }

    fn review(&self, op: &Op) -> Result<String> {
        let actor = match &self.host {
            None => "this machine".to_string(),
            Some(h) => format!("{}@{} on port {}", h.username, h.address, h.port),
        };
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
        Ok(format!("Docker · {actor} · default context\n{action}"))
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
    plan: Option<compose::Plan>,
}
/// The final message of a job.
#[derive(Clone)]
struct Ended {
    detail: String,
    code: Option<&'static str>,
}
impl Ended {
    /// `cause` is the error that the message is about.
    fn failed(detail: String, cause: &anyhow::Error) -> Self {
        Self {
            detail,
            code: ssh_error(cause).map(SshError::code),
        }
    }
}
impl From<String> for Ended {
    fn from(detail: String) -> Self {
        Self { detail, code: None }
    }
}
struct Job {
    host: Option<Endpoint>,
    stop: Option<oneshot::Sender<()>>,
    result: watch::Receiver<Option<Ended>>,
    phase: watch::Receiver<&'static str>,
}
#[derive(Default)]
struct Registry {
    pending: HashMap<String, Pending>,
    jobs: HashMap<String, Job>,
}

#[derive(Clone)]
pub struct Manager {
    pub(super) enabled: bool,
    dir: PathBuf,
    registry: Arc<Mutex<Registry>>,
    readers: Arc<Semaphore>,
    engine: Option<Engine>,
}

const TTL: Duration = Duration::from_secs(90);
const UNKNOWN: &str =
    "Check the engine and backup list before retrying. The remote operation may have completed.";

impl Manager {
    pub fn new(db_path: &Path, enabled: bool) -> Self {
        Self {
            enabled,
            dir: db_path.with_file_name("docker-backups"),
            registry: Arc::default(),
            readers: Arc::new(Semaphore::new(4)),
            engine: None,
        }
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
        })
    }

    fn job(&self, host: Option<Endpoint>, id: &str, cancel: bool) -> Result<Reply> {
        let mut registry = self.registry.lock().unwrap();
        let job = registry
            .jobs
            .get_mut(id)
            .filter(|j| j.host == host)
            .context("Docker job unavailable for this target")?;
        if cancel && let Some(stop) = job.stop.take() {
            let _ = stop.send(());
        }
        let result = job.result.borrow().clone();
        let running = result.is_none();
        let shown = result.unwrap_or_else(|| (*job.phase.borrow()).to_owned().into());
        Ok(Reply {
            running,
            job: Some(id.to_string()),
            detail: shown.detail,
            code: shown.code,
            ..Reply::default()
        })
    }

    /// Keep an action until the user confirms it with the returned ticket.
    fn review(&self, target: Target, op: Op, plan: Option<compose::Plan>) -> Result<Reply> {
        let detail = match &plan {
            Some(plan) => plan.review(&target),
            None => target.review(&op)?,
        };
        let mut registry = self.registry.lock().unwrap();
        registry.pending.retain(|_, p| p.created.elapsed() < TTL);
        ensure!(
            registry.pending.len() < 64,
            "Too many pending reviews. Try again in 90 seconds."
        );
        let key = Uuid::new_v4().to_string();
        registry.pending.insert(
            key.clone(),
            Pending {
                created: Instant::now(),
                host: target.host,
                op,
                plan,
            },
        );
        Ok(Reply {
            detail,
            ticket: Some(key),
            ..Reply::default()
        })
    }

    /// Use up a ticket. Call this when the confirmation arrives and before
    /// signing in: a question may stay open for longer than the ticket lasts.
    fn approve(&self, host: &Option<Endpoint>, op: &Op, ticket: &str) -> Result<Pending> {
        let mut registry = self.registry.lock().unwrap();
        registry.pending.retain(|_, p| p.created.elapsed() < TTL);
        let review = registry
            .pending
            .remove(ticket)
            .context("Review expired or already used. Review the action again.")?;
        ensure!(
            review.host == *host && review.op == *op,
            "Target or action changed. Review it again."
        );
        Ok(review)
    }

    /// Start an approved action on the target it was approved for.
    fn launch(&self, target: Target, review: Pending) -> Result<Reply> {
        let mut registry = self.registry.lock().unwrap();
        if registry.jobs.len() >= 64 {
            registry.jobs.retain(|_, j| j.result.borrow().is_none());
        }
        let mut active = registry
            .jobs
            .values()
            .filter(|j| j.result.borrow().is_none());
        ensure!(
            !active.clone().any(|j| j.host == target.host),
            "A Docker operation is already running on this engine"
        );
        ensure!(active.by_ref().count() < 4, "Too many active Docker jobs");
        let id = Uuid::new_v4().to_string();
        let (stop, cancel) = oneshot::channel();
        let (done, result) = watch::channel(None);
        let (progress, phase) = watch::channel("Docker operation running…");
        registry.jobs.insert(
            id.clone(),
            Job {
                host: target.host.clone(),
                stop: Some(stop),
                result,
                phase,
            },
        );
        tokio::spawn(async move {
            let message = if let Some(plan) = review.plan {
                plan.run(&target, cancel, progress).await
            } else {
                let work = timeout(Duration::from_secs(7200), target.execute(review.op));
                tokio::select! {
                    _ = cancel => format!("Cancelled. {UNKNOWN}").into(),
                    result = work => match result {
                        Ok(Ok(detail)) => format!("Completed. {detail}").into(),
                        Ok(Err(e)) => Ended::failed(format!("Failed. {e} {UNKNOWN}"), &e),
                        Err(_) => format!("Timed out. {UNKNOWN}").into(),
                    },
                }
            };
            let _ = done.send(Some(message));
        });
        Ok(Reply {
            running: true,
            job: Some(id),
            detail: "Docker operation started.".into(),
            ..Reply::default()
        })
    }

    pub async fn apply(&self, store: &Store, req: Request) -> Result<Reply> {
        ensure!(
            self.enabled,
            "Start the browser runtime with --enable-docker to use Docker."
        );
        let Request { host, op, ticket } = req;
        if let Op::Status { job } | Op::Cancel { job } = &op {
            ensure!(ticket.is_none(), "Unexpected job ticket");
            return self.job(host, job, matches!(op, Op::Cancel { .. }));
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
        let reading = matches!(
            op,
            Op::List
                | Op::Backups
                | Op::Logs { .. }
                | Op::Diagnose { .. }
                | Op::Volumes
                | Op::Compose
        );
        if let Some(ticket) = ticket {
            ensure!(!reading, "Unexpected review ticket");
            let approved = self.approve(&host, &op, &ticket)?;
            let target = self.target(store, host).await?;
            return self.launch(target, approved);
        }
        let target = self.target(store, host).await?;
        if reading {
            let _permit = self
                .readers
                .try_acquire()
                .context("Too many Docker requests")?;
            return timeout(Duration::from_secs(35), target.query(&op))
                .await
                .context("Docker inspection timed out. Check that the engine or SSH server is responding.")?;
        }
        let plan = if matches!(op, Op::Deploy { .. } | Op::Rollback { .. }) {
            let _permit = self
                .readers
                .try_acquire()
                .context("Too many Docker requests")?;
            Some(
                timeout(Duration::from_secs(45), compose::Plan::new(&target, &op))
                    .await
                    .context("Compose preview timed out")??,
            )
        } else {
            None
        };
        self.review(target, op, plan)
    }
}

const OFF: &str = "Docker is disabled. Start rs-termix serve --enable-docker to enable it.";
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
    match ssh_error(failed) {
        Some(cause) => ssh::http::failure(StatusCode::BAD_REQUEST, cause),
        None => error(StatusCode::BAD_REQUEST, failed.to_string()),
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Download {
    file: String,
}
pub async fn download(State(app): State<App>, bytes: Bytes) -> Response {
    if !app.docker.enabled {
        return error(StatusCode::FORBIDDEN, OFF);
    }
    let Ok(Download { file }) = serde_json::from_slice(&bytes) else {
        return error(StatusCode::BAD_REQUEST, "Invalid download request");
    };
    let Ok(permit) = app.docker.readers.clone().try_acquire_owned() else {
        return error(StatusCode::TOO_MANY_REQUESTS, "Too many downloads");
    };
    let input = match backup::verified_file(&app.docker.dir, &file).await {
        Ok(f) => f,
        Err(e) => return error(StatusCode::BAD_REQUEST, e.to_string()),
    };
    let stream =
        futures_util::stream::try_unfold((input, permit), |(mut file, permit)| async move {
            let mut bytes = vec![0u8; 65536];
            let read = file.read(&mut bytes).await?;
            bytes.truncate(read);
            Ok::<_, std::io::Error>((read > 0).then_some((bytes, (file, permit))))
        });
    (
        [
            (header::CONTENT_TYPE, "application/x-tar".to_owned()),
            (
                header::CONTENT_DISPOSITION,
                format!("attachment; filename=\"{file}\""),
            ),
        ],
        axum::body::Body::from_stream(stream),
    )
        .into_response()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn target() -> Target {
        Target {
            identity: None,
            host: None,
            lease: None,
            route: None,
            dir: PathBuf::from("docker-backups"),
        }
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
            .created -= TTL;
        assert!(manager.approve(&None, &op, &ticket).is_err());
        let ticket = review();
        assert!(manager.approve(&None, &op, &ticket).is_ok());
        assert!(manager.approve(&None, &op, &ticket).is_err());
    }
}
