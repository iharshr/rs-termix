//! Projects are intentionally independent of profile sync, SSH and the Docker permission.
//! A single running job per runtime keeps runs, edits and approvals serialized.
mod files;
mod runner;
mod source;

use anyhow::{Context, Result, ensure};
use axum::{
    Json,
    body::Bytes,
    extract::State,
    http::StatusCode,
    response::{IntoResponse, Response},
};
use rs_termix_core::Store;
use serde::{Deserialize, Serialize};
use std::{
    collections::VecDeque,
    path::{Path, PathBuf},
    sync::Arc,
    time::{Duration, Instant},
};
use tokio::sync::Mutex;
use uuid::Uuid;

#[derive(Clone, Debug, Default, Deserialize, PartialEq, Eq)]
#[serde(default, deny_unknown_fields)]
pub struct Request {
    pub action: String,
    pub source: String,
    pub branch: String,
    pub project: String,
    pub file: String,
    pub revision: String,
    pub text: String,
    pub inventory: String,
    pub limit: String,
    pub tags: String,
    pub ticket: String,
    pub job: String,
    pub trusted: bool,
}

#[derive(Clone, Debug, Default, Serialize)]
pub struct Reply {
    pub project: String,
    pub source: String,
    pub revision: String,
    pub text: String,
    pub detail: String,
    pub ticket: String,
    pub job: String,
    pub prompt: String,
    pub running: bool,
    pub files: Vec<String>,
    pub recent: Vec<String>,
    pub fields: Vec<Field>,
    pub changes: Vec<Change>,
}

#[derive(Clone, Debug, Default, Serialize)]
pub struct Field {
    pub line: usize,
    pub kind: String,
    pub label: String,
    pub value: String,
    pub prefix: String,
    pub suffix: String,
}

#[derive(Clone, Debug, Default, Serialize)]
pub struct Change {
    pub name: String,
    pub action: String,
}

#[derive(Clone)]
pub struct Manager {
    pub enabled: bool,
    base: Arc<PathBuf>,
    store: Store,
    state: Arc<Mutex<Session>>,
}

#[derive(Default)]
struct Session {
    projects: VecDeque<(String, Arc<files::Project>)>,
    review: Option<Review>,
    prepared: Option<Prepared>,
    job: Option<(Request, Reply)>,
}
struct Review {
    request: Request,
    stamp: String,
    created: Instant,
}
struct Prepared {
    request: Request,
    stamp: String,
    changes: Vec<Change>,
    plan: Option<files::Plan>,
    digest: String,
    created: Instant,
}

fn id() -> String {
    Uuid::new_v4().simple().to_string()
}

const STALE: &str = "Review expired or inputs changed. Review the saved version again.";
const REDO: &str = "Project, tool or options changed, or the preview expired. Generate a fresh plan or check first.";

pub(super) async fn handle(State(app): State<crate::App>, body: Bytes) -> Response {
    if !app.projects.enabled {
        return crate::error(
            StatusCode::FORBIDDEN,
            "Start with --enable-projects for local project access.",
        );
    }
    let Ok(req) = serde_json::from_slice::<Request>(&body) else {
        return crate::error(StatusCode::BAD_REQUEST, "Invalid project request");
    };
    match app.projects.request(req).await {
        Ok(reply) => Json(reply).into_response(),
        Err(error) => crate::error(StatusCode::BAD_REQUEST, error.to_string()),
    }
}

impl Manager {
    pub fn new(db: &Path, store: Store, enabled: bool) -> Self {
        let base = db.parent().unwrap_or(Path::new(".")).join("projects");
        Self {
            enabled,
            base: Arc::new(base),
            store,
            state: Default::default(),
        }
    }

    pub async fn request(&self, mut req: Request) -> Result<Reply> {
        ensure!(self.enabled, "Projects are disabled");
        ensure!(
            req.text.len() <= files::MAX_SOURCE && !req.text.contains('\0'),
            "Use UTF-8 text of at most 256 KiB"
        );
        ensure!(
            [
                &req.source,
                &req.file,
                &req.branch,
                &req.inventory,
                &req.limit,
                &req.tags,
                &req.project,
                &req.job,
                &req.ticket,
                &req.action,
                &req.revision
            ]
            .into_iter()
            .all(|v| v.len() <= 4096 && !v.chars().any(char::is_control)),
            "Invalid project input"
        );
        let mut state = self.state.lock().await;
        match req.action.as_str() {
            "status" => {
                return state
                    .job
                    .as_ref()
                    .filter(|(_, r)| r.job == req.job)
                    .map(|(_, r)| r.clone())
                    .context("Unknown or superseded run");
            }
            "recent" => {
                return Ok(Reply {
                    recent: self.store.project_paths(None).await?,
                    ..Default::default()
                });
            }
            _ => {}
        }
        ensure!(
            !state.job.as_ref().is_some_and(|(_, r)| r.running),
            "Wait for the running project job to finish"
        );
        if req.action == "connect" {
            let (project, detail) = files::connect(&self.base, &req).await?;
            let path = project
                .root
                .to_str()
                .context("Unsupported project path")?
                .to_owned();
            let recent = self.store.project_paths(Some(&path)).await?;
            let key = id();
            let files = project.files.clone();
            state.projects.push_front((key.clone(), Arc::new(project)));
            state.projects.truncate(12);
            state.review = None;
            return Ok(Reply {
                project: key,
                source: path,
                files,
                detail,
                recent,
                ..Default::default()
            });
        }
        let project = state
            .projects
            .iter()
            .find(|(id, _)| id == &req.project)
            .map(|(_, p)| p.clone())
            .context("Reconnect this project")?;
        ensure!(
            project.files.contains(&req.file),
            "Select a listed project file"
        );
        if req.action == "inspect" {
            return Ok(Reply {
                fields: source::fields(&req.file, &req.text),
                ..Default::default()
            });
        }
        let current = project.read(&req.file).await?;
        if req.action == "read" {
            return Ok(current);
        }
        ensure!(
            req.revision == current.revision,
            "File changed on disk. Reload it before continuing."
        );
        if req.action == "ai" {
            let context = state.job.as_ref().filter(|(r, out)| {
                !req.job.is_empty()
                    && req.job == out.job
                    && r.project == req.project
                    && r.file == req.file
                    && r.revision == req.revision
            });
            return Ok(Reply {
                prompt: source::prompt(&req.file, &current.fields, context),
                ..Default::default()
            });
        }

        let approved = if req.ticket.is_empty() {
            state.review = None;
            None
        } else {
            let review = state.review.take().context(STALE)?;
            ensure!(
                review.request == req && review.created.elapsed() < Duration::from_secs(120),
                STALE
            );
            Some(review.stamp)
        };
        let mut result = Reply::default();
        let target = format!("{} • {}", project.root.display(), req.file);
        let stamp;
        if req.action == "save" {
            ensure!(current.text != req.text, "No changes to save");
            if approved.is_some() {
                let saved = project.save(&req).await?;
                state.prepared = None;
                return Ok(saved);
            }
            stamp = current.revision;
            result.fields = source::fields(&req.file, &req.text);
            result.detail = format!(
                "Save changes to {target}?\n{} → {} bytes. Only this file will change. No commands or Git publication.",
                current.text.len(),
                req.text.len()
            );
        } else {
            ensure!(req.trusted, "Confirm project trust before running any tool");
            ensure!(req.text.is_empty(), "Save your draft before running a tool");
            runner::validate(&req)?;
            if !req.inventory.is_empty() {
                ensure!(
                    project.files.contains(&req.inventory),
                    "Select a listed inventory file"
                );
            }
            let tool;
            (tool, stamp) = project.fingerprint(&req).await?;
            let consuming = matches!(req.action.as_str(), "run" | "apply");
            if consuming {
                let saved = state.prepared.as_ref().context(REDO)?;
                let mut expected = req.clone();
                expected.action = if req.action == "run" { "check" } else { "plan" }.into();
                expected.ticket.clear();
                ensure!(
                    saved.request == expected
                        && saved.stamp == stamp
                        && saved.created.elapsed() < Duration::from_secs(600),
                    REDO
                );
                if let Some(plan) = &saved.plan {
                    ensure!(
                        plan.digest().await? == saved.digest,
                        "Saved plan changed. Generate a fresh plan."
                    );
                }
                result.changes = saved.changes.clone();
            }
            if let Some(previous) = approved {
                ensure!(previous == stamp, STALE);
                let plan = if consuming {
                    state.prepared.take().and_then(|saved| saved.plan)
                } else {
                    state.prepared = None;
                    (req.action == "plan").then(files::Plan::new).transpose()?
                };
                ensure!(req.action != "apply" || plan.is_some(), REDO);
                req.ticket.clear();
                let job = id();
                result = Reply {
                    job: job.clone(),
                    running: true,
                    detail: format!("Running {} on this machine…", req.action),
                    ..Default::default()
                };
                state.job = Some((req.clone(), result.clone()));
                let shared = self.state.clone();
                tokio::spawn(async move {
                    let outcome = run(&project, &req, &tool, &stamp, plan).await;
                    let mut state = shared.lock().await;
                    let mut reply = match outcome {
                        Ok((mut out, prepared)) => {
                            out.detail = format!("Completed. {}", out.detail);
                            if prepared.is_some() {
                                out.detail.push_str(
                                    " Review valid for 10 minutes while inputs remain unchanged.",
                                );
                                let weak = Arc::downgrade(&shared);
                                let key = job.clone();
                                tokio::spawn(async move {
                                    tokio::time::sleep(Duration::from_secs(600)).await;
                                    if let Some(shared) = weak.upgrade() {
                                        let mut state = shared.lock().await;
                                        if state.job.as_ref().is_some_and(|(_, r)| r.job == key) {
                                            state.prepared = None;
                                        }
                                    }
                                });
                            }
                            state.prepared = prepared;
                            out
                        }
                        Err(e) => Reply {
                            detail: format!("Failed. {e}"),
                            ..Default::default()
                        },
                    };
                    reply.job = job;
                    state.job = Some((req, reply));
                });
                return Ok(result);
            }
            result.detail = format!(
                "{target}\nRunner on this machine • {}\nProject snapshot {}\n{}",
                tool.display(),
                &stamp[..12],
                runner::describe(&req)
            );
            result.detail.push_str(&source::hints(&current.fields));
            if consuming {
                result.detail.push_str("\nBased on the most recent verified preview. Review the affected items before approval.");
            }
        }
        req.ticket = id();
        result.ticket = req.ticket.clone();
        state.review = Some(Review {
            request: req,
            stamp,
            created: Instant::now(),
        });
        Ok(result)
    }
}

async fn run(
    project: &files::Project,
    req: &Request,
    tool: &Path,
    stamp: &str,
    plan: Option<files::Plan>,
) -> Result<(Reply, Option<Prepared>)> {
    let (reply, digest) = runner::execute(&project.root, req, plan.as_ref(), tool).await?;
    let prepared = if matches!(req.action.as_str(), "plan" | "check") {
        let (_, after) = project.fingerprint(req).await?;
        ensure!(
            after == stamp,
            "Files or tools changed during preview. Check the changes and generate a new preview."
        );
        if let Some(plan) = &plan {
            ensure!(
                digest == plan.digest().await?,
                "Plan changed while being inspected. Generate a fresh plan."
            );
        }
        Some(Prepared {
            request: req.clone(),
            stamp: after,
            changes: reply.changes.clone(),
            digest,
            plan,
            created: Instant::now(),
        })
    } else {
        None
    };
    Ok((reply, prepared))
}
