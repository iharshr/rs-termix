use super::{testing::*, *};
use rs_termix_core::HostKey;
use russh::keys::PrivateKey;
#[cfg(unix)]
use std::sync::atomic::AtomicUsize;
use std::sync::atomic::Ordering;
use std::{net::SocketAddr, sync::Mutex};
use tokio::io::{AsyncReadExt, AsyncWriteExt};

const ASK: Interaction = Interaction::Ask(Purpose::Terminal);
const PASS: &str = "synthetic";

fn target(host: &Host) -> Target {
    Target::new(host).unwrap()
}
async fn failure(lab: &Lab, target: &Target, ask: Interaction) -> SshError {
    failure_of(&lab.engine, target, ask).await
}
async fn failure_of(engine: &Engine, target: &Target, ask: Interaction) -> SshError {
    engine.connect(target, ask).await.err().unwrap()
}
fn owned(value: &str) -> Zeroizing<String> {
    Zeroizing::new(value.to_owned())
}
fn pem(key: &PrivateKey) -> Zeroizing<String> {
    key.to_openssh(Default::default()).unwrap()
}
async fn run(lease: &Lease, command: &str) -> Exit {
    let options = ExecOptions {
        stdin: false,
        stderr: StderrMode::Discard,
    };
    let mut exec = lease.exec(command, options).await.unwrap();
    exec.stdout = None;
    exec.wait().await.unwrap()
}
/// Trusts keys, and refuses to be asked anything else.
fn only_keys(prompt: &Prompt) -> Option<Answer> {
    match prompt.kind {
        PromptKind::HostKey { .. } => Some(Answer::Trust),
        _ => panic!("unexpected question"),
    }
}

// Sign-in

#[tokio::test]
async fn password_is_asked_once_and_kept_for_reconnects() {
    let server = Server::start(Account::password("right")).await;
    let lab = Lab::new(options()).await;
    let host = target(&lab.trusted(&server).await);
    assert_eq!(
        failure(&lab, &host, Interaction::Silent).await,
        SshError::AuthNeeded(vec![Need::Password])
    );
    let user = lab.answer(|prompt| {
        assert!(matches!(
            prompt.kind,
            PromptKind::Password {
                retry: false,
                can_remember: true
            }
        ));
        assert_eq!(prompt.purpose, Purpose::Terminal);
        assert!(prompt.target.starts_with("tester@127.0.0.1:"));
        assert!(prompt.expires_in_ms > 0);
        Some(secret("right", false))
    });
    let lease = lab.engine.connect(&host, ASK).await.unwrap();
    assert_eq!(run(&lease, "anything").await, Exit::Code(127));
    server.drop_connections();
    let mut closed = lease.closed();
    closed.wait_for(Option::is_some).await.unwrap();
    assert_eq!(*closed.borrow(), Some(SshError::Closed));
    let lease = lab
        .engine
        .connect(&host, Interaction::Silent)
        .await
        .unwrap();
    assert_eq!(run(&lease, "anything").await, Exit::Code(127));
    assert_eq!(user.asked(), 1);
    // Only in memory.
    assert!(lab.store.ssh_secret_hosts().await.unwrap().is_empty());
}

#[tokio::test]
async fn wrong_passwords_are_retried_three_times() {
    let server = Server::start(Account::password("right")).await;
    let lab = Lab::new(options()).await;
    let host = target(&lab.trusted(&server).await);
    let mut turn = 0;
    let user = lab.answer(move |prompt| {
        turn += 1;
        let PromptKind::Password { retry, .. } = prompt.kind else {
            panic!("unexpected question");
        };
        assert_eq!(retry, turn > 1);
        Some(secret(if turn == 2 { "right" } else { "wrong" }, false))
    });
    drop(lab.engine.connect(&host, ASK).await.unwrap());
    assert_eq!(user.asked(), 2);
    drop(user);

    let lab = Lab::new(options()).await;
    let host = target(&lab.trusted(&server).await);
    let user = lab.answer(agreeable("wrong"));
    assert_eq!(failure(&lab, &host, ASK).await, SshError::AuthFailed);
    assert_eq!(user.asked(), 3);
    // Nothing wrong is kept.
    assert_eq!(
        failure(&lab, &host, Interaction::Silent).await,
        SshError::AuthNeeded(vec![Need::Password])
    );
    // Hanging up after too many attempts is not a lost connection.
    server.max_attempts(3);
    assert_eq!(failure(&lab, &host, ASK).await, SshError::AuthFailed);
}

const READABLE: [(&str, &str, bool); 8] = [
    ("openssh", include_str!("testdata/openssh_ed25519"), false),
    (
        "openssh encrypted",
        include_str!("testdata/openssh_ed25519_encrypted"),
        true,
    ),
    (
        "openssh rsa encrypted",
        include_str!("testdata/openssh_rsa_encrypted"),
        true,
    ),
    ("pkcs1", include_str!("testdata/pkcs1_rsa"), false),
    (
        "pkcs1 aes-128",
        include_str!("testdata/pkcs1_rsa_aes128"),
        true,
    ),
    ("sec1", include_str!("testdata/sec1_ecdsa"), false),
    ("pkcs8", include_str!("testdata/pkcs8_rsa"), false),
    (
        "pkcs8 encrypted",
        include_str!("testdata/pkcs8_rsa_encrypted"),
        true,
    ),
];

#[test]
fn key_envelopes_are_classified_before_decoding() {
    for (name, text, encrypted) in READABLE {
        let state = if encrypted {
            KeyState::Encrypted
        } else {
            KeyState::Plain
        };
        assert_eq!(classify(text), state, "{name}");
        assert!(decode(text, Some(PASS)).is_ok(), "{name}");
        let missing = decode(text, None).err();
        assert_eq!(missing, encrypted.then_some(SshError::BadPassphrase));
        // Windows line endings.
        assert_eq!(classify(&text.replace('\n', "\r\n")), state, "{name}");
        // Any wrong passphrase, also one with matching padding by chance.
        for i in 0..if encrypted { 3 } else { 0 } {
            assert_eq!(
                decode(text, Some(&format!("wrong {i}"))).err(),
                Some(SshError::BadPassphrase),
                "{name}"
            );
        }
    }
    assert_eq!(
        classify(include_str!("testdata/pkcs8_ecdsa")),
        KeyState::Plain
    );
    for text in [
        include_str!("testdata/pkcs1_rsa_aes256"),
        include_str!("testdata/sec1_ecdsa_encrypted"),
        "-----BEGIN PUBLIC KEY-----\nAAAA\n-----END PUBLIC KEY-----\n",
        "-----BEGIN OPENSSH PRIVATE KEY-----\nAAAA\n-----END OPENSSH PRIVATE KEY-----\n",
        "PuTTY-User-Key-File-3: ssh-ed25519\n",
        "",
    ] {
        assert_eq!(classify(text), KeyState::Unsupported);
        assert_eq!(
            decode(text, Some(PASS)).err(),
            Some(SshError::KeyUnsupported)
        );
    }
}

#[tokio::test]
async fn attached_keys_of_every_format_sign_in() {
    let server = Server::start(Account::default()).await;
    let lab = Lab::new(options()).await;
    lab.trust(&server).await;
    let mut id = None;
    for (name, text, encrypted) in READABLE {
        let public = decode(text, Some(PASS)).unwrap().public_key().clone();
        server.set_account(Account::key(&public));
        let change = AuthChange {
            key: Some(owned(text)),
            ..Default::default()
        };
        let saved = lab.engine.save_host(id.as_deref(), server.draft(), change);
        let saved = saved.await.unwrap();
        assert!(saved.ssh.has_private_key);
        id = Some(saved.host.id.clone());
        let host = target(&saved.host);
        if encrypted {
            assert_eq!(
                failure(&lab, &host, Interaction::Silent).await,
                SshError::AuthNeeded(vec![Need::Passphrase]),
                "{name}"
            );
        }
        let mut turn = 0;
        let user = lab.answer(move |prompt| {
            turn += 1;
            let PromptKind::Passphrase { retry, .. } = prompt.kind else {
                panic!("unexpected question");
            };
            assert_eq!(retry, turn > 1);
            Some(secret(if turn == 1 { "wrong" } else { PASS }, false))
        });
        let report = lab.engine.test(&host).await.unwrap();
        assert_eq!((report.method, report.reused), ("key", false), "{name}");
        assert_eq!(user.asked(), if encrypted { 2 } else { 0 }, "{name}");
        drop(user);
        // The passphrase is known for the rest of the run.
        lab.engine
            .connect(&host, Interaction::Silent)
            .await
            .unwrap();
    }
}

#[tokio::test]
async fn unusable_keys_explain_themselves() {
    let server = Server::start(Account::password("right")).await;
    let mut account = Account::password("right");
    account.keys = vec![ed25519().public_key().clone()];
    server.set_account(account);
    let lab = Lab::new(options()).await;
    lab.trust(&server).await;
    let text = READABLE[1].1;
    let change = |key: &str, passphrase: Option<&str>| AuthChange {
        key: Some(owned(key)),
        passphrase: passphrase.map(owned),
        ..Default::default()
    };
    let error = lab
        .engine
        .save_host(None, server.draft(), change(text, Some("wrong")))
        .await
        .err()
        .unwrap();
    assert_eq!(error.downcast_ref(), Some(&SshError::BadPassphrase));
    assert!(lab.store.list_hosts().await.unwrap().is_empty());

    let save = lab
        .engine
        .save_host(None, server.draft(), change(text, None));
    let saved = save.await.unwrap().host;
    let user = lab.answer(agreeable("wrong"));
    assert_eq!(
        failure(&lab, &target(&saved), ASK).await,
        SshError::BadPassphrase
    );
    assert_eq!(user.asked(), 3);
    drop(user);

    let old = include_str!("testdata/pkcs1_rsa_aes256");
    lab.engine
        .save_host(Some(&saved.id), server.draft(), change(old, Some(PASS)))
        .await
        .unwrap();
    assert_eq!(
        failure(&lab, &target(&saved), Interaction::Silent).await,
        SshError::KeyUnsupported
    );
    // A password can still work.
    let _user = lab.answer(agreeable("right"));
    let report = lab.engine.test(&target(&saved)).await.unwrap();
    assert_eq!(report.method, "password");

    // Sealed for another device key.
    let blob = vec![3; 90];
    lab.store
        .save_host(Some(&saved.id), server.draft(), |_| {
            Ok(rs_termix_core::KeyChange::Replace(blob))
        })
        .await
        .unwrap();
    assert_eq!(
        failure(&lab, &target(&saved), ASK).await,
        SshError::KeyLocked
    );
}

#[tokio::test]
async fn keyboard_interactive_codes_are_asked_every_time() {
    let server = Server::start(Account::question("One-time password:", "123456")).await;
    let lab = Lab::new(options()).await;
    let host = target(&lab.trusted(&server).await);
    // Not a question for the account password, although it says password.
    lab.engine
        .remember_password(host.host_id.as_deref().unwrap(), owned("stored"))
        .await
        .unwrap();
    let user = lab.answer(|prompt| {
        let PromptKind::Interactive {
            title,
            instructions,
            fields,
        } = &prompt.kind
        else {
            panic!("unexpected question");
        };
        assert_eq!(title, "Synthetic server");
        assert_eq!(instructions, "First line second line");
        assert_eq!(fields.len(), 1);
        assert!(!fields[0].echo);
        Some(Answer::Fields {
            values: vec!["123456".into()],
        })
    });
    let report = lab.engine.test(&host).await.unwrap();
    assert_eq!(report.method, "keyboard-interactive");
    server.drop_connections();
    eventually("the connection to end", || server.live() == 0).await;
    assert_eq!(
        failure(&lab, &host, Interaction::Silent).await,
        SshError::AuthNeeded(vec![Need::Interactive])
    );
    lab.engine.connect(&host, ASK).await.unwrap();
    assert_eq!(user.asked(), 2);
    drop(user);
    server.set_account(Account::question("Code:", "other"));
    let user = lab.answer(agreeable("wrong"));
    assert_eq!(
        lab.engine.test(&host).await.err(),
        Some(SshError::AuthFailed)
    );
    assert_eq!(user.asked(), 3);
}

#[tokio::test]
async fn keyboard_interactive_password_comes_from_storage_once() {
    let server = Server::start(Account::question("Password: ", "right")).await;
    let lab = Lab::new(options()).await;
    let host = lab.trusted(&server).await;
    lab.engine
        .remember_password(&host.id, owned("right"))
        .await
        .unwrap();
    let host = target(&host);
    lab.engine
        .connect(&host, Interaction::Silent)
        .await
        .unwrap();
    server.set_account(Account::question("Password: ", "changed"));
    let user = lab.answer(agreeable("changed"));
    lab.engine.test(&host).await.unwrap();
    assert_eq!((user.asked(), server.count("answer no")), (1, 1));
    drop(user);
    // The typed one is reused for reconnects.
    server.drop_connections();
    eventually("the connection to end", || server.live() == 0).await;
    lab.engine
        .connect(&host, Interaction::Silent)
        .await
        .unwrap();
    assert_eq!(server.count("answer no"), 1);
}

#[tokio::test]
async fn key_and_password_together() {
    let key = ed25519();
    let mut account = Account::key(key.public_key());
    account.password = Some("right".into());
    account.both = true;
    let server = Server::start(account).await;
    let lab = Lab::new(options()).await;
    lab.trust(&server).await;
    let change = AuthChange {
        key: Some(pem(&key)),
        ..Default::default()
    };
    let saved = lab.engine.save_host(None, server.draft(), change).await;
    let host = target(&saved.unwrap().host);
    // It hangs up once while the password is being typed.
    server.login_grace(Duration::from_millis(200));
    let user = lab.answer(|_| None);
    let engine = lab.engine.clone();
    let connecting = {
        let host = host.clone();
        tokio::spawn(async move { engine.connect(&host, ASK).await.map(drop) })
    };
    eventually("the server to hang up", || {
        user.asked() == 1 && server.live() == 0
    })
    .await;
    let prompt = lab.engine.prompts().list().remove(0);
    let answer = secret("right", false);
    lab.engine.prompts().answer(&prompt.id, answer).unwrap();
    connecting.await.unwrap().unwrap();
    assert_eq!(user.asked(), 1);
    assert_eq!(server.accepted(), 2);
    assert_eq!(
        server.log(),
        ["none", "key ok", "none", "key ok", "password ok"]
    );
}

#[cfg(unix)]
#[tokio::test]
async fn agent_keys_sign_in_and_a_missing_agent_is_skipped() {
    use russh::keys::agent::{client::AgentClient, server::serve};
    let dir = tempfile::tempdir().unwrap();
    let socket = dir.path().join("agent");
    let listener = tokio::net::UnixListener::bind(&socket).unwrap();
    let streams = futures_util::stream::unfold(listener, |listener| async {
        let stream = listener.accept().await.map(|(stream, _)| stream);
        Some((stream, listener))
    });
    let agent = tokio::spawn(async move { serve(Box::pin(streams), ()).await });
    let mut client = AgentClient::connect_uds(&socket).await.unwrap();
    let key = ed25519();
    for key in [&ed25519(), &key] {
        client.add_identity(key, &[]).await.unwrap();
    }
    let mut account = Account::key(key.public_key());
    account.password = Some("right".into());
    let server = Server::start(account).await;
    let with = |socket: PathBuf| Options {
        agent: true,
        agent_socket: Some(socket),
        ..options()
    };
    let lab = Lab::new(with(socket.clone())).await;
    let host = lab.trusted(&server).await;
    let report = lab.engine.test(&target(&host)).await.unwrap();
    assert_eq!(report.method, "agent");
    assert_eq!(server.count("key ok"), 1);

    lab.engine
        .set_preferences(&host.id, AuthPreference::Password, EngineChoice::Builtin)
        .await
        .unwrap();
    assert_eq!(
        failure(&lab, &target(&host), Interaction::Silent).await,
        SshError::AuthNeeded(vec![Need::Password])
    );
    agent.abort();
    let lab = Lab::new(with(dir.path().join("missing"))).await;
    let host = lab.trusted(&server).await;
    let _user = lab.answer(agreeable("right"));
    let report = lab.engine.test(&target(&host)).await.unwrap();
    assert_eq!(report.method, "password");
}

#[cfg(unix)]
#[tokio::test]
async fn an_agent_that_never_signs_is_skipped() {
    use russh::keys::agent::{client::AgentClient, server};
    /// A confirmation dialog that nobody answers.
    #[derive(Clone)]
    struct Ignored(Arc<AtomicUsize>);
    impl server::Agent for Ignored {
        async fn confirm_request(&self, message: server::MessageType) -> bool {
            if matches!(message, server::MessageType::Sign) {
                self.0.fetch_add(1, Ordering::SeqCst);
                std::future::pending::<()>().await;
            }
            true
        }
    }
    let dir = tempfile::tempdir().unwrap();
    let socket = dir.path().join("agent");
    let listener = tokio::net::UnixListener::bind(&socket).unwrap();
    let streams = futures_util::stream::unfold(listener, |listener| async {
        let stream = listener.accept().await.map(|(stream, _)| stream);
        Some((stream, listener))
    });
    let asked = Ignored(Default::default());
    let agent = asked.clone();
    tokio::spawn(async move { server::serve(Box::pin(streams), agent).await });
    let mut client = AgentClient::connect_uds(&socket).await.unwrap();
    let mut account = Account::password("right");
    for key in [ed25519(), ed25519()] {
        client.add_identity(&key, &[]).await.unwrap();
        account.keys.push(key.public_key().clone());
    }
    let server = Server::start(account).await;
    let mut options = Options {
        agent: true,
        agent_socket: Some(socket),
        ..options()
    };
    options.limits.prompt = Duration::from_millis(500);
    let lab = Lab::new(options).await;
    let host = target(&lab.trusted(&server).await);
    // Not a timeout, which automatic reconnects would repeat.
    assert_eq!(
        failure(&lab, &host, Interaction::Silent).await,
        SshError::AuthNeeded(vec![Need::Password])
    );
    let _user = lab.answer(agreeable("right"));
    let report = lab.engine.test(&host).await.unwrap();
    assert_eq!(report.method, "password");
    // One question for each sign-in, and the connection stays usable after it.
    assert_eq!(asked.0.load(Ordering::SeqCst), 2);
    assert_eq!(server.accepted(), 2);
}

#[tokio::test]
async fn preferences_choose_the_sources() {
    let key = ed25519();
    let mut account = Account::key(key.public_key());
    account.password = Some("right".into());
    let server = Server::start(account).await;
    let lab = Lab::new(options()).await;
    lab.trust(&server).await;
    let change = AuthChange {
        key: Some(pem(&key)),
        password: Some(owned("right")),
        ..Default::default()
    };
    let saved = lab.engine.save_host(None, server.draft(), change).await;
    let id = saved.unwrap().host.id;
    let host = target(&lab.store.get_host(&id).await.unwrap().unwrap());
    for (auth, method) in [
        (AuthPreference::Auto, "key"),
        (AuthPreference::Password, "password"),
        (AuthPreference::Key, "key"),
    ] {
        let builtin = EngineChoice::Builtin;
        lab.engine
            .set_preferences(&id, auth, builtin)
            .await
            .unwrap();
        // A new preference never reuses the old connection.
        let lease = lab
            .engine
            .connect(&host, Interaction::Silent)
            .await
            .unwrap();
        assert_eq!(lease.connection.method, method);
    }
    server.set_account(Account::password("right"));
    assert_eq!(
        lab.engine.test(&host).await.err(),
        Some(SshError::AuthFailed)
    );
    assert_eq!(server.count("password ok"), 1);
}

#[tokio::test]
async fn identity_file_and_default_keys() {
    let (key, other) = (ed25519(), ed25519());
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("identity");
    std::fs::write(&file, pem(&key).as_bytes()).unwrap();
    let ssh = dir.path().join(".ssh");
    std::fs::create_dir(&ssh).unwrap();
    std::fs::write(ssh.join("id_ecdsa"), READABLE[1].1).unwrap();
    std::fs::write(ssh.join("id_ed25519"), pem(&other).as_bytes()).unwrap();
    std::fs::write(ssh.join("id_rsa"), "not a key").unwrap();

    let server = Server::start(Account::key(key.public_key())).await;
    let home = Some(dir.path().to_owned());
    let lab = Lab::new(Options {
        identity: Some(file.clone()),
        home: home.clone(),
        ..options()
    })
    .await;
    lab.trust(&server).await;
    // Quick Connect as well.
    lab.engine
        .connect(&server.target(), Interaction::Silent)
        .await
        .unwrap();
    server.set_account(Account::key(other.public_key()));
    assert_eq!(
        lab.engine.test(&server.target()).await.err(),
        Some(SshError::AuthFailed)
    );

    let lab = Lab::new(Options { home, ..options() }).await;
    lab.trust(&server).await;
    lab.engine
        .connect(&server.target(), Interaction::Silent)
        .await
        .unwrap();
    // The encrypted one is worth a question only if nothing else can work.
    let public = decode(READABLE[1].1, Some(PASS)).unwrap();
    let mut account = Account::key(public.public_key());
    server.set_account(account.clone());
    let user = lab.answer(|prompt| {
        let PromptKind::Passphrase { can_remember, .. } = prompt.kind else {
            panic!("unexpected question");
        };
        assert!(!can_remember);
        Some(secret(PASS, false))
    });
    lab.engine.test(&server.target()).await.unwrap();
    assert_eq!(user.asked(), 1);
    drop(user);
    account.password = Some("right".into());
    server.set_account(account);
    let lab = Lab::new(Options {
        home: Some(dir.path().to_owned()),
        ..options()
    })
    .await;
    lab.trust(&server).await;
    let _user = lab.answer(|prompt| {
        assert!(matches!(prompt.kind, PromptKind::Password { .. }));
        Some(secret("right", false))
    });
    let report = lab.engine.test(&server.target()).await.unwrap();
    assert_eq!(report.method, "password");
}

#[tokio::test]
async fn questions_can_be_cancelled_expire_and_outlast_the_server() {
    let server = Server::start(Account::password("right")).await;
    let lab = Lab::new(options()).await;
    let host = target(&lab.trusted(&server).await);
    let user = lab.answer(|_| Some(Answer::Cancel));
    assert_eq!(failure(&lab, &host, ASK).await, SshError::Cancelled);
    drop(user);

    // The answer is used on a new connection without asking again.
    server.login_grace(Duration::from_millis(100));
    let user = lab.answer(|_| None);
    let (engine, wanted) = (lab.engine.clone(), host.clone());
    let connecting = tokio::spawn(async move { engine.connect(&wanted, ASK).await.map(drop) });
    eventually("the server to hang up", || {
        user.asked() == 1 && server.live() == 0
    })
    .await;
    let id = lab.engine.prompts().list().remove(0).id;
    let answer = secret("right", false);
    lab.engine.prompts().answer(&id, answer).unwrap();
    connecting.await.unwrap().unwrap();
    assert_eq!(user.asked(), 1);
    assert_eq!(server.count("password ok"), 1);

    let mut short = options();
    short.limits.prompt = Duration::from_millis(100);
    let lab = Lab::new(short).await;
    let host = target(&lab.trusted(&server).await);
    assert_eq!(failure(&lab, &host, ASK).await, SshError::PromptTimeout);
    assert!(lab.engine.prompts().list().is_empty());
    // Giving up withdraws the question and ends the attempt.
    // Only the first, successful connection is left.
    eventually("the timed-out attempt to end", || server.live() == 1).await;
    let lab = Lab::new(options()).await;
    let host = target(&lab.trusted(&server).await);
    let engine = lab.engine.clone();
    let connecting = tokio::spawn(async move { engine.connect(&host, ASK).await.map(drop) });
    let prompts = lab.engine.prompts().clone();
    eventually("the question", || prompts.list().len() == 1).await;
    connecting.abort();
    eventually("the withdrawal", || prompts.list().is_empty()).await;
    eventually("the server to notice", || server.live() == 1).await;
}

#[tokio::test]
async fn servers_without_sign_in_and_dead_addresses() {
    let server = Server::start(Account {
        open: true,
        ..Default::default()
    })
    .await;
    let lab = Lab::new(options()).await;
    lab.trust(&server).await;
    let report = lab.engine.test(&server.target()).await.unwrap();
    assert_eq!(report.method, "none");

    let free = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let mut gone = server.target();
    gone.port = free.local_addr().unwrap().port();
    drop(free);
    let error = failure(&lab, &gone, ASK).await;
    assert_eq!(error, SshError::Refused);
    assert!(error.retryable());
    gone.address = "no-such-host.invalid".into();
    assert_eq!(failure(&lab, &gone, ASK).await, SshError::Dns);

    // Accepts the connection and never says anything.
    let silent = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let mut short = options();
    short.limits.handshake = Duration::from_millis(200);
    let lab = Lab::new(short).await;
    let mut target = server.target();
    target.port = silent.local_addr().unwrap().port();
    assert_eq!(failure(&lab, &target, ASK).await, SshError::Timeout);
    // The socket does not stay behind.
    let (mut socket, _) = silent.accept().await.unwrap();
    let mut greeting = vec![];
    let read = tokio::time::timeout(Duration::from_secs(5), socket.read_to_end(&mut greeting));
    let _ = read.await.expect("the socket stays open");
}

// Host keys

#[tokio::test]
async fn first_use_needs_an_explicit_decision() {
    let server = Server::start(Account::password("right")).await;
    let lab = Lab::new(options()).await;
    let host = lab.store.add_host(server.draft()).await.unwrap();
    let host = target(&host);
    let SshError::HostKeyUnknown(info) = failure(&lab, &host, Interaction::Silent).await else {
        panic!("the key was not reported");
    };
    assert_eq!(info.fingerprint, server.fingerprint());
    assert_eq!(info.algorithm, "ssh-ed25519");
    let user = lab.answer(|_| Some(Answer::Cancel));
    assert_eq!(failure(&lab, &host, ASK).await, SshError::Cancelled);
    drop(user);
    let stored = lab.store.host_keys("127.0.0.1", server.port()).await;
    assert!(stored.unwrap().is_empty());
    // Not a single credential was sent to an unknown server.
    assert!(server.log().is_empty());

    let expected = server.fingerprint();
    let user = lab.answer(move |prompt| match &prompt.kind {
        PromptKind::HostKey {
            algorithm,
            fingerprint,
            openssh,
        } => {
            assert_eq!(algorithm, "ssh-ed25519");
            assert_eq!(*fingerprint, expected);
            assert_eq!(*openssh, OpensshRecord::None);
            Some(Answer::Trust)
        }
        _ => Some(secret("right", false)),
    });
    lab.engine.connect(&host, ASK).await.unwrap();
    lab.engine.test(&host).await.unwrap();
    assert_eq!(user.asked(), 2);
    let status = lab.engine.status(host.host_id.as_deref().unwrap()).await;
    let keys = status.unwrap().host_keys;
    assert_eq!(keys.len(), 1);
    assert_eq!(keys[0].fingerprint, server.fingerprint());
}

#[tokio::test]
async fn a_key_that_changes_while_the_user_decides_is_refused() {
    let server = Arc::new(Server::start(Account::password("right")).await);
    let lab = Lab::new(options()).await;
    let swapped = server.clone();
    let _user = lab.answer(move |_| {
        swapped.rotate_host_key();
        Some(Answer::Trust)
    });
    let error = failure(&lab, &server.target(), ASK).await;
    assert!(matches!(error, SshError::HostKeyChanged { .. }));
    assert!(server.log().is_empty());
}

#[tokio::test]
async fn changed_keys_are_refused_until_the_old_one_is_forgotten() {
    let server = Server::start(Account::password("right")).await;
    let lab = Lab::new(options()).await;
    let host = target(&lab.trusted(&server).await);
    let user = lab.answer(agreeable("right"));
    let lease = lab.engine.connect(&host, ASK).await.unwrap();
    drop(user);
    let old = server.fingerprint();
    let user = lab.answer(|_| panic!("a changed key is never a question"));
    // The same type, and a type that was never stored.
    for key in [ed25519(), ecdsa()] {
        server.set_host_keys(vec![key]);
        for ask in [ASK, Interaction::Silent] {
            server.drop_connections();
            eventually("the connection to end", || server.live() == 0).await;
            let before = server.log().len();
            let error = failure(&lab, &host, ask).await;
            let SshError::HostKeyChanged { offered, stored } = &error else {
                panic!("{error:?}");
            };
            assert_eq!(offered.fingerprint, server.fingerprint());
            assert_eq!(stored.len(), 1);
            assert_eq!(stored[0].fingerprint, old);
            assert!(!error.retryable());
            assert_eq!(server.log().len(), before);
        }
    }
    assert_eq!(user.asked(), 0);
    drop((user, lease));
    let removed = lab.engine.forget_host_key("127.0.0.1", server.port()).await;
    assert_eq!(removed.unwrap(), 1);
    let _user = lab.answer(only_keys);
    // The password is still in memory. Only the new key is asked about.
    let lease = lab.engine.connect(&host, ASK).await.unwrap();
    // Forgetting closes what relied on the key.
    let port = server.port();
    lab.engine.forget_host_key("127.0.0.1", port).await.unwrap();
    assert!(lease.closed().borrow().is_some());
}

#[tokio::test]
async fn a_server_with_two_keys_presents_the_known_one() {
    let (first, second) = (ed25519(), ecdsa());
    let server = Server::start(Account::password("right")).await;
    server.set_host_keys(vec![second.clone(), first]);
    let lab = Lab::new(options()).await;
    // Ed25519 is preferred, but only the ECDSA key is trusted.
    lab.trust(&server).await;
    let _user = lab.answer(|prompt| {
        assert!(matches!(prompt.kind, PromptKind::Password { .. }));
        Some(secret("right", false))
    });
    lab.engine.connect(&server.target(), ASK).await.unwrap();
    // Two stored types are possible, for example after a future import.
    let stored: Vec<_> = [&second, &ed25519()]
        .map(|k| HostKey {
            algorithm: hostkey::name(&k.algorithm()),
            public_key: hostkey::line(k.public_key()).unwrap(),
            added_at: 0,
        })
        .into();
    let judge = |key: &PrivateKey| hostkey::judge("h", 22, &stored, key.public_key());
    assert_eq!(judge(&second), hostkey::Verdict::Accept);
    let hostkey::Verdict::Changed(known) = judge(&ecdsa()) else {
        panic!("another key was accepted");
    };
    assert_eq!(known.len(), 2);
    // A damaged record trusts nothing.
    let damaged = [HostKey {
        algorithm: "ssh-ed25519".into(),
        public_key: "damaged".into(),
        added_at: 0,
    }];
    let verdict = hostkey::judge("h", 22, &damaged, second.public_key());
    assert!(matches!(verdict, hostkey::Verdict::Changed(_)));
}

fn known_line(server: &Server, key: &PrivateKey) -> String {
    let line = hostkey::line(key.public_key()).unwrap();
    format!("[127.0.0.1]:{} {line}\n", server.port())
}

#[tokio::test]
async fn a_known_hosts_file_replaces_the_store_and_is_never_written() {
    let server = Server::start(Account::password("right")).await;
    let key = ed25519();
    server.set_host_keys(vec![key.clone()]);
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("known_hosts");
    let line = known_line(&server, &key);
    let lab = Lab::new(Options {
        known_hosts: Some(file.clone()),
        ..options()
    })
    .await;
    // What the catalog trusts does not count.
    lab.trust(&server).await;
    let user = lab.answer(agreeable("right"));
    std::fs::write(&file, "# nothing yet\n").unwrap();
    let error = failure(&lab, &server.target(), ASK).await;
    assert!(matches!(error, SshError::HostKeyUnknown(_)));
    std::fs::write(&file, known_line(&server, &ed25519())).unwrap();
    let error = failure(&lab, &server.target(), ASK).await;
    assert!(matches!(error, SshError::HostKeyChanged { .. }));
    // Listed, but also revoked.
    std::fs::write(
        &file,
        format!("{line}@revoked * {}", &line[line.find(' ').unwrap() + 1..]),
    )
    .unwrap();
    let error = failure(&lab, &server.target(), ASK).await;
    assert!(matches!(error, SshError::HostKeyChanged { .. }));
    assert_eq!(user.asked(), 0);
    std::fs::write(&file, &line).unwrap();
    lab.engine.connect(&server.target(), ASK).await.unwrap();
    assert_eq!(user.asked(), 1);
    assert_eq!(std::fs::read_to_string(&file).unwrap(), line);
}

#[tokio::test]
async fn a_known_hosts_file_decides_which_key_is_requested() {
    let (preferred, listed) = (ed25519(), ecdsa());
    let server = Server::start(Account::password("right")).await;
    server.set_host_keys(vec![preferred.clone(), listed.clone()]);
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("known_hosts");
    let lab = Lab::new(Options {
        known_hosts: Some(file.clone()),
        ..options()
    })
    .await;
    let _user = lab.answer(agreeable("right"));
    let line = known_line(&server, &listed);
    std::fs::write(&file, &line).unwrap();
    let lease = lab.engine.connect(&server.target(), ASK).await.unwrap();
    assert_eq!(run(&lease, "anything").await, Exit::Code(127));
    // A revoked key is not requested while another one is good.
    server.drop_connections();
    eventually("the connection to end", || server.live() == 0).await;
    let other = known_line(&server, &preferred);
    let revoked = &other[other.find(' ').unwrap() + 1..];
    std::fs::write(&file, format!("{other}{line}@revoked * {revoked}")).unwrap();
    lab.engine.connect(&server.target(), ASK).await.unwrap();
}

#[tokio::test]
async fn openssh_records_are_only_mentioned() {
    let server = Server::start(Account::password("right")).await;
    let key = ed25519();
    server.set_host_keys(vec![key.clone()]);
    let home = tempfile::tempdir().unwrap();
    let ssh = home.path().join(".ssh");
    std::fs::create_dir(&ssh).unwrap();
    let file = ssh.join("known_hosts");
    let line = known_line(&server, &key);
    let revoked = format!("@revoked {line}");
    for (text, record) in [
        (line.clone(), OpensshRecord::Match),
        (known_line(&server, &ed25519()), OpensshRecord::Conflict),
        (revoked, OpensshRecord::Conflict),
        (known_line(&server, &ecdsa()), OpensshRecord::None),
        (
            format!("[127.0.0.1]:{} ssh-ed25519 @@@\n", server.port()),
            OpensshRecord::None,
        ),
    ] {
        std::fs::write(&file, &text).unwrap();
        let lab = Lab::new(Options {
            home: Some(home.path().to_owned()),
            ..options()
        })
        .await;
        let user = lab.answer(move |prompt| {
            let PromptKind::HostKey { openssh, .. } = prompt.kind else {
                panic!("unexpected question");
            };
            assert_eq!(openssh, record);
            Some(Answer::Cancel)
        });
        let error = failure(&lab, &server.target(), ASK).await;
        assert_eq!(error, SshError::Cancelled);
        assert_eq!(user.asked(), 1);
        assert_eq!(std::fs::read_to_string(&file).unwrap(), text);
    }
}

// Pool

#[tokio::test]
async fn consumers_share_one_connection_and_one_question() {
    let server = Server::start(Account::password("right")).await;
    let lab = Lab::new(options()).await;
    let host = target(&lab.store.add_host(server.draft()).await.unwrap());
    let user = lab.answer(agreeable("right"));
    let files = Interaction::Ask(Purpose::Files);
    let (a, b) = tokio::join!(
        lab.engine.connect(&host, ASK),
        lab.engine.connect(&host, files)
    );
    let (a, b) = (a.unwrap(), b.unwrap());
    assert_eq!(user.asked(), 2); // The key and the password.
    assert_eq!(lab.engine.inner.pool.open(), 1);
    assert_eq!(run(&a, "one").await, run(&b, "two").await);
    // In use, so a test reports that it did not sign in again.
    assert!(lab.engine.test(&host).await.unwrap().reused);
    drop((a, b, user));

    // Cancelling once cancels for everyone who was waiting.
    let lab = Lab::new(options()).await;
    let host = target(&lab.trusted(&server).await);
    let user = lab.answer(|_| None);
    let connect = |ask| {
        let (engine, host) = (lab.engine.clone(), host.clone());
        tokio::spawn(async move { engine.connect(&host, ask).await.map(drop) })
    };
    let waiting = [connect(ASK), connect(files), connect(Interaction::Silent)];
    let prompts = lab.engine.prompts().clone();
    eventually("the question", || prompts.list().len() == 1).await;
    tokio::time::sleep(Duration::from_millis(100)).await;
    let id = prompts.list().remove(0).id;
    prompts.answer(&id, Answer::Cancel).unwrap();
    for (i, attempt) in waiting.into_iter().enumerate() {
        let error = attempt.await.unwrap().unwrap_err();
        // A silent caller that came first had to give up on its own.
        let silent = i == 2 && matches!(error, SshError::AuthNeeded(_));
        assert!(error == SshError::Cancelled || silent, "{error:?}");
    }
    assert_eq!(user.asked(), 1);
}

#[tokio::test]
async fn a_silent_waiter_is_not_rejected_for_somebody_elses_mistake() {
    let label = "One-time password:";
    let server = Server::start(Account::question(label, "123456")).await;
    let lab = Lab::new(options()).await;
    let host = target(&lab.trusted(&server).await);
    let connect = |ask| {
        let (engine, host) = (lab.engine.clone(), host.clone());
        tokio::spawn(async move { engine.connect(&host, ask).await.map(drop) })
    };
    let prompts = lab.engine.prompts().clone();
    let terminal = connect(ASK);
    eventually("the question", || prompts.list().len() == 1).await;
    let (tunnel, files) = (connect(Interaction::Silent), connect(ASK));
    tokio::time::sleep(Duration::from_millis(100)).await;
    let _user = lab.answer(agreeable("000000"));
    assert_eq!(terminal.await.unwrap(), Err(SshError::AuthFailed));
    let error = tunnel.await.unwrap().unwrap_err();
    assert!(matches!(error, SshError::AuthNeeded(_)), "{error:?}");
    // One that could have asked itself hears what happened.
    assert_eq!(files.await.unwrap(), Err(SshError::AuthFailed));
}

#[tokio::test]
async fn the_next_waiter_takes_over_from_a_dropped_caller() {
    let server = Server::start(Account::password("right")).await;
    let lab = Lab::new(options()).await;
    let host = target(&lab.trusted(&server).await);
    let connect = || {
        let (engine, host) = (lab.engine.clone(), host.clone());
        tokio::spawn(async move { engine.connect(&host, ASK).await.map(drop) })
    };
    let prompts = lab.engine.prompts().clone();
    let first = connect();
    eventually("the first question", || prompts.list().len() == 1).await;
    let id = prompts.list().remove(0).id;
    let second = connect();
    tokio::time::sleep(Duration::from_millis(50)).await;
    first.abort();
    eventually("the second question", || {
        prompts.list().first().is_some_and(|p| p.id != id)
    })
    .await;
    let id = prompts.list().remove(0).id;
    prompts.answer(&id, secret("right", false)).unwrap();
    second.await.unwrap().unwrap();
}

#[tokio::test]
async fn unused_connections_close_and_the_sweeper_ends() {
    let server = Server::start(Account::password("right")).await;
    let mut short = options();
    short.limits.idle = Duration::from_millis(300);
    let lab = Lab::new(short).await;
    lab.trust(&server).await;
    let _user = lab.answer(agreeable("right"));
    let lease = lab.engine.connect(&server.target(), ASK).await.unwrap();
    let other = lease.clone();
    drop(lease);
    tokio::time::sleep(Duration::from_millis(600)).await;
    assert!(other.closed().borrow().is_none());
    drop(other);
    tokio::time::sleep(Duration::from_millis(100)).await;
    // Reused before the time is up.
    let again = lab.engine.connect(&server.target(), ASK).await.unwrap();
    assert_eq!(server.accepted(), 1);
    // A channel is a use as well.
    let shell = again.shell(ShellRequest {
        cols: 80,
        rows: 24,
        command: None,
    });
    let shell = shell.await.unwrap();
    drop(again);
    tokio::time::sleep(Duration::from_millis(600)).await;
    assert_eq!(server.live(), 1);
    drop(shell);
    eventually("the idle connection to close", || server.live() == 0).await;
    let pool = &lab.engine.inner.pool;
    eventually("the sweeper to end", || pool.idle()).await;
    lab.engine.connect(&server.target(), ASK).await.unwrap();
    assert_eq!(server.accepted(), 2);
    // Dropping the engine closes everything.
    drop(lab);
    eventually("the engine to close", || server.live() == 0).await;
}

#[tokio::test]
async fn a_connection_is_leased_before_the_sweeper_can_close_it() {
    let server = Server::start(Account::password("right")).await;
    let lab = Lab::new(options()).await;
    drop(connected(&server, &lab).await);
    let sweeps = Mutex::new(vec![]);
    // The sweeper runs between choosing the connection and returning it.
    let fits = |_: &Arc<connect::Connection>| {
        let engine = lab.engine.clone();
        let (sender, done) = std::sync::mpsc::channel();
        std::thread::spawn(move || sender.send(engine.inner.pool.sweep_now()));
        let early = done.recv_timeout(Duration::from_millis(200)).ok();
        sweeps.lock().unwrap().push((early, done));
        true
    };
    let host = server.target();
    let (lease, reused) = lab.engine.acquire_with(&host, ASK, fits).await.unwrap();
    assert!(reused);
    let sweeps = sweeps.into_inner().unwrap();
    assert_eq!(sweeps.len(), 1);
    for (early, done) in sweeps {
        assert_eq!(early.unwrap_or_else(|| done.recv().unwrap()), 0);
    }
    assert_eq!(run(&lease, "anything").await, Exit::Code(127));
}

#[tokio::test]
async fn nothing_is_kept_for_failed_and_ended_connections() {
    let server = Server::start(Account::password("right")).await;
    let lab = Lab::new(options()).await;
    let pool = &lab.engine.inner.pool;
    // Mistyped addresses, one with somebody waiting for the same attempt.
    let mut wrong = server.target();
    wrong.port = free_port().await;
    let attempts = (0..3).map(|_| lab.engine.connect(&wrong, ASK));
    for result in futures_util::future::join_all(attempts).await {
        assert_eq!(result.err(), Some(SshError::Refused));
    }
    assert!(pool.idle());
    // A caller that gives up during a question.
    let (engine, host) = (lab.engine.clone(), server.target());
    let asking = tokio::spawn(async move { engine.connect(&host, ASK).await.map(drop) });
    let prompts = lab.engine.prompts().clone();
    eventually("the question", || prompts.list().len() == 1).await;
    assert!(!pool.idle());
    asking.abort();
    eventually("the entry to go", || pool.idle()).await;

    for _ in 0..4 {
        let lease = connected(&server, &lab).await;
        server.drop_connections();
        let mut closed = lease.closed();
        closed.wait_for(Option::is_some).await.unwrap();
    }
    assert!(pool.tracked() <= 2, "{}", pool.tracked());
}

/// Start connecting, and wait for the password question.
async fn asking(
    lab: &Lab,
    host: &Target,
) -> (tokio::task::JoinHandle<Result<(), SshError>>, String) {
    let (engine, host) = (lab.engine.clone(), host.clone());
    let connecting = tokio::spawn(async move { engine.connect(&host, ASK).await.map(drop) });
    let prompts = lab.engine.prompts();
    eventually("the question", || prompts.list().len() == 1).await;
    let prompt = prompts.list().remove(0);
    assert!(matches!(prompt.kind, PromptKind::Password { .. }));
    (connecting, prompt.id)
}

#[tokio::test]
async fn changes_during_a_sign_in_are_noticed() {
    let server = Server::start(Account::password("right")).await;
    let lab = Lab::new(options()).await;
    let host = lab.trusted(&server).await;
    let wanted = target(&host);
    let prompts = lab.engine.prompts();
    // Another password was saved. It is neither replaced nor taken for the one
    // that signed in.
    let (connecting, id) = asking(&lab, &wanted).await;
    let store = lab.engine.remember_password(&host.id, owned("newer"));
    store.await.unwrap();
    prompts.answer(&id, secret("right", true)).unwrap();
    assert_eq!(connecting.await.unwrap(), Err(SshError::HostChanged));
    let (endpoint, kind) = (Endpoint::from(&host), SecretKind::Password);
    let saved = secrets::load(&lab.store, &lab.db(), &endpoint, kind).await;
    assert_eq!(saved, Some(owned("newer")));
    lab.engine.forget_secret(&host.id, kind).await.unwrap();

    // The host key was forgotten.
    let (connecting, id) = asking(&lab, &wanted).await;
    let port = server.port();
    lab.engine.forget_host_key("127.0.0.1", port).await.unwrap();
    prompts.answer(&id, secret("right", false)).unwrap();
    let error = connecting.await.unwrap().unwrap_err();
    assert!(matches!(error, SshError::HostKeyUnknown(_)), "{error:?}");
    eventually("the connection to close", || server.live() == 0).await;
    assert_eq!(lab.engine.inner.pool.open(), 0);
}

#[tokio::test]
async fn a_secret_entered_meanwhile_ends_a_sign_in_also_without_remembering() {
    let server = Server::start(Account::password("old")).await;
    let lab = Lab::new(options()).await;
    let host = lab.trusted(&server).await;
    let (connecting, id) = asking(&lab, &target(&host)).await;
    let change = AuthChange {
        password: Some(owned("new")),
        ..Default::default()
    };
    let saved = lab
        .engine
        .save_host(Some(&host.id), server.draft(), change)
        .await
        .unwrap();
    // Nothing was stored that could show the change.
    assert!(!saved.ssh.saved_password);
    lab.engine
        .prompts()
        .answer(&id, secret("old", false))
        .unwrap();
    assert_eq!(connecting.await.unwrap(), Err(SshError::HostChanged));
    eventually("the connection to close", || server.live() == 0).await;
    // The server took the old one. It still does not replace the new one.
    let (memory, kind) = (&lab.engine.inner.memory, SecretKind::Password);
    assert_eq!(memory.get(&target(&host), kind), Some(owned("new")));
}

/// The server is answering a stored password while the user changes it.
#[tokio::test]
async fn a_sign_in_in_flight_does_not_undo_what_the_user_does_to_a_secret() {
    let silent = Interaction::Silent;
    let kind = SecretKind::Password;
    let needed = SshError::AuthNeeded(vec![Need::Password]);
    let secret = || AuthChange {
        password: Some(owned("old")),
        ..Default::default()
    };
    for remembered in [false, true] {
        for action in ["forget", "delete", "replace accepted", "replace rejected"] {
            let what = format!("{action}, remembered: {remembered}");
            let server = Server::start(Account::password("old")).await;
            let lab = Lab::new(options()).await;
            let host = lab.trusted(&server).await;
            let wanted = target(&host);
            let change = AuthChange {
                remember: remembered,
                ..secret()
            };
            let saved = lab.engine.save_host(Some(&host.id), server.draft(), change);
            saved.await.unwrap();
            // From the keyring alone, as after a restart.
            let engine = match remembered {
                true => Engine::with_options(lab.store.clone(), &lab.db(), options()),
                false => lab.engine.clone(),
            };
            let refused = action == "replace rejected";
            if refused {
                server.set_account(Account::password("new"));
            }
            server.hold_passwords(true);
            let connecting = {
                let (engine, wanted) = (engine.clone(), wanted.clone());
                tokio::spawn(async move { engine.connect(&wanted, silent).await.map(drop) })
            };
            let seen = if refused {
                "password no"
            } else {
                "password ok"
            };
            eventually("the password", || server.count(seen) == 1).await;
            match action {
                "forget" => engine.forget_secret(&host.id, kind).await.unwrap(),
                "delete" => {
                    lab.store.delete_host(&host.id).await.unwrap();
                    engine.host_removed(&host.id).await;
                }
                _ => {
                    let change = AuthChange {
                        password: Some(owned("new")),
                        ..Default::default()
                    };
                    let saved = engine.save_host(Some(&host.id), server.draft(), change);
                    saved.await.unwrap();
                }
            }
            server.hold_passwords(false);
            let error = connecting.await.unwrap().unwrap_err();
            let expected = if refused {
                needed.clone()
            } else {
                SshError::HostChanged
            };
            assert_eq!(error, expected, "{what}");
            let kept = action.starts_with("replace").then(|| owned("new"));
            assert_eq!(engine.inner.memory.get(&wanted, kind), kept, "{what}");
            if action == "forget" {
                assert_eq!(failure_of(&engine, &wanted, silent).await, needed, "{what}");
                assert_eq!(server.count("password ok"), 1, "{what}");
            }
        }
    }
}

/// Between the last look at the credentials and the end of a sign-in.
#[tokio::test]
async fn a_sign_in_stores_secrets_only_while_nobody_else_changed_them() {
    let memory = secrets::Memory::default();
    let host = Target {
        host_id: Some("host".into()),
        address: "demo.invalid".into(),
        port: 22,
        username: "tester".into(),
    };
    let kind = SecretKind::Password;
    let old = || vec![(kind, owned("old"))];
    let before = memory.edits("host");
    assert!(memory.commit(&host, before, old()));
    memory.forget("host", &[kind]);
    assert!(!memory.commit(&host, before, old()));
    assert_eq!(memory.get(&host, kind), None);
    memory.enter(&host, vec![(kind, owned("new"))]);
    assert!(!memory.commit(&host, before, old()));
    memory.reject(&host, kind, &owned("old"));
    assert_eq!(memory.get(&host, kind), Some(owned("new")));
    memory.reject(&host, kind, &owned("new"));
    assert_eq!(memory.get(&host, kind), None);
    // One change at a time, and hosts do not wait for each other.
    let changing = memory.change("host").await;
    let short = Duration::from_millis(50);
    assert!(
        tokio::time::timeout(short, memory.change("host"))
            .await
            .is_err()
    );
    drop(memory.change("other").await);
    drop(changing);
    drop(memory.change("host").await);
}

/// What worked before something else failed is not asked for again.
#[tokio::test]
async fn an_accepted_secret_survives_a_failed_sign_in() {
    let text = READABLE[1].1;
    let public = decode(text, Some(PASS)).unwrap().public_key().clone();
    let mut account = Account::key(&public);
    account.password = Some("right".into());
    account.both = true;
    let server = Server::start(account).await;
    let lab = Lab::new(options()).await;
    lab.trust(&server).await;
    let change = AuthChange {
        key: Some(owned(text)),
        ..Default::default()
    };
    let saved = lab.engine.save_host(None, server.draft(), change).await;
    let host = target(&saved.unwrap().host);
    let answer = |password: &'static str| {
        lab.answer(move |prompt| {
            Some(match prompt.kind {
                PromptKind::Passphrase { .. } => secret(PASS, false),
                _ => secret(password, false),
            })
        })
    };
    let user = answer("wrong");
    assert_eq!(failure(&lab, &host, ASK).await, SshError::AuthFailed);
    assert_eq!(user.asked(), 4);
    drop(user);
    let user = answer("right");
    lab.engine.connect(&host, ASK).await.unwrap();
    assert_eq!(user.asked(), 1);
}

/// A secret goes only to the destination that it was entered for, whoever moves
/// the host. It is found again if the host moves back: the user has sent it to
/// exactly this address, port and username already, and the host key must still
/// be the trusted one.
#[tokio::test]
async fn a_moved_host_takes_no_secret_along() {
    let server = Server::start(Account::password("right")).await;
    // It would accept the password. It must not even see it.
    let other = Server::start(Account::password("right")).await;
    let lab = Lab::new(options()).await;
    let host = lab.trusted(&server).await;
    lab.trust(&other).await;
    let first = target(&host);
    let user = lab.answer(agreeable("right"));
    drop(lab.engine.connect(&first, ASK).await.unwrap());
    let passphrase = SecretKind::Passphrase;
    let memory = &lab.engine.inner.memory;
    memory.enter(&first, vec![(passphrase, owned(PASS))]);

    // As another process or a sync does it.
    let moved = lab.store.update_host(&host.id, other.draft()).await;
    let moved = target(&moved.unwrap());
    let silent = Interaction::Silent;
    let needed = SshError::AuthNeeded(vec![Need::Password]);
    assert_eq!(failure(&lab, &moved, silent).await, needed);
    assert_eq!(other.log(), ["none"]);
    assert!(memory.get(&moved, passphrase).is_none());
    assert_eq!(failure(&lab, &first, silent).await, SshError::HostChanged);

    server.drop_connections();
    let back = lab.store.update_host(&host.id, server.draft()).await;
    assert_eq!(target(&back.unwrap()), first);
    lab.engine.connect(&first, silent).await.unwrap();
    assert_eq!(user.asked(), 1);
    // Not after somebody forgot it.
    let kind = SecretKind::Password;
    lab.engine.forget_secret(&host.id, kind).await.unwrap();
    assert_eq!(failure(&lab, &first, silent).await, needed);
}

#[tokio::test]
async fn edited_hosts_and_new_credentials_do_not_reuse_connections() {
    let server = Server::start(Account::password("right")).await;
    let lab = Lab::new(options()).await;
    let host = lab.trusted(&server).await;
    let old = target(&host);
    let _user = lab.answer(agreeable("right"));
    let lease = lab.engine.connect(&old, ASK).await.unwrap();
    // A new name changes nothing.
    let mut draft = server.draft();
    draft.name = "Renamed".into();
    let change = AuthChange::default();
    let saved = lab.engine.save_host(Some(&host.id), draft, change).await;
    saved.unwrap();
    lab.engine.connect(&old, ASK).await.unwrap();
    assert_eq!(server.accepted(), 1);

    let change = AuthChange {
        password: Some(owned("right")),
        ..Default::default()
    };
    lab.engine
        .save_host(Some(&host.id), server.draft(), change)
        .await
        .unwrap();
    let next = lab.engine.connect(&old, ASK).await.unwrap();
    assert_eq!(server.accepted(), 2);
    // The old one works until its user is done, and then closes.
    run(&lease, "still here").await;
    drop(lease);
    eventually("the old connection to close", || server.live() == 1).await;

    let mut draft = server.draft();
    draft.username = "somebody".into();
    lab.store.update_host(&host.id, draft).await.unwrap();
    assert_eq!(failure(&lab, &old, ASK).await, SshError::HostChanged);
    assert!(next.closed().borrow().is_none());
    lab.store.delete_host(&host.id).await.unwrap();
    assert_eq!(failure(&lab, &old, ASK).await, SshError::HostChanged);
    lab.engine.host_removed(&host.id).await;
    assert!(next.closed().borrow().is_some());
}

#[tokio::test]
async fn full_connections_overflow_into_new_ones() {
    let server = Server::start(Account::password("right")).await;
    server.max_sessions(1);
    server.on_exec(|_| Reply {
        exit: End::Hang,
        ..Reply::default()
    });
    let lab = Lab::new(options()).await;
    let host = target(&lab.trusted(&server).await);
    let user = lab.answer(agreeable("right"));
    let lease = lab.engine.connect(&host, ASK).await.unwrap();
    let options = ExecOptions {
        stdin: false,
        stderr: StderrMode::Discard,
    };
    let mut running = vec![];
    for _ in 0..4 {
        running.push(lease.exec("wait", options).await.unwrap());
    }
    assert_eq!((server.live(), user.asked()), (4, 1));
    let error = lease.exec("wait", options).await.err();
    assert_eq!(error, Some(SshError::ChannelRefused));
    running.pop();
    eventually("the session to end", || server.count("close") >= 1).await;
    lease.exec("wait", options).await.unwrap();
    assert_eq!(server.accepted(), 4);
    drop(running);

    // Our own limit, below what the server allows.
    server.max_sessions(100);
    let lab = Lab::new(super::testing::options()).await;
    let host = target(&lab.trusted(&server).await);
    let _user = lab.answer(agreeable("right"));
    let before = server.accepted();
    let lease = lab.engine.connect(&host, ASK).await.unwrap();
    let mut running = vec![];
    for _ in 0..9 {
        running.push(lease.exec("wait", options).await.unwrap());
    }
    assert_eq!(server.accepted() - before, 2);
    // A server that allows no session at all is not dialed over and over.
    server.max_sessions(0);
    let lab = Lab::new(super::testing::options()).await;
    let host = target(&lab.trusted(&server).await);
    let _user = lab.answer(agreeable("right"));
    let before = server.accepted();
    let lease = lab.engine.connect(&host, ASK).await.unwrap();
    let error = lease.exec("wait", options).await.err();
    assert_eq!(error, Some(SshError::ChannelRefused));
    assert_eq!(server.accepted() - before, 2);
}

/// A sample as server stats take it: one command with its script as input.
async fn sample(lease: &Lease) -> Result<String, SshError> {
    let options = ExecOptions {
        stdin: true,
        stderr: StderrMode::Discard,
    };
    let mut exec = lease.exec("/bin/sh -s", options).await?;
    let mut stdin = exec.stdin.take().unwrap();
    let _ = stdin.write_all(b"collect").await;
    drop(stdin);
    let mut text = String::new();
    let mut stdout = exec.stdout.take().unwrap();
    stdout.read_to_string(&mut text).await.unwrap();
    exec.wait().await?;
    Ok(text)
}
fn answers_samples(server: &Server) {
    server.on_exec(|line| match line {
        "/bin/sh -s" => Reply {
            stdin: true,
            ..Reply::text("load")
        },
        _ => Reply {
            exit: End::Hang,
            ..Reply::default()
        },
    });
}
fn leases(lease: &Lease) -> usize {
    lease.connection.leases.load(Ordering::SeqCst)
}

#[tokio::test]
async fn only_a_connection_that_is_in_use_can_be_borrowed() {
    let server = Server::start(Account::password("right")).await;
    answers_samples(&server);
    let lab = Lab::new(options()).await;
    let host = target(&lab.trusted(&server).await);
    let user = lab.answer(agreeable("right"));
    let pool = &lab.engine.inner.pool;
    // Nothing is connected, and asking for it leaves nothing behind.
    assert!(lab.engine.borrow(&host).await.is_none());
    assert!(pool.idle());
    assert_eq!((server.accepted(), user.asked()), (0, 0));

    let lease = lab.engine.connect(&host, ASK).await.unwrap();
    let asked = user.asked();
    let borrowed = lab.engine.borrow(&host).await.unwrap();
    assert!(borrowed.passive && borrowed.clone().passive && !lease.passive);
    assert_eq!(borrowed.ask, Interaction::Silent);
    assert!(Arc::ptr_eq(&borrowed.connection, &lease.connection));
    assert_eq!(leases(&lease), 1);
    assert_eq!(sample(&borrowed).await.unwrap(), "load");
    // Another destination, even at the same server.
    assert!(lab.engine.borrow(&server.target()).await.is_none());
    // A channel is a use as well, and it is the only one here.
    let options = ExecOptions {
        stdin: false,
        stderr: StderrMode::Discard,
    };
    let exec = lease.exec("wait", options).await.unwrap();
    drop(lease);
    assert!(lab.engine.borrow(&host).await.is_some());
    drop(exec);
    eventually("the last use to end", || leases(&borrowed) == 0).await;
    // Pooled and alive, but nobody uses it. A passive lease is no use.
    assert!(borrowed.closed().borrow().is_none());
    assert!(lab.engine.borrow(&host).await.is_none());

    let lease = lab
        .engine
        .connect(&host, Interaction::Silent)
        .await
        .unwrap();
    assert!(lab.engine.borrow(&host).await.is_some());
    server.drop_connections();
    let mut closed = lease.closed();
    closed.wait_for(Option::is_some).await.unwrap();
    assert!(lab.engine.borrow(&host).await.is_none());
    assert_eq!((server.accepted(), user.asked()), (1, asked));

    let _lease = lab
        .engine
        .connect(&host, Interaction::Silent)
        .await
        .unwrap();
    lab.engine.shutdown().await;
    assert!(lab.engine.borrow(&host).await.is_none());
}

#[tokio::test]
async fn borrowing_does_not_wait_for_a_sign_in() {
    let server = Server::start(Account::password("right")).await;
    let lab = Lab::new(options()).await;
    let host = target(&lab.trusted(&server).await);
    let (engine, to) = (lab.engine.clone(), host.clone());
    let asking = tokio::spawn(async move { engine.connect(&to, ASK).await.map(drop) });
    let prompts = lab.engine.prompts().clone();
    eventually("the question", || prompts.list().len() == 1).await;
    let borrowed = tokio::time::timeout(Duration::from_secs(2), lab.engine.borrow(&host));
    assert!(borrowed.await.expect("waited for the dial").is_none());
    assert_eq!((prompts.list().len(), server.accepted()), (1, 1));
    asking.abort();
    let pool = &lab.engine.inner.pool;
    eventually("the entry to go", || pool.idle()).await;
}

#[tokio::test]
async fn old_credentials_are_not_borrowed_and_not_kept_open() {
    let server = Server::start(Account::password("right")).await;
    answers_samples(&server);
    // Edited while the connection stays in the pool, and retired by the engine.
    for retired in [false, true] {
        let lab = Lab::new(options()).await;
        let host = target(&lab.trusted(&server).await);
        let id = host.host_id.clone().unwrap();
        let _user = lab.answer(agreeable("right"));
        let lease = lab.engine.connect(&host, ASK).await.unwrap();
        let borrowed = lab.engine.borrow(&host).await.unwrap();
        let before = server.accepted();
        if retired {
            let change = AuthChange {
                password: Some(owned("right")),
                ..Default::default()
            };
            let saved = lab.engine.save_host(Some(&id), server.draft(), change);
            saved.await.unwrap();
        } else {
            let (auth, engine) = (AuthPreference::Password, EngineChoice::Builtin);
            let set = lab.engine.set_preferences(&id, auth, engine);
            set.await.unwrap();
        }
        assert!(lab.engine.borrow(&host).await.is_none());
        assert_eq!(server.accepted(), before);
        // What was borrowed goes on while the old connection is in use.
        assert_eq!(sample(&borrowed).await.unwrap(), "load");
        let next = lab.engine.connect(&host, ASK).await.unwrap();
        assert!(!Arc::ptr_eq(&next.connection, &lease.connection));
        // The pool has forgotten it, so nothing else would close it.
        let mut closed = borrowed.closed();
        assert!(closed.borrow().is_none());
        drop(lease);
        let gone = closed.wait_for(Option::is_some);
        let gone = tokio::time::timeout(Duration::from_secs(2), gone);
        gone.await.expect("kept open by a passive lease").unwrap();
        assert!(next.closed().borrow().is_none());
    }
}

#[tokio::test]
async fn a_retargeted_host_is_not_borrowed() {
    let server = Server::start(Account::password("right")).await;
    let lab = Lab::new(options()).await;
    let host = lab.trusted(&server).await;
    let old = target(&host);
    let _user = lab.answer(agreeable("right"));
    let _lease = lab.engine.connect(&old, ASK).await.unwrap();
    assert!(lab.engine.borrow(&old).await.is_some());
    let mut draft = server.draft();
    draft.username = "other".into();
    let saved = lab
        .engine
        .save_host(Some(&host.id), draft, AuthChange::default());
    let new = target(&saved.await.unwrap().host);
    assert!(lab.engine.borrow(&old).await.is_none());
    assert!(lab.engine.borrow(&new).await.is_none());
    assert_eq!(server.accepted(), 1);
}

/// The server sees only the end of the socket either way, so count the bytes
/// that the client sends while the pool closes.
#[tokio::test]
async fn closing_an_idle_connection_through_the_pool_says_goodbye() {
    let server = Server::start(Account::password("right")).await;
    let lab = Lab::new(options()).await;
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let mut through = server.target();
    let port = through.port;
    through.port = listener.local_addr().unwrap().port();
    let sent = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let count = sent.clone();
    // Signing in for the first time takes two connections.
    let proxy = tokio::spawn(async move {
        while let Ok((client, _)) = listener.accept().await {
            let server = tokio::net::TcpStream::connect(("127.0.0.1", port));
            let (mut from_client, mut to_client) = client.into_split();
            let (mut from_server, mut to_server) = server.await.unwrap().into_split();
            tokio::spawn(async move { tokio::io::copy(&mut from_server, &mut to_client).await });
            let count = count.clone();
            tokio::spawn(async move {
                let mut data = [0; 4096];
                while let Ok(n @ 1..) = from_client.read(&mut data).await {
                    count.fetch_add(n, Ordering::SeqCst);
                    if to_server.write_all(&data[..n]).await.is_err() {
                        break;
                    }
                }
            });
        }
    });
    let _user = lab.answer(agreeable("right"));
    drop(lab.engine.connect(&through, ASK).await.unwrap());
    // Let what belongs to signing in arrive.
    tokio::time::sleep(Duration::from_millis(200)).await;
    let before = sent.load(Ordering::SeqCst);
    let pool = &lab.engine.inner.pool;
    pool.close(Duration::from_secs(1), |_| true).await;
    eventually("a goodbye", || sent.load(Ordering::SeqCst) > before).await;
    proxy.abort();
}

#[tokio::test]
async fn passive_leases_do_not_prolong_a_connection() {
    let server = Server::start(Account::password("right")).await;
    answers_samples(&server);
    let mut short = options();
    short.limits.idle = Duration::from_millis(1000);
    let lab = Lab::new(short).await;
    let lease = connected(&server, &lab).await;
    let host = server.target();
    let user = lab.answer(|_| None);
    let borrowed = lab.engine.borrow(&host).await.unwrap();
    // Neither a clone, a channel nor a sample is a use of the connection.
    tokio::time::sleep(Duration::from_millis(50)).await;
    let since = lease.connection.idle_since();
    drop(borrowed.clone());
    sample(&borrowed).await.unwrap();
    let options = ExecOptions {
        stdin: false,
        stderr: StderrMode::Discard,
    };
    let _hanging = borrowed.exec("wait", options).await.unwrap();
    assert_eq!(leases(&lease), 1);
    assert_eq!(lease.connection.idle_since(), since);
    // Their sessions count.
    assert_eq!(lease.connection.sessions.load(Ordering::SeqCst), 1);

    drop(lease);
    let ended = Instant::now();
    let mut samples = 0;
    // The hanging command and the samples go on, much more often than idle.
    while borrowed.closed().borrow().is_none() {
        assert!(ended.elapsed() < Duration::from_secs(4), "kept open");
        samples += usize::from(sample(&borrowed).await.is_ok());
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert!(ended.elapsed() >= Duration::from_millis(900));
    assert!(samples > 1, "{samples}");
    eventually("the server to notice", || server.live() == 0).await;
    let pool = &lab.engine.inner.pool;
    eventually("the sweeper to end", || pool.idle()).await;
    assert_eq!(leases(&borrowed), 0);
    assert!(sample(&borrowed).await.is_err());
    assert_eq!((server.accepted(), user.asked()), (1, 0));
}

#[tokio::test]
async fn a_full_connection_refuses_a_passive_lease_without_dialing() {
    // Our own limit, and one that only the server knows.
    for allowed in [100, 2] {
        let server = Server::start(Account::password("right")).await;
        answers_samples(&server);
        server.max_sessions(allowed);
        let lab = Lab::new(options()).await;
        let lease = connected(&server, &lab).await;
        let user = lab.answer(|_| None);
        let options = ExecOptions {
            stdin: false,
            stderr: StderrMode::Discard,
        };
        let mut running = vec![];
        for _ in 0..allowed.min(pool::SESSIONS) {
            running.push(lease.exec("wait", options).await.unwrap());
        }
        let borrowed = lab.engine.borrow(&server.target()).await.unwrap();
        assert_eq!(sample(&borrowed).await, Err(SshError::ChannelRefused));
        assert_eq!(borrowed.sftp().await.err(), Some(SshError::ChannelRefused));
        assert_eq!((server.accepted(), user.asked()), (1, 0));
        // Room again: it was only this sample that was skipped.
        let closed = server.count("close");
        running.pop();
        eventually("the session to end", || server.count("close") > closed).await;
        eventually("its place", || {
            lease.connection.sessions.load(Ordering::SeqCst) == running.len()
        })
        .await;
        assert_eq!(sample(&borrowed).await.unwrap(), "load");
        assert_eq!((server.accepted(), user.asked()), (1, 0));

        // With a second connection in use, the one with room is borrowed.
        if allowed == 2 {
            running.push(lease.exec("wait", options).await.unwrap());
            drop(user);
            let _user = lab.answer(agreeable("right"));
            running.push(lease.exec("wait", options).await.unwrap());
            assert_eq!(server.accepted(), 2);
            let other = lab.engine.borrow(&server.target()).await.unwrap();
            assert!(!Arc::ptr_eq(&other.connection, &lease.connection));
            assert_eq!(sample(&other).await.unwrap(), "load");
            assert_eq!(server.accepted(), 2);
        }
    }
}

#[tokio::test]
async fn show_load_asks_for_itself() {
    let server = Server::start(Account::password("right")).await;
    answers_samples(&server);
    let lab = Lab::new(options()).await;
    let host = target(&lab.trusted(&server).await);
    let user = lab.answer(|prompt| {
        let json = serde_json::to_value(prompt).unwrap();
        assert_eq!(json["purpose"], "stats");
        assert_eq!(json["kind"], "password");
        Some(secret("right", false))
    });
    let ask = Interaction::Ask(Purpose::Stats);
    let asked = lab.engine.connect(&host, ask).await.unwrap();
    // The one that stays cannot ask, like for Docker.
    let silent = lab.engine.connect(&host, Interaction::Silent);
    let silent = silent.await.unwrap();
    drop(asked);
    assert_eq!(sample(&silent).await.unwrap(), "load");
    assert_eq!((server.accepted(), user.asked()), (1, 1));
}

#[tokio::test]
async fn shutdown_cancels_questions_and_closes_everything() {
    let server = Server::start(Account::password("right")).await;
    let lab = Lab::new(options()).await;
    let host = target(&lab.trusted(&server).await);
    let user = lab.answer(agreeable("right"));
    let lease = lab.engine.connect(&host, ASK).await.unwrap();
    drop(user);
    let engine = lab.engine.clone();
    let quick = server.target();
    let asking = tokio::spawn(async move { engine.connect(&quick, ASK).await.map(drop) });
    let prompts = lab.engine.prompts().clone();
    eventually("the question", || prompts.list().len() == 1).await;
    let started = Instant::now();
    lab.engine.shutdown().await;
    assert!(started.elapsed() < Duration::from_secs(3));
    assert_eq!(asking.await.unwrap(), Err(SshError::Cancelled));
    assert!(lease.closed().borrow().is_some());
    eventually("the server to notice", || server.live() == 0).await;
    assert_eq!(failure(&lab, &host, ASK).await, SshError::Cancelled);
}

// Channels

/// A signed-in lease for tests about channels.
async fn connected(server: &Server, lab: &Lab) -> Lease {
    lab.trust(server).await;
    let _user = lab.answer(agreeable("right"));
    lab.engine.connect(&server.target(), ASK).await.unwrap()
}

#[tokio::test]
async fn shells_have_a_terminal_and_report_their_end() {
    let server = Server::start(Account::password("right")).await;
    let lab = Lab::new(options()).await;
    let lease = connected(&server, &lab).await;
    let request = |command: Option<&str>| ShellRequest {
        cols: 132,
        rows: 43,
        command: command.map(Into::into),
    };
    let mut shell = lease.shell(request(None)).await.unwrap();
    shell.control.resize(80, 25).await.unwrap();
    shell.control.write(b"hello".to_vec()).await.unwrap();
    let mut echoed = vec![];
    while echoed.len() < 5 {
        echoed.extend(shell.output.recv().await.unwrap());
    }
    assert_eq!(echoed, b"hello");
    let log = server.log();
    assert!(log.ends_with(&[
        "pty xterm-256color 132x43".into(),
        "shell".into(),
        "resize 80x25".into()
    ]));
    shell.control.write(vec![4]).await.unwrap();
    assert_eq!(shell.exit.await.unwrap(), Exit::Code(0));
    assert_eq!(shell.output.recv().await, None);
    assert_eq!(
        shell.control.write(b"late".to_vec()).await,
        Err(SshError::Closed)
    );

    server.on_exec(|_| Reply {
        stdout: b"out".into(),
        stderr: b"err".into(),
        exit: End::Signal("TERM"),
        stdin: false,
    });
    let mut shell = lease.shell(request(Some("cd /srv"))).await.unwrap();
    let mut all = vec![];
    while let Some(bytes) = shell.output.recv().await {
        all.extend(bytes);
    }
    assert_eq!(all, b"outerr");
    assert_eq!(shell.exit.await.unwrap(), Exit::Signal("TERM".into()));
    assert_eq!(server.count("exec cd /srv"), 1);

    // Dropping the screen closes the shell, although a control is still held.
    let shell = lease.shell(request(None)).await.unwrap();
    let closed = server.count("close");
    let control = shell.control.clone();
    drop(shell);
    eventually("the shell to close", || server.count("close") > closed).await;
    drop(control);

    // A lost connection is not an end of the shell.
    let mut shell = lease.shell(request(None)).await.unwrap();
    server.drop_connections();
    assert_eq!(shell.output.recv().await, None);
    assert!(shell.exit.await.is_err());
    assert_eq!(shell.control.write(vec![1]).await, Err(SshError::Closed));
    assert_eq!(
        lease.shell(request(None)).await.err(),
        Some(SshError::Closed)
    );
}

#[tokio::test]
async fn commands_separate_streams_and_report_every_end() {
    let server = Server::start(Account::password("right")).await;
    server.on_exec(|line| match line {
        "fail" => Reply {
            stdout: b"partial".into(),
            ..Reply::fail(3, "bad thing\n")
        },
        "killed" => Reply {
            exit: End::Signal("KILL"),
            ..Reply::default()
        },
        "silent" => Reply {
            exit: End::Silent,
            ..Reply::default()
        },
        "255" => Reply::fail(255, ""),
        _ => Reply {
            stdin: true,
            ..Reply::text("done")
        },
    });
    let lab = Lab::new(options()).await;
    let lease = connected(&server, &lab).await;
    let options = ExecOptions {
        stdin: true,
        stderr: StderrMode::Pipe,
    };
    let mut exec = lease.exec("fail", options).await.unwrap();
    let (mut out, mut err) = (String::new(), String::new());
    let (mut stdout, mut stderr) = (exec.stdout.take().unwrap(), exec.stderr.take().unwrap());
    let (a, b) = tokio::join!(
        stdout.read_to_string(&mut out),
        stderr.read_to_string(&mut err)
    );
    a.unwrap();
    b.unwrap();
    assert_eq!((out.as_str(), err.as_str()), ("partial", "bad thing\n"));
    assert_eq!(exec.wait().await, Ok(Exit::Code(3)));
    assert_eq!(exec.wait().await, Ok(Exit::Code(3)));
    for (command, exit) in [
        ("killed", Exit::Signal("KILL".into())),
        ("silent", Exit::Unknown),
        ("255", Exit::Code(255)),
    ] {
        assert_eq!(run(&lease, command).await, exit);
    }

    // 5 MiB in, by shutting down the input and by dropping it.
    let data: Vec<u8> = (0..5 << 20).map(|i| (i % 251) as u8).collect();
    for drop_input in [false, true] {
        let mut exec = lease.exec("load", options).await.unwrap();
        let mut stdin = exec.stdin.take().unwrap();
        stdin.write_all(&data).await.unwrap();
        if !drop_input {
            stdin.shutdown().await.unwrap();
        }
        drop(stdin);
        assert_eq!(exec.wait().await, Ok(Exit::Code(0)));
    }
    let inputs = server.inputs();
    assert_eq!(inputs.len(), 2);
    assert!(inputs.iter().all(|(_, input)| *input == data));
    // No input at all is an immediate end of input.
    assert_eq!(run(&lease, "load").await, Exit::Code(0));

    // Cancelling closes the channel.
    let closed = server.count("close");
    let exec = lease.exec("load", options).await.unwrap();
    drop(exec);
    eventually("the command to close", || server.count("close") > closed).await;

    let mut exec = lease.exec("load", options).await.unwrap();
    server.drop_connections();
    assert_eq!(exec.wait().await, Err(SshError::Closed));
    let mut stdin = exec.stdin.take().unwrap();
    assert!(stdin.write_all(b"x").await.is_err());
}

#[tokio::test]
async fn a_stalled_channel_does_not_hold_up_others() {
    let server = Server::start(Account::password("right")).await;
    server.on_exec(|_| Reply::text("quick"));
    let lab = Lab::new(options()).await;
    let lease = connected(&server, &lab).await;
    let options = ExecOptions {
        stdin: false,
        stderr: StderrMode::Discard,
    };
    let mut flood = lease.exec("flood", options).await.unwrap();
    tokio::time::sleep(Duration::from_millis(300)).await;
    let quick = tokio::time::timeout(Duration::from_secs(5), run(&lease, "quick"));
    assert_eq!(quick.await.unwrap(), Exit::Code(0));
    let mut output = flood.stdout.take().unwrap();
    let mut total = 0;
    let mut buffer = vec![0; 65536];
    loop {
        match output.read(&mut buffer).await.unwrap() {
            0 => break,
            n => total += n,
        }
    }
    assert_eq!(total, 640 * 32768);
    // Nobody reads this one at all, and it still ends.
    let mut flood = lease.exec("flood", options).await.unwrap();
    flood.stdout = None;
    assert_eq!(flood.wait().await, Ok(Exit::Code(0)));
    assert_eq!(server.accepted(), 1);
}

#[tokio::test]
async fn sftp_streams_carry_the_subsystem_and_close_with_both_halves() {
    let server = Server::start(Account::password("right")).await;
    let lab = Lab::new(options()).await;
    let lease = connected(&server, &lab).await;
    let SftpStream {
        mut input,
        mut output,
        closed,
    } = lease.sftp().await.unwrap();
    input.write_all(&[0, 0, 0, 5, 1, 0, 0, 0, 3]).await.unwrap();
    let length = output.read_u32().await.unwrap() as usize;
    let mut version = vec![0; length];
    output.read_exact(&mut version).await.unwrap();
    assert_eq!(version[..5], [2, 0, 0, 0, 3]);
    drop(output);
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert_eq!(server.count("close"), 0);
    drop(input);
    eventually("the subsystem to close", || server.count("close") == 1).await;
    // The channel is closed, not its connection.
    assert!(closed.borrow().is_none());
}

#[tokio::test]
async fn sftp_tells_a_missing_subsystem_from_a_missing_session() {
    let server = Server::start(Account::password("right")).await;
    let lab = Lab::new(options()).await;
    let lease = connected(&server, &lab).await;
    server.deny_sftp();
    let error = lease.sftp().await.err().unwrap();
    assert_eq!(error, SshError::SftpRefused);
    assert_eq!((error.code(), error.retryable()), ("sftp-refused", false));
    assert_eq!(server.accepted(), 1);
    server.max_sessions(0);
    assert_eq!(lease.sftp().await.err(), Some(SshError::ChannelRefused));
}

#[tokio::test]
async fn sftp_streams_know_the_connection_that_carries_them() {
    let server = Server::start(Account::password("right")).await;
    server.max_sessions(1);
    server.on_exec(|_| Reply {
        exit: End::Hang,
        ..Reply::default()
    });
    let lab = Lab::new(options()).await;
    let host = target(&lab.trusted(&server).await);
    let _user = lab.answer(agreeable("right"));
    let lease = lab.engine.connect(&host, ASK).await.unwrap();
    let options = ExecOptions {
        stdin: false,
        stderr: StderrMode::Discard,
    };
    let _busy = lease.exec("wait", options).await.unwrap();
    let mut stream = lease.sftp().await.unwrap();
    assert_eq!(server.accepted(), 2);
    assert!(stream.closed.borrow().is_none());
    let own = std::sync::Arc::as_ptr(&lease.connection);
    let pool = &lab.engine.inner.pool;
    pool.close(Duration::from_secs(1), |c| !std::ptr::eq(c, own))
        .await;
    let gone = stream.closed.wait_for(Option::is_some).await.unwrap();
    assert_eq!(*gone, Some(SshError::Closed));
    assert!(lease.closed().borrow().is_none());
}

#[tokio::test]
async fn an_unanswered_channel_says_whether_its_connection_is_gone() {
    for (keepalive, expected) in [(5000, SshError::Timeout), (100, SshError::Closed)] {
        let server = Server::start(Account::password("right")).await;
        let mut short = options();
        short.limits.channel_open = Duration::from_millis(1000);
        short.limits.keepalive = Duration::from_millis(keepalive);
        let lab = Lab::new(short).await;
        let lease = connected(&server, &lab).await;
        server.freeze();
        let origin: SocketAddr = "127.0.0.1:1".parse().unwrap();
        let (sftp, forward) =
            tokio::join!(lease.sftp(), lease.direct_tcpip("127.0.0.1", 1, origin));
        assert_eq!(sftp.err(), Some(expected.clone()));
        assert_eq!(forward.err(), Some(expected.clone()));
        assert_eq!(
            lease.closed().borrow().is_some(),
            expected == SshError::Closed
        );
    }
}

#[tokio::test]
async fn the_fixture_echoes_long_input_and_releases_ended_sessions() {
    let server = Server::start(Account::password("right")).await;
    server.max_sessions(1);
    let lab = Lab::new(options()).await;
    let lease = connected(&server, &lab).await;
    // As with OpenSSH, a command that has ended is no session any more.
    for _ in 0..5 {
        run(&lease, "anything").await;
    }
    assert_eq!(server.accepted(), 1);
    let request = ShellRequest {
        cols: 80,
        rows: 24,
        command: None,
    };
    let mut shell = lease.shell(request).await.unwrap();
    let data: Vec<u8> = (0..200_000).map(|i| b'a' + (i % 23) as u8).collect();
    shell.control.write(data.clone()).await.unwrap();
    let mut echoed = vec![];
    while echoed.len() < data.len() {
        let next = tokio::time::timeout(Duration::from_secs(5), shell.output.recv());
        echoed.extend(next.await.expect("lost input").unwrap());
    }
    assert!(echoed == data);
    assert_eq!(server.accepted(), 1);
}

#[tokio::test]
async fn the_fixture_serves_a_directory_over_the_engine() {
    let server = Server::start(Account::password("right")).await;
    let lab = Lab::new(options()).await;
    let lease = connected(&server, &lab).await;
    let stream = lease.sftp().await.unwrap();
    let stream = tokio::io::join(stream.output, stream.input);
    let files = russh_sftp::client::SftpSession::new(stream).await.unwrap();
    let data: Vec<u8> = (0..300_000).map(|i| (i % 249) as u8).collect();
    files.create_dir("/dir").await.unwrap();
    let mut file = files.create("/dir/new").await.unwrap();
    file.write_all(&data).await.unwrap();
    file.shutdown().await.unwrap();
    assert_eq!(files.read("/dir/new").await.unwrap(), data);
    let on_disk = std::fs::read(server.root().join("dir").join("new")).unwrap();
    assert!(on_disk == data);
    files.rename("/dir/new", "/dir/old").await.unwrap();
    let names: Vec<_> = files.read_dir("/dir").await.unwrap().collect();
    assert_eq!(names.len(), 1);
    files.remove_file("/dir/old").await.unwrap();
    files.remove_dir("/dir").await.unwrap();
    assert!(files.metadata("/dir").await.is_err());
    // Nothing outside the temporary directory.
    assert!(files.read("/../../etc/hostname").await.is_err());
}

/// An SFTP session on its own channel.
async fn files(lease: &Lease) -> russh_sftp::client::RawSftpSession {
    let stream = lease.sftp().await.unwrap();
    let stream = tokio::io::join(stream.output, stream.input);
    let files = russh_sftp::client::RawSftpSession::new(stream);
    files.init().await.unwrap();
    files
}

#[tokio::test]
async fn the_fixture_counts_round_trips() {
    let server = Server::start(Account::password("right")).await;
    answers_samples(&server);
    let lab = Lab::new(options()).await;
    let lease = connected(&server, &lab).await;
    assert_eq!(server.round_trips(), [0]);
    let delay = Duration::from_millis(150);
    server.latency(delay);
    // The channel, the command and the end of its input.
    let started = Instant::now();
    assert_eq!(sample(&lease).await.unwrap(), "load");
    assert_eq!(server.round_trips(), [3]);
    assert!(started.elapsed() >= delay * 3);
    // Three at a time take no more than one, and a second round adds to it.
    for expected in [6, 9] {
        let (a, b, c) = tokio::join!(sample(&lease), sample(&lease), sample(&lease));
        assert!(a.is_ok() && b.is_ok() && c.is_ok());
        assert_eq!(server.round_trips(), [expected]);
    }
    // By connection.
    server.latency(Duration::ZERO);
    let other = Lab::new(options()).await;
    let lease = connected(&server, &other).await;
    assert_eq!(server.round_trips(), [9, 0]);
    sample(&lease).await.unwrap();
    assert_eq!(server.round_trips(), [9, 3]);
}

#[tokio::test]
async fn the_fixture_hangs_and_sends_a_mebibyte() {
    let server = Server::start(Account::password("right")).await;
    server.on_exec(|line| match line {
        "large" => Reply {
            stdout: vec![7; 1 << 20],
            ..Reply::default()
        },
        _ => Reply {
            stdin: true,
            exit: End::Hang,
            ..Reply::text("begin")
        },
    });
    let lab = Lab::new(options()).await;
    let lease = connected(&server, &lab).await;
    let options = ExecOptions {
        stdin: false,
        stderr: StderrMode::Discard,
    };
    let mut large = lease.exec("large", options).await.unwrap();
    let mut data = vec![];
    let mut stdout = large.stdout.take().unwrap();
    stdout.read_to_end(&mut data).await.unwrap();
    assert!(data == vec![7; 1 << 20]);
    assert_eq!(large.wait().await, Ok(Exit::Code(0)));

    let mut hanging = lease.exec("hang", options).await.unwrap();
    let mut begin = [0; 5];
    let stdout = hanging.stdout.as_mut().unwrap();
    stdout.read_exact(&mut begin).await.unwrap();
    assert_eq!(&begin, b"begin");
    let waited = tokio::time::timeout(Duration::from_millis(300), hanging.wait());
    assert!(waited.await.is_err());
    let closed = server.count("close");
    drop(hanging);
    eventually("the command to close", || server.count("close") > closed).await;
}

#[tokio::test]
async fn the_fixture_answers_what_it_reads() {
    let server = Server::start(Account::password("right")).await;
    answers_samples(&server);
    server.on_input(|line, input| {
        assert_eq!(line, "/bin/sh -s");
        Reply::text(&format!("ran {}", String::from_utf8_lossy(input)))
    });
    let lab = Lab::new(options()).await;
    let lease = connected(&server, &lab).await;
    assert_eq!(sample(&lease).await.unwrap(), "ran collect");
}

#[tokio::test]
async fn the_fixture_streams_until_told_to_stop() {
    let server = Server::start(Account::password("right")).await;
    let (feed, pieces) = tokio::sync::mpsc::channel(4);
    let (guarded_feed, guarded) = tokio::sync::mpsc::channel(4);
    let (logs, job) = (
        Reply::stream(pieces),
        Reply {
            stdin: true,
            ..Reply::stream(guarded)
        },
    );
    server.on_exec(move |line| match line {
        "logs" => logs.clone(),
        _ => job.clone(),
    });
    let lab = Lab::new(options()).await;
    let lease = connected(&server, &lab).await;
    let options = |stdin| ExecOptions {
        stdin,
        stderr: StderrMode::Pipe,
    };
    let mut exec = lease.exec("logs", options(false)).await.unwrap();
    let (mut stdout, mut stderr) = (exec.stdout.take().unwrap(), exec.stderr.take().unwrap());
    let mut text = [0; 3];
    feed.send(Piece::Out(b"one".into())).await.unwrap();
    stdout.read_exact(&mut text).await.unwrap();
    assert_eq!(&text, b"one");
    feed.send(Piece::Err(b"two".into())).await.unwrap();
    stderr.read_exact(&mut text).await.unwrap();
    assert_eq!(&text, b"two");
    // Its input ended at once, which does not stop it.
    eventually("the end of input", || server.count("eof logs") == 1).await;
    feed.send(Piece::Out(b"six".into())).await.unwrap();
    stdout.read_exact(&mut text).await.unwrap();
    drop(feed);
    assert_eq!(exec.wait().await, Ok(Exit::Code(0)));

    // A job that stops when its input ends.
    let mut exec = lease.exec("job", options(true)).await.unwrap();
    guarded_feed.send(Piece::Out(b"one".into())).await.unwrap();
    let mut stdout = exec.stdout.take().unwrap();
    stdout.read_exact(&mut text).await.unwrap();
    assert_eq!(server.count("eof job"), 0);
    drop(exec.stdin.take());
    assert_eq!(exec.wait().await, Ok(Exit::Code(143)));
    assert_eq!(server.count("eof job"), 1);
    // The command is gone, so nobody takes more output.
    eventually("the job to end", || {
        guarded_feed.try_send(Piece::Out(vec![])).is_ok()
    })
    .await;
    // Closing the channel ends it as well.
    let exec = lease.exec("job", options(true)).await.unwrap();
    let closed = server.count("close");
    drop(exec);
    eventually("the job to close", || server.count("close") > closed).await;
}

#[tokio::test]
async fn the_fixture_answers_sftp_requests_together_but_late() {
    let server = Server::start(Account::password("right")).await;
    let lab = Lab::new(options()).await;
    let lease = connected(&server, &lab).await;
    let files = files(&lease).await;
    assert_eq!((server.requests(), server.outstanding_max()), (0, 0));
    // The channel, the subsystem and the greeting.
    assert_eq!(server.round_trips(), [3]);
    let delay = Duration::from_millis(200);
    server.delay_sftp(delay);
    let started = Instant::now();
    let results = futures_util::future::join_all((0..20).map(|_| files.stat("/"))).await;
    assert!(results.iter().all(Result::is_ok));
    let elapsed = started.elapsed();
    assert!(elapsed >= delay && elapsed < delay * 5, "{elapsed:?}");
    assert_eq!((server.requests(), server.outstanding_max()), (20, 20));
    assert_eq!(server.round_trips(), [4]);
    files.stat("/").await.unwrap();
    assert_eq!((server.requests(), server.round_trips()), (21, vec![5]));
    assert_eq!(server.outstanding_max(), 20);
}

#[tokio::test]
async fn the_fixture_refuses_writes_or_cuts_after_some_bytes() {
    use russh_sftp::protocol::{FileAttributes, OpenFlags};
    let server = Server::start(Account::password("right")).await;
    let lab = Lab::new(options()).await;
    let lease = connected(&server, &lab).await;
    let session = files(&lease).await;
    let flags = OpenFlags::CREATE | OpenFlags::READ | OpenFlags::WRITE;
    let new = FileAttributes::empty();
    let file = session.open("/file", flags, new).await.unwrap().handle;
    server.fail_after_bytes(1000);
    session.write(&file, 0, vec![1; 600]).await.unwrap();
    let refused = session.write(&file, 600, vec![1; 600]).await;
    let refused = refused.err().unwrap().to_string();
    assert!(refused.contains("Failure"), "{refused}");
    // The session goes on, and reading is not limited.
    assert_eq!(session.read(&file, 0, 4096).await.unwrap().data, [1; 600]);

    server.fail_after_bytes(u64::MAX);
    server.cut_after_bytes(1000);
    session.write(&file, 0, vec![2; 600]).await.unwrap();
    assert!(lease.closed().borrow().is_none());
    // The request is lost with the connection, like its answer.
    let write = session.write(&file, 600, vec![2; 600]);
    let _ = tokio::time::timeout(Duration::from_millis(100), write).await;
    let mut closed = lease.closed();
    let gone = closed.wait_for(Option::is_some);
    let gone = tokio::time::timeout(Duration::from_secs(5), gone);
    gone.await.expect("not cut").unwrap();
    assert_eq!(std::fs::read(server.root().join("file")).unwrap(), [2; 600]);
    // Once only.
    let lease = connected(&server, &lab).await;
    let session = files(&lease).await;
    let file = session.open("/file", flags, FileAttributes::empty());
    let file = file.await.unwrap().handle;
    session.write(&file, 0, vec![3; 5000]).await.unwrap();
}

#[tokio::test]
async fn the_fixture_lists_in_pages_and_with_any_name() {
    let server = Server::start(Account::password("right")).await;
    let lab = Lab::new(options()).await;
    let lease = connected(&server, &lab).await;
    std::fs::create_dir(server.root().join("many")).unwrap();
    for n in 0..150 {
        std::fs::write(server.root().join("many").join(format!("{n}")), "").unwrap();
    }
    std::fs::create_dir(server.root().join("odd")).unwrap();
    let names: [&[u8]; 3] = [b"caf\xe9", b"a/b", b"line\nbreak"];
    for name in names {
        server.add_raw_name("/odd", name);
    }
    let session = files(&lease).await;
    let many = session.opendir("/many").await.unwrap().handle;
    for expected in [100, 50] {
        let page = session.readdir(&many).await.unwrap();
        assert_eq!(page.files.len(), expected);
    }
    assert!(session.readdir(&many).await.is_err());

    // As bytes, because this client would replace them.
    let mut stream = lease.sftp().await.unwrap();
    let mut call = async |packet: &[u8]| {
        let length = (packet.len() as u32).to_be_bytes();
        stream.input.write_all(&length).await.unwrap();
        stream.input.write_all(packet).await.unwrap();
        let length = stream.output.read_u32().await.unwrap() as usize;
        let mut reply = vec![0; length];
        stream.output.read_exact(&mut reply).await.unwrap();
        reply
    };
    call(&[1, 0, 0, 0, 3]).await;
    let handle = call(b"\x0b\0\0\0\x01\0\0\0\x04/odd").await;
    let read = [b"\x0c\0\0\0\x02", &handle[5..]].concat();
    let listed = call(&read).await;
    assert_eq!(listed[..9], [104, 0, 0, 0, 2, 0, 0, 0, 3]);
    let mut rest = &listed[9..];
    for name in names {
        for _ in 0..2 {
            assert_eq!(rest[..4], (name.len() as u32).to_be_bytes());
            assert_eq!(&rest[4..4 + name.len()], name);
            rest = &rest[4 + name.len()..];
        }
        assert_eq!(rest[..4], [0, 0, 0, 5]);
        rest = &rest[16..];
    }
    assert!(rest.is_empty());
    // Then the end of the list.
    assert_eq!(call(&read).await[..9], [101, 0, 0, 0, 2, 0, 0, 0, 1]);
}

#[tokio::test]
async fn the_fixture_knows_the_space() {
    let server = Server::start(Account::password("right")).await;
    let lab = Lab::new(options()).await;
    let lease = connected(&server, &lab).await;
    let session = files(&lease).await;
    let space = session.statvfs("/").await.unwrap();
    assert_eq!(space.fragment_size, SPACE[1]);
    assert_eq!((space.blocks, space.blocks_avail), (SPACE[2], SPACE[4]));
    assert!(session.statvfs("/missing").await.is_err());
}

#[cfg(unix)]
#[tokio::test]
async fn the_fixture_knows_links_modes_and_pipes() {
    use russh_sftp::protocol::{FileAttributes, OpenFlags};
    use std::os::unix::fs::{PermissionsExt, symlink};
    let server = Server::start(Account::password("right")).await;
    let lab = Lab::new(options()).await;
    let lease = connected(&server, &lab).await;
    let session = files(&lease).await;
    let root = server.root();
    std::fs::create_dir(root.join("dir")).unwrap();
    std::fs::write(root.join("dir/file"), "data").unwrap();
    symlink("dir", root.join("link")).unwrap();
    symlink("nowhere", root.join("broken")).unwrap();
    symlink("/", root.join("outside")).unwrap();
    let name = async |path: &str| {
        session
            .realpath(path)
            .await
            .map(|n| n.files[0].filename.clone())
    };
    assert_eq!(name("/link/file").await.unwrap(), "/dir/file");
    assert_eq!(name(".").await.unwrap(), "/");
    assert_eq!(name("/dir/new").await.unwrap(), "/dir/new");
    assert!(name("/outside").await.is_err());
    let link = session.readlink("/link").await.unwrap();
    assert_eq!(link.files[0].filename, "dir");
    assert!(session.readlink("/dir").await.is_err());

    let mode = |path: &str| {
        let data = std::fs::metadata(root.join(path)).unwrap();
        data.permissions().mode() & 0o7777
    };
    for (path, wanted) in [("/dir/file", 0o640), ("/dir", 0o750)] {
        let mut attrs = FileAttributes::empty();
        attrs.permissions = Some(wanted);
        session.setstat(path, attrs).await.unwrap();
        assert_eq!(mode(&path[1..]), wanted);
    }
    let missing = session.setstat("/missing", FileAttributes::empty());
    assert!(missing.await.is_err());

    // RENAME never replaces anything, not even a broken link.
    for taken in ["/link", "/broken", "/dir"] {
        assert!(session.rename("/dir/file", taken).await.is_err(), "{taken}");
    }
    session.rename("/dir/file", "/dir/moved").await.unwrap();
    assert!(session.rmdir("/dir").await.is_err());
    session.remove("/dir/moved").await.unwrap();
    session.remove("/link").await.unwrap();
    session.rmdir("/dir").await.unwrap();
    assert!(!root.join("dir").exists());

    let made = std::process::Command::new("mkfifo")
        .arg(root.join("pipe"))
        .status();
    assert!(made.unwrap().success());
    let kind = session.lstat("/pipe").await.unwrap().attrs;
    assert!(kind.file_type().is_other());
    assert_eq!(server.count("fifo"), 0);
    let open = session.open("/pipe", OpenFlags::READ, FileAttributes::empty());
    let open = tokio::time::timeout(Duration::from_millis(300), open).await;
    assert!(open.is_err());
    assert_eq!(server.count("fifo"), 1);
    // It takes the whole session along.
    let stat = tokio::time::timeout(Duration::from_millis(300), session.stat("/"));
    assert!(stat.await.is_err());
}

/// Sends back what it receives, on loopback.
async fn echo() -> (u16, tokio::task::JoinHandle<()>) {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let task = tokio::spawn(async move {
        while let Ok((mut socket, _)) = listener.accept().await {
            tokio::spawn(async move {
                let (mut read, mut write) = socket.split();
                let _ = tokio::io::copy(&mut read, &mut write).await;
            });
        }
    });
    (port, task)
}

#[tokio::test]
async fn direct_forwards_carry_data_and_explain_refusals() {
    let server = Server::start(Account::password("right")).await;
    let lab = Lab::new(options()).await;
    let lease = connected(&server, &lab).await;
    let origin: SocketAddr = "127.0.0.1:1".parse().unwrap();
    let (port, target) = echo().await;
    let mut stream = lease.direct_tcpip("127.0.0.1", port, origin).await.unwrap();
    // Larger than the window in both directions.
    let data = vec![5; 3 << 20];
    let mut back = vec![];
    let (mut read, mut write) = tokio::io::split(&mut stream);
    let (sent, received) = tokio::join!(
        async {
            write.write_all(&data).await?;
            write.shutdown().await
        },
        read.read_to_end(&mut back)
    );
    sent.unwrap();
    received.unwrap();
    assert!(back == data);
    target.abort();
    let _ = target.await;
    let refused = lease.direct_tcpip("127.0.0.1", port, origin).await.err();
    assert_eq!(refused, Some(SshError::TargetUnreachable));
    server.deny_forwards(true);
    let refused = lease.direct_tcpip("127.0.0.1", port, origin).await.err();
    assert_eq!(refused, Some(SshError::ForwardDenied));
    // Forwards are not counted as sessions.
    server.deny_forwards(false);
    let (port, _target) = echo().await;
    let mut streams = vec![];
    for _ in 0..20 {
        streams.push(lease.direct_tcpip("127.0.0.1", port, origin).await.unwrap());
    }
    assert_eq!(server.accepted(), 1);
}

#[tokio::test]
async fn forwards_say_when_their_channel_closes() {
    let server = Server::start(Account::password("right")).await;
    let lab = Lab::new(options()).await;
    let lease = connected(&server, &lab).await;
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let origin: SocketAddr = "127.0.0.1:1".parse().unwrap();
    let limit = Duration::from_secs(5);
    for lost in [false, true] {
        let (stream, target) = tokio::join!(
            lease.direct_tcpip("127.0.0.1", port, origin),
            listener.accept()
        );
        let (mut stream, (mut target, _)) = (stream.unwrap(), target.unwrap());
        let mut closed = std::pin::pin!(stream.closed());
        // The end of the output is not the end of the channel.
        target.write_all(b"last").await.unwrap();
        target.shutdown().await.unwrap();
        let mut output = vec![];
        stream.read_to_end(&mut output).await.unwrap();
        assert_eq!(output, b"last");
        let early = tokio::time::timeout(Duration::from_millis(100), closed.as_mut());
        assert!(early.await.is_err());
        if lost {
            server.drop_connections();
        } else {
            // Both directions have ended, so the server closes the channel.
            stream.shutdown().await.unwrap();
        }
        tokio::time::timeout(limit, closed).await.expect("open");
        assert!(stream.write_all(b"x").await.is_err());
    }
}

/// More than the pipe holds is waiting, nobody reads it, and the server closes.
#[tokio::test]
async fn an_unread_forward_still_says_that_its_channel_closed() {
    const OUTPUT: usize = 256 * 1024;
    let server = Server::start(Account::password("right")).await;
    let lab = Lab::new(options()).await;
    let lease = connected(&server, &lab).await;
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let origin: SocketAddr = "127.0.0.1:1".parse().unwrap();
    let limit = Duration::from_secs(10);
    let mut forward = lease.remote_forward(0).await.unwrap();
    for remote in [false, true] {
        let (stream, mut target) = if remote {
            let client = tokio::net::TcpStream::connect(("127.0.0.1", forward.port));
            let client = client.await.unwrap();
            (forward.incoming.recv().await.unwrap(), client)
        } else {
            let (stream, target) = tokio::join!(
                lease.direct_tcpip("127.0.0.1", port, origin),
                listener.accept()
            );
            (stream.unwrap(), target.unwrap().0)
        };
        let closed = stream.closed();
        let (mut read, mut write) = tokio::io::split(stream);
        // Uploads until the window is used up, and then waits.
        let upload = tokio::spawn(async move {
            let block = vec![5; 65536];
            while write.write_all(&block).await.is_ok() {}
        });
        target.write_all(&vec![6; OUTPUT]).await.unwrap();
        // It closes with unread input, which discards what the server has not
        // taken yet. Let that arrive here first.
        read.read_exact(&mut [0]).await.unwrap();
        tokio::time::sleep(Duration::from_millis(500)).await;
        drop(target);
        tokio::time::timeout(limit, closed).await.expect("open");
        let ended = tokio::time::timeout(limit, upload).await;
        ended.expect("the upload waits").unwrap();
        // The output is still delivered.
        let mut output = vec![];
        read.read_to_end(&mut output).await.unwrap();
        assert_eq!(output.len(), OUTPUT - 1);
    }
    let open = || lease.connection.closes.lock().unwrap().len();
    eventually("the channels to be forgotten", || open() == 0).await;
}

#[tokio::test]
async fn remote_forwards_deliver_until_dropped() {
    let server = Server::start(Account::password("right")).await;
    let lab = Lab::new(options()).await;
    let lease = connected(&server, &lab).await;
    let mut forward = lease.remote_forward(0).await.unwrap();
    let port = forward.port;
    // The listener cannot be shared or taken twice.
    let again = lease.remote_forward(port).await.err();
    assert_eq!(again, Some(SshError::ForwardDenied));
    for _ in 0..2 {
        let mut client = tokio::net::TcpStream::connect(("127.0.0.1", port))
            .await
            .unwrap();
        client.write_all(b"ping").await.unwrap();
        let mut stream = forward.incoming.recv().await.unwrap();
        let mut data = [0; 4];
        stream.read_exact(&mut data).await.unwrap();
        assert_eq!(&data, b"ping");
        stream.write_all(b"pong").await.unwrap();
        client.read_exact(&mut data).await.unwrap();
        assert_eq!(&data, b"pong");
        drop(stream);
        assert_eq!(client.read(&mut data).await.unwrap_or(0), 0);
    }
    drop(forward);
    let cancelled = format!("cancel {port}");
    eventually("the cancellation", || server.count(&cancelled) == 1).await;
    // The port is free again, now by number.
    let mut forward = lease.remote_forward(port).await.unwrap();
    assert_eq!(forward.port, port);
    server.deny_forwards(true);
    let denied = lease.remote_forward(0).await.err();
    assert_eq!(denied, Some(SshError::ForwardDenied));
    server.drop_connections();
    assert!(forward.incoming.recv().await.is_none());
}

async fn free_port() -> u16 {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await;
    listener.unwrap().local_addr().unwrap().port()
}

#[tokio::test]
async fn remote_forwards_can_be_abandoned_and_restarted_at_once() {
    let server = Server::start(Account::password("right")).await;
    let mut short = options();
    short.limits.channel_open = Duration::from_millis(800);
    let lab = Lab::new(short).await;
    let lease = connected(&server, &lab).await;
    let port = free_port().await;
    let (granted, cancelled) = (format!("forward {port}"), format!("cancel {port}"));

    // The caller is dropped after the server has granted it.
    server.delay_forwards(Duration::from_millis(300));
    let caller = lease.clone();
    let request = tokio::spawn(async move { caller.remote_forward(port).await.map(drop) });
    eventually("the forward", || server.count(&granted) == 1).await;
    request.abort();
    assert!(request.await.unwrap_err().is_cancelled());
    server.delay_forwards(Duration::ZERO);
    let forward = lease.remote_forward(port).await.unwrap();
    assert_eq!((server.count(&granted), server.count(&cancelled)), (2, 1));

    // Stopped and started again before the server confirms the end.
    drop(forward);
    let forward = lease.remote_forward(port).await.unwrap();
    assert_eq!((server.count(&granted), server.count(&cancelled)), (3, 2));
    drop(forward);
    eventually("the cancellation", || server.count(&cancelled) == 3).await;

    // The caller runs out of time, and the answer comes later.
    server.delay_forwards(Duration::from_millis(1200));
    let late = lease.remote_forward(port).await.err();
    assert_eq!(late, Some(SshError::Timeout));
    server.delay_forwards(Duration::ZERO);
    eventually("the late cancellation", || server.count(&cancelled) == 4).await;
    lease.remote_forward(port).await.unwrap();

    // Also when the server chooses the port.
    server.delay_forwards(Duration::from_millis(1200));
    let late = lease.remote_forward(0).await.err();
    assert_eq!(late, Some(SshError::Timeout));
    let cancels = || {
        server
            .log()
            .iter()
            .filter(|l| l.starts_with("cancel"))
            .count()
    };
    eventually("the last cancellation", || cancels() == 6).await;
    // One connection throughout.
    assert_eq!(server.accepted(), 1);
}

// Liveness

#[tokio::test]
async fn a_frozen_server_is_noticed_also_during_a_blocked_write() {
    for writing in [false, true] {
        let server = Server::start(Account::password("right")).await;
        let mut short = options();
        short.limits.keepalive = Duration::from_millis(300);
        let lab = Lab::new(short).await;
        let lease = connected(&server, &lab).await;
        let options = ExecOptions {
            stdin: true,
            stderr: StderrMode::Discard,
        };
        let mut exec = lease.exec("cat", options).await.unwrap();
        // An idle, healthy connection outlives the limit.
        tokio::time::sleep(Duration::from_millis(1200)).await;
        assert!(lease.closed().borrow().is_none());
        server.freeze();
        let mut stdin = exec.stdin.take().unwrap();
        let writer =
            tokio::spawn(
                async move { while writing && stdin.write_all(&[0; 65536]).await.is_ok() {} },
            );
        let mut closed = lease.closed();
        let limit = Duration::from_secs(5);
        let wait = tokio::time::timeout(limit, closed.wait_for(Option::is_some));
        wait.await.expect("the connection stays open").unwrap();
        tokio::time::timeout(limit, writer)
            .await
            .expect("the writer hangs")
            .unwrap();
        assert_eq!(exec.wait().await, Err(SshError::Closed));
    }
}

/// Sends `bytes` to every connection without waiting for its input.
async fn torrent(bytes: usize) -> (u16, tokio::task::JoinHandle<()>) {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let task = tokio::spawn(async move {
        while let Ok((mut socket, _)) = listener.accept().await {
            tokio::spawn(async move {
                let (mut read, mut write) = socket.split();
                let send = async {
                    let _ = write.write_all(&vec![4; bytes]).await;
                    let _ = write.shutdown().await;
                };
                let mut sink = tokio::io::sink();
                let _ = tokio::join!(send, tokio::io::copy(&mut read, &mut sink));
            });
        }
    });
    (port, task)
}

/// Sends and receives `bytes` on each of `count` forwarded connections at once.
async fn saturate(lease: &Lease, port: u16, count: usize, bytes: usize) -> Duration {
    let origin: SocketAddr = "127.0.0.1:1".parse().unwrap();
    let mut streams = vec![];
    for _ in 0..count {
        streams.push(lease.direct_tcpip("127.0.0.1", port, origin).await.unwrap());
    }
    let started = Instant::now();
    let transfers = streams.into_iter().map(|stream| {
        tokio::spawn(async move {
            let (mut read, mut write) = tokio::io::split(stream);
            let send = async {
                let block = vec![3; 65536];
                let mut left = bytes;
                while left > 0 {
                    let n = left.min(block.len());
                    write.write_all(&block[..n]).await?;
                    left -= n;
                }
                write.shutdown().await
            };
            let receive = async {
                let mut buffer = vec![0; 65536];
                let mut total = 0;
                loop {
                    match read.read(&mut buffer).await? {
                        0 => return Ok::<_, std::io::Error>(total),
                        n => total += n,
                    }
                }
            };
            let (sent, received) = tokio::join!(send, receive);
            sent.unwrap();
            assert_eq!(received.unwrap(), bytes);
        })
    });
    for transfer in futures_util::future::join_all(transfers).await {
        transfer.unwrap();
    }
    started.elapsed()
}

/// The socket buffers of both directions fill up within the first moments.
/// Before `socket.rs`, four of five runs ended with a lost connection.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn saturated_channels_do_not_stall_the_connection() {
    // Also with a server that does not read while it writes.
    for blocking in [false, true] {
        let server = Server::narrow(Account::password("right")).await;
        if blocking {
            server.block_on_writes();
        }
        let lab = Lab::new(options()).await;
        let lease = connected(&server, &lab).await;
        let (port, _target) = torrent(1 << 20).await;
        let work = saturate(&lease, port, 50, 1 << 20);
        let limit = Duration::from_secs(60);
        tokio::time::timeout(limit, work).await.expect("stalled");
        assert_eq!(server.accepted(), 1);
    }
}

/// Uploads on a forward whose output nobody reads, then uses another channel.
/// russh stops reading the connection when one channel holds too many messages.
async fn upload_unread(lease: &Lease) {
    // Answers every piece of input, after more than our own pipe holds.
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let _target = tokio::spawn(async move {
        let (mut socket, _) = listener.accept().await.unwrap();
        socket.write_all(&[1; 256 * 1024]).await.unwrap();
        let mut buffer = vec![0; 65536];
        while socket.read(&mut buffer).await.is_ok_and(|n| n > 0) {
            socket.write_all(b".").await.unwrap();
        }
    });
    let origin: SocketAddr = "127.0.0.1:1".parse().unwrap();
    let mut stream = lease.direct_tcpip("127.0.0.1", port, origin).await.unwrap();
    let block = vec![2; 1 << 20];
    for _ in 0..40 {
        let sent = tokio::time::timeout(Duration::from_secs(30), stream.write_all(&block));
        sent.await.expect("the upload stalls").unwrap();
    }
    let quick = tokio::time::timeout(Duration::from_secs(5), run(lease, "true"));
    assert_eq!(quick.await.expect("stalled"), Exit::Code(0));
}

#[tokio::test]
async fn an_unread_channel_that_uploads_does_not_hold_up_others() {
    let server = Server::start(Account::password("right")).await;
    server.on_exec(|_| Reply::default());
    let lab = Lab::new(options()).await;
    let lease = connected(&server, &lab).await;
    upload_unread(&lease).await;
    assert_eq!(server.accepted(), 1);
}

/// Prints numbers for a report.
async fn measure(lease: &Lease) {
    for (count, bytes) in [(1, 64 << 20), (50, 2 << 20)] {
        let (port, _target) = torrent(bytes).await;
        let took = saturate(lease, port, count, bytes).await;
        let total = (count * bytes) >> 20;
        let rate = total as f64 / took.as_secs_f64();
        println!("{count} channels: {rate:.0} MiB/s each way");
    }
}

/// Numbers for a report: `cargo test --release ssh::tests::throughput -- --ignored
/// --nocapture`.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "Measures, and proves nothing"]
async fn throughput() {
    let server = Server::start(Account::password("right")).await;
    let lab = Lab::new(options()).await;
    let lease = connected(&server, &lab).await;
    measure(&lease).await;
}

#[test]
fn reconnect_delays() {
    let mut terminal = Backoff::terminal();
    let seconds: Vec<_> = std::iter::from_fn(|| terminal.next())
        .map(|d| d.as_secs())
        .collect();
    assert_eq!(seconds, [1, 2, 5, 10, 20, 30]);
    assert_eq!(terminal.attempt(), 6);
    let mut tunnel = Backoff::tunnel();
    for expected in [1.0, 2.0, 4.0, 8.0, 15.0, 30.0, 30.0, 30.0] {
        let delay = tunnel.next().unwrap().as_secs_f64();
        assert!((expected * 0.8 - 0.01..=expected * 1.2 + 0.01).contains(&delay));
    }
    tunnel.lasted(Duration::from_secs(59));
    assert!(tunnel.next().unwrap() > Duration::from_secs(20));
    tunnel.lasted(Duration::from_secs(60));
    assert!(tunnel.next().unwrap() < Duration::from_secs(2));
}

// Secrets

#[tokio::test]
async fn remembered_passwords_survive_a_restart_and_stay_bound() {
    use crate::credentials;
    let server = Server::start(Account::password("right")).await;
    let lab = Lab::new(options()).await;
    let host = lab.trusted(&server).await;
    let wanted = target(&host);
    let mut turn = 0;
    let user = lab.answer(move |_| {
        turn += 1;
        Some(secret(if turn == 1 { "wrong" } else { "right" }, true))
    });
    let lease = lab.engine.connect(&wanted, ASK).await.unwrap();
    assert_eq!((lease.notice(), user.asked()), (None, 2));
    drop(user);
    // Saving the password does not make its own connection stale.
    lab.engine.connect(&wanted, ASK).await.unwrap();
    assert_eq!(server.accepted(), 1);
    let kind = SecretKind::Password;
    let endpoint = Endpoint::from(&host);
    let id = secrets::keyring_id(&lab.store, &lab.db(), &endpoint, kind).await;
    let first = id.unwrap();
    assert_eq!(credentials::get(&first).await.unwrap().as_str(), "right");
    assert!(lab.engine.status(&host.id).await.unwrap().saved_password);

    // Another run of the same catalog.
    let restarted = Engine::with_options(lab.store.clone(), &lab.db(), options());
    restarted
        .connect(&wanted, Interaction::Silent)
        .await
        .unwrap();
    // The same reference in another database reaches nothing.
    let elsewhere = tempfile::NamedTempFile::new().unwrap();
    let load = secrets::load(&lab.store, elsewhere.path(), &endpoint, kind).await;
    assert!(load.is_none());

    // A rejected one is replaced only on request.
    server.set_account(Account::password("changed"));
    let restarted = Engine::with_options(lab.store.clone(), &lab.db(), options());
    let prompts = restarted.prompts().clone();
    let asked = restarted.clone();
    let again = wanted.clone();
    let connecting = tokio::spawn(async move { asked.connect(&again, ASK).await.map(drop) });
    eventually("the question", || prompts.list().len() == 1).await;
    let prompt = prompts.list().remove(0);
    assert!(matches!(
        prompt.kind,
        PromptKind::Password { retry: true, .. }
    ));
    prompts
        .answer(&prompt.id, secret("changed", false))
        .unwrap();
    connecting.await.unwrap().unwrap();
    assert_eq!(credentials::get(&first).await.unwrap().as_str(), "right");
    restarted
        .remember_password(&host.id, owned("changed"))
        .await
        .unwrap();
    assert!(credentials::get(&first).await.is_err());

    // After a sign-in from the keyring, memory holds the same value. Rejected
    // once, it is not sent again.
    let restarted = Engine::with_options(lab.store.clone(), &lab.db(), options());
    let silent = Interaction::Silent;
    restarted.connect(&wanted, silent).await.unwrap();
    server.set_account(Account::password("again"));
    server.drop_connections();
    eventually("the connections to end", || server.live() == 0).await;
    let before = server.count("password no");
    let error = restarted.connect(&wanted, silent).await.err();
    assert_eq!(error, Some(SshError::AuthNeeded(vec![Need::Password])));
    assert_eq!(server.count("password no") - before, 1);

    let id = secrets::keyring_id(&lab.store, &lab.db(), &endpoint, kind).await;
    let second = id.unwrap();
    assert_ne!(first, second);

    // A new destination cannot reach it, and the next save deletes it.
    let mut draft = server.draft();
    draft.address = "localhost".into();
    let moved = lab
        .store
        .update_host(&host.id, draft.clone())
        .await
        .unwrap();
    let load = secrets::load(&lab.store, &lab.db(), &(&moved).into(), kind).await;
    assert!(load.is_none());
    assert!(credentials::get(&second).await.is_ok());
    let change = AuthChange::default();
    let saved = lab.engine.save_host(Some(&host.id), draft, change).await;
    assert!(!saved.unwrap().ssh.saved_password);
    assert!(credentials::get(&second).await.is_err());
}

#[tokio::test]
async fn forgetting_and_deleting_clear_memory_and_keyring() {
    use crate::credentials;
    let server = Server::start(Account::password("right")).await;
    let lab = Lab::new(options()).await;
    let host = lab.trusted(&server).await;
    let endpoint = Endpoint::from(&host);
    let kind = SecretKind::Password;
    let needed = SshError::AuthNeeded(vec![Need::Password]);
    for delete in [false, true] {
        lab.engine
            .remember_password(&host.id, owned("right"))
            .await
            .unwrap();
        let id = secrets::keyring_id(&lab.store, &lab.db(), &endpoint, kind).await;
        let id = id.unwrap();
        let wanted = target(&host);
        let silent = Interaction::Silent;
        let lease = lab.engine.connect(&wanted, silent).await.unwrap();
        if delete {
            lab.store.delete_host(&host.id).await.unwrap();
            lab.engine.host_removed(&host.id).await;
            assert!(lease.closed().borrow().is_some());
            assert!(lab.engine.inner.memory.get(&wanted, kind).is_none());
        } else {
            lab.engine.forget_secret(&host.id, kind).await.unwrap();
            assert_eq!(failure(&lab, &wanted, silent).await, needed);
        }
        assert!(credentials::get(&id).await.is_err());
        assert!(lab.store.retired_ssh_secrets().await.unwrap().is_empty());
    }
}

#[tokio::test]
async fn passphrases_are_remembered_with_their_key_and_retired_with_it() {
    let text = READABLE[1].1;
    let public = decode(text, Some(PASS)).unwrap().public_key().clone();
    let server = Server::start(Account::key(&public)).await;
    let lab = Lab::new(options()).await;
    lab.trust(&server).await;
    let change = AuthChange {
        key: Some(owned(text)),
        passphrase: Some(owned(PASS)),
        remember: true,
        ..Default::default()
    };
    let saved = lab.engine.save_host(None, server.draft(), change).await;
    let saved = saved.unwrap();
    assert!(saved.ssh.saved_passphrase && saved.notice.is_none());
    let restarted = Engine::with_options(lab.store.clone(), &lab.db(), options());
    let host = target(&saved.host);
    restarted.connect(&host, Interaction::Silent).await.unwrap();

    // Later, without attaching the key again. A wrong one is refused.
    let id = Some(saved.host.id.as_str());
    let passphrase = |value: &str| AuthChange {
        passphrase: Some(owned(value)),
        ..Default::default()
    };
    let wrong = lab
        .engine
        .save_host(id, server.draft(), passphrase("wrong"));
    let wrong = wrong.await.err().unwrap();
    assert_eq!(wrong.downcast_ref(), Some(&SshError::BadPassphrase));
    let right = lab.engine.save_host(id, server.draft(), passphrase(PASS));
    right.await.unwrap();

    let key = ed25519();
    server.set_account(Account::key(key.public_key()));
    let change = AuthChange {
        key: Some(pem(&key)),
        ..Default::default()
    };
    let saved = lab.engine.save_host(id, server.draft(), change).await;
    assert!(!saved.unwrap().ssh.saved_passphrase);
    let kind = SecretKind::Passphrase;
    assert!(lab.engine.inner.memory.get(&host, kind).is_none());
    assert!(lab.store.retired_ssh_secrets().await.unwrap().is_empty());
    lab.engine
        .connect(&host, Interaction::Silent)
        .await
        .unwrap();
}

#[tokio::test]
async fn a_failing_keyring_never_fails_the_connection() {
    use crate::credentials::REFUSED;
    let server = Server::start(Account::password(REFUSED)).await;
    let lab = Lab::new(options()).await;
    let host = lab.trusted(&server).await;
    let user = lab.answer(|_| Some(secret(REFUSED, true)));
    let lease = lab.engine.connect(&target(&host), ASK).await.unwrap();
    let notice = "Connected. Could not save the password in the system keyring.";
    assert_eq!(lease.notice(), Some(notice));
    assert_eq!(lease.notice(), None);
    drop((lease, user));
    let change = AuthChange {
        password: Some(owned(REFUSED)),
        remember: true,
        ..Default::default()
    };
    let saved = lab.engine.save_host(Some(&host.id), server.draft(), change);
    let saved = saved.await.unwrap();
    assert!(saved.notice.is_some() && !saved.ssh.saved_password);
    // It is still known for this run.
    let silent = Interaction::Silent;
    lab.engine.connect(&target(&host), silent).await.unwrap();
}

// Questions, routing and HTTP

#[tokio::test]
async fn answers_must_fit_their_question() {
    let broker = Broker::new(Duration::from_secs(10));
    let quick = Target {
        host_id: None,
        address: "::1".into(),
        port: 22,
        username: "tester".into(),
    };
    assert_eq!(quick.label(), "tester@[::1]:22");
    let ask = |kind: PromptKind| {
        let (broker, quick) = (broker.clone(), quick.clone());
        tokio::spawn(async move { broker.ask(&quick, Purpose::Files, kind).await })
    };
    let field = |label: &str| Field {
        label: label.into(),
        echo: true,
    };
    let mut generation = broker.subscribe();
    let first = ask(PromptKind::Interactive {
        title: String::new(),
        instructions: String::new(),
        fields: vec![field("a"), field("b")],
    });
    generation.changed().await.unwrap();
    let second = ask(PromptKind::Password {
        retry: false,
        can_remember: false,
    });
    generation.changed().await.unwrap();
    let listed = broker.list();
    let (fields, password) = (&listed[0].id, &listed[1].id);
    let values = |n: usize| Answer::Fields {
        values: (0..n).map(|_| "x".into()).collect(),
    };
    for (id, answer, error) in [
        ("missing", Answer::Trust, AnswerError::Unknown),
        (fields, values(1), AnswerError::Invalid),
        (fields, secret("x", false), AnswerError::WrongKind),
        (password, Answer::Trust, AnswerError::WrongKind),
        (
            password,
            secret(&"x".repeat(1025), false),
            AnswerError::Invalid,
        ),
        (password, secret("a\0b", false), AnswerError::Invalid),
    ] {
        assert_eq!(broker.answer(id, answer), Err(error));
    }
    assert_eq!(broker.list().len(), 2);
    broker.answer(fields, values(2)).unwrap();
    assert_eq!(broker.answer(fields, values(2)), Err(AnswerError::Unknown));
    assert!(matches!(first.await.unwrap(), Ok(Answer::Fields { .. })));
    let json = serde_json::to_value(&broker.list()[0]).unwrap();
    assert_eq!(json["kind"], "password");
    assert_eq!(json["canRemember"], false);
    assert_eq!(json["purpose"], "files");
    assert_eq!(json["hostId"], serde_json::Value::Null);
    assert_eq!(json["target"], "tester@[::1]:22");

    let many: Vec<_> = (0..40)
        .map(|_| {
            ask(PromptKind::Password {
                retry: false,
                can_remember: false,
            })
        })
        .collect();
    let mut refused = 0;
    let done = eventually("the limit", || {
        many.iter().filter(|t| t.is_finished()).count() == 9
    });
    done.await;
    assert_eq!(broker.list().len(), 32);
    broker.close();
    for asked in many.into_iter().chain([second]) {
        refused += usize::from(asked.await.unwrap().err() == Some(SshError::Cancelled));
    }
    assert_eq!(refused, 41);
    let late = ask(PromptKind::Password {
        retry: false,
        can_remember: false,
    });
    assert_eq!(late.await.unwrap().err(), Some(SshError::Cancelled));
}

#[tokio::test]
async fn vpn_questions_take_only_their_own_answers() {
    let broker = Broker::new(Duration::from_secs(10));
    let ask = |kind: PromptKind, timeout: Option<Duration>| {
        let broker = broker.clone();
        let subject = Subject {
            host_id: None,
            profile_id: Some("vpn-1".into()),
            target: "vpn.invalid:443".into(),
        };
        tokio::spawn(async move { broker.ask_about(subject, Purpose::Vpn, kind, timeout).await })
    };
    let certificate = |can_remember| PromptKind::Certificate {
        server: "vpn.invalid".into(),
        port: Some(443),
        fingerprint: "pin-sha256:synthetic".into(),
        reason: "The certificate issuer is unknown.",
        changed: true,
        can_remember,
    };
    let choice = || PromptKind::Choice {
        title: "Group".into(),
        choices: vec!["a".into(), "b".into()],
        can_remember: true,
    };
    let parse = |json: &str| serde_json::from_str::<Answer>(json).ok().unwrap();
    let listed = async || {
        eventually("the question", || broker.list().len() == 1).await;
        broker.list().remove(0)
    };

    let asked = ask(certificate(false), None);
    let prompt = listed().await;
    let json = serde_json::to_value(&prompt).unwrap();
    for (name, value) in [
        ("kind", serde_json::json!("certificate")),
        ("purpose", "vpn".into()),
        ("profileId", "vpn-1".into()),
        ("hostId", serde_json::Value::Null),
        ("target", "vpn.invalid:443".into()),
        ("changed", true.into()),
        ("canRemember", false.into()),
    ] {
        assert_eq!(json[name], value, "{name}");
    }
    for (answer, error) in [
        (Answer::Trust, AnswerError::Invalid),
        (secret("x", false), AnswerError::WrongKind),
        (
            parse(r#"{"type":"choice","index":0}"#),
            AnswerError::WrongKind,
        ),
    ] {
        assert_eq!(broker.answer(&prompt.id, answer), Err(error));
    }
    let once = parse(r#"{"type":"trust-once"}"#);
    broker.answer(&prompt.id, once).unwrap();
    assert!(matches!(asked.await.unwrap(), Ok(Answer::TrustOnce)));

    let asked = ask(certificate(true), None);
    let prompt = listed().await;
    broker.answer(&prompt.id, Answer::Trust).unwrap();
    assert!(matches!(asked.await.unwrap(), Ok(Answer::Trust)));

    let asked = ask(choice(), None);
    let prompt = listed().await;
    for (json, error) in [
        (r#"{"type":"choice","index":2}"#, AnswerError::Invalid),
        (r#"{"type":"trust-once"}"#, AnswerError::WrongKind),
    ] {
        assert_eq!(broker.answer(&prompt.id, parse(json)), Err(error));
    }
    let second = parse(r#"{"type":"choice","index":1,"remember":true}"#);
    broker.answer(&prompt.id, second).unwrap();
    assert!(matches!(
        asked.await.unwrap(),
        Ok(Answer::Choice {
            index: 1,
            remember: true
        })
    ));

    let late = ask(choice(), Some(Duration::from_millis(10)));
    assert_eq!(late.await.unwrap().err(), Some(AskError::Timeout));
    assert!(broker.list().is_empty());
}

#[tokio::test]
async fn questions_keep_their_exact_form() {
    let broker = Broker::new(Duration::from_secs(10));
    let quick = Target {
        host_id: None,
        address: "host.invalid".into(),
        port: 22,
        username: "tester".into(),
    };
    let password = || PromptKind::Password {
        retry: false,
        can_remember: true,
    };
    let head = |purpose: &str| {
        format!(
            r#"{{"id":"ID","hostId":null,"target":"tester@host.invalid:22","purpose":"{purpose}","#
        )
    };
    let flags = r#""retry":false,"canRemember":true,"expiresInMs":0}"#;
    let mut cases = vec![];
    for (purpose, name) in [
        (Purpose::Terminal, "terminal"),
        (Purpose::Files, "files"),
        (Purpose::Tunnel, "tunnel"),
        (Purpose::Docker, "docker"),
        (Purpose::Test, "test"),
        (Purpose::Vpn, "vpn"),
        (Purpose::Stats, "stats"),
    ] {
        let expected = format!(r#""kind":"password",{flags}"#);
        cases.push((purpose, name, password(), expected));
    }
    let field = Field {
        label: "Code:".into(),
        echo: false,
    };
    for (kind, expected) in [
        (
            PromptKind::HostKey {
                algorithm: "ssh-ed25519".into(),
                fingerprint: "SHA256:synthetic".into(),
                openssh: OpensshRecord::None,
            },
            r#""kind":"host-key","algorithm":"ssh-ed25519","fingerprint":"SHA256:synthetic","openssh":"none","expiresInMs":0}"#.to_owned(),
        ),
        (
            PromptKind::Passphrase {
                retry: false,
                can_remember: true,
            },
            format!(r#""kind":"passphrase",{flags}"#),
        ),
        (
            PromptKind::Interactive {
                title: "T".into(),
                instructions: "I".into(),
                fields: vec![field],
            },
            r#""kind":"interactive","title":"T","instructions":"I","fields":[{"label":"Code:","echo":false}],"expiresInMs":0}"#.to_owned(),
        ),
        (
            PromptKind::Certificate {
                server: "vpn.invalid".into(),
                port: Some(443),
                fingerprint: "F".into(),
                reason: "R",
                changed: false,
                can_remember: true,
            },
            r#""kind":"certificate","server":"vpn.invalid","port":443,"fingerprint":"F","reason":"R","changed":false,"canRemember":true,"expiresInMs":0}"#.to_owned(),
        ),
        (
            PromptKind::Choice {
                title: "Group".into(),
                choices: vec!["a".into()],
                can_remember: true,
            },
            r#""kind":"choice","title":"Group","choices":["a"],"canRemember":true,"expiresInMs":0}"#.to_owned(),
        ),
    ] {
        cases.push((Purpose::Terminal, "terminal", kind, expected));
    }
    for (purpose, name, kind, expected) in cases {
        let (asker, quick) = (broker.clone(), quick.clone());
        let asked = tokio::spawn(async move { asker.ask(&quick, purpose, kind).await });
        eventually("the question", || broker.list().len() == 1).await;
        let mut prompt = broker.list().remove(0);
        // The limit is the same for every purpose.
        assert!((1..=10_000).contains(&prompt.expires_in_ms), "{name}");
        let id = std::mem::replace(&mut prompt.id, "ID".into());
        prompt.expires_in_ms = 0;
        let json = serde_json::to_string(&prompt).unwrap();
        assert_eq!(json, head(name) + &expected);
        if purpose == Purpose::Stats {
            for wrong in ["x".repeat(1025), "a\0b".into()] {
                let answer = broker.answer(&id, secret(&wrong, false));
                assert_eq!(answer, Err(AnswerError::Invalid));
            }
        }
        broker.answer(&id, Answer::Cancel).unwrap();
        assert_eq!(asked.await.unwrap().err(), Some(SshError::Cancelled));
    }
}

#[test]
fn server_text_is_shown_plainly() {
    let shown = prompt::plain("\u{1b}[31mPass\u{202e}word\u{2066}:\r\n\0now");
    assert_eq!(shown, "[31mPassword:  now");
    assert_eq!(prompt::plain(&"x".repeat(9000)).len(), 512);
}

#[test]
fn errors_are_fixed_text_with_stable_codes() {
    let io = std::io::Error::new(std::io::ErrorKind::ConnectionReset, "secret detail");
    let error = SshError::from_russh(&russh::Error::IO(io));
    assert_eq!(error, SshError::Closed);
    assert_eq!(error.to_string(), "The SSH connection was lost.");
    let algorithms = russh::Error::NoCommonAlgo {
        kind: russh::AlgorithmKind::Key,
        ours: vec![],
        theirs: vec!["ssh-dss".into()],
    };
    let error = SshError::from_russh(&algorithms);
    assert_eq!((error.code(), error.retryable()), ("incompatible", false));
    // Consumers find it again inside anyhow.
    let wrapped = anyhow::Error::from(SshError::Refused);
    assert_eq!(wrapped.downcast_ref(), Some(&SshError::Refused));
}

#[test]
fn targets_are_validated() {
    let endpoint = |id: &str, address: &str, port, username: &str| Endpoint {
        id: id.into(),
        address: address.into(),
        port,
        username: username.into(),
    };
    for id in ["", "quick-1"] {
        let target = Target::saved(&endpoint(id, "one.invalid", 22, "a")).unwrap();
        assert_eq!(target.host_id, None);
    }
    let saved = Target::saved(&endpoint("id", "one.invalid", 22, "a")).unwrap();
    assert_eq!(saved.host_id.as_deref(), Some("id"));
    assert_eq!(saved.label(), "a@one.invalid:22");
    for bad in [
        endpoint("", "-oProxyCommand=x", 22, "a"),
        endpoint("", "one.invalid", 0, "a"),
        endpoint("", "one.invalid", 22, "a b"),
    ] {
        assert_eq!(Target::saved(&bad), Err(SshError::HostInvalid));
    }
}

#[tokio::test]
async fn routing_prefers_the_flag_then_the_host() {
    let server = Server::start(Account::default()).await;
    let lab = Lab::new(options()).await;
    let host = lab.trusted(&server).await;
    let (builtin, system) = (EngineChoice::Builtin, EngineChoice::System);
    let route = |engine: Engine, target: Target| async move { engine.route(&target).await };
    let saved = target(&host);
    let engine = lab.engine.clone();
    assert_eq!(route(engine.clone(), saved.clone()).await, Ok(builtin));
    engine
        .set_preferences(&host.id, AuthPreference::Agent, system)
        .await
        .unwrap();
    assert_eq!(route(engine.clone(), saved.clone()).await, Ok(system));
    assert_eq!(route(engine, server.target()).await, Ok(builtin));
    for flag in [builtin, system] {
        let options = Options {
            engine: Some(flag),
            ..options()
        };
        let engine = Engine::with_options(lab.store.clone(), &lab.db(), options);
        for target in [saved.clone(), server.target()] {
            assert_eq!(route(engine.clone(), target).await, Ok(flag));
        }
    }
}

struct Api<'a>(&'a Lab, http::Access);
impl Api<'_> {
    async fn call(&self, body: serde_json::Value) -> (u16, serde_json::Value) {
        self.raw(body.to_string().as_bytes()).await
    }
    async fn raw(&self, body: &[u8]) -> (u16, serde_json::Value) {
        let response = http::handle(&self.0.engine, self.1, body).await;
        let status = response.status().as_u16();
        let body = axum::body::to_bytes(response.into_body(), 1 << 20).await;
        (status, serde_json::from_slice(&body.unwrap()).unwrap())
    }
}

#[tokio::test]
async fn http_covers_questions_tests_and_settings_without_secrets() {
    use serde_json::json;
    const SECRET: &str = "synthetic-password";
    let server = Server::start(Account::password(SECRET)).await;
    let lab = Lab::new(options()).await;
    let host = lab.store.add_host(server.draft()).await.unwrap();
    let access = |terminals, docker| http::Access { terminals, docker };
    let list = json!({"action":"prompts"});
    assert_eq!(
        Api(&lab, access(false, false)).call(list.clone()).await.0,
        403
    );
    let api = Api(&lab, access(true, false));
    let test = json!({"action":"test","hostId":host.id,
        "expected":{"address":"127.0.0.1","port":server.port(),"username":USER}});
    assert_eq!(
        Api(&lab, access(false, true)).call(test.clone()).await.0,
        403
    );

    let user = async {
        let mut seen = vec![];
        while seen.len() < 2 {
            let (status, body) = api.call(list.clone()).await;
            assert_eq!(status, 200);
            let Some(prompt) = body["prompts"].get(0) else {
                tokio::time::sleep(Duration::from_millis(10)).await;
                continue;
            };
            assert_eq!(prompt["purpose"], "test");
            assert_eq!(prompt["hostId"], host.id.as_str());
            let kind = prompt["kind"].as_str().unwrap().to_owned();
            let answer = match kind.as_str() {
                "host-key" => {
                    assert_eq!(prompt["fingerprint"], server.fingerprint());
                    assert_eq!(prompt["openssh"], "none");
                    json!({"type":"trust"})
                }
                _ => json!({"type":"secret","value":SECRET,"remember":true}),
            };
            let send = |answer: &serde_json::Value| json!({"action":"answer","id":prompt["id"],"answer":answer});
            let wrong = api.call(send(&json!({"type":"fields","values":[]}))).await;
            assert_eq!(wrong.0, 400);
            assert_eq!(api.call(send(&answer)).await.0, 200);
            assert_eq!(api.call(send(&answer)).await.0, 409);
            seen.push(kind);
        }
        seen
    };
    let ((status, report), seen) = tokio::join!(api.call(test.clone()), user);
    assert_eq!(
        (status, seen),
        (200, vec!["host-key".into(), "password".into()])
    );
    assert_eq!(report["method"], "password");
    assert_eq!(report["reused"], false);
    assert!(report["elapsedMs"].is_u64());

    let (code, body) = api.call(json!({"action":"status","hostId":host.id})).await;
    assert_eq!(code, 200);
    assert_eq!(body["savedPassword"], true);
    assert_eq!(
        (&body["auth"], &body["sshEngine"]),
        (&json!("auto"), &json!("builtin"))
    );
    assert_eq!(body["hostKeys"][0]["fingerprint"], server.fingerprint());
    assert!(!body.to_string().contains(SECRET));
    let (code, body) = api
        .call(
            json!({"action":"preferences","hostId":host.id,"auth":"password","sshEngine":"system"}),
        )
        .await;
    assert_eq!((code, &body["sshEngine"]), (200, &json!("system")));
    let (code, body) = api
        .call(json!({"action":"forgetSecret","hostId":host.id,"kind":"password"}))
        .await;
    assert_eq!((code, &body["savedPassword"]), (200, &json!(false)));
    let remember =
        |password: &str| json!({"action":"rememberPassword","hostId":host.id,"password":password});
    assert_eq!(api.call(remember(SECRET)).await.1["savedPassword"], true);
    assert_eq!(api.call(remember("")).await.0, 400);
    assert_eq!(api.call(remember(crate::credentials::REFUSED)).await.0, 409);
    assert_eq!(
        api.call(json!({"action":"status","hostId":"missing"}))
            .await
            .0,
        404
    );

    server.rotate_host_key();
    let mut stale = test.clone();
    stale["expected"]["username"] = json!("other");
    let (code, body) = api.call(stale).await;
    assert_eq!((code, &body["code"]), (409, &json!("host-changed")));
    let (code, body) = api.call(test).await;
    assert_eq!((code, &body["code"]), (400, &json!("host-key-changed")));
    assert_eq!(body["hostKey"]["port"], server.port());
    assert_eq!(body["hostKey"]["source"], "store");
    assert_eq!(
        body["hostKey"]["offered"]["fingerprint"],
        server.fingerprint()
    );
    let old = body["hostKey"]["stored"][0]["fingerprint"].clone();
    let forget = |fingerprint: serde_json::Value| {
        json!({"action":"forgetHostKey","address":"127.0.0.1","port":server.port(),
            "fingerprint":fingerprint})
    };
    // The page must have shown the key that is removed.
    assert_eq!(api.call(forget(json!(server.fingerprint()))).await.0, 409);
    assert_eq!(api.call(forget(old)).await, (200, json!({"removed":1})));

    let leaky = format!(r#"{{"action":"rememberPassword","password":"{SECRET}","x":1}}"#);
    let (code, body) = api.raw(leaky.as_bytes()).await;
    assert_eq!(code, 400);
    assert!(!body.to_string().contains(SECRET));
    assert_eq!(api.raw(&[b' '; 16385]).await.0, 413);
}

#[tokio::test]
async fn http_does_not_forget_keys_of_a_known_hosts_file() {
    use serde_json::json;
    let server = Server::start(Account::password("right")).await;
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("known_hosts");
    let line = known_line(&server, &ed25519());
    std::fs::write(&file, &line).unwrap();
    let lab = Lab::new(Options {
        known_hosts: Some(file.clone()),
        ..options()
    })
    .await;
    // Also in the store, where it does not matter now.
    let host = lab.trusted(&server).await;
    let access = http::Access {
        terminals: true,
        docker: false,
    };
    let api = Api(&lab, access);
    let test = json!({"action":"test","hostId":host.id,
        "expected":{"address":"127.0.0.1","port":server.port(),"username":USER}});
    let (code, body) = api.call(test).await;
    assert_eq!((code, &body["code"]), (400, &json!("host-key-changed")));
    assert_eq!(body["hostKey"]["source"], "file");
    let forget = json!({"action":"forgetHostKey","address":"127.0.0.1",
        "port":server.port(),"fingerprint":server.fingerprint()});
    let (code, body) = api.call(forget).await;
    assert_eq!((code, &body["code"]), (409, &json!("host-key-file")));
    assert!(body["error"].as_str().unwrap().contains("--known-hosts"));
    let direct = lab.engine.forget_host_key("127.0.0.1", server.port()).await;
    let error = direct.unwrap_err();
    assert_eq!(error.downcast_ref(), Some(&SshError::HostKeyFile));
    assert_eq!(std::fs::read_to_string(&file).unwrap(), line);
    let stored = lab.store.host_keys("127.0.0.1", server.port()).await;
    assert_eq!(stored.unwrap().len(), 1);
}

/// Against a real, disposable OpenSSH server on loopback. Never a server that
/// anybody uses: set `RS_TERMIX_TEST_OPENSSH` to `PORT USER PASSWORD KEYFILE`.
/// It needs `MaxSessions 2` and `UsePAM yes`.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "Needs a disposable OpenSSH server"]
async fn openssh_server() {
    let setting = std::env::var("RS_TERMIX_TEST_OPENSSH").unwrap();
    let parts: Vec<&str> = setting.split(' ').collect();
    let [port, user, password, key] = parts[..] else {
        panic!("PORT USER PASSWORD KEYFILE");
    };
    let password: &'static str = password.to_owned().leak();
    let quick = Target {
        host_id: None,
        address: "127.0.0.1".into(),
        port: port.parse().unwrap(),
        username: user.into(),
    };
    let lab = Lab::new(options()).await;
    let user = lab.answer(agreeable(password));
    let report = lab.engine.test(&quick).await.unwrap();
    assert_eq!((report.method, user.asked()), ("password", 2));
    let lease = lab.engine.connect(&quick, ASK).await.unwrap();

    let options = ExecOptions {
        stdin: true,
        stderr: StderrMode::Pipe,
    };
    let mut exec = lease
        .exec("wc -c; echo oops >&2; exit 7", options)
        .await
        .unwrap();
    let mut stdin = exec.stdin.take().unwrap();
    stdin.write_all(&vec![0; 5 << 20]).await.unwrap();
    drop(stdin);
    let (mut out, mut err) = (String::new(), String::new());
    let (mut stdout, mut stderr) = (exec.stdout.take().unwrap(), exec.stderr.take().unwrap());
    stdout.read_to_string(&mut out).await.unwrap();
    stderr.read_to_string(&mut err).await.unwrap();
    assert_eq!((out.trim(), err.trim()), ("5242880", "oops"));
    assert_eq!(exec.wait().await, Ok(Exit::Code(7)));
    assert_eq!(
        run(&lease, "kill -TERM $$").await,
        Exit::Signal("TERM".into())
    );

    let request = ShellRequest {
        cols: 90,
        rows: 33,
        command: None,
    };
    let mut shell = lease.shell(request).await.unwrap();
    shell.control.resize(101, 37).await.unwrap();
    let input = b"stty size; exit 5\n".to_vec();
    shell.control.write(input).await.unwrap();
    let mut screen = vec![];
    while let Some(bytes) = shell.output.recv().await {
        screen.extend(bytes);
    }
    assert!(String::from_utf8_lossy(&screen).contains("37 101"));
    assert_eq!(shell.exit.await.unwrap(), Exit::Code(5));

    // Heavy traffic in both directions on the connection that everything here uses.
    measure(&lease).await;
    upload_unread(&lease).await;
    assert!(lease.closed().borrow().is_none());

    // More sessions than one connection gets.
    let mut running = vec![];
    for _ in 0..5 {
        running.push(lease.exec("sleep 30", options).await.unwrap());
    }
    drop(running);
    let stream = lease.sftp().await.unwrap();
    let stream = tokio::io::join(stream.output, stream.input);
    let files = russh_sftp::client::SftpSession::new(stream).await.unwrap();
    assert!(files.read_dir("/").await.unwrap().count() > 3);

    let (target, _echo) = echo().await;
    let origin: SocketAddr = "127.0.0.1:1".parse().unwrap();
    let mut stream = lease
        .direct_tcpip("127.0.0.1", target, origin)
        .await
        .unwrap();
    stream.write_all(b"ping").await.unwrap();
    let mut data = [0; 4];
    stream.read_exact(&mut data).await.unwrap();
    assert_eq!(&data, b"ping");
    let refused = lease.direct_tcpip("127.0.0.1", 1, origin).await.err();
    assert_eq!(refused, Some(SshError::TargetUnreachable));
    let mut forward = lease.remote_forward(0).await.unwrap();
    let mut client = tokio::net::TcpStream::connect(("127.0.0.1", forward.port))
        .await
        .unwrap();
    client.write_all(b"ping").await.unwrap();
    let mut stream = forward.incoming.recv().await.unwrap();
    stream.read_exact(&mut data).await.unwrap();
    assert_eq!(&data, b"ping");
    drop(user);

    let lab = Lab::new(Options {
        identity: Some(key.into()),
        ..super::testing::options()
    })
    .await;
    let _user = lab.answer(only_keys);
    let report = lab.engine.test(&quick).await.unwrap();
    assert_eq!(report.method, "key");
}
