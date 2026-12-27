//! The terminal cases of the one window test, on the
//! shared [`Stage`], and the helpers that read the terminal pane.
use super::{
    ssh_tests::Stage,
    term::{
        OPENED,
        clipboard::{FAKE, Target},
    },
    tests::paint_at,
    *,
};
use crate::ssh::{
    SshError,
    testing::{Lab, Server, USER},
};
use slint::{
    Model,
    platform::{Key, WindowEvent},
};
use std::time::Duration;

impl Stage<'_> {
    pub(super) fn screen_size(&self) -> (u16, u16) {
        let id = self.pane().id;
        let tabs = self.client.sessions.borrow();
        let tab = tabs.iter().find(|t| t.id == id.as_str());
        tab.unwrap().grid
    }
    pub(super) fn pane(&self) -> PaneInfo {
        self.ui
            .get_panes()
            .iter()
            .find(|p| p.page == "terminal")
            .unwrap_or_default()
    }
    pub(super) async fn status(&self, status: &str) {
        self.until(|| self.pane().status == status).await;
    }
}

pub(super) async fn editor_and_terminal(stage: &Stage<'_>, server: &Server, lab: &Lab) -> String {
    let ui = stage.ui;
    stage.act("new-host", "");
    // The first thing to enter has the focus.
    stage.paint("editor-new");
    stage.write("h");
    assert_eq!(ui.get_edit_address(), "h");
    assert_eq!(ui.get_edit_auth(), 2);
    assert!(!ui.get_edit_remember() && !ui.get_edit_loading());
    for (choice, name) in ["editor-key", "editor-password", "editor-ask"]
        .iter()
        .enumerate()
    {
        ui.set_edit_auth(choice as i32);
        stage.paint(name);
    }
    ui.set_edit_name("Loopback".into());
    ui.set_edit_address("127.0.0.1".into());
    ui.set_edit_port(server.port().to_string().into());
    ui.set_edit_user(USER.into());
    ui.set_edit_auth(1);
    ui.set_edit_password("synthetic-1".into());
    ui.set_edit_remember(true);
    stage.act("save-connect", "");

    // The only question is the new host key. Typing elsewhere cannot answer it.
    stage.until(|| ui.get_ssh_prompt_kind() == "host-key").await;
    assert!(!ui.get_editor_open());
    assert_eq!(ui.get_edit_password(), "");
    let prompt = ui.get_ssh_prompt_id();
    stage.act("ssh-trust", &prompt);
    assert_eq!(ui.get_ssh_prompt_id(), prompt);
    stage.act("ssh-trust", "another-question");
    assert_eq!(stage.pane().status, "Connecting…");
    assert!(stage.pane().live);
    stage.rush().await;
    assert_eq!(ui.get_ssh_prompt_id(), prompt);
    assert!(ui.get_ssh_prompt_notice().contains("ignored"));
    let keys = lab.store.host_keys("127.0.0.1", server.port()).await;
    assert!(keys.unwrap().is_empty());
    let prompt = stage.asked("host-key", "prompt-host-key").await;
    assert!(
        ui.get_ssh_prompt_fingerprint()
            .contains(&server.fingerprint())
    );
    assert!(
        ui.get_ssh_prompt_target()
            .contains(&format!("Terminal  ·  {USER}@127.0.0.1:{}", server.port()))
    );
    assert!(ui.get_ssh_prompt_title().contains("Trust"));
    // Cancel has the focus. Trusting takes a click or a deliberate Tab.
    stage.press(Key::Tab);
    stage.press(Key::Return);
    stage.answered(&prompt).await;
    stage.status("SSH").await;
    assert_eq!(ui.get_ssh_prompt_id(), "");
    stage.paint("terminal-open");
    crisp(stage);
    let host = lab.store.list_hosts().await.unwrap().remove(0);
    let ssh = lab.engine.status(&host.id).await.unwrap();
    assert!(ssh.saved_password);

    // Input reaches the shell, and a lost connection comes back by itself.
    stage.write("marker");
    stage.until(|| stage.screen().contains("marker")).await;
    selection_and_clipboard(stage).await;
    mouse_search_links(stage).await;
    server.drop_connections();
    stage.status("Reconnecting…").await;
    let pane = stage.pane();
    assert!(pane.live && pane.notice.contains("attempt 1"));
    assert_eq!(pane.notice_action, "resume");
    // The banner lies over the screen. The remote program sees no resize.
    let size = |width, height| {
        paint_at(stage.window, "terminal-size", width, height);
        stage.settle();
        stage.screen_size()
    };
    for (width, height) in [(760, 520), (1280, 800)] {
        let shown = size(width, height);
        // 13 px text at scale 1 has a cell of 8 × 17.
        let cells = (
            (ui.invoke_page_width(pane.id.clone()) / 8.0) as u16,
            ((ui.invoke_page_height(pane.id.clone()) - 32.0) / 17.0) as u16,
        );
        assert_eq!(shown, cells);
    }
    stage.paint("terminal-reconnecting");
    stage.status("SSH").await;
    stage
        .until(|| stage.screen().contains("This is a new shell"))
        .await;
    assert_eq!(stage.pane().notice, "");
    assert_eq!(ui.get_ssh_prompt_id(), "");
    host.id
}

fn clipboard_text(target: Target) -> String {
    let fake = FAKE.lock().unwrap_or_else(|e| e.into_inner());
    fake[target as usize].clone()
}

fn set_clipboard(text: &str) {
    FAKE.lock().unwrap_or_else(|e| e.into_inner())[Target::Clipboard as usize] = text.into();
}

/// Sent to the program since the last look.
fn sent() -> Vec<u8> {
    super::sessions::SENT.take()
}

/// Selection with the pointer, copy, the terminal menu, the paste question and
/// the text size, on one terminal that shows "marker".
async fn selection_and_clipboard(stage: &Stage<'_>) {
    let ui = stage.ui;
    let show = || {
        paint_at(stage.window, "terminal-select", 1280, 800);
        stage.settle();
        paint_at(stage.window, "terminal-select", 1280, 800);
    };
    show();
    let pane = stage.pane();
    let index = ui.get_panes().iter().position(|p| p.id == pane.id).unwrap();
    let at = index.to_string();
    // Where a cell is on the window: 8 x 17 at scale 1.
    let left = 1280.0 - ui.invoke_page_width(pane.id.clone());
    let top = 40.0 + 32.0;
    let text = stage.screen();
    let (row, column) = text
        .lines()
        .enumerate()
        .find_map(|(row, line)| Some((row, line.find("marker")?)))
        .unwrap();
    let place = |column: usize, row: usize, right: bool| {
        let x = left + column as f32 * 8.0 + if right { 6.0 } else { 2.0 };
        slint::LogicalPosition::new(x, top + row as f32 * 17.0 + 8.0)
    };
    let button = slint::platform::PointerEventButton::Left;
    let event = |event| ui.window().dispatch_event(event);
    let down = |position| {
        event(WindowEvent::PointerMoved { position });
        event(WindowEvent::PointerPressed { position, button });
    };
    let up = |position| event(WindowEvent::PointerReleased { position, button });

    // A drag selects characters, which become the primary selection.
    down(place(column, row, false));
    event(WindowEvent::PointerMoved {
        position: place(column + 2, row, true),
    });
    up(place(column + 2, row, true));
    stage
        .until(|| clipboard_text(Target::Primary) == "mar")
        .await;
    assert!(ui.get_terminal_focused());
    // Without "Copy on select" the clipboard is left alone until Copy.
    set_clipboard("untouched");
    stage.act("copy-terminal", &at);
    stage
        .until(|| clipboard_text(Target::Clipboard) == "mar")
        .await;
    assert_eq!(ui.get_status(), "Copied to clipboard");

    // Two presses select the word and three the line.
    stage.write(" tail");
    stage.until(|| stage.screen().contains("marker tail")).await;
    let text = stage.screen();
    show();
    tokio::time::sleep(Duration::from_millis(450)).await;
    for _ in 0..2 {
        down(place(column, row, false));
        up(place(column, row, false));
    }
    let line = text.lines().nth(row).unwrap().trim_end().to_owned();
    stage
        .until(|| clipboard_text(Target::Primary) == "marker")
        .await;
    down(place(column, row, false));
    up(place(column, row, false));
    stage
        .until(|| clipboard_text(Target::Primary) == line)
        .await;

    // Typing drops the selection, and Copy takes the screen.
    stage.write("x");
    stage.press(Key::Backspace);
    stage.act("copy-terminal", &at);
    stage
        .until(|| ui.get_status() == "Copied the visible screen")
        .await;
    assert!(clipboard_text(Target::Clipboard).contains("marker"));

    // The menu at the pointer: its sixth entry is "Copy on select".
    let menu = place(column, row, false);
    let right = slint::platform::PointerEventButton::Right;
    event(WindowEvent::PointerMoved { position: menu });
    event(WindowEvent::PointerPressed {
        position: menu,
        button: right,
    });
    event(WindowEvent::PointerReleased {
        position: menu,
        button: right,
    });
    show();
    assert!(!ui.get_terminal_focused());
    paint_at(stage.window, "terminal-menu", 1280, 800);
    stage.press_times(Key::DownArrow, 8);
    stage.press(Key::Return);
    assert!(ui.global::<TerminalUi>().get_copy_on_select());
    show();
    assert!(ui.get_terminal_focused());
    down(place(column, row, false));
    event(WindowEvent::PointerMoved {
        position: place(column + 5, row, true),
    });
    up(place(column + 5, row, true));
    stage
        .until(|| clipboard_text(Target::Clipboard) == "marker")
        .await;

    // The Menu key and Escape give the focus back to the terminal.
    sent();
    stage.press(Key::Menu);
    show();
    assert!(!ui.get_terminal_focused());
    stage.press(Key::Escape);
    show();
    assert!(ui.get_terminal_focused());
    // The header's button keeps the focus after Escape.
    let header = slint::LogicalPosition::new(1280.0 - 26.0, 40.0 + 16.0);
    down(header);
    up(header);
    show();
    stage.press(Key::Escape);
    show();
    assert!(!ui.get_terminal_focused());
    assert_eq!(sent(), b"");
    down(place(column, row, false));
    up(place(column, row, false));
    show();
    assert!(ui.get_terminal_focused());

    // Several lines are asked about, as this shell takes no bracketed paste.
    set_clipboard("echo one\necho two\n");
    stage.act("paste-terminal", &at);
    let ask = ui.global::<TerminalUi>();
    stage.until(|| ask.get_ask_id() == pane.id).await;
    assert_eq!(ask.get_ask_lines(), 2);
    assert_eq!(ask.get_ask_preview().row_count(), 2);
    show();
    // While it asks nothing reaches the program, and Cancel has the focus.
    assert!(!ui.get_terminal_focused());
    stage.paint("terminal-paste-ask");
    show();
    stage.press(Key::Return);
    assert_eq!(ask.get_ask_id(), "");
    show();
    assert!(ui.get_terminal_focused());
    assert_eq!(sent(), b"");
    stage.act("paste-terminal", &at);
    stage.until(|| ask.get_ask_id() == pane.id).await;
    show();
    stage.press(Key::Escape);
    assert_eq!(ask.get_ask_id(), "");
    assert_eq!(sent(), b"");
    stage.act("paste-terminal", &at);
    stage.until(|| ask.get_ask_id() == pane.id).await;
    ask.invoke_paste_answer(true, false);
    assert_eq!(sent(), b"echo one\recho two\r");
    stage.until(|| stage.screen().contains("echo two")).await;
    show();

    // The text size keys change the cell of every terminal.
    let cell = || ui.get_pane_views().row_data(index).unwrap().cell_h;
    let chord = |text: &str| {
        event(WindowEvent::KeyPressed {
            text: Key::Control.into(),
        });
        stage.press(text);
        event(WindowEvent::KeyReleased {
            text: Key::Control.into(),
        });
    };
    chord("=");
    stage
        .until(|| {
            stage.settle();
            cell() == 18
        })
        .await;
    chord("0");
    stage
        .until(|| {
            stage.settle();
            cell() == 17
        })
        .await;
    assert_eq!(sent(), b"");

    // Held above the screen, the selection scrolls into the history.
    for _ in 0..80 {
        chord("j");
    }
    stage
        .until(|| {
            stage.settle();
            ui.get_pane_views().row_data(index).unwrap().history > 20
        })
        .await;
    show();
    down(place(2, 3, false));
    let above = slint::LogicalPosition::new(left + 20.0, 10.0);
    event(WindowEvent::PointerMoved { position: above });
    show();
    stage
        .until(|| {
            slint::platform::update_timers_and_animations();
            paint_at(stage.window, "terminal-select", 1280, 800);
            let view = ui.get_pane_views().row_data(index).unwrap();
            view.offset > 3
        })
        .await;
    up(above);
    ui.global::<TerminalUi>()
        .invoke_action("".into(), "terminal-clear".into(), at.as_str().into());
    stage
        .until(|| {
            stage.settle();
            let view = ui.get_pane_views().row_data(index).unwrap();
            view.history == 0 && view.offset == 0
        })
        .await;
    sent();
}

/// The mouse of a program, the wheel, the search bar, links, the title, the bell
/// and the scrollback question.
async fn mouse_search_links(stage: &Stage<'_>) {
    let (ui, client) = (stage.ui, stage.client);
    let show = || {
        paint_at(stage.window, "terminal-mouse", 1280, 800);
        stage.settle();
        paint_at(stage.window, "terminal-mouse", 1280, 800);
    };
    show();
    let pane = stage.pane();
    let index = ui.get_panes().iter().position(|p| p.id == pane.id).unwrap();
    let at = index.to_string();
    let left = 1280.0 - ui.invoke_page_width(pane.id.clone());
    let place = |column: usize, row: usize| {
        let x = left + column as f32 * 8.0 + 2.0;
        slint::LogicalPosition::new(x, 72.0 + row as f32 * 17.0 + 8.0)
    };
    let event = |event| ui.window().dispatch_event(event);
    let button = |position, button| {
        event(WindowEvent::PointerMoved { position });
        event(WindowEvent::PointerPressed { position, button });
        event(WindowEvent::PointerReleased { position, button });
    };
    let left_button = slint::platform::PointerEventButton::Left;
    let hold = |key: Key| event(WindowEvent::KeyPressed { text: key.into() });
    let release = |key: Key| event(WindowEvent::KeyReleased { text: key.into() });
    let print = |text: &str| {
        client.print_terminal(&pane.id, text.as_bytes());
        stage.settle();
    };
    let wheel = |delta_y| {
        event(WindowEvent::PointerScrolled {
            position: place(2, 1),
            delta_x: 0.0,
            delta_y,
        })
    };
    let ask = ui.global::<TerminalUi>();
    let view = || ui.get_pane_views().row_data(index).unwrap();

    // A program that takes the mouse gets the buttons and the wheel.
    print("\x1b[?1000h\x1b[?1006h");
    sent();
    button(place(2, 1), left_button);
    assert_eq!(sent(), b"\x1b[<0;3;2M\x1b[<0;3;2m");
    button(place(2, 1), slint::platform::PointerEventButton::Right);
    assert_eq!(sent(), b"\x1b[<2;3;2M\x1b[<2;3;2m");
    wheel(60.0);
    assert_eq!(sent(), b"\x1b[<64;3;2M");
    // Two buttons at once: each is released on its own.
    let press = |position, button| event(WindowEvent::PointerPressed { position, button });
    let lift = |position, button| event(WindowEvent::PointerReleased { position, button });
    let right_button = slint::platform::PointerEventButton::Right;
    press(place(2, 1), left_button);
    press(place(2, 1), right_button);
    lift(place(2, 1), left_button);
    lift(place(2, 1), right_button);
    assert_eq!(sent(), b"\x1b[<0;3;2M\x1b[<2;3;2M\x1b[<0;3;2m\x1b[<2;3;2m");
    // Shift starts a selection of its own each time, and extends none.
    print("\x1b[2J\x1b[Halpha bravo\r\ncharlie delta");
    let drag = |row: usize| {
        press(place(0, row), left_button);
        event(WindowEvent::PointerMoved {
            position: place(4, row),
        });
        lift(place(4, row), left_button);
    };
    hold(Key::Shift);
    drag(0);
    stage
        .until(|| clipboard_text(Target::Primary) == "alph")
        .await;
    drag(1);
    stage
        .until(|| clipboard_text(Target::Primary) == "char")
        .await;
    release(Key::Shift);
    assert_eq!(sent(), b"");
    // With Shift the pointer and the wheel belong to the app again.
    hold(Key::Shift);
    button(place(2, 1), left_button);
    wheel(-60.0);
    release(Key::Shift);
    assert_eq!(sent(), b"");
    // Without the mouse the alternate screen gets arrows, three for a notch.
    print("\x1b[?1000l\x1b[?1006l\x1b[?1049h");
    wheel(-60.0);
    assert_eq!(sent(), b"\x1b[B\x1b[B\x1b[B");
    print("\x1b[?1049l");

    // The shell echoes what it got. Let that pass before the screen is made.
    tokio::time::sleep(Duration::from_millis(200)).await;
    stage.settle();
    print(concat!(
        "\x1b[2J\x1b[3J\x1b[Hneedle one\r\nneedle two\r\n",
        "see https://example.test/page now\r\n\x1b]2;logs\x07",
    ));
    let id = pane.id.clone();
    stage
        .until(|| ask.invoke_title(id.clone(), 0) == "logs")
        .await;
    show();

    // The search bar: Enter goes to older matches, and it is no dialog.
    hold(Key::Control);
    hold(Key::Shift);
    stage.press("F");
    release(Key::Shift);
    release(Key::Control);
    show();
    assert_eq!(ask.get_find_id(), pane.id);
    stage.write("needle");
    let current = |number| {
        stage.settle();
        (view().r#match, view().matches) == (number, 2)
    };
    stage.until(|| current(2)).await;
    show();
    paint_at(stage.window, "terminal-find", 760, 520);
    show();
    stage.press(Key::Return);
    stage.until(|| current(1)).await;
    assert_eq!(sent(), b"");
    // Return on a button of the bar presses it: from the field, Tab to
    // "Close find", past the two step buttons.
    stage.press_times(Key::Tab, 3);
    stage.press(Key::Return);
    show();
    assert_eq!(ask.get_find_id(), "");
    assert!(ui.get_terminal_focused());
    ask.invoke_action("".into(), "terminal-find".into(), at.as_str().into());
    show();
    stage.write("needle");
    stage.until(|| current(2)).await;
    assert_eq!(sent(), b"");
    button(place(40, 6), left_button);
    show();
    assert!(ui.get_terminal_focused());
    stage.press(Key::Escape);
    assert_eq!(sent(), [27]);
    assert_eq!(ask.get_find_id(), pane.id);
    ask.invoke_action("".into(), "terminal-find".into(), at.as_str().into());
    show();
    assert!(!ui.get_terminal_focused());
    stage.press(Key::Escape);
    show();
    assert_eq!(ask.get_find_id(), "");
    assert!(ui.get_terminal_focused());
    assert_eq!(sent(), b"");

    // Ctrl and a click ask before a link is opened, and once for its host.
    let ctrl_click = || {
        hold(Key::Control);
        button(place(8, 2), left_button);
        release(Key::Control);
    };
    let opened = || OPENED.lock().unwrap_or_else(|e| e.into_inner()).clone();
    ctrl_click();
    stage.until(|| ask.get_link_id() == pane.id).await;
    assert_eq!(ask.get_link_address(), "https://example.test/page");
    assert_eq!(ask.get_link_host(), "example.test");
    show();
    assert!(!ui.get_terminal_focused());
    stage.press(Key::Escape);
    show();
    assert_eq!(ask.get_link_id(), "");
    assert!(ui.get_terminal_focused());
    assert!(opened().is_empty());
    ctrl_click();
    stage.until(|| ask.get_link_id() == pane.id).await;
    ask.invoke_link_answer(1, true);
    assert_eq!(opened(), ["https://example.test/page"]);
    ctrl_click();
    stage.until(|| opened().len() == 2).await;
    assert_eq!(ask.get_link_id(), "");
    assert_eq!(sent(), b"");

    // The scrollback question closes with Escape.
    ask.invoke_action("".into(), "terminal-scrollback".into(), at.as_str().into());
    show();
    assert_eq!(ask.get_scrollback_id(), pane.id);
    assert_eq!(ask.get_scrollback_choice(), 2);
    stage.press(Key::Escape);
    show();
    assert_eq!(ask.get_scrollback_id(), "");
    assert!(ui.get_terminal_focused());

    // The bell of a terminal that is seen flashes its header.
    print("\x07");
    stage.until(|| ask.get_flash_id() == pane.id).await;
    sent();
}

/// Every pixel of a row image is one pixel of the window, at each scale.
fn crisp(stage: &Stage<'_>) {
    let ui = stage.ui;
    let scale_to = |scale_factor| {
        ui.window()
            .dispatch_event(slint::platform::WindowEvent::ScaleFactorChanged { scale_factor });
    };
    for (scale, cell) in [(1.0, 17), (1.25, 21), (1.5, 26), (2.0, 34)] {
        scale_to(scale);
        // Logical sizes that the window can have.
        for logical in [800.0, 1277.0] {
            let physical = |length: f32| (length * scale).round() as u32;
            let (width, height) = (physical(logical), physical(640.0));
            // The first pass resizes the terminal, the second one shows it.
            paint_at(stage.window, "terminal-crisp", width, height);
            stage.settle();
            let shown = paint_at(stage.window, "terminal-crisp", width, height);
            let pane = stage.pane();
            let index = ui.get_panes().iter().position(|p| p.id == pane.id);
            let lines = ui.get_pane_lines().row_data(index.unwrap()).unwrap();
            // The rows start on the pixel nearest to where the pane starts.
            let left = physical(width as f32 / scale - ui.invoke_page_width(pane.id));
            let top = physical(40.0 + 32.0);
            assert!(lines.row_count() > 5);
            let mut drawn = false;
            for row in 0..5 {
                let line = lines.row_data(row).unwrap().to_rgb8().unwrap();
                assert_eq!(line.height(), cell, "at scale {scale}");
                drawn |= line.as_slice().iter().any(|p| *p != line.as_slice()[0]);
                for (y, source) in line.as_slice().chunks(line.width() as usize).enumerate() {
                    let y = top + row as u32 * cell + y as u32;
                    let from = (y * width + left) as usize;
                    assert!(
                        shown[from..from + source.len()] == *source,
                        "row {row} at {width}px and scale {scale}"
                    );
                }
            }
            assert!(drawn, "nothing on the screen");
        }
    }
    scale_to(1.0);
}

pub(super) async fn changed_key(stage: &Stage<'_>, server: &Server, lab: &Lab) {
    let ui = stage.ui;
    let old = server.fingerprint();
    server.rotate_host_key();
    server.drop_connections();
    stage
        .until(|| !ui.get_ssh_changed_server().is_empty())
        .await;
    // Never a question, and no way to go on without forgetting the old key.
    assert_eq!(ui.get_ssh_prompt_id(), "");
    assert!(ui.get_ssh_changed_stored().contains(&old));
    assert!(ui.get_ssh_changed_offered().contains(&server.fingerprint()));
    let pane = stage.pane();
    assert_eq!(pane.status, "Connection lost · press Enter");
    assert_eq!(pane.notice_fix, "host-key");
    // Typing on does not dismiss the warning. The focus is on Close.
    stage.rush().await;
    stage.paint("changed-key");
    assert!(!ui.get_ssh_changed_server().is_empty());
    stage.pause().await;
    stage.press(Key::Return);
    assert_eq!(ui.get_ssh_changed_server(), "");
    stage.paint("terminal-lost");
    stage.act("terminal-host-key", &pane.id);
    stage.paint("changed-key-again");
    stage.pause().await;
    stage.press(Key::Escape);
    assert_eq!(ui.get_ssh_changed_server(), "");

    let stored = || async {
        lab.store
            .host_keys("127.0.0.1", server.port())
            .await
            .unwrap()
            .len()
    };
    stage.act("terminal-host-key", &pane.id);
    // The second step cannot be skipped, and it does not have the focus.
    stage.act("ssh-forget-key-confirm", "");
    assert!(!ui.get_ssh_changed_server().is_empty());
    stage.act("ssh-forget-key", "");
    assert!(ui.get_ssh_changed_confirm());
    // Neither button of the second step takes the end of a double click.
    stage.act("ssh-forget-key-confirm", "");
    stage.act("ssh-keep-key", "");
    assert!(ui.get_ssh_changed_confirm());
    stage.paint("changed-key-confirm");
    stage.pause().await;
    stage.press(Key::Return);
    assert_eq!(ui.get_ssh_changed_server(), "");
    assert_eq!(stored().await, 1);

    // A double click on "Forget old key…" with the mouse, wherever the button is.
    stage.act("terminal-host-key", &pane.id);
    stage.pause().await;
    let shown = paint_at(stage.window, "changed-key-mouse", 760, 520);
    // The fill of the danger button, not the one pixel line around the dialog.
    let danger = slint::Rgb8Pixel::new(0xb6, 0x3e, 0x30);
    let solid = |i: usize| {
        i >= 8 * 760 + 8
            && [i, i - 8, i - 8 * 760, i - 8 * 760 - 8].map(|i| shown[i]) == [danger; 4]
    };
    let button = (0..shown.len()).rev().find(|i| solid(*i)).unwrap();
    let (x, y) = ((button % 760) as f32 - 4.0, (button / 760) as f32 - 4.0);
    stage.click(x, y);
    assert!(ui.get_ssh_changed_confirm());
    paint_at(stage.window, "changed-key-mouse-2", 760, 520);
    stage.click(x, y);
    assert!(ui.get_ssh_changed_confirm());
    // Later the same place keeps the old key.
    stage.pause().await;
    stage.click(x, y);
    assert_eq!(ui.get_ssh_changed_server(), "");
    assert_eq!(stored().await, 1);

    stage.act("terminal-host-key", &pane.id);
    stage.forget_key().await;
    stage
        .until(|| ui.get_status().contains("Old host key forgotten"))
        .await;
    assert_eq!(stored().await, 0);
    // Nothing offers to review the forgotten key again.
    let reviewed = stage.pane();
    assert_eq!(reviewed.notice_action, "resume");
    assert_eq!(reviewed.notice_fix, "");
    assert!(reviewed.notice.contains("removed or changed"));
    stage.act("terminal-host-key", &pane.id);
    assert_eq!(ui.get_ssh_changed_server(), "");
    stage.paint("terminal-key-forgotten");

    // The same screen goes on after an ordinary first use.
    stage.act("resume", &pane.id);
    let prompt = stage.asked("host-key", "prompt-host-key-new").await;
    assert!(
        ui.get_ssh_prompt_fingerprint()
            .contains(&server.fingerprint())
    );
    stage.act("ssh-trust", &prompt);
    stage.status("SSH").await;

    // A warning that is out of date must not remove the key trusted since.
    let error = SshError::HostKeyChanged {
        offered: crate::ssh::HostKeyInfo {
            address: "127.0.0.1".into(),
            port: server.port(),
            algorithm: "ssh-ed25519".into(),
            fingerprint: "SHA256:other".into(),
        },
        stored: vec![crate::ssh::HostKeyInfo {
            address: "127.0.0.1".into(),
            port: server.port(),
            algorithm: "ssh-ed25519".into(),
            fingerprint: old,
        }],
    };
    stage.client.ssh_failed(ui, &error);
    stage.forget_key().await;
    stage
        .until(|| ui.get_status().contains("has changed since"))
        .await;
    assert_eq!(stored().await, 1);
}

/// Runs last, after every other case of the shared window. Start a server of
/// your own: the host of the earlier cases is deleted by now.
pub(super) async fn more(stage: &Stage<'_>, _lab: &Lab) {
    restored(stage).await;
}

/// A restored tab says that it is not connected and offers to connect.
async fn restored(stage: &Stage<'_>) {
    let ui = stage.ui;
    let host = rs_termix_core::Host {
        id: String::new(),
        name: "Parked".into(),
        address: "parked.invalid".into(),
        username: "demo".into(),
        port: 22,
        folder: String::new(),
        tags: vec![],
        pinned: false,
    };
    let id = stage.client.park_terminal(&host).unwrap();
    stage.client.workspace_open_session(ui, &id, false);
    stage.paint("terminal-offline");
    assert_eq!(stage.pane().status, "Ready to connect");
    assert!(!stage.pane().live);
    // The one filled button in the pane is "Connect", with the mouse.
    let shown = paint_at(stage.window, "terminal-offline", 1280, 800);
    let left = (1280.0 - ui.invoke_page_width(stage.pane().id)) as usize;
    // Theme.accent.
    let fill = slint::Rgb8Pixel::new(0xf5, 0x91, 0x45);
    let filled = |i: usize| (i..i + 8).all(|i| shown[i] == fill);
    let start = (100 * 1280..700 * 1280)
        .find(|i| i % 1280 >= left && i % 1280 < 1272 && filled(*i) && filled(i + 8 * 1280))
        .expect("the Connect button");
    stage.click((start % 1280) as f32 + 4.0, (start / 1280) as f32 + 4.0);
    stage
        .until(|| stage.pane().status != "Ready to connect")
        .await;
    stage.act("close-session", &id);
}
