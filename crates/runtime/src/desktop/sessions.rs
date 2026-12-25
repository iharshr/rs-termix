use super::{
    Client, Host, MainWindow, SessionRow, destinations::label, prompts::ChangedKey, rows,
    screen::Screen,
};
use crate::{
    ssh::{EngineChoice, SshError, Target},
    terminal::{self, Launch, State},
};
use slint::{ComponentHandle, Model, SharedString};
use uuid::Uuid;

pub(super) struct Tab {
    pub(super) id: String,
    pub(super) host: Host,
    session: Option<terminal::Session>,
    directory: Option<String>,
    script: bool,
    phase: Phase,
    pub(super) screen: Screen,
    dirty: bool,
}

impl Tab {
    /// No session is running, or it can only fail again.
    fn can_restart(&self) -> bool {
        match &self.phase {
            Phase::Preparing => false,
            Phase::Session(State::Lost(SshError::HostChanged)) => true,
            _ => self.session.is_none(),
        }
    }
}

/// A connection that waits until the user accepts the host's new destination.
pub(super) struct Review {
    pub(super) from: String,
    pub(super) host: Host,
    directory: Option<String>,
    start: Start,
}
enum Start {
    Tab { second: bool },
    Again { id: String },
}

enum Phase {
    /// Restored with a layout. Connects when the user says so.
    Parked,
    /// The script is being checked. There is no session yet.
    Preparing,
    Session(State),
    /// The user ended it.
    Disconnected,
    /// OpenSSH printed that the server rejected the key.
    KeyRejected,
    /// The host key was refused, and the user has dealt with the stored one since.
    KeyReviewed {
        /// The session is still there and goes on when the user says so.
        resume: bool,
    },
    ScriptChanged,
}
impl Phase {
    fn status(&self) -> &'static str {
        match self {
            Self::Parked => "Ready to connect",
            Self::Preparing | Self::Session(State::Connecting) => "Connecting…",
            Self::Session(State::Open) => "SSH",
            Self::Session(State::Reconnecting { .. }) => "Reconnecting…",
            Self::Session(State::Lost(SshError::HostChanged)) => "Connection lost",
            Self::Session(State::Lost(_)) | Self::KeyReviewed { resume: true } => {
                "Connection lost · press Enter"
            }
            Self::Session(State::Failed(_))
            | Self::ScriptChanged
            | Self::KeyReviewed { resume: false } => "Connection failed",
            Self::Session(State::Ended { .. }) | Self::Disconnected | Self::KeyRejected => {
                "Disconnected"
            }
        }
    }
    fn error(&self) -> Option<&SshError> {
        match self {
            Self::Session(State::Lost(error) | State::Failed(error)) => Some(error),
            _ => None,
        }
    }
    /// The line above the terminal, with what the user can do about it: `resume`
    /// keeps the screen, `retry` starts over, `edit` and `host-key` come first.
    fn banner(&self, saved: bool) -> Banner {
        let edit = if saved { "edit" } else { "" };
        let fix = |error: &SshError| match error {
            SshError::HostKeyChanged { .. } => "host-key",
            SshError::HostChanged
            | SshError::HostInvalid
            | SshError::AuthFailed
            | SshError::BadPassphrase
            | SshError::KeyUnsupported
            | SshError::KeyLocked => edit,
            _ => "",
        };
        match self {
            Self::Session(State::Reconnecting { attempt, .. }) => Banner {
                text: format!(
                    "Connection lost. Reconnecting automatically, attempt {attempt}. Press Enter to try now."
                ),
                action: "resume",
                fix: "",
            },
            // This session keeps its old destination. Only a new one can work.
            Self::Session(State::Lost(error @ SshError::HostChanged) | State::Failed(error)) => {
                Banner {
                    text: error.message().into(),
                    action: "retry",
                    fix: fix(error),
                }
            }
            Self::Session(State::Lost(error)) => Banner {
                text: format!("{} Press Enter to reconnect.", error.message()),
                action: "resume",
                fix: fix(error),
            },
            Self::KeyRejected => Banner {
                text: "Key rejected. Attach the matching private key.".into(),
                action: "retry",
                fix: edit,
            },
            Self::KeyReviewed { resume } => Banner {
                text: format!(
                    "The stored host key was removed or changed. {} to check the server's key.",
                    if *resume {
                        "Press Enter"
                    } else {
                        "Connect again"
                    }
                ),
                action: if *resume { "resume" } else { "retry" },
                fix: "",
            },
            Self::ScriptChanged => Banner {
                text: "The script or its host changed. Review the script and run it again.".into(),
                ..Banner::default()
            },
            _ => Banner::default(),
        }
    }
}
#[derive(Debug, Default, PartialEq, Eq)]
struct Banner {
    text: String,
    action: &'static str,
    fix: &'static str,
}

fn pane_id(ui: &MainWindow, pane: i32) -> SharedString {
    ui.get_panes()
        .row_data(pane as usize)
        .filter(|p| p.page == "terminal")
        .map(|p| p.id)
        .unwrap_or_default()
}

fn temp_host(ui: &MainWindow) -> Option<Host> {
    let address = ui.get_quick_address().trim().to_owned();
    let username = ui.get_quick_user().trim().to_owned();
    let port = ui.get_quick_port().trim().parse::<u16>().ok()?;
    if port == 0
        || !rs_termix_core::valid_address(&address)
        || !rs_termix_core::valid_username(&username)
    {
        return None;
    }
    Some(Host {
        id: String::new(),
        name: address.clone(),
        address,
        username,
        port,
        folder: String::new(),
        tags: vec![],
        pinned: false,
    })
}

impl Client {
    fn list_sessions(&self, ui: &MainWindow) {
        let tabs = self.sessions.borrow();
        ui.set_sessions(rows(
            tabs.iter()
                .map(|tab| SessionRow {
                    id: tab.id.as_str().into(),
                    title: {
                        let suffix = tab
                            .directory
                            .as_deref()
                            .and_then(|path| path.trim_end_matches('/').rsplit('/').next())
                            .filter(|name| !name.is_empty());
                        let title = suffix
                            .map(|name| format!("{} · {name}", tab.host.name))
                            .unwrap_or_else(|| tab.host.name.clone());
                        if tab.script {
                            format!("Script · {title}")
                        } else {
                            title
                        }
                        .chars()
                        .take(28)
                        .collect::<String>()
                        .into()
                    },
                    state: tab.phase.status().into(),
                })
                .collect(),
        ));
        self.workspace_refresh(ui);
        let panes = ui.get_panes();
        for (index, mut pane) in panes.iter().enumerate() {
            if let Some(tab) = tabs.iter().find(|t| t.id == pane.id.as_str()) {
                let label = format!(
                    "{}@{}:{}",
                    tab.host.username, tab.host.address, tab.host.port
                );
                pane.title = tab
                    .directory
                    .as_ref()
                    .map(|path| format!("{label} · {path}"))
                    .unwrap_or(label)
                    .into();
                pane.host_id = tab.host.id.as_str().into();
                pane.status = tab.phase.status().into();
                pane.live = tab.session.is_some() || matches!(tab.phase, Phase::Preparing);
                let banner = tab.phase.banner(!tab.host.id.is_empty());
                pane.notice = banner.text.into();
                pane.notice_action = banner.action.into();
                pane.notice_fix = banner.fix.into();
                panes.set_row_data(index, pane);
            }
        }
    }

    pub(super) fn park_terminal(&self, host: &Host) -> Option<String> {
        let mut tabs = self.sessions.borrow_mut();
        if tabs.len() >= 12 {
            return None;
        }
        let id = Uuid::new_v4().to_string();
        tabs.push(Tab {
            id: id.clone(),
            host: host.clone(),
            session: None,
            directory: None,
            script: false,
            phase: Phase::Parked,
            screen: Screen::new(),
            dirty: true,
        });
        Some(id)
    }

    #[cfg(test)]
    pub(super) fn screen_text(&self, id: &str) -> String {
        let tabs = self.sessions.borrow();
        let tab = tabs.iter().find(|t| t.id == id);
        tab.map(|t| t.screen.text()).unwrap_or_default()
    }

    pub(super) fn duplicate_active_terminal(&self, ui: &MainWindow) {
        let target = self
            .sessions
            .borrow()
            .iter()
            .find(|t| t.id == pane_id(ui, ui.get_terminal_index()).as_str())
            .map(|t| (t.host.clone(), t.directory.clone()));
        if let Some((host, directory)) = target {
            if let Some((host, directory)) = self.current(ui, host, directory) {
                self.connect(ui, host, true, directory);
            }
        } else {
            ui.set_status("Open another tab, then Shift-click it to split.".into());
        }
    }
    pub(super) fn refresh_terminal_selection(&self, ui: &MainWindow) {
        for tab in self.sessions.borrow_mut().iter_mut() {
            tab.dirty = true;
        }
        self.list_sessions(ui);
        if let Some(pane) = ui.get_panes().row_data(ui.get_terminal_index() as usize)
            && pane.page == "terminal"
        {
            ui.set_selected_host(pane.host_id);
        }
    }
    fn show_session(&self, ui: &MainWindow, id: &str, second: bool) {
        self.list_sessions(ui);
        self.workspace_open_session(ui, id, second);
        ui.window().request_redraw();
    }
    pub(super) fn connect(
        &self,
        ui: &MainWindow,
        host: Host,
        second: bool,
        directory: Option<String>,
    ) {
        if let Some(from) = self.destinations.moved(&host, &label(&host)) {
            let start = Start::Tab { second };
            self.review(ui, from, host, directory, start);
            return;
        }
        self.connect_request(ui, host, second, directory, None);
    }

    fn review(
        &self,
        ui: &MainWindow,
        from: String,
        host: Host,
        directory: Option<String>,
        start: Start,
    ) {
        // Do not swap the destination under a decision that is being made.
        if !ui.get_connect_review_to().is_empty() {
            return;
        }
        *self.ssh_state.review.borrow_mut() = Some(Review {
            from,
            host,
            directory,
            start,
        });
        self.next_dialog(ui);
    }

    fn close_review(&self, ui: &MainWindow, accepted: bool) {
        // Not while it still waits behind another dialog.
        if ui.get_connect_review_to().is_empty() {
            return;
        }
        let review = self.ssh_state.review.borrow_mut().take();
        ui.set_connect_review_to("".into());
        self.next_dialog(ui);
        self.refocus(ui);
        let Some(review) = review.filter(|_| accepted) else {
            return;
        };
        self.destinations.accept(&review.host);
        match review.start {
            Start::Tab { second } => {
                self.connect_request(ui, review.host, second, review.directory, None)
            }
            Start::Again { id } => self.restart(ui, &id, review.host, review.directory),
        }
    }

    /// The profile as it is now. A folder belongs to the old destination only.
    fn current(
        &self,
        ui: &MainWindow,
        host: Host,
        directory: Option<String>,
    ) -> Option<(Host, Option<String>)> {
        if host.id.is_empty() {
            return Some((host, directory));
        }
        let Some(now) = self.host(&host.id) else {
            ui.set_status("This host is no longer saved.".into());
            return None;
        };
        let directory = directory.filter(|_| label(&now) == label(&host));
        Some((now, directory))
    }
    pub(super) fn connect_request(
        &self,
        ui: &MainWindow,
        host: Host,
        second: bool,
        directory: Option<String>,
        run: Option<rs_termix_core::ScriptRun>,
    ) {
        if self.sessions.borrow().len() >= 12 {
            ui.set_status("Close a terminal tab before starting another session.".into());
            return;
        }
        let id = Uuid::new_v4().to_string();
        self.sessions.borrow_mut().push(Tab {
            id: id.clone(),
            host: host.clone(),
            directory: directory.clone(),
            script: run.is_some(),
            session: None,
            phase: Phase::Preparing,
            screen: Screen::new(),
            dirty: true,
        });
        self.show_session(ui, &id, second);
        self.launch_terminal(ui, id, host, directory, run);
    }

    /// Start over with the saved host as it is now. A destination that the user
    /// has not seen yet is reviewed first.
    fn reconnect(&self, ui: &MainWindow, old: &str) {
        let tab = self
            .sessions
            .borrow()
            .iter()
            .find(|t| t.id == old && t.can_restart())
            .map(|t| (t.host.clone(), t.directory.clone()));
        let Some((before, directory)) = tab else {
            return;
        };
        let shown = label(&before);
        let Some((host, directory)) = self.current(ui, before, directory) else {
            return;
        };
        if let Some(from) = self.destinations.moved(&host, &shown) {
            let start = Start::Again { id: old.into() };
            self.review(ui, from, host, directory, start);
            return;
        }
        self.restart(ui, old, host, directory);
    }

    fn restart(&self, ui: &MainWindow, old: &str, host: Host, directory: Option<String>) {
        let mut tabs = self.sessions.borrow_mut();
        let Some(tab) = tabs.iter_mut().find(|t| t.id == old && t.can_restart()) else {
            return;
        };
        if let Some(session) = tab.session.take() {
            tokio::task::spawn_blocking(move || drop(session));
        }
        tab.host = host.clone();
        tab.directory = directory.clone();
        // A fresh ID keeps late callbacks from a closed child away from this session.
        let id = Uuid::new_v4().to_string();
        tab.id = id.clone();
        tab.phase = Phase::Preparing;
        tab.screen = Screen::new();
        tab.script = false;
        tab.dirty = true;
        drop(tabs);
        self.replace_session_tab(ui, old, &id, &host);
        if let Some(i) = ui
            .get_panes()
            .iter()
            .position(|pane| pane.id == id.as_str())
        {
            ui.invoke_focus_terminal(i as i32);
        }
        self.launch_terminal(ui, id, host, directory, None);
    }

    fn launch_terminal(
        &self,
        ui: &MainWindow,
        id: String,
        host: Host,
        directory: Option<String>,
        run: Option<rs_termix_core::ScriptRun>,
    ) {
        ui.set_status(
            format!(
                "Connecting to {}@{}:{}…",
                host.username, host.address, host.port
            )
            .into(),
        );
        ui.set_activity(format!("Opened terminal for {}", host.name).into());
        let Some(run) = run else {
            self.attach(ui, id, host, Launch::Shell { directory });
            return;
        };
        // Checked again right before it starts, against the reviewed text.
        let store = self.store.clone();
        let target = host.clone();
        self.task(
            async move { store.prepare_script(&target, &run).await },
            move |this, ui, prepared| match prepared {
                Ok(script) => this.attach(ui, id, host, Launch::Script(script)),
                Err(_) => {
                    let mut tabs = this.sessions.borrow_mut();
                    if let Some(tab) = tabs
                        .iter_mut()
                        .find(|t| t.id == id && matches!(t.phase, Phase::Preparing))
                    {
                        tab.phase = Phase::ScriptChanged;
                    }
                    drop(tabs);
                    this.list_sessions(ui);
                }
            },
        );
    }

    /// Start the session of a waiting tab and follow it. The engine checks that
    /// the saved host is still the one on screen.
    fn attach(&self, ui: &MainWindow, id: String, host: Host, launch: Launch) {
        let mut tabs = self.sessions.borrow_mut();
        // The tab may have been closed or disconnected while a script was checked.
        let Some(tab) = tabs
            .iter_mut()
            .find(|t| t.id == id && matches!(t.phase, Phase::Preparing))
        else {
            return;
        };
        let (session, mut output) = terminal::connect(self.ssh.clone(), host, launch);
        let (columns, rows) = tab.screen.size();
        session.resize(columns, rows);
        let mut state = session.state();
        tab.session = Some(session);
        tab.phase = Phase::Session(State::Connecting);
        drop(tabs);
        self.list_sessions(ui);
        let client = self.clone();
        slint::spawn_local(async move {
            // The first value counts too.
            state.mark_changed();
            let mut watching = true;
            loop {
                let bytes = tokio::select! {
                    biased;
                    changed = state.changed(), if watching => {
                        watching = changed.is_ok();
                        let latest = state.borrow_and_update().clone();
                        let Some(window) = client.ui.upgrade() else { break };
                        if watching {
                            client.session_state(&window, &id, latest);
                        }
                        continue;
                    }
                    bytes = output.recv() => bytes,
                };
                let (Some(bytes), Some(window)) = (bytes, client.ui.upgrade()) else {
                    break;
                };
                {
                    let mut tabs = client.sessions.borrow_mut();
                    let Some(tab) = tabs.iter_mut().find(|t| t.id == id && t.session.is_some())
                    else {
                        break;
                    };
                    tab.screen.process(&bytes);
                    for _ in 0..7 {
                        let Ok(block) = output.try_recv() else {
                            break;
                        };
                        tab.screen.process(&block);
                    }
                    tab.dirty = true;
                }
                if window.invoke_tab_shown(id.as_str().into()) {
                    window.window().request_redraw();
                }
                // Give resize, input and paint events a turn even during a flood.
                tokio::time::sleep(std::time::Duration::from_millis(5)).await;
            }
            let last = state.borrow().clone();
            if let Some(window) = client.ui.upgrade() {
                client.session_ended(&window, &id, last);
            }
        })
        .expect("Slint UI thread");
    }

    /// A state in the middle of a session. The last one waits for the output.
    fn session_state(&self, ui: &MainWindow, id: &str, state: State) {
        if matches!(state, State::Ended { .. } | State::Failed(_)) {
            return;
        }
        let mut tabs = self.sessions.borrow_mut();
        let Some(tab) = tabs.iter_mut().find(|t| t.id == id && t.session.is_some()) else {
            return;
        };
        let label = format!(
            "{}@{}:{}",
            tab.host.username, tab.host.address, tab.host.port
        );
        let status = match &state {
            State::Connecting => format!("Connecting to {label}…"),
            State::Open => format!("Connected to {label}"),
            State::Reconnecting { .. } => format!("Lost {label}. Reconnecting…"),
            State::Lost(error) => error.message().into(),
            State::Ended { .. } | State::Failed(_) => return,
        };
        let error = match &state {
            State::Lost(error) => Some(error.clone()),
            _ => None,
        };
        if state == State::Open {
            self.destinations.accept(&tab.host);
        }
        tab.phase = Phase::Session(state);
        // The banner changes the height that is left for the screen.
        tab.dirty = true;
        drop(tabs);
        ui.set_status(status.into());
        self.list_sessions(ui);
        if let Some(error) = error {
            self.session_error(ui, &error);
        }
        ui.window().request_redraw();
    }

    /// Every terminal that was refused over these stored keys offers to connect
    /// again instead of reviewing them once more.
    pub(super) fn key_reviewed(&self, ui: &MainWindow, key: &ChangedKey) {
        for tab in self.sessions.borrow_mut().iter_mut() {
            let refused = tab.phase.error().and_then(ChangedKey::from_error);
            if refused.is_some_and(|k| k.same_stored(key)) {
                let resume = matches!(tab.phase, Phase::Session(State::Lost(_)));
                tab.phase = Phase::KeyReviewed { resume };
                tab.dirty = true;
            }
        }
        self.list_sessions(ui);
        ui.window().request_redraw();
    }

    fn session_error(&self, ui: &MainWindow, error: &SshError) {
        self.ssh_failed(ui, error);
        if *error == SshError::HostChanged {
            self.reload_hosts();
        }
    }

    /// The session is over by itself. Nothing to do if the user ended it.
    fn session_ended(&self, ui: &MainWindow, id: &str, last: State) {
        let mut tabs = self.sessions.borrow_mut();
        let Some(tab) = tabs.iter_mut().find(|t| t.id == id) else {
            return;
        };
        let Some(session) = tab.session.take() else {
            return;
        };
        tokio::task::spawn_blocking(move || drop(session));
        let mut status = "Terminal disconnected".to_owned();
        let mut error = None;
        // OpenSSH can wrap this message in a narrow PTY. This is only a hint;
        // it never starts a connection, launches a picker or reads a key.
        let rejected = last == State::Ended { exit: Some(255) }
            && !tab.host.id.is_empty()
            && tab
                .screen
                .text()
                .split_whitespace()
                .collect::<String>()
                .contains("Permissiondenied(publickey");
        tab.phase = match last {
            State::Failed(reason) => {
                status = reason.message().into();
                tab.screen
                    .process(format!("\r\n{}\r\n", reason.message()).as_bytes());
                error = Some(reason.clone());
                Phase::Session(State::Failed(reason))
            }
            State::Ended { exit } => Phase::Session(State::Ended { exit }),
            // Its task ended without a word.
            _ => Phase::Session(State::Failed(SshError::Internal)),
        };
        tab.dirty = true;
        let host = tab.host.clone();
        drop(tabs);
        self.list_sessions(ui);
        ui.set_status(status.into());
        if let Some(error) = error {
            self.session_error(ui, &error);
        }
        if rejected {
            self.check_rejected_key(id.to_owned(), host);
        }
        ui.window().request_redraw();
    }

    /// Only OpenSSH prints its errors on the screen. With the built-in engine
    /// the text belongs to a program on the server.
    fn check_rejected_key(&self, id: String, host: Host) {
        let engine = self.ssh.clone();
        self.task(
            async move { engine.route(&Target::new(&host)?).await },
            move |this, ui, engine| {
                if engine != Ok(EngineChoice::System) {
                    return;
                }
                let mut tabs = this.sessions.borrow_mut();
                if let Some(tab) = tabs
                    .iter_mut()
                    .find(|t| t.id == id && matches!(t.phase, Phase::Session(State::Ended { .. })))
                {
                    tab.phase = Phase::KeyRejected;
                }
                drop(tabs);
                this.list_sessions(ui);
            },
        );
    }

    fn disconnect(&self, ui: &MainWindow, id: &str) {
        let mut tabs = self.sessions.borrow_mut();
        let Some(tab) = tabs.iter_mut().find(|t| t.id == id) else {
            return;
        };
        tab.phase = Phase::Disconnected;
        tab.dirty = true;
        let closed = tab.session.take();
        drop(tabs);
        // Also withdraws a question that this connection asked.
        if let Some(session) = closed {
            tokio::task::spawn_blocking(move || drop(session));
        }
        self.list_sessions(ui);
        ui.set_status("Terminal disconnected".into());
    }
    fn close(&self, ui: &MainWindow, id: &str) {
        let mut tabs = self.sessions.borrow_mut();
        let Some(index) = tabs.iter().position(|t| t.id == id) else {
            return;
        };
        let closed = tabs.remove(index);
        if let Some(session) = closed.session {
            tokio::task::spawn_blocking(move || drop(session));
        }
        drop(tabs);
        self.workspace_forget(ui, id);
        if ui.invoke_page_shown("terminal".into()) {
            ui.invoke_focus_terminal(ui.get_terminal_index());
        }
    }

    pub(super) fn session_action(&self, ui: &MainWindow, action: &str, arg: &str) {
        match action {
            "connect" => {
                if let Some(host) = self.host(arg) {
                    self.connect(ui, host, false, None);
                }
            }
            "connect-confirm" => self.close_review(ui, true),
            "connect-cancel" => self.close_review(ui, false),
            "quick-connect" => {
                if let Some(host) = temp_host(ui) {
                    self.connect(ui, host, false, None);
                } else {
                    ui.set_status("Check hostname, username and port.".into());
                }
            }
            "select-session" => self.show_session(ui, arg, false),
            "close-session" => self.close(ui, arg),
            "disconnect" => self.disconnect(ui, arg),
            "reconnect" => self.reconnect(ui, arg),
            "resume" => {
                // What the Enter key does while the connection is lost.
                if let Some(tab) = self.sessions.borrow_mut().iter_mut().find(|t| {
                    t.id == arg
                        && matches!(
                            t.phase,
                            Phase::Session(State::Lost(_) | State::Reconnecting { .. })
                                | Phase::KeyReviewed { resume: true }
                        )
                }) {
                    send(ui, tab, b"\r".to_vec());
                }
            }
            "terminal-host-key" => {
                let key = self
                    .sessions
                    .borrow()
                    .iter()
                    .find(|t| t.id == arg)
                    .and_then(|t| ChangedKey::from_error(t.phase.error()?));
                if let Some(key) = key {
                    self.show_changed_key(ui, key);
                }
            }
            "split-direction" => {
                self.layout_orientation.set(false);
                ui.set_split_vertical(!ui.get_split_vertical());
                self.account_action(ui, "account-settings", "");
                if !ui.get_split() {
                    self.session_action(ui, "split", "");
                }
            }
            "split" => {
                self.workspace_toggle_split(ui);
            }
            "copy-terminal" | "paste-terminal" => {
                let id = pane_id(ui, arg.parse().unwrap_or(-1));
                let mut tabs = self.sessions.borrow_mut();
                let Some(t) = tabs.iter_mut().find(|t| t.id == id.as_str()) else {
                    return;
                };
                if action == "copy-terminal" {
                    self.copy(ui, t.screen.text());
                    return;
                }
                let mut slot = self.clipboard.borrow_mut();
                if slot.is_none() {
                    *slot = arboard::Clipboard::new().ok();
                }
                let Some(text) = slot.as_mut().and_then(|c| c.get_text().ok()) else {
                    ui.set_status("Clipboard text unavailable".into());
                    return;
                };
                if text.len() > 65_500 {
                    ui.set_status("Paste is limited to 65,500 bytes".into());
                    return;
                }
                send(ui, t, t.screen.paste(&text));
            }
            _ => {}
        }
    }

    pub(super) fn install_terminal_input(&self, ui: &MainWindow) {
        let client = self.clone();
        ui.on_terminal_key(move |pane, event| {
            let Some(window) = client.ui.upgrade() else {
                return false;
            };
            // The dialog may not have taken the focus yet.
            if client.dialog_open(&window) || window.invoke_dialog_shown() {
                client.ssh_state.typed();
                return false;
            }
            if !window.invoke_page_shown("terminal".into())
                || window.get_layout_open()
                || window.get_editor_open()
                || window.get_overwrite_open()
            {
                return false;
            }
            let m = event.modifiers;
            let text = event.text.as_str();
            let ctrl = if cfg!(target_os = "macos") {
                m.meta
            } else {
                m.control
            };
            if m.control
                && (m.shift || cfg!(target_os = "macos"))
                && (text.eq_ignore_ascii_case("c") || text.eq_ignore_ascii_case("v"))
            {
                client.session_action(
                    &window,
                    if text.eq_ignore_ascii_case("c") {
                        "copy-terminal"
                    } else {
                        "paste-terminal"
                    },
                    &pane.to_string(),
                );
                return true;
            }
            let id = pane_id(&window, pane);
            let mut tabs = client.sessions.borrow_mut();
            if let Some(t) = tabs.iter_mut().find(|t| t.id == id.as_str()) {
                let bytes = t.screen.encode(text, ctrl, m.alt, m.shift);
                if !bytes.is_empty() {
                    send(&window, t, bytes);
                }
            }
            true
        });
        let client = self.clone();
        ui.on_terminal_scroll(move |pane, delta| {
            let Some(window) = client.ui.upgrade() else {
                return;
            };
            let id = pane_id(&window, pane);
            if let Some(t) = client
                .sessions
                .borrow_mut()
                .iter_mut()
                .find(|t| t.id == id.as_str())
            {
                t.screen.scroll(delta);
                t.dirty = true;
                window.window().request_redraw();
            }
        });
    }

    pub(super) fn draw_terminals(&self, ui: &MainWindow) {
        if !ui.invoke_page_shown("terminal".into()) {
            return;
        }
        let panes = ui.get_panes();
        let mut tabs = self.sessions.borrow_mut();
        for (index, mut pane) in panes.iter().enumerate() {
            let Some(tab) = tabs.iter_mut().find(|t| t.id == pane.id.as_str()) else {
                continue;
            };
            // A parked tab shows a Connect button, so no rasterized screen is needed.
            if pane.status == "Ready to connect" {
                continue;
            }
            let w = ui.invoke_page_width(pane.id.clone());
            let h = ui.invoke_page_height(pane.id.clone()) - 28.0;
            if w < 18.0 || h < 18.0 {
                continue;
            }
            if let Some((cols, rows)) = tab.screen.resize(w as u32, h as u32) {
                if let Some(session) = &tab.session {
                    session.resize(cols, rows);
                }
                tab.dirty = true;
            }
            if tab.dirty {
                pane.frame = tab.screen.image();
                pane.room = tab.screen.room();
                panes.set_row_data(index, pane);
                tab.dirty = false;
            }
        }
    }
}

fn send(ui: &MainWindow, t: &mut Tab, bytes: Vec<u8>) {
    if !t.session.as_ref().is_some_and(|s| s.write(bytes)) {
        ui.set_status("Terminal input unavailable or busy".into());
    } else {
        t.screen.bottom();
        t.dirty = true;
        ui.window().request_redraw();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ssh::HostKeyInfo;

    #[test]
    fn banners_offer_what_helps() {
        let info = HostKeyInfo {
            address: "host.invalid".into(),
            port: 22,
            algorithm: "ssh-ed25519".into(),
            fingerprint: "SHA256:synthetic".into(),
        };
        let changed = SshError::HostKeyChanged {
            offered: info.clone(),
            stored: vec![info],
        };
        for (phase, status, action, fix) in [
            (Phase::Parked, "Ready to connect", "", ""),
            (Phase::Preparing, "Connecting…", "", ""),
            (Phase::Session(State::Open), "SSH", "", ""),
            (
                Phase::Session(State::Reconnecting {
                    attempt: 2,
                    delay_ms: 2000,
                }),
                "Reconnecting…",
                "resume",
                "",
            ),
            (
                Phase::Session(State::Lost(SshError::Closed)),
                "Connection lost · press Enter",
                "resume",
                "",
            ),
            (
                Phase::Session(State::Lost(changed.clone())),
                "Connection lost · press Enter",
                "resume",
                "host-key",
            ),
            (
                Phase::Session(State::Failed(changed)),
                "Connection failed",
                "retry",
                "host-key",
            ),
            (
                Phase::Session(State::Failed(SshError::AuthFailed)),
                "Connection failed",
                "retry",
                "edit",
            ),
            (
                Phase::Session(State::Failed(SshError::HostChanged)),
                "Connection failed",
                "retry",
                "edit",
            ),
            (
                Phase::Session(State::Lost(SshError::HostChanged)),
                "Connection lost",
                "retry",
                "edit",
            ),
            (
                Phase::Session(State::Lost(SshError::AuthFailed)),
                "Connection lost · press Enter",
                "resume",
                "edit",
            ),
            (
                Phase::Session(State::Ended { exit: Some(0) }),
                "Disconnected",
                "",
                "",
            ),
            (Phase::KeyRejected, "Disconnected", "retry", "edit"),
            (
                Phase::KeyReviewed { resume: true },
                "Connection lost · press Enter",
                "resume",
                "",
            ),
            (
                Phase::KeyReviewed { resume: false },
                "Connection failed",
                "retry",
                "",
            ),
        ] {
            let banner = phase.banner(true);
            assert_eq!(phase.status(), status);
            assert_eq!((banner.action, banner.fix), (action, fix), "{status}");
            // Enter only helps where the banner says so.
            assert_eq!(banner.text.contains("Press Enter"), action == "resume");
            // A temporary host has no profile to edit.
            assert_ne!(phase.banner(false).fix, "edit");
        }
    }
}
