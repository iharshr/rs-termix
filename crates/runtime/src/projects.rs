//! Projects are intentionally independent of profile sync, SSH and the Docker permission.
//! A single running job per runtime keeps runs, edits and approvals serialized.
mod files;
mod output;
mod process;
mod runner;
mod source;
mod tools;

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
use tokio::sync::{Mutex, watch};
use uuid::Uuid;

use output::Log;
use process::Control;
pub use tools::ToolStatus;

const TOOL_TIMEOUT: Duration = Duration::from_secs(1800);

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
    /// Redacted tool output for the local user. Never persist it or pass it to
    /// the assistant.
    #[serde(skip_serializing_if = "String::is_empty")]
    pub output: String,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub tools: Vec<ToolStatus>,
}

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
const UNKNOWN_RUN: &str = "Unknown or superseded run";
const REDO: &str = "Project, tool or options changed, or the preview expired. Generate a fresh plan or check first.";

fn lock(runs: &std::sync::Mutex<Runs>) -> std::sync::MutexGuard<'_, Runs> {
    runs.lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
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
    match app.projects.request(req).await {
        Ok(reply) => Json(reply).into_response(),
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
        "plan" => "terraform plan",
        "apply" => "terraform apply",
        _ => "the command",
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
            runs: Default::default(),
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

    fn status(&self, job: &str) -> Result<Reply> {
        let runs = self.runs();
        let mut reply = runs
            .job
            .as_ref()
            .filter(|(_, r)| r.job == job)
            .map(|(_, r)| r.clone())
            .context(UNKNOWN_RUN)?;
        if reply.running
            && let Some((_, control)) = &runs.running
        {
            reply.output = control.output();
        }
        Ok(reply)
    }

    fn runs(&self) -> std::sync::MutexGuard<'_, Runs> {
        lock(&self.runs)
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
        // These do not use the project state, so they do not wait for its lock.
        match req.action.as_str() {
            "cancel" => return self.cancel(&req.job).await,
            "status" => return self.status(&req.job),
            "tools" => {
                return Ok(Reply {
                    tools: self.preflight().await,
                    ..Default::default()
                });
            }
            _ => {}
        }
        let mut state = self.state.lock().await;
        if req.action == "recent" {
            return Ok(Reply {
                recent: self.store.project_paths(None).await?,
                ..Default::default()
            });
        }
        ensure!(
            !self.runs().job.as_ref().is_some_and(|(_, r)| r.running),
            "Wait for the running project job to finish"
        );
        if req.action == "connect" {
            let (project, detail, output) = files::connect(&self.base, &req, &self.tools).await?;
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
                output,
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
                    detail: format!("Running {} on this machine…", command(&req.action)),
                    ..Default::default()
                };
                let (sender, mut control) = Control::new(TOOL_TIMEOUT, Log::new(runner::secrets()));
                if req.action == "apply" {
                    control = control.for_apply();
                }
                *self.runs() = Runs {
                    job: Some((req.clone(), result.clone())),
                    running: Some((sender, control.clone())),
                };
                let shared = self.state.clone();
                let runs = self.runs.clone();
                tokio::spawn(async move {
                    let outcome = run(&project, &req, &tool, &stamp, plan, &control).await;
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
                                let runs = runs.clone();
                                tokio::spawn(async move {
                                    tokio::time::sleep(Duration::from_secs(600)).await;
                                    if let Some(shared) = weak.upgrade() {
                                        let mut state = shared.lock().await;
                                        if lock(&runs)
                                            .job
                                            .as_ref()
                                            .is_some_and(|(_, r)| r.job == key)
                                        {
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
                    reply.job = job;
                    reply.output = control.output();
                    *lock(&runs) = Runs {
                        job: Some((req, reply)),
                        running: None,
                    };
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

#[cfg(all(test, unix))]
mod tests {
    use super::*;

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
        req.action = "init".into();
        req.trusted = true;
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

        req.action = "ai".into();
        req.trusted = false;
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
            ("show", "echo '{}'"),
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
