//! The one table of chords: what each does, where it is valid and how Help names it.
//! The window asks before the terminal or a field sees a key, and each area of the
//! window asks again for the way from area to area. No other code matches a chord
//! that is valid everywhere or in a terminal.
use super::{Client, HelpRow, MainWindow, ShellUi, TerminalUi, rows};
use slint::{
    ComponentHandle, Model,
    platform::Key,
    private_unstable_api::re_exports::{KeyEvent, KeyboardModifiers, WindowInner},
    winit_030::winit::keyboard::ModifiersState,
};

/// Where a chord is valid.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Scope {
    Everywhere,
    Terminal,
    /// Anywhere but in a terminal.
    Outside,
    /// Outside terminals and text fields.
    Page,
    Tabs,
    Lists,
}

/// Where the focus is when a key arrives.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Place {
    Terminal,
    Field,
    Page,
    Tabs,
    Lists,
}

impl Scope {
    fn holds(self, place: Place) -> bool {
        match self {
            Self::Everywhere => true,
            Self::Terminal => place == Place::Terminal,
            Self::Outside => place != Place::Terminal,
            Self::Page => !matches!(place, Place::Terminal | Place::Field),
            Self::Tabs => place == Place::Tabs,
            Self::Lists => place == Place::Lists,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Action {
    LeaveTerminal,
    NextArea,
    PreviousArea,
    Message,
    Palette,
    NewTab,
    CloseTab,
    NextTab,
    PreviousTab,
    GoTab(u8),
    SplitRight,
    SplitDown,
    NextPane,
    Copy,
    Paste,
    SelectAll,
    Find,
    ScrollPageUp,
    ScrollPageDown,
    ScrollTop,
    ScrollBottom,
    Larger,
    Smaller,
    ResetSize,
    Menu,
    Search,
    SidePanel,
    Settings,
    Help,
    Quit,
    MoveTabLeft,
    MoveTabRight,
    CloseFocusedTab,
    OpenRow,
    SelectRow,
    SelectAllRows,
}

#[derive(Clone, Copy)]
enum Code {
    /// Case does not matter.
    Letter(char),
    /// Symbols depend on the layout, so each has a list of what counts.
    Any(&'static [char]),
    Named(Key),
}

#[derive(Clone, Copy)]
struct Chord {
    code: Code,
    /// Ctrl, on macOS Command.
    primary: bool,
    /// The Control key of macOS.
    control: bool,
    alt: bool,
    /// None: the layout decides whether the symbol needs Shift.
    shift: Option<bool>,
    /// Instead of the scope of the row.
    only: Option<Scope>,
}

const fn chord(code: Code, shift: Option<bool>) -> Chord {
    Chord {
        code,
        primary: false,
        control: false,
        alt: false,
        shift,
        only: None,
    }
}
const fn plain(key: Key) -> Chord {
    chord(Code::Named(key), Some(false))
}
const fn shifted(key: Key) -> Chord {
    chord(Code::Named(key), Some(true))
}
/// Ctrl or Command with a letter.
const fn with(letter: char) -> Chord {
    let mut c = chord(Code::Letter(letter), Some(false));
    c.primary = true;
    c
}
const fn with_shift(letter: char) -> Chord {
    let mut c = with(letter);
    c.shift = Some(true);
    c
}
const fn symbol(symbols: &'static [char]) -> Chord {
    let mut c = chord(Code::Any(symbols), None);
    c.primary = true;
    c
}
impl Chord {
    const fn only(mut self, scope: Scope) -> Self {
        self.only = Some(scope);
        self
    }
    const fn primary(mut self) -> Self {
        self.primary = true;
        self
    }
    const fn control(mut self) -> Self {
        self.control = true;
        self
    }
    const fn alt(mut self) -> Self {
        self.alt = true;
        self
    }
}

#[derive(Clone, Copy, PartialEq)]
enum Kind {
    /// The dispatcher runs it.
    App,
    /// A component handles it itself; listed for Help.
    Inside,
    /// Not there yet: the key goes on as before, and Help does not name it.
    Later,
}

struct Row {
    action: Action,
    text: &'static str,
    scope: Scope,
    kind: Kind,
    keys: &'static [Chord],
    mac: &'static [Chord],
}

const fn row(
    action: Action,
    text: &'static str,
    scope: Scope,
    keys: &'static [Chord],
    mac: &'static [Chord],
) -> Row {
    Row {
        action,
        text,
        scope,
        kind: Kind::App,
        keys,
        mac,
    }
}
impl Row {
    const fn inside(mut self) -> Self {
        self.kind = Kind::Inside;
        self
    }
    const fn later(mut self) -> Self {
        self.kind = Kind::Later;
        self
    }
}

const fn digit(n: char) -> Chord {
    with(n)
}

use Action as A;
use Scope as S;

const TABLE: &[Row] = &[
    row(
        A::LeaveTerminal,
        "Leave the terminal, go to the next area",
        S::Everywhere,
        &[with_shift('l')],
        &[with_shift('l')],
    ),
    row(
        A::NextArea,
        "Next area",
        S::Outside,
        &[plain(Key::F6)],
        &[plain(Key::F6)],
    ),
    row(
        A::PreviousArea,
        "Previous area",
        S::Outside,
        &[shifted(Key::F6)],
        &[shifted(Key::F6)],
    ),
    row(
        A::Message,
        "Go to message",
        S::Everywhere,
        &[with_shift('m'), plain(Key::F8).only(S::Outside)],
        &[with_shift('m')],
    ),
    row(
        A::Palette,
        "Command palette",
        S::Everywhere,
        &[with_shift('k'), with('k').only(S::Outside)],
        &[with('k')],
    ),
    row(
        A::NewTab,
        "New tab",
        S::Everywhere,
        &[with_shift('t')],
        &[with('t')],
    ),
    row(
        A::CloseTab,
        "Close tab",
        S::Everywhere,
        &[with_shift('w')],
        &[with('w')],
    ),
    row(
        A::NextTab,
        "Next tab",
        S::Everywhere,
        &[plain(Key::Tab).primary()],
        &[plain(Key::Tab).control(), symbol(&['}']), with_shift(']')],
    ),
    row(
        A::PreviousTab,
        "Previous tab",
        S::Everywhere,
        &[
            shifted(Key::Tab).primary(),
            chord(Code::Named(Key::Backtab), None).primary(),
        ],
        &[
            shifted(Key::Tab).control(),
            chord(Code::Named(Key::Backtab), None).control(),
            symbol(&['{']),
            with_shift('['),
        ],
    ),
    row(A::GoTab(1), "Tab 1", S::Everywhere, &[], &[digit('1')]),
    row(A::GoTab(2), "Tab 2", S::Everywhere, &[], &[digit('2')]),
    row(A::GoTab(3), "Tab 3", S::Everywhere, &[], &[digit('3')]),
    row(A::GoTab(4), "Tab 4", S::Everywhere, &[], &[digit('4')]),
    row(A::GoTab(5), "Tab 5", S::Everywhere, &[], &[digit('5')]),
    row(A::GoTab(6), "Tab 6", S::Everywhere, &[], &[digit('6')]),
    row(A::GoTab(7), "Tab 7", S::Everywhere, &[], &[digit('7')]),
    row(A::GoTab(8), "Tab 8", S::Everywhere, &[], &[digit('8')]),
    row(A::GoTab(9), "Tab 9", S::Everywhere, &[], &[digit('9')]),
    row(
        A::SplitRight,
        "Split right",
        S::Everywhere,
        &[with_shift('d')],
        &[with('d')],
    ),
    row(
        A::SplitDown,
        "Split down",
        S::Everywhere,
        &[with_shift('e')],
        &[with_shift('d')],
    ),
    row(
        A::NextPane,
        "Next pane",
        S::Everywhere,
        &[with_shift('n')],
        &[with_shift('n'), with(']')],
    ),
    row(
        A::Copy,
        "Copy",
        S::Terminal,
        &[with_shift('c')],
        &[with('c')],
    ),
    row(
        A::Paste,
        "Paste",
        S::Terminal,
        &[with_shift('v'), shifted(Key::Insert)],
        &[with('v')],
    ),
    // These come with the new terminal core.
    row(
        A::SelectAll,
        "Select all terminal text",
        S::Terminal,
        &[with_shift('a')],
        &[with('a')],
    ),
    row(
        A::Find,
        "Find in terminal",
        S::Terminal,
        &[with_shift('f')],
        &[with('f')],
    ),
    row(
        A::ScrollPageUp,
        "Scroll the terminal up",
        S::Terminal,
        &[shifted(Key::PageUp)],
        &[shifted(Key::PageUp)],
    ),
    row(
        A::ScrollPageDown,
        "Scroll the terminal down",
        S::Terminal,
        &[shifted(Key::PageDown)],
        &[shifted(Key::PageDown)],
    ),
    row(
        A::ScrollTop,
        "Scroll to the start",
        S::Terminal,
        &[shifted(Key::Home)],
        &[shifted(Key::Home)],
    ),
    row(
        A::ScrollBottom,
        "Scroll to the end",
        S::Terminal,
        &[shifted(Key::End)],
        &[shifted(Key::End)],
    ),
    row(
        A::Larger,
        "Larger terminal text",
        S::Terminal,
        &[symbol(&['=', '+'])],
        &[symbol(&['=', '+'])],
    ),
    row(
        A::Smaller,
        "Smaller terminal text",
        S::Terminal,
        &[symbol(&['-'])],
        &[symbol(&['-'])],
    ),
    row(
        A::ResetSize,
        "Usual terminal text size",
        S::Terminal,
        &[with('0')],
        &[with('0')],
    ),
    row(
        A::Menu,
        "Context menu of a tab",
        S::Everywhere,
        &[
            chord(Code::Named(Key::Menu), None),
            shifted(Key::F10).only(S::Outside),
        ],
        &[chord(Code::Named(Key::Menu), None)],
    )
    .inside(),
    row(
        A::Search,
        "Search hosts",
        S::Page,
        &[chord(Code::Any(&['/']), None)],
        &[chord(Code::Any(&['/']), None)],
    ),
    row(
        A::SidePanel,
        "Show or hide the side panel",
        S::Everywhere,
        &[with_shift('b')],
        &[with('b')],
    ),
    row(
        A::Settings,
        "Settings",
        S::Everywhere,
        &[symbol(&[','])],
        &[symbol(&[','])],
    )
    .later(),
    row(
        A::Help,
        "Keyboard shortcuts",
        S::Outside,
        &[plain(Key::F1)],
        &[symbol(&['?', '/'])],
    ),
    row(
        A::Quit,
        "Quit rs-termix",
        S::Everywhere,
        &[
            with('q').only(S::Outside),
            with_shift('q').only(S::Terminal),
        ],
        &[],
    ),
    row(
        A::MoveTabLeft,
        "Move the tab left",
        S::Tabs,
        &[plain(Key::LeftArrow).alt()],
        &[plain(Key::LeftArrow).alt()],
    )
    .inside(),
    row(
        A::MoveTabRight,
        "Move the tab right",
        S::Tabs,
        &[plain(Key::RightArrow).alt()],
        &[plain(Key::RightArrow).alt()],
    )
    .inside(),
    row(
        A::CloseFocusedTab,
        "Close the tab",
        S::Tabs,
        &[plain(Key::Delete)],
        &[plain(Key::Delete), plain(Key::Backspace)],
    )
    .inside(),
    row(
        A::OpenRow,
        "Open the row",
        S::Lists,
        &[plain(Key::Return)],
        &[plain(Key::Return)],
    )
    .inside(),
    row(
        A::SelectRow,
        "Select the row",
        S::Lists,
        &[chord(Code::Any(&[' ']), Some(false))],
        &[chord(Code::Any(&[' ']), Some(false))],
    )
    .inside(),
    row(
        A::SelectAllRows,
        "Select all rows",
        S::Lists,
        &[with('a')],
        &[with('a')],
    )
    .inside(),
];

/// One key with what was held. `control` is Command on macOS and `meta` its Control
/// key, as Slint reports them; this file is the only place that knows.
#[derive(Clone, Copy, Debug)]
pub(super) struct Press<'a> {
    pub(super) text: &'a str,
    pub(super) control: bool,
    pub(super) alt: bool,
    pub(super) shift: bool,
    pub(super) meta: bool,
}

/// What Slint reports as held, by what it is on the keyboard.
pub(super) struct Held {
    /// Ctrl, on macOS Command.
    pub(super) primary: bool,
    /// The Control key of macOS.
    pub(super) mac_control: bool,
}
impl Held {
    pub(super) fn of(m: &KeyboardModifiers) -> Self {
        Self {
            primary: m.control,
            mac_control: m.meta,
        }
    }
}

impl<'a> Press<'a> {
    fn of(event: &'a KeyEvent) -> Self {
        let m = &event.modifiers;
        Self {
            text: &event.text,
            control: m.control,
            alt: m.alt,
            shift: m.shift,
            meta: m.meta,
        }
    }
}

fn fits(chord: &Chord, press: &Press) -> bool {
    let mut chars = press.text.chars();
    let (Some(c), None) = (chars.next(), chars.next()) else {
        return false;
    };
    let code = match chord.code {
        Code::Letter(letter) => c.to_ascii_lowercase() == letter,
        Code::Any(symbols) => symbols.contains(&c),
        Code::Named(key) => c == char::from(key),
    };
    code && press.control == chord.primary
        && press.meta == chord.control
        && press.alt == chord.alt
        && chord.shift.is_none_or(|shift| shift == press.shift)
}

impl Row {
    fn chords(&self, mac: bool) -> &'static [Chord] {
        if mac { self.mac } else { self.keys }
    }
    fn matches(&self, press: &Press, place: Place, mac: bool) -> bool {
        self.chords(mac)
            .iter()
            .any(|c| c.only.unwrap_or(self.scope).holds(place) && fits(c, press))
    }
}

/// What this key means at `place`, if anything.
pub(super) fn find(press: &Press, place: Place, mac: bool) -> Option<Action> {
    TABLE
        .iter()
        .find(|row| row.matches(press, place, mac))
        .map(|row| row.action)
}

fn kind(action: Action) -> Option<Kind> {
    TABLE.iter().find(|r| r.action == action).map(|r| r.kind)
}

fn name(chord: &Chord, mac: bool) -> String {
    let key = match chord.code {
        Code::Letter(c) => c.to_uppercase().to_string(),
        Code::Any(symbols) => match symbols[0] {
            ' ' => "Space".into(),
            c => c.to_string(),
        },
        Code::Named(key) => {
            let names = [
                (Key::F1, "F1"),
                (Key::F6, "F6"),
                (Key::F8, "F8"),
                (Key::F10, "F10"),
                (Key::Tab, "Tab"),
                (Key::Backtab, "Tab"),
                (Key::Insert, "Insert"),
                (Key::PageUp, "PageUp"),
                (Key::PageDown, "PageDown"),
                (Key::Home, "Home"),
                (Key::End, "End"),
                (Key::Menu, "Menu"),
                (Key::LeftArrow, "Left"),
                (Key::RightArrow, "Right"),
                (Key::Delete, "Delete"),
                (Key::Backspace, "Backspace"),
                (Key::Return, "Enter"),
            ];
            let found = names.into_iter().find(|(k, _)| *k == key);
            found.map_or("", |(_, name)| name).into()
        }
    };
    let mut parts = vec![];
    if chord.primary {
        parts.push(if mac { "Cmd" } else { "Ctrl" });
    }
    if chord.control {
        parts.push("Control");
    }
    if chord.alt {
        parts.push(if mac { "Option" } else { "Alt" });
    }
    let back_tab = matches!(chord.code, Code::Named(Key::Backtab));
    if chord.shift == Some(true) || back_tab {
        parts.push("Shift");
    }
    parts.push(&key);
    parts.join("+")
}

/// The keys of an action as text, such as "Ctrl+Shift+L". Empty if it has none here.
pub(super) fn label(action: Action, mac: bool) -> String {
    let row = TABLE
        .iter()
        .find(|r| r.action == action && r.kind != Kind::Later);
    row.and_then(|r| r.chords(mac).first())
        .map_or_else(String::new, |c| name(c, mac))
}

/// The rows of the sheet that Help shows.
pub(super) fn help(mac: bool) -> Vec<(String, String)> {
    TABLE
        .iter()
        .filter(|r| r.kind != Kind::Later && !r.chords(mac).is_empty())
        .filter(|r| !matches!(r.action, Action::GoTab(2..)))
        .map(|r| {
            let place = match r.scope {
                Scope::Terminal => " (terminal)",
                Scope::Tabs => " (tab strip)",
                Scope::Lists => " (lists)",
                Scope::Outside | Scope::Page => " (not in a terminal)",
                Scope::Everywhere => "",
            };
            let mut keys: Vec<_> = r.chords(mac).iter().map(|c| name(c, mac)).collect();
            keys.dedup();
            let (text, keys) = match r.action {
                Action::GoTab(_) => ("Tab 1 to 9".to_owned(), "Cmd+1 to 9".to_owned()),
                _ => (format!("{}{place}", r.text), keys.join(" or ")),
            };
            (text, keys)
        })
        .collect()
}

pub(super) const MAC: bool = cfg!(target_os = "macos");

/// Ctrl+Q, which a remote program may need: in a terminal it takes Shift as well. On macOS
/// the menu of the application has Cmd+Q. The window system's hook asks, so that it
/// also works while nothing has the focus.
pub(super) fn quits(key: &str, modifiers: ModifiersState, terminal: bool) -> bool {
    let press = Press {
        text: key,
        control: modifiers.control_key(),
        alt: modifiers.alt_key(),
        shift: modifiers.shift_key(),
        meta: modifiers.super_key(),
    };
    let place = if terminal {
        Place::Terminal
    } else {
        Place::Field
    };
    find(&press, place, MAC) == Some(Action::Quit)
}

// The areas of the window, in the order of Tab.
const RAIL: i32 = 0;
const WORKSPACE: i32 = 3;
const MESSAGE: i32 = 6;
const AREAS: i32 = 7;
/// Asked before and after everything else has seen the key.
const FIRST: i32 = -1;
const LAST: i32 = -2;

impl Client {
    pub(super) fn install_keys(&self, ui: &MainWindow) {
        let shell = ui.global::<ShellUi>();
        let client = self.clone();
        shell.on_shortcut(move |event, area| {
            let Some(window) = client.ui.upgrade() else {
                return false;
            };
            client.shortcut(&window, &Press::of(&event), area)
        });
        let window = ui.as_weak();
        // Tab from the entry that has the focus. Not a key event: the chord that
        // asked for it may still be held.
        shell.on_step(move || {
            if let Some(ui) = window.upgrade() {
                WindowInner::from_pub(ui.window()).focus_next_item();
            }
        });
        let client = self.clone();
        shell.on_open_pane(move || {
            if let Some(ui) = client.ui.upgrade() {
                client.enter_pane(&ui);
            }
        });
        shell.set_help(rows(
            help(MAC)
                .into_iter()
                .map(|(text, keys)| HelpRow {
                    text: text.into(),
                    keys: keys.into(),
                })
                .collect(),
        ));
        ui.global::<TerminalUi>().set_leave_hint(
            format!("{} leaves the terminal", label(Action::LeaveTerminal, MAC)).into(),
        );
    }

    /// Focus the first useful control of the pane in use.
    pub(super) fn enter_pane(&self, ui: &MainWindow) {
        // An open question keeps the focus, and takes it back from what closed.
        if ui.get_pane_asks() {
            return;
        }
        let index = ui.get_focused_pane().max(0);
        let Some(pane) = ui.get_panes().row_data(index as usize) else {
            return;
        };
        if pane.page == "terminal" {
            ui.invoke_focus_terminal(index);
        } else {
            ui.invoke_leave_terminals();
            ui.global::<ShellUi>()
                .set_enter(format!("pane:{}", pane.id).into());
        }
    }

    fn enter_area(&self, ui: &MainWindow, area: i32) {
        match area {
            WORKSPACE => self.enter_pane(ui),
            MESSAGE => ui.invoke_focus_message(),
            _ => ui
                .global::<ShellUi>()
                .set_enter(format!("area:{area}").into()),
        }
    }

    /// Go to the next area that is there. `from` is -1 outside all of them.
    pub(super) fn step_area(&self, ui: &MainWindow, from: i32, back: bool) {
        let from = if from < 0 && back { RAIL } else { from };
        let step = if back { -1 } else { 1 };
        for count in 1..=AREAS {
            let area = (from + step * count).rem_euclid(AREAS);
            if ui.invoke_area_present(area) {
                self.enter_area(ui, area);
                return;
            }
        }
    }

    /// From a terminal to Cancel of the paste that shows, else to the action of
    /// its banner, else to its header.
    fn leave_terminal(&self, ui: &MainWindow) {
        let index = ui.get_terminal_focus_index();
        let pane = ui.get_panes().row_data(index.max(0) as usize);
        let Some(pane) = pane else {
            return self.step_area(ui, WORKSPACE, false);
        };
        let acts = !pane.notice.is_empty()
            && !(pane.notice_action.is_empty() && pane.notice_fix.is_empty());
        let terminal = ui.global::<TerminalUi>();
        let pasting = terminal.invoke_paste_percent(pane.id.clone(), 0) >= 0;
        let part = if pasting {
            "paste"
        } else if acts {
            "banner"
        } else {
            "header"
        };
        ui.global::<ShellUi>()
            .set_enter(format!("{part}:{}", pane.id).into());
    }

    fn shortcut(&self, ui: &MainWindow, press: &Press, area: i32) -> bool {
        // A pane that was removed with the focus in it cannot say so.
        let terminal = ui.get_terminal_focused()
            && ui
                .get_panes()
                .row_data(ui.get_terminal_focus_index() as usize)
                .is_some_and(|p| p.page == "terminal");
        let place = match area {
            _ if terminal => Place::Terminal,
            // Fields keep the keys of a page, so those are asked for last.
            LAST => Place::Page,
            _ => Place::Field,
        };
        let action = find(press, place, MAC).filter(|a| kind(*a) == Some(Kind::App));
        // A dialog has its own keys. Only the palette's chord closes the palette.
        if ui.invoke_dialog_shown() || self.dialog_open(ui) {
            if area == FIRST && ui.get_palette_open() && action == Some(Action::Palette) {
                self.close_palette(ui);
                return true;
            }
            return false;
        }
        // With nothing open, Escape in a terminal is the program's alone.
        if press.text.starts_with(char::from(Key::Escape)) {
            return area >= 0 && ui.invoke_escape(area);
        }
        let Some(action) = action else {
            return false;
        };
        let areas = matches!(
            action,
            Action::LeaveTerminal | Action::NextArea | Action::PreviousArea
        );
        // The area that holds the focus takes these; it knows where it is.
        if areas != (area != FIRST) {
            // A key of a page is left over only after everything else.
            if !(area == LAST && action == Action::Search) {
                return false;
            }
        }
        match action {
            Action::LeaveTerminal if terminal => self.leave_terminal(ui),
            Action::LeaveTerminal | Action::NextArea => self.step_area(ui, area.max(-1), false),
            Action::PreviousArea => self.step_area(ui, area.max(-1), true),
            _ => return self.run_key(ui, action),
        }
        true
    }

    /// False if there is nothing to do, so the key goes on.
    fn run_key(&self, ui: &MainWindow, action: Action) -> bool {
        let tabs = || {
            let mut ids = vec!["dashboard".to_owned()];
            ids.extend(ui.get_workspace_tabs().iter().map(|t| t.id.to_string()));
            ids
        };
        let current = ui
            .get_panes()
            .row_data(ui.get_focused_pane().max(0) as usize)
            .map(|p| p.id.to_string())
            .unwrap_or_default();
        let open = |id: &str| {
            self.workspace_action(ui, "workspace-select", id);
            self.enter_pane(ui);
        };
        let terminal = ui.get_terminal_focus_index().to_string();
        match action {
            Action::Message => {
                if ui.get_toasts().row_count() == 0 {
                    return false;
                }
                ui.invoke_focus_message();
            }
            Action::Palette | Action::NewTab => self.open_palette(ui),
            Action::CloseTab => {
                if current != "dashboard" {
                    self.workspace_action(ui, "tab-close", &current);
                }
            }
            Action::NextTab | Action::PreviousTab => {
                let ids = tabs();
                let at = ids.iter().position(|id| *id == current).unwrap_or(0);
                let step = if action == Action::NextTab {
                    1
                } else {
                    ids.len() - 1
                };
                open(&ids[(at + step) % ids.len()]);
            }
            Action::GoTab(n) => {
                let ids = tabs();
                let Some(id) = ids.get(usize::from(n) - 1) else {
                    return true;
                };
                open(id);
            }
            Action::SplitRight => self.workspace_action(ui, "tab-split-right", &current),
            Action::SplitDown => self.workspace_action(ui, "tab-split-down", &current),
            Action::NextPane => {
                let count = ui.get_panes().row_count() as i32;
                if count > 1 {
                    let next = (ui.get_focused_pane() + 1) % count;
                    ui.set_focused_pane(next);
                    self.enter_pane(ui);
                }
            }
            Action::Copy => self.session_action(ui, "copy-terminal", &terminal),
            Action::Paste => self.session_action(ui, "paste-terminal", &terminal),
            Action::SelectAll => {
                self.terminal_action(ui, "terminal-select-all", &terminal);
            }
            Action::Find => {
                self.terminal_action(ui, "terminal-find", &terminal);
            }
            Action::Larger => {
                self.terminal_action(ui, "terminal-larger", "");
            }
            Action::Smaller => {
                self.terminal_action(ui, "terminal-smaller", "");
            }
            Action::ResetSize => {
                self.terminal_action(ui, "terminal-size-reset", "");
            }
            Action::ScrollPageUp
            | Action::ScrollPageDown
            | Action::ScrollTop
            | Action::ScrollBottom => return self.scroll_terminal(ui, action),
            Action::SidePanel => {
                ui.set_sidebar_open(!ui.get_sidebar_open());
                self.action(ui, "account-settings", "");
            }
            Action::Search => ui.invoke_search_hosts(),
            Action::Help => ui.set_help_open(true),
            _ => return false,
        }
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// What the keys of a layout print without and with Shift.
    const US: &str = "`~1!2@3#4$5%6^7&8*9(0)-_=+qQwWeErRtTyYuUiIoOpP[{]}\\|aAsSdDfFgGhHjJkKlL;:'\"zZxXcCvVbBnNmM,<.>/?";
    const GERMAN: &str = "^°1!2\"3§4$5%6&7/8(9)0=ß?´`qQwWeErRtTzZuUiIoOpPüÜ+*#'aAsSdDfFgGhHjJkKlLöÖäÄ<>yYxXcCvVbBnNmM,;.:-_";

    fn presses(layout: &str) -> Vec<(String, bool)> {
        let chars: Vec<char> = layout.chars().collect();
        assert_eq!(chars.len() % 2, 0);
        let mut keys: Vec<(String, bool)> = chars
            .chunks(2)
            .flat_map(|pair| [(pair[0].to_string(), false), (pair[1].to_string(), true)])
            .collect();
        let named = [
            Key::Tab,
            Key::Backtab,
            Key::Return,
            Key::Escape,
            Key::Backspace,
            Key::Delete,
            Key::Insert,
            Key::Home,
            Key::End,
            Key::PageUp,
            Key::PageDown,
            Key::LeftArrow,
            Key::RightArrow,
            Key::UpArrow,
            Key::DownArrow,
            Key::Menu,
            Key::F1,
            Key::F6,
            Key::F8,
            Key::F10,
        ];
        for key in named {
            for shift in [false, true] {
                keys.push((char::from(key).to_string(), shift));
            }
        }
        keys.push((" ".into(), false));
        keys
    }

    #[test]
    fn no_two_chords_collide_on_a_us_or_a_german_layout() {
        let places = [
            Place::Terminal,
            Place::Field,
            Place::Page,
            Place::Tabs,
            Place::Lists,
        ];
        for layout in [US, GERMAN] {
            for (text, shift) in presses(layout) {
                for held in 0..8 {
                    let press = Press {
                        text: &text,
                        shift,
                        control: held & 1 != 0,
                        alt: held & 2 != 0,
                        meta: held & 4 != 0,
                    };
                    for (place, mac) in places.iter().flat_map(|p| [(*p, false), (*p, true)]) {
                        let found: Vec<_> = TABLE
                            .iter()
                            .filter(|r| r.matches(&press, place, mac))
                            .map(|r| r.action)
                            .collect();
                        assert!(found.len() <= 1, "{press:?} {place:?} {mac}: {found:?}");
                        // AltGr types characters, and Alt alone belongs to the program.
                        if press.alt && place != Place::Tabs {
                            assert!(found.is_empty(), "{press:?}: {found:?}");
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn a_terminal_keeps_what_the_table_does_not_name() {
        let key = |key: Key| char::from(key).to_string();
        let none = |text: &str, control, shift| {
            let press = Press {
                text,
                control,
                shift,
                alt: false,
                meta: false,
            };
            let found = find(&press, Place::Terminal, false);
            assert!(
                found.is_none_or(|a| kind(a) != Some(Kind::App)),
                "{press:?}: {found:?}"
            );
        };
        for letter in "abcdefghijklmnopqrstuvwxyz".chars() {
            none(&letter.to_string(), true, false);
            none(&letter.to_string(), false, false);
        }
        for named in [Key::Escape, Key::Tab, Key::F1, Key::F6, Key::F8, Key::F10] {
            none(&key(named), false, false);
        }
        none(&key(Key::Backtab), false, true);
        none(&key(Key::PageUp), false, false);
        none("_", true, true);
        none("/", false, false);
    }

    #[test]
    fn the_keys_read_as_each_platform_names_them() {
        assert_eq!(label(Action::LeaveTerminal, false), "Ctrl+Shift+L");
        assert_eq!(label(Action::LeaveTerminal, true), "Cmd+Shift+L");
        assert_eq!(label(Action::Palette, false), "Ctrl+Shift+K");
        assert_eq!(label(Action::Find, false), "Ctrl+Shift+F");
        let sheet = help(false);
        assert!(
            sheet
                .iter()
                .any(|(_, keys)| keys == "Ctrl+Shift+K or Ctrl+K")
        );
        assert!(sheet.iter().all(|(_, keys)| !keys.is_empty()));
    }

    /// Chords of the whole window or of a terminal are matched here only. A
    /// component may keep keys of its own, which are listed with the reason.
    #[test]
    fn no_other_file_matches_ctrl_or_command() {
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
        let allowed = [
            // Ctrl+Enter on a host of the palette, inside the palette.
            "command_palette.slint",
            // Cut, Paste and Find inside the file list, Save inside the editor.
            "files.slint",
        ];
        let mut files = vec![];
        for folder in ["ui", "src/desktop", "src/desktop/network"] {
            for entry in std::fs::read_dir(root.join(folder)).unwrap() {
                files.push(entry.unwrap().path());
            }
        }
        for path in files {
            let name = path.file_name().unwrap().to_string_lossy().into_owned();
            let source = name.ends_with(".slint") || name.ends_with(".rs");
            if !source || name == "keys.rs" || allowed.contains(&name.as_str()) {
                continue;
            }
            let text = std::fs::read_to_string(&path).unwrap();
            for held in ["modifiers.control", "modifiers.meta", "m.control", "m.meta"] {
                assert!(!text.contains(held), "{name} matches {held}");
            }
        }
    }
}
