//! The Network page. It shows the status that the supervisor publishes, and reads the
//! whole list only after an action and when the page opens.
mod form;
#[cfg(test)]
pub(super) mod tests;
mod text;

pub(super) use form::is_profile;

use super::{Client, DotState, MainWindow, NetRow, NetworkUi, prompts::ChangedKey, rows};
use crate::network::{Action, ConnectRefusal, Listing, Password, Refusal, Row, Stage, VpnStatus};
use rs_termix_core::{Host, NetworkKind};
use slint::{ComponentHandle, Model, ModelRc, Timer, TimerMode, VecModel};
use std::{collections::VecDeque, time::Duration};

/// Nobody publishes changes of a tunnel yet, so an active one is asked for: while its row
/// is visible, and otherwise only to notice its end. Asking also counts the VPN's bytes, so
/// out of sight it is not done while a VPN is active.
const TUNNEL_SHOWN: Duration = Duration::from_secs(2);
const TUNNEL_HIDDEN: Duration = Duration::from_secs(10);

#[derive(Default)]
pub(super) struct State {
    pub(super) items: Vec<Row>,
    hosts: Vec<Host>,
    desktop_sign_in: bool,
    setup: [Option<&'static str>; 2],
    form: form::Form,
    /// The page is on the screen.
    shown: bool,
    /// The name and key of the request that is on its way.
    running: Option<(String, String)>,
    /// Clicked meanwhile. No click may get lost.
    queue: VecDeque<Job>,
    /// Why a request was refused, while the ones after it still run.
    refused: Option<String>,
    /// What the open question is about.
    asked: Option<Asked>,
    /// Lists again while a tunnel is active. Stopped otherwise.
    tunnels: Timer,
    /// Counts the minutes of a connected VPN while its row is visible.
    minute: Timer,
}
struct Job {
    name: String,
    /// The profile, or the form for a save.
    key: String,
    work: Work,
}
enum Work {
    Action(Box<Action>),
    Want(Want),
}
impl Work {
    fn action(action: Action) -> Self {
        Self::Action(Box::new(action))
    }
}
/// Something to start. It can need a review first, or the end of another VPN.
#[derive(Clone)]
struct Want {
    id: String,
    how: How,
    replace: bool,
    review: Option<String>,
}
/// No `Debug`: it carries what the user typed.
#[derive(Clone)]
enum How {
    Connect {
        password: Option<Password>,
        passphrase: Option<Password>,
        remember: bool,
    },
    Desktop,
    Files(form::File),
    Tunnel,
}
enum Asked {
    Start(Want),
    Do { name: &'static str, id: String },
    Help,
    Quit,
}
impl Want {
    fn connect(id: &str) -> Self {
        let how = How::Connect {
            password: None,
            passphrase: None,
            remember: false,
        };
        Self::new(id, how)
    }
    fn new(id: &str, how: How) -> Self {
        Self {
            id: id.into(),
            how,
            replace: false,
            review: None,
        }
    }
    fn action(self, revision: String) -> Action {
        let Self {
            id,
            how,
            replace,
            review,
        } = self;
        match how {
            How::Connect {
                password,
                passphrase,
                remember,
            } => Action::Connect {
                id,
                revision,
                password,
                passphrase,
                remember,
                replace,
                review,
            },
            How::Desktop => Action::DesktopSignIn {
                id,
                revision,
                review,
            },
            How::Files(file) => Action::AddVpnFile {
                id,
                revision,
                import: file.import(),
                review,
            },
            How::Tunnel => Action::Start {
                id,
                revision,
                review: review.unwrap_or_default(),
            },
        }
    }
}
impl State {
    fn busy(&self) -> bool {
        self.running.is_some()
    }
    /// The last request for this key is the same one, such as a double click.
    fn repeated(&self, name: &str, key: &str) -> bool {
        self.queue
            .iter()
            .rev()
            .map(|job| (&job.name, &job.key))
            .chain(self.running.iter().map(|(name, key)| (name, key)))
            .find(|(_, k)| *k == key)
            .is_some_and(|(n, _)| n == name)
    }
    fn row(&self, id: &str) -> Option<&Row> {
        self.items.iter().find(|r| r.profile.id == id)
    }
    fn setup(&self, kind: NetworkKind) -> Option<&'static str> {
        self.setup[usize::from(kind == NetworkKind::Openconnect)]
    }
}

fn changed_key(rows: &[Row], id: &str) -> Option<ChangedKey> {
    let row = rows.iter().find(|r| r.profile.id == id)?;
    ChangedKey::from_json(row.host_key.as_ref()?)
}

/// Change what differs and keep the rest, with the focus that is in it.
fn update(model: ModelRc<NetRow>, new: Vec<NetRow>) -> Option<ModelRc<NetRow>> {
    // Another number of rows, or others.
    let same = model.row_count() == new.len() && model.iter().zip(&new).all(|(a, b)| a.id == b.id);
    if !same {
        return Some(std::rc::Rc::new(VecModel::from(new)).into());
    }
    for (index, row) in new.into_iter().enumerate() {
        if model.row_data(index).as_ref() != Some(&row) {
            model.set_row_data(index, row);
        }
    }
    None
}

fn now() -> i64 {
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH);
    now.map_or(0, |d| d.as_millis().try_into().unwrap_or(i64::MAX))
}

pub(super) fn dot(status: &VpnStatus) -> DotState {
    match status.stage {
        Stage::Off => DotState::Off,
        Stage::Connected => DotState::On,
        Stage::NeedsSignIn => DotState::Warn,
        Stage::Failed => DotState::Bad,
        _ if status.asking => DotState::Warn,
        _ => DotState::Busy,
    }
}

impl Client {
    #[cfg(test)]
    pub(super) fn network_busy(&self) -> bool {
        self.network_state.borrow().busy()
    }
    /// A timer of this page runs.
    #[cfg(test)]
    pub(super) fn network_waits(&self) -> bool {
        let state = self.network_state.borrow();
        state.tunnels.running() || state.minute.running()
    }

    /// Follow the VPN for as long as the window exists.
    pub(super) fn install_network(&self, ui: &MainWindow) {
        let client = self.clone();
        ui.global::<NetworkUi>().on_action(move |_, name, arg| {
            if let Some(ui) = client.ui.upgrade() {
                client.action(&ui, &name, &arg);
            }
        });
        self.install_forms(ui);
        let client = self.clone();
        let mut status = self.network.vpn_status();
        slint::spawn_local(async move {
            loop {
                if let Some(ui) = client.ui.upgrade() {
                    let now = status.borrow_and_update().clone();
                    client.vpn_changed(&ui, now.as_ref());
                } else {
                    break;
                }
                if status.changed().await.is_err() {
                    break;
                }
            }
        })
        .expect("Slint UI thread");
        // The chip and the tray need the VPNs before the page opens. Without a profile,
        // nothing looks for VPN clients or a keyring.
        let store = self.store.clone();
        self.task(
            async move { store.list_network_profiles().await },
            |this, ui, list| {
                if list.is_ok_and(|l| !l.profiles.is_empty() || l.unreadable > 0) {
                    this.network_action(ui, "network-refresh", "");
                }
            },
            // No busy state.
            |_, _| {},
        );
    }

    /// The panes or the window changed. Opening the page lists again.
    pub(super) fn network_visible(&self, ui: &MainWindow) {
        let shown = !self.background.hidden() && ui.invoke_page_shown("network".into());
        let before = std::mem::replace(&mut self.network_state.borrow_mut().shown, shown);
        if shown == before {
            return;
        }
        self.network.vpn_traffic(shown);
        if shown {
            self.look_again();
            self.show_network(ui);
        } else {
            self.network_state.borrow().minute.stop();
        }
        self.watch_tunnels();
    }

    /// The active or last VPN of this run.
    pub(super) fn vpn(&self) -> Option<VpnStatus> {
        #[cfg(test)]
        if let Some(status) = &*self.background.vpn.borrow() {
            return Some(status.clone());
        }
        self.network.vpn_status().borrow().clone()
    }
    /// The name of the VPN that quitting would end.
    pub(super) fn active_vpn(&self) -> Option<String> {
        self.vpn().filter(VpnStatus::active).map(|s| s.name)
    }
    pub(super) fn connections_active(&self) -> bool {
        let state = self.network_state.borrow();
        let tunnel = |r: &Row| r.running && !r.profile.spec.kind.is_vpn();
        self.active_vpn().is_some() || state.items.iter().any(tunnel)
    }

    fn vpn_changed(&self, ui: &MainWindow, status: Option<&VpnStatus>) {
        self.show_network(ui);
        if let Some(status) = status {
            self.vpn_notices(ui, status);
        }
        self.connections_changed(ui);
    }

    fn network_row(&self, state: &State, row: &Row, now: i64) -> NetRow {
        let spec = &row.profile.spec;
        let (id, name) = (row.profile.id.as_str(), spec.name.as_str());
        if !spec.kind.is_vpn() {
            let word = text::tunnel(row);
            let failed =
                matches!(row.state.as_str(), "failed" | "needs-login") && word != "Cancelled";
            let blocked = !row.running && !row.can_start;
            let mut parts = vec![word.to_owned()];
            // Without a problem the detail only describes the tunnel once more.
            if !row.review.starts_with(&row.detail) {
                parts.push(row.detail.clone());
            }
            parts.extend(text::traffic(row).filter(|_| row.running));
            let (button, act) = match row.state.as_str() {
                _ if row.host_key.is_some() => ("", ""),
                _ if blocked => ("Edit", "network-edit"),
                "needs-login" => ("Sign in", "network-tunnel-switch"),
                "failed" => ("Try again", "network-tunnel-switch"),
                _ => ("", ""),
            };
            return NetRow {
                id: id.into(),
                name: name.into(),
                vpn: false,
                dot: match row.state.as_str() {
                    "running" => DotState::On,
                    "needs-login" => DotState::Warn,
                    "failed" if failed => DotState::Bad,
                    _ if row.running => DotState::Busy,
                    _ => DotState::Off,
                },
                on: row.state == "running",
                busy: row.running && row.state != "running",
                state: word.into(),
                caption: text::route(row, &state.hosts).into(),
                text: parts.join(" · ").into(),
                bad: failed,
                button: button.into(),
                act: act.into(),
                key_changed: row.host_key.is_some(),
                blocked: if blocked { row.detail.as_str() } else { "" }.into(),
                ..Default::default()
            };
        }
        let status = self.vpn().filter(|s| s.id == id);
        let status = status.unwrap_or_else(|| VpnStatus::off(id, name));
        let desktop = state.desktop_sign_in && spec.kind == NetworkKind::Openconnect;
        let missing = !row.missing.is_empty() && !status.active();
        let ended = matches!(status.stage, Stage::Failed | Stage::NeedsSignIn);
        let code = match &status.error {
            Some(error) if ended => Some(error.code),
            _ if missing => Some("material-missing"),
            _ => None,
        };
        let button = code.and_then(|code| text::button(code, spec.kind, desktop));
        let (button, act) = button.unwrap_or_default();
        let options = row.options;
        NetRow {
            id: id.into(),
            name: name.into(),
            vpn: true,
            dot: dot(&status),
            on: status.stage == Stage::Connected,
            busy: status.active() && status.stage != Stage::Connected,
            state: text::state(&status).into(),
            caption: text::caption(spec).into(),
            text: if missing && status.stage == Stage::Off {
                "The certificate or key for this VPN is not on this device.".into()
            } else {
                text::vpn(&status, now).into()
            },
            bad: ended && code != Some("cancelled"),
            note: status.notice.as_deref().unwrap_or_default().into(),
            button: button.into(),
            act: act.into(),
            reconnect: options.is_some_and(|o| o.reconnect),
            launch: options.is_some_and(|o| o.on_launch),
            saved: row.saved_password || row.saved_passphrase || row.saved_pins > 0,
            desktop,
            key_changed: false,
            blocked: state.setup(spec.kind).unwrap_or_default().into(),
        }
    }

    /// Bring the rows, the chip and the tray up to date.
    fn show_network(&self, ui: &MainWindow) {
        let now = now();
        let state = self.network_state.borrow();
        let row = |row| self.network_row(&state, row, now);
        let is_vpn = |row: &&Row| row.profile.spec.kind.is_vpn();
        let vpns: Vec<_> = state.items.iter().filter(is_vpn).map(row).collect();
        let tunnels = state.items.iter().filter(|r| !is_vpn(r));
        let tunnels: Vec<_> = tunnels.map(row).collect();
        drop(state);
        self.show_chip(ui, &vpns);
        self.show_tray(&vpns);
        let page = ui.global::<NetworkUi>();
        if let Some(model) = update(page.get_vpns(), vpns) {
            page.set_vpns(model);
        }
        page.set_tunnel_count(tunnels.iter().filter(|t| t.on).count() as i32);
        if let Some(model) = update(page.get_tunnels(), tunnels) {
            page.set_tunnels(model);
        }
        page.set_active(self.connections_active());
        self.count_minutes(now);
    }

    fn show_chip(&self, ui: &MainWindow, vpns: &[NetRow]) {
        let page = ui.global::<NetworkUi>();
        if vpns.is_empty() {
            page.set_chip("".into());
            return;
        }
        let status = self.vpn().unwrap_or_else(|| VpnStatus::off("", ""));
        let word = match status.stage {
            Stage::Off | Stage::Failed => "VPN off",
            Stage::Connected => &status.name,
            Stage::Reconnecting => "Reconnecting…",
            Stage::Disconnecting => "Disconnecting…",
            Stage::NeedsSignIn => "VPN: sign in",
            _ => "Connecting…",
        };
        page.set_chip(word.into());
        page.set_chip_dot(dot(&status));
        let label = match status.stage {
            Stage::Off => "VPN off".to_owned(),
            _ => format!("VPN, {}: {}", status.name, text::state(&status)),
        };
        page.set_chip_label(label.into());
    }

    /// Wake up when the shown duration changes, and only then.
    fn count_minutes(&self, now: i64) {
        let since = self.vpn().filter(|s| s.stage == Stage::Connected);
        let since = since.and_then(|s| s.since);
        let state = self.network_state.borrow();
        let Some(since) = since.filter(|_| state.shown) else {
            state.minute.stop();
            return;
        };
        let wait = 60_000 - (now - since).rem_euclid(60_000);
        let client = self.clone();
        let wait = Duration::from_millis(wait.unsigned_abs() + 50);
        state.minute.start(TimerMode::SingleShot, wait, move || {
            if let Some(ui) = client.ui.upgrade() {
                client.show_network(&ui);
            }
        });
    }

    pub(super) fn watch_tunnels(&self) {
        // A hidden window only has to notice the end if it then quits.
        let unseen = self.background.hidden() && !self.ends_unseen();
        let idle = !unseen && self.active_vpn().is_none();
        let state = self.network_state.borrow();
        let active = |r: &Row| r.running && !r.profile.spec.kind.is_vpn();
        let wait = if !state.items.iter().any(active) {
            None
        } else if state.shown {
            Some(TUNNEL_SHOWN)
        } else {
            idle.then_some(TUNNEL_HIDDEN)
        };
        let Some(wait) = wait else {
            state.tunnels.stop();
            return;
        };
        // Every change of the VPN comes here, which must not put the next look off.
        if state.tunnels.running() && state.tunnels.interval() == wait {
            return;
        }
        let client = self.clone();
        state.tunnels.start(TimerMode::SingleShot, wait, move || {
            if let Some(ui) = client.ui.upgrade() {
                client.network_action(&ui, "network-refresh", "");
            }
        });
    }

    fn notice(&self, ui: &MainWindow, text: &str, bad: bool) {
        let page = ui.global::<NetworkUi>();
        page.set_notice_bad(bad);
        page.set_notice(text.into());
    }

    /// Raise the warning once, when a tunnel is first refused. Its row offers it
    /// again.
    fn warn_new_changed_key(&self, ui: &MainWindow, old: &[Row]) {
        let key = {
            let state = self.network_state.borrow();
            state.items.iter().find_map(|row| {
                let key = changed_key(&state.items, &row.profile.id)?;
                (changed_key(old, &row.profile.id).as_ref() != Some(&key)).then_some(key)
            })
        };
        if let Some(key) = key {
            self.show_changed_key(ui, key);
        }
    }

    /// An on/off switch. What it does depends on what the VPN does now, not on the row
    /// that was drawn.
    pub(super) fn switch_vpn(&self, ui: &MainWindow, id: &str) {
        if self.vpn().is_some_and(|s| s.id == id && s.active()) {
            self.stop_vpn(id);
        } else {
            self.start_vpn(ui, Want::connect(id));
        }
    }
    /// Cancelling does not wait for the requests before it.
    fn stop_vpn(&self, id: &str) {
        self.network_state
            .borrow_mut()
            .queue
            .retain(|job| !matches!(&job.work, Work::Want(want) if want.id == id));
        let (manager, id) = (self.network.clone(), id.to_owned());
        self.task(
            async move { manager.vpn_disconnect(&id).await },
            |this, ui, result| {
                if let Err(error) = result {
                    this.notice(ui, &error.to_string(), true);
                }
            },
            // No busy state.
            |_, _| {},
        );
    }
    fn start_vpn(&self, ui: &MainWindow, want: Want) {
        if self.vpn().is_none_or(|s| s.id != want.id || !s.active()) {
            self.background.clicked(&want.id);
        }
        self.notice(ui, "", false);
        let key = want.id.clone();
        self.enqueue("start", key, Work::Want(want));
    }

    /// List again, after another look for the VPN clients of this computer.
    fn look_again(&self) {
        let refresh = Work::action(Action::Refresh);
        self.enqueue("network-check", String::new(), refresh);
    }

    fn enqueue(&self, name: &str, key: String, work: Work) {
        {
            let mut state = self.network_state.borrow_mut();
            // The next listing is due soon anyway.
            if name == "network-refresh" && key.is_empty() && state.repeated(name, &key) {
                return;
            }
            if state.repeated(name, &key) {
                return;
            }
            let name = name.to_owned();
            state.queue.push_back(Job { name, key, work });
        }
        self.network_next();
    }

    /// Ask before `asked` goes on. Only the user starts what leads here, so a window that
    /// was hidden opens at the question.
    fn question(&self, ui: &MainWindow, asked: Asked, kind: &str, texts: [&str; 3], danger: bool) {
        let [title, body, action] = texts;
        self.network_state.borrow_mut().asked = Some(asked);
        let page = ui.global::<NetworkUi>();
        page.set_ask_title(title.into());
        page.set_ask_text(body.into());
        page.set_ask_action(action.into());
        page.set_ask_cancel(
            match kind {
                "quit" => "Keep running in background",
                "help" => "Close",
                _ => "Cancel",
            }
            .into(),
        );
        page.set_ask_danger(danger);
        page.set_ask(kind.into());
        self.open_window(ui);
    }
    pub(super) fn ask_quit(&self, ui: &MainWindow, name: &str) {
        ui.global::<NetworkUi>().set_ask_row("quit".into());
        let title = format!("Quit and disconnect {name}?");
        self.question(ui, Asked::Quit, "quit", [&title, "", "Quit"], false);
    }

    pub(super) fn network_action(&self, ui: &MainWindow, action: &str, arg: &str) {
        let page = ui.global::<NetworkUi>();
        let row = self.network_state.borrow().row(arg).cloned();
        match action {
            "network-host-key" => {
                let key = changed_key(&self.network_state.borrow().items, arg);
                if let Some(key) = key {
                    self.show_changed_key(ui, key);
                }
            }
            "network-open" => {
                ui.invoke_navigate("network".into());
                self.look_again();
            }
            "network-refresh" => {
                self.enqueue(action, String::new(), Work::action(Action::List));
            }
            "network-vpn-switch" => self.switch_vpn(ui, arg),
            "network-vpn-connect" => self.start_vpn(ui, Want::connect(arg)),
            "network-vpn-desktop-sign-in" => self.start_vpn(ui, Want::new(arg, How::Desktop)),
            "network-tunnel-switch" => {
                let Some(row) = row else {
                    return;
                };
                self.notice(ui, "", false);
                if row.running {
                    let (id, revision) = (row.profile.id, row.profile.revision);
                    let stop = Action::Stop { id, revision };
                    self.enqueue("stop", arg.into(), Work::action(stop));
                } else {
                    let want = Want::new(arg, How::Tunnel);
                    self.enqueue("start", arg.into(), Work::Want(want));
                }
            }
            "network-vpn-reconnect" | "network-vpn-launch" => {
                let Some((row, options)) = row.and_then(|r| r.options.map(|o| (r, o))) else {
                    return;
                };
                let launch = action == "network-vpn-launch";
                if launch && !options.on_launch {
                    let other = self.launches(arg);
                    self.notice(ui, &other.map_or_else(String::new, replaces), false);
                }
                let options = Action::VpnOptions {
                    id: row.profile.id,
                    reconnect: options.reconnect ^ !launch,
                    on_launch: options.on_launch ^ launch,
                };
                self.enqueue(action, arg.into(), Work::action(options));
            }
            "network-vpn-help" => {
                let status = self.vpn().filter(|s| s.id == arg);
                let Some(error) = status.and_then(|s| s.error) else {
                    return;
                };
                let help = text::help(error.code);
                let body = format!("{} {help}", error.message);
                page.set_ask_row(arg.into());
                let texts = ["Setup help", body.trim_end(), "Check again"];
                self.question(ui, Asked::Help, "help", texts, false);
            }
            "network-vpn-forget" | "network-vpn-remove" | "network-remove" => {
                let Some(row) = row else {
                    return;
                };
                let name = &row.profile.spec.name;
                let vpn = row.profile.spec.kind.is_vpn();
                let (title, body, verb) = if action == "network-vpn-forget" {
                    let body = "The saved password, passphrase and trusted server certificates are deleted from this device. The VPN stays in the list.";
                    (
                        format!("Forget the sign-in of {name}?"),
                        body,
                        "Forget sign-in",
                    )
                } else if vpn {
                    let body = "Its saved sign-in and certificates are deleted from this device too. This cannot be undone.";
                    (format!("Remove {name}?"), body, "Remove")
                } else {
                    let body = "The tunnel is deleted. Its SSH host stays. This cannot be undone.";
                    (format!("Remove {name}?"), body, "Remove")
                };
                let name = if verb == "Remove" { "remove" } else { "forget" };
                let id = arg.to_owned();
                page.set_ask_row(arg.into());
                self.question(ui, Asked::Do { name, id }, name, [&title, body, verb], true);
            }
            "network-confirm" => self.confirmed(ui),
            "network-dismiss" => {
                let asked = self.network_state.borrow_mut().asked.take();
                page.set_ask("".into());
                if arg == "button" && matches!(asked, Some(Asked::Quit)) {
                    self.hide_window(ui);
                }
            }
            "network-on-close" | "network-notify" => self.desktop_setting(ui, action, arg),
            _ => self.form_action(ui, action, arg),
        }
    }

    /// The VPN that connects on launch, unless it is this one.
    fn launches(&self, id: &str) -> Option<String> {
        let state = self.network_state.borrow();
        let other = state
            .items
            .iter()
            .find(|r| r.profile.id != id && r.options.is_some_and(|options| options.on_launch));
        other.map(|r| r.profile.spec.name.clone())
    }

    fn confirmed(&self, ui: &MainWindow) {
        let asked = self.network_state.borrow_mut().asked.take();
        ui.global::<NetworkUi>().set_ask("".into());
        match asked {
            Some(Asked::Start(want)) => {
                if matches!(want.how, How::Tunnel) {
                    self.enqueue("approved", want.id.clone(), Work::Want(want));
                } else {
                    self.start_vpn(ui, want);
                }
            }
            Some(Asked::Do { name, id }) => {
                let row = self.network_state.borrow().row(&id).cloned();
                let Some(row) = row else {
                    return;
                };
                let action = if name == "forget" {
                    Action::ForgetVpnLogin { id: id.clone() }
                } else {
                    // Its row goes, so the focus goes to the first button of the page.
                    ui.global::<NetworkUi>().set_ask_row("".into());
                    let revision = row.profile.revision;
                    let id = id.clone();
                    Action::Remove { id, revision }
                };
                self.enqueue(name, id, Work::action(action));
            }
            Some(Asked::Quit) => self.quit_now(),
            Some(Asked::Help) => self.look_again(),
            None => {}
        }
    }

    /// Send the oldest request, unless one is on its way.
    fn network_next(&self) {
        let (job, action, want) = {
            let mut state = self.network_state.borrow_mut();
            if state.busy() {
                return;
            }
            let Some(job) = state.queue.pop_front() else {
                return;
            };
            state.running = Some((job.name.clone(), job.key.clone()));
            match job.work {
                Work::Action(action) => ((job.name, job.key), *action, None),
                Work::Want(want) => {
                    // The review of the supervisor covers a profile that changed since.
                    let revision = state.row(&want.id).map(|r| r.profile.revision.clone());
                    let action = want.clone().action(revision.unwrap_or_default());
                    ((job.name, job.key), action, Some(want))
                }
            }
        };
        let (manager, store) = (self.network.clone(), self.store.clone());
        let lost = job.clone();
        self.task(
            async move {
                let result = manager.apply(&store, action).await;
                (result, crate::credentials::available().await)
            },
            move |this, ui, (result, keyring)| {
                let saves = job.0 == form::SAVE;
                let (last, refused) = {
                    let mut state = this.network_state.borrow_mut();
                    state.running = None;
                    let last = state.queue.is_empty();
                    (last, last.then(|| state.refused.take()).flatten())
                };
                match result {
                    Ok(list) => {
                        this.listed(ui, list, keyring);
                        if saves {
                            this.form_saved(ui, &job.1, None);
                        }
                        if let Some(text) = refused {
                            this.notice(ui, &text, true);
                        }
                    }
                    Err(error) => {
                        let started = want.is_some();
                        let text = this.refused(ui, error, want, saves.then_some(&job.1));
                        if started {
                            this.show_refusal(ui);
                        }
                        if let Some(text) = text.filter(|_| !last) {
                            this.network_state.borrow_mut().refused = Some(text);
                        }
                    }
                }
                this.network_next();
            },
            // The queue goes on, and a form that waited for its save can be used.
            move |this, ui| {
                let (name, key) = lost;
                let refused = {
                    let mut state = this.network_state.borrow_mut();
                    state.running = None;
                    let last = state.queue.is_empty();
                    last.then(|| state.refused.take()).flatten()
                };
                if name == form::SAVE {
                    this.form_lost(ui, &key);
                }
                if let Some(text) = refused {
                    this.notice(ui, &text, true);
                }
                this.show_network(ui);
                this.network_next();
            },
        );
    }

    /// Returns the text that has to stay visible while other requests go on.
    fn refused(
        &self,
        ui: &MainWindow,
        error: anyhow::Error,
        want: Option<Want>,
        form: Option<&String>,
    ) -> Option<String> {
        let refusal = match error.downcast::<Refusal>() {
            Ok(refusal) => refusal,
            Err(error) => {
                let text = error.to_string();
                if let Some(form) = form {
                    self.form_refused(ui, form, &text);
                    return None;
                }
                self.notice(ui, &text, true);
                return Some(text);
            }
        };
        // The profile is stored, and only the connection has to be decided.
        let mut want = want;
        if let (Some(form), Some(id)) = (form, &refusal.saved) {
            want = Some(self.form_saved(ui, form, Some(id)));
        } else if let Some(form) = form {
            self.form_refused(ui, form, &refusal.to_string());
            return None;
        }
        let text = refusal.to_string();
        let page = ui.global::<NetworkUi>();
        let name = |id: &str| {
            let state = self.network_state.borrow();
            let row = state.row(id).map(|r| r.profile.spec.name.clone());
            drop(state);
            row.or_else(|| self.form_name()).unwrap_or_default()
        };
        match (refusal.reason, want) {
            (ConnectRefusal::VpnActive { name: active, .. }, Some(mut want))
                if matches!(want.how, How::Connect { .. }) =>
            {
                let button = format!("Switch to {}", name(&want.id));
                let title = format!("{button}?");
                let body = format!(
                    "{active} is active, and only one VPN can be on at a time. It is disconnected first."
                );
                page.set_ask_row(want.id.as_str().into());
                want.replace = true;
                let texts = [title.as_str(), &body, &button];
                self.question(ui, Asked::Start(want), "switch", texts, false);
                None
            }
            (ConnectRefusal::ReviewNeeded { review }, Some(mut want)) => {
                let title = format!("Review {}", name(&want.id));
                let button = match want.how {
                    How::Tunnel => "Start tunnel",
                    How::Files(_) => "Add files",
                    _ => "Connect",
                };
                page.set_ask_row(want.id.as_str().into());
                let body =
                    format!("Check this once. You are asked again only if it changes.\n\n{review}");
                want.review = Some(review);
                let texts = [title.as_str(), &body, button];
                self.question(ui, Asked::Start(want), "review", texts, false);
                None
            }
            (reason, _) => {
                self.notice(ui, &text, true);
                if matches!(reason, ConnectRefusal::Changed) {
                    self.enqueue("network-refresh", String::new(), Work::action(Action::List));
                }
                Some(text)
            }
        }
    }

    fn listed(&self, ui: &MainWindow, list: Listing, keyring: bool) {
        let page = ui.global::<NetworkUi>();
        page.set_unreadable(list.unreadable.try_into().unwrap_or(i32::MAX));
        page.set_no_keyring(if keyring { "" } else { form::NO_KEYRING }.into());
        let old = {
            let mut state = self.network_state.borrow_mut();
            state.hosts = self.hosts.borrow().clone();
            state.desktop_sign_in = list.desktop_sign_in;
            state.setup = [list.setup.openvpn, list.setup.openconnect];
            std::mem::replace(&mut state.items, list.rows)
        };
        let setup = {
            let state = self.network_state.borrow();
            let kinds = state.items.iter().map(|r| r.profile.spec.kind);
            let mut texts: Vec<_> = kinds
                .filter(|kind| kind.is_vpn())
                .filter_map(|kind| state.setup(kind))
                .collect();
            texts.sort_unstable();
            texts.dedup();
            texts.join("\n")
        };
        page.set_setup(setup.into());
        page.set_loaded(true);
        self.show_network(ui);
        self.warn_new_changed_key(ui, &old);
        self.connections_changed(ui);
    }
}

fn replaces(name: String) -> String {
    format!("Replaces {name}.")
}
/// A list of texts for the page.
fn strings(items: impl IntoIterator<Item = String>) -> ModelRc<slint::SharedString> {
    rows(items.into_iter().map(Into::into).collect())
}
