//! Requests through the built-in SSH engine against its loopback test server.
use super::*;
use crate::ssh::{
    AuthPreference, PromptKind,
    testing::{Account, Lab, Server, agreeable, eventually, options},
};
use rs_termix_core::Host;

fn request(host: &Host, action: &str, path: &str) -> FileRequest {
    FileRequest {
        host_id: host.id.clone(),
        address: host.address.clone(),
        port: host.port,
        username: host.username.clone(),
        protocol: "sftp".into(),
        password: String::new(),
        action: action.into(),
        path: path.into(),
        data: String::new(),
        replace: false,
    }
}
fn upload(host: &Host, path: &str, data: &[u8], replace: bool) -> FileRequest {
    FileRequest {
        data: STANDARD.encode(data),
        replace,
        ..request(host, "upload", path)
    }
}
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
async fn failed(lab: &Lab, host: &Host, req: FileRequest) -> FileFailure {
    let result = execute_with(&lab.engine, host.clone(), req).await;
    result.err().unwrap().downcast().unwrap()
}
async fn text(response: Response) -> serde_json::Value {
    assert_eq!(response.status(), StatusCode::BAD_REQUEST);
    let body = axum::body::to_bytes(response.into_body(), 65536).await;
    serde_json::from_slice(&body.unwrap()).unwrap()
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
async fn files_reject_changed_profile_before_connecting() {
    let (server, lab, host) = open().await;
    for protocol in ["ftp", "sftp"] {
        let mut req = request(&host, "list", ".");
        req.protocol = protocol.into();
        req.address = "192.0.2.1".into();
        let error = failed(&lab, &host, req).await;
        assert_eq!(error.to_string(), "File operation failed: Profile changed");
    }
    // Retargeted after the caller read it.
    lab.store.delete_host(&host.id).await.unwrap();
    let error = failed(&lab, &host, request(&host, "list", ".")).await;
    assert_eq!(error, FileFailure::Ssh(SshError::HostChanged));
    assert_eq!(server.accepted(), 0);
}
#[tokio::test]
async fn oversized_upload_states_the_limit() {
    let (server, lab, host) = open().await;
    let req = upload(&host, "/large", &vec![0; LIMIT + 1], false);
    assert_eq!(failed(&lab, &host, req).await, FileFailure::TooLarge);
    std::fs::write(server.root().join("large"), vec![0; LIMIT + 1]).unwrap();
    let error = failed(&lab, &host, request(&host, "download", "/large")).await;
    assert_eq!(error, FileFailure::TooLarge);
}
#[tokio::test]
async fn sftp_takes_no_password_with_the_request() {
    let (server, lab, host) = open().await;
    let mut req = request(&host, "list", "/");
    req.password = "hunter2".into();
    let error = failed(&lab, &host, req).await.to_string();
    assert!(error.contains("does not take a password") && !error.contains("hunter2"));
    assert_eq!(server.accepted(), 0);
}

#[tokio::test]
async fn every_operation_shares_one_connection() {
    let (server, lab, host) = open().await;
    let run = |req| execute_with(&lab.engine, host.clone(), req);
    run(request(&host, "mkdir", "/docs")).await.unwrap();
    // An existing directory is fine.
    run(request(&host, "mkdir", "/docs")).await.unwrap();
    // Several blocks and a remainder.
    let data: Vec<u8> = (0..100_000u32).map(|n| (n % 251) as u8).collect();
    let file = server.root().join("docs/data.bin");
    run(upload(&host, "/docs/data.bin", &data, false))
        .await
        .unwrap();
    assert_eq!(std::fs::read(&file).unwrap(), data);

    let taken = run(upload(&host, "/docs/data.bin", b"other", false)).await;
    assert!(is_conflict(&taken.err().unwrap()));
    let mut copy = upload(&host, "/docs/data.bin", b"copy", false);
    copy.action = "upload_copy".into();
    let saved = run(copy).await.unwrap().saved_path;
    assert_eq!(saved.as_deref(), Some("/docs/data (2).bin"));
    assert_eq!(std::fs::read(&file).unwrap(), data);

    let down = run(request(&host, "download", "/docs/data.bin"))
        .await
        .unwrap();
    assert_eq!(STANDARD.decode(down.data).unwrap(), data);
    let listed = run(request(&host, "list", "/docs")).await.unwrap();
    let mut entries: Vec<_> = listed
        .entries
        .into_iter()
        .map(|e| (e.name, e.directory, e.size))
        .collect();
    entries.sort();
    assert_eq!(
        entries,
        [
            ("data (2).bin".into(), false, 4),
            ("data.bin".into(), false, 100_000)
        ]
    );
    assert_eq!(server.accepted(), 1);
    assert_eq!(server.count("sftp"), 7);
}

#[tokio::test]
async fn replacing_renames_a_complete_file_over_the_original() {
    let (server, lab, host) = open().await;
    let file = server.root().join("notes");
    std::fs::write(&file, b"original").unwrap();
    // A second name keeps the old content only if the file was not rewritten.
    std::fs::hard_link(&file, server.root().join("before")).unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o640)).unwrap();
    }
    execute_with(
        &lab.engine,
        host.clone(),
        upload(&host, "/notes", b"new", true),
    )
    .await
    .unwrap();
    assert_eq!(std::fs::read(&file).unwrap(), b"new");
    let before = std::fs::read(server.root().join("before")).unwrap();
    assert_eq!(before, b"original");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = std::fs::metadata(&file).unwrap().permissions().mode();
        assert_eq!(mode & 0o7777, 0o640);
    }
    assert_eq!(leftovers(&server), 0);
}

#[tokio::test]
async fn server_refusals_are_typed_and_not_retried() {
    let (server, lab, host) = open().await;
    for action in ["list", "download"] {
        let error = failed(&lab, &host, request(&host, action, "/missing")).await;
        assert_eq!(error, FileFailure::NotFound, "{action}");
        // The test server denies everything above its directory.
        let error = failed(&lab, &host, request(&host, action, "/../up")).await;
        assert_eq!(error, FileFailure::PermissionDenied, "{action}");
    }
    let error = failed(&lab, &host, upload(&host, "/../up", b"x", false)).await;
    assert_eq!(error, FileFailure::PermissionDenied);
    assert_eq!((server.count("sftp"), server.accepted()), (5, 1));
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
    for _ in 0..2 {
        let reply = execute_with(&lab.engine, host.clone(), request(&host, "list", "/"))
            .await
            .unwrap();
        assert_eq!(reply.entries[0].name, "hello");
    }
    let expected = [(true, Purpose::Files), (false, Purpose::Files)];
    assert_eq!(*purposes.lock().unwrap(), expected);
    assert_eq!(user.asked(), 2);
}

#[tokio::test]
async fn sign_in_failures_reach_the_reply_with_a_code() {
    let server = Server::start(Account::password("right")).await;
    let lab = Lab::new(options()).await;
    let host = lab.trusted(&server).await;
    let user = lab.answer(|_| Some(crate::ssh::Answer::Cancel));
    let error = failed(&lab, &host, request(&host, "list", "/")).await;
    assert_eq!(error, FileFailure::Ssh(SshError::Cancelled));
    assert_eq!(text(refusal(&error.into())).await["code"], "cancelled");
    drop(user);

    let user = lab.answer(agreeable("wrong"));
    let error = failed(&lab, &host, request(&host, "list", "/")).await;
    assert_eq!(error, FileFailure::Ssh(SshError::AuthFailed));
    let asked = user.asked();

    // A changed key is refused without a question.
    server.rotate_host_key();
    let error = failed(&lab, &host, request(&host, "list", "/")).await;
    let body = text(refusal(&error.into())).await;
    assert_eq!(body["code"], "host-key-changed");
    let offered = &body["hostKey"]["offered"]["fingerprint"];
    assert_eq!(*offered, server.fingerprint());
    assert_eq!(user.asked(), asked);
    assert_eq!(server.count("sftp"), 0);

    let plain = text(refusal(&FileFailure::NotFound.into())).await;
    assert_eq!(plain.get("code"), None);
}

/// Run a request and cut the connection as soon as `ready`. Everything shares
/// this thread, so `ready` is checked between the steps of the transfer.
async fn cut(
    server: &Server,
    lab: &Lab,
    host: &Host,
    req: FileRequest,
    ready: impl Fn() -> bool,
) -> anyhow::Result<FileReply> {
    cut_by(|| server.drop_connections(), lab, host, req, ready).await
}
async fn cut_by(
    cut: impl Fn(),
    lab: &Lab,
    host: &Host,
    req: FileRequest,
    ready: impl Fn() -> bool,
) -> anyhow::Result<FileReply> {
    let cutter = async {
        while !ready() {
            tokio::task::yield_now().await;
        }
        cut();
    };
    let run = execute_with(&lab.engine, host.clone(), req);
    tokio::time::timeout(Duration::from_secs(60), async {
        tokio::join!(run, cutter).0
    })
    .await
    .unwrap()
}

#[tokio::test]
async fn a_connection_lost_while_replacing_leaves_the_original() {
    let (server, lab, host) = open().await;
    let file = server.root().join("notes");
    std::fs::write(&file, b"original").unwrap();
    let started = || {
        std::fs::read_dir(server.root()).unwrap().any(|entry| {
            let entry = entry.unwrap();
            entry.file_name().to_string_lossy().ends_with(".part")
                && entry.metadata().is_ok_and(|data| data.len() > 0)
        })
    };
    let req = upload(&host, "/notes", &vec![7; LIMIT], true);
    let error = cut(&server, &lab, &host, req, started).await.err().unwrap();
    let error = error.downcast_ref::<FileFailure>().unwrap();
    assert!(
        matches!(error, FileFailure::Unfinished(Some(e)) if e.retryable()),
        "{error:?}"
    );
    assert_eq!(std::fs::read(&file).unwrap(), b"original");
    // The temporary file goes over one new connection. The change itself is
    // neither repeated nor continued.
    eventually("the removal", || leftovers(&server) == 0).await;
    assert_eq!((server.accepted(), server.count("sftp")), (2, 2));
    assert_eq!(std::fs::read(&file).unwrap(), b"original");
    let again = upload(&host, "/notes", b"new", true);
    execute_with(&lab.engine, host.clone(), again)
        .await
        .unwrap();
    assert_eq!(std::fs::read(&file).unwrap(), b"new");
    assert_eq!(server.accepted(), 2);
}

/// Pass the packets of an SFTP client on to `server`, except that the first write
/// is refused as if the disk were full, and that the connection is cut when the
/// client then asks for `last`, which the server never sees.
async fn refuse_then_cut(
    client: tokio::io::DuplexStream,
    mut stream: SftpStream,
    server: &Server,
    last: u8,
) {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let (mut requests, mut replies) = tokio::io::split(client);
    let mut refused = false;
    loop {
        let mut packet = vec![0; requests.read_u32().await.unwrap() as usize];
        requests.read_exact(&mut packet).await.unwrap();
        if refused && packet[0] == last {
            server.drop_connections();
            return;
        }
        let reply = if packet[0] == 6 && !refused {
            refused = true;
            let mut reply = vec![101];
            reply.extend(&packet[1..5]);
            // SSH_FX_NO_SPACE_ON_FILESYSTEM without a text.
            reply.extend([0, 0, 0, 14, 0, 0, 0, 0, 0, 0, 0, 0]);
            reply
        } else {
            let length = packet.len() as u32;
            stream.input.write_u32(length).await.unwrap();
            stream.input.write_all(&packet).await.unwrap();
            stream.input.flush().await.unwrap();
            let mut reply = vec![0; stream.output.read_u32().await.unwrap() as usize];
            stream.output.read_exact(&mut reply).await.unwrap();
            reply
        };
        replies.write_u32(reply.len() as u32).await.unwrap();
        replies.write_all(&reply).await.unwrap();
    }
}
#[tokio::test]
async fn a_connection_lost_while_cleaning_up_after_a_refusal_leaves_no_temporary_file() {
    // The connection goes at CLOSE or at REMOVE.
    for last in [4, 13] {
        let (server, lab, host) = open().await;
        let file = server.root().join("notes");
        std::fs::write(&file, b"original").unwrap();
        let target = Target::new(&host).unwrap();
        let ask = Interaction::Ask(Purpose::Files);
        let lease = lab.engine.connect(&target, ask).await.unwrap();
        let stream = lease.sftp().await.unwrap();
        let (client, proxy) = tokio::io::duplex(1 << 20);
        let (output, input) = tokio::io::split(client);
        let through = SftpStream {
            input: Box::new(input),
            output: Box::new(output),
            closed: stream.closed.clone(),
        };
        let req = upload(&host, "/notes", b"new", true);
        let run = async {
            let result = on_stream(&lab.engine, &target, through, &req, b"new").await;
            // Still there: only the new connection can remove it.
            (result, leftovers(&server))
        };
        let (cut, (result, left)) =
            tokio::join!(refuse_then_cut(proxy, stream, &server, last), run);
        let () = cut;
        assert_eq!(left, 1, "{last}");
        // The user sees why it was refused, not what happened afterwards.
        let error = result.err().unwrap().error;
        assert_eq!(error.downcast_ref(), Some(&FileFailure::DiskFull), "{last}");
        eventually("the removal", || leftovers(&server) == 0).await;
        assert_eq!((server.accepted(), server.count("sftp")), (2, 2));
        assert_eq!(std::fs::read(&file).unwrap(), b"original");
    }
}

#[tokio::test]
async fn removing_a_temporary_file_never_asks_and_spares_other_files() {
    // A one-time code cannot be replayed, so a new connection has to ask.
    let server = Server::start(Account::question("Code", "123456")).await;
    let lab = Lab::new(options()).await;
    let host = lab.trusted(&server).await;
    let user = lab.answer(agreeable("123456"));
    std::fs::write(server.root().join("notes"), b"original").unwrap();
    // Somebody else's.
    let other = server.root().join(".rs-termix-other.part");
    std::fs::write(&other, b"other").unwrap();
    let started = || {
        std::fs::read_dir(server.root()).unwrap().any(|entry| {
            let entry = entry.unwrap();
            let name = entry.file_name().to_string_lossy().into_owned();
            name.ends_with(".part")
                && name != ".rs-termix-other.part"
                && entry.metadata().is_ok_and(|data| data.len() > 0)
        })
    };
    let req = upload(&host, "/notes", &vec![7; LIMIT], true);
    let error = cut(&server, &lab, &host, req, started).await.err().unwrap();
    assert!(matches!(
        error.downcast_ref(),
        Some(FileFailure::Unfinished(Some(_)))
    ));
    // The attempt reaches the server, which wants a code, and ends there.
    eventually("the attempt", || server.accepted() == 2).await;
    tokio::time::sleep(Duration::from_millis(500)).await;
    assert!(lab.engine.prompts().list().is_empty());
    assert_eq!((server.accepted(), server.count("sftp")), (2, 1));
    assert_eq!((user.asked(), leftovers(&server)), (1, 2));

    // With a connection it removes exactly the file it is given.
    let target = Target::new(&host).unwrap();
    let ask = Interaction::Ask(Purpose::Files);
    let _lease = lab.engine.connect(&target, ask).await.unwrap();
    let entries = std::fs::read_dir(server.root()).unwrap();
    let ours = entries
        .map(|e| e.unwrap().file_name().into_string().unwrap())
        .find(|name| name.ends_with(".part") && name != ".rs-termix-other.part")
        .unwrap();
    for _ in 0..2 {
        // The second time it is gone already.
        remove_leftover(lab.engine.clone(), target.clone(), format!("/{ours}")).await;
        assert_eq!(leftovers(&server), 1);
    }
    assert_eq!(std::fs::read(&other).unwrap(), b"other");
    let notes = std::fs::read(server.root().join("notes")).unwrap();
    assert_eq!(notes, b"original");
}

#[tokio::test]
async fn an_unanswered_session_on_a_live_connection_is_not_asked_again() {
    let server = Server::start(Account {
        open: true,
        ..Account::default()
    })
    .await;
    let mut options = options();
    options.limits.channel_open = Duration::from_millis(500);
    let lab = Lab::new(options).await;
    let host = lab.trusted(&server).await;
    execute_with(&lab.engine, host.clone(), request(&host, "list", "/"))
        .await
        .unwrap();
    server.freeze();
    let began = std::time::Instant::now();
    let error = failed(&lab, &host, request(&host, "list", "/")).await;
    assert_eq!(error, FileFailure::Ssh(SshError::Timeout));
    // One wait, and no extra second to find out about the connection.
    assert!(began.elapsed() < Duration::from_millis(950));
    assert_eq!(server.accepted(), 1);
}

#[tokio::test]
async fn reading_survives_one_lost_connection() {
    let (server, lab, host) = open().await;
    std::fs::write(server.root().join("large"), vec![7; LIMIT]).unwrap();
    execute_with(&lab.engine, host.clone(), request(&host, "list", "/"))
        .await
        .unwrap();
    let checks = std::cell::Cell::new(0);
    // Some way into the second session.
    let started = || {
        checks.set(checks.get() + usize::from(server.count("sftp") == 2));
        checks.get() > 100
    };
    let req = request(&host, "download", "/large");
    let reply = cut(&server, &lab, &host, req, started).await.unwrap();
    assert!(STANDARD.decode(reply.data).unwrap() == vec![7; LIMIT]);
    assert_eq!((server.accepted(), server.count("sftp")), (2, 3));

    // A pooled connection that died unnoticed, also for a change.
    server.drop_connections();
    execute_with(&lab.engine, host.clone(), request(&host, "mkdir", "/new"))
        .await
        .unwrap();
    assert_eq!(server.accepted(), 3);
}

#[tokio::test]
async fn a_refused_session_is_not_retried() {
    let (server, lab, host) = open().await;
    server.max_sessions(0);
    let error = failed(&lab, &host, request(&host, "list", "/")).await;
    assert_eq!(error, FileFailure::Ssh(SshError::ChannelRefused));
    let body = text(refusal(&error.into())).await;
    assert_eq!(body["code"], "channel-refused");
    let shown = body["error"].as_str().unwrap();
    assert!(shown.contains("Too many sessions are open"), "{shown}");
    assert!(!shown.contains("SFTP"), "{shown}");
}

#[tokio::test]
async fn an_interrupted_new_upload_says_that_it_may_be_incomplete() {
    let (server, lab, host) = open().await;
    let data = vec![7; LIMIT];
    std::fs::write(server.root().join("taken"), b"original").unwrap();
    for (n, action, path, saved) in [
        (1, "upload", "/new", "new"),
        (2, "upload_copy", "/taken", "taken (2)"),
    ] {
        let file = server.root().join(saved);
        let started = || std::fs::metadata(&file).is_ok_and(|data| data.len() > 0);
        let mut req = upload(&host, path, &data, false);
        req.action = action.into();
        let error = cut(&server, &lab, &host, req, started).await.err().unwrap();
        let reason = match error.downcast_ref() {
            Some(FileFailure::Unfinished(Some(e))) if e.retryable() => e.clone(),
            other => panic!("{action}: {other:?}"),
        };
        let body = text(refusal(&error)).await;
        assert_eq!(body["code"], reason.code());
        let shown = body["error"].as_str().unwrap();
        assert!(shown.starts_with(reason.message()), "{shown}");
        assert!(shown.contains("Check the destination"), "{shown}");
        // Not repeated. What arrived stays, because nothing can remove it.
        assert_eq!((server.accepted(), server.count("sftp")), (n, n));
        assert!(std::fs::metadata(&file).unwrap().len() < LIMIT as u64);
    }
    let original = std::fs::read(server.root().join("taken")).unwrap();
    assert_eq!(original, b"original");
}

/// Forwards to a server, so that a test can cut one of several connections.
struct Proxy {
    port: u16,
    links: std::sync::Arc<std::sync::Mutex<Vec<tokio::task::AbortHandle>>>,
    accept: tokio::task::JoinHandle<()>,
}
impl Drop for Proxy {
    fn drop(&mut self) {
        self.accept.abort();
    }
}
impl Proxy {
    async fn start(server: &Server) -> Self {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let links = std::sync::Arc::new(std::sync::Mutex::new(vec![]));
        let (kept, to) = (links.clone(), server.port());
        let accept = tokio::spawn(async move {
            while let Ok((mut near, _)) = listener.accept().await {
                let link = tokio::spawn(async move {
                    let mut far = tokio::net::TcpStream::connect(("127.0.0.1", to))
                        .await
                        .unwrap();
                    near.set_nodelay(true).unwrap();
                    far.set_nodelay(true).unwrap();
                    let _ = tokio::io::copy_bidirectional(&mut near, &mut far).await;
                });
                kept.lock().unwrap().push(link.abort_handle());
            }
        });
        Self {
            port,
            links,
            accept,
        }
    }
    fn cut_last(&self) {
        self.links.lock().unwrap().last().unwrap().abort();
    }
}

#[tokio::test]
async fn a_lost_overflow_connection_is_not_blamed_on_the_server_settings() {
    let (server, lab, _) = open().await;
    let proxy = Proxy::start(&server).await;
    let draft = rs_termix_core::NewHost {
        port: proxy.port,
        ..server.draft()
    };
    let host = lab.store.add_host(draft).await.unwrap();
    let _user = lab.answer(agreeable("unused"));
    server.max_sessions(1);
    // A terminal takes the only session of the first connection.
    let lease = lab
        .engine
        .connect(
            &Target::new(&host).unwrap(),
            Interaction::Ask(Purpose::Terminal),
        )
        .await
        .unwrap();
    let _shell = lease
        .shell(crate::ssh::ShellRequest {
            cols: 80,
            rows: 24,
            command: None,
        })
        .await
        .unwrap();

    let before = server.accepted();
    let file = server.root().join("new");
    let started = || std::fs::metadata(&file).is_ok_and(|data| data.len() > 0);
    let req = upload(&host, "/new", &vec![7; LIMIT], false);
    let error = cut_by(|| proxy.cut_last(), &lab, &host, req, started)
        .await
        .err()
        .unwrap();
    assert!(
        matches!(error.downcast_ref(), Some(FileFailure::Unfinished(Some(e))) if e.retryable()),
        "{error:?}"
    );
    let shown = error.to_string();
    assert!(shown.contains("Check the destination") && !shown.contains("enabled"));
    assert_eq!((server.accepted(), server.count("sftp")), (before + 1, 1));
    assert!(lease.closed().borrow().is_none());

    // Reading is repeated on another connection.
    std::fs::write(server.root().join("large"), vec![7; LIMIT]).unwrap();
    let checks = std::cell::Cell::new(0);
    let started = || {
        checks.set(checks.get() + usize::from(server.count("sftp") == 2));
        checks.get() > 100
    };
    let req = request(&host, "download", "/large");
    let reply = cut_by(|| proxy.cut_last(), &lab, &host, req, started)
        .await
        .unwrap();
    assert!(STANDARD.decode(reply.data).unwrap() == vec![7; LIMIT]);
    assert_eq!((server.accepted(), server.count("sftp")), (before + 3, 3));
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
    let error = failed(&lab, &host, request(&host, "list", "/")).await;
    server.abort();
    assert_eq!(error, FileFailure::Ssh(SshError::SftpRefused));
    let body = text(refusal(&error.into())).await;
    let shown = body["error"].as_str().unwrap();
    assert!(shown.contains("SFTP is not available for this user on this server"));
    assert!(!shown.contains("sessions"), "{shown}");
    assert_eq!(body["code"], "sftp-refused");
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
    let error = failed(&lab, &host, request(&host, "list", "/")).await;
    assert!(!matches!(error, FileFailure::Ssh(_)), "{error:?}");
    assert_eq!(server.count("sftp"), 0);
}
