//! The dashboard page: server cards fed by
//! the stats manager and every saved host in one list. Streams are read only
//! while the page is on screen, and nothing here ever asks for a password:
//! only "Show load" and "Sign in" may, through the engine's prompts.
use super::{
    Client, DashRow, DashboardUi, DockerUi, MainWindow, ProcRow, ServerCard, destinations, rows,
};
use crate::stats::{HostStats, Phase, processes::Processes};
use rs_termix_core::{Endpoint, Host};
use slint::{ComponentHandle, Model, ModelRc, VecModel};
use std::{
    collections::{HashMap, HashSet},
    path::PathBuf,
    rc::Rc,
    time::{SystemTime, UNIX_EPOCH},
};
use tokio::{sync::mpsc, task::AbortHandle};

/// Older than this, in seconds, the figures are not shown as live.
const STALE: i64 = 20;
const SPARK: usize = 30;

#[derive(Default)]
pub(super) struct State {
    stats: HashMap<String, HostStats>,
    /// Hosts the user asked for: they keep their card.
    asked: HashSet<String>,
    loading: HashSet<String>,
    switching: HashSet<String>,
    errors: HashMap<String, String>,
    /// The host stream, while the page is on screen.
    stream: Option<AbortHandle>,
    detail: String,
    /// The process stream of the open detail.
    procs: Option<(String, AbortHandle)>,
    list: Option<Processes>,
    /// Hosts whose Monitor question was answered with yes.
    consented: Vec<String>,
    consent_file: PathBuf,
    filter: String,
    sort: i32,
    /// The hosts with a connection, as the rows show them.
    dots: HashSet<String>,
    tick: Option<Rc<slint::Timer>>,
}

/// Text from a server or a saved profile, made safe to show.
pub(super) fn clean(text: &str) -> String {
    text.chars()
        .filter(|c| {
            !c.is_control()
                && !matches!(c, '\u{061c}' | '\u{200e}' | '\u{200f}'
                    | '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}')
        })
        .collect()
}

fn bytes(value: u64) -> String {
    let units = ["bytes", "KiB", "MiB", "GiB", "TiB", "PiB"];
    let mut size = value as f64;
    let mut unit = 0;
    while size >= 1023.5 && unit < units.len() - 1 {
        size /= 1024.0;
        unit += 1;
    }
    match unit {
        0 => format!("{value} bytes"),
        _ if size < 100.0 => format!("{size:.1} {}", units[unit]),
        _ => format!("{size:.0} {}", units[unit]),
    }
}

/// The two largest parts: "3 d 4 h", "2 min 5 s".
pub(super) fn duration(seconds: u64) -> String {
    let parts = [
        (seconds / 86400, "d"),
        (seconds / 3600 % 24, "h"),
        (seconds / 60 % 60, "min"),
        (seconds % 60, "s"),
    ];
    let first = parts.iter().position(|p| p.0 > 0).unwrap_or(3);
    let words: Vec<_> = parts[first..]
        .iter()
        .take(2)
        .filter(|p| p.0 > 0)
        .map(|(n, unit)| format!("{n} {unit}"))
        .collect();
    if words.is_empty() {
        "0 s".into()
    } else {
        words.join(" ")
    }
}

fn now() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs() as i64)
}

fn spark(values: &[Option<f32>]) -> String {
    const BARS: [char; 8] = ['▁', '▂', '▃', '▄', '▅', '▆', '▇', '█'];
    values[values.len().saturating_sub(SPARK)..]
        .iter()
        .map(|v| match v {
            Some(v) => BARS[((v.clamp(0.0, 100.0) / 100.0) * 7.0).round() as usize],
            None => ' ',
        })
        .collect()
}

/// The card of one host. `connected` is whether the stream is open.
fn card(host: &Host, state: &State, connected: bool, at: i64) -> ServerCard {
    let stat = state.stats.get(&host.id);
    let loading = state.loading.contains(&host.id);
    let phase = if loading {
        Phase::Connecting
    } else {
        stat.map_or(Phase::Idle, |s| s.state)
    };
    let sample = stat
        .and_then(|s| s.sample.as_ref())
        .filter(|_| !matches!(phase, Phase::Engine | Phase::Unavailable));
    let age = sample.map_or(0, |s| (at - s.at).max(0));
    let stale = sample.is_some() && (phase != Phase::Live || !connected || age > STALE);
    let status = match phase {
        Phase::Idle => "Not connected",
        Phase::Connecting => "Connecting…",
        Phase::Live if stale => "Old figures",
        Phase::Live if sample.is_some() => "Live",
        Phase::Live => "Reading the load…",
        Phase::Waiting => "Unreachable. rs-termix tries again later.",
        Phase::SignIn => "Sign in to resume",
        Phase::Unavailable => "Not available for this system",
        Phase::Engine => "Live load needs the built-in engine here.",
    };
    let dot = match phase {
        Phase::Live if !stale => 1,
        Phase::Connecting => 2,
        Phase::Waiting | Phase::SignIn => 3,
        _ if stale => 3,
        _ => 0,
    };
    let error = state
        .errors
        .get(&host.id)
        .filter(|_| phase != Phase::Engine);
    let message = stat
        .and_then(|s| s.message)
        .filter(|_| !matches!(phase, Phase::Engine | Phase::Unavailable));
    let note = match error {
        Some(error) => error.clone(),
        None => message.unwrap_or_default().to_owned(),
    };
    let share = |usage: Option<crate::stats::Usage>| {
        usage
            .and_then(|u| Some((u.used? as f64, u.total)))
            .filter(|(_, total)| *total > 0)
            .map_or(0.0, |(used, total)| (used / total as f64 * 100.0) as f32)
    };
    let amount = |usage: Option<crate::stats::Usage>| match usage {
        Some(u) => format!("{} of {}", u.used.map_or("—".into(), bytes), bytes(u.total)),
        None => "—".into(),
    };
    let cpu = sample.and_then(|s| s.cpu);
    let cores = sample.and_then(|s| s.cores).map_or(String::new(), |n| {
        format!(" of {n} {}", if n == 1 { "core" } else { "cores" })
    });
    let button = match phase {
        Phase::SignIn => "Sign in",
        Phase::Live | Phase::Engine => "",
        _ => "Show load",
    };
    ServerCard {
        id: host.id.as_str().into(),
        name: clean(&host.name).into(),
        os: clean(sample.and_then(|s| s.os.as_deref()).unwrap_or_default()).into(),
        status: status.into(),
        dot,
        updated: match sample {
            Some(_) if age == 0 => "Updated now".into(),
            Some(_) => format!("Updated {} ago", duration(age as u64)).into(),
            None => Default::default(),
        },
        note: note.into(),
        error: error.is_some(),
        cpu: format!("{}{cores}", cpu.map_or("—".into(), |v| format!("{v:.0}%"))).into(),
        memory: amount(sample.and_then(|s| s.memory)).into(),
        disk: amount(sample.and_then(|s| s.disk)).into(),
        cpu_share: cpu.unwrap_or(0.0),
        memory_share: share(sample.and_then(|s| s.memory)),
        disk_share: share(sample.and_then(|s| s.disk)),
        load: sample
            .and_then(|s| s.load)
            .map_or("—".into(), |l| {
                format!("{:.2} {:.2} {:.2}", l[0], l[1], l[2])
            })
            .into(),
        network: sample
            .and_then(|s| s.network)
            .map_or("—".into(), |n| {
                format!("in {}/s, out {}/s", bytes(n.received), bytes(n.sent))
            })
            .into(),
        uptime: sample
            .and_then(|s| s.uptime)
            .map_or("—".into(), duration)
            .into(),
        history: sample
            .and(stat)
            .map_or_else(String::new, |s| spark(&s.history.cpu))
            .into(),
        figures: sample.is_some(),
        dimmed: stale,
        monitor: stat.is_some_and(|s| s.monitor),
        switching: state.switching.contains(&host.id),
        loading,
        button: button.into(),
        open: state.detail == host.id,
    }
}

/// Keep the model while its length holds, so that only what changed is drawn.
fn keep<T: Clone + PartialEq + 'static>(model: ModelRc<T>, next: Vec<T>) -> Option<ModelRc<T>> {
    if model.row_count() != next.len() {
        return Some(ModelRc::new(VecModel::from(next)));
    }
    for (index, row) in next.into_iter().enumerate() {
        if model.row_data(index).as_ref() != Some(&row) {
            model.set_row_data(index, row);
        }
    }
    None
}

impl Client {
    pub(super) fn install_dashboard(&self, ui: &MainWindow) {
        ui.global::<DashboardUi>().on_action(
            self.handler(|client, ui, _, name, arg| client.dashboard_action(ui, name, arg)),
        );
        self.count_uptime(ui);
        ui.set_activity("Your activity appears here as you work.".into());
        let mut file = self.db.as_os_str().to_owned();
        file.push(".monitor-asked.json");
        let timer = Rc::new(slint::Timer::default());
        let client = self.clone();
        timer.start(
            slint::TimerMode::Repeated,
            std::time::Duration::from_secs(1),
            move || {
                if let Some(ui) = client.ui.upgrade() {
                    client.dashboard_sync(&ui);
                }
            },
        );
        let mut state = self.dashboard_state.borrow_mut();
        state.consent_file = file.into();
        state.consented = std::fs::read(&state.consent_file)
            .ok()
            .filter(|b| b.len() <= 1 << 20)
            .and_then(|b| serde_json::from_slice(&b).ok())
            .unwrap_or_default();
        state.tick = Some(timer);
    }

    fn dashboard_action(&self, ui: &MainWindow, name: &str, arg: &str) {
        match name {
            "show-load" => self.show_load(ui, arg),
            "detail" => {
                {
                    let mut state = self.dashboard_state.borrow_mut();
                    state.detail = if state.detail == arg {
                        String::new()
                    } else {
                        arg.into()
                    };
                    state.list = None;
                    if let Some((_, task)) = state.procs.take() {
                        task.abort();
                    }
                }
                self.dashboard_sync(ui);
            }
            "monitor" => {
                if self
                    .dashboard_state
                    .borrow()
                    .consented
                    .iter()
                    .any(|id| id == arg)
                {
                    self.set_monitor(ui, arg, true);
                } else if let Some(host) = self.host(arg) {
                    let pane = ui.global::<DashboardUi>();
                    pane.set_ask_name(clean(&host.name).into());
                    pane.set_ask_error("".into());
                    pane.set_ask_id(arg.into());
                }
            }
            "monitor-off" => self.set_monitor(ui, arg, false),
            "monitor-confirm" => {
                let id = ui.global::<DashboardUi>().get_ask_id().to_string();
                self.set_monitor(ui, &id, true);
            }
            "monitor-cancel" => ui.global::<DashboardUi>().set_ask_id("".into()),
            "filter" => {
                self.dashboard_state.borrow_mut().filter = arg.into();
                ui.global::<DashboardUi>().set_filter(arg.into());
                self.show_dashboard_hosts(ui);
            }
            "sort" => {
                let sort = arg.parse().unwrap_or(0);
                self.dashboard_state.borrow_mut().sort = sort;
                ui.global::<DashboardUi>().set_sort(sort);
                self.show_dashboard_hosts(ui);
            }
            "docker" => {
                let index = self.hosts.borrow().iter().position(|h| h.id == arg);
                self.action(ui, "docker-open", "");
                if let Some(index) = index {
                    let docker = ui.global::<DockerUi>();
                    docker.set_host_index(index as i32 + 1);
                    self.action(ui, "docker-target", "");
                }
            }
            _ => self.action(ui, name, arg),
        }
    }

    /// Connect, which may ask for a password or a host key.
    fn show_load(&self, ui: &MainWindow, id: &str) {
        let Some(host) = self.host(id) else { return };
        {
            let mut state = self.dashboard_state.borrow_mut();
            state.asked.insert(host.id.clone());
            state.errors.remove(&host.id);
            if !state.loading.insert(host.id.clone()) {
                return;
            }
        }
        self.show_dashboard_hosts(ui);
        self.dashboard_sync(ui);
        let stats = self.stats.clone();
        let endpoint = Endpoint::from(&host);
        let (done, lost) = (host.id.clone(), host.id);
        self.task(
            async move { stats.connect(&endpoint).await },
            move |this, ui, result| {
                {
                    let mut state = this.dashboard_state.borrow_mut();
                    state.loading.remove(&done);
                    if let Err(error) = result {
                        state.errors.insert(done.clone(), error.message().into());
                    }
                }
                this.show_dashboard_hosts(ui);
                this.dashboard_sync(ui);
            },
            move |this, ui| {
                this.dashboard_state.borrow_mut().loading.remove(&lost);
                this.dashboard_sync(ui);
            },
        );
    }

    fn set_monitor(&self, ui: &MainWindow, id: &str, on: bool) {
        let Some(host) = self.host(id) else {
            ui.global::<DashboardUi>().set_ask_id("".into());
            return;
        };
        if !self
            .dashboard_state
            .borrow_mut()
            .switching
            .insert(host.id.clone())
        {
            return;
        }
        self.dashboard_sync(ui);
        let stats = self.stats.clone();
        let endpoint = Endpoint::from(&host);
        let (done, lost) = (host.id.clone(), host.id);
        self.task(
            async move { stats.set_monitor(&endpoint, on).await },
            move |this, ui, result| {
                let pane = ui.global::<DashboardUi>();
                let asked = pane.get_ask_id() == done.as_str();
                {
                    let mut state = this.dashboard_state.borrow_mut();
                    state.switching.remove(&done);
                    state.asked.insert(done.clone());
                    match result {
                        Ok(()) => {
                            state.errors.remove(&done);
                            if let Some(item) = state.stats.get_mut(&done) {
                                item.monitor = on;
                            }
                            if on && !state.consented.contains(&done) {
                                state.consented.push(done.clone());
                                let skip = state.consented.len().saturating_sub(200);
                                state.consented.drain(..skip);
                                if let Ok(bytes) = serde_json::to_vec(&state.consented) {
                                    let file = state.consent_file.clone();
                                    tokio::task::spawn_blocking(move || {
                                        let _ = destinations::replace(&file, &bytes);
                                    });
                                }
                            }
                            if asked {
                                pane.set_ask_id("".into());
                            }
                        }
                        Err(error) => {
                            let error = clean(&error.to_string());
                            if asked {
                                pane.set_ask_error(error.clone().into());
                            }
                            state.errors.insert(done.clone(), error);
                        }
                    }
                }
                this.dashboard_sync(ui);
            },
            move |this, ui| {
                this.dashboard_state.borrow_mut().switching.remove(&lost);
                this.dashboard_sync(ui);
            },
        );
    }

    /// Read the streams while the page is on screen, drop them otherwise, and
    /// show what is known. Nothing is drawn for a page that cannot be seen.
    pub(super) fn dashboard_sync(&self, ui: &MainWindow) {
        let visible = ui.invoke_page_shown("dashboard".into())
            && !ui.get_window_hidden()
            && !ui.window().is_minimized();
        if !visible {
            let mut state = self.dashboard_state.borrow_mut();
            if let Some(task) = state.stream.take() {
                task.abort();
            }
            if let Some((_, task)) = state.procs.take() {
                task.abort();
            }
            return;
        }
        if self.dashboard_state.borrow().stream.is_none() {
            self.watch_stats();
        }
        self.watch_processes();
        self.show_cards(ui);
    }

    fn watch_stats(&self) {
        let mut reader = self.stats.watch();
        let stats = self.stats.clone();
        let (send, mut receive) = mpsc::channel::<Vec<HostStats>>(8);
        let task = tokio::spawn(async move {
            while let Some(batch) = reader.next().await {
                let items = if batch.skipped > 0 {
                    stats.snapshot()
                } else {
                    batch.items
                };
                if send.send(items).await.is_err() {
                    break;
                }
            }
        });
        self.dashboard_state.borrow_mut().stream = Some(task.abort_handle());
        let client = self.clone();
        let _ = slint::spawn_local(async move {
            while let Some(items) = receive.recv().await {
                let Some(ui) = client.ui.upgrade() else { break };
                {
                    let mut state = client.dashboard_state.borrow_mut();
                    for item in items {
                        if item.state == Phase::Live {
                            state.errors.remove(&item.host_id);
                        }
                        state.stats.insert(item.host_id.clone(), item);
                    }
                }
                client.dashboard_dots(&ui);
                client.dashboard_sync(&ui);
            }
        });
    }

    /// Processes are read only for the open detail of a live host.
    fn watch_processes(&self) {
        let wanted = {
            let state = self.dashboard_state.borrow();
            let live = state
                .stats
                .get(&state.detail)
                .is_some_and(|s| s.state == Phase::Live);
            live.then(|| state.detail.clone())
        };
        let mut state = self.dashboard_state.borrow_mut();
        if state.procs.as_ref().map(|p| &p.0) == wanted.as_ref() {
            return;
        }
        if let Some((_, task)) = state.procs.take() {
            task.abort();
        }
        let Some(id) = wanted else { return };
        let Some(host) = self.host(&id) else { return };
        let mut reader = self.stats.processes(&Endpoint::from(&host));
        let (send, mut receive) = mpsc::channel::<Processes>(2);
        let task = tokio::spawn(async move {
            while let Some(mut batch) = reader.next().await {
                if let Some(last) = batch.items.pop()
                    && send.send(last).await.is_err()
                {
                    break;
                }
            }
        });
        state.procs = Some((id, task.abort_handle()));
        drop(state);
        let client = self.clone();
        let _ = slint::spawn_local(async move {
            while let Some(list) = receive.recv().await {
                let Some(ui) = client.ui.upgrade() else { break };
                client.dashboard_state.borrow_mut().list = Some(list);
                client.show_cards(&ui);
            }
        });
    }

    fn show_cards(&self, ui: &MainWindow) {
        let pane = ui.global::<DashboardUi>();
        let state = self.dashboard_state.borrow();
        let hosts = self.hosts.borrow();
        let connected = state.stream.is_some();
        let open: HashSet<String> = self.open_hosts();
        let mut shown: Vec<&Host> = hosts
            .iter()
            .filter(|host| {
                let item = state.stats.get(&host.id);
                state.asked.contains(&host.id)
                    || item.is_some_and(|i| {
                        i.monitor
                            || !matches!(i.state, Phase::Idle | Phase::Engine)
                            || i.state == Phase::Engine && open.contains(&host.id)
                    })
            })
            .collect();
        shown.sort_by_cached_key(|h| (!h.pinned, h.name.to_lowercase()));
        let at = now();
        let cards = shown
            .iter()
            .map(|h| card(h, &state, connected, at))
            .collect();
        if let Some(model) = keep(pane.get_cards(), cards) {
            pane.set_cards(model);
        }
        let detail = hosts
            .iter()
            .find(|h| h.id == state.detail)
            .filter(|h| shown.iter().any(|s| s.id == h.id));
        let name = detail.map_or(String::new(), |h| clean(&h.name));
        if pane.get_detail_name() != name.as_str() {
            pane.set_detail_name(name.into());
        }
        let live = state
            .stats
            .get(&state.detail)
            .is_some_and(|s| s.state == Phase::Live);
        let list = state.list.as_ref().filter(|_| detail.is_some());
        let proc_rows = |items: &[crate::stats::processes::Process]| {
            items
                .iter()
                .map(|p| ProcRow {
                    name: clean(&p.name).into(),
                    pid: p.pid.to_string().into(),
                    share: format!("{:.0}%", p.share).into(),
                })
                .collect::<Vec<_>>()
        };
        let cpu = list.map_or_else(Vec::new, |l| proc_rows(&l.cpu));
        let memory = list.map_or_else(Vec::new, |l| proc_rows(&l.memory));
        if let Some(model) = keep(pane.get_top_cpu(), cpu) {
            pane.set_top_cpu(model);
        }
        if let Some(model) = keep(pane.get_top_memory(), memory) {
            pane.set_top_memory(model);
        }
        let note = match list {
            Some(_) if !live => "Old figures: the load is not live.",
            Some(l) if l.own_only => "Only this account's processes are visible.",
            Some(l) if l.partial => "Part of the list could not be read.",
            Some(_) => "",
            None if live => "Reading processes…",
            None => "The processes show while the load is live.",
        };
        if pane.get_detail_note() != note {
            pane.set_detail_note(note.into());
        }
    }

    /// Hosts with an open terminal.
    fn open_hosts(&self) -> HashSet<String> {
        self.sessions
            .borrow()
            .iter()
            .filter(|t| !t.host.id.is_empty() && self.live_session(&t.id).is_some())
            .map(|t| t.host.id.clone())
            .collect()
    }

    fn connected_hosts(&self) -> HashSet<String> {
        let mut dots = self.open_hosts();
        let state = self.dashboard_state.borrow();
        if state.stream.is_some() {
            dots.extend(
                state
                    .stats
                    .values()
                    .filter(|s| s.state == Phase::Live)
                    .map(|s| s.host_id.clone()),
            );
        }
        dots
    }

    /// Redraw the rows only if a dot changed.
    fn dashboard_dots(&self, ui: &MainWindow) {
        let dots = self.connected_hosts();
        if dots != self.dashboard_state.borrow().dots {
            self.show_dashboard_hosts(ui);
        }
    }

    /// Every saved host that the filter leaves, in the chosen order. Called
    /// when the hosts, their terminals, the filter or the order change.
    pub(super) fn show_dashboard_hosts(&self, ui: &MainWindow) {
        let pane = ui.global::<DashboardUi>();
        let open = self.open_hosts();
        let dots = self.connected_hosts();
        let mut state = self.dashboard_state.borrow_mut();
        let hosts = self.hosts.borrow();
        let terms: Vec<String> = state
            .filter
            .to_lowercase()
            .split_whitespace()
            .map(str::to_owned)
            .collect();
        let mut found: Vec<&Host> = hosts
            .iter()
            .filter(|h| {
                if terms.is_empty() {
                    return true;
                }
                let text = format!(
                    "{}\n{}@{}:{}\n{}\n{}",
                    h.name,
                    h.username,
                    h.address,
                    h.port,
                    h.folder,
                    h.tags.join("\n")
                )
                .to_lowercase();
                terms.iter().all(|t| text.contains(t.as_str()))
            })
            .collect();
        match state.sort {
            1 => found.sort_by_cached_key(|h| h.name.to_lowercase()),
            2 => found.sort_by_key(|h| !open.contains(&h.id)),
            _ => found.sort_by_key(|h| !h.pinned),
        }
        let count = |n: usize| format!("{n} {}", if n == 1 { "host" } else { "hosts" });
        let text = if terms.is_empty() {
            count(hosts.len())
        } else {
            format!("{} of {}", found.len(), count(hosts.len()))
        };
        pane.set_count_text(text.into());
        let list: Vec<DashRow> = found
            .iter()
            .map(|h| {
                let label = destinations::label(h);
                let destination = label.strip_suffix(":22").unwrap_or(&label);
                DashRow {
                    id: h.id.as_str().into(),
                    name: clean(&h.name).into(),
                    destination: clean(destination).into(),
                    folder: clean(&h.folder).into(),
                    pinned: h.pinned,
                    dot: dots.contains(&h.id),
                    loading: state.loading.contains(&h.id),
                }
            })
            .collect();
        state.dots = dots;
        if pane.get_hosts().row_count() != list.len() {
            pane.set_hosts(rows(list));
        } else if let Some(model) = keep(pane.get_hosts(), list) {
            pane.set_hosts(model);
        }
    }
}
