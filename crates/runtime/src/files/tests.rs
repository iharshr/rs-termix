//! The files manager through the built-in SSH engine against its loopback test
//! server.
use super::*;
use crate::ssh::{
    AuthChange, AuthPreference, EngineChoice, PromptKind,
    testing::{Account, Lab, Server, agreeable, ed25519, eventually, options},
};
use crate::tests::{app, app_enabled, call, cleanup};
use rs_termix_core::Host;

/// A server without sign-in and a saved host that trusts it.
async fn open() -> (Server, Lab, Host) {
    let server = Server::start(Account {
        open: true,
        ..Account::default()
    })
    .await;
    let lab = Lab::new(options()).await;
    let host = lab.trusted(&server).await;
    (server, lab, host)
}
async fn refused(lab: &Lab, host: &Host, op: Op) -> FileFailure {
    let manager = Manager::new(lab.engine.clone());
    manager.call(&Endpoint::from(host), op).await.unwrap_err()
}
fn leftovers(server: &Server) -> usize {
    let entries = std::fs::read_dir(server.root()).unwrap();
    entries
        .filter(|e| {
            let name = e.as_ref().unwrap().file_name();
            name.to_string_lossy().ends_with(".part")
        })
        .count()
}

#[tokio::test]
async fn server_refusals_are_typed() {
    let (server, lab, host) = open().await;
    let manager = Manager::new(lab.engine.clone());
    let at = Endpoint::from(&host);
    for (path, expected) in [
        ("/missing", FileFailure::NotFound),
        // The test server denies everything above its directory.
        ("/../up", FileFailure::PermissionDenied),
    ] {
        let listed = manager.call(&at, all(path)).await;
        assert_eq!(listed.unwrap_err(), expected, "{path}");
    }
    assert_eq!(server.accepted(), 1);
}

#[tokio::test]
async fn untrusted_password_host_asks_once_and_then_works() {
    let server = Server::start(Account::password("right")).await;
    let lab = Lab::new(options()).await;
    let host = lab.store.add_host(server.draft()).await.unwrap();
    let purposes = std::sync::Arc::new(std::sync::Mutex::new(vec![]));
    let seen = purposes.clone();
    let mut answer = agreeable("right");
    let user = lab.answer(move |prompt| {
        let key = matches!(prompt.kind, PromptKind::HostKey { .. });
        seen.lock().unwrap().push((key, prompt.purpose));
        answer(prompt)
    });
    std::fs::write(server.root().join("hello"), b"hi").unwrap();
    let manager = Manager::new(lab.engine.clone());
    for _ in 0..2 {
        let reply = listing(&manager, &host, all("/")).await;
        assert_eq!(reply.entries[0].name, "hello");
    }
    let expected = [(true, Purpose::Files), (false, Purpose::Files)];
    assert_eq!(*purposes.lock().unwrap(), expected);
    assert_eq!(user.asked(), 2);
}

#[tokio::test]
async fn removing_a_temporary_file_never_asks_and_spares_other_files() {
    // A one-time code cannot be replayed, so a new connection has to ask.
    let server = Server::start(Account::question("Code", "123456")).await;
    let lab = Lab::new(options()).await;
    let host = lab.trusted(&server).await;
    let user = lab.answer(agreeable("123456"));
    let ours = ".rs-termix-0123456789abcdef0123456789abcdef.part";
    std::fs::write(server.root().join(ours), b"partial").unwrap();
    // Somebody else's.
    let other = server.root().join(".rs-termix-other.part");
    std::fs::write(&other, b"other").unwrap();
    let target = Target::new(&host).unwrap();

    // The attempt reaches the server, which wants a code, and ends there.
    remove_leftover(lab.engine.clone(), target.clone(), format!("/{ours}")).await;
    assert!(lab.engine.prompts().list().is_empty());
    assert_eq!((user.asked(), leftovers(&server)), (0, 2));

    // With a connection it removes exactly the file it is given.
    let ask = Interaction::Ask(Purpose::Files);
    let _lease = lab.engine.connect(&target, ask).await.unwrap();
    for _ in 0..2 {
        // The second time it is gone already.
        remove_leftover(lab.engine.clone(), target.clone(), format!("/{ours}")).await;
        assert_eq!(leftovers(&server), 1);
    }
    assert_eq!(std::fs::read(&other).unwrap(), b"other");
}

#[tokio::test]
async fn a_refused_session_says_so() {
    let (server, lab, host) = open().await;
    server.max_sessions(0);
    let error = refused(&lab, &host, all("/")).await;
    assert_eq!(error, FileFailure::Ssh(SshError::ChannelRefused));
    assert_eq!(error.code(), "channel-refused");
    let shown = error.to_string();
    assert!(shown.contains("Too many sessions are open"), "{shown}");
    assert!(!shown.contains("SFTP"), "{shown}");
}

/// Grants sessions but no subsystem, like sshd without a `Subsystem` line.
struct NoSftp;
impl russh::server::Handler for NoSftp {
    type Error = russh::Error;
    async fn auth_none(&mut self, _: &str) -> Result<russh::server::Auth, Self::Error> {
        Ok(russh::server::Auth::Accept)
    }
    async fn channel_open_session(
        &mut self,
        _: russh::Channel<russh::server::Msg>,
        reply: russh::server::ChannelOpenHandle,
        _: &mut russh::server::Session,
    ) -> Result<(), Self::Error> {
        reply.accept().await;
        Ok(())
    }
    async fn subsystem_request(
        &mut self,
        id: russh::ChannelId,
        _: &str,
        session: &mut russh::server::Session,
    ) -> Result<(), Self::Error> {
        session.channel_failure(id)
    }
}
#[tokio::test]
async fn a_server_without_sftp_is_explained() {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let server = tokio::spawn(async move {
        let mut config = russh::server::Config::default();
        config.keys = vec![crate::ssh::testing::ed25519()];
        let config = std::sync::Arc::new(config);
        // The engine dials again once the host key is trusted.
        while let Ok((stream, _)) = listener.accept().await {
            if let Ok(session) = russh::server::run_stream(config.clone(), stream, NoSftp).await {
                tokio::spawn(session);
            }
        }
    });
    let lab = Lab::new(options()).await;
    let host = lab
        .store
        .add_host(rs_termix_core::NewHost {
            name: "Synthetic".into(),
            address: "127.0.0.1".into(),
            port,
            username: crate::ssh::testing::USER.into(),
            folder: String::new(),
            tags: vec![],
            pinned: false,
        })
        .await
        .unwrap();
    let _user = lab.answer(agreeable("unused"));
    let error = refused(&lab, &host, all("/")).await;
    server.abort();
    assert_eq!(error, FileFailure::Ssh(SshError::SftpRefused));
    assert_eq!(error.code(), "sftp-refused");
    let shown = error.to_string();
    assert!(shown.contains("SFTP is not available for this user on this server"));
    assert!(!shown.contains("sessions"), "{shown}");
}

#[tokio::test]
async fn the_engine_follows_the_host_setting() {
    let (server, lab, host) = open().await;
    lab.engine
        .set_preferences(&host.id, AuthPreference::Auto, EngineChoice::System)
        .await
        .unwrap();
    // System OpenSSH trusts its own known_hosts file, which has no such port,
    // and here it may be missing altogether.
    let error = refused(&lab, &host, all("/")).await;
    assert!(!matches!(error, FileFailure::Ssh(_)), "{error:?}");
    assert_eq!(server.count("sftp"), 0);
}

#[tokio::test]
async fn bookmarks_are_authenticated_and_bound_to_the_reviewed_host() {
    let (app, token, path) = app().await;
    let (_, host) = call(
        &app,
        &token,
        "POST",
        "/api/hosts",
        json!({"name":"Demo","address":"demo.test","username":"user"}),
    )
    .await;
    let folder = " ./project's 雪 ";
    let mut request = json!({"action":"save","host_id":host["id"],"address":"demo.test","port":22,"username":"user","path":folder});
    let route = "/api/bookmarks";
    assert_eq!(
        call(&app, "wrong", "POST", route, request.clone()).await.0,
        StatusCode::UNAUTHORIZED
    );
    let expected = (StatusCode::OK, json!({"paths":[folder]}));
    assert_eq!(
        call(&app, &token, "POST", route, request.clone()).await,
        expected
    );
    request["port"] = json!(2222);
    assert_eq!(
        call(&app, &token, "POST", route, request.clone()).await.0,
        StatusCode::CONFLICT
    );
    request["port"] = json!(22);
    request["path"] = json!("folder\n");
    assert_eq!(
        call(&app, &token, "POST", route, request.clone()).await.0,
        StatusCode::BAD_REQUEST
    );
    request.as_object_mut().unwrap().remove("path");
    assert_eq!(
        call(&app, &token, "POST", route, request.clone()).await.0,
        StatusCode::BAD_REQUEST
    );
    request["action"] = json!("list");
    assert_eq!(
        call(&app, &token, "POST", route, request.clone()).await,
        expected
    );
    request["action"] = json!("remove");
    request["path"] = json!(folder);
    assert_eq!(
        call(&app, &token, "POST", route, request).await,
        (StatusCode::OK, json!({"paths":[]}))
    );
    let _ = tokio::fs::remove_file(path).await;
}

#[tokio::test]
async fn files_sign_in_over_the_built_in_engine_and_may_ask() {
    use ssh::testing::{Account, Server, USER};
    let server = Server::start(Account::password("right")).await;
    std::fs::write(server.root().join("listed.txt"), b"synthetic").unwrap();
    let (app, token, path) = app_enabled(true).await;
    let profile = json!({"name":"Lab","address":"127.0.0.1","port":server.port(),"username":USER});
    let (status, host) = call(&app, &token, "POST", "/api/hosts", profile).await;
    assert_eq!(status, StatusCode::CREATED, "{host}");
    let target =
        json!({"id":host["id"],"address":"127.0.0.1","port":server.port(),"username":USER});
    let list = json!({"target":target,"op":{"action":"list","path":"/"}});
    let route = "/api/files/v2";
    assert_eq!(
        call(&app, "wrong", "POST", route, list.clone()).await.0,
        StatusCode::UNAUTHORIZED
    );
    let running = {
        let (app, token, list) = (app.clone(), token.clone(), list.clone());
        tokio::spawn(async move { call(&app, &token, "POST", route, list).await })
    };
    let mut asked = vec![];
    while !running.is_finished() {
        let request = json!({"action":"prompts"});
        let reply = call(&app, &token, "POST", "/api/ssh", request).await.1;
        if let Some(prompt) = reply["prompts"].get(0) {
            assert_eq!(prompt["purpose"], "files");
            let answer = match prompt["kind"].as_str().unwrap() {
                "host-key" => json!({"type":"trust"}),
                _ => json!({"type":"secret","value":"right","remember":false}),
            };
            asked.push(prompt["kind"].clone());
            let answer = json!({"action":"answer","id":prompt["id"],"answer":answer});
            call(&app, &token, "POST", "/api/ssh", answer).await;
        }
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    }
    let (status, reply) = running.await.unwrap();
    assert_eq!(status, StatusCode::OK, "{reply}");
    assert!(
        reply["entries"].to_string().contains("listed.txt"),
        "{reply}"
    );
    assert_eq!(asked, [json!("host-key"), json!("password")]);

    // A changed key is refused without a question, with both fingerprints.
    server.rotate_host_key();
    server.drop_connections();
    let (status, reply) = call(&app, &token, "POST", route, list).await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{reply}");
    assert_eq!(reply["code"], "host-key-changed", "{reply}");
    let offered = &reply["hostKey"]["offered"]["fingerprint"];
    assert_eq!(*offered, server.fingerprint());
    let request = json!({"action":"prompts"});
    let reply = call(&app, &token, "POST", "/api/ssh", request).await.1;
    assert_eq!(reply["prompts"], json!([]));
    cleanup(app, path);
}

async fn listing(manager: &Manager, host: &Host, op: Op) -> Listing {
    match manager.call(&Endpoint::from(host), op).await {
        Ok(Reply::Listing(listing)) => listing,
        other => panic!("{other:?}"),
    }
}
fn all(path: &str) -> Op {
    Op::List {
        path: path.into(),
        cursor: None,
    }
}

#[tokio::test]
async fn a_large_folder_comes_in_sorted_pages_of_one_reading() {
    let (server, lab, host) = open().await;
    let root = server.root();
    for n in 0..5_001 {
        std::fs::write(root.join(format!("f{n}")), b"").unwrap();
    }
    std::fs::create_dir(root.join("zz")).unwrap();
    #[cfg(unix)]
    std::os::unix::fs::symlink("zz", root.join("to-zz")).unwrap();
    server.add_raw_name("/", b"bad\xff");
    let manager = Manager::new(lab.engine.clone());
    let first = listing(&manager, &host, Op::Open { path: None }).await;
    assert_eq!(first.home.as_deref(), Some("/"));
    assert_eq!((first.path.as_str(), first.protocol), ("/", Protocol::Sftp));
    assert_eq!((first.entries.len(), first.hidden), (5_000, 1));
    let links = usize::from(cfg!(unix));
    assert_eq!(first.total, 5_003 + links);
    // Folders and links to folders first, the link only once.
    #[cfg(unix)]
    {
        let names: Vec<_> = first
            .entries
            .iter()
            .take(3)
            .map(|e| e.name.as_str())
            .collect();
        assert_eq!(names, ["to-zz", "zz", "bad\u{fffd}"]);
        assert!(first.entries[0].link_folder);
    }
    let requests = server.requests();
    let cursor = first.cursor.clone().unwrap();
    // Removed meanwhile: the page is still of the same reading.
    std::fs::remove_file(root.join("f5000")).unwrap();
    let op = Op::List {
        path: "/".into(),
        cursor: Some(cursor.clone()),
    };
    let rest = listing(&manager, &host, op).await;
    assert_eq!(rest.entries.len(), 3 + links);
    assert_eq!(rest.entries.last().unwrap().name, "f5000");
    assert_eq!((rest.cursor, server.requests()), (None, requests));
    let op = Op::List {
        path: "/zz".into(),
        cursor: Some(cursor),
    };
    let stale = manager.call(&Endpoint::from(&host), op).await;
    assert_eq!(stale.unwrap_err().code(), "unsupported");
    assert_eq!((server.accepted(), server.count("sftp")), (1, 1));
}

#[tokio::test]
async fn a_lost_session_is_replaced_before_the_next_request() {
    let (server, lab, host) = open().await;
    let manager = Manager::new(lab.engine.clone());
    let at = Endpoint::from(&host);
    listing(&manager, &host, all("/")).await;
    // Nothing tells the user, and nothing is sent twice.
    server.drop_connections();
    let made = manager
        .call(
            &at,
            Op::Mkdir {
                path: "/new".into(),
            },
        )
        .await;
    assert!(matches!(made, Ok(Reply::Item(item)) if item.entry.kind == EntryKind::Folder));
    assert_eq!((server.accepted(), server.count("sftp")), (2, 2));
    server.drop_connections();
    assert_eq!(listing(&manager, &host, all("/")).await.total, 1);
    assert_eq!(server.accepted(), 3);

    let again = manager
        .call(
            &at,
            Op::Mkdir {
                path: "/new".into(),
            },
        )
        .await;
    assert_eq!(again.unwrap_err(), FileFailure::Exists);
    let path = "/new/empty".to_owned();
    let made = manager.call(&at, Op::Create { path: path.clone() }).await;
    assert!(matches!(made, Ok(Reply::Item(item)) if item.entry.size == 0));
    let taken = manager.call(&at, Op::Create { path }).await;
    assert_eq!(taken.unwrap_err(), FileFailure::Exists);
    let missing = manager.call(&at, Op::Stat { path: "/no".into() }).await;
    assert_eq!(missing.unwrap_err(), FileFailure::NotFound);
    assert_eq!((server.accepted(), leftovers(&server)), (3, 0));

    manager.shutdown().await;
    let after = manager.call(&at, all("/")).await;
    assert_eq!(after.unwrap_err(), FileFailure::Cancelled);
}

#[tokio::test]
async fn a_session_stays_while_a_tab_holds_it() {
    let (server, lab, host) = open().await;
    let manager = Manager::lingering(lab.engine.clone(), Duration::from_millis(100));
    let pause = || tokio::time::sleep(Duration::from_millis(400));
    let hold = manager.hold(&Endpoint::from(&host));
    listing(&manager, &host, all("/")).await;
    pause().await;
    listing(&manager, &host, all("/")).await;
    assert_eq!(server.count("sftp"), 1);
    // A guard is dropped on a thread without a runtime on desktop.
    std::thread::spawn(move || drop(hold)).join().unwrap();
    pause().await;
    listing(&manager, &host, all("/")).await;
    assert_eq!(server.count("sftp"), 2);
}

#[tokio::test]
async fn a_replaced_key_signs_in_again_at_once() {
    let key = ed25519();
    let server = Server::start(Account::key(key.public_key())).await;
    let lab = Lab::new(options()).await;
    lab.trust(&server).await;
    let attach = |key: &russh::keys::PrivateKey| AuthChange {
        key: Some(key.to_openssh(Default::default()).unwrap()),
        ..Default::default()
    };
    // As `PUT /api/hosts/{id}` and the host editor save it.
    let saved = lab.engine.save_host(None, server.draft(), attach(&key));
    let host = saved.await.unwrap().host;
    let manager = Manager::new(lab.engine.clone());
    let at = Endpoint::from(&host);
    // An open tab keeps the session, however long this takes.
    let _hold = manager.hold(&at);
    listing(&manager, &host, all("/")).await;
    listing(&manager, &host, all("/")).await;
    assert_eq!((server.accepted(), server.count("sftp")), (1, 1));

    let other = attach(&ed25519());
    let saved = lab.engine.save_host(Some(&host.id), server.draft(), other);
    saved.await.unwrap();
    let refused = manager.call(&at, all("/")).await;
    assert_eq!(refused.unwrap_err(), FileFailure::Ssh(SshError::AuthFailed));
    assert_eq!((server.accepted(), server.count("sftp")), (2, 1));
}

#[tokio::test]
async fn requests_are_bound_to_the_saved_destination() {
    let (server, lab, host) = open().await;
    let manager = Manager::new(lab.engine.clone());
    let mut other = Endpoint::from(&host);
    other.address = "192.0.2.1".into();
    let refused = manager.call(&other, all("/")).await;
    assert_eq!(
        refused.unwrap_err(),
        FileFailure::Ssh(SshError::HostChanged)
    );
    lab.store.delete_host(&host.id).await.unwrap();
    let refused = manager.call(&Endpoint::from(&host), all("/")).await;
    assert_eq!(
        refused.unwrap_err(),
        FileFailure::Ssh(SshError::HostChanged)
    );
    assert_eq!(server.accepted(), 0);
}

// Transfers

fn planned(path: &str, size: u64) -> PlannedEntry {
    PlannedEntry {
        path: path.into(),
        kind: EntryKind::File,
        size,
    }
}
fn folder(path: &str) -> PlannedEntry {
    PlannedEntry {
        path: path.into(),
        kind: EntryKind::Folder,
        size: 0,
    }
}
async fn upload_of(manager: &Manager, host: &Host, entries: Vec<PlannedEntry>) -> TransferView {
    let spec = TransferSpec::Upload {
        folder: "/".into(),
        entries,
    };
    let view = manager.transfer(&Endpoint::from(host), spec).await;
    view.unwrap()
}
async fn reaches(manager: &Manager, id: &str, state: &str) -> TransferView {
    eventually(state, || manager.view(id).unwrap().state == state).await;
    manager.view(id).unwrap()
}
fn read(server: &Server, path: &str) -> String {
    std::fs::read_to_string(server.root().join(path)).unwrap()
}
/// Temporary files anywhere below the root.
fn parts(folder: &std::path::Path) -> usize {
    std::fs::read_dir(folder)
        .unwrap()
        .map(|entry| {
            let entry = entry.unwrap();
            if entry.file_type().unwrap().is_dir() {
                return parts(&entry.path());
            }
            usize::from(entry.file_name().to_string_lossy().ends_with(".part"))
        })
        .sum()
}
fn timed(lab: &Lab, timing: transfer::Timing) -> Manager {
    let mut manager = Manager::new(lab.engine.clone());
    manager.transfers = Arc::new(transfer::Registry::new(timing));
    manager
}

#[tokio::test]
async fn transfer_conflicts_follow_the_answer_and_nothing_late_is_overwritten() {
    let (server, lab, host) = open().await;
    let root = server.root();
    for name in ["a.txt", "keep.txt", "skip.txt", "plain"] {
        std::fs::write(root.join(name), "old").unwrap();
    }
    std::fs::create_dir(root.join("dir")).unwrap();
    let manager = Manager::new(lab.engine.clone());
    let entries = vec![
        planned("a.txt", 3),
        planned("keep.txt", 3),
        planned("skip.txt", 3),
        planned("late.txt", 3),
        planned("dir/x", 3),
        folder("empty"),
        // A file where a folder should be.
        planned("plain/below", 3),
    ];
    let view = upload_of(&manager, &host, entries).await;
    assert_eq!((view.state, view.conflicts_total), ("conflict", 4));
    assert!(view.free.is_none() || view.free > Some(0));
    let id = view.id.as_str();
    let early = manager.receive(id, 0, &b"new"[..]).await;
    assert_eq!(early.unwrap_err(), FileFailure::Queued);
    let choose = |files: &[(&str, transfer::Choice)]| Decision {
        all: None,
        files: files.iter().map(|(p, c)| ((*p).into(), *c)).collect(),
    };
    use transfer::Choice::{KeepBoth, Replace, Skip};
    assert!(manager.decide(id, choose(&[("a.txt", Replace)])).is_err());
    let folder_replaced = choose(&[
        ("a.txt", Replace),
        ("keep.txt", KeepBoth),
        ("skip.txt", Skip),
        ("plain", Replace),
    ]);
    assert!(manager.decide(id, folder_replaced).is_err());
    let answer = choose(&[
        ("a.txt", Replace),
        ("keep.txt", KeepBoth),
        ("skip.txt", Skip),
        ("plain", Skip),
    ]);
    manager.decide(id, answer).unwrap();
    std::fs::write(root.join("late.txt"), "theirs").unwrap();
    for index in [0, 1, 2, 4, 6] {
        manager.receive(id, index, &b"new"[..]).await.unwrap();
    }
    let late = manager.receive(id, 3, &b"new"[..]).await;
    assert_eq!(late.unwrap_err(), FileFailure::Exists);
    let done = reaches(&manager, id, "done").await;
    assert_eq!(done.files, (3, 3));
    // skip.txt, late.txt, the folder that could not be, and the file in it.
    assert_eq!(done.skipped_total, 4, "{:?}", done.skipped);
    assert_eq!(read(&server, "a.txt"), "new");
    assert_eq!(read(&server, "keep.txt"), "old");
    assert_eq!(read(&server, "keep (2).txt"), "new");
    assert_eq!(read(&server, "skip.txt"), "old");
    assert_eq!(read(&server, "late.txt"), "theirs");
    assert_eq!(read(&server, "plain"), "old");
    assert_eq!(read(&server, "dir/x"), "new");
    assert!(root.join("empty").is_dir());
    assert_eq!(parts(root), 0);
}

#[tokio::test]
async fn transfer_wrong_bodies_and_cancel_leave_the_original() {
    let (server, lab, host) = open().await;
    std::fs::write(server.root().join("f"), "original").unwrap();
    let manager = Manager::new(lab.engine.clone());
    let view = upload_of(&manager, &host, vec![planned("f", 100_000)]).await;
    let id = view.id.clone();
    let replace = Decision {
        all: Some(transfer::Choice::Replace),
        ..Decision::default()
    };
    manager.decide(&id, replace).unwrap();
    for body in [vec![7; 99_999], vec![7; 100_001]] {
        let sent = manager.receive(&id, 0, std::io::Cursor::new(body)).await;
        assert_eq!(sent.unwrap_err().code(), "unsupported");
        assert_eq!(read(&server, "f"), "original");
        assert_eq!(parts(server.root()), 0);
        assert_eq!(manager.view(&id).unwrap().state, "running");
    }
    assert!(!manager.busy().is_empty());
    let (mut page, body) = tokio::io::duplex(1024);
    let running = {
        let (manager, id) = (manager.clone(), id.clone());
        tokio::spawn(async move { manager.receive(&id, 0, body).await })
    };
    tokio::io::AsyncWriteExt::write_all(&mut page, &[7; 40_000])
        .await
        .unwrap();
    eventually("a partial file", || parts(server.root()) == 1).await;
    manager.cancel(&id);
    assert!(running.await.unwrap().is_err());
    assert_eq!(manager.view(&id).unwrap().state, "cancelled");
    assert_eq!(read(&server, "f"), "original");
    assert_eq!(parts(server.root()), 0);
    let after = manager.receive(&id, 0, &b""[..]).await;
    assert_eq!(after.unwrap_err().code(), "transfer-closed");
    assert!(manager.busy().is_empty());
}

#[tokio::test]
async fn transfer_a_silent_page_loses_its_slot_and_then_the_upload() {
    let (server, lab, host) = open().await;
    let manager = timed(
        &lab,
        transfer::Timing {
            slot_idle: Duration::from_millis(100),
            page_idle: Duration::from_millis(600),
            body_idle: Duration::from_millis(200),
            ..Default::default()
        },
    );
    let view = upload_of(&manager, &host, vec![planned("never", 1)]).await;
    reaches(&manager, &view.id, "waiting").await;
    let gone = reaches(&manager, &view.id, "cancelled").await;
    assert_eq!(gone.error.unwrap().error, "The page stopped sending.");
    // A request that brings nothing ends the upload too.
    let view = upload_of(&manager, &host, vec![planned("stalled", 10)]).await;
    let (_page, body) = tokio::io::duplex(64);
    assert!(manager.receive(&view.id, 0, body).await.is_err());
    assert_eq!(manager.view(&view.id).unwrap().state, "cancelled");
    assert_eq!(parts(server.root()), 0);
    assert!(!server.root().join("stalled").exists());
}

#[tokio::test]
async fn transfer_a_fourth_upload_waits_and_shutdown_cancels_all() {
    let (_server, lab, host) = open().await;
    let manager = Manager::new(lab.engine.clone());
    let mut ids = Vec::new();
    for n in 0..4 {
        let entries = vec![planned(&format!("f{n}"), 1)];
        ids.push(upload_of(&manager, &host, entries).await.id);
    }
    let states: Vec<_> = manager.list().iter().map(|row| row.state).collect();
    assert_eq!(states, ["running", "running", "running", "queued"]);
    let sent = manager.receive(&ids[3], 0, &b"x"[..]).await;
    assert_eq!(sent.unwrap_err().code(), "transfer-queued");
    manager.cancel(&ids[0]);
    reaches(&manager, &ids[3], "running").await;
    let mut changes = manager.changes();
    changes.borrow_and_update();
    manager.shutdown().await;
    assert!(changes.has_changed().unwrap());
    assert!(manager.list().iter().all(|row| row.state == "cancelled"));
    let spec = TransferSpec::Upload {
        folder: "/".into(),
        entries: vec![],
    };
    assert!(
        manager
            .transfer(&Endpoint::from(&host), spec)
            .await
            .is_err()
    );
}

#[tokio::test]
async fn transfer_plans_that_reach_outside_are_refused() {
    let (server, lab, host) = open().await;
    let manager = Manager::new(lab.engine.clone());
    let at = Endpoint::from(&host);
    let many: Vec<_> = (0..50_001).map(|n| planned(&n.to_string(), 0)).collect();
    for entries in [
        vec![planned("../x", 1)],
        vec![planned("/x", 1)],
        vec![planned("a/./b", 1)],
        vec![planned("a\nb", 1)],
        vec![planned("twice", 1), folder("twice")],
        vec![planned("a", 1), planned("a/b", 1)],
        many,
    ] {
        let spec = TransferSpec::Upload {
            folder: "/".into(),
            entries,
        };
        let refused = manager.transfer(&at, spec).await.unwrap_err();
        assert_eq!(refused.code(), "unsupported");
    }
    assert!(manager.list().is_empty());
    assert_eq!(server.accepted(), 0);
}

#[tokio::test]
async fn transfer_a_lost_connection_removes_the_partial_file_or_lists_it() {
    let (server, lab, host) = open().await;
    let manager = Manager::new(lab.engine.clone());
    for reachable in [true, false] {
        let name = format!("big-{reachable}");
        let view = upload_of(&manager, &host, vec![planned(&name, 200_000)]).await;
        let (mut page, body) = tokio::io::duplex(1024);
        let running = {
            let (manager, id) = (manager.clone(), view.id.clone());
            tokio::spawn(async move { manager.receive(&id, 0, body).await })
        };
        tokio::io::AsyncWriteExt::write_all(&mut page, &[1; 1000])
            .await
            .unwrap();
        eventually("a partial file", || parts(server.root()) == 1).await;
        if !reachable {
            // Nobody may sign in unasked.
            server.set_account(Account::password("secret"));
        }
        server.cut_after_bytes(1000);
        // The body ends with the pipe, which the write no longer reads.
        let _ = tokio::io::AsyncWriteExt::write_all(&mut page, &[1; 199_000]).await;
        drop(page);
        assert!(running.await.unwrap().is_err());
        let failed = reaches(&manager, &view.id, "failed").await;
        assert!(!server.root().join(&name).exists());
        if reachable {
            assert!(failed.leftover.is_empty(), "{:?}", failed.leftover);
            assert_eq!(parts(server.root()), 0);
            continue;
        }
        assert_eq!((failed.leftover.len(), parts(server.root())), (1, 1));
        server.set_account(Account {
            open: true,
            ..Account::default()
        });
        manager.cleanup(&view.id).await.unwrap();
        assert!(manager.view(&view.id).unwrap().leftover.is_empty());
        assert_eq!(parts(server.root()), 0);
    }
}

/// An app on the lab's engine, so that its host is trusted.
async fn web(lab: &Lab) -> (axum::Router, String, std::path::PathBuf, crate::App) {
    let path = lab.dir.path().join("app.db");
    let (mut state, token) = crate::tests::state_at(&path, true).await;
    state.store = lab.store.clone();
    state.ssh = lab.engine.clone();
    state.files = Manager::new(lab.engine.clone());
    (crate::router(state.clone()), token, path, state)
}
async fn send(
    app: &axum::Router,
    token: &str,
    method: &str,
    uri: &str,
    body: axum::body::Body,
) -> Response {
    let request = axum::http::Request::builder()
        .method(method)
        .uri(uri)
        .header("host", "127.0.0.1:4317")
        .header("authorization", format!("Bearer {token}"))
        .header("x-rs-termix-request", "1")
        .body(body)
        .unwrap();
    tower::ServiceExt::oneshot(app.clone(), request)
        .await
        .unwrap()
}

#[tokio::test]
async fn transfer_web_requests_upload_and_download_through_the_guard() {
    let (server, lab, host) = open().await;
    let root = server.root();
    let content: Vec<u8> = (0..100_000_u32).map(|n| (n % 251) as u8).collect();
    std::fs::write(root.join("plain.bin"), &content).unwrap();
    std::fs::create_dir(root.join("tree")).unwrap();
    std::fs::create_dir(root.join("tree/empty")).unwrap();
    std::fs::write(root.join("tree/inner.txt"), "inside the tree").unwrap();
    #[cfg(unix)]
    std::os::unix::fs::symlink("inner.txt", root.join("tree/link")).unwrap();
    let (app, token, _, state) = web(&lab).await;
    let target = serde_json::to_value(Endpoint::from(&host)).unwrap();
    let post = async |uri: &str, body: serde_json::Value| {
        crate::tests::call(&app, &token, "POST", uri, body).await
    };

    // Upload.
    let entries = serde_json::json!([{"path":"sent","kind":"file","size":4}]);
    let create =
        serde_json::json!({"target":target,"kind":"upload","folder":"/","entries":entries});
    let (status, row) = post("/api/files/transfers", create).await;
    assert_eq!(status, StatusCode::OK, "{row}");
    let uri = format!("/api/files/transfers/{}/0", row["id"].as_str().unwrap());
    let long = send(&app, &token, "PUT", &uri, "12345".into()).await;
    assert_eq!(long.status(), StatusCode::BAD_REQUEST);
    let sent = send(&app, &token, "PUT", &uri, "data".into()).await;
    assert_eq!(sent.status(), StatusCode::NO_CONTENT);
    reaches(&state.files, row["id"].as_str().unwrap(), "done").await;
    assert_eq!(read(&server, "sent"), "data");

    // Three downloads, two places.
    let mut ids = Vec::new();
    for path in ["/plain.bin", "/tree", "/plain.bin"] {
        let create = serde_json::json!({"target":target,"kind":"download","paths":[path]});
        let (status, row) = post("/api/files/transfers", create).await;
        assert_eq!(status, StatusCode::OK, "{row}");
        assert_eq!(
            (&row["state"], &row["ready"]),
            (&"queued".into(), &true.into())
        );
        ids.push(row["id"].as_str().unwrap().to_owned());
    }
    let act = |id: &str| format!("/api/files/transfers/{id}");
    let ticket = serde_json::json!({"action":"ticket"});
    let mut links = Vec::new();
    for id in &ids[..2] {
        let (status, reply) = post(&act(id), ticket.clone()).await;
        assert_eq!(status, StatusCode::OK, "{reply}");
        links.push(reply["url"].as_str().unwrap().to_owned());
    }
    let (status, reply) = post(&act(&ids[2]), ticket.clone()).await;
    assert_eq!(status, StatusCode::CONFLICT, "{reply}");
    assert_eq!(reply["code"], "transfer-queued");

    let get = async |link: &str| send(&app, &token, "GET", link, axum::body::Body::empty()).await;
    // Read by hand: the body gives its pieces back only when they are dropped.
    let whole = async |response: Response| {
        let mut body = response.into_body().into_data_stream();
        let mut all = Vec::new();
        while let Some(piece) = futures_util::StreamExt::next(&mut body).await {
            all.extend_from_slice(&piece.unwrap());
        }
        all
    };
    let plain = get(&links[0]).await;
    assert_eq!(plain.headers()["content-length"], "100000");
    assert_eq!(whole(plain).await, content);
    reaches(&state.files, &ids[0], "done").await;
    let tar = get(&links[1]).await;
    assert_eq!(tar.headers()["content-type"], "application/x-tar");
    let tar = whole(tar).await;
    assert_eq!(tar.len() % 512, 0);
    let listed = String::from_utf8_lossy(&tar);
    for wanted in ["tree/empty/", "tree/inner.txt", "inside the tree"] {
        assert!(listed.contains(wanted), "{wanted}");
    }
    #[cfg(unix)]
    assert!(listed.contains("tree/link"));
    reaches(&state.files, &ids[1], "done").await;

    // A browser that closes the download.
    std::fs::write(root.join("large"), vec![0; 4 << 20]).unwrap();
    let create = serde_json::json!({"target":target,"kind":"download","paths":["/large"]});
    let (_, row) = post("/api/files/transfers", create).await;
    let id = row["id"].as_str().unwrap().to_owned();
    let (_, reply) = post(&act(&id), ticket).await;
    let response = get(reply["url"].as_str().unwrap()).await;
    drop(response);
    reaches(&state.files, &id, "cancelled").await;

    let (status, _) = post(&act(&id), serde_json::json!({"action":"clear"})).await;
    assert_eq!(status, StatusCode::OK);
    let mut frames = http::frames(state.files.clone(), Endpoint::from(&host));
    let first = futures_util::StreamExt::next(&mut frames).await.unwrap();
    let first: serde_json::Value = serde_json::from_str(&first).unwrap();
    assert_eq!(first["type"], "transfers");
    assert!(!first.to_string().contains(&id));
}

#[cfg(unix)]
#[tokio::test]
async fn transfer_desktop_copies_never_merge_or_write_through_a_link() {
    use std::os::unix::fs::symlink;
    let (server, lab, host) = open().await;
    let root = server.root();
    std::fs::create_dir(root.join("logs")).unwrap();
    std::fs::write(root.join("logs/one"), "1").unwrap();
    symlink("one", root.join("logs/link")).unwrap();
    std::fs::write(root.join("note"), "remote").unwrap();
    let local = tempfile::tempdir().unwrap();
    let here = local.path();
    std::fs::create_dir(here.join("logs")).unwrap();
    std::fs::write(here.join("logs/mine"), "kept").unwrap();
    std::fs::write(here.join("outside"), "kept").unwrap();
    symlink("outside", here.join("note")).unwrap();
    let manager = Manager::new(lab.engine.clone());
    let at = Endpoint::from(&host);
    let download = async |path: &str, to: std::path::PathBuf| {
        let spec = TransferSpec::Download {
            paths: vec![path.into()],
            to: Some(to),
        };
        let view = manager.transfer(&at, spec).await.unwrap();
        reaches(&manager, &view.id, "done").await
    };
    let folder = download("/logs", here.to_owned()).await;
    assert_eq!((folder.files, folder.skipped_total), ((1, 1), 1));
    assert_eq!(
        std::fs::read_to_string(here.join("logs (2)/one")).unwrap(),
        "1"
    );
    assert_eq!(std::fs::read_dir(here.join("logs")).unwrap().count(), 1);
    // The save dialog asked about replacing: the link goes, not its target.
    download("/note", here.join("note")).await;
    assert_eq!(
        std::fs::read_to_string(here.join("note")).unwrap(),
        "remote"
    );
    assert_eq!(
        std::fs::read_to_string(here.join("outside")).unwrap(),
        "kept"
    );
    assert_eq!(parts(here), 0);

    let source = here.join("send");
    std::fs::create_dir_all(source.join("sub/empty")).unwrap();
    std::fs::write(source.join("sub/file"), "local").unwrap();
    symlink(here.join("outside"), source.join("way")).unwrap();
    let spec = TransferSpec::UploadLocal {
        folder: "/".into(),
        roots: vec![source],
    };
    let view = manager.transfer(&at, spec).await.unwrap();
    let done = reaches(&manager, &view.id, "done").await;
    assert_eq!((done.files, done.skipped_total), ((1, 1), 1));
    assert_eq!(read(&server, "send/sub/file"), "local");
    assert!(root.join("send/sub/empty").is_dir());
    assert!(!root.join("send/way").exists());
}

#[tokio::test]
async fn transfer_desktop_upload_is_retried_after_a_lost_connection() {
    let (server, lab, host) = open().await;
    let local = tempfile::tempdir().unwrap();
    let data: Vec<u8> = (0..8_u32 << 20).map(|n| (n % 251) as u8).collect();
    std::fs::write(local.path().join("big"), &data).unwrap();
    let manager = Manager::new(lab.engine.clone());
    server.cut_after_bytes(2 << 20);
    let spec = TransferSpec::UploadLocal {
        folder: "/".into(),
        roots: vec![local.path().join("big")],
    };
    let at = Endpoint::from(&host);
    let view = manager.transfer(&at, spec).await.unwrap();
    let done = reaches(&manager, &view.id, "done").await;
    assert!(server.accepted() > 1, "the connection was not cut");
    assert_eq!(std::fs::read(server.root().join("big")).unwrap(), data);
    // The first attempt's bytes are not counted again.
    assert_eq!(done.bytes, (8 << 20, Some(8 << 20)));
    assert_eq!(parts(server.root()), 0);
}

#[cfg(unix)]
#[tokio::test]
async fn transfer_a_cut_write_in_place_is_reported_when_the_retry_cannot_connect() {
    use std::os::unix::fs::PermissionsExt;
    let (server, lab, host) = open().await;
    // Nothing can be created beside the file, so it is written in place.
    let folder = server.root().join("closed");
    std::fs::create_dir(&folder).unwrap();
    std::fs::write(folder.join("big"), "old").unwrap();
    std::fs::set_permissions(&folder, std::fs::Permissions::from_mode(0o555)).unwrap();
    let local = tempfile::tempdir().unwrap();
    std::fs::write(local.path().join("big"), vec![1; 8 << 20]).unwrap();
    let manager = Manager::new(lab.engine.clone());
    let spec = TransferSpec::UploadLocal {
        folder: "/closed".into(),
        roots: vec![local.path().join("big")],
    };
    let view = manager
        .transfer(&Endpoint::from(&host), spec)
        .await
        .unwrap();
    // Nobody may sign in unasked, so the reconnect is refused.
    server.set_account(Account::password("secret"));
    server.cut_after_bytes(2 << 20);
    let replace = Decision {
        all: Some(transfer::Choice::Replace),
        files: Default::default(),
    };
    manager.decide(&view.id, replace).unwrap();
    let failed = reaches(&manager, &view.id, "failed").await;
    assert!(server.accepted() > 1, "there was no retry");
    assert_eq!(failed.error.unwrap().code, "unfinished");
    assert_ne!(std::fs::read(folder.join("big")).unwrap(), b"old");
    std::fs::set_permissions(&folder, std::fs::Permissions::from_mode(0o755)).unwrap();
}

#[tokio::test]
async fn transfer_a_lost_reply_after_the_rename_counts_as_arrived() {
    let (server, lab, host) = open().await;
    std::fs::write(server.root().join("kept"), "old").unwrap();
    let local = tempfile::tempdir().unwrap();
    let manager = Manager::new(lab.engine.clone());
    for (name, landed) in [("new", "new"), ("kept", "kept (2)")] {
        std::fs::write(local.path().join(name), "local").unwrap();
        let spec = TransferSpec::UploadLocal {
            folder: "/".into(),
            roots: vec![local.path().join(name)],
        };
        let view = manager
            .transfer(&Endpoint::from(&host), spec)
            .await
            .unwrap();
        let before = server.accepted();
        server.lose_rename_reply();
        if view.state == "conflict" {
            let both = Decision {
                all: Some(transfer::Choice::KeepBoth),
                files: Default::default(),
            };
            manager.decide(&view.id, both).unwrap();
        }
        let done = reaches(&manager, &view.id, "done").await;
        assert!(server.accepted() > before, "the connection was not cut");
        assert_eq!((done.files, done.skipped_total), ((1, 1), 0), "{name}");
        assert_eq!(done.bytes, (5, Some(5)));
        assert_eq!(read(&server, landed), "local");
    }
    assert!(!server.root().join("kept (3)").exists());
    assert_eq!(parts(server.root()), 0);
}

#[tokio::test]
async fn delete_and_permissions_refuse_the_home_folder_and_what_is_above_it() {
    let (server, lab, host) = open().await;
    put_file(&server, "home/deploy/file", "x");
    server.set_home("/home/deploy");
    let manager = Manager::new(lab.engine.clone());
    for path in ["/home/deploy", "/home"] {
        let delete = TransferSpec::Delete {
            paths: vec![path.into()],
        };
        let change = TransferSpec::Permissions {
            paths: vec![path.into()],
            files: 0o600,
            folders: 0o700,
        };
        for spec in [delete, change] {
            let refused = manager.transfer(&Endpoint::from(&host), spec).await;
            let why = refused.err().unwrap().to_string();
            assert!(why.contains("home folder"), "{path}: {why}");
        }
    }
    assert!(manager.list().is_empty());
    assert_eq!(read(&server, "home/deploy/file"), "x");
}

#[tokio::test]
async fn transfer_a_download_that_ends_short_says_so() {
    let (server, lab, host) = open().await;
    std::fs::write(server.root().join("f"), "0123456789").unwrap();
    let local = tempfile::tempdir().unwrap();
    let manager = Manager::new(lab.engine.clone());
    // The download keeps the listed size while it waits for a slot.
    let mut uploads = Vec::new();
    for n in 0..3 {
        let entries = vec![planned(&format!("u{n}"), 1)];
        uploads.push(upload_of(&manager, &host, entries).await.id);
    }
    let spec = TransferSpec::Download {
        paths: vec!["/f".into()],
        to: Some(local.path().join("f")),
    };
    let at = Endpoint::from(&host);
    let view = manager.transfer(&at, spec).await.unwrap();
    assert_eq!(view.state, "queued");
    std::fs::write(server.root().join("f"), "0123").unwrap();
    manager.cancel(&uploads[0]);
    let done = reaches(&manager, &view.id, "done").await;
    assert_eq!(done.skipped_total, 1, "{:?}", done.skipped);
    assert!(done.skipped[0].reason.contains("shorter"));
}

#[tokio::test]
async fn transfer_an_unfetched_web_download_is_given_up() {
    let (server, lab, host) = open().await;
    std::fs::write(server.root().join("f"), "x").unwrap();
    let timing = transfer::Timing {
        review: Duration::from_millis(300),
        ..Default::default()
    };
    let manager = timed(&lab, timing);
    let spec = TransferSpec::Download {
        paths: vec!["/f".into()],
        to: None,
    };
    let at = Endpoint::from(&host);
    let view = manager.transfer(&at, spec).await.unwrap();
    assert_eq!(view.state, "queued");
    assert!(manager.busy().is_empty());
    reaches(&manager, &view.id, "cancelled").await;
}

#[tokio::test]
async fn transfer_an_undecided_plan_expires() {
    let (server, lab, host) = open().await;
    std::fs::write(server.root().join("f"), "old").unwrap();
    let timing = transfer::Timing {
        review: Duration::from_millis(200),
        ..Default::default()
    };
    let manager = timed(&lab, timing);
    let view = upload_of(&manager, &host, vec![planned("f", 1)]).await;
    assert_eq!(view.state, "conflict");
    let expired = reaches(&manager, &view.id, "failed").await;
    assert_eq!(expired.error.unwrap().code, "review-expired");
    assert_eq!(read(&server, "f"), "old");
}

#[tokio::test]
async fn transfer_a_desktop_download_can_be_cancelled() {
    let (server, lab, host) = open().await;
    std::fs::write(server.root().join("big"), vec![7; 8 << 20]).unwrap();
    let local = tempfile::tempdir().unwrap();
    let manager = Manager::new(lab.engine.clone());
    server.delay_sftp(Duration::from_millis(100));
    let spec = TransferSpec::Download {
        paths: vec!["/big".into()],
        to: Some(local.path().join("big")),
    };
    let at = Endpoint::from(&host);
    let view = manager.transfer(&at, spec).await.unwrap();
    eventually("a partial file", || parts(local.path()) == 1).await;
    manager.cancel(&view.id);
    eventually("its removal", || parts(local.path()) == 0).await;
    assert_eq!(manager.view(&view.id).unwrap().state, "cancelled");
    assert!(!local.path().join("big").exists());
}

#[tokio::test]
async fn a_small_folder_of_a_warm_session_takes_three_round_trips() {
    let (server, lab, host) = open().await;
    for n in 0..50 {
        put_file(&server, &format!("d/{n}"), "x");
    }
    let manager = Manager::new(lab.engine.clone());
    let _tab = manager.hold(&Endpoint::from(&host));
    listing(&manager, &host, all("/d")).await;
    // REALPATH, OPENDIR and READDIR. A fourth round trip would reach this.
    let delay = Duration::from_millis(400);
    server.delay_sftp(delay);
    let begun = std::time::Instant::now();
    listing(&manager, &host, all("/d")).await;
    let took = begun.elapsed();
    assert!(took >= delay * 3 && took < delay * 4, "{took:?}");
}

// Rename, move, chmod

fn put_file(server: &Server, path: &str, text: &str) {
    let path = server.root().join(path);
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, text).unwrap();
}
fn seen(server: &Server, path: &str) -> Seen {
    let data = std::fs::metadata(server.root().join(path)).unwrap();
    let modified = data.modified().unwrap();
    let modified = modified.duration_since(std::time::UNIX_EPOCH).unwrap();
    Seen {
        size: data.len(),
        modified: Some(modified.as_secs() as i64),
    }
}
async fn moved(manager: &Manager, host: &Host, op: Op) -> Moved {
    match manager.call(&Endpoint::from(host), op).await {
        Ok(Reply::Moved(moved)) => moved,
        other => panic!("{other:?}"),
    }
}
fn rename(from: &str, to: &str, replace: Option<Seen>) -> Op {
    Op::Rename {
        from: from.into(),
        to: to.into(),
        replace,
    }
}

#[tokio::test]
async fn rename_replaces_only_what_was_shown() {
    let (server, lab, host) = open().await;
    let manager = Manager::new(lab.engine.clone());
    let at = Endpoint::from(&host);
    put_file(&server, "a", "new content");
    put_file(&server, "b", "old");
    std::fs::create_dir(server.root().join("folder")).unwrap();

    let taken = manager.call(&at, rename("/a", "/b", None)).await;
    assert!(matches!(taken, Ok(Reply::Taken(item)) if item.entry.size == 3));
    // It changed since it was shown.
    let shown = seen(&server, "b");
    put_file(&server, "b", "changed");
    let taken = manager.call(&at, rename("/a", "/b", Some(shown))).await;
    assert!(matches!(taken, Ok(Reply::Taken(item)) if item.entry.size == 7));
    assert_eq!(read(&server, "b"), "changed");
    // Folders are never replaced.
    let shown = seen(&server, "folder");
    let refused = manager
        .call(&at, rename("/a", "/folder", Some(shown)))
        .await;
    assert_eq!(refused.unwrap_err().code(), "unsupported");
    let refused = manager.call(&at, rename("/", "/x", None)).await;
    assert_eq!(refused.unwrap_err().code(), "unsupported");

    let replace = rename("/a", "/b", Some(seen(&server, "b")));
    assert!(matches!(
        manager.call(&at, replace).await,
        Ok(Reply::Item(_))
    ));
    assert_eq!(read(&server, "b"), "new content");
    assert!(!server.root().join("a").exists());
    // Undo.
    manager.call(&at, rename("/b", "/a", None)).await.unwrap();
    assert_eq!(read(&server, "a"), "new content");
}

#[tokio::test]
async fn move_waits_for_every_decision() {
    let (server, lab, host) = open().await;
    let manager = Manager::new(lab.engine.clone());
    for (path, text) in [
        ("in/one", "1"),
        ("in/two", "two"),
        ("in/three", "3"),
        ("in/sub/inner", "i"),
        ("out/two", "old two"),
        ("out/three", "old three"),
    ] {
        put_file(&server, path, text);
    }
    let paths: Vec<String> = [
        "/in/one",
        "/in/two",
        "/in/three",
        "/in/sub",
        "/in/sub/inner",
    ]
    .map(String::from)
    .into();
    let op = |decisions: HashMap<String, MoveChoice>| Op::Move {
        paths: paths.clone(),
        folder: "/out".into(),
        decisions,
    };
    let reply = moved(&manager, &host, op(HashMap::new())).await;
    let conflicts: Vec<_> = reply.conflicts.iter().map(|c| c.path.as_str()).collect();
    assert_eq!(conflicts, ["/in/two", "/in/three"]);
    assert!(reply.moved.is_empty() && server.root().join("in/one").exists());

    // The target changed since it was shown: nothing moves.
    let mut decisions = HashMap::from([
        (
            "/in/two".into(),
            MoveChoice::Replace(seen(&server, "out/two")),
        ),
        ("/in/three".into(), MoveChoice::Word(Word::KeepBoth)),
    ]);
    put_file(&server, "out/two", "newer two content");
    let reply = moved(&manager, &host, op(decisions.clone())).await;
    assert_eq!(reply.conflicts.len(), 1);
    assert!(reply.moved.is_empty() && server.root().join("in/three").exists());

    let current = MoveChoice::Replace(seen(&server, "out/two"));
    decisions.insert("/in/two".into(), current);
    let reply = moved(&manager, &host, op(decisions)).await;
    assert!(
        reply.conflicts.is_empty() && reply.failed.is_empty(),
        "{reply:?}"
    );
    let to: Vec<_> = reply.moved.iter().map(|m| m.to.as_str()).collect();
    assert_eq!(to, ["/out/one", "/out/two", "/out/three (2)", "/out/sub"]);
    assert_eq!(read(&server, "out/two"), "two");
    assert_eq!(read(&server, "out/three"), "old three");
    assert_eq!(read(&server, "out/sub/inner"), "i");

    let op = Op::Move {
        paths: vec!["/out".into()],
        folder: "/out/sub".into(),
        decisions: HashMap::new(),
    };
    let reply = moved(&manager, &host, op).await;
    assert_eq!((reply.moved.len(), reply.failed.len()), (0, 1));
}

#[cfg(unix)]
#[tokio::test]
async fn chmod_changes_the_named_items_and_never_a_link() {
    use std::os::unix::fs::PermissionsExt;
    let (server, lab, host) = open().await;
    let manager = Manager::new(lab.engine.clone());
    put_file(&server, "file", "x");
    std::os::unix::fs::symlink("file", server.root().join("link")).unwrap();
    let op = Op::Chmod {
        paths: vec!["/file".into(), "/link".into()],
        mode: 0o600,
    };
    let Ok(Reply::Changed(reply)) = manager.call(&Endpoint::from(&host), op).await else {
        panic!();
    };
    assert_eq!(reply.changed, ["/file"]);
    assert_eq!(reply.failed[0].path, "/link");
    let data = std::fs::metadata(server.root().join("file")).unwrap();
    assert_eq!(data.permissions().mode() & 0o7777, 0o600);
}

// Delete and permissions

async fn planned_delete(manager: &Manager, host: &Host, paths: &[&str]) -> TransferView {
    let paths = paths.iter().map(|path| (*path).to_owned()).collect();
    let spec = TransferSpec::Delete { paths };
    let view = manager.transfer(&Endpoint::from(host), spec).await.unwrap();
    reaches(manager, &view.id, "review").await
}

#[cfg(unix)]
#[tokio::test]
async fn delete_removes_what_was_reviewed_and_follows_no_link() {
    use std::os::unix::fs::symlink;
    let (server, lab, host) = open().await;
    let root = server.root();
    for path in ["outside/safe", "top/a/file", "top/b/file", "top/keep"] {
        put_file(&server, path, "x");
    }
    symlink("../outside", root.join("top/link")).unwrap();
    symlink("outside", root.join("chosen")).unwrap();
    let manager = Manager::new(lab.engine.clone());
    let at = Endpoint::from(&host);
    for paths in [vec!["/".to_owned()], vec!["/top/..".into()], vec![]] {
        let spec = TransferSpec::Delete { paths };
        assert!(manager.transfer(&at, spec).await.is_err());
    }

    let view = planned_delete(&manager, &host, &["/top", "/chosen", "/top/a"]).await;
    let review = view.review.unwrap();
    assert_eq!((review.files, review.folders, review.links), (3, 3, 2));
    assert_eq!(review.bytes, 3);
    assert_eq!(view.label, "2 items");

    // Changes after the review: a swapped folder, a changed and an added item.
    std::fs::rename(root.join("top/b"), root.join("moved")).unwrap();
    symlink("../outside", root.join("top/b")).unwrap();
    put_file(&server, "top/keep", "changed");
    put_file(&server, "top/added", "new");

    let other = manager.approve(&view.id, "wrong");
    assert_eq!(other, Err(FileFailure::ReviewExpired));
    manager.approve(&view.id, &review.ticket).unwrap();
    let again = manager.approve(&view.id, &review.ticket);
    assert_eq!(again, Err(FileFailure::Closed));
    let done = reaches(&manager, &view.id, "done").await;

    assert!(!root.join("chosen").exists() && root.join("chosen").symlink_metadata().is_err());
    assert_eq!(read(&server, "outside/safe"), "x");
    assert!(!root.join("top/a").exists());
    assert!(root.join("top/link").symlink_metadata().is_err());
    assert_eq!(read(&server, "top/keep"), "changed");
    assert_eq!(read(&server, "top/added"), "new");
    assert_eq!(read(&server, "moved/file"), "x");
    assert!(root.join("top/b").symlink_metadata().unwrap().is_symlink());
    let kept: Vec<_> = done.skipped.iter().map(|s| s.path.as_str()).collect();
    for path in ["/top/b/file", "/top/b", "/top/keep", "/top"] {
        assert!(kept.contains(&path), "{path}: {kept:?}");
    }
}

#[tokio::test]
async fn delete_reviews_expire_and_renew_by_digest() {
    let (server, lab, host) = open().await;
    put_file(&server, "d/file", "x");
    let timing = transfer::Timing {
        review: Duration::from_millis(500),
        ..Default::default()
    };
    let manager = timed(&lab, timing);
    let first = planned_delete(&manager, &host, &["/d"]).await;
    let ticket = first.review.clone().unwrap().ticket;
    let expired = reaches(&manager, &first.id, "failed").await;
    assert_eq!(expired.error.unwrap().code, "review-expired");
    let refused = manager.approve(&first.id, &ticket);
    assert_eq!(refused, Err(FileFailure::ReviewExpired));
    assert!(server.root().join("d/file").exists());

    let same = planned_delete(&manager, &host, &["/d"]).await;
    let digest = first.review.unwrap().digest;
    assert_eq!(same.review.unwrap().digest, digest);
    put_file(&server, "d/more", "y");
    let other = planned_delete(&manager, &host, &["/d"]).await;
    assert_ne!(other.review.unwrap().digest, digest);
}

#[tokio::test]
async fn delete_takes_only_its_own_ticket_and_can_be_cancelled_while_it_runs() {
    let (server, lab, host) = open().await;
    for n in 0..40 {
        put_file(&server, &format!("d/{n}/file"), "x");
    }
    put_file(&server, "other/file", "y");
    let manager = Manager::new(lab.engine.clone());
    let first = planned_delete(&manager, &host, &["/d"]).await;
    let second = planned_delete(&manager, &host, &["/other"]).await;
    let theirs = second.review.unwrap().ticket;
    let refused = manager.approve(&first.id, &theirs);
    assert_eq!(refused, Err(FileFailure::ReviewExpired));
    server.delay_sftp(Duration::from_millis(100));
    let ticket = first.review.unwrap().ticket;
    manager.approve(&first.id, &ticket).unwrap();
    let left = || {
        (0..40)
            .filter(|n| server.root().join(format!("d/{n}/file")).exists())
            .count()
    };
    eventually("the first removals", || left() < 40).await;
    manager.cancel(&first.id);
    assert_eq!(manager.view(&first.id).unwrap().state, "cancelled");
    assert!(server.root().join("d").exists());
    assert_eq!(read(&server, "other/file"), "y");
}

#[tokio::test]
async fn delete_can_be_cancelled_while_it_checks() {
    let (server, lab, host) = open().await;
    for n in 0..20 {
        put_file(&server, &format!("d/{n}/file"), "x");
    }
    let manager = Manager::new(lab.engine.clone());
    server.delay_sftp(Duration::from_millis(30));
    let spec = TransferSpec::Delete {
        paths: vec!["/d".into()],
    };
    let view = manager
        .transfer(&Endpoint::from(&host), spec)
        .await
        .unwrap();
    assert_eq!(view.state, "checking");
    manager.cancel(&view.id);
    let ticket = manager.approve(&view.id, "any");
    assert_eq!(ticket, Err(FileFailure::Closed));
    assert_eq!(manager.view(&view.id).unwrap().state, "cancelled");
    assert!(server.root().join("d/19/file").exists());
}

#[cfg(unix)]
#[tokio::test]
async fn permissions_reach_everything_inside_but_no_link() {
    use std::os::unix::fs::PermissionsExt;
    let (server, lab, host) = open().await;
    let root = server.root();
    put_file(&server, "d/sub/file", "x");
    put_file(&server, "outside", "x");
    std::os::unix::fs::symlink("../outside", root.join("d/link")).unwrap();
    let mode = |path: &str| {
        let data = std::fs::metadata(root.join(path)).unwrap();
        data.permissions().mode() & 0o7777
    };
    let before = mode("outside");
    let manager = Manager::new(lab.engine.clone());
    let spec = TransferSpec::Permissions {
        paths: vec!["/d".into()],
        files: 0o640,
        folders: 0o750,
    };
    let view = manager
        .transfer(&Endpoint::from(&host), spec)
        .await
        .unwrap();
    let view = reaches(&manager, &view.id, "review").await;
    let review = view.review.unwrap();
    assert_eq!((review.files, review.folders, review.links), (1, 2, 1));
    manager.approve(&view.id, &review.ticket).unwrap();
    let done = reaches(&manager, &view.id, "done").await;
    assert_eq!((done.files, done.skipped_total), ((3, 4), 0));
    assert_eq!(
        (
            mode("d"),
            mode("d/sub"),
            mode("d/sub/file"),
            mode("outside")
        ),
        (0o750, 0o750, 0o640, before)
    );
}

// Text

async fn opened(manager: &Manager, host: &Host, path: &str) -> Result<TextFile> {
    let op = Op::ReadText {
        path: path.into(),
        limit: DESKTOP_LIMIT,
    };
    match manager.call(&Endpoint::from(host), op).await? {
        Reply::Text(file) => Ok(*file),
        other => panic!("{other:?}"),
    }
}
async fn saved(
    manager: &Manager,
    host: &Host,
    path: &str,
    text: &str,
    revision: &str,
) -> Result<String> {
    let op = Op::SaveText {
        draft: Draft {
            path: path.into(),
            text: text.into(),
            revision: revision.into(),
            newline: Newline::Crlf,
            encoding: Encoding::Utf8Bom,
        },
        limit: DESKTOP_LIMIT,
    };
    match manager.call(&Endpoint::from(host), op).await? {
        Reply::Saved(saved) => Ok(saved.revision),
        other => panic!("{other:?}"),
    }
}

#[tokio::test]
async fn text_is_saved_only_over_what_was_opened() {
    let (server, lab, host) = open().await;
    let manager = Manager::new(lab.engine.clone());
    put_file(&server, "conf", "\u{feff}a\r\nb");
    put_file(&server, "latin", "x");
    std::fs::write(server.root().join("latin"), b"caf\xe9").unwrap();
    std::fs::write(server.root().join("big"), vec![b'a'; DESKTOP_LIMIT + 1]).unwrap();

    let file = opened(&manager, &host, "/conf").await.unwrap();
    assert_eq!((file.path.as_str(), file.writable), ("/conf", Some(true)));
    assert_eq!(file.document.text, "a\nb");
    let revision = saved(&manager, &host, "/conf", "a\nc", &file.document.revision)
        .await
        .unwrap();
    assert_eq!(read(&server, "conf"), "\u{feff}a\r\nc");
    put_file(&server, "conf", "someone else");
    let changed = saved(&manager, &host, "/conf", "mine", &revision).await;
    assert_eq!(changed, Err(FileFailure::FileChanged));
    assert_eq!(read(&server, "conf"), "someone else");

    let error = opened(&manager, &host, "/latin").await.err().unwrap();
    assert_eq!(error, FileFailure::NotText);
    let error = opened(&manager, &host, "/big").await.err().unwrap();
    assert_eq!(error, FileFailure::TooLong(DESKTOP_LIMIT));
    assert!(error.to_string().contains("256 KiB"), "{error}");

    // A new file is never written over another one.
    saved(&manager, &host, "/new", "n", "").await.unwrap();
    let taken = saved(&manager, &host, "/new", "again", "").await;
    assert_eq!(taken, Err(FileFailure::Exists));
    assert_eq!(read(&server, "new"), "\u{feff}n");
    assert_eq!(leftovers(&server), 0);
}

#[cfg(unix)]
#[tokio::test]
async fn text_follows_a_link_and_respects_a_read_only_file() {
    use std::os::unix::fs::PermissionsExt;
    let (server, lab, host) = open().await;
    let manager = Manager::new(lab.engine.clone());
    put_file(&server, "real", "content");
    std::os::unix::fs::symlink("real", server.root().join("link")).unwrap();
    let file = opened(&manager, &host, "/link").await.unwrap();
    assert_eq!(file.path, "/real");

    let path = server.root().join("real");
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o400)).unwrap();
    // Root may write anything.
    if std::fs::OpenOptions::new().write(true).open(&path).is_ok() {
        return;
    }
    let file = opened(&manager, &host, "/real").await.unwrap();
    assert_eq!(file.writable, Some(false));
    let refused = saved(&manager, &host, "/real", "x", &file.document.revision).await;
    assert_eq!(refused, Err(FileFailure::PermissionDenied));
    assert_eq!(read(&server, "real"), "content");
}

#[tokio::test]
async fn web_requests_of_files_are_guarded_and_answer_conflicts() {
    let (server, lab, host) = open().await;
    put_file(&server, "a", "1");
    put_file(&server, "b", "22");
    let (app, token, _, _) = web(&lab).await;
    for (method, uri) in [
        ("POST", "/api/files/v2"),
        ("POST", "/api/files/transfers"),
        ("POST", "/api/files/transfers/x"),
        ("PUT", "/api/files/transfers/x/0"),
        ("POST", "/api/files/stream"),
    ] {
        let request = || {
            axum::http::Request::builder()
                .method(method)
                .uri(uri)
                .header("host", "127.0.0.1:4317")
        };
        let body = || axum::body::Body::from("{}");
        let bare = request()
            .header("authorization", format!("Bearer {token}"))
            .body(body())
            .unwrap();
        let reply = tower::ServiceExt::oneshot(app.clone(), bare).await.unwrap();
        assert_eq!(reply.status(), StatusCode::UNSUPPORTED_MEDIA_TYPE, "{uri}");
        let unknown = request()
            .header("content-type", "application/json")
            .body(body())
            .unwrap();
        let reply = tower::ServiceExt::oneshot(app.clone(), unknown)
            .await
            .unwrap();
        assert_eq!(reply.status(), StatusCode::UNAUTHORIZED, "{uri}");
    }
    let target = serde_json::to_value(Endpoint::from(&host)).unwrap();
    let post = async |op: serde_json::Value| {
        let body = serde_json::json!({"target": target, "op": op});
        crate::tests::call(&app, &token, "POST", "/api/files/v2", body).await
    };
    let (status, reply) = post(serde_json::json!({"action":"rename","from":"/a","to":"/b"})).await;
    assert_eq!(status, StatusCode::CONFLICT, "{reply}");
    assert_eq!(
        (&reply["code"], &reply["size"]),
        (&"exists".into(), &2.into())
    );
    let decisions = serde_json::json!({"/a":"keepBoth"});
    let op = serde_json::json!({"action":"move","paths":["/a"],"folder":"/","decisions":decisions});
    let (status, reply) = post(op).await;
    assert_eq!(status, StatusCode::OK, "{reply}");
    let (_, reply) = post(serde_json::json!({"action":"readText","path":"/a"})).await;
    assert_eq!(
        (&reply["text"], &reply["newline"]),
        (&"1".into(), &"lf".into())
    );
    let op = serde_json::json!({"action":"saveText","path":"/a","text":"2","revision":"0",
        "newline":"lf","encoding":"utf-8"});
    let (status, reply) = post(op).await;
    assert_eq!(
        (status, &reply["code"]),
        (StatusCode::CONFLICT, &"file-changed".into())
    );
    let (status, _) = post(serde_json::json!({"action":"stat","path":"/a","extra":1})).await;
    assert!(status.is_client_error());
    // A permission change needs both values.
    let body = serde_json::json!({"target":target,"kind":"permissions","paths":["/a"]});
    let (status, _) = crate::tests::call(&app, &token, "POST", "/api/files/transfers", body).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
}

// FTP and FTPS
mod ftp_app;
