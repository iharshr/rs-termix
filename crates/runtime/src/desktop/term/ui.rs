//! What the user does with a terminal on the UI thread: the pointer and the
//! selection, copy and paste, the terminal menu and the text size. The work on
//! the screen itself stays in the worker.
use super::{
    Command,
    clipboard::{self, Target},
    input::{self, Mouse, MouseKind},
    paste::{self, Cancel, Parts},
    prefs::{self, Prefs},
    worker::{FONT_MAX, FONT_MIN, FONT_PX},
};
use crate::desktop::{
    Client, MainWindow, MenuAction, TerminalUi, keys, notice::Notice as _, sessions::Tab,
    sessions::report, sessions::send,
};
use rs_termix_term::{Cell, Kind, Link, Modes, Scroll, Select, check_link};
use slint::{ComponentHandle, Model, ModelRc, SharedString, VecModel, platform::Key};
use std::{
    cell::{Cell as Value, RefCell},
    collections::HashSet,
    rc::Rc,
    sync::{
        Arc, Mutex, PoisonError,
        atomic::{AtomicUsize, Ordering},
    },
    time::{Duration, Instant},
};
use tokio::sync::oneshot;

/// Time between two presses that count as one double or triple click.
const CLICKS: Duration = Duration::from_millis(400);
const CLIPBOARD_WAIT: Duration = Duration::from_secs(2);
/// A notch of a wheel, in the logical pixels that the toolkit reports.
const NOTCH: f32 = 60.0;
/// The bell flashes the header of its pane this long.
const FLASH: Duration = Duration::from_millis(250);
/// What the "Scrollback" entry offers.
const SCROLLBACKS: [usize; 5] = [0, 1_000, 10_000, 50_000, 100_000];
/// A paste that takes longer shows its progress.
const PROGRESS_AFTER: Duration = Duration::from_millis(300);
/// What is held at most while a paste is on its way, as one write of a session.
const HELD: usize = 64 * 1024;

/// A large paste on its way. Dropping it cancels.
pub(in super::super) struct Paste {
    cancel: Arc<Cancel>,
    sent: Arc<AtomicUsize>,
    total: usize,
    started: Instant,
    /// Keys typed meanwhile, sent after the paste.
    held: Vec<u8>,
    /// The tab's, closed as long as this lives.
    gate: Gate,
    serial: u64,
    /// Runs while there is progress to show.
    tick: slint::Timer,
}

/// Closed, the replies and focus events for the program are dropped: they would
/// land inside the paste, or get ahead of the keys that are held back.
pub(in super::super) type Gate = Arc<Mutex<bool>>;

fn close(gate: &Gate, closed: bool) {
    *gate.lock().unwrap_or_else(PoisonError::into_inner) = closed;
}

impl Paste {
    /// Ctrl+C cancels the paste and is sent after it, as the other keys.
    /// False if there is no room left and the bytes are dropped. One Ctrl+C
    /// still gets in then.
    pub(in super::super) fn hold(&mut self, bytes: Vec<u8>) -> bool {
        let interrupt = bytes == [3];
        if interrupt {
            self.cancel.cancel();
        }
        let room = if interrupt { HELD + 1 } else { HELD };
        if self.held.len() + bytes.len() > room {
            return false;
        }
        self.held.extend(bytes);
        true
    }

    /// -1 while it is too early to show, and once all of it is queued.
    fn percent(&self) -> i32 {
        if !self.tick.running() || self.started.elapsed() < PROGRESS_AFTER {
            return -1;
        }
        (self.sent.load(Ordering::Acquire) * 100 / self.total.max(1)).min(99) as i32
    }
}

impl Drop for Paste {
    fn drop(&mut self) {
        self.cancel.cancel();
        close(&self.gate, false);
    }
}

struct Question {
    id: String,
    text: String,
}

struct Press {
    id: String,
    at: Instant,
    cell: (u16, u16),
    count: u8,
}

/// The pointer while the left button is down, relative to the rows.
struct Drag {
    id: String,
    x: f32,
    y: f32,
}

/// A link that waits for an answer.
struct Ask {
    id: String,
    link: Link,
}

#[derive(Clone, Copy)]
struct Modifiers {
    shift: bool,
    alt: bool,
    /// Ctrl, on macOS Command: what opens a link.
    primary: bool,
    /// The Ctrl key of the keyboard, for the program.
    ctrl: bool,
}

impl Modifiers {
    fn of(m: &slint::private_unstable_api::re_exports::KeyboardModifiers) -> Self {
        let held = keys::Held::of(m);
        Self {
            shift: m.shift,
            alt: m.alt,
            primary: held.primary,
            ctrl: if cfg!(target_os = "macos") {
                held.mac_control
            } else {
                held.primary
            },
        }
    }
}

#[derive(Default)]
struct State {
    question: Option<Question>,
    link: Option<Ask>,
    /// The terminal whose "Scrollback" dialog is open.
    scrollback: Option<String>,
    /// Hosts of links that are opened without asking, for this run.
    trusted: HashSet<String>,
    /// The buttons that a program is told are held, one bit for each, and the
    /// cell last told.
    held: Option<(String, u8)>,
    moved: Option<(String, u16, u16)>,
    /// "Hold Shift to select" was said.
    hinted: bool,
    /// The cell under the last right click, for the links of the menu.
    pointed: Option<Cell>,
    /// The terminal that shows the underline of a link.
    hover: Option<String>,
    /// "Don't ask again" for this run.
    pastes_without_asking: bool,
    press: Option<Press>,
    drag: Option<Drag>,
    serial: u64,
}

thread_local! {
    static STATE: RefCell<State> = RefCell::default();
    static PREFS: Value<Prefs> = Value::new(Prefs::default());
}

/// Whether a terminal shows a question of its own, which makes it a dialog.
pub(in super::super) fn asking(ui: &MainWindow) -> bool {
    let ids = STATE.with_borrow(|s| {
        [
            s.question.as_ref().map(|q| q.id.clone()),
            s.link.as_ref().map(|a| a.id.clone()),
            s.scrollback.clone(),
        ]
    });
    ids.into_iter()
        .flatten()
        .any(|id| ui.invoke_tab_shown(id.into()))
}

/// Lines of history of new terminals.
pub(in super::super) fn scrollback() -> usize {
    PREFS.get().scrollback
}

/// Whether Alt is sent as Escape. On macOS Option types the characters of the
/// layout unless the user chose otherwise.
pub(in super::super) fn alt_is_meta() -> bool {
    !cfg!(target_os = "macos") || PREFS.get().option_as_meta
}

/// 10000 as "10,000".
fn grouped(number: usize) -> String {
    let digits = number.to_string();
    let mut out = String::new();
    for (i, c) in digits.chars().enumerate() {
        if i > 0 && (digits.len() - i).is_multiple_of(3) {
            out.push(',');
        }
        out.push(c);
    }
    out
}

/// What was opened, in tests, which never open a browser.
#[cfg(test)]
pub(in super::super) static OPENED: std::sync::Mutex<Vec<String>> =
    std::sync::Mutex::new(Vec::new());

/// The schemes are checked again directly before. The address is handed on as
/// an argument, never through a shell.
fn open(ui: &MainWindow, address: &str) {
    let Some(link) = check_link(address) else {
        return;
    };
    #[cfg(test)]
    OPENED
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .push(link.address.clone());
    if !cfg!(test) {
        ui.global::<TerminalUi>()
            .invoke_open_link(link.address.into());
    }
}

/// Makes the panes ask again for what they read through a callback.
pub(in super::super) fn refresh(ui: &MainWindow) {
    let pane = ui.global::<TerminalUi>();
    pane.set_revision(pane.get_revision().wrapping_add(1));
}

#[cfg(target_os = "macos")]
fn option_key(ui: &MainWindow, meta: bool) {
    use slint::winit_030::{
        WinitWindowAccessor as _,
        winit::platform::macos::{OptionAsAlt, WindowExtMacOS as _},
    };
    ui.window().with_winit_window(|window| {
        window.set_option_as_alt(if meta {
            OptionAsAlt::Both
        } else {
            OptionAsAlt::None
        });
    });
}

#[cfg(not(target_os = "macos"))]
fn option_key(_: &MainWindow, _: bool) {}

/// The logical em of new terminals.
pub(in super::super) fn font_px() -> f32 {
    PREFS.get().font_px
}

fn pane_id(ui: &MainWindow, pane: &str) -> String {
    ui.get_panes()
        .row_data(pane.parse().unwrap_or(usize::MAX))
        .filter(|p| p.page == "terminal")
        .map(|p| p.id.to_string())
        .unwrap_or_default()
}

impl Client {
    pub(in super::super) fn install_terminal_ui(&self, ui: &MainWindow) {
        let saved = prefs::read(&prefs::file(&self.db));
        PREFS.set(saved);
        STATE.take();
        let pane = ui.global::<TerminalUi>();
        pane.set_copy_on_select(saved.copy_on_select);
        if saved.option_as_meta {
            option_key(ui, true);
        }

        let client = self.clone();
        pane.on_pointer(move |pane, kind, button, x, y, held| {
            let Some(ui) = client.ui.upgrade() else {
                return false;
            };
            let id = pane_id(&ui, &pane.to_string());
            client.pointer(&ui, &id, kind, button, (x, y), Modifiers::of(&held))
        });
        let client = self.clone();
        pane.on_wheel(move |pane, dx, dy, x, y, held| {
            if let Some(ui) = client.ui.upgrade() {
                let id = pane_id(&ui, &pane.to_string());
                client.wheel(&ui, &id, (dx, dy), (x, y), Modifiers::of(&held));
            }
        });
        let client = self.clone();
        pane.on_left(move |pane| {
            if let Some(ui) = client.ui.upgrade() {
                client.hover(&pane_id(&ui, &pane.to_string()), None);
            }
        });
        let client = self.clone();
        pane.on_menu(move |pane, by_pointer| {
            let entries = client
                .ui
                .upgrade()
                .map(|ui| client.menu(&ui, pane, by_pointer))
                .unwrap_or_default();
            ModelRc::new(VecModel::from(entries))
        });
        let client = self.clone();
        pane.on_find(move |pane, older| {
            if let Some(ui) = client.ui.upgrade() {
                let text = ui.global::<TerminalUi>().get_find_text().to_string();
                client.tell_pane(&ui, &pane.to_string(), Command::Find { text, older });
            }
        });
        let client = self.clone();
        pane.on_find_close(move |pane| {
            if let Some(ui) = client.ui.upgrade() {
                ui.global::<TerminalUi>().set_find_id("".into());
                client.tell_pane(&ui, &pane.to_string(), Command::FindEnd);
            }
        });
        let client = self.clone();
        pane.on_link_answer(move |answer, always| {
            if let Some(ui) = client.ui.upgrade() {
                client.link_answer(&ui, answer, always);
            }
        });
        let client = self.clone();
        pane.on_scrollback_answer(move |choice| {
            if let Some(ui) = client.ui.upgrade() {
                client.scrollback_answer(&ui, choice);
            }
        });
        let client = self.clone();
        pane.on_title(move |id, _revision| {
            client
                .read_tab(&id, |tab| tab.title.clone().unwrap_or_default())
                .unwrap_or_default()
                .into()
        });
        let client = self.clone();
        pane.on_below(move |id, _revision| client.read_tab(&id, |tab| tab.below) == Some(true));
        let client = self.clone();
        pane.on_drag_tick(move || {
            if let Some(ui) = client.ui.upgrade() {
                client.drag_tick(&ui);
            }
        });
        let client = self.clone();
        pane.on_paste_percent(move |id, _revision| {
            // Asked while the window is laid out, also while the sessions change.
            let Ok(tabs) = client.sessions.try_borrow() else {
                return -1;
            };
            let paste = tabs.iter().find(|t| t.id == id.as_str());
            paste
                .and_then(|t| t.paste.as_ref())
                .map_or(-1, Paste::percent)
        });
        let client = self.clone();
        pane.on_paste_answer(move |yes, always| {
            if let Some(ui) = client.ui.upgrade() {
                client.paste_answer(&ui, yes, always);
            }
        });
    }

    /// The names of the terminal's own menu and keys. False for every other.
    pub(in super::super) fn terminal_action(&self, ui: &MainWindow, name: &str, arg: &str) -> bool {
        match name {
            "terminal-select-all" => self.tell_pane(ui, arg, Command::Select(Select::All)),
            "terminal-clear" => self.tell_pane(ui, arg, Command::ClearScrollback),
            "terminal-reset" => self.tell_pane(ui, arg, Command::Reset),
            "terminal-copy-on-select" => {
                let mut prefs = PREFS.get();
                prefs.copy_on_select = !prefs.copy_on_select;
                ui.global::<TerminalUi>()
                    .set_copy_on_select(prefs.copy_on_select);
                self.keep(prefs);
            }
            "terminal-find" => {
                let id = pane_id(ui, arg);
                if !id.is_empty() {
                    let pane = ui.global::<TerminalUi>();
                    // Another terminal had the bar.
                    if pane.get_find_id() != id.as_str() {
                        let old = pane.get_find_id().to_string();
                        self.with_tab(&old, |tab| tab.tell(Command::FindEnd));
                        pane.set_find_text("".into());
                    }
                    pane.set_find_id(id.into());
                    pane.set_find_ticket(pane.get_find_ticket().wrapping_add(1));
                }
            }
            "terminal-bottom" => self.tell_pane(ui, arg, Command::Scroll(Scroll::Bottom)),
            "terminal-link-open" => self.menu_link(ui, arg, true),
            "terminal-link-copy" => self.menu_link(ui, arg, false),
            "terminal-option-meta" => {
                let mut prefs = PREFS.get();
                prefs.option_as_meta = !prefs.option_as_meta;
                option_key(ui, prefs.option_as_meta);
                self.keep(prefs);
            }
            "terminal-scrollback" => {
                let id = pane_id(ui, arg);
                if !id.is_empty() {
                    let lines = PREFS.get().scrollback;
                    let nearest = SCROLLBACKS
                        .iter()
                        .enumerate()
                        .min_by_key(|(_, n)| n.abs_diff(lines))
                        .map_or(2, |(i, _)| i);
                    let pane = ui.global::<TerminalUi>();
                    pane.set_scrollback_choice(nearest as i32);
                    pane.set_scrollback_id(id.as_str().into());
                    STATE.with_borrow_mut(|s| s.scrollback = Some(id));
                }
            }
            "terminal-larger" => self.text_size(ui, PREFS.get().font_px + 1.0),
            "terminal-smaller" => self.text_size(ui, PREFS.get().font_px - 1.0),
            "terminal-size-reset" => self.text_size(ui, FONT_PX),
            // The id of the tab, not the index of a pane.
            "terminal-paste-cancel" => {
                if let Some(paste) = self
                    .sessions
                    .borrow()
                    .iter()
                    .find(|t| t.id == arg)
                    .and_then(|t| t.paste.as_ref())
                {
                    paste.cancel.cancel();
                }
            }
            _ => return false,
        }
        true
    }

    fn keep(&self, prefs: Prefs) {
        PREFS.set(prefs);
        let file = prefs::file(&self.db);
        tokio::task::spawn_blocking(move || prefs::write(&file, prefs));
    }

    /// The text size of every terminal of this device.
    fn text_size(&self, ui: &MainWindow, px: f32) {
        let mut prefs = PREFS.get();
        prefs.font_px = px.clamp(FONT_MIN, FONT_MAX);
        if prefs.font_px == PREFS.get().font_px {
            return;
        }
        self.keep(prefs);
        for tab in self.sessions.borrow().iter() {
            tab.tell(Command::Font(prefs.font_px));
        }
        ui.set_status(format!("Terminal text size {}", prefs.font_px).into());
    }

    /// Also asked while the window is laid out, when the sessions may be in use.
    fn read_tab<T>(&self, id: &str, read: impl FnOnce(&Tab) -> T) -> Option<T> {
        let tabs = self.sessions.try_borrow().ok()?;
        tabs.iter().find(|t| t.id == id).map(read)
    }

    fn with_tab(&self, id: &str, run: impl FnOnce(&mut Tab)) {
        if let Some(tab) = self.sessions.borrow_mut().iter_mut().find(|t| t.id == id) {
            run(tab);
        }
    }

    fn tell_pane(&self, ui: &MainWindow, pane: &str, command: Command) {
        let id = pane_id(ui, pane);
        self.with_tab(&id, |tab| tab.tell(command));
    }

    /// Wait for the clipboard thread, but not for ever.
    fn clipboard_reply<T: 'static>(
        &self,
        reply: oneshot::Receiver<T>,
        done: impl FnOnce(&Client, &MainWindow, Option<T>) + 'static,
    ) {
        let settled = Rc::new(Value::new(false));
        let late = settled.clone();
        let client = self.clone();
        slint::Timer::single_shot(CLIPBOARD_WAIT, move || {
            if !late.replace(true)
                && let Some(ui) = client.ui.upgrade()
            {
                ui.failed("The clipboard did not answer.".into());
            }
        });
        let client = self.clone();
        slint::spawn_local(async move {
            let value = reply.await.ok();
            if !settled.replace(true)
                && let Some(ui) = client.ui.upgrade()
            {
                done(&client, &ui, value);
            }
        })
        .expect("Slint UI thread");
    }

    pub(in super::super) fn put(&self, ui: &MainWindow, text: String, said: &'static str) {
        let display = clipboard::display(ui.window());
        let reply = clipboard::set(display, Target::Clipboard, text);
        self.clipboard_reply(reply, move |_, ui, done| {
            if done == Some(true) {
                ui.say(said.into());
            } else {
                ui.failed("Clipboard unavailable".into());
            }
        });
    }

    /// The selection, or without one the visible screen of the pane.
    pub(in super::super) fn copy_terminal(&self, ui: &MainWindow, pane: &str) {
        let id = pane_id(ui, pane);
        let (send, copied) = oneshot::channel();
        {
            let tabs = self.sessions.borrow();
            let Some(tab) = tabs.iter().find(|t| t.id == id) else {
                return;
            };
            tab.tell(Command::Copy(Box::new(move |copied| {
                let _ = send.send(copied);
            })));
        }
        let client = self.clone();
        slint::spawn_local(async move {
            // A parked tab has no worker, and so nothing to copy.
            let copied = copied.await.ok();
            if let Some(ui) = client.ui.upgrade() {
                let (text, said) = match copied {
                    Some(copied) if copied.selection => (copied.text, "Copied to clipboard"),
                    copied => (
                        copied.map(|c| c.text).unwrap_or_default(),
                        "Copied the visible screen",
                    ),
                };
                client.put(&ui, text, said);
            }
        })
        .expect("Slint UI thread");
    }

    /// Paste into the terminal of this tab.
    pub(in super::super) fn paste_from(&self, ui: &MainWindow, pane: &str, target: Target) {
        let id = pane_id(ui, pane);
        if id.is_empty() {
            return;
        }
        let display = clipboard::display(ui.window());
        let reply = clipboard::get(display, target);
        self.clipboard_reply(reply, move |client, ui, text| match text.flatten() {
            Some(text) => client.paste_text(ui, &id, text),
            // Nothing selected anywhere is not worth a message.
            None if target == Target::Primary => {}
            None => ui.failed("Clipboard text unavailable".into()),
        });
    }

    pub(in super::super) fn paste_text(&self, ui: &MainWindow, id: &str, text: String) {
        if text.len() > paste::MAX {
            ui.failed("Paste is limited to 4 MB".into());
            return;
        }
        let tabs = self.sessions.borrow();
        let Some(modes) = tabs.iter().find(|t| t.id == id).map(Tab::modes) else {
            return;
        };
        drop(tabs);
        let asks =
            paste::asks(&text, modes).filter(|_| !STATE.with_borrow(|s| s.pastes_without_asking));
        let Some(lines) = asks else {
            self.send_paste(ui, id, Parts::new(&text, modes));
            return;
        };
        let preview: Vec<SharedString> =
            paste::preview(&text).into_iter().map(Into::into).collect();
        let pane = ui.global::<TerminalUi>();
        pane.set_ask_lines(lines.min(i32::MAX as usize) as i32);
        pane.set_ask_preview(ModelRc::new(VecModel::from(preview)));
        pane.set_ask_id(id.into());
        STATE.with_borrow_mut(|s| {
            s.question = Some(Question {
                id: id.to_owned(),
                text,
            })
        });
    }

    fn paste_answer(&self, ui: &MainWindow, yes: bool, always: bool) {
        let question = STATE.with_borrow_mut(|s| {
            s.pastes_without_asking |= yes && always;
            s.question.take()
        });
        ui.global::<TerminalUi>().set_ask_id("".into());
        // A warning about a host key may have waited behind the question.
        self.next_dialog(ui);
        let Some(question) = question.filter(|_| yes) else {
            return;
        };
        let tabs = self.sessions.borrow();
        let modes = tabs.iter().find(|t| t.id == question.id).map(Tab::modes);
        drop(tabs);
        if let Some(modes) = modes {
            self.send_paste(ui, &question.id, Parts::new(&question.text, modes));
        }
    }

    /// A tab that closes takes its questions and its search with it.
    pub(in super::super) fn forget_paste(&self, ui: &MainWindow, id: &str) {
        let (paste, link, scrollback) = STATE.with_borrow(|s| {
            (
                s.question.as_ref().is_some_and(|q| q.id == id),
                s.link.as_ref().is_some_and(|a| a.id == id),
                s.scrollback.as_deref() == Some(id),
            )
        });
        if paste {
            self.paste_answer(ui, false, false);
        }
        if link {
            self.link_answer(ui, 0, false);
        }
        if scrollback {
            self.scrollback_answer(ui, -1);
        }
        let pane = ui.global::<TerminalUi>();
        if pane.get_find_id() == id {
            pane.set_find_id("".into());
        }
    }

    /// The bell of a program: a flash where it is seen, else a dot on the tab.
    pub(in super::super) fn bell(&self, ui: &MainWindow, id: &str) {
        if !ui.invoke_tab_shown(id.into()) {
            self.with_tab(id, |tab| tab.rang = true);
            self.list_sessions(ui);
            return;
        }
        let pane = ui.global::<TerminalUi>();
        if !pane.get_blink() {
            return;
        }
        pane.set_flash_id(id.into());
        let window = ui.as_weak();
        slint::Timer::single_shot(FLASH, move || {
            if let Some(ui) = window.upgrade() {
                ui.global::<TerminalUi>().set_flash_id("".into());
            }
        });
    }

    /// What the terminal menu of a pane offers now.
    pub(in super::super) fn menu(
        &self,
        ui: &MainWindow,
        pane: i32,
        by_pointer: bool,
    ) -> Vec<MenuAction> {
        if !by_pointer {
            STATE.with_borrow_mut(|s| s.pointed = None);
        }
        let Some(info) = ui.get_panes().row_data(pane.max(0) as usize) else {
            return Vec::new();
        };
        let prefs = PREFS.get();
        let offline = info.status == "Ready to connect";
        let saved = !info.host_id.is_empty();
        let entry = |label: &str| MenuAction {
            label: label.into(),
            disabled: offline,
            ..Default::default()
        };
        let keyed = |label: &str, action| MenuAction {
            keys: keys::label(action, keys::MAC).into(),
            ..entry(label)
        };
        let mut entries = vec![
            keyed("Copy", keys::Action::Copy),
            keyed("Paste", keys::Action::Paste),
            keyed("Select all", keys::Action::SelectAll),
            keyed("Find…", keys::Action::Find),
            entry("Open link"),
            entry("Copy link"),
            MenuAction {
                separator: true,
                ..entry("Clear scrollback")
            },
            entry("Reset terminal"),
            MenuAction {
                checkable: true,
                checked: prefs.copy_on_select,
                separator: true,
                disabled: false,
                ..entry("Copy on select")
            },
        ];
        if cfg!(target_os = "macos") {
            entries.push(MenuAction {
                checkable: true,
                checked: prefs.option_as_meta,
                disabled: false,
                ..entry("Option as Meta")
            });
        }
        entries.push(MenuAction {
            disabled: false,
            ..entry(&format!("Scrollback: {} lines…", grouped(prefs.scrollback)))
        });
        entries.push(MenuAction {
            separator: true,
            disabled: !saved,
            ..entry("Edit host and sign-in")
        });
        entries.push(MenuAction {
            disabled: !saved,
            ..entry("Files")
        });
        entries.push(MenuAction {
            disabled: false,
            ..entry(if info.live { "Disconnect" } else { "Connect" })
        });
        entries
    }

    /// "Open link" and "Copy link": the link under the pointer, or the last one
    /// on the screen.
    fn menu_link(&self, ui: &MainWindow, pane: &str, opens: bool) {
        let id = pane_id(ui, pane);
        let at = STATE.with_borrow_mut(|s| s.pointed.take());
        self.find_link(ui, id, at, move |client, ui, id, link| match link {
            Some(link) if opens => client.ask_link(ui, id, link),
            Some(link) => client.put(ui, link.address, "Link copied"),
            None => ui.say("There is no link here.".into()),
        });
    }

    fn find_link(
        &self,
        ui: &MainWindow,
        id: String,
        at: Option<Cell>,
        done: impl FnOnce(&Client, &MainWindow, String, Option<Link>) + 'static,
    ) {
        let (send, found) = oneshot::channel();
        self.with_tab(&id, |tab| {
            tab.tell(Command::LinkAt {
                at,
                reply: Box::new(move |link| {
                    let _ = send.send(link);
                }),
            })
        });
        let client = self.clone();
        let window = ui.as_weak();
        slint::spawn_local(async move {
            if let (Ok(link), Some(ui)) = (found.await, window.upgrade()) {
                done(&client, &ui, id, link);
            }
        })
        .expect("Slint UI thread");
    }

    /// Asks before a link is opened, unless its host was trusted for this run and
    /// nothing about it looks like something else.
    fn ask_link(&self, ui: &MainWindow, id: String, link: Link) {
        let trusted = STATE.with_borrow(|s| s.trusted.contains(&link.host));
        if trusted && !link.has_user && link.shown.is_none() {
            open(ui, &link.address);
            return;
        }
        // The underline under the pointer is done with.
        self.hover(&id, None);
        let pane = ui.global::<TerminalUi>();
        pane.set_hover_address("".into());
        pane.set_link_address(link.address.as_str().into());
        pane.set_link_host(link.host.as_str().into());
        pane.set_link_user(link.has_user);
        pane.set_link_shown(link.shown.as_deref().unwrap_or_default().into());
        pane.set_link_id(id.as_str().into());
        STATE.with_borrow_mut(|s| s.link = Some(Ask { id, link }));
    }

    /// 0 cancel, 1 open, 2 copy.
    fn link_answer(&self, ui: &MainWindow, answer: i32, always: bool) {
        let ask = STATE.with_borrow_mut(|s| s.link.take());
        ui.global::<TerminalUi>().set_link_id("".into());
        self.next_dialog(ui);
        let Some(Ask { link, .. }) = ask else {
            return;
        };
        match answer {
            1 => {
                if always {
                    STATE.with_borrow_mut(|s| s.trusted.insert(link.host));
                }
                open(ui, &link.address);
            }
            2 => self.put(ui, link.address, "Link copied"),
            _ => {}
        }
    }

    /// The chosen entry of `SCROLLBACKS`, or -1 to leave it.
    fn scrollback_answer(&self, ui: &MainWindow, choice: i32) {
        STATE.with_borrow_mut(|s| s.scrollback = None);
        ui.global::<TerminalUi>().set_scrollback_id("".into());
        self.next_dialog(ui);
        let Some(lines) = usize::try_from(choice)
            .ok()
            .and_then(|i| SCROLLBACKS.get(i))
        else {
            return;
        };
        let mut prefs = PREFS.get();
        prefs.scrollback = *lines;
        self.keep(prefs);
        for tab in self.sessions.borrow().iter() {
            tab.tell(Command::Scrollback(*lines));
        }
    }

    /// A report for the program, if it asked for this event.
    fn program_mouse(
        &self,
        ui: &MainWindow,
        id: &str,
        kind: MouseKind,
        button: u8,
        cell: Cell,
        held: Modifiers,
    ) {
        if !self.terminal_takes_keys(ui) {
            return;
        }
        let event = Mouse {
            kind,
            button,
            column: cell.column,
            row: cell.row,
            shift: held.shift,
            alt: held.alt,
            ctrl: held.ctrl,
        };
        self.with_tab(id, |tab| {
            if let Some(bytes) = input::mouse(event, tab.modes()) {
                report(tab, bytes);
            }
        });
    }

    fn wheel(
        &self,
        ui: &MainWindow,
        id: &str,
        (dx, dy): (f32, f32),
        at: (f32, f32),
        held: Modifiers,
    ) {
        let Some(modes) = self.read_tab(id, Tab::modes) else {
            return;
        };
        let height = self
            .terminal_rows
            .borrow()
            .get(id)
            .map(|entry| entry.view.cell_h)
            .filter(|cell| *cell > 0)
            .map_or(17.0, |cell| cell as f32 / ui.window().scale_factor());
        // With Shift as if the program had not asked for the mouse.
        let reports = input::takes_mouse(modes) && !held.shift;
        let arrows = !reports && modes.contains(Modes::ALT_SCREEN | Modes::ALT_SCROLL);
        let (delta, unit) = if reports && dy == 0.0 {
            (dx, NOTCH)
        } else {
            let unit = match (reports, arrows) {
                (true, _) => NOTCH,
                (_, true) => NOTCH / 3.0,
                _ => height,
            };
            (dy, unit)
        };
        let mode = u8::from(reports) + 2 * u8::from(arrows) + 4 * u8::from(reports && dy == 0.0);
        let mut steps = 0;
        self.with_tab(id, |tab| {
            if tab.wheel.1 != mode {
                tab.wheel = (0.0, mode);
            }
            steps = input::steps(&mut tab.wheel.0, delta, unit);
        });
        if steps == 0 {
            return;
        }
        let count = steps.unsigned_abs().min(100);
        if reports {
            let button = match (dy == 0.0, steps > 0) {
                (false, true) => input::WHEEL_UP,
                (false, false) => input::WHEEL_DOWN,
                (true, true) => input::WHEEL_LEFT,
                (true, false) => input::WHEEL_RIGHT,
            };
            if let Some(cell) = self.cell_at(ui, id, at) {
                for _ in 0..count {
                    self.program_mouse(ui, id, MouseKind::Press, button, cell, held);
                }
            }
        } else if arrows {
            if !self.terminal_takes_keys(ui) {
                return;
            }
            let key = if steps > 0 {
                Key::UpArrow
            } else {
                Key::DownArrow
            };
            let key = SharedString::from(key).to_string();
            let bytes = input::encode(&key, false, false, false, modes).repeat(count as usize);
            self.with_tab(id, |tab| send(ui, tab, bytes));
        } else {
            self.with_tab(id, |tab| tab.tell(Command::Scroll(Scroll::Lines(steps))));
        }
    }

    fn send_paste(&self, ui: &MainWindow, id: &str, parts: Parts) {
        let mut tabs = self.sessions.borrow_mut();
        let Some(tab) = tabs.iter_mut().find(|t| t.id == id) else {
            return;
        };
        if parts.len() <= paste::LARGE {
            send(ui, tab, parts.into_bytes());
            return;
        }
        if tab.paste.is_some() {
            ui.failed("The last paste is still being sent".into());
            return;
        }
        let Some(writer) = tab.session.as_ref().map(|s| s.writer()) else {
            ui.failed("Terminal input unavailable or busy".into());
            return;
        };
        let serial = STATE.with_borrow_mut(|s| {
            s.serial += 1;
            s.serial
        });
        let cancel = Arc::new(Cancel::default());
        let sent = Arc::new(AtomicUsize::new(0));
        let tick = slint::Timer::default();
        let window = ui.as_weak();
        tick.start(
            slint::TimerMode::Repeated,
            Duration::from_millis(100),
            move || {
                if let Some(ui) = window.upgrade() {
                    let pane = ui.global::<TerminalUi>();
                    pane.set_revision(pane.get_revision().wrapping_add(1));
                }
            },
        );
        // Before the first byte of the paste is queued.
        close(&tab.gate, true);
        tab.paste = Some(Paste {
            cancel: cancel.clone(),
            sent: sent.clone(),
            total: parts.body_len(),
            started: Instant::now(),
            held: Vec::new(),
            gate: tab.gate.clone(),
            serial,
            tick,
        });
        tab.tell(Command::Typed { escape: false });
        drop(tabs);
        let after = writer.clone();
        let job = tokio::spawn(async move {
            let write = |piece| {
                let writer = writer.clone();
                async move { writer.send(piece).await }
            };
            paste::pump(parts, write, &cancel, &sent).await
        });
        let client = self.clone();
        let id = id.to_owned();
        slint::spawn_local(async move {
            let _ = job.await;
            // The overlay goes. A later paste of a new session has another number.
            client.with_tab(&id, |tab| {
                if let Some(paste) = tab.paste.as_ref().filter(|p| p.serial == serial) {
                    paste.tick.stop();
                }
            });
            if let Some(ui) = client.ui.upgrade() {
                refresh(&ui);
            }
            // The queue can still be full, where a key would be dropped. So keys
            // are held until the far end has taken all of it, and then sent.
            loop {
                // Once the session is over, sending what is held fails below.
                after.drained().await;
                let mut held = Vec::new();
                client.with_tab(&id, |tab| {
                    let Some(paste) = tab.paste.as_mut().filter(|p| p.serial == serial) else {
                        return;
                    };
                    held = std::mem::take(&mut paste.held);
                    if held.is_empty() {
                        tab.paste = None;
                    } else {
                        let escape = held == [27];
                        tab.tell(Command::Typed { escape });
                    }
                });
                if held.is_empty() {
                    break;
                }
                if !after.send(held).await {
                    // The session is over: nothing is held for it any more.
                    client.with_tab(&id, |tab| {
                        tab.paste.take_if(|p| p.serial == serial);
                    });
                    break;
                }
            }
        })
        .expect("Slint UI thread");
    }

    /// The cell under a point relative to the rows, moved into the screen.
    fn cell_at(&self, ui: &MainWindow, id: &str, (x, y): (f32, f32)) -> Option<Cell> {
        let rows = self.terminal_rows.borrow();
        let view = &rows.get(id)?.view;
        if view.cell_w <= 0 || view.cell_h <= 0 {
            return None;
        }
        let scale = ui.window().scale_factor();
        let column = (x * scale / view.cell_w as f32).max(0.0);
        let row = (y * scale / view.cell_h as f32).max(0.0);
        let last = |count: i32| (count - 1).max(0) as f32;
        Some(Cell {
            column: column.min(last(view.cols)) as u16,
            row: row.min(last(view.rows)) as u16,
            right: column >= view.cols as f32 || column.fract() >= 0.5,
        })
    }

    /// Down 0, up 1, cancel 2, move 3. True if the event went
    /// to the program, so that the pane does nothing else with it.
    fn pointer(
        &self,
        ui: &MainWindow,
        id: &str,
        kind: i32,
        button: i32,
        at: (f32, f32),
        held: Modifiers,
    ) -> bool {
        let Some(cell) = self.cell_at(ui, id, at) else {
            return false;
        };
        let Some(modes) = self.read_tab(id, Tab::modes) else {
            return false;
        };
        // With Shift the pointer selects as if the program had not asked.
        let reports = input::takes_mouse(modes) && !held.shift;
        let reported = STATE.with_borrow(|s| {
            s.held
                .as_ref()
                .filter(|(holder, _)| holder == id)
                .map(|(_, buttons)| *buttons)
        });
        let button = u8::try_from(button).unwrap_or(input::NONE).min(input::NONE);
        let bit = 1u8 << button;
        // What motion reports: the lowest button that is held.
        let lowest = reported.map_or(input::NONE, |held| held.trailing_zeros() as u8);
        match kind {
            0 if reports => {
                STATE.with_borrow_mut(|s| {
                    s.held = Some((id.to_owned(), reported.unwrap_or(0) | bit));
                    s.moved = Some((id.to_owned(), cell.column, cell.row));
                });
                self.program_mouse(ui, id, MouseKind::Press, button, cell, held);
                return true;
            }
            0 if button == 0 && held.primary => {
                self.find_link(ui, id.to_owned(), Some(cell), |client, ui, id, link| {
                    if let Some(link) = link {
                        client.ask_link(ui, id, link);
                    }
                });
            }
            0 if button == 0 => {
                // Where the program takes the mouse, Shift only says that this
                // is for the app: it starts a selection, as a plain press does.
                let extend = held.shift && !input::takes_mouse(modes);
                self.start_selection(id, cell, at, held.alt, extend);
            }
            // The primary selection, which only Linux has.
            0 if button == 1 && cfg!(target_os = "linux") => {
                let pane = ui.get_panes().iter().position(|p| p.id == id);
                if let Some(pane) = pane {
                    self.paste_from(ui, &pane.to_string(), Target::Primary);
                }
            }
            0 => STATE.with_borrow_mut(|s| s.pointed = Some(cell)),
            // A release of its own button, or a cancel, which releases all.
            1 | 2 if reported.is_some_and(|buttons| kind == 2 || buttons & bit != 0) => {
                let buttons = reported.unwrap_or(0);
                let released = if kind == 2 { buttons } else { bit };
                let left = buttons & !released;
                STATE.with_borrow_mut(|s| s.held = (left != 0).then(|| (id.to_owned(), left)));
                for button in (0..=input::NONE).filter(|b| released & (1 << b) != 0) {
                    self.program_mouse(ui, id, MouseKind::Release, button, cell, held);
                }
                return true;
            }
            1 => {
                let dragged = STATE.with_borrow_mut(|s| s.drag.take());
                if dragged.is_some() {
                    self.selected(ui, id);
                }
            }
            2 => STATE.with_borrow_mut(|s| s.drag = None),
            3 => {
                let dragged = STATE.with_borrow_mut(|s| {
                    let drag = s.drag.as_mut().filter(|d| d.id == id)?;
                    (drag.x, drag.y) = at;
                    Some(())
                });
                if dragged.is_some() {
                    self.with_tab(id, |tab| {
                        tab.tell(Command::Select(Select::Extend { at: cell }))
                    });
                    return false;
                }
                // Once for each cell.
                let new = STATE.with_borrow_mut(|s| {
                    let now = (id.to_owned(), cell.column, cell.row);
                    let new = s.moved.as_ref() != Some(&now);
                    s.moved = Some(now);
                    new
                });
                if new && (reported.is_some() || reports) {
                    if reported.is_some()
                        && lowest == 0
                        && !STATE.with_borrow_mut(|s| std::mem::replace(&mut s.hinted, true))
                    {
                        ui.say("Hold Shift to select".into());
                    }
                    self.program_mouse(ui, id, MouseKind::Motion, lowest, cell, held);
                }
                self.hover(id, (held.primary && !reports).then_some(cell));
                return reported.is_some();
            }
            _ => {}
        }
        false
    }

    /// Underlines the link under the pointer while the modifier is held.
    fn hover(&self, id: &str, at: Option<Cell>) {
        let was = STATE.with_borrow(|s| s.hover.as_deref() == Some(id));
        if at.is_none() && !was {
            return;
        }
        STATE.with_borrow_mut(|s| s.hover = at.map(|_| id.to_owned()));
        self.with_tab(id, |tab| tab.tell(Command::Hover(at)));
    }

    fn start_selection(&self, id: &str, cell: Cell, at: (f32, f32), alt: bool, extend: bool) {
        let now = Instant::now();
        let count = STATE.with_borrow_mut(|s| {
            let again = s
                .press
                .as_ref()
                .filter(|p| p.id == id && p.cell == (cell.column, cell.row) && now - p.at < CLICKS);
            let count = again.map_or(1, |p| p.count % 3 + 1);
            s.press = Some(Press {
                id: id.to_owned(),
                at: now,
                cell: (cell.column, cell.row),
                count,
            });
            s.drag = Some(Drag {
                id: id.to_owned(),
                x: at.0,
                y: at.1,
            });
            count
        });
        let select = if extend {
            Select::Extend { at: cell }
        } else {
            let kind = match count {
                _ if alt => Kind::Block,
                2 => Kind::Words,
                3 => Kind::Lines,
                _ => Kind::Characters,
            };
            Select::Start { at: cell, kind }
        };
        self.with_tab(id, |tab| tab.tell(Command::Select(select)));
    }

    /// The pointer is held above or below the rows: scroll on and select.
    fn drag_tick(&self, ui: &MainWindow) {
        let Some((id, x, y)) =
            STATE.with_borrow(|s| s.drag.as_ref().map(|d| (d.id.clone(), d.x, d.y)))
        else {
            return;
        };
        let (cell_h, rows) = {
            let kept = self.terminal_rows.borrow();
            let Some(entry) = kept.get(&id) else {
                return;
            };
            (entry.view.cell_h.max(1), entry.view.rows)
        };
        let below = y * ui.window().scale_factor() - (rows * cell_h) as f32;
        let above = -y * ui.window().scale_factor();
        // One line, and one more for each cell of distance, up to ten.
        let lines = |distance: f32| (1.0 + distance / cell_h as f32).clamp(1.0, 10.0) as i32;
        let lines = if above > 0.0 {
            lines(above)
        } else if below >= 0.0 {
            -lines(below)
        } else {
            return;
        };
        let Some(cell) = self.cell_at(ui, &id, (x, y)) else {
            return;
        };
        self.with_tab(&id, |tab| {
            tab.tell(Command::Scroll(Scroll::Lines(lines)));
            tab.tell(Command::Select(Select::Extend { at: cell }));
        });
    }

    /// The selection was finished: it becomes the primary selection, and with
    /// "Copy on select" also the clipboard.
    fn selected(&self, ui: &MainWindow, id: &str) {
        let (send, text) = oneshot::channel();
        self.with_tab(id, |tab| {
            tab.tell(Command::Selection(Box::new(move |text| {
                let _ = send.send(text);
            })))
        });
        let display = clipboard::display(ui.window());
        slint::spawn_local(async move {
            let Some(text) = text.await.ok().flatten().filter(|t| !t.is_empty()) else {
                return;
            };
            if PREFS.get().copy_on_select {
                drop(clipboard::set(display, Target::Clipboard, text.clone()));
            }
            drop(clipboard::set(display, Target::Primary, text));
        })
        .expect("Slint UI thread");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_is_held_behind_a_paste_has_a_limit() {
        let mut paste = Paste {
            cancel: Arc::default(),
            sent: Arc::default(),
            total: 1,
            started: Instant::now(),
            held: Vec::new(),
            gate: Gate::default(),
            serial: 1,
            tick: slint::Timer::default(),
        };
        assert!(paste.hold(vec![b'a'; HELD - 1]));
        assert!(!paste.hold(b"bc".to_vec()), "a part is never held");
        assert!(paste.hold(b"b".to_vec()));
        assert!(!paste.hold(b"c".to_vec()));
        assert!(!paste.cancel.cancelled());
        assert!(paste.hold(vec![3]));
        assert!(paste.cancel.cancelled());
        assert!(!paste.hold(vec![3]));
        assert_eq!(paste.held.len(), HELD + 1);
    }
}
