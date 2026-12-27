//! FTP and FTPS through the manager and the HTTP routes, against the server of
//! the client's own tests. Nothing outside this process is contacted.
use super::super::ftp::tests::{Ca, Lab as Ftpd, Node, PASSWORD, Running, encrypted};
use super::*;
use serde_json::{Value, json};
use std::{sync::atomic::Ordering, time::Duration};
use tokio::io::AsyncWriteExt;

/// A saved host at 127.0.0.1 and an app with its routes.
struct Stage {
    _server: Server,
    _lab: Lab,
    host: Host,
    app: axum::Router,
    token: String,
    state: crate::App,
}
async fn stage() -> Stage {
    let (server, lab, host) = open().await;
    let (app, token, _, state) = web(&lab).await;
    Stage {
        _server: server,
        _lab: lab,
        host,
        app,
        token,
        state,
    }
}
impl Stage {
    async fn op(&self, op: Value) -> (StatusCode, Value) {
        let body = json!({"target": Endpoint::from(&self.host), "op": op});
        call(&self.app, &self.token, "POST", "/api/files/v2", body).await
    }
    /// The code of a refused request.
    async fn refused(&self, op: Value) -> Value {
        let (status, body) = self.op(op).await;
        assert_ne!(status, StatusCode::OK, "{body}");
        body
    }
    async fn done(&self, op: Value) -> Value {
        let (status, body) = self.op(op).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        body
    }
    async fn choose(&self, protocol: &str, ftpd: &Running, more: Value) -> Value {
        let mut op = json!({"action":"endpoint","protocol":protocol,"port":ftpd.port,
            "username":"deploy","password":PASSWORD});
        for (key, value) in more.as_object().unwrap() {
            op[key] = value.clone();
        }
        self.done(op).await
    }
    async fn plain(&self, ftpd: &Running) {
        self.choose("ftp", ftpd, json!({"acceptPlain":true})).await;
    }
    fn manager(&self) -> &Manager {
        &self.state.files
    }
}
fn open_home() -> Value {
    json!({"action":"open"})
}
fn sent(ftpd: &Running, prefix: &str) -> usize {
    let log = ftpd.lab.log.lock().unwrap();
    log.iter().filter(|line| line.starts_with(prefix)).count()
}
fn file(ftpd: &Running, path: &str) -> Option<Vec<u8>> {
    match ftpd.lab.nodes.lock().unwrap().get(path) {
        Some(Node::File(data)) => Some(data.clone()),
        _ => None,
    }
}
fn no_part(ftpd: &Running) -> bool {
    let nodes = ftpd.lab.nodes.lock().unwrap();
    !nodes.keys().any(|name| name.contains(".rs-termix-"))
}

#[tokio::test]
async fn ftp_a_certificate_is_trusted_once_and_a_changed_one_is_refused_until_forgotten() {
    let stage = stage().await;
    let leaf = Ca::new().issue("127.0.0.1");
    let ftpd = encrypted(&leaf).start().await;
    let chosen = stage.choose("ftps", &ftpd, json!({})).await;
    assert_eq!(
        chosen,
        json!({"protocol":"ftps","port":ftpd.port,"username":"deploy"})
    );

    // First use: nothing about the account is sent.
    let body = stage.refused(open_home()).await;
    assert_eq!(body["code"], "certificate-untrusted");
    assert_eq!(body["certificate"]["sha256"], leaf.sha256.as_str());
    assert_eq!(sent(&ftpd, "USER") + sent(&ftpd, "PASS"), 0);

    // Another certificate is stored for this address and port.
    let other = "00".repeat(32);
    stage
        .done(json!({"action":"trustCertificate","sha256":other}))
        .await;
    let body = stage.refused(open_home()).await;
    assert_eq!(body["code"], "certificate-changed");
    assert_eq!(body["certificate"]["stored"], other.as_str());
    let body = stage
        .refused(json!({"action":"trustCertificate","sha256":leaf.sha256}))
        .await;
    assert_eq!(body["code"], "unsupported");
    assert_eq!(sent(&ftpd, "PASS"), 0);

    stage
        .done(json!({"action":"forgetCertificate","sha256":other}))
        .await;
    stage
        .done(json!({"action":"trustCertificate","sha256":leaf.sha256}))
        .await;
    let listing = stage.done(open_home()).await;
    assert_eq!(
        (&listing["protocol"], &listing["path"]),
        (&json!("ftps"), &json!("/home"))
    );

    // Forgetting drops the cached session: the next request decides again.
    stage
        .done(json!({"action":"forgetCertificate","sha256":leaf.sha256}))
        .await;
    let body = stage.refused(open_home()).await;
    assert_eq!(body["code"], "certificate-untrusted");
    assert_eq!(sent(&ftpd, "PASS"), 1);
}

#[tokio::test]
async fn ftp_plain_needs_consent_and_again_after_a_changed_port() {
    let stage = stage().await;
    let first = Ftpd::default().start().await;
    stage.choose("ftp", &first, json!({})).await;
    let body = stage.refused(open_home()).await;
    assert_eq!(body["code"], "plain-ftp-unconfirmed");
    assert!(first.lab.log.lock().unwrap().is_empty());
    stage.plain(&first).await;
    stage.done(open_home()).await;

    let second = Ftpd::default().start().await;
    stage.choose("ftp", &second, json!({})).await;
    let body = stage.refused(open_home()).await;
    assert_eq!(body["code"], "plain-ftp-unconfirmed");
    assert!(second.lab.log.lock().unwrap().is_empty());

    // A password belongs to the server it was entered for.
    stage
        .done(json!({"action":"endpoint","protocol":"ftp","port":first.port,"acceptPlain":true}))
        .await;
    let body = stage.refused(open_home()).await;
    assert_eq!(body["code"], "password-required");
}

#[tokio::test]
async fn ftp_uploads_and_downloads_and_replaces_where_rnto_does_not_overwrite() {
    let stage = stage().await;
    let ftpd = Ftpd {
        keeps_target: true,
        ..Ftpd::default()
    }
    .start()
    .await;
    stage.plain(&ftpd).await;
    let manager = stage.manager();
    let spec = TransferSpec::Upload {
        folder: "/home".into(),
        entries: vec![planned("a file", 3), planned("new", 4)],
    };
    let target = Endpoint::from(&stage.host);
    let view = manager.transfer(&target, spec).await.unwrap();
    assert_eq!((view.state, view.conflicts_total), ("conflict", 1));
    let all = Some(Choice::Replace);
    let decision = Decision {
        all,
        ..Default::default()
    };
    manager.decide(&view.id, decision).unwrap();
    manager.receive(&view.id, 0, &b"two"[..]).await.unwrap();
    manager.receive(&view.id, 1, &b"data"[..]).await.unwrap();
    let row = reaches(manager, &view.id, "done").await;
    assert!(row.kept.is_empty() && row.skipped.is_empty(), "{row:?}");
    assert_eq!(file(&ftpd, "/home/a file").unwrap(), b"two");
    assert_eq!(file(&ftpd, "/home/new").unwrap(), b"data");
    assert!(no_part(&ftpd));

    // Download through the web ticket.
    let create = json!({"target":target,"kind":"download","paths":["/home/a file"]});
    let (status, row) = call(
        &stage.app,
        &stage.token,
        "POST",
        "/api/files/transfers",
        create,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{row}");
    let uri = format!("/api/files/transfers/{}", row["id"].as_str().unwrap());
    let ticket = json!({"action":"ticket"});
    let (status, link) = call(&stage.app, &stage.token, "POST", &uri, ticket).await;
    assert_eq!(status, StatusCode::OK, "{link}");
    let url = link["url"].as_str().unwrap();
    let got = send(
        &stage.app,
        &stage.token,
        "GET",
        url,
        axum::body::Body::empty(),
    )
    .await;
    assert_eq!(got.status(), StatusCode::OK);
    let body = axum::body::to_bytes(got.into_body(), 1000).await.unwrap();
    assert_eq!(&body[..], b"two");
}

#[tokio::test]
async fn ftp_a_cancelled_upload_leaves_no_partial_file() {
    let stage = stage().await;
    let ftpd = Ftpd::default().start().await;
    stage.plain(&ftpd).await;
    let manager = stage.manager().clone();
    let spec = TransferSpec::Upload {
        folder: "/home".into(),
        entries: vec![planned("big", 1000)],
    };
    let view = manager
        .transfer(&Endpoint::from(&stage.host), spec)
        .await
        .unwrap();
    let (mut page, body) = tokio::io::duplex(64);
    page.write_all(b"half").await.unwrap();
    let receiving = tokio::spawn({
        let (manager, id) = (manager.clone(), view.id.clone());
        async move { manager.receive(&id, 0, body).await }
    });
    eventually("STOR", || sent(&ftpd, "STOR") == 1).await;
    manager.cancel(&view.id);
    assert!(receiving.await.unwrap().is_err());
    eventually("no partial file", || {
        sent(&ftpd, "DELE") == 1 && no_part(&ftpd)
    })
    .await;
    assert_eq!(file(&ftpd, "/home/big"), None);
    assert_eq!(manager.view(&view.id).unwrap().state, "cancelled");
    drop(page);
}

#[tokio::test]
async fn ftp_a_delete_and_permissions_work_from_listings() {
    let stage = stage().await;
    // Without MLSD and MLST.
    let ftpd = Ftpd::old().start().await;
    stage.plain(&ftpd).await;
    let manager = stage.manager();
    let target = Endpoint::from(&stage.host);
    let run = async |spec| {
        let view = manager.transfer(&target, spec).await.unwrap();
        let ticket = reaches(manager, &view.id, "review")
            .await
            .review
            .unwrap()
            .ticket;
        manager.approve(&view.id, &ticket).unwrap();
        reaches(manager, &view.id, "done").await
    };
    let row = run(TransferSpec::Permissions {
        paths: vec!["/home/docs".into()],
        files: 0o600,
        folders: 0o700,
    })
    .await;
    assert_eq!(row.files.0, 2, "{row:?}");
    assert_eq!(sent(&ftpd, "SITE CHMOD"), 2);

    let row = run(TransferSpec::Delete {
        paths: vec!["/home/docs".into(), "/home/a file".into()],
    })
    .await;
    assert_eq!((row.files, row.skipped_total), ((3, 3), 0), "{row:?}");
    assert_eq!(file(&ftpd, "/home/a file"), None);
    assert!(!ftpd.lab.nodes.lock().unwrap().contains_key("/home/docs"));
}

#[tokio::test]
async fn ftp_a_dropped_replacement_is_put_back_on_a_new_connection() {
    let stage = stage().await;
    let ftpd = Ftpd {
        keeps_target: true,
        ..Ftpd::default()
    }
    .start()
    .await;
    ftpd.lab.hangs.store(true, Ordering::Relaxed);
    stage.plain(&ftpd).await;
    let target = Endpoint::from(&stage.host);
    let (_, remote) = stage.manager().cache.ftp(&target).await.unwrap();
    let meter = Meter::default();
    let mut source = &b"other"[..];
    let write = remote.write("/home/a file", &mut source, Publish::Replace, &meter);
    // The rename of the new file into place is never answered.
    let hung = eventually("moved aside", || file(&ftpd, "/home/a file").is_none());
    let other = async {
        hung.await;
        // Another change that only waits for the session is dropped. The
        // replacement that is running is not its business.
        let rename = remote.rename("/home/empty", "/home/other", false);
        let waited = tokio::time::timeout(Duration::from_millis(200), rename).await;
        assert!(waited.is_err());
        tokio::time::sleep(Duration::from_millis(400)).await;
        assert_eq!(file(&ftpd, "/home/a file"), None);
    };
    tokio::select! {
        written = write => panic!("{written:?}"),
        () = other => {}
    }
    eventually("put back", || {
        file(&ftpd, "/home/a file").is_some_and(|data| data == b"hello") && no_part(&ftpd)
    })
    .await;
}

#[tokio::test]
async fn ftp_a_refusal_names_the_stored_endpoint() {
    let stage = stage().await;
    let named = async |protocol: &str, ftpd: &Running, code: &str| {
        let body = stage.refused(open_home()).await;
        assert_eq!(body["code"], code, "{body}");
        assert_eq!(
            body["endpoint"],
            json!({"protocol":protocol,"port":ftpd.port,"username":"deploy"}),
            "{code}"
        );
        assert!(!body.to_string().contains(PASSWORD), "{body}");
    };
    let plain = Ftpd::default().start().await;
    let chosen = json!({"action":"endpoint","protocol":"ftp","port":plain.port,
        "username":"deploy"});
    stage.done(chosen).await;
    named("ftp", &plain, "plain-ftp-unconfirmed").await;
    stage
        .done(json!({"action":"endpoint","protocol":"ftp","acceptPlain":true}))
        .await;
    named("ftp", &plain, "password-required").await;
    stage
        .done(json!({"action":"endpoint","protocol":"ftp","password":"synthetic-wrong"}))
        .await;
    named("ftp", &plain, "login-rejected").await;

    // It answers, but offers no encryption.
    stage.choose("ftps", &plain, json!({})).await;
    named("ftps", &plain, "encryption-unavailable").await;

    let leaf = Ca::new().issue("127.0.0.1");
    let tls = encrypted(&leaf).start().await;
    stage.choose("ftps", &tls, json!({})).await;
    named("ftps", &tls, "certificate-untrusted").await;
    stage
        .done(json!({"action":"trustCertificate","sha256":"00".repeat(32)}))
        .await;
    named("ftps", &tls, "certificate-changed").await;
}

/// Keeps the warnings of this test process.
struct Warnings(std::sync::Mutex<Vec<String>>);
impl log::Log for Warnings {
    fn enabled(&self, metadata: &log::Metadata) -> bool {
        metadata.level() <= log::Level::Warn
    }
    fn log(&self, record: &log::Record) {
        if self.enabled(record.metadata()) {
            self.0.lock().unwrap().push(record.args().to_string());
        }
    }
    fn flush(&self) {}
}
static WARNINGS: Warnings = Warnings(std::sync::Mutex::new(Vec::new()));

#[tokio::test]
async fn ftp_an_original_that_cannot_be_put_back_is_named_in_the_log() {
    log::set_logger(&WARNINGS).unwrap();
    log::set_max_level(log::LevelFilter::Warn);
    let stage = stage().await;
    let ftpd = Ftpd {
        keeps_target: true,
        ..Ftpd::default()
    }
    .start()
    .await;
    ftpd.lab.hangs.store(true, Ordering::Relaxed);
    stage.plain(&ftpd).await;
    let target = Endpoint::from(&stage.host);
    let (_, remote) = stage.manager().cache.ftp(&target).await.unwrap();
    let meter = Meter::default();
    let mut source = &b"other"[..];
    let write = remote.write("/home/a file", &mut source, Publish::Replace, &meter);
    let mut aside = String::new();
    let lost = async {
        eventually("moved aside", || file(&ftpd, "/home/a file").is_none()).await;
        // The set-aside original is out of reach, so the repair fails.
        let mut nodes = ftpd.lab.nodes.lock().unwrap();
        aside = nodes.keys().find(|n| n.ends_with(".bak")).unwrap().clone();
        nodes.remove(&aside);
    };
    tokio::select! {
        written = write => panic!("{written:?}"),
        () = lost => {}
    }
    eventually("named", || {
        let lines = WARNINGS.0.lock().unwrap();
        lines.iter().any(|line| line.contains(&aside))
    })
    .await;
}

#[tokio::test]
async fn ftp_a_link_listed_as_a_folder_is_left_out_of_a_change() {
    let stage = stage().await;
    // Every listing shows two folders. Where they are walked here, both are links.
    let ftpd = Ftpd {
        listing: Some("type=dir;UNIX.mode=0755; current\r\ntype=dir;UNIX.mode=0755; docs\r\n"),
        ..Ftpd::default()
    }
    .start()
    .await;
    for path in ["/home/docs/current", "/home/docs/docs"] {
        let link = Node::Link("/home/empty");
        ftpd.lab.nodes.lock().unwrap().insert(path.into(), link);
    }
    stage.plain(&ftpd).await;
    let manager = stage.manager();
    let target = Endpoint::from(&stage.host);
    for (path, changed) in [("/home/current", 0), ("/home/docs", 1)] {
        let spec = TransferSpec::Permissions {
            paths: vec![path.into()],
            files: 0o600,
            folders: 0o700,
        };
        let before = sent(&ftpd, "SITE CHMOD");
        let view = manager.transfer(&target, spec).await.unwrap();
        let review = reaches(manager, &view.id, "review").await.review.unwrap();
        assert_eq!(review.folders, changed, "{path}");
        manager.approve(&view.id, &review.ticket).unwrap();
        let row = reaches(manager, &view.id, "done").await;
        assert_eq!(row.skipped[0].reason, "kept: it is a link", "{path}");
        assert_eq!(sent(&ftpd, "SITE CHMOD") - before, changed as usize);
    }
    assert_eq!(sent(&ftpd, "SITE CHMOD 700 /home/docs/"), 0);
    assert_eq!(sent(&ftpd, "SITE CHMOD 700 /home/current"), 0);
    assert_eq!(sent(&ftpd, "RMD"), 0);
}

/// A server that lists every folder like this, with links where one is named.
/// So a link shows as a folder.
async fn disguised(lab: Ftpd, listing: &'static str, links: &[(&str, &'static str)]) -> Running {
    let ftpd = Ftpd {
        listing: Some(listing),
        ..lab
    }
    .start()
    .await;
    for (path, target) in links {
        let link = Node::Link(target);
        ftpd.lab.nodes.lock().unwrap().insert((*path).into(), link);
    }
    ftpd
}
/// One link leads out of `/home/docs`, the other back into it.
const LINKED: &str = "type=dir; current\r\ntype=dir; docs\r\ntype=file;size=5; f\r\n";
async fn linked() -> Running {
    let links = [
        ("/home/docs/current", "/home/empty"),
        ("/home/docs/docs", "/home/docs"),
    ];
    let ftpd = disguised(Ftpd::default(), LINKED, &links).await;
    let file = Node::File(b"hello".to_vec());
    ftpd.lab
        .nodes
        .lock()
        .unwrap()
        .insert("/home/docs/f".into(), file);
    ftpd
}
fn skips(row: &transfer::TransferView) -> Vec<(String, String)> {
    let mut skips: Vec<_> = row
        .skipped
        .iter()
        .map(|skip| (skip.path.clone(), skip.reason.clone()))
        .collect();
    skips.sort();
    skips
}
fn not_copied(paths: [&str; 2]) -> Vec<(String, String)> {
    paths
        .map(|path| (path.into(), "skipped: links are not copied".into()))
        .into()
}

#[tokio::test]
async fn ftp_a_desktop_download_does_not_enter_a_link_listed_as_a_folder() {
    let stage = stage().await;
    let ftpd = linked().await;
    stage.plain(&ftpd).await;
    let manager = stage.manager();
    let target = Endpoint::from(&stage.host);
    let local = tempfile::tempdir().unwrap();
    let spec = TransferSpec::Download {
        paths: vec!["/home/docs".into()],
        to: Some(local.path().into()),
    };
    let view = manager.transfer(&target, spec).await.unwrap();
    let row = reaches(manager, &view.id, "done").await;
    assert_eq!(
        skips(&row),
        not_copied(["/home/docs/current", "/home/docs/docs"])
    );
    let saved = local.path().join("docs");
    assert!(!saved.join("current").exists() && !saved.join("docs").exists());
    assert_eq!(std::fs::read(saved.join("f")).unwrap(), b"hello");

    // A folder that is selected through a link is no link itself.
    let honest = Ftpd::default().start().await;
    for (path, node) in [
        ("/home/docs/sub", Node::Folder),
        ("/home/docs/sub/g", Node::File(b"g".to_vec())),
    ] {
        honest.lab.nodes.lock().unwrap().insert(path.into(), node);
    }
    stage.plain(&honest).await;
    let local = tempfile::tempdir().unwrap();
    let spec = TransferSpec::Download {
        paths: vec!["/home/current/sub".into()],
        to: Some(local.path().into()),
    };
    let view = manager.transfer(&target, spec).await.unwrap();
    let row = reaches(manager, &view.id, "done").await;
    assert_eq!(row.skipped_total, 0, "{row:?}");
    assert_eq!(std::fs::read(local.path().join("sub/g")).unwrap(), b"g");
}

#[tokio::test]
async fn ftp_a_tar_download_does_not_enter_a_link_listed_as_a_folder() {
    let stage = stage().await;
    let ftpd = linked().await;
    stage.plain(&ftpd).await;
    let create = json!({"target":Endpoint::from(&stage.host),"kind":"download",
        "paths":["/home/docs"]});
    let (status, row) = call(
        &stage.app,
        &stage.token,
        "POST",
        "/api/files/transfers",
        create,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{row}");
    let id = row["id"].as_str().unwrap();
    let uri = format!("/api/files/transfers/{id}");
    let ticket = json!({"action":"ticket"});
    let (status, link) = call(&stage.app, &stage.token, "POST", &uri, ticket).await;
    assert_eq!(status, StatusCode::OK, "{link}");
    let url = link["url"].as_str().unwrap();
    let got = send(
        &stage.app,
        &stage.token,
        "GET",
        url,
        axum::body::Body::empty(),
    )
    .await;
    assert_eq!(got.status(), StatusCode::OK);
    let read = axum::body::to_bytes(got.into_body(), 1 << 20);
    let tar = tokio::time::timeout(Duration::from_secs(20), read)
        .await
        .expect("the archive did not end")
        .unwrap();
    let holds = |name: &[u8]| tar.windows(name.len()).any(|part| part == name);
    assert!(holds(b"docs/f"));
    assert!(!holds(b"docs/current/") && !holds(b"docs/docs/"));
    let row = reaches(stage.manager(), id, "done").await;
    assert_eq!(skips(&row), not_copied(["docs/current", "docs/docs"]));
}

#[tokio::test]
async fn ftp_an_upload_does_not_merge_into_a_link_listed_as_a_folder() {
    let stage = stage().await;
    let ftpd = linked().await;
    stage.plain(&ftpd).await;
    let manager = stage.manager();
    let target = Endpoint::from(&stage.host);
    let spec = || TransferSpec::Upload {
        folder: "/home/docs".into(),
        entries: vec![folder("current"), planned("current/x", 3)],
    };
    let view = manager.transfer(&target, spec()).await.unwrap();
    assert_eq!((view.state, view.conflicts_total), ("conflict", 1));
    manager.cancel(&view.id);

    // It appears only after the look at the destination, and MLST too calls it
    // a folder.
    let dressed = (
        "MLST /home/docs/current",
        "250-Listing\r\n type=dir; /home/docs/current\r\n250 End",
    );
    let lab = Ftpd {
        refuse: vec![dressed],
        ..Ftpd::default()
    };
    let later = disguised(lab, "", &[("/home/docs/current", "/home/empty")]).await;
    stage.plain(&later).await;
    let view = manager.transfer(&target, spec()).await.unwrap();
    assert_eq!(view.conflicts_total, 0);
    manager.receive(&view.id, 1, &b"new"[..]).await.unwrap();
    let row = reaches(manager, &view.id, "done").await;
    assert_eq!(row.skipped_total, 2, "{row:?}");
    assert_eq!(sent(&later, "STOR") + sent(&ftpd, "STOR"), 0);
}

#[tokio::test]
async fn ftp_permissions_leave_out_a_folder_that_could_not_be_checked() {
    let stage = stage().await;
    // Both are links. The server does not let anyone into the first.
    let lab = Ftpd {
        refuse: vec![("CWD /home/docs/current", "550 Permission denied")],
        ..Ftpd::default()
    };
    let links = [
        ("/home/docs/current", "/home/empty"),
        ("/home/docs/docs", "/home/empty"),
    ];
    let listing = "type=dir;UNIX.mode=0755; current\r\ntype=dir;UNIX.mode=0755; docs\r\n";
    let ftpd = disguised(lab, listing, &links).await;
    stage.plain(&ftpd).await;
    let manager = stage.manager();
    let target = Endpoint::from(&stage.host);
    let spec = TransferSpec::Permissions {
        paths: vec!["/home/docs".into()],
        files: 0o600,
        folders: 0o700,
    };
    let view = manager.transfer(&target, spec).await.unwrap();
    let review = reaches(manager, &view.id, "review").await.review.unwrap();
    assert_eq!(review.folders, 1);
    manager.approve(&view.id, &review.ticket).unwrap();
    let row = reaches(manager, &view.id, "done").await;
    assert_eq!(
        skips(&row),
        [
            (
                "/home/docs/current".into(),
                "kept: it could not be checked".into()
            ),
            ("/home/docs/docs".into(), "kept: it is a link".into()),
        ]
    );
    assert_eq!(sent(&ftpd, "SITE CHMOD"), 1);
    assert_eq!(sent(&ftpd, "SITE CHMOD 700 /home/docs/"), 0);

    // A delete still tries it: RMD never follows a link, and it is how an empty
    // folder that cannot be read is removed.
    let spec = TransferSpec::Delete {
        paths: vec!["/home/docs".into()],
    };
    let view = manager.transfer(&target, spec).await.unwrap();
    let review = reaches(manager, &view.id, "review").await.review.unwrap();
    assert_eq!(review.folders, 2);
    manager.approve(&view.id, &review.ticket).unwrap();
    reaches(manager, &view.id, "failed").await;
    assert_eq!(sent(&ftpd, "RMD /home/docs/current"), 1);
    let nodes = ftpd.lab.nodes.lock().unwrap();
    assert!(nodes.contains_key("/home/docs/current"));
    assert!(nodes.contains_key("/home/empty"));
}

/// A name that is not UTF-8 arrives like this, and a server may also not answer
/// at all. Neither says where the session is.
const NO_NAME: [&str; 2] = [
    "257 \"/home/o\u{fffd}d\" is current",
    "550 Can't get the current folder",
];
const UNNAMED: &str = "type=dir; current\r\ntype=file;size=5; f\r\n";
/// `/home/docs/current` is a link, listed as a folder, to a folder that PWD does
/// not name.
async fn unnamed(lab: Ftpd, reply: &'static str, listing: &'static str) -> Running {
    let lab = Ftpd {
        pwd: vec![("/home/odd", reply)],
        ..lab
    };
    let ftpd = disguised(lab, listing, &[("/home/docs/current", "/home/odd")]).await;
    let mut nodes = ftpd.lab.nodes.lock().unwrap();
    nodes.insert("/home/odd".into(), Node::Folder);
    nodes.insert("/home/docs/f".into(), Node::File(b"hello".to_vec()));
    drop(nodes);
    ftpd
}

#[tokio::test]
async fn ftp_permissions_and_delete_do_not_enter_a_folder_that_pwd_does_not_name() {
    // /home has to show docs as well. Inside it, that name is no folder at all.
    let listing = "type=dir; current\r\ntype=dir; docs\r\ntype=file;size=5; f\r\n";
    for reply in NO_NAME {
        let stage = stage().await;
        let ftpd = unnamed(Ftpd::default(), reply, listing).await;
        stage.plain(&ftpd).await;
        let manager = stage.manager();
        let target = Endpoint::from(&stage.host);
        let spec = TransferSpec::Permissions {
            paths: vec!["/home/docs".into()],
            files: 0o600,
            folders: 0o700,
        };
        let view = manager.transfer(&target, spec).await.unwrap();
        let review = reaches(manager, &view.id, "review").await.review.unwrap();
        assert_eq!((review.folders, review.files), (1, 1), "{reply}");
        manager.approve(&view.id, &review.ticket).unwrap();
        let row = reaches(manager, &view.id, "done").await;
        let kept = |path: &str| (path.into(), "kept: it could not be checked".into());
        let both = [kept("/home/docs/current"), kept("/home/docs/docs")];
        assert_eq!(skips(&row), both, "{reply}");
        assert_eq!(sent(&ftpd, "SITE CHMOD"), 2, "{reply}");
        assert_eq!(sent(&ftpd, "SITE CHMOD 700 /home/docs/current"), 0);
        assert_eq!(sent(&ftpd, "SITE CHMOD 600 /home/docs/current"), 0);

        let spec = TransferSpec::Delete {
            paths: vec!["/home/docs".into()],
        };
        let view = manager.transfer(&target, spec).await.unwrap();
        let review = reaches(manager, &view.id, "review").await.review.unwrap();
        manager.approve(&view.id, &review.ticket).unwrap();
        reaches(manager, &view.id, "failed").await;
        assert_eq!(sent(&ftpd, "DELE /home/docs/current"), 0, "{reply}");
    }
}

#[tokio::test]
async fn ftp_a_desktop_download_does_not_enter_a_folder_that_pwd_does_not_name() {
    for reply in NO_NAME {
        let stage = stage().await;
        let ftpd = unnamed(Ftpd::default(), reply, UNNAMED).await;
        stage.plain(&ftpd).await;
        let manager = stage.manager();
        let target = Endpoint::from(&stage.host);
        let skipped = |path: &str| (path.to_owned(), "skipped: it could not be read".to_owned());
        let local = tempfile::tempdir().unwrap();
        let spec = TransferSpec::Download {
            paths: vec!["/home/docs".into()],
            to: Some(local.path().into()),
        };
        let view = manager.transfer(&target, spec).await.unwrap();
        let row = reaches(manager, &view.id, "done").await;
        assert_eq!(skips(&row), [skipped("/home/docs/current")], "{reply}");
        assert!(!local.path().join("docs/current/f").exists(), "{reply}");
        assert_eq!(sent(&ftpd, "RETR /home/docs/current"), 0);
    }
}

#[tokio::test]
async fn ftp_a_tar_download_does_not_enter_a_folder_that_pwd_does_not_name() {
    for reply in NO_NAME {
        let stage = stage().await;
        let ftpd = unnamed(Ftpd::default(), reply, UNNAMED).await;
        stage.plain(&ftpd).await;
        let manager = stage.manager();
        let target = Endpoint::from(&stage.host);
        let skipped = |path: &str| (path.to_owned(), "skipped: it could not be read".to_owned());
        let create = json!({"target":target,"kind":"download","paths":["/home/docs"]});
        let (status, row) = call(
            &stage.app,
            &stage.token,
            "POST",
            "/api/files/transfers",
            create,
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{row}");
        let id = row["id"].as_str().unwrap();
        let uri = format!("/api/files/transfers/{id}");
        let ticket = json!({"action":"ticket"});
        let (status, link) = call(&stage.app, &stage.token, "POST", &uri, ticket).await;
        assert_eq!(status, StatusCode::OK, "{link}");
        let url = link["url"].as_str().unwrap();
        let empty = axum::body::Body::empty();
        let got = send(&stage.app, &stage.token, "GET", url, empty).await;
        assert_eq!(got.status(), StatusCode::OK);
        let read = axum::body::to_bytes(got.into_body(), 1 << 20);
        tokio::time::timeout(Duration::from_secs(20), read)
            .await
            .expect("the archive did not end")
            .unwrap();
        let row = reaches(manager, id, "done").await;
        assert_eq!(skips(&row), [skipped("docs/current")], "{reply}");
        assert_eq!(sent(&ftpd, "RETR /home/docs/current"), 0, "{reply}");
    }
}

#[tokio::test]
async fn ftp_an_upload_does_not_merge_into_a_folder_that_pwd_does_not_name() {
    for reply in NO_NAME {
        let stage = stage().await;
        let ftpd = unnamed(Ftpd::default(), reply, UNNAMED).await;
        stage.plain(&ftpd).await;
        let manager = stage.manager();
        let target = Endpoint::from(&stage.host);
        // An upload: at the look at the destination.
        let spec = || TransferSpec::Upload {
            folder: "/home/docs".into(),
            entries: vec![folder("current"), planned("current/x", 3)],
        };
        let view = manager.transfer(&target, spec()).await.unwrap();
        assert_eq!(
            (view.state, view.conflicts_total),
            ("conflict", 1),
            "{reply}"
        );
        manager.cancel(&view.id);

        // And when it appears only after that look.
        let dressed = (
            "MLST /home/docs/current",
            "250-Listing\r\n type=dir; /home/docs/current\r\n250 End",
        );
        let lab = Ftpd {
            refuse: vec![dressed],
            pwd: vec![("/home/odd", reply)],
            ..Ftpd::default()
        };
        let later = disguised(lab, "", &[("/home/docs/current", "/home/odd")]).await;
        let odd = ("/home/odd".into(), Node::Folder);
        later.lab.nodes.lock().unwrap().extend([odd]);
        stage.plain(&later).await;
        let view = manager.transfer(&target, spec()).await.unwrap();
        assert_eq!(view.conflicts_total, 0);
        manager.receive(&view.id, 1, &b"new"[..]).await.unwrap();
        let row = reaches(manager, &view.id, "done").await;
        assert_eq!(row.skipped_total, 2, "{row:?}");
        assert_eq!(sent(&later, "STOR"), 0, "{reply}");
    }
}

#[tokio::test]
async fn ftp_permissions_of_a_selected_link_listed_as_a_folder_are_refused() {
    let links = [None, Some(NO_NAME[0]), Some(NO_NAME[1])];
    for reply in links {
        let stage = stage().await;
        // MLST calls the link a folder as well.
        let dressed = (
            "MLST /home/docs/current",
            "250-Listing\r\n type=dir; /home/docs/current\r\n250 End",
        );
        // This server's MLST does not go through a link above the item.
        let through = (
            "MLST /home/current/sub",
            "250-Listing\r\n type=dir; /home/current/sub\r\n250 End",
        );
        let lab = Ftpd {
            refuse: vec![dressed, through],
            pwd: reply
                .map(|reply| ("/home/odd", reply))
                .into_iter()
                .collect(),
            ..Ftpd::default()
        };
        let ftpd = disguised(lab, "", &[("/home/docs/current", "/home/odd")]).await;
        for (path, node) in [
            ("/home/odd", Node::Folder),
            ("/home/docs/sub", Node::Folder),
        ] {
            ftpd.lab.nodes.lock().unwrap().insert(path.into(), node);
        }
        // The second path is a folder reached through a link: it is changed.
        stage.plain(&ftpd).await;
        let done = stage
            .done(json!({"action":"chmod","mode":0o700,
                "paths":["/home/docs/current","/home/current/sub"]}))
            .await;
        assert_eq!(done["changed"], json!(["/home/current/sub"]), "{done}");
        assert_eq!(done["failed"][0]["path"], "/home/docs/current", "{done}");
        let why = done["failed"][0].to_string();
        let expected = match reply {
            None => "permissions of a link",
            Some(_) => "could not check",
        };
        assert!(why.contains(expected), "{why}");
        assert_eq!(sent(&ftpd, "SITE CHMOD"), 1, "{reply:?}");
        assert_eq!(sent(&ftpd, "SITE CHMOD 700 /home/current/sub"), 1);
    }
}

#[tokio::test]
async fn ftp_a_folder_that_became_an_unnamed_link_after_the_review_is_left_alone() {
    let stage = stage().await;
    // MLST calls the later link a folder as well.
    let dressed = (
        "MLST /home/docs/sub",
        "250-Listing\r\n type=dir; /home/docs/sub\r\n250 End",
    );
    let lab = Ftpd {
        refuse: vec![dressed],
        pwd: vec![("/home/odd", NO_NAME[0])],
        ..Ftpd::default()
    };
    let ftpd = lab.start().await;
    for (path, node) in [
        ("/home/odd", Node::Folder),
        ("/home/odd/g", Node::File(b"g".to_vec())),
        ("/home/docs/sub", Node::Folder),
        ("/home/docs/sub/g", Node::File(b"g".to_vec())),
    ] {
        ftpd.lab.nodes.lock().unwrap().insert(path.into(), node);
    }
    stage.plain(&ftpd).await;
    let manager = stage.manager();
    let target = Endpoint::from(&stage.host);
    let spec = TransferSpec::Delete {
        paths: vec!["/home/docs".into()],
    };
    let view = manager.transfer(&target, spec).await.unwrap();
    let review = reaches(manager, &view.id, "review").await.review.unwrap();
    {
        let mut nodes = ftpd.lab.nodes.lock().unwrap();
        nodes.remove("/home/docs/sub/g");
        nodes.insert("/home/docs/sub".into(), Node::Link("/home/odd"));
    }
    manager.approve(&view.id, &review.ticket).unwrap();
    eventually("finished", || {
        let state = manager.view(&view.id).unwrap().state;
        state == "done" || state == "failed"
    })
    .await;
    assert_eq!(sent(&ftpd, "DELE /home/docs/sub/g"), 0);
    assert_eq!(file(&ftpd, "/home/odd/g").unwrap(), b"g");
}

#[tokio::test]
async fn ftp_permissions_leave_alone_a_folder_that_became_a_link_after_the_review() {
    let replies = [
        (None, "kept: it is a link"),
        (Some(NO_NAME[0]), "kept: it could not be checked"),
        (Some(NO_NAME[1]), "kept: it could not be checked"),
    ];
    for (reply, reason) in replies {
        let stage = stage().await;
        let lab = Ftpd {
            links_as_folders: true,
            pwd: reply
                .map(|reply| ("/home/odd", reply))
                .into_iter()
                .collect(),
            ..Ftpd::default()
        };
        let ftpd = lab.start().await;
        for (path, node) in [
            ("/home/odd", Node::Folder),
            ("/home/odd/g", Node::File(b"g".to_vec())),
            ("/home/docs/kept", Node::Folder),
            ("/home/docs/sub", Node::Folder),
            ("/home/docs/sub/g", Node::File(b"g".to_vec())),
        ] {
            ftpd.lab.nodes.lock().unwrap().insert(path.into(), node);
        }
        stage.plain(&ftpd).await;
        let manager = stage.manager();
        let target = Endpoint::from(&stage.host);
        let spec = TransferSpec::Permissions {
            paths: vec!["/home/docs".into()],
            files: 0o600,
            folders: 0o700,
        };
        let view = manager.transfer(&target, spec).await.unwrap();
        let review = reaches(manager, &view.id, "review").await.review.unwrap();
        assert_eq!((review.folders, review.files), (3, 2), "{reply:?}");
        {
            let mut nodes = ftpd.lab.nodes.lock().unwrap();
            nodes.remove("/home/docs/sub/g");
            nodes.insert("/home/docs/sub".into(), Node::Link("/home/odd"));
        }
        manager.approve(&view.id, &review.ticket).unwrap();
        let row = reaches(manager, &view.id, "done").await;
        for changed in [
            "SITE CHMOD 600 /home/docs/inner",
            "SITE CHMOD 700 /home/docs/kept",
            "SITE CHMOD 700 /home/docs",
        ] {
            let log = ftpd.lab.log.lock().unwrap();
            assert!(
                log.iter().any(|line| line == changed),
                "{changed} {reply:?}"
            );
        }
        // Nothing for the replaced item, or for anything behind it.
        assert_eq!(sent(&ftpd, "SITE CHMOD"), 3, "{reply:?}");
        assert_eq!(
            skips(&row),
            [
                ("/home/docs/sub".into(), reason.into()),
                (
                    "/home/docs/sub/g".into(),
                    "kept: its folder changed since the review".into()
                ),
            ],
            "{reply:?}"
        );
    }
}

#[tokio::test]
async fn ftp_permissions_change_each_folder_directly_after_its_own_check() {
    let stage = stage().await;
    let ftpd = Ftpd::default().start().await;
    let subfolders: Vec<String> = (0..8).map(|n| format!("/home/wide/s{n}")).collect();
    {
        let mut nodes = ftpd.lab.nodes.lock().unwrap();
        nodes.insert("/home/wide".into(), Node::Folder);
        for name in ["a", "b", "c", "s0/d"] {
            nodes.insert(format!("/home/wide/{name}"), Node::File(b"x".to_vec()));
        }
        for folder in &subfolders {
            nodes.insert(folder.clone(), Node::Folder);
        }
    }
    stage.plain(&ftpd).await;
    let manager = stage.manager();
    let target = Endpoint::from(&stage.host);
    let spec = TransferSpec::Permissions {
        paths: vec!["/home/wide".into()],
        files: 0o600,
        folders: 0o700,
    };
    let view = manager.transfer(&target, spec).await.unwrap();
    let review = reaches(manager, &view.id, "review").await.review.unwrap();
    assert_eq!((review.folders, review.files), (9, 4));
    manager.approve(&view.id, &review.ticket).unwrap();
    let row = reaches(manager, &view.id, "done").await;
    assert_eq!(row.skipped_total, 0, "{:?}", skips(&row));
    assert_eq!(sent(&ftpd, "SITE CHMOD 600"), 4);
    assert_eq!(sent(&ftpd, "SITE CHMOD 700"), 9);
    let log = ftpd.lab.log.lock().unwrap();
    for folder in subfolders.iter().map(String::as_str).chain(["/home/wide"]) {
        let change = format!("SITE CHMOD 700 {folder}");
        let at = log.iter().position(|line| *line == change).expect(&change);
        // Nothing of this session comes between the check and the change.
        assert_eq!(
            log[at - 2..at],
            [format!("CWD {folder}"), "PWD".into()],
            "{change}"
        );
    }
}

#[tokio::test]
async fn ftp_desktop_copies_are_retried_once_after_a_lost_connection() {
    let stage = stage().await;
    let ftpd = Ftpd::default().start().await;
    stage.plain(&ftpd).await;
    let manager = stage.manager();
    let target = Endpoint::from(&stage.host);
    let local = tempfile::tempdir().unwrap();
    // Without a reply to a command, and to a change.
    for (verb, name) in [("STOR", "one"), ("RNTO", "two")] {
        std::fs::write(local.path().join(name), name).unwrap();
        *ftpd.lab.hang_up.lock().unwrap() = Some(verb);
        let spec = TransferSpec::UploadLocal {
            folder: "/home".into(),
            roots: vec![local.path().join(name)],
        };
        let view = manager.transfer(&target, spec).await.unwrap();
        let row = reaches(manager, &view.id, "done").await;
        assert_eq!((row.files, row.skipped_total), ((1, 1), 0), "{verb}");
        let arrived = file(&ftpd, &format!("/home/{name}"));
        assert_eq!(arrived.as_deref(), Some(name.as_bytes()));
    }
    *ftpd.lab.hang_up.lock().unwrap() = Some("RETR");
    let to = local.path().join("back");
    let spec = TransferSpec::Download {
        paths: vec!["/home/a file".into()],
        to: Some(to.clone()),
    };
    let view = manager.transfer(&target, spec).await.unwrap();
    reaches(manager, &view.id, "done").await;
    assert_eq!(std::fs::read(&to).unwrap(), b"hello");
    assert!(no_part(&ftpd));
}
