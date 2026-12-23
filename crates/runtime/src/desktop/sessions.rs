use super::{Client, Host, MainWindow, SessionRow, rows, screen::Screen};
use crate::terminal;
use slint::{ComponentHandle, SharedString};
use uuid::Uuid;

pub(super) struct Tab {
    id: String,
    host: Host,
    session: Option<terminal::Session>,
    directory: Option<String>,
    script: bool,
    status: &'static str,
    screen: Screen,
    dirty: bool,
}

fn pane_id(ui: &MainWindow, pane: i32) -> SharedString {
    if pane == 0 {
        ui.get_active_session()
    } else {
        ui.get_secondary_session()
    }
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
        for pane in 0..2 {
            let id = pane_id(ui, pane);
            if let Some(tab) = tabs.iter().find(|t| t.id == id.as_str()) {
                let label = format!(
                    "{}@{}:{}",
                    tab.host.username, tab.host.address, tab.host.port
                );
                let label = tab
                    .directory
                    .as_ref()
                    .map(|path| format!("{label} · {path}"))
                    .unwrap_or(label);
                if pane == 0 {
                    ui.set_terminal_title(label.into());
                    ui.set_terminal_status(tab.status.into());
                    ui.set_selected_host(tab.host.id.as_str().into());
                } else {
                    ui.set_secondary_title(label.into());
                    ui.set_secondary_status(tab.status.into());
                }
            }
        }
    }
    fn show_session(&self, ui: &MainWindow, id: &str, second: bool) {
        if second {
            ui.set_secondary_session(id.into());
            ui.set_split(true);
        } else {
            if ui.get_secondary_session() == id {
                ui.set_secondary_session(ui.get_active_session());
            }
            ui.set_active_session(id.into());
        }
        ui.invoke_navigate("terminal".into());
        for t in self.sessions.borrow_mut().iter_mut() {
            t.dirty = true;
        }
        self.list_sessions(ui);
        ui.invoke_focus_terminal(i32::from(second));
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
        });
        self.show_session(ui, &id, second);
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
                if let Some(run) = run {
                    let prepared = store.prepare_script(&host, &run).await?;
                    tokio::task::spawn_blocking(move || terminal::open_script(&host, &prepared))
                        .await?
                } else {
                    tokio::task::spawn_blocking(move || terminal::open(&host, directory.as_deref()))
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
                        b"Cannot start SSH. Check OpenSSH and reopen the current profile.\r\n",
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
                        if window.get_view() == "terminal" {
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
        if ui.get_active_session() == id || ui.get_secondary_session() == id {
            let remaining = if ui.get_active_session() == id {
                ui.get_secondary_session()
            } else {
                ui.get_active_session()
            };
            let current = tabs
                .iter()
                .find(|t| t.id == remaining.as_str())
                .or(tabs.last());
            ui.set_active_session(current.map_or("", |t| &t.id).into());
            ui.set_secondary_session("".into());
            ui.set_secondary_image(Default::default());
            ui.set_split(false);
        }
        if tabs.is_empty() {
            ui.set_terminal_image(Default::default());
            if ui.get_view() == "terminal" {
                ui.invoke_navigate("dashboard".into());
            }
        }
        for tab in tabs.iter_mut() {
            tab.dirty = true;
        }
        drop(tabs);
        self.list_sessions(ui);
        if ui.get_view() == "terminal" {
            ui.invoke_focus_terminal(0);
        }
        ui.window().request_redraw();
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
            "split-direction" => {
                ui.set_split_vertical(!ui.get_split_vertical());
                self.account_action(ui, "account-settings");
                if !ui.get_split() {
                    self.session_action(ui, "split", "");
                }
            }
            "split" => {
                if ui.get_split() {
                    ui.set_split(false);
                    ui.set_secondary_session("".into());
                    ui.set_secondary_image(Default::default());
                    self.show_session(ui, &ui.get_active_session(), false);
                    return;
                }
                let tabs = self.sessions.borrow();
                let Some(active) = tabs
                    .iter()
                    .find(|t| t.id == ui.get_active_session().as_str())
                else {
                    ui.set_status("Open an SSH session to start a split.".into());
                    return;
                };
                let target = active.host.clone();
                let directory = active.directory.clone();
                let other = tabs
                    .iter()
                    .rev()
                    .find(|t| t.id != active.id)
                    .map(|t| t.id.clone());
                drop(tabs);
                if let Some(id) = other {
                    self.show_session(ui, &id, true);
                } else {
                    self.connect(ui, target, true, directory);
                }
            }
            "copy-terminal" | "paste-terminal" => {
                let id = pane_id(ui, i32::from(arg == "1"));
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
            if window.get_view() != "terminal"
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
                    if pane == 0 { "0" } else { "1" },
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
        if ui.get_view() != "terminal" {
            return;
        }
        let mut tabs = self.sessions.borrow_mut();
        for pane in 0..=i32::from(ui.get_split()) {
            let id = pane_id(ui, pane);
            let Some(tab) = tabs.iter_mut().find(|t| t.id == id.as_str()) else {
                continue;
            };
            let (w, h) = if pane == 0 {
                (ui.get_terminal_width(), ui.get_terminal_height())
            } else {
                (ui.get_secondary_width(), ui.get_secondary_height())
            };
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
                let image = tab.screen.image();
                if pane == 0 {
                    ui.set_terminal_image(image);
                } else {
                    ui.set_secondary_image(image);
                }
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
