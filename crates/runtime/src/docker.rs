//! On-demand access to a local Docker CLI or the one on a trusted SSH server.
//! The browser has a separate permission because Docker can control its host.
mod backup;
mod compose;
mod discovery;
mod engine;
mod failure;
mod volume;

use super::{App, Bytes, IntoResponse, Json, Response, State, StatusCode, error, header};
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
}

struct Target {
    host: Option<Endpoint>,
    identity: Option<crate::identity::Identity>,
    dir: PathBuf,
}

impl Target {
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
struct Job {
    host: Option<Endpoint>,
    stop: Option<oneshot::Sender<()>>,
    result: watch::Receiver<Option<String>>,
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
        }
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
        Ok(Reply {
            running: result.is_none(),
            job: Some(id.to_string()),
            detail: result.unwrap_or_else(|| (*job.phase.borrow()).to_owned()),
            ..Reply::default()
        })
    }

    fn modify(
        &self,
        target: Target,
        op: Op,
        ticket: Option<String>,
        plan: Option<compose::Plan>,
    ) -> Result<Reply> {
        let mut registry = self.registry.lock().unwrap();
        registry.pending.retain(|_, p| p.created.elapsed() < TTL);
        let Some(key) = ticket else {
            let detail = match &plan {
                Some(plan) => plan.review(&target),
                None => target.review(&op)?,
            };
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
            return Ok(Reply {
                detail,
                ticket: Some(key),
                ..Reply::default()
            });
        };
        let review = registry
            .pending
            .remove(&key)
            .context("Review expired or already used. Review the action again.")?;
        ensure!(
            review.host == target.host && review.op == op,
            "Target or action changed. Review it again."
        );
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
                tokio::select! {
                    _=cancel=>format!("Cancelled. {UNKNOWN}"),
                    result=timeout(Duration::from_secs(7200),target.execute(op))=>match result{
                        Ok(Ok(detail))=>format!("Completed. {detail}"),
                        Ok(Err(e))=>format!("Failed. {e} {UNKNOWN}"),
                        Err(_)=>format!("Timed out. {UNKNOWN}"),
                    }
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
        let target = Target {
            identity: match &host {
                Some(remote) => crate::identity::resolve(store, remote)
                    .await
                    .context("Check the SSH profile and its private key.")?,
                None => None,
            },
            host,
            dir: self.dir.clone(),
        };
        if matches!(
            op,
            Op::List
                | Op::Backups
                | Op::Logs { .. }
                | Op::Diagnose { .. }
                | Op::Volumes
                | Op::Compose
        ) {
            ensure!(ticket.is_none(), "Unexpected review ticket");
            let _permit = self
                .readers
                .try_acquire()
                .context("Too many Docker requests")?;
            return timeout(Duration::from_secs(35), target.query(&op))
                .await
                .context("Docker inspection timed out. Check that the engine or SSH server is responding.")?;
        }
        let plan = if ticket.is_none() && matches!(op, Op::Deploy { .. } | Op::Rollback { .. }) {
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
        self.modify(target, op, ticket, plan)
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
        Err(e) => error(StatusCode::BAD_REQUEST, e.to_string()),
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
        let ticket = manager
            .modify(target(), op.clone(), None, None)
            .unwrap()
            .ticket;
        assert!(
            manager
                .modify(
                    target(),
                    Op::Pull {
                        image: "changed:tag".into()
                    },
                    ticket.clone(),
                    None
                )
                .is_err()
        );
        assert!(manager.modify(target(), op.clone(), ticket, None).is_err());
        let ticket = manager
            .modify(target(), op.clone(), None, None)
            .unwrap()
            .ticket;
        let mut other = target();
        other.host = Some(Endpoint {
            id: "fixture".into(),
            address: "127.0.0.1".into(),
            username: "demo".into(),
            port: 22,
        });
        assert!(manager.modify(other, op.clone(), ticket, None).is_err());
        let ticket = manager
            .modify(target(), op.clone(), None, None)
            .unwrap()
            .ticket
            .unwrap();
        manager
            .registry
            .lock()
            .unwrap()
            .pending
            .get_mut(&ticket)
            .unwrap()
            .created -= TTL;
        assert!(manager.modify(target(), op, Some(ticket), None).is_err());
    }
}
