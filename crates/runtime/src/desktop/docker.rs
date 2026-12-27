use super::notice::Notice as _;
use super::{
    Client, DockerChart, DockerEntry, DockerGroup, DockerItem, DockerShell, DockerUi, MainWindow,
    MenuAction, Tone, prompts::declined, rows,
};
use crate::docker::{
    BulkVerb, ExecRequest, LogsRequest, Op, RemoveKind, Reply, Request, Row, Source, StackVerb,
    ssh_error,
};
use rs_termix_core::Endpoint;
use serde_json::{Value, json};
use slint::{ComponentHandle, Model};
use std::collections::{HashSet, VecDeque};
use std::sync::{Arc, Mutex, MutexGuard};

/// Log lines kept for the panel, and how many of them are drawn.
const LOG_KEPT: usize = 10_000;
const LOG_BYTES: usize = 4 * 1024 * 1024;
const LOG_SHOWN: usize = 1000;
/// Samples of one container that the charts keep, about five minutes.
const SAMPLES: usize = 150;
const BARS: usize = 60;

/// A stream that is read in the background. Dropping it ends the process.
struct Live<T> {
    data: Arc<Mutex<T>>,
    task: tokio::task::AbortHandle,
}
impl<T> Drop for Live<T> {
    fn drop(&mut self) {
        self.task.abort();
    }
}

#[derive(Default)]
struct LogData {
    /// Error output, time and text.
    lines: VecDeque<(bool, String, String)>,
    bytes: usize,
    skipped: u64,
    version: u64,
    drawn: u64,
    ended: Option<String>,
    failed: Option<anyhow::Error>,
}

#[derive(Clone, Copy)]
struct Sample {
    cpu: f64,
    memory: u64,
    limit: u64,
    received: u64,
    sent: u64,
    read: u64,
    written: u64,
}

#[derive(Default)]
struct StatsData {
    samples: VecDeque<Sample>,
    version: u64,
    drawn: u64,
    ended: Option<String>,
    failed: Option<anyhow::Error>,
}

/// The detail of one container.
#[derive(Default)]
struct Panel {
    id: String,
    /// The containers whose logs are shown, with a name for each if there are
    /// several.
    logs_of: Vec<(String, String)>,
    logs: Option<Live<LogData>>,
    stats: Option<Live<StatsData>>,
    /// The newest inspect request.
    inspect: u64,
}

fn lock<T>(data: &Mutex<T>) -> MutexGuard<'_, T> {
    data.lock().unwrap_or_else(|e| e.into_inner())
}

#[derive(Default)]
pub(super) struct State {
    epoch: u64,
    target: i32,
    hosts: Vec<rs_termix_core::Host>,
    pending: Option<Request>,
    review_options: Option<(String, String, bool, bool, bool)>,
    job: Option<String>,
    /// The older rows: Compose services and archives.
    items: Vec<Row>,
    /// The last list that was read, as the page sees it.
    list: Value,
    /// The newest list request. Older replies are dropped.
    listing: u64,
    /// Requests in flight, which the busy bar shows.
    inflight: u32,
    polling: bool,
    checked: HashSet<String>,
    /// Rows with a one-click action in flight.
    acting: HashSet<String>,
    /// The target whose engine is shown.
    engine_of: Option<Option<Endpoint>>,
    found: Vec<Value>,
    groups: Vec<(Value, bool)>,
    panel: Panel,
}
#[cfg(test)]
impl State {
    pub(super) fn set_job(&mut self, job: &str) {
        self.job = Some(job.into());
    }
    /// A question waits, as after a review.
    pub(super) fn hold(&mut self, op: crate::docker::Op, ui: &super::MainWindow) {
        self.pending = Some(request(None, op));
        self.review_options = Some(options(ui));
    }
}

impl Client {
    pub(super) fn install_docker(&self, ui: &MainWindow) {
        ui.global::<DockerUi>()
            .on_action(self.handler(|client, ui, _, name, arg| match name {
                // The argument names the list to show.
                "tab" => client.action(ui, &format!("docker-{arg}"), ""),
                "job-cancel" => client.action(ui, "docker-cancel", arg),
                "logs-open" => client.docker_detail_open(ui, arg, "logs"),
                "shell-open" => client.docker_detail_open(ui, arg, "terminal"),
                "panel-close" => client.docker_detail_close(ui),
                "panel-tab" => client.docker_detail_tab(ui, arg),
                // Not through `action`: these run while a question is open too.
                "panel-tick" => client.docker_tick(ui),
                "log-view" => client.docker_draw_logs(ui, true),
                "log-restart" => client.docker_logs_start(ui),
                "log-copy" => client.copy(ui, client.docker_log_text(ui, usize::MAX).0),
                "log-save" => client.docker_save_logs(ui),
                "stats-restart" => client.docker_stats_start(ui),
                "reveal" => {
                    let page = ui.global::<DockerUi>();
                    page.set_inspect_revealed(!page.get_inspect_revealed());
                    client.docker_inspect(ui);
                }
                "shell-new" => client.docker_shell(ui),
                "shell-show" => client.action(ui, "select-session", arg),
                _ => client.action(ui, &format!("docker-{name}"), arg),
            }));
    }

    pub(super) fn docker_action(&self, ui: &MainWindow, action: &str, id: &str) {
        let page = ui.global::<DockerUi>();
        let name = action.strip_prefix("docker-").unwrap_or(action);
        match name {
            "open" => return self.docker_opened(ui),
            "cancel-review" => return self.docker_close_review(ui),
            "options" => {
                if !page.get_review_title().is_empty() || !page.get_review().is_empty() {
                    self.docker_close_review(ui);
                }
                return;
            }
            "filter" => return self.docker_fill(ui),
            "clear-filter" => {
                page.set_filter("".into());
                return self.docker_fill(ui);
            }
            "show-all" => {
                page.set_running_only(false);
                return self.docker_fill(ui);
            }
            "check" => {
                let mut state = self.docker_state.borrow_mut();
                if !state.checked.remove(id) {
                    state.checked.insert(id.into());
                }
                drop(state);
                return self.docker_fill(ui);
            }
            "cleanup-close" => {
                page.set_cleanup_open(false);
                return;
            }
            "group" => return self.docker_toggle_group(ui, id),
            "rename" => {
                page.set_rename_name(self.docker_name(id).into());
                page.set_rename_id(id.into());
                return;
            }
            "network-new" => {
                page.set_network_name("".into());
                page.set_network_subnet("".into());
                page.set_network_internal(false);
                page.set_driver(0);
                page.set_network_open(true);
                return;
            }
            _ => {}
        }
        if name == "target" && ui.get_docker_running() {
            ui.set_docker_host_index(self.docker_state.borrow().target);
            return;
        }
        let Some(host) = self.docker_host(ui) else {
            return;
        };
        match name {
            "target" => {
                self.docker_reset(ui);
                self.docker_list(ui, host, false);
            }
            "containers" | "images" | "volumes" | "networks" | "compose" | "backups" => {
                ui.set_docker_tab(name.into());
                self.docker_clear_list(ui);
                page.set_filter("".into());
                ui.set_docker_detail("".into());
                self.docker_list(ui, host, false);
            }
            "refresh" => {
                ui.set_docker_detail("".into());
                self.docker_list(ui, host, false);
            }
            "fix" => self.docker_fix(ui, host),
            "engine" => {
                let choice = id
                    .parse::<usize>()
                    .ok()
                    .and_then(|i| self.docker_state.borrow().found.get(i).cloned());
                if let Some(found) = choice {
                    self.docker_use(ui, host, found["choice"].clone());
                }
            }
            "cancel" | "keep-waiting" => {
                let Some(job) = self.docker_state.borrow().job.clone() else {
                    return;
                };
                let op = if name == "cancel" {
                    Op::Cancel { job }
                } else {
                    Op::Keepwaiting { job }
                };
                self.docker_status(ui, request(host, op), true);
            }
            "poll" => {
                if self.docker_state.borrow().polling {
                    return;
                }
                let Some(job) = self.docker_state.borrow().job.clone() else {
                    return;
                };
                self.docker_status(ui, request(host, Op::Status { job }), false);
            }
            "start" => self.docker_click(ui, host, Op::Start { id: id.into() }, id, "Starting"),
            "stop" => self.docker_click(ui, host, Op::Stop { id: id.into() }, id, "Stopping"),
            "restart" => {
                self.docker_click(ui, host, Op::Restart { id: id.into() }, id, "Restarting")
            }
            "pause" => self.docker_click(ui, host, Op::Pause { id: id.into() }, id, "Pausing"),
            "unpause" => self.docker_click(ui, host, Op::Unpause { id: id.into() }, id, "Resuming"),
            "pull" => {
                let image = ui.get_docker_image().to_string();
                if !image.is_empty() {
                    let label = format!("Pulling {image}…");
                    let op = Op::Pull { image };
                    self.docker_click(ui, host, op, "", &label);
                }
            }
            "rename-confirm" => {
                let id = page.get_rename_id().to_string();
                let new = page.get_rename_name().trim().to_string();
                if id.is_empty() || new.is_empty() {
                    return;
                }
                page.set_rename_id("".into());
                let op = Op::Rename {
                    id: id.clone(),
                    name: new,
                };
                self.docker_click(ui, host, op, &id, "Renaming");
            }
            "network-create" => {
                let new = page.get_network_name().trim().to_string();
                let driver = page
                    .get_drivers()
                    .row_data(page.get_driver().max(0) as usize)
                    .map_or_else(|| "bridge".into(), |d| d.to_string());
                let subnet = page.get_network_subnet().trim().to_string();
                if new.is_empty() {
                    return;
                }
                page.set_network_open(false);
                let op = Op::Networkcreate {
                    name: new,
                    driver,
                    subnet: (!subnet.is_empty()).then_some(subnet),
                    internal: page.get_network_internal(),
                };
                self.docker_click(ui, host, op, "", "Creating network");
            }
            "bulk" => self.docker_bulk(ui, host, id),
            "kill" => self.docker_review(ui, request(host, Op::Kill { id: id.into() })),
            "remove" => {
                let tab = ui.get_docker_tab();
                let kind = match tab.as_str() {
                    "images" => RemoveKind::Image,
                    "volumes" => RemoveKind::Volume,
                    "networks" => RemoveKind::Network,
                    _ => RemoveKind::Container,
                };
                let force = kind == RemoveKind::Container && self.docker_running_ids(&[id.into()]);
                let op = Op::Remove {
                    kind,
                    ids: vec![id.into()],
                    force,
                    volumes: false,
                    typed: None,
                };
                self.docker_review(ui, request(host, op));
            }
            "review-check" => {
                // The anonymous volumes of a container are part of the review.
                let Some(mut pending) = self.docker_state.borrow().pending.clone() else {
                    return;
                };
                let checked = page.get_review_checked();
                let Some(volumes) = reviewed_volumes(&mut pending.op) else {
                    return;
                };
                if *volumes == checked {
                    return;
                }
                *volumes = checked;
                pending.ticket = None;
                self.docker_review(ui, pending);
            }
            "stack-up" | "stack-down" => {
                let verb = if name == "stack-up" {
                    StackVerb::Up
                } else {
                    StackVerb::Down
                };
                let op = Op::Stack {
                    verb,
                    project: id.into(),
                    volumes: false,
                };
                self.docker_review(ui, request(host, op));
            }
            "stack-start" | "stack-stop" | "stack-restart" | "stack-pull" => {
                let (verb, label) = match name {
                    "stack-start" => (StackVerb::Start, "Starting"),
                    "stack-stop" => (StackVerb::Stop, "Stopping"),
                    "stack-restart" => (StackVerb::Restart, "Restarting"),
                    _ => (StackVerb::Pull, "Pulling"),
                };
                let op = Op::Stack {
                    verb,
                    project: id.into(),
                    volumes: false,
                };
                let label = format!("{label} {}…", clean(id));
                self.docker_click(ui, host, op, &format!("p:{id}"), &label);
            }
            "stack-forget" => {
                let op = Op::Stackforget { project: id.into() };
                let label = format!("Forgetting {}…", clean(id));
                self.docker_click(ui, host, op, &format!("p:{id}"), &label);
            }
            "stack-logs" => self.docker_project_logs(ui, id),
            "service-open" => self.docker_service_open(ui, id),
            "open-file" => {
                page.set_open_error("".into());
                if host.is_none() {
                    self.docker_pick_file();
                } else {
                    page.set_open_path("".into());
                    page.set_open_shown(true);
                }
            }
            "open-file-confirm" => {
                let path = page.get_open_path().trim().to_string();
                if !path.is_empty() {
                    self.docker_open_file(ui, host, path);
                }
            }
            "archive-save" => {
                if let Some(("local", file)) = id.split_once(':') {
                    self.docker_save_archive(ui, file);
                }
            }
            "archive-delete" => {
                if let Some((kind, file)) = id.split_once(':') {
                    let op = Op::Backupdelete {
                        file: file.into(),
                        remote: kind == "remote",
                    };
                    self.docker_review(ui, request(host, op));
                }
            }
            "archive-restore" => {
                if let Some((kind, file)) = id.split_once(':') {
                    if kind.starts_with("vol_") {
                        let subject = self.docker_archive_name(file);
                        page.set_restore_name(subject.into());
                        page.set_restore_new("".into());
                        page.set_restore_id(id.into());
                    } else if let Some(op) = self.docker_archive_op(ui, "restore", id, false, false)
                    {
                        self.docker_review(ui, request(host, op));
                    }
                }
            }
            "restore-confirm" => {
                let id = page.get_restore_id().to_string();
                let new = page.get_restore_new().trim().to_string();
                if id.is_empty() || new.is_empty() {
                    return;
                }
                page.set_restore_id("".into());
                ui.set_docker_volume_name(new.into());
                if let Some(op) = self.docker_archive_op(ui, "volume-restore", &id, false, false) {
                    self.docker_review(ui, request(host, op));
                }
            }
            "partial-remove" => {
                let volume = page.get_partial().to_string();
                if !volume.is_empty() {
                    self.docker_review(ui, request(host, Op::Partial { volume }));
                }
            }
            "cleanup" => self.docker_cleanup(ui, host),
            "cleanup-review" => {
                let groups: Vec<Value> = self
                    .docker_state
                    .borrow()
                    .groups
                    .iter()
                    .filter(|(_, on)| *on)
                    .map(|(group, _)| group["kind"].clone())
                    .collect();
                match serde_json::from_value::<Op>(json!({"action": "prune", "groups": groups})) {
                    Ok(op) if !groups.is_empty() => {
                        page.set_cleanup_open(false);
                        self.docker_review(ui, request(host, op));
                    }
                    _ => ui.failed("Choose what to clean up".into()),
                }
            }
            "confirm" => self.docker_confirm(ui),
            "logs" => self.docker_read(ui, request(host, Op::Logs { id: id.into() }), false),
            "diagnose" => self.docker_read(ui, request(host, Op::Diagnose { id: id.into() }), true),
            "deploy" | "rollback" | "backup" | "update" | "volume-backup" => {
                let local = ui.get_docker_local();
                let remote = host.is_some() && ui.get_docker_remote();
                if matches!(name, "backup" | "update" | "deploy" | "volume-backup")
                    && !local
                    && !remote
                {
                    ui.set_docker_detail("Select at least one backup destination.".into());
                    return;
                }
                if let Some(op) = self.docker_archive_op(ui, name, id, local, remote) {
                    self.docker_review(ui, request(host, op));
                }
            }
            _ => {}
        }
    }

    fn docker_archive_op(
        &self,
        ui: &MainWindow,
        name: &str,
        id: &str,
        local: bool,
        remote: bool,
    ) -> Option<Op> {
        Some(match name {
            "backup" => Op::Backup {
                id: id.into(),
                local,
                remote,
            },
            "update" => {
                let state = self.docker_state.borrow();
                let tags = item(&state.list, "images", "id", id)?["tags"].as_array()?;
                let [tag] = tags.as_slice() else { return None };
                let image = tag.as_str().filter(|t| tagged(t))?.to_string();
                Op::Update {
                    id: id.into(),
                    image,
                    local,
                    remote,
                }
            }
            "volume-backup" => Op::VolumeBackup {
                name: id.into(),
                local,
                remote,
                live: ui.get_docker_live(),
            },
            "restore" => {
                let (kind, file) = id.split_once(':')?;
                Op::Restore {
                    file: file.into(),
                    remote: kind == "remote",
                }
            }
            "volume-restore" => {
                let (kind, file) = id.split_once(':')?;
                if !matches!(kind, "vol_local" | "vol_remote") {
                    return None;
                }
                Op::VolumeRestore {
                    file: file.into(),
                    remote: kind == "vol_remote",
                    name: ui.get_docker_volume_name().to_string(),
                }
            }
            "deploy" | "rollback" => {
                let state = self.docker_state.borrow();
                let row = state
                    .items
                    .iter()
                    .find(|row| row.id == id && row.kind == "service")?;
                if name == "rollback" {
                    if !row.recovery {
                        return None;
                    }
                    Op::Rollback {
                        id: id.into(),
                        file: row.file.clone(),
                    }
                } else {
                    Op::Deploy {
                        id: id.into(),
                        file: row.file.clone(),
                        local,
                        remote,
                    }
                }
            }
            _ => return None,
        })
    }

    fn docker_detail_open(&self, ui: &MainWindow, id: &str, tab: &str) {
        let name = self.docker_name(id);
        let logs_of = vec![(id.to_string(), String::new())];
        self.docker_panel_open(ui, id, name, logs_of, tab);
    }

    /// The service of a Compose card, named "project / service".
    fn docker_service_open(&self, ui: &MainWindow, id: &str) {
        let name = {
            let state = self.docker_state.borrow();
            state.list["stacks"]
                .as_array()
                .into_iter()
                .flatten()
                .find_map(|stack| {
                    let service = stack["services"]
                        .as_array()?
                        .iter()
                        .find(|s| strings(&s["containers"]).iter().any(|c| c == id))?;
                    Some(format!(
                        "{} / {}",
                        clean(stack["project"].as_str()?),
                        clean(service["name"].as_str()?)
                    ))
                })
        };
        let name = name.unwrap_or_else(|| self.docker_name(id));
        let logs_of = vec![(id.to_string(), String::new())];
        self.docker_panel_open(ui, id, name, logs_of, "logs");
    }

    /// The logs of every container of a project in one view, at most 20.
    fn docker_project_logs(&self, ui: &MainWindow, project: &str) {
        let logs_of: Vec<(String, String)> = {
            let state = self.docker_state.borrow();
            state.list["stacks"]
                .as_array()
                .into_iter()
                .flatten()
                .filter(|stack| stack["project"] == project)
                .flat_map(|stack| stack["services"].as_array().into_iter().flatten())
                .flat_map(|service| {
                    let name = clean(service["name"].as_str().unwrap_or(""));
                    strings(&service["containers"])
                        .into_iter()
                        .map(move |id| (id, name.clone()))
                })
                .take(20)
                .collect()
        };
        if logs_of.is_empty() {
            return;
        }
        let id = format!("p:{project}");
        self.docker_panel_open(ui, &id, clean(project), logs_of, "logs");
    }

    fn docker_panel_open(
        &self,
        ui: &MainWindow,
        id: &str,
        name: String,
        logs_of: Vec<(String, String)>,
        tab: &str,
    ) {
        self.docker_detail_close(ui);
        {
            let mut state = self.docker_state.borrow_mut();
            state.panel.id = id.into();
            state.panel.logs_of = logs_of;
        }
        let page = ui.global::<DockerUi>();
        page.set_panel_project(id.starts_with("p:"));
        page.set_panel_name(name.into());
        page.set_panel_id(id.into());
        page.set_log_search("".into());
        page.set_log_paused(false);
        page.set_shell_user("".into());
        page.set_shell_program("".into());
        self.docker_detail_tab(ui, tab);
    }

    /// Also stops the streams and forgets what was shown.
    fn docker_detail_close(&self, ui: &MainWindow) {
        let inspect = self.docker_state.borrow().panel.inspect + 1;
        self.docker_state.borrow_mut().panel = Panel {
            inspect,
            ..Panel::default()
        };
        let page = ui.global::<DockerUi>();
        page.set_panel_id("".into());
        page.set_log_text("".into());
        page.set_log_note("".into());
        page.set_log_ended("".into());
        page.set_charts(rows(Vec::new()));
        page.set_spark(rows(Vec::new()));
        page.set_stats_note("".into());
        page.set_inspect_summary("".into());
        page.set_inspect_raw("".into());
        page.set_inspect_revealed(false);
        page.set_shells(rows(Vec::new()));
    }

    fn docker_detail_tab(&self, ui: &MainWindow, tab: &str) {
        ui.global::<DockerUi>().set_panel_tab(tab.into());
        let (logs, stats, id) = {
            let state = self.docker_state.borrow();
            (
                state.panel.logs.is_some(),
                state.panel.stats.is_some(),
                state.panel.id.clone(),
            )
        };
        if id.is_empty() {
            return;
        }
        match tab {
            "logs" if !logs => self.docker_logs_start(ui),
            "stats" if !stats => self.docker_stats_start(ui),
            "inspect" => self.docker_inspect(ui),
            "terminal" => self.docker_shells(ui),
            _ => {}
        }
    }

    fn docker_logs_start(&self, ui: &MainWindow) {
        let Some(host) = self.docker_host(ui) else {
            return;
        };
        let logs_of = self.docker_state.borrow().panel.logs_of.clone();
        if logs_of.is_empty() {
            return;
        }
        let (containers, names): (Vec<_>, Vec<_>) = logs_of.into_iter().unzip();
        let page = ui.global::<DockerUi>();
        let tail = match page.get_log_tail() {
            0 => 100,
            2 => 1000,
            3 => 5000,
            _ => 500,
        };
        page.set_log_text("".into());
        page.set_log_note("Loading logs…".into());
        page.set_log_ended("".into());
        page.set_log_paused(false);
        let data: Arc<Mutex<LogData>> = Default::default();
        let out = data.clone();
        let manager = self.docker.clone();
        let store = self.store.clone();
        let task = tokio::spawn(async move {
            let request = LogsRequest {
                containers,
                tail,
                since: None,
                follow: true,
            };
            let mut reader = match manager.logs(&store, host, request).await {
                Ok(reader) => reader,
                Err(error) => {
                    let mut data = lock(&out);
                    data.failed = Some(error);
                    data.version += 1;
                    return;
                }
            };
            // An empty log is not "loading".
            lock(&out).version += 1;
            while let Some(batch) = reader.next().await {
                let mut data = lock(&out);
                data.skipped += batch.skipped;
                for line in batch.items {
                    let time = line.time.as_ref().map_or("", |t| t.as_str()).to_string();
                    let text = match names.get(line.container) {
                        Some(name) if !name.is_empty() => format!("{name} | {}", line.text),
                        _ => line.text,
                    };
                    data.bytes += text.len();
                    data.lines
                        .push_back((line.stream == Source::Stderr, time, text));
                }
                while data.lines.len() > LOG_KEPT || data.bytes > LOG_BYTES {
                    let Some(old) = data.lines.pop_front() else {
                        break;
                    };
                    data.bytes -= old.2.len();
                    data.skipped += 1;
                }
                data.version += 1;
            }
            let mut data = lock(&out);
            data.ended = Some(reader.end().map_or_else(
                || "The log stream ended.".into(),
                |end| {
                    if end.code == "done" {
                        "The log stream ended.".into()
                    } else {
                        end.message
                    }
                },
            ));
            data.version += 1;
        })
        .abort_handle();
        self.docker_state.borrow_mut().panel.logs = Some(Live { data, task });
    }

    /// The kept lines that the filters let through, the newest `most` of them,
    /// and how many matched.
    fn docker_log_text(&self, ui: &MainWindow, most: usize) -> (String, usize) {
        let page = ui.global::<DockerUi>();
        let search = page.get_log_search().to_lowercase();
        let stream = page.get_log_stream();
        let stamps = page.get_log_stamps();
        let state = self.docker_state.borrow();
        let Some(live) = &state.panel.logs else {
            return Default::default();
        };
        let data = lock(&live.data);
        let matching: Vec<_> = data
            .lines
            .iter()
            .filter(|(error, _, text)| {
                (stream == 0 || (stream == 2) == *error)
                    && (search.is_empty() || text.to_lowercase().contains(&search))
            })
            .collect();
        let found = matching.len();
        let mut text = String::new();
        for (_, time, line) in &matching[found.saturating_sub(most)..] {
            if stamps && !time.is_empty() {
                text.push_str(time);
                text.push(' ');
            }
            text.push_str(line);
            text.push('\n');
        }
        (text, found)
    }

    /// `asked` after a click on a filter, which also redraws a paused view.
    fn docker_draw_logs(&self, ui: &MainWindow, asked: bool) {
        let page = ui.global::<DockerUi>();
        let (failed, ended, skipped, total) = {
            let state = self.docker_state.borrow();
            let Some(live) = &state.panel.logs else {
                return;
            };
            let mut data = lock(&live.data);
            if !asked && (page.get_log_paused() || data.version == data.drawn) {
                return;
            }
            data.drawn = data.version;
            (
                data.failed.take(),
                data.ended.clone(),
                data.skipped,
                data.lines.len(),
            )
        };
        if let Some(error) = failed {
            let text = clean(&self.docker_failed(ui, &error));
            if let Some(live) = &self.docker_state.borrow().panel.logs {
                lock(&live.data).ended = Some(text.clone());
            }
            page.set_log_note("".into());
            page.set_log_ended(text.into());
            return;
        }
        let (text, found) = self.docker_log_text(ui, LOG_SHOWN);
        let mut note = Vec::new();
        if total == 0 && ended.is_none() {
            note.push("No log lines yet.".to_string());
        } else if found == 0 && total > 0 {
            note.push("No lines match.".to_string());
        }
        if found > LOG_SHOWN {
            note.push(format!("Showing the last {LOG_SHOWN} of {found} lines."));
        }
        if skipped > 0 {
            note.push(format!("{} skipped.", count(skipped as usize, "line")));
        }
        page.set_log_text(text.into());
        page.set_log_note(note.join(" ").into());
        if let Some(ended) = ended {
            page.set_log_ended(clean(&ended).into());
        }
    }

    fn docker_save_logs(&self, ui: &MainWindow) {
        let text = self.docker_log_text(ui, usize::MAX).0;
        let name: String = ui
            .global::<DockerUi>()
            .get_panel_name()
            .chars()
            .filter(|c| c.is_alphanumeric() || matches!(c, '-' | '_' | '.'))
            .collect();
        self.task(
            async move {
                let file = rfd::AsyncFileDialog::new()
                    .set_title("Save log")
                    .set_file_name(format!("{name}.log"))
                    .save_file()
                    .await?;
                Some(std::fs::write(file.path(), text).is_ok())
            },
            |this, ui, saved| match saved {
                Some(true) => ui.say("Log saved".into()),
                Some(false) => ui.failed("Could not save the log.".into()),
                None => this.check_chooser(|ui, text| ui.set_docker_detail(text.into())),
            },
            |_, _| {},
        );
    }

    /// A Compose file of this device, chosen in the file dialog.
    fn docker_pick_file(&self) {
        let epoch = self.docker_state.borrow().epoch;
        self.task(
            async move {
                let file = rfd::AsyncFileDialog::new()
                    .set_title("Open Compose file")
                    .add_filter("Compose files", &["yaml", "yml"])
                    .pick_file()
                    .await?;
                Some(file.path().to_string_lossy().into_owned())
            },
            move |this, ui, path| match path {
                Some(path) if this.docker_state.borrow().epoch == epoch => {
                    this.docker_open_file(ui, None, path);
                }
                Some(_) => {}
                None => this.check_chooser(|ui, text| ui.set_docker_detail(text.into())),
            },
            |_, _| {},
        );
    }

    /// Add the project of a Compose file, then ask the same question as "Up…".
    fn docker_open_file(&self, ui: &MainWindow, host: Option<Endpoint>, path: String) {
        let page = ui.global::<DockerUi>();
        page.set_open_error("".into());
        ui.set_docker_detail("".into());
        let asked = request(host.clone(), Op::Stackopen { path });
        self.docker_send(ui, asked, move |this, ui, result| {
            let page = ui.global::<DockerUi>();
            match result {
                Ok(reply) => {
                    page.set_open_shown(false);
                    let project = reply.project.clone();
                    this.docker_list(ui, host.clone(), true);
                    if let Some(project) = project {
                        let op = Op::Stack {
                            verb: StackVerb::Up,
                            project,
                            volumes: false,
                        };
                        this.docker_review(ui, request(host, op));
                    }
                }
                Err(error) => {
                    let text = clean(&this.docker_failed(ui, &error));
                    if page.get_open_shown() {
                        page.set_open_error(text.into());
                    } else {
                        ui.set_docker_detail(text.into());
                    }
                }
            }
        });
    }

    /// What an archive of this device is called.
    fn docker_archive_name(&self, file: &str) -> String {
        let state = self.docker_state.borrow();
        item(&state.list, "backups", "file", file).map_or_else(|| clean(file), archive_name)
    }

    fn docker_save_archive(&self, ui: &MainWindow, file: &str) {
        let manager = self.docker.clone();
        let file = file.to_string();
        ui.set_docker_detail("".into());
        self.task(
            async move {
                let to = rfd::AsyncFileDialog::new()
                    .set_title("Save archive")
                    .set_file_name(&file)
                    .save_file()
                    .await?;
                Some(manager.save_archive_as(&file, to.path()).await)
            },
            |this, ui, saved| match saved {
                Some(Ok(())) => ui.say("Archive saved".into()),
                Some(Err(error)) => ui.set_docker_detail(clean(&error.to_string()).into()),
                None => this.check_chooser(|ui, text| ui.set_docker_detail(text.into())),
            },
            |_, _| {},
        );
    }

    fn docker_stats_start(&self, ui: &MainWindow) {
        let Some(host) = self.docker_host(ui) else {
            return;
        };
        let id = self.docker_state.borrow().panel.id.clone();
        if id.is_empty() {
            return;
        }
        let page = ui.global::<DockerUi>();
        page.set_charts(rows(Vec::new()));
        page.set_spark(rows(Vec::new()));
        page.set_stats_note("Waiting for the first figures…".into());
        page.set_stats_ended(false);
        let data: Arc<Mutex<StatsData>> = Default::default();
        let out = data.clone();
        let manager = self.docker.clone();
        let store = self.store.clone();
        let task = tokio::spawn(async move {
            let mut reader = match manager.stats(&store, host).await {
                Ok(reader) => reader,
                Err(error) => {
                    let mut data = lock(&out);
                    data.failed = Some(error);
                    data.version += 1;
                    return;
                }
            };
            while let Some(batch) = reader.next().await {
                let mut data = lock(&out);
                let mut changed = false;
                for s in batch.items {
                    if !(id.starts_with(s.id.as_str()) || s.id.as_str().starts_with(&id)) {
                        continue;
                    }
                    data.samples.push_back(Sample {
                        cpu: s.cpu,
                        memory: s.memory,
                        limit: s.limit,
                        received: s.received,
                        sent: s.sent,
                        read: s.read,
                        written: s.written,
                    });
                    changed = true;
                }
                while data.samples.len() > SAMPLES {
                    data.samples.pop_front();
                }
                data.version += u64::from(changed);
            }
            let mut data = lock(&out);
            data.ended = Some(
                reader
                    .end()
                    .map_or_else(|| "The figures stopped.".into(), |end| end.message),
            );
            data.version += 1;
        })
        .abort_handle();
        self.docker_state.borrow_mut().panel.stats = Some(Live { data, task });
    }

    fn docker_draw_stats(&self, ui: &MainWindow) {
        let page = ui.global::<DockerUi>();
        let (failed, ended, samples) = {
            let state = self.docker_state.borrow();
            let Some(live) = &state.panel.stats else {
                return;
            };
            let mut data = lock(&live.data);
            if data.version == data.drawn {
                return;
            }
            data.drawn = data.version;
            (
                data.failed.take(),
                data.ended.clone(),
                data.samples.iter().copied().collect::<Vec<_>>(),
            )
        };
        if let Some(error) = failed {
            let text = clean(&self.docker_failed(ui, &error));
            page.set_stats_note(text.into());
            page.set_stats_ended(true);
            return;
        }
        if let Some(last) = samples.last().copied() {
            let cpu: Vec<f64> = samples.iter().map(|s| s.cpu).collect();
            let memory: Vec<f64> = samples.iter().map(|s| s.memory as f64).collect();
            // The engine counts from the start, so a bar is what was added.
            let added = |total: fn(&Sample) -> u64| -> Vec<f64> {
                samples
                    .windows(2)
                    .map(|w| total(&w[1]).saturating_sub(total(&w[0])) as f64)
                    .collect()
            };
            let chart = |label: &str, value: String, values: &[f64], top: f64| DockerChart {
                label: label.into(),
                value: value.into(),
                bars: bars(values, top),
            };
            let cpu_chart = chart("CPU", format!("{:.1} %", last.cpu), &cpu, 100.0);
            page.set_spark(cpu_chart.bars.clone());
            page.set_charts(rows(vec![
                cpu_chart,
                chart(
                    "Memory",
                    format!("{} of {}", bytes(last.memory), bytes(last.limit)),
                    &memory,
                    last.limit as f64,
                ),
                chart(
                    "Network",
                    format!("{} in, {} out", bytes(last.received), bytes(last.sent)),
                    &added(|s| s.received + s.sent),
                    0.0,
                ),
                chart(
                    "Disk",
                    format!("{} read, {} written", bytes(last.read), bytes(last.written)),
                    &added(|s| s.read + s.written),
                    0.0,
                ),
            ]));
            page.set_stats_note("".into());
        }
        if let Some(ended) = ended {
            // The last figures stay, and are said to be old.
            page.set_stats_note(format!("{} These figures are not live.", clean(&ended)).into());
            page.set_stats_ended(true);
        }
    }

    fn docker_tick(&self, ui: &MainWindow) {
        self.docker_draw_logs(ui, false);
        self.docker_draw_stats(ui);
        if ui.global::<DockerUi>().get_panel_tab() == "terminal" {
            self.docker_shells(ui);
        }
    }

    fn docker_inspect(&self, ui: &MainWindow) {
        let Some(host) = self.docker_host(ui) else {
            return;
        };
        let page = ui.global::<DockerUi>();
        let reveal = page.get_inspect_revealed();
        // Hidden values leave the screen at once, also when the read fails.
        page.set_inspect_raw("".into());
        page.set_inspect_summary("Loading…".into());
        let (id, seq) = {
            let mut state = self.docker_state.borrow_mut();
            state.panel.inspect += 1;
            (state.panel.id.clone(), state.panel.inspect)
        };
        if id.is_empty() {
            return;
        }
        let asked = request(host, Op::Inspect { id, reveal });
        self.docker_send(ui, asked, move |this, ui, result| {
            if this.docker_state.borrow().panel.inspect != seq {
                return;
            }
            let page = ui.global::<DockerUi>();
            match result {
                Ok(reply) => {
                    let value = serde_json::to_value(&reply).unwrap_or_default();
                    let found = &value["inspect"];
                    page.set_inspect_summary(summary(&found["summary"]).into());
                    page.set_inspect_raw(found["raw"].as_str().unwrap_or("").into());
                }
                Err(error) => {
                    page.set_inspect_revealed(false);
                    let text = clean(&this.docker_failed(ui, &error));
                    page.set_inspect_summary(text.into());
                }
            }
        });
    }

    fn docker_shells(&self, ui: &MainWindow) {
        let id = self.docker_state.borrow().panel.id.clone();
        let shells: Vec<DockerShell> = self
            .container_shells(&id)
            .into_iter()
            .map(|(id, title)| DockerShell {
                id: id.into(),
                title: title.into(),
            })
            .collect();
        let page = ui.global::<DockerUi>();
        if page.get_shells().iter().ne(shells.iter().cloned()) {
            page.set_shells(rows(shells));
        }
    }

    fn docker_shell(&self, ui: &MainWindow) {
        let Some(host) = self.docker_host(ui) else {
            return;
        };
        let container = self.docker_state.borrow().panel.id.clone();
        if container.is_empty() {
            return;
        }
        let page = ui.global::<DockerUi>();
        let given = |text: slint::SharedString| {
            let text = text.trim().to_string();
            (!text.is_empty()).then_some(text)
        };
        let asked = ExecRequest {
            container: container.clone(),
            user: given(page.get_shell_user()),
            workdir: None,
            program: given(page.get_shell_program()),
        };
        ui.set_docker_detail("".into());
        let manager = self.docker.clone();
        let store = self.store.clone();
        let epoch = self.docker_state.borrow().epoch;
        page.set_shell_busy(true);
        self.task(
            async move { manager.exec(&store, host, asked).await },
            move |this, ui, result| {
                ui.global::<DockerUi>().set_shell_busy(false);
                if this.docker_state.borrow().epoch != epoch {
                    return;
                }
                match result {
                    Ok(launch) => this.open_container(ui, launch, container),
                    Err(error) => {
                        let text = clean(&this.docker_failed(ui, &error));
                        ui.set_docker_detail(text.into());
                    }
                }
            },
            |_, ui| ui.global::<DockerUi>().set_shell_busy(false),
        );
    }

    /// The endpoint of the chosen target; none for this device.
    #[allow(clippy::option_option)]
    fn docker_host(&self, ui: &MainWindow) -> Option<Option<Endpoint>> {
        let index = ui.get_docker_host_index();
        if index == 0 {
            return Some(None);
        }
        let state = self.docker_state.borrow();
        let host = state.hosts.get((index - 1) as usize)?;
        Some(Some(Endpoint::from(host)))
    }

    fn docker_opened(&self, ui: &MainWindow) {
        ui.invoke_navigate("docker".into());
        if ui.get_docker_running() {
            return;
        }
        let hosts = self.hosts.borrow().clone();
        // Returning from the AI panel should keep the same engine, even
        // after a profile reorder. Never follow an edited SSH endpoint.
        let previous = {
            let state = self.docker_state.borrow();
            state
                .hosts
                .get((state.target - 1) as usize)
                .map(Endpoint::from)
        };
        let selected = previous.as_ref().and_then(|endpoint| {
            hosts
                .iter()
                .position(|host| &Endpoint::from(host) == endpoint)
        });
        let mut labels = vec!["This device".into()];
        labels.extend(
            hosts
                .iter()
                .map(|h| format!("{} · {}@{}:{}", h.name, h.username, h.address, h.port).into()),
        );
        ui.set_docker_hosts(rows(labels));
        self.docker_state.borrow_mut().hosts = hosts;
        ui.set_docker_host_index(selected.map_or(0, |idx| idx as i32 + 1));
        if selected.is_none() {
            ui.set_docker_remote(false);
        }
        self.docker_reset(ui);
        if let Some(host) = self.docker_host(ui) {
            ui.set_docker_detail("".into());
            self.docker_list(ui, host, false);
        }
    }

    /// Forget everything that belongs to the previous target.
    fn docker_reset(&self, ui: &MainWindow) {
        let page = ui.global::<DockerUi>();
        {
            let mut state = self.docker_state.borrow_mut();
            state.epoch += 1;
            state.checked.clear();
            state.acting.clear();
            state.engine_of = None;
            state.found.clear();
        }
        self.docker_close_review(ui);
        self.docker_clear_list(ui);
        page.set_engine("".into());
        page.set_engines(rows(Vec::new()));
        page.set_unencrypted(false);
        page.set_cleanup_open(false);
        page.set_rename_id("".into());
        page.set_network_open(false);
        page.set_open_shown(false);
        page.set_restore_id("".into());
        page.set_partial("".into());
        ui.set_docker_detail("".into());
        ui.set_docker_remote(false);
        ui.set_docker_live(false);
        ui.set_docker_volume_name("".into());
    }

    fn docker_clear_list(&self, ui: &MainWindow) {
        self.docker_detail_close(ui);
        let page = ui.global::<DockerUi>();
        {
            let mut state = self.docker_state.borrow_mut();
            state.list = Value::Null;
            state.items.clear();
        }
        page.set_entries(rows(Vec::new()));
        ui.set_docker_trusted_id("".into());
        ui.set_docker_live(false);
        page.set_items(rows(Vec::new()));
        page.set_loaded(false);
        page.set_hidden(0);
        page.set_selected(0);
        page.set_note("".into());
        page.set_error("".into());
        page.set_offline(false);
    }

    /// Run a request. `done` is not called once the target changed.
    fn docker_send(
        &self,
        ui: &MainWindow,
        request: Request,
        done: impl FnOnce(&Self, &MainWindow, anyhow::Result<Reply>) + 'static,
    ) {
        let manager = self.docker.clone();
        let store = self.store.clone();
        let epoch = self.docker_state.borrow().epoch;
        let target = ui.get_docker_host_index();
        {
            let mut state = self.docker_state.borrow_mut();
            state.target = target;
            state.inflight += 1;
        }
        ui.set_docker_busy(true);
        self.task(
            async move { manager.apply(&store, request).await },
            move |this, ui, result| {
                this.docker_finished(ui);
                if this.docker_state.borrow().epoch == epoch && ui.get_docker_host_index() == target
                {
                    done(this, ui, result);
                }
                // A hidden window may have stayed only for this job.
                this.connections_changed(ui);
            },
            |this, ui| this.docker_finished(ui),
        );
    }

    fn docker_finished(&self, ui: &MainWindow) {
        let mut state = self.docker_state.borrow_mut();
        state.inflight = state.inflight.saturating_sub(1);
        let busy = state.inflight > 0;
        drop(state);
        ui.set_docker_busy(busy);
    }

    /// Read the list of the shown tab. `keep` leaves the message of an action.
    fn docker_list(&self, ui: &MainWindow, host: Option<Endpoint>, keep: bool) {
        let op = listing_op(ui);
        let seq = {
            let mut state = self.docker_state.borrow_mut();
            state.listing += 1;
            state.listing
        };
        let page = ui.global::<DockerUi>();
        page.set_error("".into());
        ui.set_docker_trusted_id("".into());
        ui.set_docker_live(false);
        let tab = ui.get_docker_tab();
        let original = request(host.clone(), op);
        self.docker_send(ui, original, move |this, ui, result| {
            if this.docker_state.borrow().listing != seq || ui.get_docker_tab() != tab {
                return;
            }
            let page = ui.global::<DockerUi>();
            match result {
                Ok(reply) => {
                    let value = serde_json::to_value(&reply).unwrap_or_default();
                    {
                        let mut state = this.docker_state.borrow_mut();
                        state.list = value;
                        state.items = reply.rows;
                    }
                    page.set_loaded(true);
                    page.set_offline(false);
                    page.set_error("".into());
                    if !keep && matches!(tab.as_str(), "compose" | "volumes" | "backups") {
                        ui.set_docker_detail(clean(&reply.detail).into());
                    }
                    this.docker_fill(ui);
                    this.docker_probe(ui, host);
                }
                Err(error) => {
                    let ssh = ssh_error(&error).is_some();
                    let text = this.docker_failed(ui, &error);
                    page.set_offline(ssh && page.get_loaded());
                    this.docker_show_error(ui, &text, ssh);
                    if !keep {
                        ui.set_docker_detail(text.clone().into());
                    }
                    if !ssh {
                        // The list is gone or never came.
                        if !page.get_offline() {
                            page.set_loaded(true);
                        }
                        this.docker_probe(ui, host);
                    }
                }
            }
        });
    }

    /// The engine in use and the others, once per target.
    fn docker_probe(&self, ui: &MainWindow, host: Option<Endpoint>) {
        if self.docker_state.borrow().engine_of.as_ref() == Some(&host) {
            return;
        }
        self.docker_state.borrow_mut().engine_of = Some(host.clone());
        self.docker_send(ui, request(host, Op::Engines), |this, ui, result| {
            let Ok(reply) = result else {
                this.docker_state.borrow_mut().engine_of = None;
                return;
            };
            this.docker_show_engines(ui, &serde_json::to_value(&reply).unwrap_or_default());
        });
    }

    fn docker_show_engines(&self, ui: &MainWindow, reply: &Value) {
        let page = ui.global::<DockerUi>();
        let label = clean(reply["engine"]["label"].as_str().unwrap_or(""));
        let version = clean(reply["engine"]["version"].as_str().unwrap_or(""));
        page.set_engine(format!("{label} {version}").trim().into());
        page.set_unencrypted(reply["unencrypted"].as_bool().unwrap_or(false));
        let found = reply["engines"].as_array().cloned().unwrap_or_default();
        page.set_engines(rows(
            found
                .iter()
                .map(|engine| MenuAction {
                    label: format!("Use {}", clean(engine["label"].as_str().unwrap_or(""))).into(),
                    ..MenuAction::default()
                })
                .collect(),
        ));
        self.docker_state.borrow_mut().found = found;
        // A missing engine gets a fix that switches to one that was found.
        if !page.get_error().is_empty() && !page.get_offline() {
            let text = page.get_error().to_string();
            self.docker_show_error(ui, &text, false);
        }
    }

    /// The error as text, with the one button that helps.
    fn docker_show_error(&self, ui: &MainWindow, text: &str, ssh: bool) {
        let page = ui.global::<DockerUi>();
        page.set_error(clean(text).into());
        let fix = if ssh {
            if page.get_offline() {
                "Reconnect".into()
            } else {
                "Retry".into()
            }
        } else {
            match cause(text) {
                Some(command) => match self.docker_state.borrow().found.first() {
                    Some(found) => format!(
                        "Use {}",
                        clean(found["label"].as_str().unwrap_or("another engine"))
                    ),
                    None if command.is_empty() => "Retry".into(),
                    None => "Copy command".into(),
                },
                None => "Retry".into(),
            }
        };
        page.set_fix(fix.into());
    }

    fn docker_fix(&self, ui: &MainWindow, host: Option<Endpoint>) {
        let page = ui.global::<DockerUi>();
        let fix = page.get_fix();
        if fix == "Copy command" {
            if let Some(command) = cause(&page.get_error()) {
                self.copy(ui, command.into());
            }
        } else if fix.starts_with("Use ") {
            let choice = self.docker_state.borrow().found.first().cloned();
            if let Some(found) = choice {
                self.docker_use(ui, host, found["choice"].clone());
            }
        } else {
            ui.set_docker_detail("".into());
            self.docker_list(ui, host, false);
        }
    }

    fn docker_use(&self, ui: &MainWindow, host: Option<Endpoint>, choice: Value) {
        let Ok(op) = serde_json::from_value::<Op>(json!({"action": "use", "engine": choice}))
        else {
            return;
        };
        self.docker_send(
            ui,
            request(host.clone(), op),
            move |this, ui, result| match result {
                Ok(_) => {
                    this.docker_reset(ui);
                    this.docker_list(ui, host, false);
                }
                Err(error) => {
                    let text = this.docker_failed(ui, &error);
                    ui.set_docker_detail(clean(&text).into());
                }
            },
        );
    }

    /// Start, stop and the other actions that run at once. Only the row is
    /// locked, and the list is read again afterwards, also when it fails.
    fn docker_click(&self, ui: &MainWindow, host: Option<Endpoint>, op: Op, id: &str, label: &str) {
        let id = id.to_string();
        if !id.is_empty() && !self.docker_state.borrow_mut().acting.insert(id.clone()) {
            return;
        }
        ui.set_docker_detail("".into());
        self.docker_fill(ui);
        let label = if label.ends_with('…') {
            label.to_string()
        } else if id.is_empty() {
            format!("{label}…")
        } else {
            format!("{label} {}…", self.docker_name(&id))
        };
        self.docker_send(ui, request(host.clone(), op), move |this, ui, result| {
            this.docker_state.borrow_mut().acting.remove(&id);
            match result {
                Ok(reply) => {
                    this.docker_took(ui, &reply, &label);
                    this.docker_list(ui, host, true);
                }
                Err(error) => {
                    let ssh = ssh_error(&error).is_some();
                    let text = this.docker_failed(ui, &error);
                    ui.set_docker_detail(clean(&text).into());
                    this.docker_fill(ui);
                    // After an SSH failure, listing again could ask to sign in.
                    if !ssh {
                        this.docker_list(ui, host, true);
                    }
                }
            }
        });
    }

    /// The message of an action, and its job if it goes on.
    fn docker_took(&self, ui: &MainWindow, reply: &Reply, label: &str) {
        let page = ui.global::<DockerUi>();
        if reply.running {
            self.docker_state.borrow_mut().job = reply.job.clone();
            ui.set_docker_running(true);
            page.set_job_label(clean(label).into());
            page.set_job_line("".into());
            page.set_stalled(false);
        }
        let value = serde_json::to_value(reply).unwrap_or_default();
        if let Some(volume) = value["partial"].as_str() {
            page.set_partial(clean(volume).into());
        }
        let mut detail = clean(&reply.detail);
        for result in value["results"].as_array().into_iter().flatten() {
            if result["ok"] == false {
                detail.push_str(&format!(
                    "\n{}: {}",
                    clean(result["name"].as_str().unwrap_or("")),
                    clean(result["error"].as_str().unwrap_or("failed"))
                ));
            }
        }
        ui.set_docker_detail(detail.into());
    }

    /// The state of the running job.
    fn docker_status(&self, ui: &MainWindow, asked: Request, counted: bool) {
        let host = asked.host.clone();
        let done = move |this: &Self, ui: &MainWindow, result: anyhow::Result<Reply>| {
            let page = ui.global::<DockerUi>();
            match result {
                Ok(reply) => {
                    ui.set_docker_running(reply.running);
                    if reply.running {
                        let value = serde_json::to_value(&reply).unwrap_or_default();
                        let progress = &value["progress"];
                        let line = progress["line"]
                            .as_str()
                            .or_else(|| progress["phase"].as_str())
                            .unwrap_or("");
                        page.set_job_line(clean(line).into());
                        page.set_stalled(value["stalled"].as_bool().unwrap_or(false));
                    } else {
                        page.set_job_label("".into());
                        page.set_job_line("".into());
                        page.set_stalled(false);
                        this.docker_took(ui, &reply, "");
                        this.docker_list(ui, host, true);
                    }
                }
                Err(error) => {
                    ui.set_docker_running(false);
                    let text = this.docker_failed(ui, &error);
                    ui.set_docker_detail(clean(&text).into());
                }
            }
        };
        if counted {
            self.docker_send(ui, asked, done);
            return;
        }
        // A poll shows no busy bar.
        let manager = self.docker.clone();
        let store = self.store.clone();
        let epoch = self.docker_state.borrow().epoch;
        self.docker_state.borrow_mut().polling = true;
        self.task(
            async move { manager.apply(&store, asked).await },
            move |this, ui, result| {
                this.docker_state.borrow_mut().polling = false;
                if this.docker_state.borrow().epoch == epoch {
                    done(this, ui, result);
                }
                this.connections_changed(ui);
            },
            |this, _| this.docker_state.borrow_mut().polling = false,
        );
    }

    /// Logs and the diagnostic prompt.
    fn docker_read(&self, ui: &MainWindow, asked: Request, diagnose: bool) {
        ui.set_docker_detail("".into());
        self.docker_send(ui, asked, move |this, ui, result| match result {
            Ok(reply) if diagnose => {
                ui.set_ai_prompt(reply.detail.into());
                ui.invoke_navigate("ai".into());
                ui.say("Review the Docker diagnostic prompt, then click Send to share it with your AI provider.".into());
            }
            Ok(reply) => ui.set_docker_detail(clean(&reply.detail).into()),
            Err(error) => {
                let text = this.docker_failed(ui, &error);
                ui.set_docker_detail(clean(&text).into());
            }
        });
    }

    /// Ask the runtime what an action would do, and show its question.
    fn docker_review(&self, ui: &MainWindow, asked: Request) {
        let page = ui.global::<DockerUi>();
        page.set_review_error("".into());
        if page.get_review_title().is_empty() {
            self.docker_state.borrow_mut().pending = None;
            ui.set_docker_detail("".into());
        }
        let review_options = options(ui);
        let original = asked.clone();
        self.docker_send(ui, asked, move |this, ui, result| match result {
            Ok(reply) => {
                if options(ui) != review_options {
                    ui.set_docker_detail("Options changed. Review the operation again.".into());
                    return;
                }
                let Some(ticket) = reply.ticket.clone() else {
                    ui.set_docker_detail(clean(&reply.detail).into());
                    return;
                };
                let value = serde_json::to_value(&reply).unwrap_or_default();
                let mut pending = original.clone();
                pending.ticket = Some(ticket);
                this.docker_ask(ui, &pending.op, &reply.detail, &value);
                let mut state = this.docker_state.borrow_mut();
                state.pending = Some(pending);
                state.review_options = Some(review_options);
            }
            Err(error) => {
                let text = clean(&this.docker_failed(ui, &error));
                let page = ui.global::<DockerUi>();
                if !page.get_review_title().is_empty() {
                    page.set_review_error(text.clone().into());
                }
                ui.set_docker_detail(text.into());
            }
        });
    }

    /// The words of each question are those of the web page.
    fn docker_ask(&self, ui: &MainWindow, op: &Op, detail: &str, reply: &Value) {
        let page = ui.global::<DockerUi>();
        let strings = |key: &str| -> Vec<String> {
            reply["review"][key]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(|line| line.as_str().map(clean))
                .collect()
        };
        let lines = strings("lines");
        let warnings = strings("warnings");
        let mut body = String::new();
        let mut items = Vec::new();
        let (mut check, mut checked, mut kind_typed, mut cleanup) =
            (String::new(), false, String::new(), false);
        let (title, verb): (String, String) = match op {
            Op::Kill { id } => {
                body = "The container stops at once without shutting down cleanly. Unsaved data can be lost.".into();
                (
                    format!("Kill {}?", self.docker_name(id)),
                    "Kill container".into(),
                )
            }
            Op::Remove {
                kind: RemoveKind::Container,
                ids,
                force,
                volumes,
                ..
            } => {
                check = "Also delete its anonymous volumes".into();
                checked = *volumes;
                if let [id] = ids.as_slice() {
                    body = "Files written inside the container are deleted. Named volumes and the image are kept.".into();
                    if *force {
                        body.push_str(" It is running and will be stopped first.");
                    }
                    (
                        format!("Remove {}?", self.docker_name(id)),
                        "Remove container".into(),
                    )
                } else {
                    body = "Files written inside the containers are deleted. Named volumes and the images are kept.".into();
                    if *force {
                        body.push_str(" The running ones will be stopped first.");
                    }
                    items = ids.iter().map(|id| self.docker_name(id)).collect();
                    check = "Also delete their anonymous volumes".into();
                    let verb = format!("Remove {} containers", ids.len());
                    (format!("{verb}?"), verb)
                }
            }
            Op::Remove {
                kind: RemoveKind::Image,
                ids,
                ..
            } => {
                let name = self.docker_name(&ids[0]);
                body = "You need to pull or build it again to use it.".into();
                if name.contains(", ") {
                    items = name.split(", ").map(Into::into).collect();
                }
                items.extend(warnings.clone());
                let first = name.split(", ").next().unwrap_or("").to_string();
                (format!("Remove {first}?"), "Remove image".into())
            }
            Op::Remove {
                kind: RemoveKind::Volume,
                ids,
                ..
            } => {
                body = "All data in it is permanently deleted. It cannot be undone.".into();
                kind_typed = ids[0].clone();
                (
                    format!("Delete volume {}?", clean(&ids[0])),
                    "Delete volume".into(),
                )
            }
            Op::Remove {
                kind: RemoveKind::Network,
                ids,
                ..
            } => (
                format!("Remove network {}?", self.docker_name(&ids[0])),
                "Remove network".into(),
            ),
            Op::Prune { .. } => {
                cleanup = true;
                let listed: Vec<String> = lines
                    .iter()
                    .filter(|line| {
                        ["Container ", "Image ", "Network ", "Volume ", "Build cache"]
                            .iter()
                            .any(|p| line.starts_with(p))
                    })
                    .cloned()
                    .collect();
                let amount = |word: &str| listed.iter().filter(|l| l.starts_with(word)).count();
                let parts: Vec<String> = [
                    ("Container ", "container"),
                    ("Image ", "image"),
                    ("Network ", "network"),
                    ("Volume ", "volume"),
                ]
                .iter()
                .filter(|(prefix, _)| amount(prefix) > 0)
                .map(|(prefix, word)| count(amount(prefix), word))
                .collect();
                let title = match parts.split_last() {
                    None => "Remove the build cache?".into(),
                    Some((last, [])) => format!("Remove {last}?"),
                    Some((last, rest)) => format!("Remove {} and {last}?", rest.join(", ")),
                };
                if let Some(freed) = lines.iter().find_map(|line| {
                    let rest = line.split("Frees about ").nth(1)?;
                    rest.split(" MB.").next()?.parse::<u64>().ok()
                }) {
                    body = format!("Frees about {}. ", bytes(freed * 1_000_000));
                }
                body.push_str("Only the items listed here are removed.");
                let volumes = amount("Volume ");
                if volumes > 0 {
                    body.push_str(&format!(
                        " {} with their data {} permanently deleted.",
                        count(volumes, "volume"),
                        if volumes == 1 { "is" } else { "are" }
                    ));
                    check = "Delete the volumes and their data".into();
                }
                let verb = format!("Remove {}", count(listed.len(), "item"));
                items = listed;
                items.extend(
                    warnings
                        .iter()
                        .filter(|w| !w.contains("volumes with their data"))
                        .cloned(),
                );
                (title, verb)
            }
            Op::Stack {
                verb: StackVerb::Up,
                project,
                ..
            } => {
                body = "Containers whose settings changed are recreated, which interrupts them. Only continue if you trust these files:".into();
                items = lines.clone();
                (
                    format!("Start {} from its Compose files?", clean(project)),
                    "Start project".into(),
                )
            }
            Op::Stack {
                verb: StackVerb::Down,
                project,
                volumes,
            } => {
                let amount = |word: &str| lines.iter().filter(|l| l.starts_with(word)).count();
                let found = amount("Delete volume ");
                body = format!(
                    "Stops and removes {} and {}. ",
                    count(amount("Remove container "), "container"),
                    count(amount("Remove network "), "network")
                );
                if *volumes && found > 0 {
                    body.push_str(&format!(
                        "{} with their data {} permanently deleted. ",
                        count(found, "volume"),
                        if found == 1 { "is" } else { "are" }
                    ));
                    check = format!("Also delete {} and their data", count(found, "volume"));
                    checked = true;
                } else if *volumes {
                    body.push_str("This project has no volumes. ");
                } else {
                    body.push_str("Volumes are kept. ");
                    check = "Also delete its volumes and their data".into();
                }
                body.push_str(if warnings.iter().any(|w| w.contains("Compose file")) {
                    "You need its Compose file to start it again."
                } else {
                    "You can start it again from here."
                });
                for line in lines
                    .iter()
                    .filter(|l| l.starts_with("Remove ") || l.starts_with("Delete "))
                    .chain(&warnings)
                {
                    if !items.contains(line) {
                        items.push(line.clone());
                    }
                }
                (format!("Take down {}?", clean(project)), "Take down".into())
            }
            Op::Partial { volume } => {
                body =
                    "The failed restore created it. All data in it is permanently deleted.".into();
                (
                    format!("Remove the partial volume {}?", clean(volume)),
                    "Remove volume".into(),
                )
            }
            _ => {
                items = lines.clone();
                if matches!(op, Op::Backupdelete { .. }) {
                    body = "It cannot be undone.".into();
                }
                let (title, verb) = match op {
                    Op::Backupdelete { .. } => ("Delete this archive?", "Delete archive"),
                    Op::Backup { .. } => ("Back up image?", "Back up image"),
                    Op::Update { .. } => ("Back up and pull?", "Back up & pull"),
                    Op::Deploy { .. } => ("Back up and update this service?", "Back up & update"),
                    Op::Rollback { .. } => ("Roll back this service?", "Roll back"),
                    Op::VolumeBackup { .. } => ("Back up volume?", "Back up volume"),
                    Op::VolumeRestore { .. } => ("Restore to a new volume?", "Restore volume"),
                    Op::Restore { .. } => ("Restore image?", "Restore image"),
                    _ => ("Continue?", "Continue"),
                };
                (title.into(), verb.into())
            }
        };
        ui.set_docker_review(clean(detail).into());
        page.set_review_title(title.into());
        page.set_review_body(body.into());
        page.set_review_verb(verb.into());
        page.set_review_items(rows(items.into_iter().map(Into::into).collect()));
        page.set_review_check(check.into());
        page.set_review_checked(checked);
        page.set_review_type(kind_typed.into());
        page.set_review_cleanup(cleanup);
    }

    fn docker_close_review(&self, ui: &MainWindow) {
        self.docker_state.borrow_mut().pending = None;
        let page = ui.global::<DockerUi>();
        page.set_review_title("".into());
        page.set_review_error("".into());
        page.set_review_checked(false);
        page.set_review_check("".into());
        ui.set_docker_review("".into());
    }

    fn docker_confirm(&self, ui: &MainWindow) {
        if self.docker_state.borrow().review_options.as_ref() != Some(&options(ui)) {
            self.docker_close_review(ui);
            ui.set_docker_detail("Options changed. Review the operation again.".into());
            return;
        }
        let page = ui.global::<DockerUi>();
        let checked = page.get_review_checked();
        let label = page.get_review_verb().to_string();
        // Ticked or unticked, but not reviewed like that: review it again.
        let stale = !page.get_review_check().is_empty()
            && self
                .docker_state
                .borrow()
                .pending
                .clone()
                .is_some_and(|mut p| reviewed_volumes(&mut p.op).is_some_and(|v| *v != checked));
        if stale {
            return self.docker_action(ui, "docker-review-check", "");
        }
        let Some(mut asked) = self.docker_state.borrow_mut().pending.take() else {
            return;
        };
        match &mut asked.op {
            Op::Remove {
                kind: RemoveKind::Volume,
                ids,
                typed,
                ..
            } => *typed = ids.first().cloned(),
            Op::Prune { confirm, .. } => *confirm = checked,
            _ => {}
        }
        self.docker_close_review(ui);
        if matches!(asked.op, Op::Partial { .. }) {
            page.set_partial("".into());
        }
        let host = asked.host.clone();
        self.docker_send(ui, asked, move |this, ui, result| match result {
            Ok(reply) => {
                this.docker_state.borrow_mut().checked.clear();
                this.docker_took(ui, &reply, &label);
                this.docker_list(ui, host, true);
            }
            Err(error) => {
                ui.set_docker_running(false);
                let mut text = this.docker_failed(ui, &error);
                // The approval is used up, but the operation never began.
                if ssh_error(&error).is_some_and(declined) {
                    text.push_str(" The operation was not started.");
                }
                ui.set_docker_detail(clean(&text).into());
                this.docker_fill(ui);
            }
        });
    }

    fn docker_bulk(&self, ui: &MainWindow, host: Option<Endpoint>, verb: &str) {
        let mut ids: Vec<String> = self.docker_state.borrow().checked.iter().cloned().collect();
        ids.sort();
        ids.truncate(100);
        if ids.is_empty() {
            return;
        }
        if verb == "remove" {
            let force = self.docker_running_ids(&ids);
            let op = Op::Remove {
                kind: RemoveKind::Container,
                ids,
                force,
                volumes: false,
                typed: None,
            };
            self.docker_review(ui, request(host, op));
            return;
        }
        let (verb, label) = match verb {
            "start" => (BulkVerb::Start, "Starting containers"),
            "stop" => (BulkVerb::Stop, "Stopping containers"),
            _ => (BulkVerb::Restart, "Restarting containers"),
        };
        self.docker_click(ui, host, Op::Bulk { verb, ids }, "", label);
    }

    fn docker_running_ids(&self, ids: &[String]) -> bool {
        let state = self.docker_state.borrow();
        ids.iter().any(|id| {
            item(&state.list, "containers", "id", id).is_some_and(|c| {
                matches!(
                    c["state"].as_str(),
                    Some("running" | "restarting" | "paused")
                )
            })
        })
    }

    /// What an object is called, for a question.
    fn docker_name(&self, id: &str) -> String {
        let state = self.docker_state.borrow();
        let list = &state.list;
        let short = || clean(&id.chars().take(19).collect::<String>());
        if let Some(found) = item(list, "containers", "id", id) {
            return clean(found["name"].as_str().unwrap_or(""));
        }
        if let Some(found) = item(list, "images", "id", id) {
            let tags = strings(&found["tags"]).join(", ");
            return if tags.is_empty() { short() } else { tags };
        }
        match item(list, "networks", "id", id) {
            Some(found) => clean(found["name"].as_str().unwrap_or("")),
            None => short(),
        }
    }

    fn docker_cleanup(&self, ui: &MainWindow, host: Option<Endpoint>) {
        let page = ui.global::<DockerUi>();
        self.docker_state.borrow_mut().groups.clear();
        page.set_groups(rows(Vec::new()));
        page.set_cleanup_open(true);
        self.docker_send(
            ui,
            request(host, Op::Reclaimable),
            |this, ui, result| match result {
                Ok(reply) => {
                    let value = serde_json::to_value(&reply).unwrap_or_default();
                    this.docker_state.borrow_mut().groups = value["groups"]
                        .as_array()
                        .into_iter()
                        .flatten()
                        .map(|group| (group.clone(), group["selected"] == true))
                        .collect();
                    this.docker_show_groups(ui);
                }
                Err(error) => {
                    ui.global::<DockerUi>().set_cleanup_open(false);
                    let text = this.docker_failed(ui, &error);
                    ui.set_docker_detail(clean(&text).into());
                }
            },
        );
    }

    fn docker_toggle_group(&self, ui: &MainWindow, index: &str) {
        if let Ok(index) = index.parse::<usize>()
            && let Some(group) = self.docker_state.borrow_mut().groups.get_mut(index)
        {
            group.1 = !group.1;
        }
        self.docker_show_groups(ui);
    }

    fn docker_show_groups(&self, ui: &MainWindow) {
        let groups = self
            .docker_state
            .borrow()
            .groups
            .iter()
            .map(|(group, on)| {
                let kind = group["kind"].as_str().unwrap_or("");
                let title = match kind {
                    "stopped-containers" => "Stopped containers",
                    "dangling-images" => "Images without a tag",
                    "unused-images" => "Unused images",
                    "unused-networks" => "Unused networks",
                    "build-cache" => "Build cache",
                    "unused-volumes" => "Unused volumes and their data",
                    other => other,
                };
                let names: Vec<String> = group["items"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .map(|i| clean(i["name"].as_str().unwrap_or("")))
                    .collect();
                let total = group["count"]
                    .as_u64()
                    .filter(|n| *n > 0)
                    .unwrap_or(names.len() as u64);
                let size = group["size"]
                    .as_u64()
                    .map_or_else(String::new, |s| format!(", {}", bytes(s)));
                let mut detail = names[..names.len().min(20)].join(", ");
                if names.len() > 20 {
                    detail.push_str(&format!(" and {} more", names.len() - 20));
                }
                DockerGroup {
                    kind: kind.into(),
                    label: format!("{title} ({total}{size})").into(),
                    detail: detail.into(),
                    checked: *on && total > 0,
                    empty: total == 0,
                }
            })
            .collect();
        ui.global::<DockerUi>().set_groups(rows(groups));
    }

    /// The reason in words. A changed host key also raises its warning.
    fn docker_failed(&self, ui: &MainWindow, error: &anyhow::Error) -> String {
        if let Some(error) = ssh_error(error) {
            self.ssh_failed(ui, error);
        }
        error.to_string()
    }

    /// Show the last list that was read, with the filter applied.
    fn docker_fill(&self, ui: &MainWindow) {
        let page = ui.global::<DockerUi>();
        let tab = ui.get_docker_tab();
        let state = self.docker_state.borrow();
        let list = &state.list;
        if matches!(tab.as_str(), "compose" | "backups") {
            let filter = page.get_filter().to_lowercase();
            let podman = page.get_engine().starts_with("Podman");
            let entries = if tab == "compose" {
                compose_entries(&state, &filter)
            } else {
                archive_entries(list, &filter, podman)
            };
            drop(state);
            page.set_note("".into());
            page.set_hidden(0);
            page.set_selected(0);
            // Keeps the scroll position when the same rows are there.
            let model = page.get_entries();
            if model.row_count() == entries.len() {
                for (index, row) in entries.into_iter().enumerate() {
                    model.set_row_data(index, row);
                }
            } else {
                page.set_entries(rows(entries));
            }
            return;
        }
        let filter = page.get_filter().to_lowercase();
        let matches = |texts: &[&str]| {
            filter.is_empty() || texts.iter().any(|t| t.to_lowercase().contains(&filter))
        };
        let menu = |entries: &[(&str, &str, bool)]| {
            let actions = entries
                .iter()
                .map(|(label, _, danger)| MenuAction {
                    label: (*label).into(),
                    danger: *danger,
                    ..MenuAction::default()
                })
                .collect();
            let ops = entries.iter().map(|(_, op, _)| (*op).into()).collect();
            (rows(actions), rows(ops))
        };
        let mut shown: Vec<DockerItem> = Vec::new();
        let mut hidden = 0;
        let all = |key: &str| list[key].as_array().cloned().unwrap_or_default();
        match tab.as_str() {
            "containers" => {
                let mut found = all("containers");
                let running = |c: &Value| c["state"] == "running";
                let project = |c: &Value| c["project"].as_str().unwrap_or("").to_string();
                // Projects with something running first, the loose ones last.
                let live: HashSet<String> =
                    found.iter().filter(|c| running(c)).map(&project).collect();
                found.sort_by_key(|c| {
                    let p = project(c);
                    (p.is_empty(), !live.contains(&p), p, !running(c))
                });
                let grouped = found.iter().any(|c| !project(c).is_empty());
                let mut last = None;
                for c in &found {
                    let id = c["id"].as_str().unwrap_or("");
                    let name = clean(c["name"].as_str().unwrap_or(""));
                    let image = clean(c["image"].as_str().unwrap_or(""));
                    let status = clean(c["status"].as_str().unwrap_or(""));
                    let group = clean(&project(c));
                    if !matches(&[&name, &image, &status, &group]) {
                        continue;
                    }
                    let word = c["state"].as_str().unwrap_or("unknown");
                    if page.get_running_only()
                        && !matches!(word, "running" | "restarting" | "paused")
                    {
                        hidden += 1;
                        continue;
                    }
                    if grouped && last.as_ref() != Some(&group) {
                        shown.push(DockerItem {
                            name: if group.is_empty() {
                                "Not part of a Compose project".into()
                            } else {
                                group.as_str().into()
                            },
                            group: true,
                            ..DockerItem::default()
                        });
                        last = Some(group);
                    }
                    let health = c["health"].as_str();
                    let ports: Vec<String> = c["ports"]
                        .as_array()
                        .into_iter()
                        .flatten()
                        .map(|p| match p["host"].as_str() {
                            Some(host) => format!(
                                "{}->{}",
                                clean(host),
                                clean(p["container"].as_str().unwrap_or(""))
                            ),
                            None => clean(p["container"].as_str().unwrap_or("")),
                        })
                        .collect();
                    let mut sub = vec![image, status];
                    if !ports.is_empty() {
                        sub.push(ports.join(", "));
                    }
                    let (tone, label) = match (word, health) {
                        ("running", Some("unhealthy")) => (Tone::Bad, "unhealthy"),
                        ("running", _) => (Tone::Ok, "running"),
                        ("paused" | "restarting" | "removing", _) => (Tone::Warn, word),
                        ("dead", _) => (Tone::Bad, word),
                        _ => (Tone::Neutral, word),
                    };
                    let (primary, primary_op) = match word {
                        "running" | "restarting" => ("Stop", "stop"),
                        "paused" => ("Resume", "unpause"),
                        _ => ("Start", "start"),
                    };
                    let mut entries = vec![("Restart", "restart", false)];
                    match word {
                        "running" => entries.push(("Pause", "pause", false)),
                        "paused" => entries.push(("Stop", "stop", false)),
                        _ => {}
                    }
                    entries.push(("Rename", "rename", false));
                    if matches!(word, "running" | "restarting" | "paused") {
                        entries.push(("Kill…", "kill", true));
                    }
                    entries.push(("Remove…", "remove", true));
                    entries.push(("Diagnose with AI", "diagnose", false));
                    let (menu, menu_ops) = menu(&entries);
                    shown.push(DockerItem {
                        id: id.into(),
                        name: name.into(),
                        sub: sub.join(" · ").into(),
                        state: label.into(),
                        tone,
                        group: false,
                        checked: state.checked.contains(id),
                        busy: state.acting.contains(id),
                        primary: primary.into(),
                        primary_op: primary_op.into(),
                        logs: true,
                        menu,
                        menu_ops,
                    });
                }
            }
            "images" => {
                let podman = page.get_engine().starts_with("Podman");
                for image in all("images") {
                    let id = image["id"].as_str().unwrap_or("");
                    let tags = strings(&image["tags"]);
                    let name = if tags.is_empty() {
                        "(no tag)".to_string()
                    } else {
                        tags.join(", ")
                    };
                    if !matches(&[&name, id]) {
                        continue;
                    }
                    let mut sub = vec![id.chars().take(19).collect::<String>()];
                    if let Some(size) = image["size"].as_u64() {
                        sub.push(bytes(size));
                    }
                    if podman {
                        sub.push("Backup not available with Podman".into());
                    }
                    let mut entries = Vec::new();
                    if !podman && tags.len() == 1 && tagged(&tags[0]) {
                        entries.push(("Back up & pull", "update", false));
                    }
                    entries.push(("Remove…", "remove", true));
                    let (menu, menu_ops) = menu(&entries);
                    let recovery = image["recovery"] == true;
                    shown.push(DockerItem {
                        id: id.into(),
                        name: name.into(),
                        sub: sub.join(" · ").into(),
                        state: if recovery {
                            "rollback copy".into()
                        } else {
                            "".into()
                        },
                        tone: Tone::Info,
                        primary: if podman {
                            "".into()
                        } else {
                            "Back up image".into()
                        },
                        primary_op: "backup".into(),
                        menu,
                        menu_ops,
                        ..DockerItem::default()
                    });
                }
            }
            "volumes" => {
                let mut found: Vec<(String, String)> = all("volumes")
                    .iter()
                    .map(|v| {
                        let text = |key: &str| clean(v[key].as_str().unwrap_or(""));
                        (text("name"), text("driver"))
                    })
                    .collect();
                if found.is_empty() {
                    // The details could not be read.
                    found = state
                        .items
                        .iter()
                        .filter(|row| row.kind == "volume")
                        .map(|row| (row.id.clone(), clean(&row.image)))
                        .collect();
                }
                let podman = page.get_engine().starts_with("Podman");
                for (name, driver) in found {
                    if !matches(&[&name, &driver]) {
                        continue;
                    }
                    let (menu, menu_ops) = menu(&[("Remove…", "remove", true)]);
                    shown.push(DockerItem {
                        id: name.as_str().into(),
                        name: name.as_str().into(),
                        sub: driver.into(),
                        primary: if podman {
                            "".into()
                        } else {
                            "Back up volume".into()
                        },
                        primary_op: "volume-backup".into(),
                        menu,
                        menu_ops,
                        ..DockerItem::default()
                    });
                }
            }
            _ => {
                for net in all("networks") {
                    let text = |key: &str| clean(net[key].as_str().unwrap_or(""));
                    let (id, name, driver) = (text("id"), text("name"), text("driver"));
                    let subnets = strings(&net["subnets"]).join(", ");
                    let used = strings(&net["containers"]).join(", ");
                    if !matches(&[&name, &driver, &subnets, &used]) {
                        continue;
                    }
                    let mut sub = vec![driver];
                    if !subnets.is_empty() {
                        sub.push(subnets);
                    }
                    if !used.is_empty() {
                        sub.push(format!("used by {used}"));
                    }
                    let builtin = net["builtin"] == true;
                    let (menu, menu_ops) = menu(if builtin {
                        &[]
                    } else {
                        &[("Remove…", "remove", true)]
                    });
                    shown.push(DockerItem {
                        id: id.into(),
                        name: name.into(),
                        sub: sub.join(" · ").into(),
                        state: if builtin {
                            "built in".into()
                        } else if net["internal"] == true {
                            "internal".into()
                        } else {
                            "".into()
                        },
                        menu,
                        menu_ops,
                        ..DockerItem::default()
                    });
                }
                let drivers = strings(&list["drivers"]);
                let drivers = if drivers.is_empty() {
                    vec!["bridge".into()]
                } else {
                    drivers
                };
                page.set_drivers(rows(drivers.into_iter().map(Into::into).collect()));
            }
        }
        let total = list["total"].as_u64().unwrap_or(0);
        let listed = list[tab.as_str()].as_array().map_or(0, Vec::len) as u64;
        let mut note = String::new();
        if total > listed {
            note = format!("Showing {listed} of {total}");
        }
        if let Some(skipped) = list["skipped"].as_u64().filter(|n| *n > 0) {
            note.push_str(&format!(" {skipped} lines could not be read."));
        }
        let selected = state.checked.len();
        drop(state);
        page.set_note(note.trim().into());
        page.set_hidden(hidden);
        page.set_selected(selected as i32);
        // Keeps the scroll position when the same rows are there.
        let model = page.get_items();
        if model.row_count() == shown.len() {
            for (index, row) in shown.into_iter().enumerate() {
                model.set_row_data(index, row);
            }
        } else {
            page.set_items(rows(shown));
        }
    }
}

/// The choice about volumes that a review is bound to.
fn reviewed_volumes(op: &mut Op) -> Option<&mut bool> {
    match op {
        Op::Remove {
            kind: RemoveKind::Container,
            volumes,
            ..
        }
        | Op::Stack {
            verb: StackVerb::Down,
            volumes,
            ..
        } => Some(volumes),
        _ => None,
    }
}

fn standing(running: u64, total: u64) -> (String, Tone) {
    match (running, total) {
        (_, 0) => ("Down".into(), Tone::Neutral),
        (r, t) if r == t => ("Running".into(), Tone::Ok),
        (0, _) => ("Stopped".into(), Tone::Neutral),
        (r, t) => (format!("{r} of {t} running"), Tone::Warn),
    }
}

/// One card per project with its services, then what belongs to no project.
fn compose_entries(state: &State, filter: &str) -> Vec<DockerEntry> {
    let matches = |texts: &[&str]| {
        filter.is_empty() || texts.iter().any(|t| t.to_lowercase().contains(filter))
    };
    let older: Vec<&Row> = state.items.iter().filter(|r| r.kind == "service").collect();
    let mut grouped = HashSet::new();
    let mut shown = Vec::new();
    for stack in state.list["stacks"].as_array().into_iter().flatten() {
        let project = stack["project"].as_str().unwrap_or("");
        let name = clean(project);
        let services = stack["services"].as_array().cloned().unwrap_or_default();
        for service in &services {
            grouped.extend(strings(&service["containers"]));
        }
        let mut words = vec![name.clone()];
        for service in &services {
            words.push(clean(service["name"].as_str().unwrap_or("")));
            words.push(clean(service["image"].as_str().unwrap_or("")));
        }
        if !matches(&words.iter().map(String::as_str).collect::<Vec<_>>()) {
            continue;
        }
        let running = stack["running"].as_u64().unwrap_or(0);
        let total = stack["total"].as_u64().unwrap_or(0);
        let up = stack["up"] == true;
        let (word, tone) = standing(running, total);
        shown.push(DockerEntry {
            kind: "project".into(),
            project: project.into(),
            name: name.as_str().into(),
            sub: strings(&stack["files"]).join(", ").into(),
            note: if up {
                "".into()
            } else {
                "Its Compose files are not known or not found, so there is no Up.".into()
            },
            state: word.into(),
            tone,
            busy: state.acting.contains(&format!("p:{project}")),
            up,
            start: total > 0 && running == 0,
            stop: running > 0,
            restart: total > 0,
            logs: total > 0,
            down: total > 0,
            forget: total == 0 && stack["saved"] == true,
            ..DockerEntry::default()
        });
        for service in &services {
            let containers = strings(&service["containers"]);
            let row = older.iter().find(|r| containers.contains(&r.id));
            let reason = service["reason"].as_str().unwrap_or("");
            let mut entry = service_entry(row.filter(|_| reason.is_empty()).copied());
            let (word, tone) = standing(
                service["running"].as_u64().unwrap_or(0),
                containers.len() as u64,
            );
            entry.project = name.as_str().into();
            entry.name = clean(service["name"].as_str().unwrap_or("")).into();
            if !entry.update {
                entry.id = containers.first().map_or("", String::as_str).into();
            }
            let mut sub = vec![clean(service["image"].as_str().unwrap_or(""))];
            if let Some(row) = row {
                sub.push(clean(&row.status));
            }
            entry.sub = sub.join(" · ").into();
            entry.note = match reason {
                "" => "".into(),
                "one-off" => "A one-off container has no update.".into(),
                "multi-file" => "Back up & update needs a single Compose file.".into(),
                "file not found on this machine" => "Its Compose file was not found.".into(),
                "replicated" => "Back up & update handles one container per service.".into(),
                "digest-pinned" => "The image is pinned to a digest.".into(),
                other => clean(other).into(),
            };
            entry.state = word.into();
            entry.tone = tone;
            shown.push(entry);
        }
    }
    for row in older {
        let (name, image) = (clean(&row.name), clean(&row.image));
        if grouped.contains(&row.id) || !matches(&[&name, &image]) {
            continue;
        }
        let mut entry = service_entry(Some(row));
        entry.name = name.into();
        entry.sub = format!("{image} · {}", clean(&row.status)).into();
        entry.note = format!("Compose file: {}", clean(&row.file)).into();
        shown.push(entry);
    }
    shown
}

/// A service row. With the row of the reviewed update, it can be updated.
fn service_entry(row: Option<&Row>) -> DockerEntry {
    DockerEntry {
        kind: "service".into(),
        id: row.map_or("", |r| r.id.as_str()).into(),
        update: row.is_some_and(|r| !r.file.is_empty()),
        recovery: row.is_some_and(|r| r.recovery),
        ..DockerEntry::default()
    }
}

/// The saved archives, newest first as they come.
fn archive_entries(list: &Value, filter: &str, podman: bool) -> Vec<DockerEntry> {
    list["backups"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|b| {
            let file = b["file"].as_str()?;
            let remote = b["remote"] == true;
            let volume = b["kind"] == "volume";
            let name = archive_name(b);
            let wanted = format!("{name} {file}").to_lowercase();
            if !filter.is_empty() && !wanted.contains(filter) {
                return None;
            }
            let sub = format!(
                "{} archive · {} · {} · {}",
                if volume { "Volume" } else { "Image" },
                if remote { "SSH server" } else { "This device" },
                date(b["created"].as_u64().unwrap_or(0)),
                bytes(b["size"].as_u64().unwrap_or(0))
            );
            Some(DockerEntry {
                kind: "archive".into(),
                id: format!("{}:{file}", if remote { "remote" } else { "local" }).into(),
                name: name.into(),
                sub: sub.into(),
                note: if podman {
                    format!("{} · Restore is not available with Podman.", clean(file)).into()
                } else {
                    clean(file).into()
                },
                local: !remote,
                volume,
                restore: !podman,
                ..DockerEntry::default()
            })
        })
        .collect()
}

/// The tag of an image, else its short ID; the name of a volume.
fn archive_name(backup: &Value) -> String {
    let subject = backup["subject"].as_str().unwrap_or("");
    match backup["tag"].as_str() {
        Some(tag) => clean(tag),
        None if backup["kind"] == "image" => clean(
            &subject
                .trim_start_matches("sha256:")
                .chars()
                .take(12)
                .collect::<String>(),
        ),
        None => clean(subject),
    }
}

/// Seconds since 1970 as a UTC date and time.
fn date(seconds: u64) -> String {
    if seconds == 0 {
        return "Unknown date".into();
    }
    // Days to year, month and day (the civil calendar from March).
    let days = seconds / 86_400 + 719_468;
    let era = days / 146_097;
    let of_era = days % 146_097;
    let year_of_era = (of_era - of_era / 1460 + of_era / 36_524 - of_era / 146_096) / 365;
    let of_year = of_era - (365 * year_of_era + year_of_era / 4 - year_of_era / 100);
    let march = (5 * of_year + 2) / 153;
    let day = of_year - (153 * march + 2) / 5 + 1;
    let month = if march < 10 { march + 3 } else { march - 9 };
    let year = year_of_era + era * 400 + u64::from(month <= 2);
    format!(
        "{year}-{month:02}-{day:02} {:02}:{:02} UTC",
        seconds / 3600 % 24,
        seconds / 60 % 60
    )
}

/// The newest values as bars from 0 to 1. `top` is the full height, or with 0
/// the largest value.
fn bars(values: &[f64], top: f64) -> slint::ModelRc<f32> {
    let values = &values[values.len().saturating_sub(BARS)..];
    let largest = values.iter().copied().fold(0.0, f64::max);
    let top = top.max(largest).max(1.0);
    rows(values.iter().map(|v| (v / top) as f32).collect())
}

/// The inspected container in lines.
fn summary(found: &Value) -> String {
    let text = |value: &Value| clean(value.as_str().unwrap_or(""));
    let list = |value: &Value, line: &dyn Fn(&Value) -> String| -> Vec<String> {
        value.as_array().into_iter().flatten().map(line).collect()
    };
    let mut out = Vec::new();
    let mut add = |label: &str, value: String| {
        if !value.is_empty() {
            out.push(format!("{label}: {value}"));
        }
    };
    add("Name", text(&found["name"]));
    add("Image", text(&found["image"]));
    add("State", text(&found["state"]));
    add("Health", text(&found["health"]));
    if let Some(code) = found["exitCode"].as_i64() {
        add("Exit code", code.to_string());
    }
    add("Created", text(&found["created"]));
    add("Restart", text(&found["restart"]));
    add("Command", list(&found["command"], &text).join(" "));
    add(
        "Ports",
        list(&found["ports"], &|p| match p["host"].as_str() {
            Some(host) => format!("{}->{}", clean(host), text(&p["container"])),
            None => text(&p["container"]),
        })
        .join(", "),
    );
    add(
        "Mounts",
        list(&found["mounts"], &|m| {
            format!("{} -> {}", text(&m["source"]), text(&m["target"]))
        })
        .join(", "),
    );
    add(
        "Networks",
        list(&found["networks"], &|n| {
            format!(
                "{} {}",
                text(&n["network"]),
                list(&n["addresses"], &text).join(" ")
            )
        })
        .join(", "),
    );
    add("Environment", list(&found["environment"], &text).join(", "));
    out.join("\n")
}

fn request(host: Option<Endpoint>, op: Op) -> Request {
    Request {
        host,
        op,
        ticket: None,
    }
}

fn item<'a>(list: &'a Value, key: &str, field: &str, value: &str) -> Option<&'a Value> {
    list[key].as_array()?.iter().find(|row| row[field] == value)
}

fn strings(value: &Value) -> Vec<String> {
    value
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|v| v.as_str().map(clean))
        .collect()
}

/// Server text without control and text-direction characters.
fn clean(text: &str) -> String {
    text.chars()
        .filter(|c| {
            *c == '\n'
                || !(c.is_control()
                    || matches!(c, '\u{61c}' | '\u{200e}' | '\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}'))
        })
        .collect()
}

fn count(n: usize, word: &str) -> String {
    format!("{n} {word}{}", if n == 1 { "" } else { "s" })
}

fn bytes(size: u64) -> String {
    let mut value = size as f64;
    let mut unit = "B";
    for next in ["KiB", "MiB", "GiB", "TiB"] {
        if value < 1024.0 {
            break;
        }
        value /= 1024.0;
        unit = next;
    }
    if unit == "B" {
        format!("{size} B")
    } else {
        format!("{value:.1} {unit}")
    }
}

/// For a failure that means there is no engine to talk to: a command that
/// helps, or an empty one. The engine reports these in fixed words.
fn cause(text: &str) -> Option<&'static str> {
    if text.contains("not running or its socket is unreachable") {
        Some("sudo systemctl start docker")
    } else if text.contains("Permission denied on the Docker socket") {
        Some("dockerd-rootless-setuptool.sh install")
    } else if text.contains("Docker is not installed") || text.contains("Docker was not found") {
        Some("")
    } else {
        None
    }
}

fn options(ui: &MainWindow) -> (String, String, bool, bool, bool) {
    (
        ui.get_docker_image().to_string(),
        ui.get_docker_volume_name().to_string(),
        ui.get_docker_live(),
        ui.get_docker_local(),
        ui.get_docker_remote(),
    )
}

fn tagged(name: &str) -> bool {
    !name.is_empty()
        && !name.contains(',')
        && !name.contains("<none>")
        && name.rsplit('/').next().is_some_and(|tag| tag.contains(':'))
}

fn listing_op(ui: &MainWindow) -> Op {
    match ui.get_docker_tab().as_str() {
        "images" => Op::Images,
        "volumes" => Op::Volumes,
        "networks" => Op::Networks,
        "compose" => Op::Compose,
        "backups" => Op::Backups,
        _ => Op::Containers,
    }
}
