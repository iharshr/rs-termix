//! When stats are taken. Sampling never asks and never dials: it borrows a
//! connection that is in use. Only Monitor, which holds one, and Show load
//! connect. Nothing here is stored or logged but the Monitor switch.

use super::{
    COLLECT, COMMAND, HISTORY, INTERVAL, MONITOR_INTERVAL, OUTPUT_LIMIT, PROCESS_OUTPUT_LIMIT,
    PROCESSES, Sample, TIMEOUT,
    parse::{self, ParseError},
    processes::{self, Processes},
};
use crate::{
    ssh::{
        self, EngineChoice, ExecOptions, Interaction, Lease, Purpose, SshError, StderrMode, Target,
    },
    streams::{End, Feed, Reader},
};
use rs_termix_core::{Endpoint, Store};
use serde::Serialize;
use std::{
    collections::{HashMap, VecDeque},
    sync::{Arc, Mutex, MutexGuard, Weak},
    time::{Duration, SystemTime, UNIX_EPOCH},
};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    sync::{Notify, Semaphore, watch},
    time::{Instant, sleep, timeout},
};

/// Also said for Quick Connect hosts.
pub(crate) const NEEDS_BUILTIN: &str = "Stats need the built-in SSH engine.";
const UNAVAILABLE: &str = "Stats are not available for this system";
const NOT_CONNECTED: &str = "Use Show load to see the processes.";
/// Monitor connects to this many hosts at a time.
const DIALS: usize = 4;
/// Minutes between the attempts of Monitor. The last one repeats.
const BACKOFF: [u32; 5] = [1, 2, 5, 15, 30];
const HOSTS_FEED: usize = 1024 * 1024;
const PROCESS_FEED: usize = 64 * 1024;

#[derive(Clone, Copy, Debug)]
pub(super) struct Timing {
    /// How often the schedule is looked at.
    pub tick: Duration,
    pub interval: Duration,
    pub monitor_interval: Duration,
    /// How long Show load holds its connection with no dashboard visible.
    pub linger: Duration,
    /// Monitor connects this long after the start, plus up to `spread`.
    pub first: Duration,
    pub spread: Duration,
    /// The unit of `BACKOFF`.
    pub minute: Duration,
    /// For one run of a script.
    pub timeout: Duration,
}
impl Default for Timing {
    fn default() -> Self {
        Self {
            tick: Duration::from_secs(1),
            interval: INTERVAL,
            monitor_interval: MONITOR_INTERVAL,
            linger: Duration::from_secs(60),
            first: Duration::from_secs(5),
            spread: Duration::from_secs(10),
            minute: Duration::from_secs(60),
            timeout: TIMEOUT,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) enum Phase {
    /// Not contacted: offers Show load.
    #[default]
    Idle,
    Connecting,
    /// A connection is there to sample.
    Live,
    /// Monitor tries again later.
    Waiting,
    /// Monitor stopped until the user connects.
    SignIn,
    /// The system has nothing this can read.
    Unavailable,
    /// The host uses system OpenSSH.
    Engine,
}

/// Oldest first, one entry per sample in each list. Shares are percentages.
#[derive(Clone, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct History {
    pub at: Vec<i64>,
    pub cpu: Vec<Option<f32>>,
    pub memory: Vec<Option<f32>>,
}

/// Everything about one host. A later one replaces an earlier one.
#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct HostStats {
    pub host_id: String,
    pub state: Phase,
    pub monitor: bool,
    /// The last one, also when the host is no longer connected.
    pub sample: Option<Sample>,
    pub history: History,
    pub message: Option<&'static str>,
}

struct Host {
    endpoint: Endpoint,
    /// Tells a job that the host it works for was replaced.
    generation: u64,
    phase: Phase,
    message: Option<&'static str>,
    monitor: bool,
    /// Monitor was refused and waits for the user.
    blocked: bool,
    failures: u32,
    /// Monitor does not connect before this.
    retry: Option<Instant>,
    due: Instant,
    busy: bool,
    /// Show load calls that are under way.
    asking: u32,
    /// Keeps a connection open, for Monitor or after Show load.
    held: Option<Lease>,
    show: bool,
    /// Of the connection that `parser` last read from.
    connection: Option<watch::Receiver<Option<SshError>>>,
    parser: parse::State,
    history: VecDeque<Sample>,
}
impl Host {
    fn new(endpoint: Endpoint, generation: u64) -> Self {
        Self {
            endpoint,
            generation,
            phase: Phase::Idle,
            message: None,
            monitor: false,
            blocked: false,
            failures: 0,
            retry: None,
            due: Instant::now(),
            busy: false,
            asking: 0,
            held: None,
            show: false,
            connection: None,
            parser: Default::default(),
            history: VecDeque::new(),
        }
    }
    fn view(&self) -> HostStats {
        let mut history = History::default();
        for sample in &self.history {
            history.at.push(sample.at);
            history.cpu.push(sample.cpu);
            history.memory.push(sample.memory.and_then(|m| {
                let used = m.used?;
                Some(parse::percent(used as f64, m.total as f64))
            }));
        }
        HostStats {
            host_id: self.endpoint.id.clone(),
            state: self.phase,
            monitor: self.monitor,
            sample: self.history.back().cloned(),
            history,
            message: self.message,
        }
    }
    fn set(&mut self, phase: Phase, message: Option<&'static str>) -> bool {
        let changed = self.phase != phase || self.message != message;
        (self.phase, self.message) = (phase, message);
        changed
    }
    /// A connection of Monitor failed or was lost.
    fn failed(&mut self, error: &SshError, timing: &Timing) {
        if error.retryable() {
            self.retry = Some(Instant::now() + delay(self.failures, timing.minute));
            self.failures = self.failures.saturating_add(1);
            self.set(Phase::Waiting, Some(error.message()));
        } else {
            self.blocked = true;
            self.retry = None;
            self.set(Phase::SignIn, Some(error.message()));
        }
    }
}

#[derive(Default)]
struct State {
    hosts: HashMap<String, Host>,
    /// One for each watching dashboard.
    feeds: Vec<Feed<HostStats>>,
    /// Since when no dashboard is visible.
    hidden: Option<Instant>,
    /// The schedule runs.
    running: bool,
    /// The saved hosts have to be read before the next step.
    resync: bool,
    /// Changes of the Monitor switch, so that an older reading is not applied.
    edits: u64,
    generation: u64,
}
impl State {
    /// The host with this destination, new if it had another one.
    fn host(&mut self, endpoint: &Endpoint) -> &mut Host {
        let current = self.hosts.get(&endpoint.id);
        if current.is_none_or(|h| h.endpoint != *endpoint) {
            self.generation += 1;
            let host = Host::new(endpoint.clone(), self.generation);
            self.hosts.insert(endpoint.id.clone(), host);
        }
        self.hosts
            .get_mut(&endpoint.id)
            .expect("inserted if it was missing")
    }
    fn publish(&self, id: &str) {
        if self.feeds.is_empty() {
            return;
        }
        if let Some(host) = self.hosts.get(id) {
            let view = host.view();
            for feed in &self.feeds {
                feed.push(view.clone(), size(&view));
            }
        }
    }
    fn watching(&mut self) -> bool {
        self.feeds.retain(|f| *f.readers().borrow() > 0);
        !self.feeds.is_empty()
    }
}
/// Roughly the bytes of its JSON form.
fn size(view: &HostStats) -> usize {
    512 + view.history.at.len() * 32
}

/// The wait after `failures` earlier ones, give or take a fifth.
fn delay(failures: u32, minute: Duration) -> Duration {
    let step = BACKOFF[(failures as usize).min(BACKOFF.len() - 1)];
    (minute * step).mul_f64(0.8 + 0.4 * random())
}
/// From 0 to 1.
fn random() -> f64 {
    let mut byte = [128];
    let _ = getrandom::fill(&mut byte);
    f64::from(byte[0]) / 255.0
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(|e| e.into_inner())
}

struct Inner {
    engine: ssh::Engine,
    timing: Timing,
    state: Mutex<State>,
    wake: Arc<Notify>,
    stop: watch::Sender<bool>,
    dials: Semaphore,
}

#[derive(Clone)]
pub(crate) struct Manager {
    inner: Arc<Inner>,
}

impl Manager {
    /// Starts nothing until monitored hosts or watchers exist.
    pub(crate) fn new(engine: ssh::Engine) -> Self {
        Self::with_timing(engine, Timing::default())
    }
    pub(super) fn with_timing(engine: ssh::Engine, timing: Timing) -> Self {
        let manager = Self {
            inner: Arc::new(Inner {
                engine,
                timing,
                state: Default::default(),
                wake: Default::default(),
                stop: watch::Sender::new(false),
                dials: Semaphore::new(DIALS),
            }),
        };
        // It ends at once unless a host is monitored.
        manager.inner.run(&mut lock(&manager.inner.state));
        manager
    }

    /// A visible dashboard holds one. It starts with what is known. A batch
    /// that skipped items is made whole with [`Manager::snapshot`].
    pub(crate) fn watch(&self) -> Reader<HostStats> {
        let feed = Feed::new(HOSTS_FEED);
        let reader = feed.read(None);
        let mut state = lock(&self.inner.state);
        if self.inner.stopped() {
            feed.close(stopping());
            return reader;
        }
        let now = Instant::now();
        for host in state.hosts.values_mut() {
            host.due = now;
            let view = host.view();
            feed.push(view.clone(), size(&view));
        }
        state.feeds.push(feed);
        state.hidden = None;
        state.resync = true;
        self.inner.run(&mut state);
        reader
    }

    /// The present state of every host that is known.
    pub(crate) fn snapshot(&self) -> Vec<HostStats> {
        let state = lock(&self.inner.state);
        state.hosts.values().map(Host::view).collect()
    }

    /// Why stats can never come from this host, if so.
    pub(crate) async fn refusal(&self, target: &Endpoint) -> Option<&'static str> {
        let target = Target::saved(target).ok()?;
        if target.host_id.is_none() {
            return Some(NEEDS_BUILTIN);
        }
        let route = self.inner.engine.route(&target).await;
        matches!(route, Ok(EngineChoice::System)).then_some(NEEDS_BUILTIN)
    }

    /// Show load and Sign in: may ask. A host on system OpenSSH is only marked
    /// as such.
    pub(crate) async fn connect(&self, endpoint: &Endpoint) -> Result<(), SshError> {
        let inner = &self.inner;
        if inner.stopped() {
            return Err(SshError::Cancelled);
        }
        let target = Target::saved(endpoint)?;
        if target.host_id.is_none() {
            return Err(SshError::HostInvalid);
        }
        let saved = inner.engine.store().get_host(&endpoint.id).await;
        let saved = saved.map_err(|_| SshError::Internal)?;
        if saved.as_ref().map(Endpoint::from).as_ref() != Some(endpoint) {
            return Err(SshError::HostChanged);
        }
        if inner.engine.route(&target).await? == EngineChoice::System {
            let mut state = lock(&inner.state);
            state.host(endpoint).set(Phase::Engine, Some(NEEDS_BUILTIN));
            state.publish(&endpoint.id);
            return Ok(());
        }
        let mut asking = {
            let mut state = lock(&inner.state);
            let host = state.host(endpoint);
            host.asking += 1;
            host.set(Phase::Connecting, None);
            let generation = host.generation;
            state.publish(&endpoint.id);
            Asking {
                inner,
                id: &endpoint.id,
                generation,
                error: None,
            }
        };
        let connected = async {
            let asked = inner
                .engine
                .connect(&target, Interaction::Ask(Purpose::Stats))
                .await?;
            // What is held never asks, also if it needs another connection.
            let held = inner.engine.connect(&target, Interaction::Silent).await?;
            drop(asked);
            Ok::<_, SshError>(held)
        }
        .await;
        let held = match connected {
            Ok(held) => held,
            Err(error) => {
                asking.error = Some(error.message());
                return Err(error);
            }
        };
        let mut state = lock(&inner.state);
        if inner.stopped() {
            return Err(SshError::Cancelled);
        }
        if !state.watching() {
            state.hidden = Some(Instant::now());
        }
        if let Some(host) = state.hosts.get_mut(&endpoint.id)
            && host.generation == asking.generation
        {
            host.held = Some(held);
            host.show = true;
            host.blocked = false;
            host.failures = 0;
            host.retry = None;
            host.due = Instant::now();
            host.set(Phase::Live, None);
            state.publish(&endpoint.id);
            inner.run(&mut state);
        }
        drop(state);
        Ok(())
    }

    /// The busiest processes, while the reader is held. It never dials.
    pub(crate) fn processes(&self, target: &Endpoint) -> Reader<Processes> {
        let feed = Feed::new(PROCESS_FEED);
        let reader = feed.read(None);
        match tokio::runtime::Handle::try_current() {
            Ok(runtime) if !self.inner.stopped() => {
                runtime.spawn(listing(self.inner.clone(), target.clone(), feed));
            }
            _ => feed.close(stopping()),
        }
        reader
    }

    pub(crate) async fn set_monitor(&self, target: &Endpoint, on: bool) -> anyhow::Result<()> {
        if on && let Some(reason) = self.refusal(target).await {
            anyhow::bail!(reason);
        }
        self.store().set_monitored(target, on).await?;
        let mut state = lock(&self.inner.state);
        if self.inner.stopped() {
            return Ok(());
        }
        state.edits += 1;
        let host = state.host(target);
        host.monitor = on;
        host.retry = None;
        host.failures = 0;
        host.due = Instant::now();
        // A refusal stays one until the user connects.
        if !on && !host.show {
            host.held = None;
            host.set(Phase::Idle, None);
        }
        if on && host.blocked {
            host.phase = Phase::SignIn;
        }
        state.publish(&target.id);
        self.inner.run(&mut state);
        Ok(())
    }

    /// Both runtimes call this when they stop.
    pub(crate) async fn shutdown(&self) {
        let mut state = lock(&self.inner.state);
        self.inner.stop.send_replace(true);
        for feed in state.feeds.drain(..) {
            feed.close(stopping());
        }
        // Drops what is held.
        state.hosts.clear();
    }

    fn store(&self) -> &Store {
        self.inner.engine.store()
    }
}

fn stopping() -> End {
    End::new("closed", "rs-termix is stopping")
}

/// A Show load under way. Ends it also when the request is dropped.
struct Asking<'a> {
    inner: &'a Inner,
    id: &'a str,
    generation: u64,
    error: Option<&'static str>,
}
impl Drop for Asking<'_> {
    fn drop(&mut self) {
        let mut state = lock(&self.inner.state);
        let Some(host) = state.hosts.get_mut(self.id) else {
            return;
        };
        if host.generation != self.generation {
            return;
        }
        host.asking = host.asking.saturating_sub(1);
        if host.asking == 0 && host.phase == Phase::Connecting {
            let phase = if host.blocked {
                Phase::SignIn
            } else {
                Phase::Idle
            };
            host.set(phase, self.error);
            state.publish(self.id);
        }
    }
}

impl Inner {
    fn stopped(&self) -> bool {
        *self.stop.borrow()
    }

    /// Start the schedule, or make it look now.
    fn run(self: &Arc<Self>, state: &mut State) {
        if state.running {
            self.wake.notify_one();
        } else if let Ok(runtime) = tokio::runtime::Handle::try_current() {
            state.running = true;
            state.resync = true;
            runtime.spawn(schedule(
                Arc::downgrade(self),
                self.wake.clone(),
                self.stop.subscribe(),
            ));
        }
    }

    /// Read the Monitor switches and, for a dashboard, the saved hosts.
    async fn sync(&self) {
        let (edits, watching) = {
            let mut state = lock(&self.state);
            state.resync = false;
            (state.edits, state.watching())
        };
        let store = self.engine.store();
        let Ok(monitored) = store.monitored_hosts().await else {
            return;
        };
        let saved = match watching {
            true => store.list_hosts().await.ok(),
            false => None,
        };
        let mut state = lock(&self.state);
        if state.edits != edits || self.stopped() {
            state.resync = true;
            return;
        }
        let now = Instant::now();
        for endpoint in &monitored {
            let host = state.host(endpoint);
            if !host.monitor {
                host.monitor = true;
                let wait = self.timing.first + self.timing.spread.mul_f64(random());
                host.retry = Some(now + wait);
                state.publish(&endpoint.id);
            }
        }
        let mut off = vec![];
        for (id, host) in &mut state.hosts {
            if host.monitor && !monitored.contains(&host.endpoint) {
                host.monitor = false;
                host.blocked = false;
                host.retry = None;
                if !host.show {
                    host.held = None;
                    host.set(Phase::Idle, None);
                }
                off.push(id.clone());
            }
        }
        for id in off {
            state.publish(&id);
        }
        if let Some(saved) = saved {
            let saved: HashMap<_, _> = saved
                .iter()
                .map(|h| (h.id.clone(), Endpoint::from(h)))
                .collect();
            state.hosts.retain(|id, _| saved.contains_key(id));
            for endpoint in saved.values() {
                let before = state.generation;
                state.host(endpoint);
                // A new or retargeted host: later looks may change nothing.
                if state.generation != before {
                    state.publish(&endpoint.id);
                }
            }
        }
    }

    /// Start what is due. False once there is nothing left to do.
    fn step(self: &Arc<Self>) -> bool {
        let mut state = lock(&self.state);
        if self.stopped() {
            return false;
        }
        let now = Instant::now();
        let watching = state.watching();
        if watching {
            state.hidden = None;
        }
        let expired = !watching && now >= *state.hidden.get_or_insert(now) + self.timing.linger;
        let every = match watching {
            true => self.timing.interval,
            false => self.timing.monitor_interval,
        };
        let mut released = vec![];
        for (id, host) in &mut state.hosts {
            if expired && host.show {
                host.show = false;
                if !host.monitor {
                    host.held = None;
                    host.set(Phase::Idle, None);
                    released.push(id.clone());
                }
            }
            let retry = host.monitor && host.held.is_none() && !host.blocked;
            let retry = retry && host.retry.is_some_and(|at| now >= at);
            if (watching || host.monitor) && !host.busy && (retry || now >= host.due) {
                host.busy = true;
                host.due = now + every;
                tokio::spawn(job(self.clone(), id.clone(), host.generation));
            }
        }
        for id in released {
            state.publish(&id);
        }
        state.running = watching || state.hosts.values().any(|h| h.monitor || h.show);
        state.running
    }

    /// Run `change` on the host unless it was replaced, and publish if it asks.
    fn update<T: Default>(
        &self,
        id: &str,
        generation: u64,
        change: impl FnOnce(&mut Host) -> (bool, T),
    ) -> T {
        let mut state = lock(&self.state);
        let host = state.hosts.get_mut(id);
        let Some(host) = host.filter(|h| h.generation == generation) else {
            return T::default();
        };
        let (changed, result) = change(host);
        if changed {
            state.publish(id);
        }
        result
    }
}

async fn schedule(inner: Weak<Inner>, wake: Arc<Notify>, mut stop: watch::Receiver<bool>) {
    let mut synced: Option<Instant> = None;
    loop {
        let Some(inner) = inner.upgrade() else {
            return;
        };
        let resync = lock(&inner.state).resync;
        if resync || synced.is_none_or(|at| at.elapsed() >= inner.timing.interval) {
            synced = Some(Instant::now());
            inner.sync().await;
        }
        if !inner.step() {
            return;
        }
        let tick = inner.timing.tick;
        drop(inner);
        tokio::select! {
            () = sleep(tick) => {}
            () = wake.notified() => {}
            changed = stop.changed() => if changed.is_err() {
                return;
            },
        }
    }
}

/// One look at one host.
async fn job(inner: Arc<Inner>, id: String, generation: u64) {
    let mut stop = inner.stop.subscribe();
    tokio::select! {
        biased;
        _ = stop.wait_for(|stop| *stop) => {}
        () = look(&inner, &id, generation) => {}
    }
    inner.update(&id, generation, |host| {
        host.busy = false;
        (false, ())
    });
}

async fn look(inner: &Inner, id: &str, generation: u64) {
    let endpoint = inner.update(id, generation, |host| {
        (false, (host.asking == 0).then(|| host.endpoint.clone()))
    });
    let Some(Ok(target)) = endpoint.as_ref().map(Target::saved) else {
        return;
    };
    match inner.engine.route(&target).await {
        Ok(EngineChoice::Builtin) => {}
        Ok(EngineChoice::System) => {
            inner.update(id, generation, |host| {
                (host.held, host.show, host.retry) = (None, false, None);
                (host.set(Phase::Engine, Some(NEEDS_BUILTIN)), ())
            });
            return;
        }
        Err(_) => return,
    }
    let dial = inner.update(id, generation, |host| {
        // What was held is gone.
        let lost = host.held.as_ref().and_then(|l| l.closed().borrow().clone());
        let mut changed = false;
        if let Some(error) = lost {
            (host.held, host.show) = (None, false);
            if host.monitor {
                host.failed(&error, &inner.timing);
                changed = true;
            } else {
                changed = host.set(Phase::Idle, Some(error.message()));
            }
        }
        let dial = host.monitor
            && host.held.is_none()
            && !host.blocked
            && host.retry.is_none_or(|at| Instant::now() >= at);
        (changed, dial)
    });
    if dial && !hold(inner, id, generation, &target).await {
        return;
    }
    sample(inner, id, generation, &target).await;
}

/// The connection of Monitor. False if there is nothing to sample.
async fn hold(inner: &Inner, id: &str, generation: u64, target: &Target) -> bool {
    let Ok(_turn) = inner.dials.acquire().await else {
        return false;
    };
    // The switch can have changed while waiting.
    let wanted = inner.update(id, generation, |host| {
        let wanted = host.monitor && host.asking == 0;
        (wanted && host.set(Phase::Connecting, None), wanted)
    });
    if !wanted {
        return false;
    }
    let result = inner.engine.connect(target, Interaction::Silent).await;
    inner.update(id, generation, |host| match result {
        _ if !host.monitor => (host.set(Phase::Idle, None), false),
        Ok(lease) => {
            host.held = Some(lease);
            (host.failures, host.retry) = (0, None);
            (host.set(Phase::Live, None), true)
        }
        Err(error) => {
            host.failed(&error, &inner.timing);
            (true, false)
        }
    })
}

async fn sample(inner: &Inner, id: &str, generation: u64, target: &Target) {
    let Some(lease) = inner.engine.borrow(target).await else {
        inner.update(id, generation, |host| {
            // It signed in with credentials that have changed since.
            if host.held.take().is_some() {
                host.show = false;
                host.retry = Some(Instant::now() + inner.timing.interval);
            }
            // Only the built-in engine gets here, so `Engine` is over too.
            let gone = matches!(host.phase, Phase::Live | Phase::Unavailable | Phase::Engine);
            let gone = gone || host.phase == Phase::Connecting && host.asking == 0;
            // A refusal of Monitor still waits for the user.
            let phase = match host.blocked {
                true => Phase::SignIn,
                false => Phase::Idle,
            };
            (gone && host.set(phase, None), ())
        });
        return;
    };
    let connection = lease.closed();
    let output = run(&lease, COLLECT, OUTPUT_LIMIT, inner.timing.timeout).await;
    drop(lease);
    let at = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs() as i64);
    inner.update(id, generation, |host| {
        // Somebody signed in, so a refusal of Monitor is over.
        if std::mem::take(&mut host.blocked) {
            (host.failures, host.retry) = (0, None);
        }
        if !(host.connection.as_ref()).is_some_and(|c| c.same_channel(&connection)) {
            host.parser = Default::default();
            host.connection = Some(connection);
        }
        let output = match output {
            Ok(output) => output,
            // Skipped. A lost connection shows at the next look.
            Err(SshError::ChannelRefused | SshError::Closed) => return (false, ()),
            Err(error) => return (host.set(Phase::Live, Some(error.message())), ()),
        };
        match parse::sample(&output, &mut host.parser, at, std::time::Instant::now()) {
            Ok(sample) => {
                if host.history.len() >= HISTORY {
                    host.history.pop_front();
                }
                host.history.push_back(sample);
                host.set(Phase::Live, None);
                (true, ())
            }
            Err(ParseError::Unavailable | ParseError::Unrecognised) => {
                (host.set(Phase::Unavailable, Some(UNAVAILABLE)), ())
            }
        }
    });
}

/// Run one of the fixed scripts. At most `limit` bytes of its output are read
/// and its error output is discarded.
pub(super) async fn run(
    lease: &Lease,
    script: &str,
    limit: usize,
    within: Duration,
) -> Result<Vec<u8>, SshError> {
    let run = async {
        let options = ExecOptions {
            stdin: true,
            stderr: StderrMode::Pipe,
        };
        let mut exec = lease.exec(COMMAND, options).await?;
        exec.stderr = None;
        if let Some(mut stdin) = exec.stdin.take() {
            // A command that does not read says so in its output or status.
            let _ = stdin.write_all(script.as_bytes()).await;
            let _ = stdin.shutdown().await;
        }
        let mut output = vec![];
        let stdout = exec.stdout.take().ok_or(SshError::Internal)?;
        stdout
            .take(limit as u64)
            .read_to_end(&mut output)
            .await
            .map_err(|_| SshError::Closed)?;
        // A full buffer is enough, however much more there is.
        if output.len() < limit {
            exec.wait().await?;
        }
        Ok(output)
    };
    timeout(within, run).await.unwrap_or(Err(SshError::Timeout))
}

/// Feeds one open process list until nobody reads it.
async fn listing(inner: Arc<Inner>, endpoint: Endpoint, feed: Feed<Processes>) {
    let mut stop = inner.stop.subscribe();
    let mut readers = feed.readers();
    let work = async {
        loop {
            match list(&inner, &endpoint).await {
                Ok(Some(list)) => {
                    let bytes = 1024;
                    feed.push(list, bytes);
                }
                Ok(None) => {}
                Err(end) => return end,
            }
            sleep(inner.timing.interval).await;
        }
    };
    let end = tokio::select! {
        biased;
        _ = stop.wait_for(|stop| *stop) => stopping(),
        _ = readers.wait_for(|readers| *readers == 0) => return,
        end = work => end,
    };
    feed.close(end);
}

/// One reading. `None` if it is to be skipped, an end if there will be none.
async fn list(inner: &Inner, endpoint: &Endpoint) -> Result<Option<Processes>, End> {
    let idle = || End::new("idle", NOT_CONNECTED);
    let target = Target::saved(endpoint).map_err(|_| idle())?;
    let route = inner.engine.route(&target).await;
    if target.host_id.is_none() || matches!(route, Ok(EngineChoice::System)) {
        return Err(End::new("engine", NEEDS_BUILTIN));
    }
    let lease = inner.engine.borrow(&target).await.ok_or_else(idle)?;
    let within = inner.timing.timeout;
    let Ok(output) = run(&lease, PROCESSES, PROCESS_OUTPUT_LIMIT, within).await else {
        return Ok(None);
    };
    let at = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs() as i64);
    match processes::processes(&output, at) {
        Ok(mut list) => {
            // Cut by the limit here rather than by the script.
            list.partial |= output.len() >= PROCESS_OUTPUT_LIMIT;
            Ok(Some(list))
        }
        Err(_) => Err(End::new("unavailable", UNAVAILABLE)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_backoff_grows_to_half_an_hour_with_jitter() {
        let minute = Duration::from_secs(60);
        for (failures, minutes) in [(0, 1), (1, 2), (2, 5), (3, 15), (4, 30), (99, 30)] {
            let base = minute * minutes;
            for _ in 0..20 {
                let wait = delay(failures, minute);
                assert!(wait >= base.mul_f64(0.79) && wait <= base.mul_f64(1.21));
            }
        }
    }
}
