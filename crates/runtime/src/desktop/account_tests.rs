//! The account and sync cases of the one window test,
//! on the shared [`Stage`].
use super::{
    AccountUi, AssistantUi, MainWindow, ScriptsUi, ShellUi, hosts_tests,
    keys_tests::{BOTH, chord, press},
    notice::Notice as _,
    ssh_tests::Stage,
    tests::{paint, paint_at, until},
};
use crate::{
    account::{Held, Status},
    ssh::testing::Lab,
};
use i_slint_backend_testing::{AccessibleRole, ElementHandle};
use slint::{
    ComponentHandle, Model,
    platform::{Key, WindowEvent},
};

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

/// Held sync changes, and a decision that is refused.
pub(super) async fn held_changes(stage: &Stage<'_>) {
    let (window, events, ui, client) = (stage.window, stage.events, stage.ui, stage.client);
    // Held changes: listed, kept while unchanged, and a stale confirmation is dropped.
    let status = |held: Vec<Held>| Status {
        login: "demo".into(),
        automatic: true,
        held,
        ..Default::default()
    };
    client.action(ui, "account-open", "");
    until(events, || !ui.get_account_request_busy()).await;
    client.account_status(ui, status(vec![held("r1"), held("r2")]));
    assert_eq!(ui.get_account_held().row_count(), 2);
    // The pane is built at the first paint, and it starts without a question.
    paint(window, "held");
    ui.set_account_hold_confirm("accept:r1".into());
    paint(window, "held");
    let shown = ui.get_account_held();
    client.account_status(ui, status(vec![held("r1"), held("r2")]));
    assert!(ui.get_account_held() == shown);
    assert_eq!(ui.get_account_hold_confirm(), "accept:r1");
    client.account_status(ui, status(vec![held("r3")]));
    assert_eq!(ui.get_account_held().row_count(), 1);
    assert_eq!(ui.get_account_hold_confirm(), "");

    // A refused decision explains itself and reloads the held changes. A paint may
    // have started the page's own poll, during which the buttons are disabled.
    let idle = || !ui.get_account_request_busy();
    until(events, idle).await;
    client.action(ui, "account-accept-theirs", "r1");
    assert!(ui.get_account_request_busy());
    until(events, || {
        !ui.get_account_request_busy() && ui.get_account_held().row_count() == 0
    })
    .await;
    let page = ui.global::<AccountUi>();
    assert!(page.get_failure().contains("Enable sync first"));
    assert_eq!(page.get_acting(), "");
    paint(window, "account");

    // The page's own poll and a queued settings save leave it; a dismissed one
    // comes back when the same thing fails again.
    until(events, idle).await;
    client.action(ui, "account-poll", "");
    client.action(ui, "account-settings", "");
    until(events, idle).await;
    assert!(page.get_failure().contains("Enable sync first"));
    page.set_failure("".into());
    until(events, idle).await;
    client.action(ui, "account-keep-mine", "r1");
    until(events, idle).await;
    assert!(page.get_failure().contains("Enable sync first"));
    page.set_failure("".into());

    held_question(stage, &status).await;
}

/// The one question before a held change: named, Cancel first, gone with the change.
async fn held_question(stage: &Stage<'_>, status: &impl Fn(Vec<Held>) -> Status) {
    let (window, ui, client) = (stage.window, stage.ui, stage.client);
    let page = ui.global::<AccountUi>();
    let show = |held: Vec<Held>| {
        client.account_status(ui, status(held));
        paint_at(window, "account-held", 1280, 800);
    };
    let find = |name: &str| {
        let found = ElementHandle::find_by_accessible_label(ui, name).next();
        found.unwrap_or_else(|| panic!("no {name}"))
    };
    let press = |name: &str| find(name).invoke_accessible_default_action();
    // The service's own status may replace the made-up one after any paint, so it
    // is shown again right before the card is pressed.
    let ask = async |card: &str, change: Held| {
        stage.until(|| !ui.get_account_request_busy()).await;
        client.account_status(ui, status(vec![change]));
        press(card);
    };
    // Open a question and paint until its verb may work, with no poll in the way.
    let armed = async |card: &str, change: fn() -> Held| {
        for _ in 0..5 {
            ask(card, change()).await;
            // The page's own poll does not start while this paints. A request
            // that already runs is left alone.
            let idle = !ui.get_account_request_busy();
            if idle {
                client.account_pending.set(true);
            }
            paint_at(window, "account-question", 1280, 800);
            // Without test images the clock is the real one.
            tokio::time::sleep(std::time::Duration::from_millis(600)).await;
            paint_at(window, "account-question", 1280, 800);
            if idle {
                client.account_pending.set(false);
            }
            if !ui.get_account_request_busy() && !page.get_hold_confirm().is_empty() {
                return;
            }
            page.set_hold_confirm("".into());
            paint_at(window, "account-held", 1280, 800);
        }
        panic!("the page's own poll was always in the way");
    };
    show(vec![held("r4")]);
    ask("Accept theirs · Lab", held("r4")).await;
    assert_eq!(page.get_hold_confirm(), "accept:r4");
    let question = page.get_question();
    assert_eq!(
        question.row_data(0).unwrap(),
        "Remove this host, its private key and 2 saved scripts from this device?"
    );
    assert_eq!(question.row_data(2).unwrap(), "Remove and accept");
    // At once the verb does nothing: a double click on the card cannot answer.
    assert!(!ui.get_account_request_busy());
    press("Remove and accept");
    assert_eq!(page.get_acting(), "", "answered by the second click");
    assert_eq!(page.get_hold_confirm(), "accept:r4");
    paint_at(window, "account-question", 1280, 800);
    // Cancel has the focus, so Enter cancels and nothing is asked of the service.
    stage.press(Key::Return);
    assert_eq!(page.get_hold_confirm(), "");
    assert_eq!(page.get_acting(), "", "nothing was decided");

    paint_at(window, "account-held", 1280, 800);
    armed("Accept theirs · Lab", || held("r4")).await;
    press("Remove and accept");
    assert_eq!(page.get_acting(), "account-accept-theirs");

    let theirs_too = || Held {
        remote_scripts: 1,
        ..held("r5")
    };
    stage.until(|| !ui.get_account_request_busy()).await;
    page.set_failure("".into());
    show(vec![theirs_too()]);
    armed("Keep mine · Lab", theirs_too).await;
    assert_eq!(page.get_hold_confirm(), "keep:r5");
    press("Remove and keep mine");
    assert_eq!(page.get_acting(), "account-keep-mine");

    stage.until(|| !ui.get_account_request_busy()).await;
    page.set_failure("".into());
    show(vec![held("r4")]);
    armed("Accept theirs · Lab", || held("r4")).await;
    // Keeps the page's own poll from starting and disabling "Sync now", which the
    // keys below look for.
    client.account_pending.set(true);
    show(vec![]);
    assert_eq!(page.get_hold_confirm(), "");
    // The card is gone, so the heading has the focus and Tab goes on from there.
    paint_at(window, "account-held", 1280, 800);
    client.account_pending.set(false);
    stage.press(Key::Tab);
    stage.press(Key::Return);
    assert_eq!(page.get_acting(), "account-sync");
    stage.until(|| !ui.get_account_request_busy()).await;
    page.set_failure("".into());
    show(vec![held("r4")]);
    assert_eq!(page.get_hold_confirm(), "", "it must not reopen by itself");
    show(vec![]);
}

/// The message with these words, if it shows.
fn toast(ui: &MainWindow, text: &str) -> Option<ElementHandle> {
    ElementHandle::find_by_accessible_label(ui, text)
        .find(|found| found.accessible_role() == Some(AccessibleRole::Groupbox))
}

/// With a question open in the page of `tab`, the program's keys do nothing and
/// messages wait. Escape closes the question, and both work again.
fn holds_the_shell(stage: &Stage<'_>, tab: &str) {
    let (window, ui) = (stage.window, stage.ui);
    let open = || ui.get_workspace_tabs().iter().any(|t| t.id == tab);
    for toast in ui.get_toasts().iter().collect::<Vec<_>>() {
        ui.invoke_toast_dismissed(toast.id);
    }
    chord(stage, BOTH, "K");
    assert!(!ui.get_palette_open(), "{tab}: the palette over a question");
    chord(stage, BOTH, "W");
    assert!(open(), "{tab}: the tab closed under its question");
    ui.say("Held back".into());
    paint_at(window, "question-held", 1280, 800);
    assert!(toast(ui, "Held back").is_none(), "{tab}: a message shows");
    press(stage, Key::Escape);
    paint_at(window, "question-closed", 1280, 800);
    assert!(toast(ui, "Held back").is_some(), "{tab}: no message");
    for toast in ui.get_toasts().iter().collect::<Vec<_>>() {
        ui.invoke_toast_dismissed(toast.id);
    }
    chord(stage, BOTH, "K");
    assert!(ui.get_palette_open(), "{tab}: the palette stays shut");
    press(stage, Key::Escape);
    paint_at(window, "question-closed", 1280, 800);
    chord(stage, BOTH, "W");
    assert!(!open(), "{tab}: the tab stays");
}

/// The shell counts the question about a held change.
async fn account_question_holds(stage: &Stage<'_>) {
    let (window, ui, client) = (stage.window, stage.ui, stage.client);
    client.action(ui, "account-open", "");
    stage.until(|| !ui.get_account_request_busy()).await;
    let status = Status {
        login: "demo".into(),
        automatic: true,
        held: vec![held("r7")],
        ..Default::default()
    };
    // New settings are sent off, and the reply replaces the made-up status. The
    // same settings again are not.
    client.account_status(ui, status.clone());
    stage.until(|| !ui.get_account_request_busy()).await;
    client.account_status(ui, status);
    assert!(!ui.get_account_request_busy());
    // Neither a poll nor another status comes in between.
    client.account_pending.set(true);
    paint_at(window, "account-held", 1280, 800);
    let card = ElementHandle::find_by_accessible_label(ui, "Accept theirs · Lab").next();
    card.expect("card").invoke_accessible_default_action();
    paint_at(window, "account-question", 1280, 800);
    assert_eq!(ui.get_account_hold_confirm(), "accept:r7");
    holds_the_shell(stage, "account");
    client.account_pending.set(false);
}

/// A host with these saved scripts, and its open Scripts tab.
async fn scripts_tab(
    stage: &Stage<'_>,
    name: &str,
    scripts: &[(&str, &str)],
) -> (rs_termix_core::Host, String) {
    let (ui, client) = (stage.ui, stage.client);
    let host = client
        .store
        .add_host(
            serde_json::from_value(serde_json::json!({
                "name": name, "address": format!("{name}.invalid"), "username": "demo"
            }))
            .unwrap(),
        )
        .await
        .unwrap();
    for (name, command) in scripts {
        let script = rs_termix_core::NewScript {
            name: (*name).into(),
            command: (*command).into(),
            directory: String::new(),
        };
        client.store.save_script(&host, None, script).await.unwrap();
    }
    let id = format!("scripts:{}", host.id);
    client.load_scripts(ui, host.clone(), None);
    let count = scripts.len();
    stage
        .until(|| {
            let rows = ui.get_script_panels();
            rows.iter().any(|row| {
                row.id == id.as_str() && !row.script_busy && row.script_names.row_count() == count
            })
        })
        .await;
    (host, id)
}

/// The shell counts the question before a script is deleted.
async fn delete_question_holds(stage: &Stage<'_>) {
    let (window, ui, client) = (stage.window, stage.ui, stage.client);
    let (host, id) = scripts_tab(stage, "held-delete", &[("Uptime", "uptime")]).await;
    client.tool_action(ui, &id, "script-select", "0");
    paint_at(window, "scripts-review", 1280, 800);
    client.tool_action(ui, &id, "script-remove", "");
    paint_at(window, "scripts-delete", 1280, 800);
    holds_the_shell(stage, &id);
    client.store.delete_host(&host.id).await.unwrap();
}

/// A changed draft is not dropped without a question.
async fn script_drafts(stage: &Stage<'_>) {
    let (window, ui, client) = (stage.window, stage.ui, stage.client);
    let two = [("Disk usage", "df -h"), ("Uptime", "uptime")];
    let (host, id) = scripts_tab(stage, "drafts", &two).await;
    let row = || {
        let rows = ui.get_script_panels();
        let found = rows.iter().find(|row| row.id == id.as_str());
        found.unwrap_or_default()
    };
    let paint = || paint_at(window, "scripts-draft", 1280, 800);
    let button = |name: &str| {
        ElementHandle::find_by_accessible_label(ui, name)
            .find(|found| found.accessible_role() == Some(AccessibleRole::Button))
    };
    let press_button = |name: &str| {
        let found = button(name).unwrap_or_else(|| panic!("no {name}"));
        found.invoke_accessible_default_action();
        paint();
    };
    let asked = |title: &str| {
        ElementHandle::find_by_accessible_label(ui, title)
            .next()
            .is_some()
    };
    let change = || {
        let field = ElementHandle::find_by_accessible_label(ui, "Name")
            .find(|found| found.accessible_role() == Some(AccessibleRole::TextInput))
            .expect("name");
        let (at, size) = (field.absolute_position(), field.size());
        stage.click(at.x + size.width / 2.0, at.y + size.height / 2.0);
        stage.write("x");
        row().script_name.to_string()
    };
    let edit = || {
        client.tool_action(ui, &id, "script-select", "0");
        client.tool_action(ui, &id, "script-edit", "");
        paint();
    };

    // Unchanged, it is left without a question.
    edit();
    press_button("Uptime");
    assert_eq!(row().script_name, "Uptime");
    assert_eq!(row().script_mode, "review");

    edit();
    let draft = change();
    assert_ne!(draft, "Disk usage");
    press_button("Uptime");
    assert!(asked("Discard changes to Disk usage?"), "dropped unasked");
    assert_eq!(row().script_name, draft.as_str());
    chord(stage, BOTH, "K");
    assert!(!ui.get_palette_open(), "the palette over the question");
    // "Keep editing" has the focus.
    stage.press(Key::Return);
    paint();
    assert!(!asked("Discard changes to Disk usage?"));
    assert_eq!(row().script_mode, "edit");
    assert_eq!(row().script_name, draft.as_str(), "the draft was lost");
    press_button("Uptime");
    press_button("Keep editing");
    assert_eq!(row().script_name, draft.as_str());

    // "Close tab" from the palette asks, and Return keeps the draft.
    chord(stage, BOTH, "K");
    paint();
    stage.write("close tab");
    stage.press(Key::Return);
    paint();
    paint();
    assert!(asked("Discard changes to Disk usage?"));
    stage.press(Key::Return);
    paint();
    assert!(
        !asked("Discard changes to Disk usage?"),
        "the palette left the focus behind the question"
    );
    assert_eq!(row().script_mode, "edit");
    assert_eq!(row().script_name, draft.as_str(), "the draft was lost");

    // A question left in a hidden tab has the focus when the tab comes back.
    press_button("Uptime");
    client.workspace_action(ui, "workspace-select", "dashboard");
    ui.global::<ShellUi>().invoke_open_pane();
    paint();
    client.workspace_action(ui, "workspace-select", &id);
    ui.global::<ShellUi>().invoke_open_pane();
    paint();
    stage.press(Key::Return);
    paint();
    assert!(
        !asked("Discard changes to Disk usage?"),
        "the question came back without the focus"
    );
    assert_eq!(row().script_name, draft.as_str(), "the draft was lost");

    press_button("Uptime");
    press_button("Discard changes");
    assert_eq!(row().script_mode, "review");
    assert_eq!(row().script_name, "Uptime");

    // "Cancel" and "New script" ask too, and so does a draft of a new one.
    edit();
    change();
    press_button("Cancel");
    assert!(asked("Discard changes to Disk usage?"));
    press_button("Keep editing");
    press_button("New script");
    press_button("Discard changes");
    assert_eq!(row().script_mode, "edit");
    assert_eq!(row().script_name, "");
    let draft = change();
    press_button("Uptime");
    assert!(asked("Discard the new script?"));
    press_button("Keep editing");

    // Quitting and closing the tab go the same way.
    assert!(!client.may_close(ui), "quits over a draft");
    assert!(
        ui.get_close_warning_text().contains("not saved"),
        "{}",
        ui.get_close_warning_text()
    );
    ui.set_close_warning("".into());
    client.workspace_action(ui, "workspace-select", "dashboard");
    paint();
    let open = || {
        let tabs = ui.get_workspace_tabs();
        tabs.iter().any(|t| t.id == id.as_str())
    };
    client.action(ui, "tab-close", &id);
    paint();
    assert!(open(), "closed over a draft");
    assert!(asked("Discard the new script?"));
    press_button("Keep editing");
    assert!(open());
    assert_eq!(row().script_name, draft.as_str());
    client.action(ui, "tab-close", &id);
    paint();
    press_button("Discard changes");
    assert!(!open(), "the tab stays");
    // Other cases may leave work running, so only the drafts are asked about.
    assert!(client.unsaved_editor(ui).is_none());
    client.store.delete_host(&host.id).await.unwrap();
}

/// Runs last, after every other case of the shared window. Start a server of
/// your own: the host of the earlier cases is deleted by now.
pub(super) async fn more(stage: &Stage<'_>, _lab: &Lab) {
    scripts(stage).await;
    assistant(stage);
    script_drafts(stage).await;
    delete_question_holds(stage).await;
    account_question_holds(stage).await;
    hosts_tests::toolbar(stage);
    hosts_tests::resize_handle(stage);
    hosts_tests::connections_ways(stage);
}

/// A failed delete stays inside its question, and the question names the script.
async fn scripts(stage: &Stage<'_>) {
    let (window, ui, client) = (stage.window, stage.ui, stage.client);
    let host = client
        .store
        .add_host(
            serde_json::from_value(serde_json::json!({
                "name": "Scripts lab", "address": "scripts.invalid", "username": "demo"
            }))
            .unwrap(),
        )
        .await
        .unwrap();
    let script = |name: &str, command: &str| rs_termix_core::NewScript {
        name: name.into(),
        command: command.into(),
        directory: String::new(),
    };
    let saved = client
        .store
        .save_script(&host, None, script("Disk usage", "df -h"))
        .await
        .unwrap();
    let id = format!("scripts:{}", host.id);
    let row = || {
        let rows = ui.get_script_panels();
        let found = rows.iter().find(|row| row.id == id.as_str());
        found.unwrap_or_default()
    };
    client.load_scripts(ui, host.clone(), None);
    stage.until(|| row().script_names.row_count() == 1).await;
    client.tool_action(ui, &id, "script-select", "0");
    assert_eq!(row().script_mode, "review");
    // Without inputs the exact command is shown at once.
    assert!(!row().script_preview.is_empty());
    paint_at(window, "scripts-review", 1280, 800);

    client.tool_action(ui, &id, "script-remove", "");
    assert!(row().script_delete);
    paint_at(window, "scripts-delete", 1280, 800);
    // Somebody else changed it meanwhile: the delete is refused.
    let changed = client
        .store
        .save_script(
            &host,
            Some((&saved.id, &saved.revision)),
            script("Disk usage", "df -k"),
        )
        .await
        .unwrap();
    let confirm = || {
        let button = ElementHandle::find_by_accessible_label(ui, "Delete script").next();
        button.expect("verb").invoke_accessible_default_action();
    };
    confirm();
    stage
        .until(|| !row().script_delete_error.is_empty() && !row().script_busy)
        .await;
    assert!(row().script_delete);
    assert!(row().script_error.is_empty());
    // Cancel has the focus, and it clears the question and its failure.
    paint_at(window, "scripts-delete-refused", 1280, 800);
    stage.press(Key::Return);
    assert!(!row().script_delete && row().script_delete_error.is_empty());
    assert_eq!(client.store.list_scripts(&host).await.unwrap().len(), 1);

    // Closing after a refusal reads the scripts again.
    stage
        .until(|| !row().script_busy && row().script_names.row_count() == 1)
        .await;
    // The keyboard is on a control that shows: Enter presses "New script".
    paint_at(window, "scripts-reloaded", 1280, 800);
    paint_at(window, "scripts-reloaded", 1280, 800);
    stage.press(Key::Return);
    assert_eq!(row().script_mode, "edit", "the focus went nowhere");
    client.tool_action(ui, &id, "script-cancel", "");
    client.tool_action(ui, &id, "script-select", "0");
    assert_eq!(row().script_command, changed.command.as_str());
    client.tool_action(ui, &id, "script-remove", "");
    paint_at(window, "scripts-delete", 1280, 800);
    confirm();
    stage
        .until(|| !row().script_busy && row().script_names.row_count() == 0)
        .await;
    assert!(!row().script_delete);
    assert_eq!(ui.global::<ScriptsUi>().get_delete_error(), "");
    inputs_and_long_names(stage, &host, &id).await;
    client.workspace_action(ui, "tab-close", &id);
    client.store.delete_host(&host.id).await.unwrap();
}

/// Click the input called "name". The words above it have the same name.
fn type_into_name(stage: &Stage<'_>) {
    let field = ElementHandle::find_by_accessible_label(stage.ui, "name")
        .find(|found| found.accessible_role() == Some(AccessibleRole::TextInput))
        .expect("input");
    let (at, size) = (field.absolute_position(), field.size());
    stage.click(at.x + size.width / 2.0, at.y + size.height / 2.0);
}

/// An edited input drops the review, and a long name stays inside the list.
async fn inputs_and_long_names(stage: &Stage<'_>, host: &rs_termix_core::Host, id: &str) {
    let (window, ui, client) = (stage.window, stage.ui, stage.client);
    let long = "Rotate and compress the application logs nightly";
    let script = rs_termix_core::NewScript {
        name: long.into(),
        command: "echo \"$RS_name\"".into(),
        directory: String::new(),
    };
    client.store.save_script(host, None, script).await.unwrap();
    let row = || {
        let rows = ui.get_script_panels();
        let found = rows.iter().find(|row| row.id == id);
        found.unwrap_or_default()
    };
    client.tool_action(ui, id, "script-reload", "");
    stage
        .until(|| !row().script_busy && row().script_names.row_count() == 1)
        .await;
    client.tool_action(ui, id, "script-select", "0");
    paint_at(window, "scripts-inputs", 1280, 800);
    let find = |name: &str| {
        let found = ElementHandle::find_by_accessible_label(ui, name).next();
        found.unwrap_or_else(|| panic!("no {name}"))
    };
    // The list is 208 px wide.
    assert!(find(long).size().width <= 208.0);

    type_into_name(stage);
    stage.write("x");
    client.tool_action(ui, id, "script-review", "");
    assert!(!row().script_preview.is_empty());
    paint_at(window, "scripts-inputs", 1280, 800);
    type_into_name(stage);
    stage.write("y");
    assert!(row().script_preview.is_empty(), "the review is out of date");
    let tabs = ui.get_workspace_tabs().row_count();
    client.tool_action(ui, id, "script-run", "");
    assert_eq!(ui.get_workspace_tabs().row_count(), tabs, "nothing ran");
}

/// Enter sends and Shift+Enter adds a line; the failure is shown in the drawer.
fn assistant(stage: &Stage<'_>) {
    let (window, ui) = (stage.window, stage.ui);
    let page = ui.global::<AssistantUi>();
    let before = page.get_provider();
    stage
        .client
        .workspace_action(ui, "workspace-select", "dashboard");
    // Messages of the earlier cases lie over the bottom of the drawer.
    for toast in ui.get_toasts().iter().collect::<Vec<_>>() {
        ui.invoke_toast_dismissed(toast.id);
    }
    ui.set_ai_open(true);
    stage.act("ai-provider", "deepseek");
    paint_at(window, "assistant-empty", 1280, 800);
    let find = |name: &str| ElementHandle::find_by_accessible_label(ui, name).next();
    // A message stands left of the drawer, clear of the composer.
    ui.say("Beside the drawer".into());
    paint_at(window, "assistant-toast", 1280, 800);
    let message = toast(ui, "Beside the drawer").expect("message");
    let drawer = find("Assistant").expect("drawer").absolute_position().x;
    let right = message.absolute_position().x + message.size().width;
    assert!(
        right <= drawer,
        "a message over the drawer: {right} > {drawer}"
    );
    for toast in ui.get_toasts().iter().collect::<Vec<_>>() {
        ui.invoke_toast_dismissed(toast.id);
    }
    let field = find("Your question for the assistant").expect("composer");
    let (at, size) = (field.absolute_position(), field.size());
    stage.click(at.x + size.width / 2.0, at.y + size.height / 2.0);
    stage.write("one");
    assert_eq!(page.get_prompt(), "one", "a click reaches the composer");
    let shift = |pressed: bool| {
        let text = Key::Shift.into();
        ui.window().dispatch_event(if pressed {
            WindowEvent::KeyPressed { text }
        } else {
            WindowEvent::KeyReleased { text }
        });
    };
    shift(true);
    stage.press(Key::Return);
    shift(false);
    stage.write("two");
    assert_eq!(page.get_prompt(), "one\ntwo");
    // No key is set, so nothing is sent and the drawer says why.
    stage.press(Key::Return);
    assert!(page.get_error().contains("DeepSeek API key"));
    assert_eq!(page.get_prompt(), "one\ntwo");
    assert!(!page.get_busy());

    // The smallest window, while a request waits after a failure.
    page.set_transcript("You: one".into());
    page.set_busy(true);
    paint_at(window, "assistant-busy", 760, 520);
    let log = find("Session messages").expect("conversation");
    assert!(log.size().height >= 96.0, "{}", log.size().height);
    let clear = find("Clear").expect("buttons");
    assert!(clear.absolute_position().y + clear.size().height <= 520.0);
    page.set_busy(false);
    paint_at(window, "assistant-failed", 760, 520);
    let last = find("Preview workspace counts in prompt").expect("counts");
    assert!(last.absolute_position().y + last.size().height <= 520.0);
    page.set_transcript("".into());

    find("Provider setup")
        .expect("setup button")
        .invoke_accessible_default_action();
    paint_at(window, "assistant-setup", 1280, 800);
    assert!(find("API key · session only").is_some());
    stage.act("clear-chat", "");
    assert_eq!(page.get_error(), "");
    paint(window, "assistant-setup");
    stage.act("ai-provider", &before);
    ui.set_ai_open(false);
}
