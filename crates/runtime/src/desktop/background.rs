//! What goes on without a window: the tray icon, hiding and quitting, and notifications.
use super::notice::Notice as _;
use super::{Client, MainWindow, NetRow, NetworkUi, Tray, TrayMark, TrayVpn, rows};
use crate::{
    network::{Stage, VpnError, VpnStatus},
    notify::{self, Event},
};
use rs_termix_core::DesktopSettings;
use slint::{CloseRequestResponse, ComponentHandle, Model, Timer, TimerMode};
use std::{
    cell::{Cell, RefCell},
    time::{Duration, Instant},
};

/// A shorter interruption is not worth a notification.
const LOST: Duration = Duration::from_secs(5);
/// Before a process that nobody can see ends. Its last notification still goes out, and
/// another VPN may be starting.
const LEAVE: Duration = Duration::from_secs(2);
/// More would make the menu longer than some screens.
const ENTRIES: usize = 8;
const CLOSE: [&str; 3] = ["auto", "background", "quit"];

/// What goes on after the question about a running project.
#[derive(Clone, Copy, Default, PartialEq, Eq)]
enum After {
    #[default]
    Close,
    /// Quit was chosen in the window, which asks about a VPN.
    Window,
    Tray,
}

pub(super) struct State {
    opened: Instant,
    /// Counts the uptime while the window is visible.
    uptime: Timer,
    hidden: Cell<bool>,
    /// The notice about the first hiding was shown.
    explained: Cell<bool>,
    quitting: Cell<bool>,
    after: Cell<After>,
    settings: RefCell<DesktopSettings>,
    tray: RefCell<Option<Tray>>,
    /// Something shows tray icons. Checked whenever the window hides.
    shows_tray: Cell<bool>,
    #[cfg(test)]
    pub(super) desktop_has_tray: Cell<bool>,
    #[cfg(test)]
    pub(super) told: RefCell<Vec<String>>,
    /// Shown instead of the status of the supervisor.
    #[cfg(test)]
    pub(super) vpn: RefCell<Option<VpnStatus>>,
    leave: Timer,

    /// The last stage that was looked at, with its VPN.
    stage: RefCell<Option<(String, Stage)>>,
    lost: Timer,
    /// "Trying to reconnect" was shown, so its end is worth telling as well.
    lost_told: Cell<bool>,
    /// The VPN the user started and has not seen connected yet. Empty for a new profile,
    /// which has no ID before it is saved.
    clicked: RefCell<Option<String>>,
    /// It was started from the tray, so its questions open the window.
    from_tray: Cell<bool>,
    /// The question that was told last.
    question: RefCell<String>,
}
impl Default for State {
    fn default() -> Self {
        Self {
            opened: Instant::now(),
            uptime: Default::default(),
            hidden: Default::default(),
            explained: Default::default(),
            quitting: Default::default(),
            after: Default::default(),
            settings: RefCell::new(DesktopSettings {
                on_close: CLOSE[0].into(),
                notify: true,
            }),
            tray: Default::default(),
            shows_tray: Default::default(),
            #[cfg(test)]
            desktop_has_tray: Default::default(),
            #[cfg(test)]
            told: Default::default(),
            #[cfg(test)]
            vpn: Default::default(),
            leave: Default::default(),
            stage: Default::default(),
            lost: Default::default(),
            lost_told: Default::default(),
            clicked: Default::default(),
            from_tray: Default::default(),
            question: Default::default(),
        }
    }
}
impl State {
    pub(super) fn hidden(&self) -> bool {
        self.hidden.get()
    }
    #[cfg(test)]
    pub(super) fn quitting(&self) -> bool {
        self.quitting.get()
    }
    #[cfg(test)]
    pub(super) fn quit_again(&self) {
        self.quitting.set(false);
    }
    #[cfg(test)]
    pub(super) fn shows_tray(&self) -> bool {
        self.shows_tray.get()
    }
    /// A timer runs that only a visible window needs.
    #[cfg(test)]
    pub(super) fn waits(&self) -> bool {
        self.uptime.running() || self.lost.running() || self.leave.running()
    }
    /// The user starts this VPN.
    pub(super) fn clicked(&self, id: &str) {
        *self.clicked.borrow_mut() = Some(id.into());
        self.from_tray.set(self.hidden());
    }
    fn tell(&self, text: &str) {
        if !self.settings.borrow().notify {
            return;
        }
        #[cfg(test)]
        self.told.borrow_mut().push(text.into());
        // A test must not reach the desktop of whoever runs it.
        if !cfg!(test) {
            notify::notify("rs-termix", text);
        }
    }
}

/// Whether a tray icon would be seen. Windows and macOS always have a place for it.
async fn tray_exists() -> bool {
    #[cfg(target_os = "linux")]
    {
        const WATCHER: &str = "org.kde.StatusNotifierWatcher";
        let host = async {
            let bus = zbus::Connection::session().await.ok()?;
            let owned = bus
                .call_method(
                    Some("org.freedesktop.DBus"),
                    "/org/freedesktop/DBus",
                    Some("org.freedesktop.DBus"),
                    "NameHasOwner",
                    &WATCHER,
                )
                .await
                .ok()?;
            if !owned.body().deserialize::<bool>().ok()? {
                return None;
            }
            let reply = bus
                .call_method(
                    Some(WATCHER),
                    "/StatusNotifierWatcher",
                    Some("org.freedesktop.DBus.Properties"),
                    "Get",
                    &(WATCHER, "IsStatusNotifierHostRegistered"),
                )
                .await
                .ok()?;
            let body = reply.body();
            let value: zbus::zvariant::Value<'_> = body.deserialize().ok()?;
            bool::try_from(value).ok()
        };
        matches!(
            tokio::time::timeout(Duration::from_secs(3), host).await,
            Ok(Some(true))
        )
    }
    #[cfg(not(target_os = "linux"))]
    true
}

/// These characters mark a keyboard shortcut in a menu of the system.
fn menu_text(name: &str) -> String {
    if cfg!(target_os = "linux") {
        name.replace('_', "__")
    } else if cfg!(windows) {
        name.replace('&', "&&")
    } else {
        name.to_owned()
    }
}

impl Client {
    pub(super) fn set_desktop_settings(&self, ui: &MainWindow, settings: DesktopSettings) {
        let page = ui.global::<NetworkUi>();
        let index = CLOSE.iter().position(|name| *name == settings.on_close);
        page.set_on_close(index.unwrap_or(0) as i32);
        page.set_notify(settings.notify);
        *self.background.settings.borrow_mut() = settings;
    }
    pub(super) fn desktop_setting(&self, ui: &MainWindow, action: &str, arg: &str) {
        let before = self.background.settings.borrow().clone();
        let mut settings = before.clone();
        if action == "network-notify" {
            settings.notify = arg == "on";
        } else {
            let index = arg.parse::<usize>().unwrap_or(0);
            settings.on_close = CLOSE.get(index).unwrap_or(&CLOSE[0]).to_string();
        }
        self.set_desktop_settings(ui, settings.clone());
        let store = self.store.clone();
        self.task(
            async move { store.set_desktop_settings(&settings).await },
            |this, ui, result| {
                if result.is_err() {
                    this.set_desktop_settings(ui, before);
                    ui.failed("Could not save this setting. Try again.".into());
                }
            },
            // No busy state.
            |_, _| {},
        );
    }

    pub(super) fn count_uptime(&self, ui: &MainWindow) {
        let state = &self.background;
        let minutes = state.opened.elapsed().as_secs() / 60;
        // The test images must not depend on how long the run has taken.
        #[cfg(test)]
        let minutes = if super::tests::shots().is_some() {
            0
        } else {
            minutes
        };
        ui.set_uptime_text(format!("{minutes}m").into());
        let client = self.clone();
        let minute = Duration::from_secs(60);
        state.uptime.start(TimerMode::SingleShot, minute, move || {
            if let Some(ui) = client.ui.upgrade() {
                client.count_uptime(&ui);
            }
        });
    }

    /// The icon, for as long as the window exists.
    pub(super) fn install_tray(&self, tray: Tray) {
        let client = self.clone();
        tray.on_open(move || {
            if let Some(ui) = client.ui.upgrade() {
                client.open_window(&ui);
            }
        });
        let client = self.clone();
        tray.on_quit(move || {
            if let Some(ui) = client.ui.upgrade() {
                client.quit(&ui, true);
            }
        });
        let client = self.clone();
        tray.on_toggled(move |id| {
            if let Some(ui) = client.ui.upgrade() {
                client.redraw_tray_entries();
                client.switch_vpn(&ui, &id);
            }
        });
        *self.background.tray.borrow_mut() = Some(tray);
        self.show_tray(&[]);
    }
    /// A click ticks an entry of the menu by itself, and from then on that entry ignores
    /// what the VPN does. Another list makes new entries.
    fn redraw_tray_entries(&self) {
        if let Some(tray) = &*self.background.tray.borrow() {
            tray.set_vpns(rows(tray.get_vpns().iter().collect()));
        }
    }
    #[cfg(test)]
    pub(super) fn tray(&self) -> slint::Weak<Tray> {
        self.background.tray.borrow().as_ref().unwrap().as_weak()
    }
    pub(super) fn show_tray(&self, vpns: &[NetRow]) {
        let tray = self.background.tray.borrow();
        let Some(tray) = &*tray else {
            return;
        };
        let status = self.vpn();
        let status = status.as_ref();
        let name = status.map_or("", |s| &s.name);
        let text = match status.map(|s| s.stage) {
            _ if vpns.is_empty() && status.is_none() => "No VPN".to_owned(),
            None | Some(Stage::Off) => "VPN off".into(),
            Some(Stage::Connected) => format!("{name} connected"),
            Some(Stage::Reconnecting) => format!("{name} is reconnecting"),
            Some(Stage::Disconnecting) => format!("{name} is disconnecting"),
            Some(Stage::NeedsSignIn) => format!("{name} needs you to sign in"),
            Some(Stage::Failed) => format!("{name} is not connected"),
            Some(_) if status.is_some_and(|s| s.asking) => {
                format!("{name} is waiting for your answer")
            }
            Some(_) => format!("{name} is connecting"),
        };
        tray.set_tip(if vpns.is_empty() && status.is_none() {
            "rs-termix".into()
        } else {
            format!("rs-termix — {text}").into()
        });
        tray.set_status(menu_text(&text).into());
        tray.set_mark(match status {
            Some(s) if s.asking || matches!(s.stage, Stage::Reconnecting | Stage::NeedsSignIn) => {
                TrayMark::Attention
            }
            Some(s) if s.stage == Stage::Connected => TrayMark::On,
            _ => TrayMark::Off,
        });
        tray.set_disconnects(status.is_some_and(VpnStatus::active));
        // The active one is always there.
        let first = vpns.iter().filter(|row| row.on || row.busy);
        let others = vpns.iter().filter(|row| !row.on && !row.busy);
        let mut entries: Vec<_> = first.chain(others).take(ENTRIES).collect();
        entries.sort_by_key(|row| vpns.iter().position(|r| r.id == row.id));
        let entry = |row: &NetRow| TrayVpn {
            id: row.id.clone(),
            name: menu_text(&row.name).into(),
            on: row.on,
        };
        let entries: Vec<_> = entries.into_iter().map(entry).collect();
        // The desktop builds the whole menu again for every change.
        let same = tray.get_vpns().iter().eq(entries.iter().cloned());
        if !same {
            tray.set_vpns(rows(entries));
        }
    }

    /// A start from the tray was refused. Its reason is on the page.
    pub(super) fn show_refusal(&self, ui: &MainWindow) {
        if self.background.hidden() && self.background.from_tray.replace(false) {
            self.open_window(ui);
            ui.invoke_navigate("network".into());
        }
    }

    /// The user closed the window.
    pub(super) fn close_requested(&self, ui: &MainWindow) -> CloseRequestResponse {
        let stays = match self.background.settings.borrow().on_close.as_str() {
            "background" => true,
            "quit" => false,
            _ => self.connections_active(),
        };
        // Nothing ends by hiding, so there is nothing to warn about.
        if stays {
            self.hidden(ui);
            return CloseRequestResponse::HideWindow;
        }
        self.background.after.set(After::Close);
        if !self.may_close(ui) {
            return CloseRequestResponse::KeepWindowShown;
        }
        self.quit_now();
        CloseRequestResponse::HideWindow
    }
    pub(super) fn hide_window(&self, ui: &MainWindow) {
        self.hidden(ui);
        let _ = ui.hide();
    }
    fn hidden(&self, ui: &MainWindow) {
        let state = &self.background;
        if state.hidden.replace(true) {
            return;
        }
        state.uptime.stop();
        ui.set_window_hidden(true);
        self.ssh.prompts().set_hidden(true);
        self.network_visible(ui);
        #[cfg(test)]
        let exists = {
            let exists = state.desktop_has_tray.get();
            async move { tray_exists().await || exists }
        };
        #[cfg(not(test))]
        let exists = tray_exists();
        self.task(
            exists,
            |this, ui, exists| {
                let state = &this.background;
                state.shows_tray.set(exists);
                if !state.hidden() {
                    return;
                }
                if !state.explained.replace(true) {
                    state.tell(if exists {
                        "rs-termix is still running. Open it from the tray, or start it again."
                    } else {
                        "rs-termix is still running. Start rs-termix again to open it."
                    });
                }
                this.connections_changed(ui);
            },
            // No busy state.
            |_, _| {},
        );
    }

    /// From the tray, a second start, or a question that the user is waiting for.
    pub(super) fn open_window(&self, ui: &MainWindow) {
        let state = &self.background;
        state.leave.stop();
        let was_hidden = state.hidden.replace(false);
        ui.set_window_hidden(false);
        super::raise(ui);
        if was_hidden {
            self.ssh.prompts().set_hidden(false);
            state.question.borrow_mut().clear();
            self.count_uptime(ui);
            self.network_visible(ui);
            self.watch_tunnels();
            // Not every desktop gives the window the focus, which would say this.
            self.sync_terminals(ui);
        }
    }

    /// Hidden, with no icon and nothing that it would still be there for. A command of a
    /// project or a job of Docker would end with the process, and so would unsaved
    /// changes in the host editor.
    fn alone(&self, ui: &MainWindow) -> bool {
        self.ends_unseen()
            && !self.connections_active()
            && self.project_state.borrow().changing().is_none()
            && !ui.get_docker_running()
            // An action that runs at once is not yet "running" on its page.
            && self.docker.busy().is_empty()
            && self.files.busy().is_empty()
            && self.tools.borrow().transfers().next().is_none()
            && self.unsaved_editor(ui).is_none()
            && self.unsaved_files(ui).is_none()
    }
    /// The window leaves by itself once nothing is connected.
    pub(super) fn ends_unseen(&self) -> bool {
        let state = &self.background;
        state.hidden() && !state.shows_tray.get() && state.settings.borrow().on_close == CLOSE[0]
    }

    /// A window that is closed and has no icon must not stay behind for nothing.
    pub(super) fn connections_changed(&self, ui: &MainWindow) {
        self.watch_tunnels();
        let state = &self.background;
        if !self.alone(ui) {
            state.leave.stop();
            return;
        }
        // The answer about the tray comes after the first notice.
        if state.leave.running() || !state.explained.get() || state.quitting.get() {
            return;
        }
        let client = self.clone();
        state.leave.start(TimerMode::SingleShot, LEAVE, move || {
            if client.ui.upgrade().is_some_and(|ui| client.alone(&ui)) {
                let text = "Nothing is connected any more, so rs-termix has quit.";
                client.background.tell(text);
                client.quit_now();
            }
        });
    }

    /// The command in the window and the entry of the tray. The latter already says that
    /// it disconnects.
    pub(super) fn quit(&self, ui: &MainWindow, from_tray: bool) {
        let state = &self.background;
        state.after.set(if from_tray {
            After::Tray
        } else {
            After::Window
        });
        if !self.may_close(ui) {
            self.open_window(ui);
            return;
        }
        match self.active_vpn().filter(|_| !from_tray) {
            Some(name) => self.ask_quit(ui, &name),
            None => self.quit_now(),
        }
    }
    /// The user confirmed the question about a project.
    pub(super) fn close_confirmed(&self, ui: &MainWindow) {
        // For this one time only: the question about a VPN can still keep the app running.
        self.closing.set(true);
        ui.set_close_warning("".into());
        match self.background.after.get() {
            After::Close => self.quit_now(),
            After::Window => self.quit(ui, false),
            After::Tray => self.quit(ui, true),
        }
        self.closing.set(false);
    }
    pub(super) fn quit_now(&self) {
        self.background.quitting.set(true);
        let _ = slint::quit_event_loop();
    }

    /// Nothing is said about what the user watches.
    pub(super) fn vpn_notices(&self, _ui: &MainWindow, status: &VpnStatus) {
        let state = &self.background;
        let now = (status.id.clone(), status.stage);
        let before = state.stage.replace(Some(now.clone()));
        if before.as_ref() == Some(&now) {
            return;
        }
        let tell = |event: &Event<'_>| state.tell(&notify::text(&status.name, event));
        match status.stage {
            Stage::Connected => {
                state.lost.stop();
                state.clicked.borrow_mut().take();
                state.from_tray.set(false);
                if state.lost_told.replace(false) {
                    tell(&Event::Back);
                }
            }
            Stage::Reconnecting => {
                if state.lost_told.get() || state.lost.running() {
                    return;
                }
                let client = self.clone();
                state.lost.start(TimerMode::SingleShot, LOST, move || {
                    let status = client.vpn();
                    if let Some(status) = status.filter(|s| s.stage == Stage::Reconnecting) {
                        client.background.lost_told.set(true);
                        let text = notify::text(&status.name, &Event::Lost);
                        client.background.tell(&text);
                    }
                });
            }
            Stage::NeedsSignIn | Stage::Failed => {
                state.lost.stop();
                state.lost_told.set(false);
                state.from_tray.set(false);
                let clicked = state.clicked.borrow_mut().take();
                let clicked = clicked.is_some_and(|id| id == status.id || id.is_empty());
                let code = status.error.as_ref().map_or("", |e| e.code);
                if code == "cancelled" || clicked && !state.hidden() {
                    return;
                }
                if code == "needs-sign-in" {
                    tell(&Event::NeedsSignIn);
                } else {
                    tell(&Event::Stopped(&VpnError::from_code(code)));
                }
            }
            Stage::Off | Stage::Disconnecting => {
                state.lost.stop();
                state.lost_told.set(false);
            }
            _ => {}
        }
    }

    /// A question arrived. The window opens for somebody who just clicked in the tray.
    pub(super) fn question_waits(&self, ui: &MainWindow, prompts: &[crate::ssh::Prompt]) {
        let state = &self.background;
        let Some(prompt) = prompts.first().filter(|_| state.hidden()) else {
            return;
        };
        if state.question.replace(prompt.id.clone()) == prompt.id {
            return;
        }
        if prompt.profile_id.is_some() && state.from_tray.get() {
            self.open_window(ui);
            return;
        }
        let vpn = self.vpn();
        let vpn = vpn.filter(|s| prompt.profile_id.as_ref() == Some(&s.id));
        let host = prompt.host_id.as_deref().and_then(|id| self.host(id));
        let name = vpn.map(|s| s.name).or(host.map(|h| h.name));
        let name = name.unwrap_or_else(|| prompt.target.clone());
        state.tell(&notify::text(&name, &Event::Question));
    }
}
