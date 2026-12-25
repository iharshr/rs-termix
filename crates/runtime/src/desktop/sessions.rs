use super::{Client, Host, MainWindow, SessionRow, rows, screen::Screen};
use crate::terminal;
use slint::{ComponentHandle, Model, SharedString};
use uuid::Uuid;

pub(super) struct Tab {
    pub(super) id: String,
    pub(super) host: Host,
    session: Option<terminal::Session>,
    directory: Option<String>,
    script: bool,
    status: &'static str,
    screen: Screen,
    dirty: bool,
    key_error: bool,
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
                    state: tab.status.into(),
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
                pane.status = tab.status.into();
                pane.key_error = tab.key_error;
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
            status: "Ready to connect",
            screen: Screen::new(),
            dirty: true,
            key_error: false,
        });
        Some(id)
    }

    pub(super) fn duplicate_active_terminal(&self, ui: &MainWindow) {
        let target = self
            .sessions
            .borrow()
            .iter()
            .find(|t| t.id == pane_id(ui, ui.get_terminal_index()).as_str())
            .map(|t| (t.host.clone(), t.directory.clone()));
        if let Some((host, directory)) = target {
            self.connect(ui, host, true, directory);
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
        self.connect_request(ui, host, second, directory, None);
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
            status: "Starting SSH…",
            screen: Screen::new(),
            dirty: true,
            key_error: false,
        });
        self.show_session(ui, &id, second);
        self.launch_terminal(ui, id, host, directory, run);
    }

    fn reconnect(&self, ui: &MainWindow, old: &str) {
        let mut tabs = self.sessions.borrow_mut();
        let Some(tab) = tabs
            .iter_mut()
            .find(|t| t.id == old && t.session.is_none() && t.status != "Starting SSH…")
        else {
            return;
        };
        let host = tab.host.clone();
        let directory = tab.directory.clone();
        // A fresh ID keeps late callbacks from a closed child away from this session.
        let id = Uuid::new_v4().to_string();
        tab.id = id.clone();
        tab.status = "Starting SSH…";
        tab.screen = Screen::new();
        tab.key_error = false;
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
        ui.set_status("SSH · Verify new host fingerprints before accepting.".into());
        ui.set_activity(format!("Opened terminal for {}", host.name).into());
        let store = self.store.clone();
        self.task(
            async move {
                // Keep the destination tied to the profile shown on screen even
                // when another local process edits the catalog before launch.
                if !host.id.is_empty() {
                    let fresh = store
                        .get_host(&host.id)
                        .await?
                        .ok_or_else(|| anyhow::anyhow!("Profile removed"))?;
                    anyhow::ensure!(
                        fresh.address == host.address
                            && fresh.username == host.username
                            && fresh.port == host.port,
                        "Profile changed"
                    );
                }
                let key = crate::identity::resolve(&store, &(&host).into()).await?;
                if let Some(run) = run {
                    let prepared = store.prepare_script(&host, &run).await?;
                    tokio::task::spawn_blocking(move || terminal::open_script(&host, &prepared,key))
                        .await?
                } else {
                    tokio::task::spawn_blocking(move || terminal::open(&host, directory.as_deref(),key))
                        .await?
                }
            },
            move |this, ui, opened| {
                let mut tabs = this.sessions.borrow_mut();
                let Some(tab) = tabs
                    .iter_mut()
                    .find(|t| t.id == id && t.status == "Starting SSH…")
                else {
                    // A close or disconnect can race with creating the PTY.
                    tokio::task::spawn_blocking(move || drop(opened));
                    return;
                };
                let Ok((session, mut receiver)) = opened else {
                    tab.status = "Unable to start";
                    tab.screen.process(
                        b"Cannot start SSH. Check OpenSSH and your host profile. Reattach any missing private key.\r\n",
                    );
                    tab.dirty = true;
                    drop(tabs);
                    this.list_sessions(ui);
                    ui.window().request_redraw();
                    return;
                };
                // The window may have resized during process creation.
                let (columns, rows) = tab.screen.size();
                session.resize(columns, rows);
                tab.session = Some(session);
                tab.status = "SSH";
                drop(tabs);
                this.list_sessions(ui);
                let client = this.clone();
                slint::spawn_local(async move {
                    while let Some(bytes) = receiver.recv().await {
                        let Some(window) = client.ui.upgrade() else {
                            break;
                        };
                        {
                            let mut tabs = client.sessions.borrow_mut();
                            let Some(tab) =
                                tabs.iter_mut().find(|t| t.id == id && t.session.is_some())
                            else {
                                break;
                            };
                            tab.screen.process(&bytes);
                            for _ in 0..7 {
                                let Ok(block) = receiver.try_recv() else {
                                    break;
                                };
                                tab.screen.process(&block);
                            }
                            tab.dirty = true;
                        }
                        if window.invoke_tab_shown(id.as_str().into())
                        {
                            window.window().request_redraw();
                        }
                        // Give resize, input and paint events a turn even during a flood.
                        tokio::time::sleep(std::time::Duration::from_millis(5)).await;
                    }
                    if let Some(window) = client.ui.upgrade() {
                        client.disconnect(&window, &id);
                    }
                })
                .expect("Slint UI thread");
            },
        );
    }
    fn disconnect(&self, ui: &MainWindow, id: &str) {
        let mut tabs = self.sessions.borrow_mut();
        let Some(tab) = tabs.iter_mut().find(|t| t.id == id) else {
            return;
        };
        tab.status = "Disconnected";
        // OpenSSH can wrap this message in a narrow PTY. This is only a hint;
        // it never starts a connection, launches a picker or reads a key.
        tab.key_error = !tab.host.id.is_empty()
            && tab
                .screen
                .text()
                .split_whitespace()
                .collect::<String>()
                .contains("Permissiondenied(publickey");
        let closed = tab.session.take();
        drop(tabs);
        if let Some(child) = closed {
            tokio::task::spawn_blocking(move || drop(child));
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
            let h = ui.invoke_page_height(pane.id.clone())
                - 28.0
                - if pane.key_error { 38.0 } else { 0.0 };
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
