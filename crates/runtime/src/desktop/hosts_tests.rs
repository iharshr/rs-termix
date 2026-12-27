//! The host editor, import, Quick Connect and destination cases
//! of the one window test, on the shared [`Stage`].
use super::{EditorUi, Host, HostsUi, TreeRow, ssh_tests::Stage, term, tests::paint_at};
use crate::ssh::{
    SshError,
    testing::{Account, Lab, Server, USER, random_key},
};
use i_slint_backend_testing::{AccessibleRole, ElementHandle};
use russh::keys::{Algorithm, ssh_key::LineEnding};
use slint::{ComponentHandle, Model, platform::Key};
use std::time::{Duration, Instant};

pub(super) async fn connection_test(stage: &Stage<'_>, server: &Server, id: &str) {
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
    stage.press_times(Key::Backtab, 13);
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

pub(super) async fn stored_choices(stage: &Stage<'_>, server: &Server, lab: &Lab, id: &str) {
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

pub(super) async fn typed_passwords(stage: &Stage<'_>, server: &Server) {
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

pub(super) async fn changed_host(stage: &Stage<'_>, server: &Server, lab: &Lab, id: &str) {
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

/// Runs last, after every other case of the shared window. Start a server of
/// your own: the host of the earlier cases is deleted by now.
pub(super) async fn more(stage: &Stage<'_>, lab: &Lab) {
    let server = Server::start(Account::password("synthetic-1")).await;
    let mut draft = server.draft();
    (draft.name, draft.folder) = ("panel-lab".into(), "Lab/Web".into());
    draft.tags = vec!["edge".into()];
    let id = lab.store.add_host(draft).await.unwrap().id;
    let (ui, client) = (stage.ui, stage.client);
    // Only this one, whatever the earlier cases left in the store.
    let mut hosts = lab.store.list_hosts().await.unwrap();
    hosts.retain(|host| host.id == id);
    *client.hosts.borrow_mut() = hosts;
    ui.set_sidebar("hosts".into());
    ui.set_sidebar_open(true);
    ui.set_search("".into());
    client.show_hosts(ui, "");
    editor(stage, lab, &id).await;
    import(stage, lab).await;
    // The hosts of those cases are not part of the ones below.
    let mut hosts = lab.store.list_hosts().await.unwrap();
    hosts.retain(|host| host.id == id);
    *client.hosts.borrow_mut() = hosts;
    ui.set_search("".into());
    client.show_hosts(ui, "");
    tree_and_keyboard(stage, &server, &id).await;
    connections(stage, &id).await;
    quick_connect(stage, &server).await;
    budget(stage).await;
}

async fn editor(stage: &Stage<'_>, lab: &Lab, id: &str) {
    let (ui, client) = (stage.ui, stage.client);
    let page = ui.global::<EditorUi>();
    let answer = |name: &str| page.invoke_action("".into(), name.into(), "".into());
    let clipboard = |text: &str| term::clipboard::FAKE.lock().unwrap()[0] = text.into();

    // An untouched form closes at once.
    stage.act("new-host", "");
    stage.paint("editor-add");
    stage.act("editor-cancel", "");
    assert!(!ui.get_editor_open());

    // A changed one asks, with the focus on Cancel. Escape keeps it too.
    stage.act("new-host", "");
    stage.paint("editor-add");
    stage.write("h");
    for key in [Key::Return, Key::Escape] {
        stage.press(Key::Escape);
        assert!(page.get_discard_open());
        stage.paint("editor-discard");
        stage.press(key);
        assert!(!page.get_discard_open() && ui.get_editor_open());
        stage.paint("editor-kept");
    }
    // Back at the address, where Enter saves. The first wrong field takes the focus.
    stage.write("host.invalid");
    stage.press(Key::Return);
    assert_eq!(page.get_error_field(), "user");
    assert_eq!(page.get_error(), "Enter a valid username.");
    stage.paint("editor-field-error");
    stage.write("demo");
    assert_eq!(ui.get_edit_user(), "demo");
    assert_eq!(page.get_error(), "");

    // Quitting would lose it, so the window asks.
    assert!(!client.may_close(ui));
    assert_ne!(ui.get_close_warning(), "");
    assert!(ui.get_close_warning_text().contains("not saved"));
    ui.set_close_warning("".into());
    // So does anything that would put another host here.
    stage.act("edit", id);
    assert!(page.get_discard_open() && ui.get_edit_id() == "");
    answer("editor-keep");
    stage.act("new-host", "");
    assert!(page.get_discard_open());
    stage.paint("editor-replaced");
    stage.press(Key::Tab);
    stage.press(Key::Return);
    assert!(ui.get_editor_open() && ui.get_edit_user() == "");

    // A pasted key arrives later, and a save does not go before it.
    let key = random_key(Algorithm::Ed25519)
        .to_openssh(LineEnding::LF)
        .unwrap();
    clipboard(&key);
    ui.set_edit_address("key.invalid".into());
    ui.set_edit_user("demo".into());
    ui.set_edit_auth(0);
    stage.act("key-paste", "");
    assert!(page.get_key_reading());
    stage.act("save", "");
    assert!(!client.saving.get() && ui.get_editor_open());
    stage.until(|| ui.get_edit_key_new()).await;
    assert_eq!(page.get_key_type(), "OpenSSH Ed25519 key");
    assert!(!ui.get_status().contains("PRIVATE"));
    stage.paint("editor-key-pasted");

    // Closing before the reply drops it.
    answer("editor-cancel");
    stage.act("editor-cancel", "");
    answer("editor-discard");
    assert!(!ui.get_editor_open());
    stage.act("new-host", "");
    stage.act("key-paste", "");
    stage.act("editor-cancel", "");
    assert!(!ui.get_editor_open());
    stage.act("new-host", "");
    let waited = Instant::now();
    stage
        .until(|| waited.elapsed() > Duration::from_millis(300))
        .await;
    assert!(!ui.get_edit_key_new() && !page.get_key_reading());

    // A refused key does not stand in the way of a password.
    clipboard("not a key");
    ui.set_edit_address("refused.invalid".into());
    ui.set_edit_user("demo".into());
    ui.set_edit_auth(0);
    stage.act("key-paste", "");
    stage.until(|| ui.get_edit_key_new()).await;
    assert_eq!(page.get_key_type(), "Unrecognized key format");
    stage.act("save", "");
    stage.until(|| !client.saving.get()).await;
    assert!(ui.get_editor_open() && !page.get_error().is_empty());
    // A refused key is named under the key, and is not taken for a duplicate.
    assert_eq!(page.get_error_field(), "key", "{}", page.get_error());
    assert!(!page.get_error().contains("duplicate"));
    stage.act("key-keep", "");
    assert!(!ui.get_edit_key_new() && !ui.get_edit_key_remove());
    stage.act("key-paste", "");
    stage.until(|| ui.get_edit_key_new()).await;
    ui.set_edit_auth(1);
    stage.act("save", "");
    stage.until(|| !ui.get_editor_open()).await;
    assert_eq!(ui.get_status(), "Host saved");
    // An empty clipboard says so in words, not only with a red edge.
    clipboard("");
    stage.act("new-host", "");
    ui.set_edit_auth(0);
    stage.act("key-paste", "");
    stage.until(|| !page.get_error().is_empty()).await;
    stage.paint("editor-key-refused");
    let said = "Could not paste a key. Use text up to 64 KiB.";
    assert_eq!(found(ui, said), 1);
    // A field that the choice hides does not hold up a save.
    ui.set_edit_auth(2);
    ui.set_edit_address("hidden.invalid".into());
    ui.set_edit_user("demo".into());
    ui.set_edit_password("x".repeat(2000).into());
    stage.act("save", "");
    assert!(client.saving.get(), "{}", page.get_error());
    // What is on screen is what is being saved: the form takes no more text.
    let address = ElementHandle::find_by_accessible_label(ui, "Address / IP").next();
    address.unwrap().set_accessible_value("late.invalid");
    assert_eq!(ui.get_edit_address(), "hidden.invalid");
    // Cancel while it is being saved waits for the answer, and discards nothing, so it
    // does not ask.
    stage.act("editor-cancel", "");
    assert!(!page.get_discard_open() && ui.get_editor_open());
    stage.until(|| !client.saving.get()).await;
    assert!(!ui.get_editor_open());
    assert_eq!(ui.get_status(), "Host saved");
    let hosts = lab.store.list_hosts().await.unwrap();
    let hidden = hosts.iter().find(|h| h.address == "hidden.invalid");
    assert!(lab.store.delete_host(&hidden.unwrap().id).await.unwrap());
    let hosts = lab.store.list_hosts().await.unwrap();
    let saved = hosts.iter().find(|h| h.address == "refused.invalid");
    assert!(lab.store.delete_host(&saved.unwrap().id).await.unwrap());

    // A passphrase that went out of sight with its key does not hold up a save.
    stage.act("new-host", "");
    ui.set_edit_address("long.invalid".into());
    ui.set_edit_user("demo".into());
    ui.set_edit_auth(0);
    clipboard(&key);
    stage.act("key-paste", "");
    stage.until(|| ui.get_edit_key_new()).await;
    ui.set_edit_passphrase("x".repeat(2000).into());
    stage.act("save", "");
    assert_eq!(page.get_error_field(), "passphrase");
    stage.act("key-remove", "");
    stage.act("save", "");
    assert!(client.saving.get());
    stage.until(|| !client.saving.get()).await;
    assert!(!ui.get_editor_open());
    let hosts = lab.store.list_hosts().await.unwrap();
    let long = hosts.iter().find(|h| h.address == "long.invalid");
    assert!(lab.store.delete_host(&long.unwrap().id).await.unwrap());

    // A wrong passphrase is named under its field.
    stage.act("new-host", "");
    ui.set_edit_address("locked.invalid".into());
    ui.set_edit_user("demo".into());
    ui.set_edit_auth(0);
    let locked = random_key(Algorithm::Ed25519)
        .encrypt(&mut russh::keys::key::safe_rng(), "right")
        .unwrap()
        .to_openssh(LineEnding::LF)
        .unwrap();
    clipboard(&locked);
    stage.act("key-paste", "");
    stage.until(|| ui.get_edit_key_new()).await;
    ui.set_edit_passphrase("wrong".into());
    stage.act("save", "");
    stage.until(|| !client.saving.get()).await;
    assert!(ui.get_editor_open() && client.edit_private_key.borrow().is_some());
    assert_eq!(page.get_error_field(), "passphrase", "{}", page.get_error());
    assert_eq!(
        page.get_error(),
        "The passphrase does not unlock this private key."
    );
    stage.act("editor-cancel", "");
    answer("editor-discard");
    assert!(!ui.get_editor_open());

    // Cancel during a save that then fails loses nothing: the editor is still there.
    let hosts = lab.store.list_hosts().await.unwrap();
    let taken = hosts.iter().find(|h| h.id == id).unwrap().clone();
    stage.act("new-host", "");
    ui.set_edit_address(taken.address.as_str().into());
    ui.set_edit_user(taken.username.as_str().into());
    ui.set_edit_port(taken.port.to_string().into());
    ui.set_edit_auth(0);
    stage.act("key-paste", "");
    stage.until(|| ui.get_edit_key_new()).await;
    stage.act("save-connect", "");
    assert!(client.saving.get(), "{}", page.get_error());
    stage.act("editor-cancel", "");
    stage.until(|| !client.saving.get()).await;
    assert!(ui.get_editor_open() && !page.get_discard_open());
    assert!(ui.get_edit_key_new() && client.edit_private_key.borrow().is_some());
    assert!(page.get_error().contains("duplicate host"));

    // After a save that succeeds, the cancel still withdraws the connect.
    let tabs = client.sessions.borrow().len();
    ui.set_edit_address("waited.invalid".into());
    stage.act("save-connect", "");
    stage.act("editor-cancel", "");
    stage.until(|| !client.saving.get()).await;
    assert!(!ui.get_editor_open());
    assert_eq!(client.sessions.borrow().len(), tabs);
    let hosts = lab.store.list_hosts().await.unwrap();
    let waited = hosts.iter().find(|h| h.address == "waited.invalid");
    assert!(lab.store.delete_host(&waited.unwrap().id).await.unwrap());
}

async fn import(stage: &Stage<'_>, lab: &Lab) {
    let (ui, client) = (stage.ui, stage.client);
    let page = ui.global::<HostsUi>();
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("export.json");
    let rows: Vec<String> = (0..400)
        .map(|n| {
            format!(r#"{{"name":"imported-{n}","ip":"import-{n}.invalid","username":"demo"}}"#)
        })
        .collect();
    std::fs::write(&file, format!("[{}]", rows.join(","))).unwrap();
    let before = lab.store.list_hosts().await.unwrap().len();

    stage.act("import", "");
    assert_eq!(ui.get_sidebar(), "import");
    stage.paint("import");
    std::fs::write(dir.path().join("broken.json"), "{}").unwrap();
    client.read_import(ui, dir.path().join("broken.json"));
    stage.until(|| !page.get_import_busy()).await;
    assert!(!page.get_import_ready() && !page.get_import_error().is_empty());
    stage.paint("import-refused");

    client.read_import(ui, file.clone());
    stage.until(|| page.get_import_ready()).await;
    assert_eq!(page.get_import_summary(), "400 profiles ready · 0 skipped");
    assert_eq!(page.get_import_verb(), "Import 400 profiles");
    assert_eq!(page.get_import_rows().row_count(), 400);
    assert_eq!(
        page.get_import_rows().row_data(0).unwrap().detail,
        "demo@import-0.invalid:22"
    );
    stage.paint("import-preview");
    // The keys can reach the notes and scroll them.
    let notes = ElementHandle::find_by_accessible_label(ui, "Import warnings").count();
    assert_eq!(notes, 1);
    // The preview wrote nothing, and Escape drops it.
    assert_eq!(lab.store.list_hosts().await.unwrap().len(), before);
    stage.press(Key::Escape);
    assert!(!page.get_import_ready() && ui.get_sidebar() == "import");
    panel(stage, "import-apply", "");
    assert!(!client.saving.get());

    client.read_import(ui, file);
    stage.until(|| page.get_import_ready()).await;
    panel(stage, "import-apply", "");
    stage.until(|| ui.get_sidebar() == "hosts").await;
    assert_eq!(ui.get_status(), "Imported 400 profiles.");
    let hosts = lab.store.list_hosts().await.unwrap();
    assert_eq!(hosts.len(), before + 400);
    for host in hosts.iter().filter(|h| h.name.starts_with("imported-")) {
        assert!(lab.store.delete_host(&host.id).await.unwrap());
    }
}

/// How many elements a screen reader finds under this name.
fn found(ui: &super::MainWindow, name: &str) -> usize {
    ElementHandle::find_by_accessible_label(ui, name).count()
}

fn panel(stage: &Stage<'_>, action: &str, arg: &str) {
    let hosts = stage.ui.global::<HostsUi>();
    hosts.invoke_action("".into(), action.into(), arg.into());
}

fn tree(stage: &Stage<'_>) -> Vec<TreeRow> {
    stage.ui.global::<HostsUi>().get_tree().iter().collect()
}

fn names(stage: &Stage<'_>) -> Vec<String> {
    tree(stage).iter().map(|r| r.name.to_string()).collect()
}

async fn tree_and_keyboard(stage: &Stage<'_>, server: &Server, id: &str) {
    let (ui, client) = (stage.ui, stage.client);
    let hosts = ui.global::<HostsUi>();
    let row = || tree(stage).into_iter().find(|r| r.key == id);
    // Folders are closed at first, and a search looks into them.
    assert_eq!(names(stage)[0], "Lab");
    assert!(row().is_none());
    panel(stage, "search", "EDGE");
    assert_eq!(names(stage), ["Lab", "Web", "panel-lab"]);
    ui.set_search("".into());
    panel(stage, "search", "");
    assert!(row().is_none());
    assert_eq!(hosts.invoke_find("la".into()), 0);
    assert_eq!(hosts.invoke_find("nothing".into()), -1);

    // By keyboard from the search: Right opens, Down walks, Enter connects.
    stage.paint("hosts-tree");
    stage.click(130.0, 60.0);
    stage.press(Key::DownArrow);
    stage.press(Key::Home);
    stage.press(Key::RightArrow);
    stage.paint("hosts-open");
    stage.press(Key::DownArrow);
    stage.press(Key::RightArrow);
    stage.paint("hosts-open");
    assert_eq!(names(stage), ["Lab", "Web", "panel-lab"]);
    // What was opened is remembered on this device.
    let file = format!("{}.hosts-panel.json", client.db.display());
    stage
        .until(|| std::fs::read_to_string(&file).is_ok_and(|text| text.contains("Lab/Web")))
        .await;
    stage.press(Key::DownArrow);
    stage.press(Key::Return);
    let prompt = stage.asked("host-key", "hosts-trust").await;
    stage.act("ssh-trust", &prompt);
    let prompt = stage.asked("password", "hosts-password").await;
    stage.write("synthetic-1");
    stage.press(Key::Return);
    stage.answered(&prompt).await;
    stage.status("SSH").await;
    stage
        .until(|| {
            stage.paint("hosts-connected");
            row().is_some_and(|r| r.state == 1)
        })
        .await;

    // The menu of the row in use, from the keyboard.
    let open_menu = || {
        stage.click(130.0, 60.0);
        stage.press(Key::DownArrow);
        stage.press(Key::End);
        stage.press(Key::Menu);
        stage.paint("hosts-menu");
    };
    open_menu();
    stage.press(Key::DownArrow);
    stage.press(Key::Return);
    let command = format!("ssh -l '{USER}' -p {} -- '127.0.0.1'", server.port());
    stage
        .until(|| term::clipboard::FAKE.lock().unwrap()[0] == command)
        .await;
    open_menu();
    stage.press(Key::End);
    stage.press(Key::Return);
    assert!(ui.get_delete_open());
    assert_eq!(ui.get_edit_id(), id);
    stage.paint("hosts-delete");
    assert!(found(ui, "Delete panel-lab?") > 0);
    ui.set_delete_open(false);

    // Edit and Pin, the fifth and sixth entries.
    let entry = |index: usize| {
        open_menu();
        stage.press_times(Key::DownArrow, index);
        stage.press(Key::Return);
    };
    entry(4);
    assert!(ui.get_editor_open() && ui.get_edit_id() == id);
    stage.until(|| !ui.get_edit_loading()).await;
    // This engine cannot be tested, and the button says so.
    ui.set_edit_engine(1);
    stage.paint("editor-system-engine");
    let test = ElementHandle::find_by_accessible_label(ui, "Test connection").next();
    let test = test.unwrap();
    assert_eq!(test.accessible_enabled(), Some(false));
    assert_eq!(
        test.accessible_description().unwrap(),
        "The test uses the built-in engine"
    );
    ui.set_edit_engine(0);
    stage.act("editor-cancel", "");
    assert!(!ui.get_editor_open());
    entry(5);
    stage.until(|| !client.saving.get()).await;
    assert!(client.host(id).unwrap().pinned);

    // A row that was scrolled out of view still has its menu.
    let saved = client.hosts.borrow().clone();
    let many: Vec<Host> = (0..100)
        .map(|n| Host {
            id: format!("scroll-{n}"),
            name: format!("node-{n:03}"),
            folder: String::new(),
            ..saved[0].clone()
        })
        .collect();
    *client.hosts.borrow_mut() = many;
    client.show_hosts(ui, "");
    stage.paint("hosts-scroll");
    stage.click(130.0, 60.0);
    stage.press(Key::DownArrow);
    stage.press(Key::Home);
    let position = slint::LogicalPosition::new(150.0, 300.0);
    ui.window()
        .dispatch_event(slint::platform::WindowEvent::PointerScrolled {
            position,
            delta_x: 0.0,
            delta_y: -3000.0,
        });
    stage.paint("hosts-scrolled");
    hosts.set_selected_host("".into());
    stage.press(Key::Menu);
    stage
        .until(|| {
            stage.paint("hosts-menu-scrolled");
            hosts.get_selected_host() == "scroll-0"
        })
        .await;
    stage.press(Key::Escape);

    // Sort and the filters are kept on this device.
    let prefs = || std::fs::read_to_string(&file).unwrap_or_default();
    let mut some = saved.clone();
    some.push(Host {
        id: "other".into(),
        name: "zz-other".into(),
        folder: String::new(),
        tags: vec![],
        pinned: false,
        ..saved[0].clone()
    });
    *client.hosts.borrow_mut() = some;
    client.show_hosts(ui, "");
    assert_eq!(names(stage), ["Lab", "Web", "panel-lab", "zz-other"]);
    // A tag leaves only the hosts that have it, and their folders.
    assert_eq!(hosts.get_tags().row_data(1).unwrap(), "edge");
    hosts.set_tag(1);
    panel(stage, "filters", "");
    assert_eq!(names(stage), ["Lab", "Web", "panel-lab"]);
    panel(stage, "sort", "");
    hosts.set_pinned_only(true);
    panel(stage, "filters", "");
    assert_eq!(names(stage), ["Lab", "Web", "panel-lab"]);
    stage
        .until(|| {
            let text = prefs();
            ["\"sort\":1", "\"pinned_only\":true", "\"tag\":\"edge\""]
                .iter()
                .all(|kept| text.contains(kept))
        })
        .await;
    // Another database path makes the panel read its file again, as at a start.
    let dir = tempfile::tempdir().unwrap();
    let mut again = client.clone();
    again.db = dir.path().join("again.db");
    std::fs::copy(&file, format!("{}.hosts-panel.json", again.db.display())).unwrap();
    hosts.set_sort(0);
    hosts.set_pinned_only(false);
    hosts.set_tag(0);
    again.show_hosts(ui, "");
    assert_eq!(hosts.get_sort(), 1);
    assert!(hosts.get_pinned_only());
    assert_eq!(hosts.get_tag(), 1);
    assert_eq!(names(stage), ["Lab", "Web", "panel-lab"]);
    client.show_hosts(ui, "");
    panel(stage, "clear-filters", "");
    assert_eq!(names(stage), ["Lab", "Web", "panel-lab", "zz-other"]);
    panel(stage, "sort", "");
    panel(stage, "sort", "");
    assert_eq!(hosts.get_sort(), 0);
    *client.hosts.borrow_mut() = saved;
    client.show_hosts(ui, "");
}

async fn connections(stage: &Stage<'_>, id: &str) {
    let ui = stage.ui;
    let hosts = ui.global::<HostsUi>();
    panel(stage, "show-connections", "");
    assert_eq!(ui.get_sidebar(), "connections");
    let ours = || {
        hosts
            .get_connections()
            .iter()
            .find(|c| c.name == "panel-lab")
    };
    let connection = ours().unwrap();
    assert!(connection.live && connection.state == 1);
    stage.paint("hosts-connections");
    // Closing a running session asks, as its tab does.
    panel(stage, "tab-close", &connection.id);
    assert!(ui.get_close_tab_names().row_count() > 0);
    stage.act("tab-close-cancel", "");
    assert!(ours().is_some());
    panel(stage, "disconnect", &connection.id);
    stage
        .until(|| {
            stage.paint("hosts-disconnected");
            ours().is_some_and(|c| !c.live && c.state == 4)
        })
        .await;
    panel(stage, "tab-close", &connection.id);
    assert_eq!(ui.get_close_tab_names().row_count(), 0);
    stage
        .until(|| {
            stage.paint("hosts-closed");
            ours().is_none()
        })
        .await;
    panel(stage, "show-connections", "");
    assert_eq!(ui.get_sidebar(), "hosts");
    assert_eq!(tree(stage).iter().find(|r| r.key == id).unwrap().state, 0);
}

async fn quick_connect(stage: &Stage<'_>, server: &Server) {
    let ui = stage.ui;
    let hosts = ui.global::<HostsUi>();
    ui.set_sidebar("quick".into());
    ui.set_quick_user("ignored".into());
    ui.set_quick_address(format!("{USER}@127.0.0.1:{}", server.port()).into());
    stage
        .until(|| {
            stage.paint("hosts-quick");
            hosts.get_quick_named_user() == USER
        })
        .await;
    assert_eq!(
        hosts.get_quick_named_port(),
        server.port().to_string().as_str()
    );
    panel(stage, "quick-connect", "");
    let prompt = stage.asked("password", "hosts-quick-password").await;
    assert!(ui.get_ssh_prompt_target().contains(USER));
    stage.act("ssh-cancel", &prompt);
    stage.status("Connection failed").await;
    stage.act("close-session", &stage.pane().id);
    ui.set_quick_address("".into());
    ui.set_sidebar("hosts".into());
}

/// A filter key to the model that the list draws, with every folder open.
async fn budget(stage: &Stage<'_>) {
    let (ui, client) = (stage.ui, stage.client);
    let saved = client.hosts.borrow().clone();
    for (count, limit) in [(1_000, 32), (10_000, 80)] {
        *client.hosts.borrow_mut() = (0..count)
            .map(|n| Host {
                id: format!("many-{n}"),
                name: format!("node-{n:05}"),
                address: format!("node-{n}.invalid"),
                username: "demo".into(),
                port: 22,
                folder: format!("Fleet/rack-{}", n % 40),
                tags: vec!["synthetic".into()],
                pinned: n % 100 == 0,
            })
            .collect();
        client.show_hosts(ui, "");
        panel(stage, "expand-all", "");
        stage.paint("hosts-many");
        let mut times = vec![];
        let mut painted = vec![];
        for query in ["n", "no", "nod", "node", "node-"] {
            let start = Instant::now();
            ui.set_search(query.into());
            panel(stage, "search", query);
            slint::platform::update_timers_and_animations();
            times.push(start.elapsed());
            stage.paint("hosts-many");
            painted.push(start.elapsed());
        }
        assert!(tree(stage).len() > count);
        times.sort();
        painted.sort();
        println!(
            "hosts panel, {count} hosts: filter key {:?}, with a full repaint {:?}",
            times[2], painted[2]
        );
        // Twice the budget, as on CI: the tests are built without optimisation.
        assert!(
            times[2] < Duration::from_millis(2 * limit),
            "{:?}",
            times[2]
        );
        ui.set_search("".into());
        panel(stage, "search", "");
        panel(stage, "collapse-all", "");
    }
    *client.hosts.borrow_mut() = saved;
    client.show_hosts(ui, "");
}

/// The buttons above the tree stay inside the panel at its narrowest.
pub(super) fn toolbar(stage: &Stage<'_>) {
    let (window, ui) = (stage.window, stage.ui);
    ui.set_sidebar("hosts".into());
    ui.set_sidebar_open(true);
    let inside = |width: u32, height: u32, edge: f32| {
        paint_at(window, "hosts-toolbar", width, height);
        paint_at(window, "hosts-toolbar", width, height);
        let names = [
            "Search hosts",
            "Sort hosts: A to Z",
            "Filter hosts",
            "More host actions",
        ];
        for name in names {
            // The rail has a "Search hosts" too.
            let control = ElementHandle::find_by_accessible_label(ui, name)
                .find(|found| found.absolute_position().x >= 40.0 && found.size().width > 0.0)
                .unwrap_or_else(|| panic!("no {name}"));
            let right = control.absolute_position().x + control.size().width;
            assert!(right <= edge, "{name} ends at {right}, the panel at {edge}");
        }
    };
    // A small window has a 235 px panel; a wide one can be set down to 229 px.
    inside(760, 520, 275.0);
    ui.set_sidebar_width(230);
    inside(1280, 800, 269.0);
    ui.set_sidebar_width(290);
}

/// The side panel is resized by keyboard too.
pub(super) fn resize_handle(stage: &Stage<'_>) {
    let (window, ui) = (stage.window, stage.ui);
    ui.set_sidebar("hosts".into());
    ui.set_sidebar_open(true);
    ui.set_sidebar_width(290);
    paint_at(window, "hosts-resize", 1280, 800);
    let handle = ElementHandle::find_by_accessible_label(ui, "Resize side panel")
        .next()
        .expect("no handle with a name");
    assert_eq!(handle.accessible_role(), Some(AccessibleRole::Slider));
    let (at, size) = (handle.absolute_position(), handle.size());
    stage.click(at.x + size.width / 2.0, at.y + size.height / 2.0);
    stage.press(Key::RightArrow);
    assert_eq!(ui.get_sidebar_width(), 300);
    paint_at(window, "hosts-resize", 1280, 800);
    stage.press(Key::LeftArrow);
    stage.press(Key::LeftArrow);
    assert_eq!(ui.get_sidebar_width(), 280);
    stage.press_times(Key::RightArrow, 30);
    assert_eq!(ui.get_sidebar_width(), 460);
    stage.press_times(Key::LeftArrow, 30);
    assert_eq!(ui.get_sidebar_width(), 230);
    stage.press(Key::Home);
    assert_eq!(ui.get_sidebar_width(), 290);
}

/// The rail and the status bar open the connections.
pub(super) fn connections_ways(stage: &Stage<'_>) {
    let (window, ui) = (stage.window, stage.ui);
    ui.set_sidebar("hosts".into());
    paint_at(window, "connections-ways", 760, 520);
    let rail = ElementHandle::find_by_accessible_label(ui, "Connections")
        .find(|found| found.absolute_position().x < 40.0)
        .expect("no rail item");
    rail.invoke_accessible_default_action();
    assert_eq!(ui.get_sidebar(), "connections");
    // The last item of the rail still fits the smallest window.
    let quit = ElementHandle::find_by_accessible_label(ui, "Quit rs-termix")
        .next()
        .expect("quit");
    assert!(quit.absolute_position().y + quit.size().height <= 520.0);
    ui.set_sidebar("hosts".into());
    ui.set_connected_count(1);
    paint_at(window, "connections-ways", 1280, 800);
    let status = ElementHandle::find_by_accessible_label(ui, "1 connected")
        .next()
        .expect("status entry");
    status.invoke_accessible_default_action();
    assert_eq!(ui.get_sidebar(), "connections");
    ui.set_connected_count(0);
    ui.set_sidebar("hosts".into());
}
