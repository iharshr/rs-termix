//! The Files cases of the one window test, on the shared
//! [`Stage`].
use super::{ssh_tests::Stage, tests::paint_at};
use crate::desktop::{FilesUi, Tone, TransferItem, tools::CHOSEN};
use crate::ssh::{
    SshError,
    testing::{Account, Lab, Server, agreeable},
};
use slint::{ComponentHandle, Model, platform::Key};

/// List a folder of `server`, and report one that is missing.
pub(super) async fn listing(stage: &Stage<'_>, server: &Server, id: &str) {
    let (ui, client) = (stage.ui, stage.client);
    std::fs::write(server.root().join("notes.txt"), b"synthetic").unwrap();
    let panel = format!("files:{id}");
    let row = || {
        ui.get_file_panels()
            .iter()
            .find(|r| r.id == panel.as_str())
            .unwrap_or_default()
    };
    stage.act("files", id);
    stage.until(|| !row().file_target.is_empty()).await;
    for toast in ui.get_toasts().iter().collect::<Vec<_>>() {
        ui.invoke_toast_dismissed(toast.id);
    }
    // Opening the tab listed the home folder, with no review step.
    stage.until(|| row().items.row_count() > 0).await;
    assert_eq!(row().items.row_data(0).unwrap().name, "notes.txt");
    assert!(ui.get_toasts().iter().all(|t| t.tone != Tone::Bad));
    client.tool_action(ui, &panel, "go", "/missing");
    stage
        .until(|| row().feedback.contains("No such file or directory"))
        .await;
}

/// The server's key changed.
pub(super) async fn changed_key(stage: &Stage<'_>, id: &str) {
    let (ui, client) = (stage.ui, stage.client);
    let panel = format!("files:{id}");
    let row = || {
        ui.get_file_panels()
            .iter()
            .find(|r| r.id == panel.as_str())
            .unwrap_or_default()
    };
    client.tool_action(ui, &panel, "refresh", "");
    stage
        .until(|| !ui.get_ssh_changed_server().is_empty())
        .await;
    assert!(row().feedback.contains("host key has CHANGED"));
    stage.act("ssh-changed-close", "");
}

/// Sign-in that is asked for, and cancelled during an upload.
pub(super) async fn sign_in(stage: &Stage<'_>, server: &Server, lab: &Lab, id: &str) {
    let (ui, client) = (stage.ui, stage.client);
    let panel = format!("files:{id}");
    let row = || {
        ui.get_file_panels()
            .iter()
            .find(|r| r.id == panel.as_str())
            .unwrap_or_default()
    };
    client.tool_action(ui, &panel, "refresh", "");
    let prompt = stage.asked("host-key", "prompt-files").await;
    assert!(ui.get_ssh_prompt_target().starts_with("Files"));
    assert!(row().loading);
    stage.act("ssh-cancel", &prompt);
    stage
        .until(|| row().feedback == SshError::Cancelled.message())
        .await;
    assert!(!row().loading);

    // List the home folder again, which needs the key and perhaps the password.
    stage.act("workspace-select", &panel);
    client.tool_action(ui, &panel, "home", "");
    let prompt = stage.asked("host-key", "prompt-files-home").await;
    stage.act("ssh-trust", &prompt);
    stage.until(|| row().state == "listed").await;
    // Cancelling the sign-in of an upload keeps the selection and is no failure.
    let forget = || async {
        lab.store
            .forget_host_keys("127.0.0.1", server.port())
            .await
            .unwrap();
        server.drop_connections();
    };
    forget().await;
    let local = super::tests::scratch("upload");
    let file = local.path().canonicalize().unwrap().join("upload.txt");
    std::fs::write(&file, b"synthetic").unwrap();
    client.dropped(ui, file, None);
    let prompt = stage.asked("host-key", "prompt-upload").await;
    assert!(row().preparing);
    // An upload that is being prepared makes closing ask.
    assert!(!client.may_close(ui));
    assert!(ui.get_close_warning_text().contains("An upload to "));
    ui.set_close_warning("".into());
    stage.act("ssh-cancel", &prompt);
    stage.until(|| !row().preparing).await;
    assert_eq!(
        row().feedback,
        "Connection cancelled. Nothing was uploaded."
    );
    assert!(client.may_close(ui));
    stage.paint("files-upload-cancelled");
}

/// Runs last, after every other case of the shared window. Start a server of
/// your own: the host of the earlier cases is deleted by now.
pub(super) async fn more(stage: &Stage<'_>, lab: &Lab) {
    browsing(stage, lab).await;
    transfers(stage, lab).await;
}

/// Uploads, downloads and moves through the transfer manager.
async fn transfers(stage: &Stage<'_>, lab: &Lab) {
    let (ui, client) = (stage.ui, stage.client);
    let _user = lab.answer(agreeable("synthetic-1"));
    let server = Server::start(Account::password("synthetic-1")).await;
    let root = server.root().to_owned();
    std::fs::create_dir(root.join("sub")).unwrap();
    std::fs::write(root.join("a.txt"), b"first").unwrap();
    let host = lab.trusted(&server).await;
    client.hosts.borrow_mut().push(host.clone());
    let panel = format!("files:{}", host.id);
    let row = || {
        ui.get_file_panels()
            .iter()
            .find(|r| r.id == panel.as_str())
            .unwrap_or_default()
    };
    let names = || -> Vec<String> { row().items.iter().map(|i| i.name.to_string()).collect() };
    let has = |name: &str| names().iter().any(|n| n == name);
    let position = |name: &str| names().iter().position(|n| n == name).unwrap().to_string();
    let act = |name: &str, arg: &str| client.tool_action(ui, &panel, name, arg);
    let global = ui.global::<FilesUi>();
    let drawer = || -> Vec<TransferItem> { global.get_transfers().iter().collect() };
    let finished = |count: usize| {
        let drawer = &drawer;
        move || drawer().len() == count && drawer().iter().all(|t| !t.running)
    };
    let shared =
        |name: &str, id: &str| global.invoke_action(panel.as_str().into(), name.into(), id.into());
    // What the question before quitting says. Other cases may leave a draft.
    let quit_words = || {
        let words = if client.may_close(ui) {
            String::new()
        } else {
            ui.get_close_warning_text().to_string()
        };
        ui.set_close_warning("".into());
        words
    };
    let local = super::tests::scratch("transfers");
    let here = local.path().canonicalize().unwrap();
    let (one, two) = (here.join("one.txt"), here.join("two.txt"));
    std::fs::write(&one, b"one").unwrap();
    std::fs::write(&two, b"two").unwrap();

    // Dropped before a tab shows a folder: kept until a folder is chosen.
    client.dropped(ui, one.clone(), None);
    assert!(global.get_destinations().row_count() > 0 || ui.get_sidebar() == "hosts");
    stage.act("files", &host.id);
    stage.until(|| row().state == "listed").await;
    assert!(row().local_path.contains("one.txt"));
    assert!(drawer().is_empty());
    act("upload", "");
    stage.until(finished(1)).await;
    assert_eq!(std::fs::read(root.join("one.txt")).unwrap(), b"one");
    stage
        .until(|| has("one.txt") && row().local_path.is_empty())
        .await;
    assert!(global.get_transfers_open());
    shared("transfer-clear", &drawer()[0].id);
    stage.until(|| drawer().is_empty()).await;

    // The files of one drop are one upload, and only taken names ask.
    client.dropped(ui, one.clone(), None);
    client.dropped(ui, two.clone(), None);
    stage.until(|| row().dialog == "conflict").await;
    assert_eq!(row().dialog_title, "1 of 2 files already exists in /");
    assert!(ui.get_pane_asks());
    assert_eq!(drawer().len(), 1);
    // Nothing moves while it waits, so quitting does not ask about it.
    assert!(!quit_words().contains("upload"), "{}", quit_words());
    stage.paint("files-conflict");
    act("conflict", "set:0:1");
    assert_eq!(row().conflict_items.row_data(0).unwrap().choice, 1);
    act("conflict", "keep-both");
    stage.until(finished(1)).await;
    assert_eq!(std::fs::read(root.join("two.txt")).unwrap(), b"two");
    stage.until(|| names().len() == 5).await;
    stage.paint("files-drawer");

    // One file is saved under the chosen name, a folder into the chosen one.
    let saved = here.join("saved.txt");
    CHOSEN.lock().unwrap().push(("save", saved.clone()));
    act("select", &position("a.txt"));
    act("download", "");
    stage.until(|| saved.exists()).await;
    assert_eq!(std::fs::read(&saved).unwrap(), b"first");
    let into = here.join("into");
    std::fs::create_dir(&into).unwrap();
    CHOSEN.lock().unwrap().push(("folder", into.clone()));
    act("select", &position("sub"));
    act("download", "");
    stage.until(|| into.join("sub").is_dir()).await;
    stage.until(finished(3)).await;

    // Cut and paste moves at once, and Undo moves back.
    act("select", &position("a.txt"));
    act("cut", "");
    assert!(row().can_paste);
    act("paste", &position("sub"));
    stage.until(|| !has("a.txt")).await;
    assert!(root.join("sub/a.txt").exists() && !row().can_paste);
    let undo = ui.get_toasts().iter().find(|t| t.action == "Undo").unwrap();
    assert_eq!(undo.text, "Moved 1 item to sub.");
    ui.invoke_toast_acted(undo.id);
    stage.until(|| has("a.txt")).await;
    assert!(!root.join("sub/a.txt").exists());

    // "Move…" to a folder where the name is taken asks first.
    std::fs::write(root.join("sub/a.txt"), b"other").unwrap();
    act("select", &position("a.txt"));
    act("move", "");
    stage.until(|| !row().picker_busy).await;
    assert_eq!(row().picker_blocked, "They are in this folder already.");
    assert!(ui.get_pane_asks());
    act("pick-into", "0");
    stage.until(|| row().picker_path == "/sub").await;
    stage.paint("files-move");
    act("move-here", "");
    stage.until(|| row().dialog == "conflict").await;
    assert_eq!(row().dialog_title, "1 of 1 item already exists in /sub");
    assert_eq!(std::fs::read(root.join("a.txt")).unwrap(), b"first");
    act("conflict", "replace");
    stage.until(|| !has("a.txt")).await;
    assert_eq!(std::fs::read(root.join("sub/a.txt")).unwrap(), b"first");

    // A running upload makes quitting ask, and stays when its tab closes.
    server.block_on_writes();
    let big = here.join("big.bin");
    std::fs::write(&big, vec![0u8; 4 * 1024 * 1024]).unwrap();
    client.dropped(ui, big, None);
    stage
        .until(|| drawer().iter().any(|t| t.running) && !client.files.busy().is_empty())
        .await;
    assert!(!client.may_close(ui));
    // An earlier case may have a project running, whose warning comes first.
    assert!(ui.get_close_warning_text().contains("An upload to "));
    stage.paint("files-quit");
    ui.set_close_warning("".into());
    assert!(quit_words().contains("Quitting stops them."));
    client.workspace_action(ui, "tab-close", &panel);
    assert!(ui.get_file_panels().iter().all(|r| r.id != panel.as_str()));
    assert!(ui.get_transfer_count() == 1);
    let running = drawer().into_iter().find(|t| t.running).unwrap();
    shared("transfer-cancel", &running.id);
    stage.until(|| client.files.busy().is_empty()).await;
    assert!(!quit_words().contains("upload"), "{}", quit_words());
    for item in drawer() {
        shared("transfer-clear", &item.id);
    }
    stage.until(|| drawer().is_empty()).await;
    global.set_transfers_open(false);
    ui.invoke_navigate("dashboard".into());
    client.hosts.borrow_mut().retain(|h| h.id != host.id);
    lab.store.delete_host(&host.id).await.unwrap();
}

async fn browsing(stage: &Stage<'_>, lab: &Lab) {
    let (ui, client) = (stage.ui, stage.client);
    let _user = lab.answer(agreeable("synthetic-1"));
    let server = Server::start(Account::password("synthetic-1")).await;
    let root = server.root();
    std::fs::create_dir(root.join("sub")).unwrap();
    std::fs::write(root.join("sub/inside.txt"), b"1").unwrap();
    std::fs::write(root.join("a.txt"), b"aaaaaaaa").unwrap();
    std::fs::write(root.join("b.txt"), b"bb").unwrap();
    std::fs::write(root.join("x\u{202e}gpj.txt"), b"x").unwrap();
    let host = lab.trusted(&server).await;
    client.hosts.borrow_mut().push(host.clone());
    let panel = format!("files:{}", host.id);
    let row = || {
        ui.get_file_panels()
            .iter()
            .find(|r| r.id == panel.as_str())
            .unwrap_or_default()
    };
    let names = || -> Vec<String> { row().items.iter().map(|i| i.name.to_string()).collect() };
    let act = |name: &str, arg: &str| client.tool_action(ui, &panel, name, arg);
    let listed = |path: &'static str| {
        let row = &row;
        move || row().state == "listed" && !row().loading && row().remote_path == path
    };

    stage.act("files", &host.id);
    stage.until(listed("/")).await;
    // Folders first; a name that turns the text around is shown harmless.
    assert_eq!(names(), ["sub", "a.txt", "b.txt", "x\u{fffd}gpj.txt"]);
    assert_eq!(row().summary, "4 items");
    stage.paint("files-listed");
    paint_at(stage.window, "files-listed-narrow", 760, 520);
    act("sort", "1");
    assert_eq!(names(), ["sub", "x\u{fffd}gpj.txt", "b.txt", "a.txt"]);
    act("sort", "1");
    assert_eq!(names(), ["sub", "a.txt", "b.txt", "x\u{fffd}gpj.txt"]);
    act("sort", "0");

    let filter = |text: &str| {
        let panels = ui.get_file_panels();
        let index = panels.iter().position(|r| r.id == panel.as_str()).unwrap();
        let mut changed = row();
        changed.filter = text.into();
        panels.set_row_data(index, changed);
        act("filter", "");
    };
    filter("B.T");
    assert_eq!(names(), ["b.txt"]);
    assert_eq!(row().summary, "1 of 4 items");
    filter("nothing");
    assert!(names().is_empty());
    stage.paint("files-no-match");
    filter("");
    act("select", "1");
    act("select", "range:1:2");
    assert_eq!(row().selection, "2 selected · 10 B");
    act("select", "none");

    act("open", "0");
    stage.until(listed("/sub")).await;
    assert_eq!(names(), ["inside.txt"]);
    act("up", "");
    stage.until(listed("/")).await;
    assert_eq!(row().active, 0);

    // A new folder, typed into the question. A taken name keeps it open.
    act("new-folder", "");
    assert!(ui.get_pane_asks());
    stage.paint("files-new-folder");
    stage.write("made");
    stage.press(Key::Return);
    stage.until(|| row().dialog.is_empty()).await;
    assert!(root.join("made").is_dir());
    assert!(!ui.get_pane_asks());
    act("new-folder", "");
    stage.paint("files-new-folder-again");
    stage.write("sub");
    stage.press(Key::Return);
    stage.until(|| !row().dialog_error.is_empty()).await;
    assert_eq!(row().dialog_error, "A folder named sub already exists.");
    assert_eq!(row().new_name, "sub");
    // A question of a hidden tab waits for its tab.
    client.workspace_action(ui, "workspace-select", "dashboard");
    assert!(!ui.get_pane_asks());
    client.workspace_action(ui, "workspace-select", &panel);
    assert!(ui.get_pane_asks());
    stage.paint("files-question-again");
    stage.press(Key::Escape);
    stage.until(|| row().dialog.is_empty()).await;

    // Renaming in place selects the name without its extension.
    let position = |name: &str| names().iter().position(|n| n == name).unwrap().to_string();
    act("rename", &position("b.txt"));
    stage.paint("files-rename");
    stage.paint("files-rename-focused");
    stage.write("a");
    stage.press(Key::Return);
    stage.until(|| row().rename_taken).await;
    assert_eq!(row().rename_error, "A file named a.txt already exists.");
    stage.paint("files-rename-taken");
    // Enter does not confirm: Cancel has the focus.
    act("replace", "");
    stage.paint("files-replace");
    stage.pause().await;
    stage.pause().await;
    stage.press(Key::Return);
    stage.until(|| row().dialog.is_empty()).await;
    assert_eq!(std::fs::read(root.join("a.txt")).unwrap(), b"aaaaaaaa");
    act("replace", "");
    act("replace-confirm", "");
    stage
        .until(|| row().rename_row < 0 && row().dialog.is_empty())
        .await;
    assert_eq!(std::fs::read(root.join("a.txt")).unwrap(), b"bb");
    assert!(!root.join("b.txt").exists());
    assert!(!names().contains(&"b.txt".to_owned()));

    // Enter does not delete: the question starts on Cancel.
    act("delete", &position("a.txt"));
    stage.until(|| row().review_ready).await;
    assert_eq!(row().dialog_title, "Delete a.txt?");
    stage.paint("files-delete");
    stage.pause().await;
    stage.pause().await;
    // The pause before keys count ends.
    stage.paint("files-delete-armed");
    stage.press(Key::Return);
    stage.until(|| row().dialog.is_empty()).await;
    assert!(root.join("a.txt").exists());

    // The keys of the list, which has the focus again.
    stage.paint("files-renamed");
    stage.press(Key::F2);
    stage.until(|| row().rename_row >= 0).await;
    stage.paint("files-f2");
    stage.paint("files-f2-focused");
    stage.press(Key::Escape);
    stage.until(|| row().rename_row < 0).await;
    stage.paint("files-f2-closed");
    stage.press(Key::Menu);
    stage.paint("files-menu");
    stage.paint("files-menu-open");
    stage.press(Key::Escape);
    stage.paint("files-menu-closed");
    act("open", &position("sub"));
    stage.until(listed("/sub")).await;
    stage.paint("files-sub");
    stage.press(Key::Backspace);
    stage.until(listed("/")).await;

    // A large folder comes in pages, and the list makes only the rows in view.
    std::fs::create_dir(root.join("many")).unwrap();
    for n in 0..5_500 {
        std::fs::write(root.join(format!("many/{n:05}")), b"").unwrap();
    }
    act("go", "/many");
    stage.until(|| row().items.row_count() == 5_500).await;
    assert_eq!(row().summary, "5500 items");
    assert_eq!(row().items.row_data(5_499).unwrap().name, "05499");
    stage.paint("files-many");

    // The page that chooses a host lists every one of them.
    client.show_destinations(ui);
    let hosts = ui.global::<crate::desktop::FilesUi>().get_destinations();
    assert_eq!(hosts.row_count(), client.hosts.borrow().len());
    client.workspace_action(ui, "tab-close", &panel);
    ui.invoke_navigate("destinations".into());
    stage.paint("files-destinations");
    ui.invoke_navigate("dashboard".into());
    // The cases after this one count the hosts.
    client.hosts.borrow_mut().retain(|h| h.id != host.id);
    lab.store.delete_host(&host.id).await.unwrap();
}
