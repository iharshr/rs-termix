use super::keys;
use super::notice::Notice as _;
use super::{
    Client, Host, MainWindow, SessionRow, TermView, TerminalUi, destinations::label,
    prompts::ChangedKey, rows, term,
};
use crate::{
    ssh::{EngineChoice, SshError, Target},
    terminal::{self, Launch, State},
};
use rs_termix_term::{Modes, Scroll};
use slint::{ComponentHandle, Model, SharedString};
use tokio::sync::mpsc::UnboundedReceiver;
use uuid::Uuid;

/// Terminals at once, parked ones included.
const MOST_TERMINALS: usize = 32;
/// Height of a pane's header, `Theme.bar-pane`.
const PANE_HEADER: f32 = 32.0;

thread_local! {
    /// The window is covered or minimised.
    static OCCLUDED: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

pub(super) struct Tab {
    pub(super) id: String,
    pub(super) host: Host,
    pub(super) session: Option<terminal::Session>,
    directory: Option<String>,
    script: bool,
    /// A shell in this container. Never saved and never started again.
    pub(super) container: Option<String>,
    phase: Phase,
    /// None while parked.
    terminal: Option<term::Terminal>,
    /// Taken by the task that follows the session.
    updates: Option<UnboundedReceiver<term::Update>>,
    /// Columns and rows.
    pub(super) grid: (u16, u16),
    /// What the worker was told: whether it is shown, and its size in physical
    /// pixels with the scale.
    shown: bool,
    sized: Option<(u32, u32, f32)>,
    /// Output arrived while no pane showed this terminal.
    unseen: bool,
    /// A large paste on its way.
    pub(super) paste: Option<term::Paste>,
    /// Closed while there is one.
    pub(super) gate: term::Gate,
    /// What the program calls its window. A server controls this text.
    pub(super) title: Option<String>,
    /// The bell rang while no pane showed this terminal.
    pub(super) rang: bool,
    /// Output arrived below a view that is scrolled back.
    pub(super) below: bool,
    /// Movement of the wheel that is not a whole step yet, and for what.
    pub(super) wheel: (f32, u8),
}

impl Tab {
    fn new(id: String, host: Host, phase: Phase) -> Self {
        let mut tab = Self {
            id,
            host,
            session: None,
            directory: None,
            script: false,
            container: None,
            phase,
            terminal: None,
            updates: None,
            grid: (80, 24),
            shown: false,
            sized: None,
            unseen: false,
            paste: None,
            gate: Default::default(),
            title: None,
            rang: false,
            below: false,
            wheel: (0.0, 0),
        };
        if !matches!(tab.phase, Phase::Parked) {
            tab.start_terminal();
        }
        tab
    }

    /// A new, empty screen.
    fn start_terminal(&mut self) {
        let (terminal, updates) = term::Terminal::start(term::palette()).unzip();
        self.terminal = terminal;
        self.updates = updates;
        self.paste = None;
        self.tell(term::Command::Font(term::font_px()));
        self.tell(term::Command::Scrollback(term::scrollback()));
        self.title = None;
        self.rang = false;
        self.below = false;
        self.grid = (80, 24);
        self.shown = false;
        self.sized = None;
    }

    /// Answers to queries of the program, and focus events. Not input of the
    /// user, so a full queue or a paste drops them without a word.
    fn replies(&self, writer: terminal::Writer) -> term::Reply {
        let gate = self.gate.clone();
        Box::new(move |bytes| {
            // Held while writing, so that a paste cannot start in between.
            let closed = gate.lock().unwrap_or_else(|e| e.into_inner());
            if !*closed {
                writer.write(bytes);
            }
        })
    }

    pub(super) fn tell(&self, command: term::Command) {
        if let Some(terminal) = &self.terminal {
            terminal.send(command);
        }
    }

    pub(super) fn modes(&self) -> Modes {
        self.terminal
            .as_ref()
            .map_or_else(Modes::empty, term::Terminal::modes)
    }

    /// No session is running, or it can only fail again.
    fn can_restart(&self) -> bool {
        if self.container.is_some() {
            return false;
        }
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
    /// The dot of the tab, and what it means.
    fn marker(&self) -> (i32, &'static str) {
        let asks = matches!(self.error(), Some(SshError::HostKeyChanged { .. }));
        match self {
            _ if asks => (5, "Needs an answer: the host key changed"),
            Self::KeyReviewed { .. } => (5, "Connect again to check the host key"),
            Self::Session(State::Failed(_) | State::Lost(_))
            | Self::ScriptChanged
            | Self::KeyRejected => (4, self.status()),
            Self::Preparing | Self::Session(State::Connecting | State::Reconnecting { .. }) => {
                (3, self.status())
            }
            Self::Session(State::Open) => (2, "Connected"),
            Self::Parked | Self::Disconnected | Self::Session(State::Ended { .. }) => (0, ""),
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
    /// The dot and the words of a terminal tab; none for another kind of tab.
    pub(super) fn session_marker(&self, id: &str) -> Option<(i32, &'static str)> {
        let tabs = self.sessions.borrow();
        let tab = tabs.iter().find(|t| t.id == id)?;
        Some(match tab.phase.marker() {
            (marker @ (0..=2), _) if tab.rang => (marker.max(1), "Bell"),
            // Needs an answer, failed and busy matter more than new output.
            (marker @ (3..=5), words) => (marker, words),
            (_, words) if tab.unseen && words.is_empty() => (1, "New output"),
            (_, words) if tab.unseen => (1, words),
            marker => marker,
        })
    }

    /// The name of the host if closing this tab would end a session.
    pub(super) fn live_session(&self, id: &str) -> Option<String> {
        let tabs = self.sessions.borrow();
        let tab = tabs.iter().find(|t| t.id == id)?;
        (tab.session.is_some() || matches!(tab.phase, Phase::Preparing))
            .then(|| tab.host.name.clone())
    }

    pub(super) fn list_sessions(&self, ui: &MainWindow) {
        for tab in self.sessions.borrow_mut().iter_mut() {
            let seen = ui.invoke_tab_shown(tab.id.as_str().into());
            tab.unseen &= !seen;
            tab.rang &= !seen;
        }
        let tabs = self.sessions.borrow();
        let mut open = tabs
            .iter()
            .filter(|t| matches!(t.phase, Phase::Session(State::Open)));
        let first = open.next().is_some();
        ui.set_connected_count(if first { open.count() as i32 + 1 } else { 0 });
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
                let mut banner = tab.phase.banner(!tab.host.id.is_empty());
                if tab.container.is_some() {
                    pane.title = tab.host.name.as_str().into();
                    if tab.phase.status() == "SSH" {
                        pane.status = "Shell".into();
                    }
                    // Nothing connects again by itself or from here.
                    banner = Banner {
                        text: match tab.phase.error() {
                            Some(error) => {
                                format!("{} Open a new shell from Docker.", error.message())
                            }
                            None => String::new(),
                        },
                        ..Banner::default()
                    };
                }
                pane.notice = banner.text.into();
                pane.notice_action = banner.action.into();
                pane.notice_fix = banner.fix.into();
                panes.set_row_data(index, pane);
            }
        }
    }

    pub(super) fn park_terminal(&self, host: &Host) -> Option<String> {
        let mut tabs = self.sessions.borrow_mut();
        if tabs.len() >= MOST_TERMINALS {
            return None;
        }
        let id = Uuid::new_v4().to_string();
        tabs.push(Tab::new(id.clone(), host.clone(), Phase::Parked));
        Some(id)
    }

    /// Asks the worker of a tab for its visible text.
    #[cfg(test)]
    pub(super) fn ask_terminal_text(&self, id: &str, reply: Box<dyn FnOnce(String) + Send>) {
        if let Some(tab) = self.sessions.borrow().iter().find(|t| t.id == id) {
            tab.tell(term::Command::Text(reply));
        }
    }

    /// Output that no server sent, for the window test.
    #[cfg(test)]
    pub(super) fn print_terminal(&self, id: &str, bytes: &[u8]) {
        if let Some(tab) = self.sessions.borrow().iter().find(|t| t.id == id) {
            tab.tell(term::Command::Print(bytes.to_vec()));
        }
    }

    /// Puts a session that reads no input in the place of the tab's own, which
    /// is returned so that it stays open, with the way of the new one for
    /// replies to the program.
    #[cfg(test)]
    pub(super) fn stall_terminal(
        &self,
        id: &str,
    ) -> (
        Option<terminal::Session>,
        tokio::sync::mpsc::Receiver<Vec<u8>>,
        term::Reply,
    ) {
        let (session, input) = terminal::unread();
        let mut tabs = self.sessions.borrow_mut();
        let tab = tabs.iter_mut().find(|t| t.id == id).expect("a terminal");
        let reply = tab.replies(session.writer());
        (tab.session.replace(session), input, reply)
    }

    /// Waits until every worker has processed and drawn what it was given. The
    /// updates that this leaves are events still to be run.
    #[cfg(test)]
    pub(super) fn settle_terminals(&self) {
        let waits: Vec<_> = self
            .sessions
            .borrow()
            .iter()
            .filter(|t| t.terminal.is_some())
            .map(|t| {
                let (done, flushed) = std::sync::mpsc::channel();
                t.tell(term::Command::Flush(done));
                flushed
            })
            .collect();
        for flushed in waits {
            let _ = flushed.recv_timeout(std::time::Duration::from_secs(5));
        }
    }

    pub(super) fn duplicate_terminal(&self, ui: &MainWindow, id: &str) {
        let target = self
            .sessions
            .borrow()
            .iter()
            .find(|t| t.id == id && t.container.is_none())
            .map(|t| (t.host.clone(), t.directory.clone()));
        if let Some((host, directory)) = target
            && let Some((host, directory)) = self.current(ui, host, directory)
        {
            self.connect(ui, host, false, directory);
        }
    }

    pub(super) fn duplicate_active_terminal(&self, ui: &MainWindow) {
        let target = self
            .sessions
            .borrow()
            .iter()
            .find(|t| {
                t.id == pane_id(ui, ui.get_terminal_index()).as_str() && t.container.is_none()
            })
            .map(|t| (t.host.clone(), t.directory.clone()));
        if let Some((host, directory)) = target {
            if let Some((host, directory)) = self.current(ui, host, directory) {
                self.connect(ui, host, true, directory);
            }
        } else {
            ui.say("Open another tab, then Shift-click it to split.".into());
        }
    }
    pub(super) fn refresh_terminal_selection(&self, ui: &MainWindow) {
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
    }
    pub(super) fn connect(
        &self,
        ui: &MainWindow,
        host: Host,
        second: bool,
        directory: Option<String>,
    ) {
        self.host_used(&host);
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
            ui.failed("This host is no longer saved.".into());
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
        if self.sessions.borrow().len() >= MOST_TERMINALS {
            ui.failed("Close a terminal tab before starting another session.".into());
            return;
        }
        let id = Uuid::new_v4().to_string();
        let mut tab = Tab::new(id.clone(), host.clone(), Phase::Preparing);
        tab.directory = directory.clone();
        tab.script = run.is_some();
        self.sessions.borrow_mut().push(tab);
        self.show_session(ui, &id, second);
        self.launch_terminal(ui, id, host, directory, run);
    }

    /// A shell in a container, as an ordinary tab named "web · server".
    pub(super) fn open_container(
        &self,
        ui: &MainWindow,
        launch: terminal::ContainerLaunch,
        container: String,
    ) {
        if self.sessions.borrow().len() >= MOST_TERMINALS {
            ui.failed("Close a terminal tab before starting another session.".into());
            return;
        }
        let id = Uuid::new_v4().to_string();
        // Only for the tab's name. It has no id, so no layout keeps it.
        let host = Host {
            id: String::new(),
            name: launch.label.clone(),
            address: "container".into(),
            username: "shell".into(),
            port: 22,
            folder: String::new(),
            tags: vec![],
            pinned: false,
        };
        let mut tab = Tab::new(id.clone(), host, Phase::Preparing);
        tab.container = Some(container);
        self.sessions.borrow_mut().push(tab);
        self.show_session(ui, &id, false);
        let engine = self.ssh.clone();
        self.attach(ui, id, move || terminal::connect_container(engine, launch));
    }

    /// The open shells of a container: tab id and title.
    pub(super) fn container_shells(&self, container: &str) -> Vec<(String, String)> {
        self.sessions
            .borrow()
            .iter()
            .filter(|t| t.container.as_deref() == Some(container))
            .map(|t| (t.id.clone(), t.host.name.clone()))
            .collect()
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
        self.forget_paste(ui, old);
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
        tab.start_terminal();
        tab.script = false;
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
            let engine = self.ssh.clone();
            self.attach(ui, id, move || {
                terminal::connect(engine, host, Launch::Shell { directory })
            });
            return;
        };
        // Checked again right before it starts, against the reviewed text.
        let store = self.store.clone();
        let target = host.clone();
        let waiting = id.clone();
        self.task(
            async move { store.prepare_script(&target, &run).await },
            move |this, ui, prepared| match prepared {
                Ok(script) => {
                    let engine = this.ssh.clone();
                    this.attach(ui, id, move || {
                        terminal::connect(engine, host, Launch::Script(script))
                    })
                }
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
            // The tab no longer waits for its script.
            move |this, ui| {
                let mut tabs = this.sessions.borrow_mut();
                if let Some(tab) = tabs
                    .iter_mut()
                    .find(|t| t.id == waiting && matches!(t.phase, Phase::Preparing))
                {
                    tab.phase = Phase::Session(State::Failed(SshError::Internal));
                }
                drop(tabs);
                this.list_sessions(ui);
            },
        );
    }

    /// Start the session of a waiting tab and follow it. The engine checks that
    /// the saved host is still the one on screen.
    fn attach(
        &self,
        ui: &MainWindow,
        id: String,
        start: impl FnOnce() -> (terminal::Session, tokio::sync::mpsc::Receiver<Vec<u8>>),
    ) {
        let mut tabs = self.sessions.borrow_mut();
        // The tab may have been closed or disconnected while a script was checked.
        let Some(tab) = tabs
            .iter_mut()
            .find(|t| t.id == id && matches!(t.phase, Phase::Preparing))
        else {
            return;
        };
        let Some(mut updates) = tab.updates.take() else {
            tab.phase = Phase::Session(State::Failed(SshError::Internal));
            drop(tabs);
            self.list_sessions(ui);
            ui.failed("Could not start the terminal.".into());
            return;
        };
        let (session, output) = start();
        let (columns, rows) = tab.grid;
        session.resize(columns, rows);
        let reply = tab.replies(session.writer());
        tab.tell(term::Command::Attach { output, reply });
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
            // It goes on after the session, for as long as the terminal lives: a
            // screen that stays can still be resized and scrolled.
            loop {
                let update = tokio::select! {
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
                    update = updates.recv() => update,
                };
                let (Some(update), Some(window)) = (update, client.ui.upgrade()) else {
                    break;
                };
                match update {
                    term::Update::Frame(frame) => client.show_frame(&window, &id, frame),
                    term::Update::Resized(columns, rows) => {
                        client.terminal_resized(&id, columns, rows)
                    }
                    term::Update::Output => client.mark_unseen(&window, &id),
                    term::Update::Title(title) => {
                        client.tab_changed(&window, &id, |tab| tab.title = title);
                    }
                    term::Update::Below(below) => {
                        client.tab_changed(&window, &id, |tab| tab.below = below);
                    }
                    term::Update::Bell => client.bell(&window, &id),
                    term::Update::Hover(address) => {
                        let pane = window.global::<TerminalUi>();
                        pane.set_hover_id(id.as_str().into());
                        pane.set_hover_address(address.unwrap_or_default().into());
                    }
                    term::Update::Closed => {
                        // Shows what an unfinished update of the screen still
                        // held back, and then reads what is there.
                        let (send, text) = tokio::sync::oneshot::channel();
                        if let Some(tab) = client.sessions.borrow().iter().find(|t| t.id == id) {
                            tab.tell(term::Command::Print(Vec::new()));
                            tab.tell(term::Command::Text(Box::new(move |text| {
                                let _ = send.send(text);
                            })));
                        }
                        let text = text.await.unwrap_or_default();
                        let last = state.borrow().clone();
                        if let Some(window) = client.ui.upgrade() {
                            client.session_ended(&window, &id, last, &text);
                        }
                    }
                }
            }
        })
        .expect("Slint UI thread");
    }

    /// Something that the pane reads through a callback.
    fn tab_changed(&self, ui: &MainWindow, id: &str, change: impl FnOnce(&mut Tab)) {
        if let Some(tab) = self.sessions.borrow_mut().iter_mut().find(|t| t.id == id) {
            change(tab);
        }
        term::refresh(ui);
    }

    fn show_frame(&self, ui: &MainWindow, id: &str, frame: term::Frame) {
        let changed = !frame.rows.is_empty();
        let view = TermView {
            cell_w: frame.cell.0 as i32,
            cell_h: frame.cell.1 as i32,
            cols: frame.grid.0.into(),
            rows: frame.grid.1.into(),
            cursor_x: frame.cursor.0.into(),
            cursor_y: frame.cursor.1.into(),
            offset: frame.scroll.0 as i32,
            history: frame.scroll.1 as i32,
            matches: frame.found.1 as i32,
            r#match: frame.found.0 as i32,
            line: frame.line.into(),
        };
        let mut publish = false;
        if let Some(entry) = self.terminal_rows.borrow_mut().get_mut(id) {
            let count = usize::from(frame.grid.1);
            if entry.lines.row_count() != count {
                let mut lines: Vec<_> = entry.lines.iter().collect();
                lines.resize(count, Default::default());
                entry.lines.set_vec(lines);
            }
            for (row, buffer) in frame.rows {
                entry
                    .lines
                    .set_row_data(row.into(), slint::Image::from_rgb8(buffer));
            }
            if entry.view != view {
                entry.view = view.clone();
                publish = true;
            }
        }
        if publish && let Some(index) = ui.get_panes().iter().position(|p| p.id == id) {
            ui.get_pane_views().set_row_data(index, view);
        }
        if let Some(tab) = self.sessions.borrow().iter().find(|t| t.id == id) {
            tab.tell(term::Command::Shown);
        }
        // Nothing says that the window was hidden, but no more frames are needed.
        if ui.get_window_hidden() {
            self.sync_terminals(ui);
        }
        if changed {
            self.mark_unseen(ui, id);
        }
    }

    /// Output of a terminal that no pane shows.
    fn mark_unseen(&self, ui: &MainWindow, id: &str) {
        if ui.invoke_tab_shown(id.into()) {
            return;
        }
        let fresh = self
            .sessions
            .borrow_mut()
            .iter_mut()
            .find(|t| t.id == id && !t.unseen && t.session.is_some())
            .map(|t| t.unseen = true);
        if fresh.is_some() {
            self.list_sessions(ui);
        }
    }

    fn terminal_resized(&self, id: &str, columns: u16, rows: u16) {
        if let Some(tab) = self.sessions.borrow_mut().iter_mut().find(|t| t.id == id) {
            tab.grid = (columns, rows);
            if let Some(session) = &tab.session {
                session.resize(columns, rows);
            }
        }
    }

    /// Tells each worker whether its pane can be seen and how large it is. Cheap,
    /// and safe to call at any time.
    pub(super) fn sync_terminals(&self, ui: &MainWindow) {
        let Ok(tabs) = self.sessions.try_borrow() else {
            return;
        };
        let ids: Vec<String> = tabs
            .iter()
            .filter(|t| t.terminal.is_some())
            .map(|t| t.id.clone())
            .collect();
        drop(tabs);
        let hidden = ui.get_window_hidden() || ui.window().is_minimized() || OCCLUDED.get();
        let scale = ui.window().scale_factor();
        let blink = ui.global::<TerminalUi>().get_blink();
        for id in ids {
            let tab_id = SharedString::from(id.as_str());
            let visible = !hidden
                && ui.invoke_tab_shown(tab_id.clone())
                && ui.invoke_page_shown("terminal".into());
            let size = visible
                .then(|| {
                    let width = ui.invoke_page_width(tab_id.clone());
                    let height = ui.invoke_page_height(tab_id) - PANE_HEADER;
                    let pixels = |length: f32| (length * scale + 0.01) as u32;
                    (width >= 18.0 && height >= 18.0)
                        .then(|| (pixels(width), pixels(height), scale))
                })
                .flatten();
            let Ok(mut tabs) = self.sessions.try_borrow_mut() else {
                return;
            };
            let Some(tab) = tabs.iter_mut().find(|t| t.id == id) else {
                continue;
            };
            // The size first, so that the first frame has it.
            if let Some((width, height, scale)) = size
                && tab.sized != size
            {
                tab.sized = size;
                tab.tell(term::Command::Size {
                    width,
                    height,
                    scale,
                });
            }
            if tab.shown != visible {
                tab.shown = visible;
                tab.tell(term::Command::Blink(blink));
                tab.tell(term::Command::Show(visible));
                // The rows of a hidden terminal are freed.
                if !visible && let Some(entry) = self.terminal_rows.borrow().get(&id) {
                    entry.lines.set_vec(Vec::new());
                }
            }
        }
    }

    /// The winit window was covered or uncovered.
    pub(super) fn terminals_occluded(&self, ui: &MainWindow, occluded: bool) {
        OCCLUDED.set(occluded);
        self.sync_terminals(ui);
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
        let label = if tab.container.is_some() {
            tab.host.name.clone()
        } else {
            format!(
                "{}@{}:{}",
                tab.host.username, tab.host.address, tab.host.port
            )
        };
        let name = tab.host.name.clone();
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
            if tab.container.is_none() {
                self.destinations.accept(&tab.host);
            }
            // A new shell does not keep the colours of the old one.
            if matches!(
                tab.phase,
                Phase::Session(State::Reconnecting { .. } | State::Lost(_))
            ) {
                tab.tell(term::Command::ResetColors);
                // Nor the title, which the new shell may set again.
                tab.tell(term::Command::Print(b"\x1b]2;\x07".to_vec()));
            }
        }
        tab.phase = Phase::Session(state);
        drop(tabs);
        ui.set_status(status.into());
        if let Some(error) = &error {
            tell_away(ui, id, &name, error.message());
        }
        self.list_sessions(ui);
        if let Some(error) = error {
            self.session_error(ui, &error);
        }
    }

    /// Every terminal that was refused over these stored keys offers to connect
    /// again instead of reviewing them once more.
    pub(super) fn key_reviewed(&self, ui: &MainWindow, key: &ChangedKey) {
        for tab in self.sessions.borrow_mut().iter_mut() {
            let refused = tab.phase.error().and_then(ChangedKey::from_error);
            if refused.is_some_and(|k| k.same_stored(key)) {
                let resume = matches!(tab.phase, Phase::Session(State::Lost(_)));
                tab.phase = Phase::KeyReviewed { resume };
            }
        }
        self.list_sessions(ui);
    }

    fn session_error(&self, ui: &MainWindow, error: &SshError) {
        self.ssh_failed(ui, error);
        if *error == SshError::HostChanged {
            self.reload_hosts();
        }
    }

    /// The session is over by itself. Nothing to do if the user ended it.
    fn session_ended(&self, ui: &MainWindow, id: &str, last: State, text: &str) {
        let mut tabs = self.sessions.borrow_mut();
        let Some(tab) = tabs.iter_mut().find(|t| t.id == id) else {
            return;
        };
        let Some(session) = tab.session.take() else {
            return;
        };
        tab.paste = None;
        tokio::task::spawn_blocking(move || drop(session));
        let mut status = "Terminal disconnected".to_owned();
        let mut error = None;
        // OpenSSH can wrap this message in a narrow PTY. This is only a hint;
        // it never starts a connection, launches a picker or reads a key.
        let rejected = last == State::Ended { exit: Some(255) }
            && !tab.host.id.is_empty()
            && text
                .split_whitespace()
                .collect::<String>()
                .contains("Permissiondenied(publickey");
        tab.phase = match last {
            State::Failed(reason) => {
                status = reason.message().into();
                tab.tell(term::Command::Print(
                    format!("\r\n{}\r\n", reason.message()).into_bytes(),
                ));
                error = Some(reason.clone());
                Phase::Session(State::Failed(reason))
            }
            State::Ended { exit } => Phase::Session(State::Ended { exit }),
            // Its task ended without a word.
            _ => Phase::Session(State::Failed(SshError::Internal)),
        };
        let host = tab.host.clone();
        drop(tabs);
        self.list_sessions(ui);
        if let Some(error) = &error {
            tell_away(ui, id, &host.name, error.message());
        }
        ui.set_status(status.into());
        if let Some(error) = error {
            self.session_error(ui, &error);
        }
        if rejected {
            self.check_rejected_key(id.to_owned(), host);
        }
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
            // No busy state.
            |_, _| {},
        );
    }

    fn disconnect(&self, ui: &MainWindow, id: &str) {
        self.forget_paste(ui, id);
        let mut tabs = self.sessions.borrow_mut();
        let Some(tab) = tabs.iter_mut().find(|t| t.id == id) else {
            return;
        };
        tab.phase = Phase::Disconnected;
        tab.paste = None;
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
        self.forget_paste(ui, id);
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
                    ui.failed("Check hostname, username and port.".into());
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
            "copy-terminal" => self.copy_terminal(ui, arg),
            "paste-terminal" => self.paste_from(ui, arg, term::clipboard::Target::Clipboard),
            _ => {}
        }
    }

    /// Shift with PageUp, PageDown, Home or End. False on the alternate screen,
    /// whose program gets the key.
    pub(super) fn scroll_terminal(&self, ui: &MainWindow, action: keys::Action) -> bool {
        let id = pane_id(ui, ui.get_terminal_focus_index());
        let tabs = self.sessions.borrow();
        let Some(tab) = tabs.iter().find(|t| t.id == id.as_str()) else {
            return false;
        };
        if tab.modes().contains(Modes::ALT_SCREEN) {
            return false;
        }
        // A screen less one row.
        let page = i32::from(tab.grid.1).saturating_sub(1).max(1);
        tab.tell(term::Command::Scroll(match action {
            keys::Action::ScrollPageUp => Scroll::Lines(page),
            keys::Action::ScrollPageDown => Scroll::Lines(-page),
            keys::Action::ScrollTop => Scroll::Top,
            _ => Scroll::Bottom,
        }));
        true
    }

    /// Whether keys typed into a terminal go to its program.
    pub(super) fn terminal_takes_keys(&self, window: &MainWindow) -> bool {
        // The dialog may not have taken the focus yet.
        if self.dialog_open(window) || window.invoke_dialog_shown() {
            self.ssh_state.typed();
            return false;
        }
        window.invoke_page_shown("terminal".into())
            && !window.get_layout_open()
            && !window.get_editor_open()
    }

    pub(super) fn install_terminal(&self, ui: &MainWindow) {
        self.install_terminal_ui(ui);
        let pane = ui.global::<TerminalUi>();
        pane.on_action(self.handler(|client, ui, _, name, arg| {
            if !client.terminal_action(ui, name, arg) {
                client.action(ui, name, arg);
            }
        }));
        let client = self.clone();
        pane.on_key(move |pane, event| {
            let Some(window) = client.ui.upgrade() else {
                return false;
            };
            if !client.terminal_takes_keys(&window) {
                return false;
            }
            // The chords of the app never get here: `keys.rs` takes them first.
            let m = event.modifiers;
            let text = event.text.as_str();
            let ctrl = if cfg!(target_os = "macos") {
                keys::Held::of(&m).mac_control
            } else {
                keys::Held::of(&m).primary
            };
            let id = pane_id(&window, pane);
            let mut tabs = client.sessions.borrow_mut();
            if let Some(t) = tabs.iter_mut().find(|t| t.id == id.as_str()) {
                let alt = m.alt && term::alt_is_meta();
                let bytes = term::encode(text, ctrl, alt, m.shift, t.modes());
                if !bytes.is_empty() {
                    send(&window, t, bytes);
                }
            }
            true
        });
        // Text that an input method committed, without a key of its own.
        let client = self.clone();
        pane.on_typed(move |pane, text| {
            let Some(window) = client.ui.upgrade() else {
                return;
            };
            if !client.terminal_takes_keys(&window) {
                return;
            }
            let id = pane_id(&window, pane);
            let mut tabs = client.sessions.borrow_mut();
            if let Some(t) = tabs.iter_mut().find(|t| t.id == id.as_str()) {
                let bytes = term::encode(&text, false, false, false, t.modes());
                if !bytes.is_empty() {
                    send(&window, t, bytes);
                }
            }
        });
        let client = self.clone();
        pane.on_focused(move |id, focused| {
            // Also said by a pane that is made while the sessions are in use.
            let Ok(tabs) = client.sessions.try_borrow() else {
                return;
            };
            if let Some(tab) = tabs.iter().find(|t| t.id == id.as_str()) {
                tab.tell(term::Command::Focus(focused));
            }
        });
        let client = self.clone();
        pane.on_layout(move || {
            if let Some(window) = client.ui.upgrade() {
                client.sync_terminals(&window);
            }
        });
    }
}

/// A terminal that shows its own banner needs no toast. One that nobody sees does.
fn tell_away(ui: &MainWindow, id: &str, name: &str, message: &str) {
    if !ui.invoke_tab_shown(id.into()) {
        ui.failed(format!("{name}: {message}").into());
    }
}

#[cfg(test)]
thread_local! {
    /// What the window test sent to terminals.
    pub(super) static SENT: std::cell::RefCell<Vec<u8>> = const { std::cell::RefCell::new(vec![]) };
}

/// A report of the pointer. It is not typing: the view and the selection stay,
/// and a full queue drops it without a word.
pub(super) fn report(t: &mut Tab, bytes: Vec<u8>) {
    // In the middle of a large paste it would be taken for part of it.
    if t.paste.is_some() {
        return;
    }
    if t.session.as_ref().is_some_and(|s| s.write(bytes.clone())) {
        #[cfg(test)]
        SENT.with_borrow_mut(|sent| sent.extend_from_slice(&bytes));
    }
}

pub(super) fn send(ui: &MainWindow, t: &mut Tab, bytes: Vec<u8>) {
    #[cfg(test)]
    SENT.with_borrow_mut(|sent| sent.extend_from_slice(&bytes));
    if let Some(paste) = &mut t.paste {
        if !paste.hold(bytes) {
            ui.failed("Terminal input unavailable or busy".into());
        }
        return;
    }
    // Escape is the program's alone and changes nothing in the app.
    let escape = bytes == [27];
    if !t.session.as_ref().is_some_and(|s| s.write(bytes)) {
        ui.failed("Terminal input unavailable or busy".into());
    } else {
        t.tell(term::Command::Typed { escape });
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
