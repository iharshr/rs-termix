//! The SSH surface against the engine's loopback server. Called by the one
//! window test, because Slint accepts one platform for each process.
use super::{
    tests::{Event, paint, paint_at, shots, until},
    *,
};
use crate::ssh::{
    Answer, Field, OpensshRecord, PromptKind, Purpose, SecretKind, SshError, Target,
    testing::{Account, Lab, Reply, Server},
};
use slint::{
    Model, SharedString,
    platform::{Key, WindowEvent, software_renderer::MinimalSoftwareWindow},
};
use std::{
    collections::HashMap,
    sync::{
        Arc, Mutex,
        atomic::{AtomicU16, Ordering},
        mpsc,
    },
    time::Duration,
};

pub(super) struct Stage<'a> {
    pub(super) window: &'a MinimalSoftwareWindow,
    pub(super) events: &'a mpsc::Receiver<Event>,
    pub(super) ui: &'a MainWindow,
    pub(super) client: &'a Client,
    /// The last text of each terminal, by tab id. A reply may come from
    /// another thread.
    pub(super) texts: Arc<Mutex<HashMap<String, String>>>,
}
impl Stage<'_> {
    pub(super) fn act(&self, action: &str, arg: &str) {
        self.client.action(self.ui, action, arg);
    }
    #[track_caller]
    pub(super) fn until(&self, done: impl Fn() -> bool) -> impl Future<Output = ()> {
        until(self.events, done)
    }
    /// Ask for the text of the terminal pane, and return what the last reply
    /// had. A reply that does not come at once is seen by the next look, so
    /// this belongs in `until`, which runs the event loop between two looks.
    pub(super) fn screen(&self) -> String {
        let id = self.pane().id;
        self.ask_text(&id);
        let last = self.texts.lock().unwrap().get(id.as_str()).cloned();
        last.unwrap_or_default()
    }
    /// The one place that asks for a terminal's text. The worker of the
    /// terminal answers into the cache.
    fn ask_text(&self, id: &str) {
        let (texts, key) = (self.texts.clone(), id.to_owned());
        self.client.ask_terminal_text(
            id,
            Box::new(move |text| {
                texts.lock().unwrap().insert(key, text);
            }),
        );
    }
    /// Run what the terminals have sent, then paint.
    pub(super) fn settle(&self) {
        self.client.sync_terminals(self.ui);
        self.client.settle_terminals();
        while let Ok(event) = self.events.try_recv() {
            event();
        }
    }
    pub(super) fn paint(&self, name: &str) {
        self.settle();
        paint(self.window, name);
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
        texts: Default::default(),
    };
    let server = Server::start(Account::password("synthetic-1")).await;
    let id = terminal_tests::editor_and_terminal(&stage, &server, lab).await;
    terminal_tests::changed_key(&stage, &server, lab).await;
    hosts_tests::connection_test(&stage, &server, &id).await;
    hosts_tests::stored_choices(&stage, &server, lab, &id).await;
    hosts_tests::typed_passwords(&stage, &server).await;
    tools(&stage, &server, lab, &id).await;
    tunnels(&stage, &server, lab, &id).await;
    other_questions(&stage, lab).await;
    focus_stays_inside(&stage, lab, &id).await;
    hosts_tests::changed_host(&stage, &server, lab, &id).await;
    network::tests::vpn(&stage, &server, lab).await;
    // New headless cases of each pane go into these, in its own file.
    files_tests::more(&stage, lab).await;
    docker_tests::more(&stage, lab).await;
    dashboard_tests::more(&stage, lab).await;
    terminal_tests::more(&stage, lab).await;
    hosts_tests::more(&stage, lab).await;
    account_tests::more(&stage, lab).await;
}

async fn tools(stage: &Stage<'_>, server: &Server, lab: &Lab, id: &str) {
    let (ui, client) = (stage.ui, stage.client);
    files_tests::listing(stage, server, id).await;

    server.on_exec(|line| {
        // Docker asks the server which engine it has before any operation.
        if line.contains(":rs-termix-engine") {
            Reply::text(
                ":rs-termix-engine\ndocker\ndocker\ndefault\nplain\nunix:///var/run/docker.sock\n[\"29.1.0\",\"Engine\"]\n",
            )
        } else {
            Reply::text("")
        }
    });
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
    files_tests::changed_key(stage, id).await;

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

    docker_tests::changed_key(stage, server).await;
    // The tunnel and the terminal that were refused before follow.
    stage.until(|| !client.network_busy()).await;
    assert_eq!(tunnel().state, "Failed");
    assert!(!tunnel().key_changed && tunnel().button == "Try again");
    let notices = ui.get_panes();
    assert!(notices.iter().all(|pane| pane.notice_fix != "host-key"));

    // Files, tunnels and Docker ask through the same dialog.
    docker_tests::sign_in(stage).await;
    files_tests::sign_in(stage, server, lab, id).await;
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
    // A tunnel shows its port, so with images it is the same in every run.
    static NEXT: AtomicU16 = AtomicU16::new(47932);
    let wanted = match shots() {
        Some(_) => NEXT.fetch_add(1, Ordering::SeqCst),
        None => 0,
    };
    let listener = std::net::TcpListener::bind(("127.0.0.1", wanted))
        .unwrap_or_else(|e| panic!("port {wanted} for the test images is not free: {e}"));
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

    docker_tests::cancelled_sign_in(stage, server, lab, id).await;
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
