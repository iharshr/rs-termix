//! Drives the controller against the real window markup, without a display.
//! Slint accepts one platform for each process, so one test covers it all.
use super::*;
use crate::{
    account::{Held, Status},
    projects::{Reply, Request, ToolStatus},
    ssh::testing::Lab,
};
use slint::{
    Model, PhysicalSize,
    platform::{
        EventLoopProxy, Platform, WindowAdapter,
        software_renderer::{MinimalSoftwareWindow, RepaintBufferType},
    },
};
use std::{sync::mpsc, time::Duration};

pub(super) type Event = Box<dyn FnOnce() + Send>;
struct Proxy(mpsc::Sender<Event>);
impl EventLoopProxy for Proxy {
    fn quit_event_loop(&self) -> Result<(), slint::EventLoopError> {
        Ok(())
    }
    fn invoke_from_event_loop(&self, event: Event) -> Result<(), slint::EventLoopError> {
        self.0
            .send(event)
            .map_err(|_| slint::EventLoopError::EventLoopTerminated)
    }
}
/// The window of the test, and whether a component took it.
struct Headless(Rc<MinimalSoftwareWindow>, mpsc::Sender<Event>, Cell<bool>);
impl Platform for Headless {
    fn create_window_adapter(&self) -> Result<Rc<dyn WindowAdapter>, slint::PlatformError> {
        // The tray icon gets one of its own, and does not replace what is painted.
        if self.2.replace(true) {
            return Ok(MinimalSoftwareWindow::new(RepaintBufferType::NewBuffer));
        }
        Ok(self.0.clone())
    }
    fn new_event_loop_proxy(&self) -> Option<Box<dyn EventLoopProxy>> {
        Some(Box::new(Proxy(self.1.clone())))
    }
}

/// Lay out and paint the page at the smallest and the usual window size. Returns the
/// usual one. Set `RS_TERMIX_TEST_SHOTS` to a folder to look at the images.
pub(super) fn paint(window: &MinimalSoftwareWindow, name: &str) -> Vec<slint::Rgb8Pixel> {
    let mut last = vec![];
    for (width, height) in [(760, 520), (1280, 800)] {
        last = paint_at(window, name, width, height);
    }
    last
}

pub(super) fn paint_at(
    window: &MinimalSoftwareWindow,
    name: &str,
    width: u32,
    height: u32,
) -> Vec<slint::Rgb8Pixel> {
    window.set_size(PhysicalSize::new(width, height));
    let mut pixels = vec![slint::Rgb8Pixel::default(); (width * height) as usize];
    for _ in 0..2 {
        slint::platform::update_timers_and_animations();
        window.request_redraw();
        window.draw_if_needed(|renderer| {
            renderer.render(&mut pixels, width as usize);
        });
    }
    assert!(pixels.iter().any(|p| *p != pixels[0]), "{name} is blank");
    if let Ok(dir) = std::env::var("RS_TERMIX_TEST_SHOTS") {
        let mut out = format!("P6 {width} {height} 255\n").into_bytes();
        out.extend(pixels.iter().flat_map(|p| [p.r, p.g, p.b]));
        std::fs::write(format!("{dir}/{name}-{width}.ppm"), out).unwrap();
    }
    pixels
}

/// Run queued UI events until `done`.
pub(super) async fn until(events: &mpsc::Receiver<Event>, done: impl Fn() -> bool) {
    for _ in 0..1000 {
        while let Ok(event) = events.try_recv() {
            event();
        }
        if done() {
            return;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    panic!("the window did not settle");
}

fn held(review: &str) -> Held {
    let host = rs_termix_sync::Profile {
        id: "a".into(),
        name: "Lab".into(),
        address: "here.invalid".into(),
        port: 22,
        username: "demo".into(),
        folder: String::new(),
        tags: vec![],
        pinned: false,
    };
    Held {
        review: review.into(),
        label: "Lab".into(),
        deleted: true,
        edited: false,
        local: Some(host),
        remote: None,
        key: true,
        scripts: 2,
        folders: 0,
        remote_scripts: 0,
        remote_folders: 0,
    }
}

fn job(action: &str, output: &str, running: bool) -> Reply {
    Reply {
        job: "job".into(),
        running,
        detail: format!("{action} detail"),
        output: output.into(),
        ..Default::default()
    }
}

#[tokio::test]
async fn window_follows_sync_projects_docker_and_diagnostics() {
    let window = MinimalSoftwareWindow::new(RepaintBufferType::NewBuffer);
    let (sender, events) = mpsc::channel();
    slint::platform::set_platform(Box::new(Headless(window.clone(), sender, Cell::new(false))))
        .unwrap();
    let temp = tempfile::tempdir().unwrap();
    // Loopback only: no home directory and no agent.
    let lab = Lab::new(crate::ssh::testing::options()).await;
    let db = lab.db();
    let ui = MainWindow::new().unwrap();
    let client = Client::with_engine(
        &ui,
        lab.store.clone(),
        vec![],
        db.clone(),
        lab.engine.clone(),
    );
    client.watch_prompts();
    client.install_network(&ui);
    let controller = client.clone();
    ui.on_navigate(move |page| {
        let ui = controller.ui.upgrade().unwrap();
        controller.workspace_action(&ui, "open-page", &page);
    });
    let controller = client.clone();
    ui.on_action(move |action, arg| {
        let ui = controller.ui.upgrade().unwrap();
        controller.action(&ui, &action, &arg);
    });
    client.install_terminal_input(&ui);
    client.show_hosts(&ui, "", 0);
    client.workspace_action(&ui, "open-page", "dashboard");
    ui.show().unwrap();

    // Held changes: listed, kept while unchanged, and a stale confirmation is dropped.
    let status = |held: Vec<Held>| Status {
        login: "demo".into(),
        automatic: true,
        held,
        ..Default::default()
    };
    client.action(&ui, "account-open", "");
    until(&events, || !ui.get_account_request_busy()).await;
    client.account_status(&ui, status(vec![held("r1"), held("r2")]));
    assert_eq!(ui.get_account_held().row_count(), 2);
    ui.set_account_hold_confirm("accept:r1".into());
    paint(&window, "held");
    let shown = ui.get_account_held();
    client.account_status(&ui, status(vec![held("r1"), held("r2")]));
    assert!(ui.get_account_held() == shown);
    assert_eq!(ui.get_account_hold_confirm(), "accept:r1");
    client.account_status(&ui, status(vec![held("r3")]));
    assert_eq!(ui.get_account_held().row_count(), 1);
    assert_eq!(ui.get_account_hold_confirm(), "");

    // A refused decision explains itself and reloads the held changes.
    client.action(&ui, "account-accept-theirs", "r1");
    assert!(ui.get_account_request_busy());
    until(&events, || {
        !ui.get_account_request_busy() && ui.get_account_held().row_count() == 0
    })
    .await;
    assert!(ui.get_account_detail().contains("Enable sync first"));
    paint(&window, "account");

    // Missing tools.
    client.action(&ui, "project-open", "");
    until(&events, || {
        !ui.get_project_checking_tools() && !ui.get_project_busy()
    })
    .await;
    assert!(ui.get_project_tool_status().contains("Terraform"));
    let tool = |name: &str, found| ToolStatus {
        name: name.into(),
        found,
        ..Default::default()
    };
    client.project_show_tools(
        &ui,
        &[
            tool("terraform", true),
            tool("ansible-playbook", false),
            tool("git", true),
        ],
    );
    assert_eq!(
        ui.get_project_tool_status(),
        "Terraform found  ·  Ansible not found  ·  Git found"
    );
    assert!(ui.get_project_no_ansible() && !ui.get_project_no_terraform());

    let request = |action: &str| Request {
        action: action.into(),
        ticket: "ticket".into(),
        ..Default::default()
    };
    // Opening a folder selects no file, and neither does a file that cannot be read.
    let folder = Reply {
        files: vec!["inventory.ini".into(), "site.yml".into()],
        ..Default::default()
    };
    client.project_reply(&ui, request("connect"), folder);
    paint(&window, "projects-opened");
    assert_eq!(ui.get_project_index(), -1);
    client.action(&ui, "project-read", "site.yml");
    ui.set_project_index(1);
    until(&events, || !ui.get_project_busy()).await;
    paint(&window, "projects-unread");
    assert_eq!(
        (ui.get_project_file(), ui.get_project_index()),
        ("".into(), -1)
    );
    let read = Request {
        file: "site.yml".into(),
        ..request("read")
    };
    client.project_reply(&ui, read, Reply::default());
    paint(&window, "projects-read");
    assert_eq!(ui.get_project_index(), 1);

    // A plan may be closed over, an apply asks first and can be cancelled.
    ui.set_project_file("main.tf".into());
    client.project_state.borrow_mut().start("plan");
    client.project_reply(&ui, request("plan"), job("plan", "", true));
    assert!(client.may_close(&ui));
    client.project_reply(&ui, request("status"), job("plan", "No changes.\n", false));
    assert_eq!(ui.get_project_output(), "No changes.\n");
    assert_eq!(ui.get_project_running(), "");

    client.project_state.borrow_mut().start("apply");
    client.project_reply(&ui, request("apply"), job("apply", "", true));
    assert!(ui.get_project_show_output());
    assert_eq!(ui.get_project_output(), "");
    assert_eq!(ui.get_project_running(), "apply");
    assert_eq!(ui.get_project_running_name(), "terraform apply");
    let log: String = (0..80)
        .map(|i| format!("resource[{i}]: Creating...\n"))
        .collect();
    client.project_reply(&ui, request("status"), job("apply", &log, true));
    let before = paint(&window, "projects");
    let log = format!("{log}{log}Still creating...\n");
    client.project_reply(&ui, request("status"), job("apply", &log, true));
    let after = paint(&window, "projects-more");
    // The output follows its end, so the visible lines moved.
    let lines = |frame: &[slint::Rgb8Pixel]| {
        (225..500)
            .flat_map(|y| frame[y * 1280 + 360..y * 1280 + 560].to_vec())
            .collect::<Vec<_>>()
    };
    assert!(lines(&before) != lines(&after));
    assert!(!client.may_close(&ui));
    assert_eq!(ui.get_close_warning(), "apply");
    let (text, button) = projects::closing("apply", projects::CAN_INTERRUPT);
    assert_eq!(ui.get_close_warning_text(), text);
    assert_eq!(ui.get_close_warning_button(), button);
    paint(&window, "closing");
    let (text, button) = projects::closing("apply", false);
    ui.set_close_warning_text(text.into());
    ui.set_close_warning_button(button.into());
    paint(&window, "closing-uninterruptible");
    // Escape keeps the window open, also once a button has the focus.
    let press = |key: slint::platform::Key| {
        let text = slint::SharedString::from(key);
        use slint::platform::WindowEvent::{KeyPressed, KeyReleased};
        ui.window()
            .dispatch_event(KeyPressed { text: text.clone() });
        ui.window().dispatch_event(KeyReleased { text });
    };
    ui.window()
        .dispatch_event(slint::platform::WindowEvent::WindowActiveChanged(true));
    for tabs in 0..3 {
        assert!(!client.may_close(&ui));
        paint(&window, &format!("closing-tab-{tabs}"));
        for _ in 0..tabs {
            press(slint::platform::Key::Tab);
        }
        paint(&window, &format!("closing-tabbed-{tabs}"));
        press(slint::platform::Key::Escape);
        assert_eq!(ui.get_close_warning(), "", "after {tabs} tabs");
    }
    // Keep open has the focus from the start.
    assert!(!client.may_close(&ui));
    paint(&window, "closing-focus");
    press(slint::platform::Key::Return);
    assert_eq!(ui.get_close_warning(), "");
    assert!(!client.may_close(&ui));
    // This engine never started the job, so cancelling reports that.
    client.action(&ui, "project-stop", "");
    assert!(ui.get_project_stopping());
    until(&events, || !ui.get_project_stopping()).await;
    assert!(ui.get_project_detail().contains("Unknown or superseded"));
    // The end of the job withdraws the question.
    client.project_reply(&ui, request("status"), job("apply", "Done\n", false));
    assert_eq!(ui.get_close_warning(), "");
    assert!(client.may_close(&ui));
    // Refreshing the form, which also ends a discard, brings the editor back.
    assert!(ui.get_project_show_output());
    client.project_reply(&ui, request("inspect"), Reply::default());
    assert!(!ui.get_project_show_output());
    assert_eq!(ui.get_project_output(), "Done\n");
    client.project_state.borrow_mut().start("run");
    assert!(!client.may_close(&ui));
    client.closing.set(true);
    assert!(client.may_close(&ui));
    ui.set_close_warning("".into());

    // Docker shows that it is working, and a poll does not swallow a cancel.
    client.workspace_action(&ui, "open-page", "docker");
    ui.set_docker_busy(true);
    paint(&window, "docker-loading");
    ui.set_docker_running(true);
    client.docker_state.borrow_mut().set_job("job");
    paint(&window, "docker-running");
    client.action(&ui, "docker-stop", "a");
    assert!(ui.get_docker_busy() && ui.get_docker_detail().is_empty());
    client.action(&ui, "docker-cancel", "");
    until(&events, || !ui.get_docker_busy()).await;
    assert!(!ui.get_docker_detail().is_empty());
    // A new request does not show the old error while it runs.
    client.action(&ui, "docker-refresh", "");
    assert!(ui.get_docker_busy());
    assert_eq!(ui.get_docker_detail(), "");
    until(&events, || !ui.get_docker_busy()).await;

    // The strip shows the open tab, and Previous tabs reaches the others.
    client.workspace_action(&ui, "open-page", "network");
    paint_at(&window, "tabs-settle", 760, 520);
    let strip = |name: &str| {
        let shown = paint_at(&window, name, 760, 520);
        let rows = shown.chunks(760).take(38);
        rows.flat_map(|row| row[389..570].to_vec())
            .collect::<Vec<_>>()
    };
    let open = strip("tabs-open");
    let active = slint::Rgb8Pixel::new(0x30, 0x22, 0x17);
    assert!(open.iter().filter(|p| **p == active).count() > 500);
    let position = slint::LogicalPosition::new(400.0, 19.0);
    let button = slint::platform::PointerEventButton::Left;
    ui.window()
        .dispatch_event(slint::platform::WindowEvent::PointerPressed { position, button });
    ui.window()
        .dispatch_event(slint::platform::WindowEvent::PointerReleased { position, button });
    let previous = strip("tabs-previous");
    assert!(previous.iter().filter(|p| **p == active).count() < 500);
    client.workspace_action(&ui, "open-page", "docker");
    let again = strip("tabs-again");
    assert!(again.iter().filter(|p| **p == active).count() > 500);

    ssh_tests::surface(&window, &events, &ui, &client, &lab).await;

    // Diagnostics.
    let file = temp.path().join("report.txt");
    let saved = save_diagnostics(&db, &file).await;
    assert!(diagnostics_notice(Some(saved)).ends_with("report.txt"));
    assert!(std::fs::read_to_string(&file).unwrap().len() > 100);
    let failed = save_diagnostics(&db, &temp.path().join("missing/report.txt")).await;
    assert!(diagnostics_notice(Some(failed)).starts_with("Could not save"));
}

#[test]
fn a_terminal_keeps_ctrl_q() {
    let control = ModifiersState::CONTROL;
    let both = control | ModifiersState::SHIFT;
    let other_systems = !cfg!(target_os = "macos");
    assert_eq!(quits("q", control, false), other_systems);
    assert_eq!(quits("Q", both, true), other_systems);
    assert!(!quits("q", control, true));
    assert!(!quits("Q", both, false));
    assert!(!quits("q", ModifiersState::empty(), false));
    assert!(!quits("w", control, false));
}
