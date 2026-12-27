//! Jobs: one per action that changes something. They lock objects, can be
//! found again after a reload and end a command on the server when cancelled.
use super::{SshError, failure::Failure, ssh_error};
use serde::Serialize;
use std::{
    collections::HashMap,
    fmt,
    future::Future,
    sync::{
        Arc, Mutex,
        atomic::{AtomicUsize, Ordering},
    },
    time::{Duration, Instant},
};
use tokio::{sync::watch, time::timeout};
use uuid::Uuid;

pub(super) const INTERNAL: &str = "Failed: internal error";
/// Jobs that bring nothing for this long say so.
pub(super) const QUIET: Duration = Duration::from_secs(300);
/// Running jobs, and ended ones that can still be read.
const ACTIVE: usize = 16;
const KEPT: usize = 64;
/// How long a stopped command may take to end.
pub(super) const STOP_WAIT: Duration = Duration::from_secs(15);

/// Why a command of a cancelled job ended.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Stopped {
    Cancelled,
    Unconfirmed,
}

impl fmt::Display for Stopped {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Cancelled => "Cancelled.",
            Self::Unconfirmed => {
                "The server did not confirm the stop. Check the engine before retrying."
            }
        })
    }
}
impl std::error::Error for Stopped {}

#[derive(Clone, Debug, Default, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Progress {
    pub(crate) phase: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) bytes: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) total: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) line: Option<String>,
}

/// Where a job says how far it is. The default goes nowhere.
#[derive(Clone, Default)]
pub(super) struct Report(Option<Arc<watch::Sender<(Progress, Instant)>>>);

impl Report {
    fn change(&self, change: impl FnOnce(&mut Progress)) {
        if let Some(sender) = &self.0 {
            sender.send_modify(|(progress, at)| {
                change(progress);
                *at = Instant::now();
            });
        }
    }

    pub(super) fn phase(&self, phase: &str) {
        self.change(|p| {
            p.phase = phase.into();
            p.line = None;
        });
    }

    /// One line of output, already cleaned.
    pub(super) fn line(&self, line: &str) {
        let line: String = line.chars().take(200).collect();
        self.change(|p| p.line = Some(line));
    }

    pub(super) fn bytes(&self, more: u64) {
        self.change(|p| p.bytes = Some(p.bytes.unwrap_or(0).saturating_add(more)));
    }
}

/// What a running job gives to the commands on its target.
#[derive(Clone)]
pub(super) struct JobContext {
    pub(super) cancel: watch::Receiver<bool>,
    pub(super) report: Report,
    pub(super) grace: Duration,
    /// Commands under the guard, which end by themselves when cancelled.
    guarded: Arc<AtomicUsize>,
    /// A helper container that may outlive its cancelled command.
    helper: Arc<Mutex<Option<String>>>,
    /// A volume that a restore created, and the token of its label.
    partial: Arc<Mutex<Option<(String, String)>>>,
}

impl Default for JobContext {
    fn default() -> Self {
        Self {
            cancel: watch::channel(false).1,
            report: Report::default(),
            grace: STOP_WAIT,
            guarded: Arc::default(),
            helper: Arc::default(),
            partial: Arc::default(),
        }
    }
}

pub(super) struct Guarded(Arc<AtomicUsize>);
impl Drop for Guarded {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::SeqCst);
    }
}

impl JobContext {
    pub(super) fn guarded(&self) -> Guarded {
        self.guarded.fetch_add(1, Ordering::SeqCst);
        Guarded(self.guarded.clone())
    }

    pub(super) fn helper(&self, name: Option<String>) {
        *self.helper.lock().unwrap() = name;
    }

    pub(super) fn partial(&self, volume: Option<(String, String)>) {
        *self.partial.lock().unwrap() = volume;
    }

    pub(super) fn take_helper(&self) -> Option<String> {
        self.helper.lock().unwrap().take()
    }

    pub(super) fn cancelled(&self) -> bool {
        *self.cancel.borrow()
    }
}

/// Ends when a cancel was asked for. Never without one.
pub(super) async fn cancelled(mut cancel: watch::Receiver<bool>) {
    if cancel.wait_for(|c| *c).await.is_err() {
        std::future::pending::<()>().await;
    }
}

/// The final message of a job.
#[derive(Clone, Debug)]
pub(super) struct Ended {
    pub(super) detail: String,
    pub(super) failed: bool,
    pub(super) code: Option<&'static str>,
    pub(super) ssh: Option<SshError>,
    /// Other engines to offer, when the account's own one does not answer.
    pub(super) engines: Vec<super::resolve::Found>,
    /// The containers that a one-click action changed.
    pub(super) rows: Vec<super::listing::ContainerRow>,
    /// Per object, when there are several.
    pub(super) results: Vec<Outcome>,
}

impl Ended {
    pub(super) fn done(detail: String) -> Self {
        Self {
            detail,
            failed: false,
            code: None,
            ssh: None,
            engines: Vec::new(),
            rows: Vec::new(),
            results: Vec::new(),
        }
    }

    pub(super) fn stopped(detail: String) -> Self {
        Self {
            failed: true,
            ..Self::done(detail)
        }
    }

    /// `cause` is the error that the message is about.
    pub(super) fn failed(detail: String, cause: &anyhow::Error) -> Self {
        let ssh = ssh_error(cause);
        let failure = cause.downcast_ref::<Failure>();
        Self {
            code: ssh
                .map(SshError::code)
                .or_else(|| failure.map(|f| f.kind.code())),
            ssh: ssh.cloned(),
            engines: failure.map(|f| f.engines.clone()).unwrap_or_default(),
            ..Self::stopped(detail)
        }
    }
}

/// Run `work`, and stop it when a cancel arrives. A command under the guard ends
/// itself and is waited for. Anything else is dropped at once.
pub(super) async fn drive<T>(
    context: &JobContext,
    cancelled_end: T,
    unconfirmed: T,
    work: impl Future<Output = T>,
) -> T {
    tokio::pin!(work);
    tokio::select! {
        biased;
        ended = &mut work => return ended,
        () = cancelled(context.cancel.clone()) => {}
    }
    if context.guarded.load(Ordering::SeqCst) > 0 {
        // The runner gives up after `grace` itself.
        let wait = context.grace + Duration::from_secs(5);
        return timeout(wait, &mut work).await.unwrap_or(unconfirmed);
    }
    cancelled_end
}

/// What a job locks, on one engine of one target.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum Object {
    /// Containers, volumes and networks by ID or name.
    Items(Vec<String>),
    Project(String),
    Images,
    /// Prune, archives and the Compose update: everything.
    Engine,
}

impl Object {
    fn blocks(&self, other: &Self) -> bool {
        if let (Self::Items(mine), Self::Items(theirs)) = (self, other) {
            return mine.iter().any(|item| theirs.contains(item));
        }
        *self == Self::Engine || *other == Self::Engine || self == other
    }
}

pub(super) struct Spec {
    /// Which host, as the requests name it.
    pub(super) host: Option<rs_termix_core::Endpoint>,
    /// Which engine of it.
    pub(super) engine: String,
    pub(super) object: Object,
    /// Such as "Pull demo:stable".
    pub(super) label: String,
    /// For the question before the app closes: "a Docker image pull".
    pub(super) busy: &'static str,
    /// Pull and archive jobs say when they make no progress.
    pub(super) watched: bool,
}

struct Job {
    spec: Spec,
    cancel: watch::Sender<bool>,
    result: watch::Receiver<Option<Ended>>,
    progress: watch::Receiver<(Progress, Instant)>,
    waited: Instant,
    number: u64,
    partial: Arc<Mutex<Option<(String, String)>>>,
}

impl Job {
    fn running(&self) -> bool {
        self.result.borrow().is_none()
    }

    fn view(&self, id: &str) -> View {
        let ended = self.result.borrow().clone();
        let (progress, at) = self.progress.borrow().clone();
        let running = ended.is_none();
        let stalled = running && self.spec.watched && at.max(self.waited).elapsed() >= QUIET;
        let failed = ended.as_ref().is_some_and(|e| e.failed);
        let partial = self.partial.lock().unwrap().clone();
        View {
            partial: partial.filter(|_| failed).map(|(volume, _)| volume),
            id: id.into(),
            label: self.spec.label.clone(),
            running,
            stalled,
            detail: match &ended {
                Some(ended) => ended.detail.clone(),
                None if stalled => "No progress for 5 minutes".into(),
                None => progress.phase.clone(),
            },
            code: ended.as_ref().and_then(|e| e.code),
            results: ended.map(|e| e.results).unwrap_or_default(),
            progress,
        }
    }
}

/// What happened to one of several objects.
#[derive(Clone, Debug, Serialize)]
pub(crate) struct Outcome {
    pub(crate) id: String,
    pub(crate) name: String,
    pub(crate) ok: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) error: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) code: Option<&'static str>,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct View {
    pub(crate) id: String,
    pub(crate) label: String,
    pub(crate) running: bool,
    pub(crate) stalled: bool,
    pub(crate) detail: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) code: Option<&'static str>,
    pub(crate) progress: Progress,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub(crate) results: Vec<Outcome>,
    /// A volume that a failed restore left behind and that can be removed.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) partial: Option<String>,
}

#[derive(Debug, PartialEq, Eq)]
pub(super) enum Refusal {
    /// The job in the way.
    Locked(String),
    TooMany,
}

#[derive(Default)]
pub(super) struct Jobs {
    jobs: HashMap<String, Job>,
    count: u64,
}

pub(super) struct Started {
    pub(super) id: String,
    pub(super) result: watch::Receiver<Option<Ended>>,
}

impl Jobs {
    /// Register a job and run `make`. A panic ends it as [`INTERNAL`].
    pub(super) fn start<F>(
        &mut self,
        spec: Spec,
        grace: Duration,
        make: impl FnOnce(JobContext) -> F,
    ) -> Result<Started, Refusal>
    where
        F: Future<Output = Ended> + Send + 'static,
    {
        let running = |job: &&Job| job.running();
        if let Some(job) = self.jobs.values().filter(running).find(|job| {
            job.spec.host == spec.host
                && job.spec.engine == spec.engine
                && job.spec.object.blocks(&spec.object)
        }) {
            return Err(Refusal::Locked(job.spec.label.clone()));
        }
        if self.jobs.values().filter(running).count() >= ACTIVE {
            return Err(Refusal::TooMany);
        }
        while self.jobs.len() >= KEPT {
            let oldest = self
                .jobs
                .iter()
                .filter(|(_, job)| !job.running())
                .min_by_key(|(_, job)| job.number)
                .map(|(id, _)| id.clone());
            let Some(oldest) = oldest else { break };
            self.jobs.remove(&oldest);
        }
        let (cancel, cancelled) = watch::channel(false);
        let (done, result) = watch::channel(None);
        let start = Progress {
            phase: "Docker operation running…".into(),
            ..Progress::default()
        };
        let (report, progress) = watch::channel((start, Instant::now()));
        let context = JobContext {
            cancel: cancelled,
            report: Report(Some(Arc::new(report))),
            grace,
            ..JobContext::default()
        };
        let partial = context.partial.clone();
        let work = tokio::spawn(make(context));
        tokio::spawn(async move {
            let ended = work
                .await
                .unwrap_or_else(|_| Ended::stopped(INTERNAL.into()));
            let _ = done.send(Some(ended));
        });
        let id = Uuid::new_v4().to_string();
        self.count += 1;
        self.jobs.insert(
            id.clone(),
            Job {
                spec,
                cancel,
                result: result.clone(),
                progress,
                waited: Instant::now(),
                number: self.count,
                partial,
            },
        );
        Ok(Started { id, result })
    }

    fn of(&mut self, host: &Option<rs_termix_core::Endpoint>, id: &str) -> Option<&mut Job> {
        self.jobs.get_mut(id).filter(|job| job.spec.host == *host)
    }

    pub(super) fn view(
        &mut self,
        host: &Option<rs_termix_core::Endpoint>,
        id: &str,
    ) -> Option<View> {
        Some(self.of(host, id)?.view(id))
    }

    pub(super) fn cancel(&mut self, host: &Option<rs_termix_core::Endpoint>, id: &str) {
        if let Some(job) = self.of(host, id) {
            let _ = job.cancel.send(true);
        }
    }

    pub(super) fn keep_waiting(&mut self, host: &Option<rs_termix_core::Endpoint>, id: &str) {
        if let Some(job) = self.of(host, id) {
            job.waited = Instant::now();
        }
    }

    /// The jobs of one target, newest first.
    pub(super) fn list(&self, host: &Option<rs_termix_core::Endpoint>) -> Vec<View> {
        let mut jobs: Vec<_> = self
            .jobs
            .iter()
            .filter(|(_, job)| job.spec.host == *host)
            .collect();
        jobs.sort_by_key(|(_, job)| std::cmp::Reverse(job.number));
        jobs.into_iter().map(|(id, job)| job.view(id)).collect()
    }

    /// The label token of a volume that a failed restore of this engine left.
    pub(super) fn left_behind(
        &self,
        host: &Option<rs_termix_core::Endpoint>,
        engine: &str,
        volume: &str,
    ) -> Option<String> {
        let failed = self.jobs.values().filter(|job| {
            job.spec.host == *host
                && job.spec.engine == engine
                && job.result.borrow().as_ref().is_some_and(|e| e.failed)
        });
        failed
            .filter_map(|job| {
                let partial = job.partial.lock().unwrap().clone();
                let (_, token) = partial.filter(|(name, _)| name == volume)?;
                Some((job.number, token))
            })
            .max_by_key(|(number, _)| *number)
            .map(|(_, token)| token)
    }

    /// The nouns of the jobs that run.
    pub(super) fn busy(&self) -> Vec<&'static str> {
        let mut jobs: Vec<_> = self.jobs.values().filter(|job| job.running()).collect();
        jobs.sort_by_key(|job| job.number);
        jobs.into_iter().map(|job| job.spec.busy).collect()
    }

    #[cfg(test)]
    pub(super) fn age(&mut self, id: &str, by: Duration) {
        if let Some(job) = self.jobs.get_mut(id) {
            job.waited -= by;
            let (progress, at) = job.progress.borrow().clone();
            let (sender, receiver) = watch::channel((progress, at - by));
            drop(sender);
            job.progress = receiver;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn spec(object: Object, watched: bool) -> Spec {
        Spec {
            host: None,
            engine: "unix:///engine.sock".into(),
            object,
            label: "Pull demo".into(),
            busy: "a Docker image pull",
            watched,
        }
    }

    async fn ended(started: Started) -> Ended {
        let mut result = started.result;
        let ended = result.wait_for(Option::is_some).await.unwrap();
        ended.clone().unwrap()
    }

    #[tokio::test]
    async fn objects_are_locked_one_by_one_and_the_engine_all_at_once() {
        let mut jobs = Jobs::default();
        let mut start = |object| {
            jobs.start(spec(object, false), STOP_WAIT, |_| {
                std::future::pending::<Ended>()
            })
            .map(drop)
        };
        let web = || Object::Items(vec!["web".into()]);
        start(web()).unwrap();
        start(Object::Items(vec!["db".into()])).unwrap();
        start(Object::Images).unwrap();
        for held in [web(), Object::Images, Object::Engine] {
            assert_eq!(start(held), Err(Refusal::Locked("Pull demo".into())));
        }
        // The engine lock holds everything, on that engine only.
        let mut other = spec(Object::Engine, false);
        other.engine = "unix:///other.sock".into();
        jobs.start(other, STOP_WAIT, |_| std::future::pending::<Ended>())
            .map(drop)
            .unwrap();
        assert_eq!(jobs.busy().len(), 4);
    }

    #[tokio::test]
    async fn a_job_that_panics_ends_and_frees_its_lock() {
        let mut jobs = Jobs::default();
        let broken = async { panic!("synthetic") };
        let started = jobs
            .start(spec(Object::Images, false), STOP_WAIT, |_| broken)
            .ok()
            .unwrap();
        let id = started.id.clone();
        assert_eq!(ended(started).await.detail, INTERNAL);
        assert!(!jobs.view(&None, &id).unwrap().running);
        let next = jobs.start(spec(Object::Images, false), STOP_WAIT, |_| async {
            Ended::done("done".into())
        });
        assert_eq!(ended(next.ok().unwrap()).await.detail, "done");
        assert_eq!(jobs.list(&None).len(), 2);
    }

    #[tokio::test]
    async fn a_quiet_job_says_so_and_is_never_ended_for_it() {
        let mut jobs = Jobs::default();
        let started = jobs.start(spec(Object::Images, true), STOP_WAIT, |_| {
            std::future::pending::<Ended>()
        });
        let id = started.ok().unwrap().id;
        assert!(!jobs.view(&None, &id).unwrap().stalled);
        jobs.age(&id, QUIET);
        let view = jobs.view(&None, &id).unwrap();
        assert!(view.stalled && view.running);
        assert_eq!(view.detail, "No progress for 5 minutes");
        jobs.keep_waiting(&None, &id);
        assert!(!jobs.view(&None, &id).unwrap().stalled);
    }
}
