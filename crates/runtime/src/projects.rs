//! Projects are intentionally independent of profile sync, SSH and the Docker permission.
//! A single running job per runtime keeps runs, edits and approvals serialized.
mod deps;
mod files;
mod output;
mod plan;
mod preview;
mod process;
mod runner;
mod source;
mod tools;

use crate::{
    busy::Busy,
    streams::{self, Reader},
};
use anyhow::{Context, Result, ensure};
use axum::{
    Json, Router,
    body::Bytes,
    extract::{DefaultBodyLimit, State},
    http::StatusCode,
    response::{IntoResponse, Response},
    routing::post,
};
use rs_termix_core::Store;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    collections::VecDeque,
    future::Future,
    path::{Path, PathBuf},
    sync::Arc,
    time::{Duration, Instant},
};
use tokio::sync::{Mutex, watch};
use uuid::Uuid;

use output::Log;
use process::Control;
pub use tools::ToolStatus;

const TOOL_TIMEOUT: Duration = Duration::from_secs(1800);
/// How long a person has to approve what they read.
const REVIEW: Duration = Duration::from_secs(10 * 60);
/// How long a saved Terraform plan can be applied, and an Ansible check run.
const PLAN_VALID: Duration = Duration::from_secs(30 * 60);
const CHECK_VALID: Duration = Duration::from_secs(10 * 60);
const NO_CHANGES: &str = "No changes. Your infrastructure matches the configuration.";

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
    /// For `trust`: store or revoke.
    pub on: bool,
    /// For `stream`: the first line that the page is missing.
    pub from: Option<u64>,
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
    /// Redacted tool output for the local user. Never persist it or pass it to
    /// the assistant.
    #[serde(skip_serializing_if = "String::is_empty")]
    pub output: String,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub tools: Vec<ToolStatus>,
    /// What a Terraform plan changes. Names only, never values.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub plan: Option<plan::Summary>,
    /// Whether this device trusts the project path, in `connect`, `read` and
    /// `trust` replies.
    pub trusted: bool,
    /// What a job runs, on which file: for a page that attaches again.
    #[serde(skip_serializing_if = "String::is_empty")]
    pub action: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub file: String,
    /// The step of a one-click plan.
    #[serde(skip_serializing_if = "String::is_empty")]
    pub phase: String,
    /// Seconds that the job has run.
    pub elapsed: u64,
    /// Seconds for which a saved plan can still be applied; 0 if it cannot.
    #[serde(rename = "validFor")]
    pub valid_for: u64,
    /// Of everything a review shows and binds. Equal after a renewal if the
    /// review is the same.
    #[serde(skip_serializing_if = "String::is_empty")]
    pub digest: String,
}

/// A ticket that was held too long.
#[derive(Debug)]
pub(super) struct Expired;
impl std::fmt::Display for Expired {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("The review expired. Review the saved version again.")
    }
}
impl std::error::Error for Expired {}

/// A failed request that has tool output. The message alone is safe to relay;
/// `output` is for the local user only.
#[derive(Debug)]
pub struct ToolError {
    pub message: String,
    pub output: String,
}
impl std::fmt::Display for ToolError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message)
    }
}
impl std::error::Error for ToolError {}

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
    /// Apart from `state`, so that status and cancel never wait for a request.
    /// Lock it only briefly, after `state` if both are needed.
    runs: Arc<std::sync::Mutex<Runs>>,
    /// Held by whatever can change files or start a job, one at a time. `state`
    /// is only held to read or commit, so that reading never waits for that.
    gate: Arc<Mutex<()>>,
    tools: Arc<Vec<PathBuf>>,
}

#[derive(Default)]
struct Session {
    projects: VecDeque<(String, Arc<files::Project>)>,
    review: Option<Review>,
    prepared: Option<Prepared>,
}
#[derive(Default)]
struct Runs {
    job: Option<(Request, Reply)>,
    running: Option<(watch::Sender<bool>, Control)>,
    /// The output of the running or last job.
    log: Option<Arc<std::sync::Mutex<Log>>>,
    started: Option<Instant>,
    /// When the plan of the last job can no longer be applied.
    until: Option<Instant>,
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
    summary: Option<plan::Summary>,
    digest: String,
    created: Instant,
}
impl Prepared {
    fn valid(&self) -> Duration {
        if self.plan.is_some() {
            PLAN_VALID
        } else {
            CHECK_VALID
        }
    }
}

async fn stored_trust(store: &Store, project: &files::Project) -> bool {
    match project.root.to_str() {
        // A path that cannot be stored is never trusted.
        Some(path) => store.project_trusted(path).await.unwrap_or(false),
        None => false,
    }
}

/// The parts of a request that a preview and its run share.
fn bound(req: &Request) -> Request {
    Request {
        ticket: String::new(),
        job: String::new(),
        on: false,
        from: None,
        ..req.clone()
    }
}

fn id() -> String {
    Uuid::new_v4().simple().to_string()
}

const STALE: &str = "Review expired or inputs changed. Review the saved version again.";
const UNKNOWN_RUN: &str = "Unknown or superseded run";
const REDO: &str = "Project, tool or options changed, or the preview expired. Generate a fresh plan or check first.";

fn lock(runs: &std::sync::Mutex<Runs>) -> std::sync::MutexGuard<'_, Runs> {
    runs.lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

pub(super) fn routes() -> Router<crate::App> {
    Router::new().route(
        "/api/projects",
        post(handle).layer(DefaultBodyLimit::max(2 * 1024 * 1024)),
    )
}

/// The output of a job as a ticket for the stream route.
fn stream(app: &crate::App, req: &Request) -> Response {
    let reader = match app.projects.output(&req.job, req.from) {
        Ok(reader) => reader,
        Err(error) => return crate::error(StatusCode::BAD_REQUEST, error.to_string()),
    };
    let ticket = app.streams.issue(streams::Access::Projects, move || {
        Box::pin(async move { streams::frames(reader, |batch| streams::lines("output", &batch)) })
    });
    match ticket {
        Some(ticket) => Json(ticket).into_response(),
        None => crate::error(StatusCode::TOO_MANY_REQUESTS, "Too many open streams"),
    }
}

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
    if req.action == "stream" {
        return stream(&app, &req);
    }
    match app.projects.request(req).await {
        Ok(reply) => Json(reply).into_response(),
        Err(error) if error.is::<Expired>() => (
            StatusCode::CONFLICT,
            Json(serde_json::json!({"error": error.to_string(), "code": "review-expired"})),
        )
            .into_response(),
        Err(error) => match error.downcast_ref::<ToolError>() {
            Some(failed) => (
                StatusCode::BAD_REQUEST,
                Json(serde_json::json!({"error": failed.message, "output": failed.output})),
            )
                .into_response(),
            None => crate::error(StatusCode::BAD_REQUEST, error.to_string()),
        },
    }
}

/// What a job runs, for "Running …".
pub(crate) fn command(action: &str) -> &'static str {
    match action {
        "syntax" => "the playbook syntax check",
        "check" => "the playbook in check mode",
        "run" => "the playbook",
        "init" => "terraform init",
        "validate" => "terraform validate",
        "plan" | "preview" => "terraform plan",
        "apply" => "terraform apply",
        _ => "the command",
    }
}

impl Manager {
    pub fn new(db: &Path, store: Store, enabled: bool) -> Self {
        let base = db.parent().unwrap_or(Path::new(".")).join("projects");
        if enabled {
            // Off this thread: the temporary folder can be large.
            std::thread::spawn(|| {
                files::sweep(&std::env::temp_dir(), Duration::from_secs(24 * 3600));
            });
        }
        Self {
            enabled,
            base: Arc::new(base),
            store,
            state: Default::default(),
            runs: Default::default(),
            gate: Default::default(),
            tools: Arc::new(tools::search_dirs()),
        }
    }

    /// Report whether terraform, ansible-playbook and git are installed.
    pub async fn preflight(&self) -> Vec<ToolStatus> {
        tools::probe(&self.tools).await
    }

    /// Ask the running job to stop. It stays `running` until the process tree
    /// has exited, so callers keep polling `status`.
    pub async fn cancel(&self, job: &str) -> Result<Reply> {
        let mut runs = self.runs();
        let Runs {
            job: current,
            running,
            ..
        } = &mut *runs;
        let (req, reply) = current
            .as_mut()
            .filter(|(_, r)| r.job == job)
            .context(UNKNOWN_RUN)?;
        if reply.running
            && let Some((sender, _)) = running
        {
            sender.send_replace(true);
            reply.detail = process::stopping(req.action == "apply");
        }
        Ok(reply.clone())
    }

    /// The running or last job if `job` is empty, so that a page that was
    /// loaded again finds it. An empty reply if there was none.
    fn status(&self, job: &str) -> Result<Reply> {
        let runs = self.runs();
        let current = runs
            .job
            .as_ref()
            .map(|(_, r)| r)
            .filter(|r| job.is_empty() || r.job == job);
        let Some(current) = current else {
            ensure!(job.is_empty(), UNKNOWN_RUN);
            return Ok(Reply::default());
        };
        let mut reply = current.clone();
        if reply.running {
            if let Some((_, control)) = &runs.running {
                reply.output = control.output();
            }
            reply.elapsed = runs.started.map_or(0, |at| at.elapsed().as_secs());
        }
        reply.valid_for = runs.until.map_or(0, |until| {
            until.saturating_duration_since(Instant::now()).as_secs()
        });
        Ok(reply)
    }

    /// The output lines of a job, of the running or last one if `job` is empty.
    pub(crate) fn output(&self, job: &str, from: Option<u64>) -> Result<Reader<String>> {
        let runs = self.runs();
        ensure!(
            job.is_empty() || runs.job.as_ref().is_some_and(|(_, r)| r.job == job),
            UNKNOWN_RUN
        );
        let log = runs.log.as_ref().context(UNKNOWN_RUN)?;
        Ok(log
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .subscribe(from))
    }

    /// What stops if the app closes now.
    #[cfg_attr(not(feature = "desktop"), allow(dead_code))]
    pub(crate) fn busy(&self) -> Vec<Busy> {
        let runs = self.runs();
        let Some((req, _)) = runs.job.as_ref().filter(|(_, r)| r.running) else {
            return Vec::new();
        };
        let label = match req.action.as_str() {
            "plan" | "preview" => "a Terraform plan",
            "apply" => "a Terraform apply",
            "init" => "a Terraform init",
            "validate" => "a Terraform validation",
            "syntax" => "an Ansible syntax check",
            "check" => "an Ansible check",
            _ => "an Ansible run",
        };
        vec![Busy {
            kind: "project",
            label: label.into(),
        }]
    }

    fn runs(&self) -> std::sync::MutexGuard<'_, Runs> {
        lock(&self.runs)
    }

    async fn project(&self, id: &str) -> Result<Arc<files::Project>> {
        self.state
            .lock()
            .await
            .projects
            .iter()
            .find(|(key, _)| key == id)
            .map(|(_, p)| p.clone())
            .context("Reconnect this project")
    }

    async fn trusted(&self, project: &files::Project) -> Result<bool> {
        Ok(stored_trust(&self.store, project).await)
    }

    fn ensure_idle(&self) -> Result<()> {
        ensure!(
            !self.runs().job.as_ref().is_some_and(|(_, r)| r.running),
            "Wait for the running project job to finish"
        );
        Ok(())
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
        // None of these waits for a connect, a review or a job.
        match req.action.as_str() {
            "cancel" => return self.cancel(&req.job).await,
            "status" => return self.status(&req.job),
            "tools" => {
                return Ok(Reply {
                    tools: self.preflight().await,
                    ..Default::default()
                });
            }
            "recent" => {
                return Ok(Reply {
                    recent: self.store.project_paths(None).await?,
                    ..Default::default()
                });
            }
            "trust" => {
                let project = self.project(&req.project).await?;
                let path = project.root.to_str().context("Unsupported project path")?;
                self.store.set_project_trusted(path, req.on).await?;
                return Ok(Reply {
                    project: req.project,
                    source: path.to_owned(),
                    trusted: req.on,
                    ..Default::default()
                });
            }
            "inspect" | "read" => {
                let project = self.project(&req.project).await?;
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
                let mut reply = project.read(&req.file).await?;
                reply.trusted = self.trusted(&project).await?;
                return Ok(reply);
            }
            _ => {}
        }
        let _gate = self.gate.lock().await;
        self.ensure_idle()?;
        if req.action == "connect" {
            let (project, detail, output) = files::connect(&self.base, &req, &self.tools).await?;
            let path = project
                .root
                .to_str()
                .context("Unsupported project path")?
                .to_owned();
            let recent = self.store.project_paths(Some(&path)).await?;
            let trusted = self.trusted(&project).await?;
            let key = id();
            let files = project.files.clone();
            let mut state = self.state.lock().await;
            state.projects.push_front((key.clone(), Arc::new(project)));
            state.projects.truncate(12);
            state.review = None;
            return Ok(Reply {
                project: key,
                source: path,
                files,
                detail,
                recent,
                output,
                trusted,
                ..Default::default()
            });
        }
        let project = self.project(&req.project).await?;
        ensure!(
            project.files.contains(&req.file),
            "Select a listed project file"
        );
        let current = project.read(&req.file).await?;
        ensure!(
            req.revision == current.revision,
            "File changed on disk. Reload it before continuing."
        );
        if req.action == "ai" {
            let runs = self.runs();
            let context = runs.job.as_ref().filter(|(r, out)| {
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
        if req.action == "preview" {
            return self.preview(req, project).await;
        }

        let approved = {
            let mut state = self.state.lock().await;
            if req.ticket.is_empty() {
                state.review = None;
                None
            } else {
                let review = state.review.take().context(STALE)?;
                ensure!(review.request == req, STALE);
                if review.created.elapsed() >= REVIEW {
                    return Err(Expired.into());
                }
                Some(review.stamp)
            }
        };
        let mut result = Reply::default();
        let target = format!("{} • {}", project.root.display(), req.file);
        let stamp;
        // What the review binds beside the inputs: the saved plan.
        let mut saved_digest = String::new();
        if req.action == "save" {
            ensure!(current.text != req.text, "No changes to save");
            if approved.is_some() {
                let saved = project.save(&req).await?;
                self.state.lock().await.prepared = None;
                self.runs().until = None;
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
            ensure!(
                self.trusted(&project).await?,
                "Confirm project trust before running any tool"
            );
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
                let mut expected = bound(&req);
                expected.action = if req.action == "run" { "check" } else { "plan" }.into();
                let path = {
                    let state = self.state.lock().await;
                    let saved = state.prepared.as_ref().context(REDO)?;
                    ensure!(
                        saved.request == expected
                            && saved.stamp == stamp
                            && saved.created.elapsed() < saved.valid(),
                        REDO
                    );
                    ensure!(
                        !saved.summary.as_ref().is_some_and(|s| !s.has_changes()),
                        NO_CHANGES
                    );
                    result.changes = saved.changes.clone();
                    result.plan = saved.summary.clone();
                    result.valid_for = saved
                        .valid()
                        .saturating_sub(saved.created.elapsed())
                        .as_secs();
                    saved_digest = saved.digest.clone();
                    saved.plan.as_ref().map(|plan| plan.path.clone())
                };
                if let Some(path) = path {
                    ensure!(
                        files::digest_of(path).await? == saved_digest,
                        "Saved plan changed. Generate a fresh plan."
                    );
                }
            }
            if let Some(previous) = approved {
                ensure!(previous == stamp, STALE);
                let plan = {
                    let mut state = self.state.lock().await;
                    if consuming {
                        state.prepared.take().and_then(|saved| saved.plan)
                    } else {
                        state.prepared = None;
                        (req.action == "plan").then(files::Plan::new).transpose()?
                    }
                };
                ensure!(req.action != "apply" || plan.is_some(), REDO);
                // Again: it can be revoked while the inputs are read.
                ensure!(
                    self.trusted(&project).await?,
                    "Confirm project trust before running any tool"
                );
                req.ticket.clear();
                let detail = format!("Running {} on this machine…", command(&req.action));
                let (sender, mut control) = Control::new(TOOL_TIMEOUT, Log::new(runner::secrets()));
                if req.action == "apply" {
                    control = control.for_apply();
                }
                let job_reply = self.job_reply(&req, &project, detail);
                let (request, job_control) = (req.clone(), control.clone());
                let work = async move {
                    let (mut out, prepared) =
                        run(&project, &request, &tool, &stamp, plan, &job_control).await?;
                    out.detail = format!("Completed. {}", out.detail);
                    Ok((out, prepared))
                };
                return Ok(self.launch(req, job_reply, (sender, control), work));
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
        let mut h = Sha256::new();
        for part in [&stamp, &saved_digest, &result.detail, &req.text] {
            files::frame(&mut h, part.as_bytes());
        }
        for change in &result.changes {
            files::frame(&mut h, change.name.as_bytes());
            files::frame(&mut h, change.action.as_bytes());
        }
        result.digest = format!("{:x}", h.finalize());
        self.state.lock().await.review = Some(Review {
            request: req,
            stamp,
            created: Instant::now(),
        });
        Ok(result)
    }

    /// The one-click plan: a trusted path, no ticket.
    async fn preview(&self, req: Request, project: Arc<files::Project>) -> Result<Reply> {
        ensure!(
            self.trusted(&project).await?,
            "Trust this project before planning."
        );
        ensure!(
            req.text.is_empty() && req.ticket.is_empty(),
            "Save your draft before running a tool"
        );
        runner::validate(&req)?;
        let plan = files::Plan::new()?;
        {
            let mut state = self.state.lock().await;
            state.review = None;
            state.prepared = None;
        }
        let (sender, control) = Control::new(TOOL_TIMEOUT, Log::new(runner::secrets()));
        let reply = self.job_reply(&req, &project, "Planning on this machine…".into());
        let terraform = Terraform {
            store: self.store.clone(),
            runs: self.runs.clone(),
            job: reply.job.clone(),
            project,
            request: req.clone(),
            executable: PathBuf::new(),
            plan: plan.path.clone(),
            control: control.clone(),
        };
        let request = req.clone();
        let work = one_click(terraform, request, plan);
        Ok(self.launch(req, reply, (sender, control), work))
    }

    fn job_reply(&self, req: &Request, project: &files::Project, detail: String) -> Reply {
        Reply {
            job: id(),
            running: true,
            detail,
            project: req.project.clone(),
            source: project.root.to_string_lossy().into_owned(),
            revision: req.revision.clone(),
            action: req.action.clone(),
            file: req.file.clone(),
            ..Default::default()
        }
    }

    /// Make `work` the running job and return its first reply. The caller holds
    /// the gate and has seen that nothing runs.
    fn launch(
        &self,
        req: Request,
        first: Reply,
        (sender, control): (watch::Sender<bool>, Control),
        work: impl Future<Output = Result<(Reply, Option<Prepared>)>> + Send + 'static,
    ) -> Reply {
        let started = Instant::now();
        *self.runs() = Runs {
            job: Some((req.clone(), first.clone())),
            running: Some((sender, control.clone())),
            log: Some(control.log.clone()),
            started: Some(started),
            until: None,
        };
        let shared = self.state.clone();
        let runs = self.runs.clone();
        let started_reply = first.clone();
        tokio::spawn(async move {
            let outcome = work.await;
            let mut state = shared.lock().await;
            let mut until = None;
            let mut reply = match outcome {
                Ok((mut out, prepared)) => {
                    if let Some(prepared) = &prepared {
                        let valid = prepared.valid();
                        if prepared.summary.as_ref().is_none_or(|s| s.has_changes()) {
                            out.detail.push_str(&format!(
                                " Review valid for {} minutes while inputs remain unchanged.",
                                valid.as_secs() / 60
                            ));
                            until = prepared.plan.is_some().then(|| Instant::now() + valid);
                        }
                        let weak = Arc::downgrade(&shared);
                        let key = first.job.clone();
                        let runs = runs.clone();
                        tokio::spawn(async move {
                            tokio::time::sleep(valid).await;
                            if let Some(shared) = weak.upgrade() {
                                let mut state = shared.lock().await;
                                if lock(&runs).job.as_ref().is_some_and(|(_, r)| r.job == key) {
                                    state.prepared = None;
                                }
                            }
                        });
                    }
                    state.prepared = prepared;
                    out
                }
                Err(e) => Reply {
                    detail: if e.is::<runner::Cancelled>() {
                        format!("Cancelled. {e}")
                    } else {
                        format!("Failed. {e}")
                    },
                    ..Default::default()
                },
            };
            reply.job = first.job;
            reply.project = first.project;
            reply.source = first.source;
            reply.revision = first.revision;
            reply.action = first.action;
            reply.file = first.file;
            reply.elapsed = started.elapsed().as_secs();
            reply.output = control.output();
            {
                let mut current = lock(&runs);
                current.job = Some((req, reply));
                current.running = None;
                current.until = until;
            }
            // After the reply, so that a page that sees the end finds it.
            control.with_log(|log| log.close());
        });
        started_reply
    }
}

/// The runtime's side of the one-click sequence.
struct Terraform {
    store: Store,
    runs: Arc<std::sync::Mutex<Runs>>,
    job: String,
    project: Arc<files::Project>,
    request: Request,
    /// Known after the first fingerprint.
    executable: PathBuf,
    plan: PathBuf,
    control: Control,
}

impl preview::Tool for Terraform {
    async fn run(&mut self, phase: preview::Phase, args: &[String]) -> Result<preview::Run> {
        let name = match phase {
            preview::Phase::Init => "Initializing",
            preview::Phase::Plan => "Planning",
            preview::Phase::Show => "Reading the plan",
        };
        if let Some((_, reply)) = &mut lock(&self.runs).job
            && reply.job == self.job
        {
            reply.phase = name.into();
        }
        let file = self.project.root.join(&self.request.file);
        let directory = file.parent().context("Missing tool directory")?;
        ensure!(!self.executable.as_os_str().is_empty(), "Missing tool");
        // Before every step: trust can be revoked while the job runs.
        ensure!(
            stored_trust(&self.store, &self.project).await,
            "Trust this project before planning."
        );
        self.control.with_log(Log::mark);
        let (success, stdout) = runner::invoke(
            &self.executable,
            directory,
            args,
            &self.control,
            phase != preview::Phase::Show,
        )
        .await?;
        Ok(preview::Run {
            success,
            stdout,
            output: self.control.with_log(|log| log.since_mark()),
        })
    }

    async fn fingerprint(&mut self) -> Result<String> {
        let (tool, stamp) = self.project.fingerprint(&self.request).await?;
        self.executable = tool;
        Ok(stamp)
    }

    async fn digest(&mut self) -> Result<String> {
        files::digest_of(self.plan.clone()).await
    }
}

async fn one_click(
    mut terraform: Terraform,
    request: Request,
    plan: files::Plan,
) -> Result<(Reply, Option<Prepared>)> {
    let file = terraform.project.root.join(&request.file);
    let directory = file.parent().context("Missing tool directory")?.to_owned();
    let cancel = terraform.control.cancel.clone();
    let inputs = preview::Inputs {
        directory: &directory,
        var_file: request.file.ends_with(".tfvars").then_some(file.as_path()),
        plan: &plan.path,
    };
    let done = preview::preview(&mut terraform, inputs, &cancel).await?;
    let summary = done.summary;
    let mut detail = if summary.has_changes() {
        format!(
            "Completed. Plan ready: {} to add, {} to change, {} to replace, {} to destroy.",
            summary.create, summary.update, summary.replace, summary.delete
        )
    } else {
        format!("Completed. {NO_CHANGES}")
    };
    if done.lock_updated {
        detail.push_str(&format!(" {}.", preview::LOCK_UPDATED));
    }
    let changes = runner::changes_of(&summary);
    // The same request that `apply` expects after an Advanced plan.
    let mut expected = bound(&request);
    expected.action = "plan".into();
    let reply = Reply {
        detail,
        changes: changes.clone(),
        plan: Some(summary.clone()),
        ..Default::default()
    };
    let prepared = Prepared {
        request: expected,
        stamp: done.stamp,
        changes,
        plan: Some(plan),
        summary: Some(summary),
        digest: done.digest,
        created: Instant::now(),
    };
    Ok((reply, Some(prepared)))
}

async fn run(
    project: &files::Project,
    req: &Request,
    tool: &Path,
    stamp: &str,
    plan: Option<files::Plan>,
    control: &Control,
) -> Result<(Reply, Option<Prepared>)> {
    let (reply, digest) = runner::execute(&project.root, req, plan.as_ref(), tool, control).await?;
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
            request: bound(req),
            stamp: after,
            changes: reply.changes.clone(),
            summary: reply.plan.clone(),
            digest,
            plan,
            created: Instant::now(),
        })
    } else {
        None
    };
    Ok((reply, prepared))
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use axum::http::StatusCode;

    const TOKEN: &str = "ghp_abcdefghijklmnopqrstuvwxyz012345";

    /// A project whose `terraform` is `sh`, so `terraform init` runs the file
    /// named `init` and no executable has to be written.
    async fn fixture(script: &str) -> (tempfile::TempDir, Manager, Request) {
        let temp = tempfile::tempdir().unwrap();
        let project = temp.path().join("project");
        let bin = temp.path().join("bin");
        std::fs::create_dir(&project).unwrap();
        std::fs::create_dir(&bin).unwrap();
        std::os::unix::fs::symlink("/bin/sh", bin.join("terraform")).unwrap();
        std::fs::write(project.join("main.tf"), "").unwrap();
        std::fs::write(project.join("init"), script).unwrap();
        let db = temp.path().join("db.sqlite");
        let store = Store::open(&db).await.unwrap();
        let mut manager = Manager::new(&db, store, true);
        manager.tools = Arc::new(vec![bin]);
        let connected = manager
            .request(Request {
                action: "connect".into(),
                source: project.display().to_string(),
                ..Default::default()
            })
            .await
            .unwrap();
        let mut req = Request {
            action: "read".into(),
            project: connected.project,
            file: "main.tf".into(),
            ..Default::default()
        };
        req.revision = manager.request(req.clone()).await.unwrap().revision;
        trust(&manager, &req, true).await;
        req.action = "init".into();
        (temp, manager, req)
    }

    async fn start(manager: &Manager, mut req: Request) -> String {
        req.ticket = manager.request(req.clone()).await.unwrap().ticket;
        manager.request(req).await.unwrap().job
    }

    async fn status(manager: &Manager, job: &str) -> Reply {
        manager
            .request(Request {
                action: "status".into(),
                job: job.into(),
                ..Default::default()
            })
            .await
            .unwrap()
    }

    async fn until(manager: &Manager, job: &str, done: impl Fn(&Reply) -> bool) -> Reply {
        let started = Instant::now();
        loop {
            let reply = status(manager, job).await;
            if done(&reply) {
                return reply;
            }
            assert!(started.elapsed() < Duration::from_secs(20), "{reply:?}");
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    }

    #[cfg(target_os = "linux")]
    /// Prints its own and a worker's pid, then records the interrupt it gets.
    const SLOW: &str = r#"
trap 'echo released > lock-released; exit 1' INT
sleep 60 &
echo $! > worker-pid
echo ready
while :; do sleep 0.1; done
"#;

    /// Like Terraform, reports on both streams before it releases its lock.
    /// Writing to a closed pipe is fatal, and so much output blocks unless read.
    const RELEASES_LOCK: &str = r#"
stop() {
  echo 'Interrupt received.'
  echo 'Gracefully shutting down...' >&2
  head -c 300000 /dev/zero | tr '\0' x
  head -c 300000 /dev/zero | tr '\0' x >&2
  echo released > lock-released
  exit 1
}
trap stop INT
echo $$ > pid
echo ready
while :; do sleep 0.1; done
"#;

    #[cfg(target_os = "linux")]
    #[track_caller]
    fn released(temp: &Path) {
        let project = temp.join("project");
        assert!(project.join("lock-released").is_file(), "lock still held");
        assert!(gone(&std::fs::read_to_string(project.join("pid")).unwrap()));
    }

    #[cfg(target_os = "linux")]
    fn gone(pid: &str) -> bool {
        // A zombie awaiting a reaper has already exited.
        std::fs::read_to_string(format!("/proc/{}/stat", pid.trim()))
            .map_or(true, |stat| stat.contains(") Z "))
    }

    #[tokio::test]
    async fn output_returns_to_the_local_caller_but_never_to_the_assistant() {
        let (_temp, manager, mut req) = fixture(&format!(
            "echo 'visible diagnostic'; printf '\\033[31mon stderr\\033[0m\\n' >&2; echo {TOKEN}; exit 1"
        ))
        .await;
        let job = start(&manager, req.clone()).await;
        let reply = until(&manager, &job, |r| !r.running).await;
        assert!(reply.detail.starts_with("Failed. terraform init failed."));
        assert!(reply.output.contains("visible diagnostic"));
        assert!(reply.output.contains("on stderr\n"));
        assert!(!reply.output.contains(TOKEN) && !reply.output.contains('\u{1b}'));
        assert!(!reply.detail.contains("diagnostic"));

        // The assistant context needs no trust.
        trust(&manager, &req, false).await;
        req.action = "ai".into();
        req.job = job;
        let ai = manager.request(req).await.unwrap();
        assert!(ai.prompt.contains("Last init operation failed."));
        assert!(ai.output.is_empty());
        let shared = serde_json::to_string(&ai).unwrap();
        assert!(!shared.contains("visible diagnostic") && !shared.contains("on stderr"));
    }

    #[cfg(target_os = "linux")]
    #[tokio::test]
    async fn cancel_interrupts_the_whole_tree() {
        let (temp, manager, req) = fixture(SLOW).await;
        let job = start(&manager, req).await;
        until(&manager, &job, |r| r.output.contains("ready")).await;
        assert!(manager.cancel("other").await.is_err());
        // The background worker ignores SIGINT (as in any non-interactive shell),
        // so this waits for the SIGTERM step.
        let cancel = Request {
            action: "cancel".into(),
            job: job.clone(),
            ..Default::default()
        };
        assert!(manager.request(cancel).await.unwrap().running);
        let reply = until(&manager, &job, |r| !r.running).await;
        assert!(reply.detail.starts_with("Cancelled."), "{}", reply.detail);
        let project = temp.path().join("project");
        assert!(project.join("lock-released").is_file());
        assert!(gone(
            &std::fs::read_to_string(project.join("worker-pid")).unwrap()
        ));
        assert!(!manager.cancel(&job).await.unwrap().running);
    }

    #[cfg(target_os = "linux")]
    #[tokio::test]
    async fn timeout_interrupts_and_escalates() {
        let temp = tempfile::tempdir().unwrap();
        let (_sender, mut control) = Control::new(Duration::from_millis(500), Log::new([]));
        control.grace = process::Grace {
            interrupt: Duration::from_millis(300),
            terminate: Duration::from_millis(300),
        };
        let mut command = tokio::process::Command::new("/bin/sh");
        command.current_dir(temp.path()).args([
            "-c",
            "trap '' INT TERM; sleep 60 & echo $! > worker-pid; echo $$ > pid; echo started; wait",
        ]);
        let started = Instant::now();
        let result = process::run(command, &control, true).await;
        assert!(matches!(result, Err(process::Failure::TimedOut)));
        assert!(started.elapsed() < Duration::from_secs(10));
        assert!(control.output().contains("started"));
        for file in ["pid", "worker-pid"] {
            assert!(gone(
                &std::fs::read_to_string(temp.path().join(file)).unwrap()
            ));
        }
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn runtime_shutdown_interrupts_the_running_tool() {
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .enable_all()
            .build()
            .unwrap();
        let temp = runtime.block_on(async {
            let (temp, manager, req) = fixture(RELEASES_LOCK).await;
            let job = start(&manager, req).await;
            until(&manager, &job, |r| r.output.contains("ready")).await;
            temp
        });
        // The process ends right after this returns.
        drop(runtime);
        released(temp.path());
    }

    #[tokio::test]
    async fn cancel_and_status_do_not_wait_for_another_request() {
        let (_temp, manager, req) = fixture(RELEASES_LOCK).await;
        let job = start(&manager, req).await;
        until(&manager, &job, |r| r.output.contains("ready")).await;
        let busy = manager.state.lock().await;
        let reply = tokio::time::timeout(Duration::from_secs(2), async {
            manager.cancel(&job).await.unwrap();
            status(&manager, &job).await
        })
        .await
        .expect("waited for the state lock");
        assert!(reply.running && reply.detail.starts_with("Stopping"));
        drop(busy);
        let reply = until(&manager, &job, |r| !r.running).await;
        assert!(reply.detail.starts_with("Cancelled."), "{}", reply.detail);
    }

    #[cfg(target_os = "linux")]
    #[tokio::test]
    async fn cancelled_apply_is_only_interrupted_and_says_it_can_take_time() {
        let (temp, manager, mut req) = fixture("").await;
        let project = temp.path().join("project");
        for (name, script) in [
            (
                "plan",
                r#"for a; do case $a in -out=*) echo plan > "${a#-out=}";; esac; done"#,
            ),
            (
                "show",
                r#"echo '{"format_version":"1.2","applyable":true}'"#,
            ),
            (
                "apply",
                "trap 'echo aborted > aborted' TERM\ntrap 'echo saving; echo > state-saved; exit 1' INT\necho ready\nwhile :; do sleep 0.1; done",
            ),
        ] {
            std::fs::write(project.join(name), script).unwrap();
        }
        req.action = "plan".into();
        let job = start(&manager, req.clone()).await;
        let plan = until(&manager, &job, |r| !r.running).await;
        assert!(plan.detail.starts_with("Completed."), "{}", plan.detail);
        req.action = "apply".into();
        let job = start(&manager, req).await;
        until(&manager, &job, |r| r.output.contains("ready")).await;
        let reply = manager.cancel(&job).await.unwrap();
        assert!(reply.running && reply.detail.contains("10 minutes"));
        let reply = until(&manager, &job, |r| !r.running).await;
        assert!(reply.detail.starts_with("Cancelled."), "{}", reply.detail);
        assert!(project.join("state-saved").is_file());
        assert!(!project.join("aborted").exists());
    }

    #[tokio::test]
    async fn preflight_gives_up_quickly_on_a_tool_that_ignores_signals() {
        use std::os::unix::fs::PermissionsExt;
        let temp = tempfile::tempdir().unwrap();
        let git = temp.path().join("git");
        std::fs::write(
            &git,
            "#!/bin/sh\ntrap '' INT TERM\nwhile :; do sleep 0.1; done\n",
        )
        .unwrap();
        std::fs::set_permissions(&git, std::fs::Permissions::from_mode(0o700)).unwrap();
        let started = Instant::now();
        let report = tools::probe(&[temp.path().to_path_buf()]).await;
        assert!(started.elapsed() < Duration::from_secs(9));
        assert!(report[2].found && report[2].version.is_empty());
    }

    const PLAN: &str =
        r#"for a; do case $a in -out=*) echo plan > "${a#-out=}";; esac; done; echo planned"#;
    const SHOW: &str = r#"echo '{"format_version":"1.2","resource_changes":[{"address":"a.b","change":{"actions":["create"]}}]}'"#;

    /// A trusted project whose fake `terraform` inits, plans, shows and applies.
    async fn planned(initialized: bool) -> (tempfile::TempDir, Manager, Request) {
        let (temp, manager, mut req) =
            fixture("echo init ran; mkdir .terraform; echo locked > .terraform.lock.hcl").await;
        let project = temp.path().join("project");
        for (name, script) in [("plan", PLAN), ("show", SHOW), ("apply", "echo applied")] {
            std::fs::write(project.join(name), script).unwrap();
        }
        if initialized {
            std::fs::create_dir(project.join(".terraform")).unwrap();
        }
        req.action = "preview".into();
        (temp, manager, req)
    }

    async fn trust(manager: &Manager, req: &Request, on: bool) {
        let reply = manager
            .request(Request {
                action: "trust".into(),
                project: req.project.clone(),
                on,
                ..Default::default()
            })
            .await
            .unwrap();
        assert_eq!(reply.trusted, on);
    }

    async fn finished(manager: &Manager, req: &Request) -> Reply {
        let job = manager.request(req.clone()).await.unwrap().job;
        until(manager, &job, |r| !r.running).await
    }

    fn apply(req: &Request) -> Request {
        Request {
            action: "apply".into(),
            ..req.clone()
        }
    }

    #[tokio::test]
    async fn one_click_plans_and_apply_takes_only_the_reviewed_plan() {
        let (temp, manager, req) = planned(true).await;
        // `show -json` holds unmasked values. A value on its own line gets
        // past the redactor, so only not logging `show` keeps it out.
        std::fs::write(
            temp.path().join("project/show"),
            r#"echo '{"format_version":"1.2","resource_changes":[{"address":"a.b","change":{"actions":["create"],"after":{"input":[
"UNMASKED"
]}}}]}'"#,
        )
        .unwrap();
        let reply = finished(&manager, &req).await;
        assert!(!serde_json::to_string(&reply).unwrap().contains("UNMASKED"));
        let mut reader = manager.output(&reply.job, None).unwrap();
        while let Some(batch) = reader.next().await {
            assert!(!batch.items.iter().any(|line| line.contains("UNMASKED")));
        }
        assert!(
            reply.detail.starts_with("Completed. Plan ready: 1 to add"),
            "{}",
            reply.detail
        );
        assert!(reply.detail.contains("30 minutes"));
        assert!(reply.valid_for > 29 * 60);
        assert!(!reply.output.contains("init ran") && reply.output.contains("planned"));
        assert_eq!(reply.plan.unwrap().create, 1);

        let review = manager.request(apply(&req)).await.unwrap();
        assert!(!review.running && !review.digest.is_empty());
        assert_eq!(review.plan.unwrap().create, 1);
        assert_eq!(
            manager.request(apply(&req)).await.unwrap().digest,
            review.digest
        );
        let path = {
            let state = manager.state.lock().await;
            let saved = state.prepared.as_ref().unwrap();
            saved.plan.as_ref().unwrap().path.clone()
        };
        let mut approval = apply(&req);
        approval.ticket = manager.request(apply(&req)).await.unwrap().ticket;
        std::fs::write(&path, "another plan").unwrap();
        let error = manager.request(approval).await.unwrap_err().to_string();
        assert!(error.starts_with("Saved plan changed"), "{error}");

        std::fs::write(&path, "plan\n").unwrap();
        let job = start(&manager, apply(&req)).await;
        let reply = until(&manager, &job, |r| !r.running).await;
        assert!(reply.output.contains("applied"), "{}", reply.detail);
        assert_eq!(reply.valid_for, 0);
    }

    #[tokio::test]
    async fn init_runs_when_needed_and_its_failure_ends_the_run() {
        let (_temp, manager, req) = planned(false).await;
        let reply = finished(&manager, &req).await;
        assert!(reply.output.contains("init ran"), "{}", reply.detail);
        assert!(reply.detail.contains("Dependency lock file updated"));

        let (temp, manager, req) = planned(false).await;
        std::fs::write(temp.path().join("project/init"), "exit 1").unwrap();
        let reply = finished(&manager, &req).await;
        assert!(reply.detail.starts_with("Failed. terraform init failed."));
        assert!(reply.plan.is_none() && reply.valid_for == 0);
    }

    #[tokio::test]
    async fn a_plan_that_writes_the_lock_file_or_changes_nothing_cannot_be_applied() {
        let (temp, manager, req) = planned(true).await;
        std::fs::write(
            temp.path().join("project/plan"),
            format!("{PLAN}; echo other > .terraform.lock.hcl"),
        )
        .unwrap();
        let reply = finished(&manager, &req).await;
        assert!(
            reply.detail.starts_with("Failed. Files or tools changed"),
            "{}",
            reply.detail
        );
        assert!(manager.request(apply(&req)).await.is_err());

        let (temp, manager, req) = planned(true).await;
        std::fs::write(
            temp.path().join("project/show"),
            r#"echo '{"format_version":"1.2"}'"#,
        )
        .unwrap();
        let reply = finished(&manager, &req).await;
        assert_eq!(reply.detail, format!("Completed. {NO_CHANGES}"));
        assert_eq!(reply.valid_for, 0);
        let error = manager.request(apply(&req)).await.unwrap_err();
        assert_eq!(error.to_string(), NO_CHANGES);
    }

    #[tokio::test]
    async fn an_old_review_and_an_old_plan_are_refused() {
        let (_temp, manager, req) = planned(true).await;
        finished(&manager, &req).await;
        let mut approval = apply(&req);
        approval.ticket = manager.request(apply(&req)).await.unwrap().ticket;
        let age = |by: Duration| Instant::now().checked_sub(by).unwrap();
        manager.state.lock().await.review.as_mut().unwrap().created = age(REVIEW);
        assert!(manager.request(approval).await.unwrap_err().is::<Expired>());
        manager
            .state
            .lock()
            .await
            .prepared
            .as_mut()
            .unwrap()
            .created = age(PLAN_VALID);
        let error = manager.request(apply(&req)).await.unwrap_err();
        assert_eq!(error.to_string(), REDO);
    }

    #[tokio::test]
    async fn trust_is_stored_for_the_path_and_can_be_revoked() {
        let (_temp, manager, req) = planned(true).await;
        finished(&manager, &req).await;
        let mut read = req.clone();
        read.action = "read".into();
        assert!(manager.request(read.clone()).await.unwrap().trusted);
        trust(&manager, &req, false).await;
        assert!(!manager.request(read).await.unwrap().trusted);
        let error = manager.request(req.clone()).await.unwrap_err().to_string();
        assert!(error.starts_with("Trust this project"), "{error}");
        // Only the stored trust counts: a request cannot claim it.
        let claimed = serde_json::json!({"action": "preview", "trusted": true});
        assert!(serde_json::from_value::<Request>(claimed).is_err());
        let error = manager.request(apply(&req)).await.unwrap_err().to_string();
        assert!(error.starts_with("Confirm project trust"), "{error}");
    }

    #[tokio::test]
    async fn trust_revoked_during_init_stops_before_the_plan() {
        let (temp, manager, req) = planned(false).await;
        let project = temp.path().join("project");
        std::fs::write(
            project.join("init"),
            "mkdir .terraform; echo ready; while [ ! -e go ]; do sleep 0.05; done",
        )
        .unwrap();
        std::fs::write(project.join("plan"), "echo ran > planned").unwrap();
        let job = manager.request(req.clone()).await.unwrap().job;
        until(&manager, &job, |r| r.output.contains("ready")).await;
        trust(&manager, &req, false).await;
        std::fs::write(project.join("go"), "").unwrap();
        let reply = until(&manager, &job, |r| !r.running).await;
        assert_eq!(reply.detail, "Failed. Trust this project before planning.");
        assert!(!project.join("planned").exists());
    }

    #[tokio::test]
    async fn trust_revoked_while_the_inputs_are_read_stops_a_single_step() {
        let (_temp, manager, mut req) = planned(true).await;
        req.action = "init".into();
        req.ticket = manager.request(req.clone()).await.unwrap().ticket;
        let path = manager.project(&req.project).await.unwrap();
        let path = path.root.to_str().unwrap().to_owned();
        // The lock is fair: each turn lets the request take it once, and the
        // last one parks it after its first trust check.
        let mut held = manager.state.lock().await;
        let other = manager.clone();
        let running = tokio::spawn(async move { other.request(req).await });
        for _ in 0..2 {
            tokio::time::sleep(Duration::from_millis(100)).await;
            drop(held);
            held = manager.state.lock().await;
        }
        tokio::time::sleep(Duration::from_millis(500)).await;
        manager
            .store
            .set_project_trusted(&path, false)
            .await
            .unwrap();
        drop(held);
        let error = running.await.unwrap().unwrap_err().to_string();
        assert!(error.starts_with("Confirm project trust"), "{error}");
    }

    #[tokio::test]
    async fn three_deletions_are_three_entries() {
        let (temp, manager, req) = planned(true).await;
        std::fs::write(
            temp.path().join("project/show"),
            r#"echo '{"format_version":"1.2","resource_changes":[{"address":"a.b[0]","change":{"actions":["delete"]}},{"address":"a.b[1]","change":{"actions":["delete"]}},{"address":"a.b[2]","change":{"actions":["delete"]}}]}'"#,
        )
        .unwrap();
        let reply = finished(&manager, &req).await;
        assert_eq!(reply.plan.unwrap().delete, 3);
        assert_eq!(reply.changes.len(), 3);
        assert!(reply.changes.iter().all(|c| c.action == "delete"));
    }

    #[tokio::test]
    async fn drafts_of_equal_length_have_different_review_digests() {
        let (_temp, manager, mut req) = planned(true).await;
        req.action = "save".into();
        req.text = "a = 1".into();
        let first = manager.request(req.clone()).await.unwrap().digest;
        req.text = "a = 2".into();
        assert_ne!(manager.request(req).await.unwrap().digest, first);
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn links_outside_block_the_plan_except_in_dependency_folders() {
        let (temp, manager, req) = planned(true).await;
        let project = temp.path().join("project");
        std::fs::create_dir_all(project.join(".venv/bin")).unwrap();
        std::os::unix::fs::symlink("/bin/sh", project.join(".venv/bin/python")).unwrap();
        let reply = finished(&manager, &req).await;
        assert!(reply.detail.starts_with("Completed."), "{}", reply.detail);
        std::os::unix::fs::symlink(temp.path(), project.join("shared")).unwrap();
        let reply = finished(&manager, &req).await;
        assert_eq!(
            reply.detail,
            "Failed. Run blocked by a link that does not stay inside the project: shared"
        );
    }

    #[tokio::test]
    async fn each_phase_can_be_cancelled() {
        for (name, phase) in [
            ("init", "Initializing"),
            ("plan", "Planning"),
            ("show", "Reading the plan"),
        ] {
            let (temp, manager, req) = planned(name != "init").await;
            // Standard error: the output of `show` is never logged.
            std::fs::write(
                temp.path().join("project").join(name),
                "trap 'exit 1' INT; echo ready >&2; while :; do sleep 0.1; done",
            )
            .unwrap();
            let job = manager.request(req.clone()).await.unwrap().job;
            let reply = until(&manager, &job, |r| r.output.contains("ready")).await;
            assert_eq!(reply.phase, phase);
            assert_eq!(manager.busy()[0].label, "a Terraform plan");
            manager.cancel(&job).await.unwrap();
            let reply = until(&manager, &job, |r| !r.running).await;
            assert!(reply.detail.starts_with("Cancelled."), "{}", reply.detail);
            assert!(manager.busy().is_empty());
            assert!(manager.state.lock().await.prepared.is_none());
        }
    }

    #[tokio::test]
    async fn a_reloaded_page_attaches_to_the_running_job_and_can_still_read() {
        let (temp, manager, req) = planned(true).await;
        assert!(manager.status("").unwrap().job.is_empty());
        assert!(manager.output("", None).is_err());
        std::fs::write(
            temp.path().join("project/plan"),
            "trap 'exit 1' INT; echo first; echo second; while :; do sleep 0.1; done",
        )
        .unwrap();
        let job = manager.request(req.clone()).await.unwrap().job;
        until(&manager, &job, |r| r.output.contains("second")).await;
        let attached = manager.status("").unwrap();
        assert!(attached.running && attached.job == job);
        assert_eq!(
            (attached.project.as_str(), attached.file.as_str()),
            (req.project.as_str(), "main.tf")
        );
        let mut read = req.clone();
        read.action = "read".into();
        manager.request(read).await.unwrap();
        let error = manager.request(req).await.unwrap_err().to_string();
        assert!(error.starts_with("Wait for the running"), "{error}");

        let mut reader = manager.output("", Some(1)).unwrap();
        let batch = reader.next().await.unwrap();
        assert_eq!((batch.first, batch.items[0].as_str()), (1, "second"));
        manager.cancel(&job).await.unwrap();
        while reader.next().await.is_some() {}
        assert_eq!(reader.end().unwrap().code, "done");
        assert!(!manager.status("").unwrap().running);
        assert!(manager.output(&job, None).is_ok());
    }

    #[tokio::test]
    async fn the_stream_action_answers_with_a_ticket() {
        use crate::{router, streams, switches, tests::call, tests::state_at};
        let (temp, manager, req) = planned(true).await;
        let job = manager.request(req.clone()).await.unwrap().job;
        until(&manager, &job, |r| !r.running).await;
        let (mut state, token) = state_at(&temp.path().join("app.sqlite"), false).await;
        state.projects = manager;
        state.streams = streams::Gateway::new(switches(false, false, true));
        let app = router(state);
        let data = serde_json::json!({"action": "stream", "job": job, "from": 0});
        let (status, reply) = call(&app, &token, "POST", "/api/projects", data).await;
        assert_eq!(status, StatusCode::OK, "{reply}");
        assert!(reply["id"].is_string() && reply["ticket"].is_string());
    }

    #[tokio::test]
    async fn preflight_reports_path_version_and_missing_tools() {
        use std::os::unix::fs::PermissionsExt;
        let temp = tempfile::tempdir().unwrap();
        let git = temp.path().join("git");
        std::fs::write(&git, "#!/bin/sh\necho 'git version 9.9.9'\necho second\n").unwrap();
        std::fs::set_permissions(&git, std::fs::Permissions::from_mode(0o700)).unwrap();
        // Present but not executable.
        std::fs::write(temp.path().join("terraform"), "").unwrap();
        let dirs = [temp.path().to_path_buf()];
        let mut report = tools::probe(&dirs).await;
        // Another test forking during the write can briefly keep the file busy.
        for _ in 0..20 {
            if !report[2].version.is_empty() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
            report = tools::probe(&dirs).await;
        }
        assert_eq!(report[0].name, "terraform");
        assert!(!report[0].found && !report[1].found);
        assert!(report[2].found);
        assert_eq!(report[2].path, git.display().to_string());
        assert_eq!(report[2].version, "git version 9.9.9");
    }
}

/// Permission checks of the route, on every platform.
#[cfg(test)]
mod route_tests {
    use crate::{
        projects, router, streams, switches,
        tests::{app_enabled, call, state_at},
    };
    use axum::http::StatusCode;
    use serde_json::json;

    #[tokio::test]
    async fn project_files_and_tools_require_dedicated_permission() {
        let (app, token, path) = app_enabled(true).await;
        let url = "/api/projects";
        let data = json!({"action":"recent"});
        assert_eq!(
            call(&app, "wrong", "POST", url, data.clone()).await.0,
            StatusCode::UNAUTHORIZED
        );
        let (status, reply) = call(&app, &token, "POST", url, data).await;
        assert_eq!(status, StatusCode::FORBIDDEN);
        assert!(
            reply["error"]
                .as_str()
                .unwrap()
                .contains("--enable-projects")
        );
        drop(app);
        let _ = std::fs::remove_file(path);
    }

    #[tokio::test]
    async fn project_cancel_status_and_tools_follow_project_permission() {
        let url = "/api/projects";
        let actions = [
            json!({"action":"tools"}),
            json!({"action":"status","job":"missing"}),
            json!({"action":"cancel","job":"missing"}),
        ];
        let (app, token, path) = app_enabled(true).await;
        for data in &actions {
            assert_eq!(
                call(&app, "wrong", "POST", url, data.clone()).await.0,
                StatusCode::UNAUTHORIZED
            );
            let (status, reply) = call(&app, &token, "POST", url, data.clone()).await;
            assert_eq!(status, StatusCode::FORBIDDEN);
            assert!(
                reply["error"]
                    .as_str()
                    .unwrap()
                    .contains("--enable-projects")
            );
        }
        drop(app);

        let (mut state, token) = state_at(&path, false).await;
        state.projects = projects::Manager::new(&path, state.store.clone(), true);
        state.streams = streams::Gateway::new(switches(false, false, true));
        state.downloads = streams::Downloads::new(switches(false, false, true));
        let app = router(state);
        let [tools, unknown @ ..] = actions;
        let (status, reply) = call(&app, &token, "POST", url, tools).await;
        assert_eq!(status, StatusCode::OK);
        let names: Vec<_> = reply["tools"]
            .as_array()
            .unwrap()
            .iter()
            .map(|tool| {
                assert!(tool["found"].is_boolean());
                tool["name"].as_str().unwrap()
            })
            .collect();
        assert_eq!(names, ["terraform", "ansible-playbook", "git"]);
        for data in unknown {
            let (status, reply) = call(&app, &token, "POST", url, data).await;
            assert_eq!(status, StatusCode::BAD_REQUEST);
            assert_eq!(reply["error"], "Unknown or superseded run");
            assert!(reply.get("output").is_none());
        }
        drop(app);
        let _ = std::fs::remove_file(path);
    }
}
