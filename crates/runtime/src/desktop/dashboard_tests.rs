//! The dashboard and Projects cases of the
//! one window test, on the shared [`Stage`].
use super::{
    ssh_tests::Stage,
    tests::{paint, until},
    *,
};
use crate::{
    projects::{Reply, Request, ToolStatus},
    ssh::testing::Lab,
};

fn job(action: &str, output: &str, running: bool) -> Reply {
    Reply {
        job: "job".into(),
        running,
        detail: format!("{action} detail"),
        output: output.into(),
        ..Default::default()
    }
}

pub(super) async fn projects(stage: &Stage<'_>) {
    let (window, events, ui, client) = (stage.window, stage.events, stage.ui, stage.client);
    // Missing tools.
    client.action(ui, "project-open", "");
    until(events, || {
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
        ui,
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
    client.project_reply(ui, request("connect"), folder);
    paint(window, "projects-opened");
    assert_eq!(ui.get_project_index(), -1);
    client.action(ui, "project-read", "site.yml");
    ui.set_project_index(1);
    until(events, || !ui.get_project_busy()).await;
    paint(window, "projects-unread");
    assert_eq!(
        (ui.get_project_file(), ui.get_project_index()),
        ("".into(), -1)
    );
    let read = Request {
        file: "site.yml".into(),
        ..request("read")
    };
    client.project_reply(ui, read, Reply::default());
    paint(window, "projects-read");
    assert_eq!(ui.get_project_index(), 1);

    // A plan may be closed over, an apply asks first and can be cancelled.
    ui.set_project_file("main.tf".into());
    client.project_state.borrow_mut().start("plan");
    client.project_reply(ui, request("plan"), job("plan", "", true));
    assert!(client.may_close(ui));
    client.project_reply(ui, request("status"), job("plan", "No changes.\n", false));
    assert_eq!(ui.get_project_output(), "No changes.\n");
    assert_eq!(ui.get_project_running(), "");

    client.project_state.borrow_mut().start("apply");
    client.project_reply(ui, request("apply"), job("apply", "", true));
    assert!(ui.get_project_show_output());
    assert_eq!(ui.get_project_output(), "");
    assert_eq!(ui.get_project_running(), "apply");
    assert_eq!(ui.get_project_running_name(), "terraform apply");
    let log: String = (0..80)
        .map(|i| format!("resource[{i}]: Creating...\n"))
        .collect();
    client.project_reply(ui, request("status"), job("apply", &log, true));
    let before = paint(window, "projects");
    let log = format!("{log}{log}Still creating...\n");
    client.project_reply(ui, request("status"), job("apply", &log, true));
    let after = paint(window, "projects-more");
    // The output follows its end, so the visible lines moved.
    let lines = |frame: &[slint::Rgb8Pixel]| {
        (225..500)
            .flat_map(|y| frame[y * 1280 + 360..y * 1280 + 560].to_vec())
            .collect::<Vec<_>>()
    };
    assert!(lines(&before) != lines(&after));
    assert!(!client.may_close(ui));
    assert_eq!(ui.get_close_warning(), "apply");
    let (text, button) = projects::closing("apply", projects::CAN_INTERRUPT);
    assert_eq!(ui.get_close_warning_text(), text);
    assert_eq!(ui.get_close_warning_button(), button);
    paint(window, "closing");
    let (text, button) = projects::closing("apply", false);
    ui.set_close_warning_text(text.into());
    ui.set_close_warning_button(button.into());
    paint(window, "closing-uninterruptible");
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
        assert!(!client.may_close(ui));
        paint(window, &format!("closing-tab-{tabs}"));
        for _ in 0..tabs {
            press(slint::platform::Key::Tab);
        }
        paint(window, &format!("closing-tabbed-{tabs}"));
        press(slint::platform::Key::Escape);
        assert_eq!(ui.get_close_warning(), "", "after {tabs} tabs");
    }
    // Keep open has the focus from the start.
    assert!(!client.may_close(ui));
    paint(window, "closing-focus");
    press(slint::platform::Key::Return);
    assert_eq!(ui.get_close_warning(), "");
    assert!(!client.may_close(ui));
    // This engine never started the job, so cancelling reports that.
    client.action(ui, "project-stop", "");
    assert!(ui.get_project_stopping());
    until(events, || !ui.get_project_stopping()).await;
    assert!(ui.get_project_detail().contains("Unknown or superseded"));
    // The end of the job withdraws the question.
    client.project_reply(ui, request("status"), job("apply", "Done\n", false));
    assert_eq!(ui.get_close_warning(), "");
    assert!(client.may_close(ui));
    // Refreshing the form, which also ends a discard, brings the editor back.
    assert!(ui.get_project_show_output());
    client.project_reply(ui, request("inspect"), Reply::default());
    assert!(!ui.get_project_show_output());
    assert_eq!(ui.get_project_output(), "Done\n");
    client.project_state.borrow_mut().start("run");
    assert!(!client.may_close(ui));
    client.closing.set(true);
    assert!(client.may_close(ui));
    ui.set_close_warning("".into());
    client.closing.set(false);

    // Let the polls that earlier replies scheduled end first.
    let settled = || async {
        tokio::time::sleep(std::time::Duration::from_millis(600)).await;
        slint::platform::update_timers_and_animations();
        until(events, || !ui.get_project_busy()).await;
    };
    settled().await;
    let running = |action: &str| {
        client.project_state.borrow_mut().start(action);
        ui.set_project_running(action.into());
    };
    // A lost status poll says nothing about the apply: warn on, and ask again.
    running("apply");
    ui.set_project_detail("".into());
    client.project_lost(ui, true);
    assert_eq!(ui.get_project_running(), "apply");
    assert!(ui.get_project_busy() && !client.may_close(ui));
    settled().await;
    // The next poll was sent, and this engine does not know the job.
    assert!(ui.get_project_detail().contains("Unknown or superseded"));
    assert_eq!(ui.get_project_running(), "");
    // Any other lost request has nothing left that would poll.
    running("apply");
    client.project_lost(ui, false);
    assert_eq!(ui.get_project_running(), "");
    assert!(!ui.get_project_busy() && client.may_close(ui));

    // Enter does not confirm the Apply question: the focus is on Cancel.
    let mut review = Reply {
        ticket: "ticket".into(),
        ..Default::default()
    };
    review.plan.get_or_insert_with(Default::default).delete = 1;
    let apply = Request {
        ticket: String::new(),
        ..request("apply")
    };
    client.project_reply(ui, apply, review);
    assert!(ui.get_project_review().contains("destroys 1"));
    paint(window, "projects-apply");
    // Keys count only after the question has been up for a moment.
    settled().await;
    paint(window, "projects-apply-armed");
    press(slint::platform::Key::Return);
    paint(window, "projects-apply-cancelled");
    assert_eq!(ui.get_project_review(), "");
    assert!(client.project_state.borrow().changing().is_none());
}

/// Runs last, after every other case of the shared window. Start a server of
/// your own: the host of the earlier cases is deleted by now.
pub(super) async fn more(_stage: &Stage<'_>, _lab: &Lab) {}
