//! The SSH surface against the engine's loopback server. Called by the one
//! window test, because Slint accepts one platform for each process.
use super::{
    tests::{Event, paint, paint_at, until},
    *,
};
use crate::ssh::{
    Answer, Field, OpensshRecord, PromptKind, Purpose, SecretKind, SshError, Target,
    testing::{Account, Lab, Reply, Server, USER},
};
use slint::{
    Model, SharedString,
    platform::{Key, WindowEvent, software_renderer::MinimalSoftwareWindow},
};
use std::{sync::mpsc, time::Duration};

pub(super) struct Stage<'a> {
    pub(super) window: &'a MinimalSoftwareWindow,
    pub(super) events: &'a mpsc::Receiver<Event>,
    pub(super) ui: &'a MainWindow,
    pub(super) client: &'a Client,
}
impl Stage<'_> {
    pub(super) fn act(&self, action: &str, arg: &str) {
        self.client.action(self.ui, action, arg);
    }
    pub(super) async fn until(&self, done: impl Fn() -> bool) {
        until(self.events, done).await;
    }
    pub(super) fn paint(&self, name: &str) {
        paint(self.window, name);
        self.client.draw_terminals(self.ui);
    }
    pub(super) fn press(&self, text: impl Into<SharedString>) {
        let text = text.into();
        self.ui
            .window()
            .dispatch_event(WindowEvent::KeyPressed { text: text.clone() });
        self.ui
            .window()
            .dispatch_event(WindowEvent::KeyReleased { text });
        slint::platform::update_timers_and_animations();
    }
    pub(super) fn press_times(&self, key: Key, times: usize) {
        for _ in 0..times {
            self.press(key);
        }
    }
    pub(super) fn write(&self, text: &str) {
        for c in text.chars() {
            self.press(c);
        }
    }
    /// Go on typing into the dialog that just appeared, for longer than the time
    /// in which keys are ignored. Painting first would already be a pause.
    pub(super) async fn rush(&self) {
        let start = std::time::Instant::now();
        while start.elapsed() < Duration::from_millis(900) {
            for key in "ls -la\t \n".chars() {
                self.press(key);
                tokio::time::sleep(Duration::from_millis(15)).await;
            }
        }
    }
    pub(super) async fn pause(&self) {
        tokio::time::sleep(Duration::from_millis(450)).await;
    }
    /// Wait for a question, paint it, and pass the time in which answers are
    /// ignored.
    pub(super) async fn asked(&self, kind: &str, name: &str) -> String {
        self.until(|| self.ui.get_ssh_prompt_kind() == kind).await;
        let id = self.ui.get_ssh_prompt_id().to_string();
        self.paint(name);
        self.pause().await;
        assert_eq!(self.ui.get_ssh_prompt_id(), id.as_str());
        id
    }
    pub(super) async fn answered(&self, id: &str) {
        self.until(|| self.ui.get_ssh_prompt_id() != id).await;
    }
    /// Both steps, with the pause that tells them from a double click.
    pub(super) async fn forget_key(&self) {
        self.act("ssh-forget-key", "");
        self.pause().await;
        self.act("ssh-forget-key-confirm", "");
    }
    pub(super) fn click(&self, x: f32, y: f32) {
        let position = slint::LogicalPosition::new(x, y);
        let button = slint::platform::PointerEventButton::Left;
        for event in [
            WindowEvent::PointerMoved { position },
            WindowEvent::PointerPressed { position, button },
            WindowEvent::PointerReleased { position, button },
        ] {
            self.ui.window().dispatch_event(event);
        }
        slint::platform::update_timers_and_animations();
    }
    pub(super) fn screen_size(&self) -> (u16, u16) {
        let id = self.pane().id;
        let tabs = self.client.sessions.borrow();
        let tab = tabs.iter().find(|t| t.id == id.as_str());
        tab.unwrap().screen.size()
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
    pub(super) fn screen(&self) -> String {
        let id = self.pane().id;
        self.client.screen_text(&id)
    }
}

pub(super) async fn surface(
    window: &MinimalSoftwareWindow,
    events: &mpsc::Receiver<Event>,
    ui: &MainWindow,
    client: &Client,
    lab: &Lab,
) {
    let stage = Stage {
        window,
        events,
        ui,
        client,
    };
    let server = Server::start(Account::password("synthetic-1")).await;
    let id = editor_and_terminal(&stage, &server, lab).await;
    changed_key(&stage, &server, lab).await;
    connection_test(&stage, &server, &id).await;
    stored_choices(&stage, &server, lab, &id).await;
    typed_passwords(&stage, &server).await;
    tools(&stage, &server, &id).await;
    tunnels(&stage, &server, lab, &id).await;
    other_questions(&stage, lab).await;
    focus_stays_inside(&stage, lab, &id).await;
    changed_host(&stage, &server, lab, &id).await;
    network::tests::vpn(&stage, &server, lab).await;
}

async fn editor_and_terminal(stage: &Stage<'_>, server: &Server, lab: &Lab) -> String {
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
    server.drop_connections();
    stage.status("Reconnecting…").await;
    let pane = stage.pane();
    assert!(pane.live && pane.notice.contains("attempt 1"));
    assert_eq!(pane.notice_action, "resume");
    // The banner lies over the screen. The remote program sees no resize.
    let size = |width, height| {
        paint_at(stage.window, "terminal-size", width, height);
        stage.client.draw_terminals(ui);
        stage.screen_size()
    };
    for (width, height) in [(760, 520), (1280, 800)] {
        let shown = size(width, height);
        let cells = (
            (ui.invoke_page_width(pane.id.clone()) / 9.0) as u16,
            ((ui.invoke_page_height(pane.id.clone()) - 28.0) / 18.0) as u16,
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

/// Every pixel of the frame is one pixel of the window.
fn crisp(stage: &Stage<'_>) {
    for width in [760, 800, 1277] {
        // The first pass resizes the terminal, the second one shows it.
        paint_at(stage.window, "terminal-crisp", width, 520);
        stage.client.draw_terminals(stage.ui);
        let shown = paint_at(stage.window, "terminal-crisp", width, 520);
        let pane = stage.pane();
        let frame = pane.frame.to_rgb8().unwrap();
        let left = width - stage.ui.invoke_page_width(pane.id) as u32;
        for y in 0..frame.height().min(90) {
            let from = ((y + 38 + 28) * width + left) as usize;
            let row = &shown[from..from + frame.width() as usize];
            let source = (y * frame.width()) as usize;
            let source = &frame.as_slice()[source..source + frame.width() as usize];
            assert!(row == source, "row {y} at {width}px");
        }
    }
}

async fn changed_key(stage: &Stage<'_>, server: &Server, lab: &Lab) {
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
    let danger = slint::Rgb8Pixel::new(0x34, 0x1a, 0x15);
    let button = shown.iter().rposition(|p| *p == danger).unwrap();
    let (x, y) = ((button % 760) as f32 - 10.0, (button / 760) as f32 - 5.0);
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

async fn connection_test(stage: &Stage<'_>, server: &Server, id: &str) {
    let ui = stage.ui;
    stage.act("edit", id);
    assert!(ui.get_edit_loading());
    stage.until(|| !ui.get_edit_loading()).await;
    assert_eq!(ui.get_edit_auth(), 1);
    assert!(ui.get_edit_saved_password() && ui.get_edit_remember());
    stage.act("ssh-test", "");
    assert!(ui.get_edit_testing());
    stage.until(|| !ui.get_edit_testing()).await;
    // The terminal is still connected, so this did not sign in again.
    assert!(
        ui.get_status().contains("already open, signed in with a"),
        "{}",
        ui.get_status()
    );
    assert_eq!(ui.get_edit_test_passed(), ui.get_status());
    stage.paint("editor-tested");
    ui.set_edit_user("someone-else".into());
    stage.act("ssh-test", "");
    assert!(!ui.get_edit_testing());
    assert!(ui.get_status().contains("Save your changes first"));
    ui.set_edit_user(USER.into());

    // Forget password, by keyboard: two steps back over the start of the dialog, then
    // the eleventh control from the end. The button
    // disappears with the focus, and Tab still finds the way back into the dialog.
    stage.press_times(Key::Backtab, 12);
    stage.press(Key::Return);
    stage.until(|| !ui.get_edit_saved_password()).await;
    stage.paint("editor-forgotten");
    stage.press(Key::Tab);
    stage.press(Key::Escape);
    assert!(!ui.get_editor_open());
    // The terminal has the focus again.
    stage.write("typed-on");
    stage.until(|| stage.screen().contains("typed-on")).await;
    stage.act("edit", id);
    stage.until(|| !ui.get_edit_loading()).await;
    // Closing the editor withdraws the question of a running test.
    stage.act("ssh-test", "");
    stage.asked("password", "prompt-test").await;
    assert!(ui.get_ssh_prompt_can_remember());
    stage.act("editor-cancel", "");
    stage.until(|| ui.get_ssh_prompt_id().is_empty()).await;

    // A rejected answer is reported as such.
    stage.act("edit", id);
    stage.until(|| !ui.get_edit_loading()).await;
    let rejected = server.count("password no");
    stage.act("ssh-test", "");
    for _ in 0..3 {
        let prompt = stage.asked("password", "prompt-rejected").await;
        stage.write("wrong");
        stage.press(Key::Return);
        stage.answered(&prompt).await;
    }
    stage.until(|| !ui.get_edit_testing()).await;
    assert_eq!(ui.get_status(), SshError::AuthFailed.message());
    assert_eq!(ui.get_edit_test_passed(), "");
    assert_eq!(server.count("password no"), rejected + 3);
    // Remember the password again for the next steps.
    ui.set_edit_password("synthetic-1".into());
    ui.set_edit_remember(true);
    stage.act("save", "");
    stage.until(|| !ui.get_editor_open()).await;
    assert_eq!(ui.get_status(), "Host saved");
}

async fn stored_choices(stage: &Stage<'_>, server: &Server, lab: &Lab, id: &str) {
    let ui = stage.ui;
    let saved = || async { lab.engine.status(id).await.unwrap().saved_password };
    let edit = || async {
        stage.act("edit", id);
        stage.until(|| !ui.get_edit_loading()).await;
    };
    let save = || async {
        stage.act("save", "");
        stage.until(|| !ui.get_editor_open()).await;
        assert_eq!(ui.get_status(), "Host saved");
    };
    let remember = || async {
        edit().await;
        ui.set_edit_auth(1);
        ui.set_edit_password("synthetic-1".into());
        ui.set_edit_remember(true);
        save().await;
        assert!(saved().await);
    };
    assert!(saved().await);

    // Without "Remember" the saved password goes, and nothing else is needed.
    edit().await;
    assert!(ui.get_edit_remember());
    ui.set_edit_remember(false);
    stage.paint("editor-unremember");
    save().await;
    assert!(!saved().await);

    // A new one typed at the same time is only kept in memory.
    remember().await;
    edit().await;
    ui.set_edit_remember(false);
    ui.set_edit_password("synthetic-1".into());
    save().await;
    assert!(!saved().await);
    edit().await;
    stage.act("ssh-test", "");
    stage.until(|| !ui.get_edit_testing()).await;
    assert!(ui.get_status().contains("Signed in with a password"));
    stage.act("editor-cancel", "");

    // "Ask every time" forgets it, in memory too, and really asks.
    remember().await;
    edit().await;
    ui.set_edit_auth(2);
    stage.paint("editor-ask-saved");
    let accepted = server.count("password ok");
    stage.act("save-connect", "");
    stage.asked("password", "prompt-ask-every-time").await;
    assert_eq!(server.count("password ok"), accepted);
    assert!(!saved().await);
    let tab = stage.pane().id;
    stage.act("close-session", &tab);
    stage.until(|| ui.get_ssh_prompt_id().is_empty()).await;
    edit().await;
    assert_eq!(ui.get_edit_auth(), 2);
    assert!(!ui.get_edit_saved_password() && !ui.get_edit_remember());
    stage.act("editor-cancel", "");
    remember().await;
}

async fn typed_passwords(stage: &Stage<'_>, server: &Server) {
    let ui = stage.ui;
    ui.set_quick_address("127.0.0.1".into());
    ui.set_quick_user(USER.into());
    ui.set_quick_port(server.port().to_string().into());
    stage.act("quick-connect", "");
    // Keys that were meant for a terminal are neither kept nor sent.
    stage.until(|| ui.get_ssh_prompt_kind() == "password").await;
    let refused = server.count("password no");
    let id = ui.get_ssh_prompt_id();
    stage.rush().await;
    assert_eq!(ui.get_ssh_prompt_id(), id);
    assert_eq!(ui.get_ssh_prompt_fields().row_data(0).unwrap().value, "");
    assert_eq!(server.count("password no"), refused);
    let first = stage.asked("password", "prompt-password").await;
    assert!(!ui.get_ssh_prompt_can_remember() && !ui.get_ssh_prompt_retry());
    // Nothing typed here can reach a terminal, and an empty answer is not sent.
    stage.press(Key::Return);
    assert_eq!(ui.get_ssh_prompt_id(), first.as_str());
    stage.write("wrong");
    assert_eq!(
        ui.get_ssh_prompt_fields().row_data(0).unwrap().value,
        "wrong"
    );
    stage.press(Key::Return);
    stage.answered(&first).await;
    let second = stage.asked("password", "prompt-password-retry").await;
    assert!(ui.get_ssh_prompt_retry());
    assert_eq!(ui.get_ssh_prompt_fields().row_data(0).unwrap().value, "");
    stage.write("synthetic-1");
    stage.press(Key::Return);
    stage.answered(&second).await;
    stage.status("SSH").await;
    let quick = stage.pane().id;
    stage.act("close-session", &quick);

    // Escape cancels the connection, and Retry asks again.
    ui.set_quick_user("nobody".into());
    stage.act("quick-connect", "");
    let prompt = stage.asked("password", "prompt-cancel").await;
    stage.press(Key::Escape);
    stage.answered(&prompt).await;
    stage.status("Connection failed").await;
    let pane = stage.pane();
    assert_eq!(pane.notice, SshError::Cancelled.message());
    assert_eq!((pane.notice_action, pane.live), ("retry".into(), false));
    stage.paint("terminal-failed");
    stage.act("reconnect", &pane.id);
    stage.asked("password", "prompt-again").await;
    // Closing the tab withdraws its question.
    stage.act("close-session", &stage.pane().id);
    stage.until(|| ui.get_ssh_prompt_id().is_empty()).await;
}

async fn tools(stage: &Stage<'_>, server: &Server, id: &str) {
    let (ui, client) = (stage.ui, stage.client);
    std::fs::write(server.root().join("notes.txt"), b"synthetic").unwrap();
    let panel = format!("files:{id}");
    let row = || {
        ui.get_tool_panels()
            .iter()
            .find(|r| r.id == panel.as_str())
            .unwrap_or_default()
    };
    stage.act("files", id);
    stage.until(|| !row().file_target.is_empty()).await;
    client.tool_action(ui, &panel, "refresh-files", "");
    stage.until(|| row().files.row_count() > 0).await;
    assert_eq!(row().files.row_data(0).unwrap().name, "notes.txt");
    let mut missing = row();
    missing.remote_path = "missing".into();
    let index = ui
        .get_tool_panels()
        .iter()
        .position(|r| r.id == panel.as_str())
        .unwrap();
    ui.get_tool_panels().set_row_data(index, missing);
    client.tool_action(ui, &panel, "refresh-files", "");
    stage
        .until(|| row().feedback.contains("No such file or directory"))
        .await;

    server.on_exec(|_| Reply::text(""));
    stage.act("network-open", "");
    let page = ui.global::<NetworkUi>();
    stage
        .until(|| page.get_loaded() && !client.network_busy())
        .await;
    stage.act("network-new", "");
    assert_eq!(page.get_hosts().row_count(), 1);
    page.set_name("Loopback".into());
    page.set_kind(2);
    page.set_host(0);
    let port = free_port();
    page.set_port(port.to_string().into());
    stage.act("network-save", "");
    stage
        .until(|| page.get_tunnels().row_count() == 1 && !client.network_busy())
        .await;
    let tunnel = || page.get_tunnels().row_data(0).unwrap();

    // The server's key changes: every tool refuses and shows the same warning.
    server.rotate_host_key();
    server.drop_connections();
    stage
        .until(|| !ui.get_ssh_changed_server().is_empty())
        .await;
    stage.act("ssh-changed-close", "");
    client.tool_action(ui, &panel, "refresh-files", "");
    stage
        .until(|| !ui.get_ssh_changed_server().is_empty())
        .await;
    assert!(row().feedback.contains("host key has CHANGED"));
    stage.act("ssh-changed-close", "");

    stage.act("network-tunnel-switch", &tunnel().id);
    for _ in 0..200 {
        stage.until(|| !client.network_busy()).await;
        if tunnel().state == "Failed" {
            break;
        }
        stage.act("network-refresh", "");
    }
    assert!(tunnel().key_changed);
    assert!(!ui.get_ssh_changed_server().is_empty());
    stage.act("ssh-changed-close", "");
    // Listing it again is not a new event.
    stage.act("network-refresh", "");
    stage.until(|| !client.network_busy()).await;
    assert_eq!(ui.get_ssh_changed_server(), "");
    stage.paint("network-key-changed");
    stage.act("network-host-key", &tunnel().id);
    assert!(!ui.get_ssh_changed_server().is_empty());
    stage.act("ssh-changed-close", "");

    stage.act("docker-open", "");
    stage.until(|| !ui.get_docker_busy()).await;
    ui.set_docker_host_index(1);
    let connections = server.accepted();
    stage.act("docker-target", "");
    stage
        .until(|| !ui.get_ssh_changed_server().is_empty())
        .await;
    assert!(ui.get_docker_detail().contains("host key has CHANGED"));
    // The fingerprints come from the failed request, not from another connection.
    assert!(ui.get_ssh_changed_offered().contains(&server.fingerprint()));
    assert!(!ui.get_docker_busy());
    assert_eq!(server.accepted(), connections + 1);
    stage.forget_key().await;
    stage
        .until(|| ui.get_status().contains("Old host key forgotten"))
        .await;
    // The tunnel and the terminal that were refused before follow.
    stage.until(|| !client.network_busy()).await;
    assert_eq!(tunnel().state, "Failed");
    assert!(!tunnel().key_changed && tunnel().button == "Try again");
    let notices = ui.get_panes();
    assert!(notices.iter().all(|pane| pane.notice_fix != "host-key"));

    // Files, tunnels and Docker ask through the same dialog.
    stage.act("docker-refresh", "");
    let prompt = stage.asked("host-key", "prompt-docker").await;
    assert!(ui.get_ssh_prompt_target().starts_with("Docker"));
    assert!(ui.get_docker_busy());
    stage.act("ssh-cancel", &prompt);
    stage.until(|| !ui.get_docker_busy()).await;
    assert_eq!(ui.get_docker_detail(), SshError::Cancelled.message());
    client.tool_action(ui, &panel, "refresh-files", "");
    let prompt = stage.asked("host-key", "prompt-files").await;
    assert!(ui.get_ssh_prompt_target().starts_with("Files"));
    assert!(row().file_busy);
    stage.act("ssh-cancel", &prompt);
    stage
        .until(|| row().feedback == SshError::Cancelled.message())
        .await;
    assert!(!row().file_busy);

    // Cancelling the sign-in of an upload keeps the selection and is no failure.
    stage.act("files", id);
    stage.until(|| !row().file_busy).await;
    let local = tempfile::tempdir().unwrap();
    let file = local.path().canonicalize().unwrap().join("upload.txt");
    std::fs::write(&file, b"synthetic").unwrap();
    client.dropped(ui, file, None);
    stage.until(|| !row().local_path.is_empty()).await;
    client.tool_action(ui, &panel, "upload", "");
    let prompt = stage.asked("host-key", "prompt-upload").await;
    assert!(row().file_busy && row().upload_locked);
    stage.act("ssh-cancel", &prompt);
    stage.until(|| !row().file_busy).await;
    assert_eq!(
        row().feedback,
        "Connection cancelled. Nothing was uploaded. The rest stays selected."
    );
    assert!(row().local_path.contains("upload.txt"));
    assert!(!row().upload_locked && !row().overwrite_open && !row().upload_paused);
    stage.paint("files-upload-cancelled");
    client.tool_action(ui, &panel, "clear-staged", "");
    assert_eq!(row().local_path, "");
    stage.act("network-open", "");
    stage.until(|| !client.network_busy()).await;

    stage.act("network-tunnel-switch", &tunnel().id);
    let prompt = stage.asked("host-key", "prompt-tunnel").await;
    assert!(ui.get_ssh_prompt_target().starts_with("Tunnel"));
    stage.act("ssh-trust", &prompt);
    for _ in 0..200 {
        stage.until(|| !client.network_busy()).await;
        if tunnel().state == "Running" {
            break;
        }
        stage.act("network-refresh", "");
    }
    assert_eq!(tunnel().state, "Running");
    stage.act("network-tunnel-switch", &tunnel().id);
    stage.until(|| !client.network_busy()).await;
}

pub(super) fn free_port() -> u16 {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    listener.local_addr().unwrap().port()
}

/// One byte there and back through a SOCKS tunnel.
async fn say_hello(proxy: &str) -> tokio::net::TcpStream {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let target = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = target.local_addr().unwrap().port().to_be_bytes();
    tokio::spawn(async move {
        let (mut socket, _) = target.accept().await.unwrap();
        let byte = socket.read_u8().await.unwrap();
        socket.write_u8(byte).await.unwrap();
        let _ = socket.read_u8().await;
    });
    let mut client = tokio::net::TcpStream::connect(proxy).await.unwrap();
    client.write_all(&[5, 1, 0]).await.unwrap();
    client.read_exact(&mut [0; 2]).await.unwrap();
    let request = [5, 1, 0, 1, 127, 0, 0, 1, port[0], port[1]];
    client.write_all(&request).await.unwrap();
    let mut reply = [0; 10];
    client.read_exact(&mut reply).await.unwrap();
    assert_eq!(reply[..2], [5, 0]);
    client.write_u8(1).await.unwrap();
    assert_eq!(client.read_u8().await.unwrap(), 1);
    client
}

/// No click may get lost while the page lists, and none may approve something else than
/// what was shown.
async fn clicks_while_listing(stage: &Stage<'_>, first: &str) {
    let (ui, client) = (stage.ui, stage.client);
    let page = ui.global::<NetworkUi>();
    let settled = || async { stage.until(|| !client.network_busy()).await };
    let state = |id: &str| {
        let row = page.get_tunnels().iter().find(|r| r.id == id);
        row.map_or(String::new(), |r| r.state.to_string())
    };
    let listing = || {
        stage.act("network-refresh", "");
        assert!(client.network_busy());
    };

    // A form opens and saves during a listing, and a double click saves once.
    settled().await;
    listing();
    stage.act("network-new", "");
    assert_eq!(page.get_view(), "tunnel");
    page.set_name("Second".into());
    page.set_kind(2);
    page.set_host(0);
    page.set_port(free_port().to_string().into());
    stage.act("network-save", "");
    stage.act("network-save", "");
    settled().await;
    assert_eq!(page.get_tunnels().row_count(), 2);
    assert_eq!(page.get_view(), "");
    // Editing needs the tunnel stopped.
    assert_eq!(state(first), "Running");
    stage.act("network-edit", first);
    assert_eq!(page.get_view(), "");
    assert!(!page.get_notice().is_empty());

    let second = page.get_tunnels().iter().find(|r| r.name == "Second");
    let second = second.unwrap().id;
    // The next form stays open when the save of the one before it ends.
    stage.act("network-edit", &second);
    stage.act("network-save", "");
    stage.act("network-new", "");
    settled().await;
    assert_eq!(page.get_view(), "tunnel");
    stage.act("network-cancel", "");

    listing();
    stage.act("network-tunnel-switch", &second);
    settled().await;
    for _ in 0..500 {
        if state(&second) == "Running" {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
        listing();
        settled().await;
    }
    assert_eq!(state(&second), "Running");

    // Two Stops during one listing. Neither replaces the other.
    listing();
    stage.act("network-tunnel-switch", first);
    stage.act("network-tunnel-switch", &second);
    stage.act("network-tunnel-switch", &second);
    settled().await;
    for _ in 0..500 {
        if state(first) == "Stopped" && state(&second) == "Stopped" {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
        listing();
        settled().await;
    }
    assert!(state(first) == "Stopped" && state(&second) == "Stopped");

    // What is confirmed belongs to the profile whose question was shown, also if another
    // question opens before it is sent.
    listing();
    stage.act("network-remove", &second);
    stage.act("network-confirm", "");
    stage.act("network-remove", first);
    settled().await;
    assert_eq!(page.get_tunnels().row_count(), 1);
    assert_eq!(state(first), "Stopped");
    assert_eq!(page.get_ask(), "remove");
    stage.act("network-dismiss", "escape");
    assert_eq!(page.get_ask(), "");
}

/// List again until the only tunnel is in `state`.
async fn tunnel_state(stage: &Stage<'_>, state: &str) -> NetRow {
    let page = stage.ui.global::<NetworkUi>();
    let tunnel = || page.get_tunnels().row_data(0).unwrap();
    for _ in 0..500 {
        stage.until(|| !stage.client.network_busy()).await;
        if tunnel().state == state {
            return tunnel();
        }
        stage.act("network-refresh", "");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    panic!("the tunnel is {} instead of {state}", tunnel().state);
}

async fn tunnels(stage: &Stage<'_>, server: &Server, lab: &Lab, id: &str) {
    let ui = stage.ui;
    let page = ui.global::<NetworkUi>();
    let forget = || async {
        lab.engine
            .forget_secret(id, SecretKind::Password)
            .await
            .unwrap();
    };
    let switch = |id: &str| stage.act("network-tunnel-switch", id);
    let stopped = tunnel_state(stage, "Stopped").await;
    assert!(!stopped.on && !stopped.busy && stopped.blocked.is_empty());
    assert!(!stage.client.network_waits());
    // A tunnel that was saved here needs no review.
    switch(&stopped.id);
    let running = tunnel_state(stage, "Running").await;
    assert_eq!(page.get_ask(), "");
    assert!(running.on && !running.busy);
    let listen = running.caption.split(' ').next().unwrap().to_owned();
    assert_eq!(
        running.caption,
        format!("{listen} → SOCKS proxy through Loopback")
    );
    assert_eq!(running.text, "Running · ↓ 0 B ↑ 0 B");
    // While something runs, the row follows it without a click.
    assert!(stage.client.network_waits());
    let open = say_hello(&listen).await;
    stage
        .until(|| {
            slint::platform::update_timers_and_animations();
            let row = page.get_tunnels().row_data(0).unwrap();
            row.text != running.text
        })
        .await;
    stage.paint("network-running");
    drop(open);
    clicks_while_listing(stage, &running.id).await;
    switch(&running.id);
    tunnel_state(stage, "Running").await;

    // Still on while it reconnects. The switch also stops it during a listing.
    server.drop_connections();
    let lost = tunnel_state(stage, "Reconnecting").await;
    assert!(!lost.on && lost.busy && lost.text.contains("attempt 1"));
    stage.paint("network-reconnecting");
    stage.act("network-refresh", "");
    assert!(stage.client.network_busy());
    switch(&lost.id);
    tunnel_state(stage, "Stopped").await;

    // It cannot ask by itself. Its button starts it again.
    switch(&lost.id);
    tunnel_state(stage, "Running").await;
    forget().await;
    server.drop_connections();
    let waiting = tunnel_state(stage, "Needs sign-in").await;
    assert_eq!(waiting.button, "Sign in");
    assert!(!waiting.on && !waiting.busy);
    assert_eq!(ui.get_ssh_prompt_id(), "");
    stage.paint("network-needs-login");
    stage.act(&waiting.act, &waiting.id);
    let prompt = stage.asked("password", "prompt-tunnel-password").await;
    assert!(ui.get_ssh_prompt_target().starts_with("Tunnel"));
    assert!(tunnel_state(stage, "Connecting").await.busy);
    stage.press(Key::Escape);
    stage.answered(&prompt).await;
    // Cancelling is not shown as a failure.
    let cancelled = tunnel_state(stage, "Cancelled").await;
    assert!(!cancelled.bad);
    stage.paint("network-cancelled");
    switch(&cancelled.id);
    let prompt = stage.asked("password", "prompt-tunnel-again").await;
    stage.write("synthetic-1");
    stage.press(Key::Return);
    stage.answered(&prompt).await;
    tunnel_state(stage, "Running").await;
    switch(&cancelled.id);
    tunnel_state(stage, "Stopped").await;
    assert!(!stage.client.network_waits());

    // An approved Docker operation whose sign-in is cancelled never began.
    stage.act("docker-open", "");
    stage.until(|| !ui.get_docker_busy()).await;
    ui.set_docker_image("synthetic:latest".into());
    stage.act("docker-pull", "");
    stage.until(|| !ui.get_docker_busy()).await;
    assert!(ui.get_docker_review().contains("Pull synthetic:latest"));
    let commands = server.log().iter().filter(|e| e.contains("pull")).count();
    forget().await;
    server.drop_connections();
    stage.act("docker-confirm", "");
    let prompt = stage.asked("password", "prompt-docker-password").await;
    assert!(ui.get_docker_busy());
    stage.press(Key::Escape);
    stage.answered(&prompt).await;
    stage.until(|| !ui.get_docker_busy()).await;
    assert_eq!(
        ui.get_docker_detail(),
        "Connection cancelled. The operation was not started."
    );
    assert!(!ui.get_docker_running());
    stage.paint("docker-cancelled");
    assert_eq!(
        server.log().iter().filter(|e| e.contains("pull")).count(),
        commands
    );
    // The next steps expect the password in memory.
    stage.act("docker-refresh", "");
    let prompt = stage.asked("password", "prompt-docker-again").await;
    stage.write("synthetic-1");
    stage.press(Key::Return);
    stage.answered(&prompt).await;
    stage.until(|| !ui.get_docker_busy()).await;
}

/// Escape only reaches a dialog that has the focus, so it shows where the focus
/// went after any number of steps in both directions.
async fn focus_stays_inside(stage: &Stage<'_>, lab: &Lab, id: &str) {
    let ui = stage.ui;
    let target = || Target {
        host_id: None,
        address: "host.invalid".into(),
        port: 22,
        username: "demo".into(),
    };
    let ask = |kind: PromptKind| {
        let (prompts, target) = (lab.engine.prompts().clone(), target());
        tokio::spawn(async move { prompts.ask(&target, Purpose::Files, kind).await })
    };
    let value = || ui.get_ssh_prompt_fields().row_data(0).unwrap().value;
    let password = || PromptKind::Password {
        retry: false,
        can_remember: true,
    };

    // Password field, Remember, Cancel, Continue, and around.
    let question = ask(password());
    stage.asked("password", "focus-password").await;
    stage.write("a");
    stage.press_times(Key::Tab, 4);
    stage.write("b");
    assert_eq!(value(), "ab");
    stage.press_times(Key::Backtab, 4);
    // Stepping into a field selects its text.
    stage.write("c");
    assert_eq!(value(), "c");
    for key in [Key::Tab, Key::Backtab] {
        for step in 0..9 {
            stage.press(key);
            ui.set_ssh_prompt_notice("probe".into());
            stage.press(Key::F5);
            assert_eq!(ui.get_ssh_prompt_notice(), "", "step {step}");
        }
    }
    // Backwards from the field: Continue, Cancel, Remember.
    stage.press(Key::Escape);
    assert_eq!(question.await.unwrap().err(), Some(SshError::Cancelled));
    stage.until(|| ui.get_ssh_prompt_id().is_empty()).await;
    let question = ask(password());
    stage.asked("password", "focus-password-again").await;
    stage.press_times(Key::Backtab, 3);
    stage.press(' ');
    assert!(ui.get_ssh_prompt_remember());
    stage.press(Key::Tab);
    stage.press(Key::Return);
    assert_eq!(question.await.unwrap().err(), Some(SshError::Cancelled));
    stage.until(|| ui.get_ssh_prompt_id().is_empty()).await;

    // The hint about dropped keys does not move the buttons.
    let question = ask(PromptKind::HostKey {
        algorithm: "ssh-ed25519".into(),
        fingerprint: "SHA256:synthetic".into(),
        openssh: OpensshRecord::None,
    });
    let prompt = stage.asked("host-key", "prompt-quiet").await;
    let right = |name: &str| {
        let shown = paint_at(stage.window, name, 760, 520);
        let rows = shown.chunks(760).map(|row| row[430..].to_vec());
        rows.collect::<Vec<_>>()
    };
    let quiet = right("prompt-quiet");
    ui.set_ssh_prompt_notice("Keys typed as this appeared were ignored.".into());
    assert!(quiet == right("prompt-hint"));
    stage.act("ssh-cancel", &prompt);
    assert!(question.await.unwrap().is_err());
    stage.until(|| ui.get_ssh_prompt_id().is_empty()).await;

    // Cancel and Trust. An even number of steps ends on Cancel.
    for (key, steps, trusted) in [
        (Key::Tab, 2, false),
        (Key::Backtab, 2, false),
        (Key::Backtab, 3, true),
    ] {
        let question = ask(PromptKind::HostKey {
            algorithm: "ssh-ed25519".into(),
            fingerprint: "SHA256:synthetic".into(),
            openssh: OpensshRecord::None,
        });
        stage.asked("host-key", "focus-host-key").await;
        stage.press_times(key, steps);
        stage.press(Key::Return);
        let answer = question.await.unwrap();
        assert_eq!(matches!(answer, Ok(Answer::Trust)), trusted);
        assert_eq!(answer.is_err(), !trusted);
        stage.until(|| ui.get_ssh_prompt_id().is_empty()).await;
    }

    let info = |fingerprint: &str| crate::ssh::HostKeyInfo {
        address: "host.invalid".into(),
        port: 22,
        algorithm: "ssh-ed25519".into(),
        fingerprint: fingerprint.into(),
    };
    let changed = SshError::HostKeyChanged {
        offered: info("SHA256:new"),
        stored: vec![info("SHA256:old")],
    };
    let mut moved = stage.client.host(id).unwrap();
    moved.address = "moved.invalid".into();
    for key in [Key::Tab, Key::Backtab] {
        for steps in 1..=3 {
            stage.client.ssh_failed(ui, &changed);
            stage.paint("focus-changed-key");
            stage.pause().await;
            stage.press_times(key, steps);
            stage.press(Key::Escape);
            assert_eq!(ui.get_ssh_changed_server(), "", "{steps} steps");

            stage.client.connect(ui, moved.clone(), false, None);
            assert!(!ui.get_connect_review_to().is_empty());
            stage.paint("focus-moved-host");
            stage.pause().await;
            stage.press_times(key, steps);
            stage.press(Key::Escape);
            assert_eq!(ui.get_connect_review_to(), "", "{steps} steps");
        }
    }

    // The other dialogs. Escape closes one of them at a time.
    for key in [Key::Tab, Key::Backtab] {
        for steps in [0, 1, 2, 3, 21] {
            // The last control of the layouts cannot take the focus while it saves.
            ui.set_startup_busy(steps % 2 == 1);
            ui.set_layout_open(true);
            stage.paint("focus-layouts");
            stage.press_times(key, steps);
            stage.press(Key::Escape);
            assert!(!ui.get_layout_open(), "{steps} steps");

            stage.act("edit", id);
            stage.until(|| !ui.get_edit_loading()).await;
            stage.paint("focus-editor");
            stage.press_times(key, steps);
            stage.act("delete", "");
            stage.paint("focus-delete");
            stage.press_times(key, steps);
            stage.press(Key::Escape);
            assert!(!ui.get_delete_open() && ui.get_editor_open());
            stage.press_times(key, steps);
            stage.press(Key::Escape);
            assert!(!ui.get_editor_open(), "{steps} steps");
        }
    }
    ui.set_startup_busy(false);

    // A question below the close warning does not take its keys.
    ui.set_close_warning("apply".into());
    stage.paint("focus-closing");
    let question = ask(password());
    stage.asked("password", "focus-closing-question").await;
    stage.write("x");
    assert_eq!(value(), "");
    stage.press(Key::Escape);
    assert_eq!(ui.get_close_warning(), "");
    stage.write("y");
    assert_eq!(value(), "y");
    stage.press(Key::Escape);
    assert_eq!(question.await.unwrap().err(), Some(SshError::Cancelled));
    stage.until(|| ui.get_ssh_prompt_id().is_empty()).await;
}

async fn other_questions(stage: &Stage<'_>, lab: &Lab) {
    let ui = stage.ui;
    let ask = |kind: PromptKind| {
        let prompts = lab.engine.prompts().clone();
        tokio::spawn(async move {
            let target = Target {
                host_id: None,
                address: "host.invalid".into(),
                port: 22,
                username: "demo".into(),
            };
            prompts.ask(&target, Purpose::Terminal, kind).await
        })
    };
    // A key that contradicts OpenSSH: Enter cancels.
    let conflict = ask(PromptKind::HostKey {
        algorithm: "ssh-ed25519".into(),
        fingerprint: "SHA256:synthetic".into(),
        openssh: OpensshRecord::Conflict,
    });
    stage.asked("host-key", "prompt-conflict").await;
    assert!(ui.get_ssh_prompt_detail().contains("DIFFERENT"));
    stage.press(Key::Return);
    assert_eq!(conflict.await.unwrap().err(), Some(SshError::Cancelled));

    // Enter does not trust an ordinary new key either.
    let new = ask(PromptKind::HostKey {
        algorithm: "ssh-ed25519".into(),
        fingerprint: "SHA256:synthetic".into(),
        openssh: OpensshRecord::None,
    });
    stage.asked("host-key", "prompt-new-key").await;
    stage.press(Key::Return);
    assert_eq!(new.await.unwrap().err(), Some(SshError::Cancelled));
    stage.until(|| ui.get_ssh_prompt_id().is_empty()).await;

    // A warning waits for the open question, and the next question for it.
    let password = || PromptKind::Password {
        retry: false,
        can_remember: false,
    };
    let open = ask(password());
    stage.asked("password", "prompt-before-warning").await;
    let info = |fingerprint: &str| crate::ssh::HostKeyInfo {
        address: "host.invalid".into(),
        port: 22,
        algorithm: "ssh-ed25519".into(),
        fingerprint: fingerprint.into(),
    };
    let changed = SshError::HostKeyChanged {
        offered: info("SHA256:new"),
        stored: vec![info("SHA256:old")],
    };
    stage.client.ssh_failed(ui, &changed);
    stage.client.ssh_failed(ui, &changed);
    stage.paint("prompt-over-warning");
    assert_eq!(ui.get_ssh_changed_server(), "");
    stage.write("secret");
    stage.press(Key::Return);
    let Ok(Answer::Secret { value, .. }) = open.await.unwrap() else {
        panic!("not a secret");
    };
    assert!(*value.0 == "secret");
    stage
        .until(|| ui.get_ssh_changed_server() == "host.invalid:22")
        .await;
    let next = ask(password());
    stage.until(|| ui.get_ssh_prompt_count() == 1).await;
    stage.paint("warning-over-prompt");
    assert_eq!(ui.get_ssh_prompt_id(), "");
    stage.pause().await;
    stage.press(Key::Return);
    assert_eq!(ui.get_ssh_changed_server(), "");
    stage.asked("password", "prompt-after-warning").await;
    stage.press(Key::Escape);
    assert_eq!(next.await.unwrap().err(), Some(SshError::Cancelled));
    stage.until(|| ui.get_ssh_prompt_id().is_empty()).await;
    assert_eq!(ui.get_ssh_changed_server(), "");

    // Two waiting questions. The second one follows with empty fields.
    let first = ask(PromptKind::Passphrase {
        retry: false,
        can_remember: true,
    });
    stage.asked("passphrase", "prompt-passphrase").await;
    let field = |label: &str, echo| Field {
        label: label.into(),
        echo,
    };
    let second = ask(PromptKind::Interactive {
        title: "Two steps".into(),
        instructions: "Use your token".into(),
        fields: vec![field("Name", true), field("Code", false)],
    });
    stage.until(|| ui.get_ssh_prompt_count() == 2).await;
    stage.paint("prompt-one-of-two");
    ui.set_ssh_prompt_remember(true);
    stage.write("open sesame");
    stage.press(Key::Return);
    let Ok(Answer::Secret { value, remember }) = first.await.unwrap() else {
        panic!("not a secret");
    };
    assert!(*value.0 == "open sesame" && remember);
    stage.asked("interactive", "prompt-interactive").await;
    assert!(!ui.get_ssh_prompt_remember());
    assert_eq!(ui.get_ssh_prompt_detail(), "Two steps\nUse your token");
    // Enter goes to the next field, and sends from the last one.
    stage.write("me");
    stage.press(Key::Return);
    stage.paint("prompt-interactive-next");
    assert!(!second.is_finished());
    stage.write("123");
    stage.press(Key::Return);
    let Ok(Answer::Fields { values }) = second.await.unwrap() else {
        panic!("not fields");
    };
    let values: Vec<_> = values.iter().map(|v| v.0.as_str()).collect();
    assert_eq!(values, ["me", "123"]);
    stage.until(|| ui.get_ssh_prompt_id().is_empty()).await;
    assert_eq!(ui.get_ssh_prompt_fields().row_count(), 0);
}

async fn changed_host(stage: &Stage<'_>, server: &Server, lab: &Lab, id: &str) {
    let ui = stage.ui;
    let old = format!("{USER}@127.0.0.1:{}", server.port());
    let new = format!("{USER}@localhost:{}", server.port());
    // Another window moves the host to a new address.
    let mut draft = server.draft();
    draft.address = "localhost".into();
    lab.store.update_host(id, draft).await.unwrap();
    let accepted = server.accepted();
    stage.act("connect", id);
    stage.status("Connection failed").await;
    let pane = stage.pane();
    assert_eq!(pane.notice, SshError::HostChanged.message());
    assert_eq!(
        (pane.notice_action, pane.notice_fix),
        ("retry".into(), "edit".into())
    );
    stage
        .until(|| stage.client.host(id).unwrap().address == "localhost")
        .await;

    // The list is current now, as after a sync. Every way to connect asks first.
    let tabs = ui.get_sessions().row_count();
    for (action, arg) in [("connect", id), ("reconnect", pane.id.as_str())] {
        stage.act(action, arg);
        assert_eq!(ui.get_connect_review_from(), old.as_str());
        assert_eq!(ui.get_connect_review_to(), new.as_str());
        stage.rush().await;
        stage.paint("destination-changed");
        assert_eq!(ui.get_connect_review_to(), new.as_str());
        stage.pause().await;
        // The focus is on Cancel.
        stage.press(Key::Return);
        assert_eq!(ui.get_connect_review_to(), "");
        // Nothing is left to confirm.
        stage.act("connect-confirm", "");
    }
    assert_eq!(ui.get_sessions().row_count(), tabs);
    assert_eq!(server.accepted(), accepted);

    // Accepting it connects the same tab, and is remembered.
    stage.act("reconnect", &pane.id);
    stage.act("connect-confirm", "");
    let prompt = stage.asked("host-key", "prompt-moved").await;
    assert!(ui.get_ssh_prompt_target().contains(&new));
    assert_eq!(ui.get_sessions().row_count(), tabs);
    stage.act("ssh-cancel", &prompt);
    stage.status("Connection failed").await;
    stage.act("connect", id);
    assert_eq!(ui.get_connect_review_to(), "");
    let prompt = stage.asked("host-key", "prompt-moved-again").await;
    stage.act("ssh-cancel", &prompt);
    stage.status("Connection failed").await;

    // Editing shows the new destination. Saving another one needs no review, and
    // Retry in the open tab uses it.
    stage.act("edit", id);
    assert_eq!(ui.get_edit_address(), "localhost");
    stage.until(|| !ui.get_edit_loading()).await;
    // The password belonged to the old destination.
    assert!(!ui.get_edit_saved_password());
    ui.set_edit_address("127.0.0.1".into());
    stage.act("save", "");
    stage.until(|| !ui.get_editor_open()).await;
    stage.act("reconnect", &stage.pane().id);
    assert_eq!(ui.get_connect_review_to(), "");
    // The password for this destination is still in memory.
    stage.status("SSH").await;
    assert_eq!(ui.get_status(), format!("Connected to {old}").as_str());
    stage.act("disconnect", &stage.pane().id);

    stage.act("edit", id);
    stage.until(|| !ui.get_edit_loading()).await;
    stage.act("delete", "");
    stage.act("confirm-delete", id);
    stage.until(|| ui.get_status() == "Host deleted").await;
    assert!(!ui.get_editor_open());
    stage.act("reconnect", &stage.pane().id);
    assert_eq!(ui.get_status(), "This host is no longer saved.");
}
