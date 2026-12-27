//! The keyboard rules in the one window test: what Escape does, the way out of a
//! terminal and from area to area, the palette and the shortcut sheet.
use super::{notice::Notice as _, sessions::SENT, ssh_tests::Stage, tests::paint_at, *};
use crate::ssh::testing::{Account, Server, USER};
use i_slint_backend_testing::{AccessibleRole, ElementHandle};
use slint::{
    Model,
    platform::{Key, WindowEvent},
};

/// Run what changed, as the event loop would between two keys.
fn settle() {
    for _ in 0..3 {
        slint::platform::update_timers_and_animations();
    }
}

pub(super) fn press(stage: &Stage<'_>, key: impl Into<slint::SharedString>) {
    stage.press(key);
    settle();
}

pub(super) fn chord(stage: &Stage<'_>, held: &[Key], key: impl Into<slint::SharedString>) {
    let window = stage.ui.window();
    for key in held {
        window.dispatch_event(WindowEvent::KeyPressed {
            text: (*key).into(),
        });
    }
    stage.press(key);
    for key in held {
        window.dispatch_event(WindowEvent::KeyReleased {
            text: (*key).into(),
        });
    }
    settle();
}

pub(super) const BOTH: &[Key] = &[Key::Control, Key::Shift];

fn sent() -> Vec<u8> {
    SENT.with_borrow_mut(std::mem::take)
}

fn dismiss(stage: &Stage<'_>) {
    for toast in stage.ui.get_toasts().iter().collect::<Vec<_>>() {
        stage.ui.invoke_toast_dismissed(toast.id);
    }
}

fn titles(stage: &Stage<'_>) -> Vec<String> {
    let rows = stage.ui.global::<PaletteUi>().get_rows();
    rows.iter()
        .filter(|r| r.header.is_empty())
        .map(|r| r.title.to_string())
        .collect()
}

pub(super) async fn keyboard(stage: &Stage<'_>) {
    let (window, ui) = (stage.window, stage.ui);
    let server = Server::start(Account::password("synthetic-2")).await;
    paint_at(window, "keys-before", 1280, 800);
    ui.set_quick_address("127.0.0.1".into());
    ui.set_quick_user(USER.into());
    ui.set_quick_port(server.port().to_string().into());
    stage.act("quick-connect", "");
    let prompt = stage.asked("host-key", "keys-host-key").await;
    stage.act("ssh-trust", &prompt);
    stage.asked("password", "keys-password").await;
    stage.write("synthetic-2");
    stage.press(Key::Return);
    stage.status("SSH").await;
    paint_at(window, "keys-terminal", 1280, 800);
    settle();
    dismiss(stage);
    assert!(ui.get_terminal_focused());

    // With nothing open, Escape and the keys of the program are the program's alone.
    sent();
    press(stage, Key::Escape);
    press(stage, Key::F6);
    chord(stage, &[Key::Control], "k");
    press(stage, Key::Tab);
    assert_eq!(sent(), b"\x1b\x1b[17~\x0b\t");
    assert!(ui.get_terminal_focused() && !ui.get_palette_open());

    // With something open, Escape closes it and is not sent.
    chord(stage, BOTH, "K");
    assert!(ui.get_palette_open());
    paint_at(window, "palette-empty", 1280, 800);
    press(stage, Key::Escape);
    assert!(!ui.get_palette_open());
    ui.set_layout_open(true);
    paint_at(window, "keys-layouts", 1280, 800);
    press(stage, Key::Escape);
    assert!(!ui.get_layout_open());
    ui.set_ai_open(true);
    paint_at(window, "keys-drawer", 760, 520);
    settle();
    press(stage, Key::Escape);
    assert!(!ui.get_ai_open());
    assert_eq!(sent(), b"");
    paint_at(window, "keys-terminal", 1280, 800);
    settle();
    assert!(ui.get_terminal_focused());

    // With a terminal in use its menu's commands are actions, and they run.
    let find = |text: &str| {
        chord(stage, BOTH, "K");
        stage.write(text);
        settle();
        titles(stage)
    };
    let terminal = ui.global::<TerminalUi>();
    let copies = terminal.get_copy_on_select();
    for flipped in [!copies, copies] {
        assert_eq!(find("copy on select")[0], "Copy on select");
        press(stage, Key::Return);
        assert_eq!(terminal.get_copy_on_select(), flipped);
        assert!(ui.get_terminal_focused());
    }
    let found = find("scrollback");
    assert!(found[0].starts_with("Scrollback: "), "{found:?}");
    assert_eq!(found[1], "Clear scrollback");
    press(stage, Key::Escape);
    // The search bar takes the focus and keeps it.
    // The bar is made when the window is laid out.
    let show = || {
        paint_at(window, "keys-terminal", 1280, 800);
        settle();
        paint_at(window, "keys-terminal", 1280, 800);
    };
    assert_eq!(find("find…")[0], "Find…");
    press(stage, Key::Return);
    show();
    assert_eq!(terminal.get_find_id(), stage.pane().id);
    assert!(!ui.get_terminal_focused());
    press(stage, Key::Escape);
    show();
    assert!(terminal.get_find_id().is_empty() && ui.get_terminal_focused());
    assert_eq!(sent(), b"");

    // "Go to message" from the palette ends on the message, not on the pane.
    dismiss(stage);
    ui.failed("Could not save diagnostics.".into());
    chord(stage, BOTH, "K");
    stage.write("Go to message");
    settle();
    assert_eq!(titles(stage)[0], "Go to message");
    press(stage, Key::Return);
    paint_at(window, "keys-terminal", 1280, 800);
    settle();
    assert!(!ui.get_terminal_focused());
    press(stage, Key::Escape);
    assert_eq!(ui.get_toasts().row_count(), 0);
    paint_at(window, "keys-terminal", 1280, 800);
    assert!(ui.get_terminal_focused());
    assert_eq!(sent(), b"");

    // One chord leaves the terminal, with one tab and one pane to its header,
    // whose first button copies the screen.
    dismiss(stage);
    ui.set_status("".into());
    chord(stage, BOTH, "L");
    assert!(!ui.get_terminal_focused());
    paint_at(window, "keys-header", 1280, 800);
    press(stage, Key::Return);
    stage
        .until(|| ui.get_status() == "Copied the visible screen")
        .await;
    paint_at(window, "keys-terminal", 1280, 800);
    settle();
    assert!(ui.get_terminal_focused());
    // And on: to the status bar, and round to the rail.
    dismiss(stage);
    chord(stage, BOTH, "L");
    paint_at(window, "keys-header", 1280, 800);
    chord(stage, BOTH, "L");
    paint_at(window, "keys-status", 1280, 800);
    chord(stage, BOTH, "L");
    paint_at(window, "keys-rail", 1280, 800);
    assert_eq!(sent(), b"");

    // Tab goes from the rail to the fields of the side panel.
    press(stage, Key::Tab);
    for _ in 0..4 {
        if !ui.get_search().is_empty() {
            break;
        }
        stage.write("q");
        press(stage, Key::Tab);
    }
    assert!(
        !ui.get_search().is_empty(),
        "the side panel follows the rail"
    );
    ui.set_search("".into());

    // From the terminal to the rail again, and by arrows to a page. Opening it
    // focuses it.
    let id = stage.pane_of_sessions();
    stage.client.workspace_action(ui, "workspace-select", &id);
    paint_at(window, "keys-terminal", 1280, 800);
    settle();
    dismiss(stage);
    assert!(ui.get_terminal_focused());
    chord(stage, BOTH, "L");
    chord(stage, BOTH, "L");
    chord(stage, BOTH, "L");
    for _ in 0..7 {
        press(stage, Key::DownArrow);
    }
    press(stage, Key::Return);
    assert_eq!(ui.get_view(), "mcp");
    paint_at(window, "keys-page", 1280, 800);
    // A page's copy goes the terminal's way to the clipboard.
    ui.set_status("".into());
    ui.set_mcp_command("synthetic-mcp".into());
    stage.act("copy-mcp", "");
    stage
        .until(|| ui.get_status() == "Copied to clipboard")
        .await;
    let held = term::clipboard::FAKE.lock().unwrap()[0].clone();
    assert_eq!(held, "synthetic-mcp");
    ui.set_status("".into());

    // Reconnect in the banner of a lost session, by keyboard alone.
    stage.client.workspace_action(ui, "workspace-select", &id);
    paint_at(window, "keys-terminal", 1280, 800);
    settle();
    assert!(ui.get_terminal_focused());
    server.drop_connections();
    stage.status("Reconnecting…").await;
    dismiss(stage);
    paint_at(window, "keys-lost", 1280, 800);
    sent();
    chord(stage, BOTH, "L");
    assert!(!ui.get_terminal_focused());
    paint_at(window, "keys-banner", 1280, 800);
    press(stage, Key::Return);
    assert_eq!(sent(), b"\r");
    assert!(ui.get_terminal_focused(), "the banner hands the focus back");
    stage.status("SSH").await;

    // Tabs by keyboard.
    chord(stage, &[Key::Control], Key::Tab);
    assert_ne!(ui.get_view(), "terminal");
    chord(stage, BOTH, Key::Backtab);
    assert_eq!(ui.get_view(), "terminal");

    // The palette: a destination offers Quick Connect, Enter runs the row in use.
    chord(stage, BOTH, "K");
    stage.write("demo@web-9.invalid:2200");
    settle();
    assert_eq!(titles(stage)[0], "Connect to demo@web-9.invalid:2200");
    ui.global::<PaletteUi>()
        .invoke_action("".into(), "query".into(), "".into());
    stage.write("mcp");
    settle();
    assert_eq!(titles(stage)[0], "MCP");
    paint_at(window, "palette-search", 1280, 800);
    paint_at(window, "palette-search", 760, 520);
    press(stage, Key::Return);
    assert!(!ui.get_palette_open());
    assert_eq!(ui.get_view(), "mcp");
    // Without a terminal pane there are no terminal commands.
    chord(stage, BOTH, "K");
    for text in ["scrollback", "terminal text", "select all"] {
        ui.global::<PaletteUi>()
            .invoke_action("".into(), "query".into(), text.into());
        assert!(titles(stage).is_empty(), "{text}");
    }
    press(stage, Key::Escape);

    // Scripts with no host chosen, as the rail opens it: the pane holds the
    // focus, and what it says is neither a success nor a failure.
    ui.set_selected_host("".into());
    stage.act("scripts", "");
    ui.global::<ShellUi>().invoke_open_pane();
    paint_at(window, "keys-scripts", 1280, 800);
    settle();
    assert_eq!(ui.get_script_target(), "");
    let said = ui.get_toasts().row_data(0).unwrap();
    assert_eq!(
        (said.text.as_str(), said.tone),
        ("Select a saved host, then open Scripts.", Tone::Info)
    );
    chord(stage, BOTH, "K");
    assert!(ui.get_palette_open());
    press(stage, Key::Escape);
    dismiss(stage);

    // Outside a terminal Ctrl+K opens it too, and F1 the shortcuts.
    paint_at(window, "keys-page", 1280, 800);
    chord(stage, &[Key::Control], "k");
    assert!(ui.get_palette_open());
    press(stage, Key::Escape);
    press(stage, Key::F1);
    assert!(ui.get_help_open());
    paint_at(window, "shortcuts", 1280, 800);
    paint_at(window, "shortcuts", 760, 520);
    press(stage, Key::Escape);
    assert!(!ui.get_help_open());

    // On a page "/" goes to the search, and a chord to the newest message.
    ui.set_sidebar_open(false);
    ui.set_search("".into());
    paint_at(window, "keys-page", 1280, 800);
    chord(stage, BOTH, "L");
    chord(stage, BOTH, "L");
    paint_at(window, "keys-page", 1280, 800);
    press(stage, "/");
    assert!(ui.get_sidebar_open());
    paint_at(window, "keys-search", 1280, 800);
    stage.write("zz");
    assert_eq!(ui.get_search(), "zz");
    ui.set_search("".into());
    ui.failed("Could not save diagnostics.".into());
    paint_at(window, "keys-message", 1280, 800);
    chord(stage, BOTH, "M");
    press(stage, Key::Escape);
    assert_eq!(ui.get_toasts().row_count(), 0);

    reopened(stage);
    large_paste(stage).await;

    let id = stage.pane_of_sessions();
    stage.client.workspace_action(ui, "tab-close", &id);
    stage.client.workspace_action(ui, "tab-close-confirm", "");
    dismiss(stage);
}

/// A window that comes back from the tray without getting the focus, which no
/// event of the window system then says, shows its terminal again.
fn reopened(stage: &Stage<'_>) {
    let (window, ui, client) = (stage.window, stage.ui, stage.client);
    let id = stage.pane_of_sessions();
    client.workspace_action(ui, "workspace-select", &id);
    paint_at(window, "keys-terminal", 1280, 800);
    stage.settle();
    let run = || {
        client.settle_terminals();
        while let Ok(event) = stage.events.try_recv() {
            event();
        }
    };
    let rows = || client.terminal_rows.borrow()[&id].lines.row_count();
    assert!(rows() > 0);
    client.hide_window(ui);
    // Output while hidden is what tells the terminal, which frees its rows.
    client.print_terminal(&id, b"away");
    run();
    run();
    assert_eq!(rows(), 0);
    client.open_window(ui);
    run();
    assert!(rows() > 0, "the reopened terminal is blank");
}

/// A large paste that the far end does not take: the leave chord reaches Cancel,
/// nothing for the program falls into the paste, and what is typed afterwards
/// arrives behind the text already queued.
async fn large_paste(stage: &Stage<'_>) {
    let (window, ui) = (stage.window, stage.ui);
    let id = stage.pane_of_sessions();
    stage.client.workspace_action(ui, "workspace-select", &id);
    paint_at(window, "keys-terminal", 1280, 800);
    settle();
    dismiss(stage);
    assert!(ui.get_terminal_focused());
    let (_open, mut far, reply) = stage.client.stall_terminal(&id);
    let terminal = ui.global::<TerminalUi>();
    let percent = || terminal.invoke_paste_percent(id.as_str().into(), 0);
    stage
        .client
        .paste_text(ui, &id, "a".repeat(3 * 1024 * 1024));
    stage.until(|| percent() >= 0).await;
    // Room in the queue, which a focus event must not use during the paste.
    let mut read = far.try_recv().unwrap();
    read.extend(far.try_recv().unwrap());
    reply(b"\x1b[O".to_vec());
    // The paste fills the room again, so that only what waits for it can send.
    stage.pause().await;
    paint_at(window, "keys-paste", 1280, 800);
    chord(stage, BOTH, "L");
    assert!(!ui.get_terminal_focused());
    paint_at(window, "keys-paste", 1280, 800);
    sent();
    press(stage, Key::Return);
    assert_eq!(sent(), b"", "Return pressed Cancel");
    assert!(ui.get_terminal_focused(), "Cancel hands the focus back");
    stage.until(|| percent() < 0).await;
    // The queue is still full.
    stage.pause().await;
    stage.settle();
    dismiss(stage);
    chord(stage, &[Key::Control], "c");
    assert_eq!(ui.get_toasts().row_count(), 0, "the key was not taken");
    let got = std::cell::RefCell::new(read);
    let far = std::cell::RefCell::new(far);
    stage
        .until(|| {
            while let Ok(piece) = far.borrow_mut().try_recv() {
                got.borrow_mut().extend(piece);
            }
            got.borrow().ends_with(&[3])
        })
        .await;
    let got = got.into_inner();
    let (key, text) = got.split_last().unwrap();
    // 256 pieces were queued, and two more that waited for the room of the two.
    assert_eq!((*key, text.len()), (3, 258 * 1024));
    assert!(text.iter().all(|byte| *byte == b'a'));
    // Once all of it is taken, keys go directly again.
    stage.pause().await;
    stage.settle();
    stage.write("z");
    reply(b"\x1b[I".to_vec());
    for expected in [&b"z"[..], b"\x1b[I"] {
        let next = far.borrow_mut().try_recv().ok();
        assert_eq!(next.as_deref(), Some(expected));
    }
    sent();

    // What a screen reader finds on the focused terminal, and cannot write to.
    let pane = stage.pane();
    let name = format!("{}, {}", pane.title, pane.status);
    let fields: Vec<_> = ElementHandle::find_by_accessible_label(ui, &name)
        .filter(|e| e.accessible_role() == Some(AccessibleRole::TextInput))
        .collect();
    assert_eq!(fields.len(), 1, "no field is named {name}");
    let hint = terminal.get_leave_hint();
    assert!(hint.contains("Shift+L"));
    assert_eq!(fields[0].accessible_description(), Some(hint));
    fields[0].set_accessible_value("typed by a screen reader");
    stage.settle();
    assert_eq!(sent(), b"");
    assert!(far.borrow_mut().try_recv().is_err());
}

impl Stage<'_> {
    /// The tab of the last session.
    fn pane_of_sessions(&self) -> String {
        let rows = self.ui.get_sessions();
        let last = rows.iter().last().expect("a session");
        last.id.to_string()
    }
}
