//! Container statistics: one `stats` process per engine,
//! shared by all who watch it.
use super::{
    App, Manager,
    failure::Stderr,
    logline,
    logs::{self, GRACE, LOST, Streaming},
    sample::{self, STATS, StatsSample},
    select::Flavor,
    values::ContainerId,
};
use crate::streams::{self, Batch, End, Feed, Frames, Reader};
use anyhow::Result;
use rs_termix_core::{Endpoint, Store};
use serde::Serialize;
use std::{
    collections::{HashMap, VecDeque},
    sync::{Arc, LazyLock, Mutex, MutexGuard},
    time::Duration,
};
use tokio::{
    io::AsyncReadExt,
    time::{Instant, MissedTickBehavior, interval},
};

/// `docker::routes` merges this. The route is in [`logs`].
pub(super) fn routes() -> axum::Router<App> {
    axum::Router::new()
}

/// Samples kept of one container, about 5 minutes.
const HISTORY: usize = 150;
const HISTORY_CONTAINERS: usize = 200;
const KEPT: Duration = Duration::from_secs(5 * 60);
/// Docker writes twice a second. One sample in this time is kept.
const EVERY: Duration = Duration::from_millis(1800);
/// Every item of a viewer's feed counts as one, so this holds all history.
const FEED: usize = HISTORY * HISTORY_CONTAINERS + 8 * 1024;
const FAILED: &str = "Cannot read container statistics";

#[derive(Default)]
struct State {
    history: HashMap<ContainerId, VecDeque<(Instant, StatsSample)>>,
    viewers: Vec<Feed<StatsSample>>,
}

impl State {
    /// A new viewer, who first gets what is kept.
    fn join(&mut self) -> Reader<StatsSample> {
        let feed = Feed::new(FEED);
        let reader = feed.read(None);
        for samples in self.history.values() {
            for (at, sample) in samples {
                if at.elapsed() < KEPT {
                    feed.push(sample.clone(), 1);
                }
            }
        }
        self.viewers.push(feed);
        reader
    }

    fn record(&mut self, now: Instant, sample: StatsSample) {
        if !self.history.contains_key(&sample.id) && self.history.len() >= HISTORY_CONTAINERS {
            // The one that was silent longest makes room.
            let oldest = self
                .history
                .iter()
                .min_by_key(|(_, samples)| samples.back().map(|(at, _)| *at))
                .map(|(id, _)| id.clone());
            if let Some(oldest) = oldest {
                self.history.remove(&oldest);
            }
        }
        let samples = self.history.entry(sample.id.clone()).or_default();
        if samples
            .back()
            .is_some_and(|(at, _)| now.duration_since(*at) < EVERY)
        {
            return;
        }
        if samples.len() >= HISTORY {
            samples.pop_front();
        }
        samples.push_back((now, sample.clone()));
        for viewer in &self.viewers {
            viewer.push(sample.clone(), 1);
        }
    }

    /// Forgets viewers that left. True if none is left.
    fn prune(&mut self) -> bool {
        self.viewers.retain(|feed| *feed.readers().borrow() > 0);
        self.viewers.is_empty()
    }
}

type Session = Arc<Mutex<State>>;

static SESSIONS: LazyLock<Mutex<HashMap<String, Session>>> = LazyLock::new(Mutex::default);

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(|e| e.into_inner())
}

impl Manager {
    pub(crate) async fn stats(
        &self,
        store: &Store,
        host: Option<Endpoint>,
    ) -> Result<Reader<StatsSample>> {
        let target = logs::open(self, store, host).await?;
        let key = logs::engine_key(self, &target)?;
        if let Some(session) = lock(&SESSIONS).get(&key) {
            return Ok(lock(session).join());
        }
        let mut args = vec!["stats", "--no-trunc", "--format", STATS];
        if target.selected()?.info.flavor == Flavor::Podman {
            args.extend(["--interval", "2"]);
        }
        let mut process = Streaming::start(&target, &args, FAILED).await?;
        let session = Session::default();
        let reader = {
            let mut all = lock(&SESSIONS);
            // Another viewer was faster: ours is dropped, which ends it.
            if let Some(session) = all.get(&key) {
                return Ok(lock(session).join());
            }
            all.insert(key.clone(), session.clone());
            lock(&session).join()
        };
        let registry = self.registry.clone();
        tokio::spawn(async move {
            let _keep = registry;
            let errors = Stderr::drain(process.stderr.take());
            let end = watch(&key, &session, &mut process).await;
            let Some(ended) = end else { return };
            let end = match ended {
                Err(_) => End::new("closed", LOST),
                Ok(Ok(())) => End::new("done", "The engine ended the statistics."),
                Ok(Err(code)) => logs::ended(&target, code, &errors.text().await, FAILED),
            };
            let mut all = lock(&SESSIONS);
            all.remove(&key);
            for viewer in &lock(&session).viewers {
                viewer.close(end.clone());
            }
        });
        Ok(reader)
    }
}

type Waited = Result<Result<(), Option<i32>>, crate::ssh::SshError>;

/// Takes samples until the process ends. `None` if it was not watched any more,
/// and the session is gone.
async fn watch(key: &str, session: &Session, process: &mut Streaming) -> Option<Waited> {
    let mut stdout = process.stdout.take()?;
    let mut lines = logline::Lines::default();
    let mut chunk = vec![0; 16 * 1024];
    let mut left: Option<Instant> = None;
    let mut tick = interval(GRACE / 5);
    tick.set_missed_tick_behavior(MissedTickBehavior::Delay);
    loop {
        tokio::select! {
            read = stdout.read(&mut chunk) => {
                let Ok(read @ 1..) = read else { break };
                let now = Instant::now();
                let mut state = lock(session);
                for line in lines.push(&chunk[..read]) {
                    let text = String::from_utf8_lossy(&line.bytes);
                    if let Some(sample) = sample::parse(&text) {
                        state.record(now, sample);
                    }
                }
            }
            _ = tick.tick() => {
                // Both locks, so that nobody joins a session that leaves.
                let mut all = lock(&SESSIONS);
                if !lock(session).prune() {
                    left = None;
                } else if left.get_or_insert_with(Instant::now).elapsed() >= GRACE {
                    all.remove(key);
                    return None;
                }
            }
        }
    }
    Some(process.wait().await)
}

/// One sample as the page gets it.
#[derive(Serialize)]
struct Item {
    id: ContainerId,
    cpu: f64,
    memory: [u64; 2],
    network: [u64; 2],
    block: [u64; 2],
    pids: u64,
}

impl From<StatsSample> for Item {
    fn from(sample: StatsSample) -> Self {
        Self {
            id: sample.id,
            cpu: sample.cpu,
            memory: [sample.memory, sample.limit],
            network: [sample.received, sample.sent],
            block: [sample.read, sample.written],
            pids: sample.pids,
        }
    }
}

/// `{"type":"stats","items"}`. After a gap the newer items of a batch still
/// hold the present state of every running container.
pub(super) fn frames(reader: Reader<StatsSample>) -> Frames {
    streams::frames(reader, |batch: Batch<StatsSample>| {
        let items: Vec<Item> = batch.items.into_iter().map(Item::from).collect();
        streams::items("stats", &items)
    })
}

#[cfg(all(test, unix))]
mod tests {
    use crate::docker::logs::tests::{fake, id, stopped};

    #[tokio::test]
    async fn stats_run_one_process_for_all_viewers_and_end_after_them() {
        let row = format!(
            r#"["{}","1.50%","1MiB / 2MiB","1kB / 2kB","0B / 0B","3"]"#,
            id()
        );
        // A second sample at once is not kept.
        let script =
            format!("printf '\\033[H%s\\033[K\\n' '{row}'; echo '[\"--\"]'; echo '{row}'; hold");
        let docker = fake("stats", &script).await;
        let store = &docker.lab.store;
        let mut first = docker.manager.stats(store, None).await.unwrap();
        let batch = first.next().await.unwrap();
        assert_eq!(batch.items.len(), 1);
        assert_eq!((batch.items[0].cpu, batch.items[0].pids), (1.5, 3));
        // A viewer who comes later gets the history.
        let mut second = docker.manager.stats(store, None).await.unwrap();
        assert_eq!(second.next().await.unwrap().items.len(), 1);
        let started = docker.calls().matches("stats --no-trunc").count();
        assert_eq!(started, 1);
        drop((first, second));
        stopped(&docker).await;
    }
}
