//! The requests and answers for NetworkManager, without one. What `nm.rs` makes of a second
//! question is tested there.
use super::*;
use crate::{
    network::vpn::{Need, vault},
    ssh::{Broker, Interaction, Prompt, Purpose, Secret},
};
use rs_termix_core::NetworkProfile;
use std::sync::{
    Arc, Mutex,
    atomic::{AtomicBool, AtomicUsize, Ordering::SeqCst},
};
use tokio::sync::watch;

/// Planted in every secret.
const MARK: &str = "planted";
const CA: &str = "-----BEGIN CERTIFICATE-----\nBwcHBwcHBwcHBwcH\n-----END CERTIFICATE-----\n";
const PLAIN: &[u8] = include_bytes!("../../../../ssh/testdata/pkcs8_rsa");
const ENCRYPTED: &[u8] = include_bytes!("../../../../ssh/testdata/pkcs8_rsa_encrypted");
const PASSPHRASE: &str = "synthetic";
const PKCS12: &[u8] = &[0x30, 3, 2, 1, 3];
/// Keys that plugin 1.10 does not know.
const NEW: [&str; 2] = ["data-ciphers-fallback", "x-dynamic-challenge"];

type Answers = HashMap<String, Zeroizing<String>>;
/// What the synthetic NetworkManager saw.
#[derive(Default)]
struct Seen {
    data: HashMap<String, String>,
    answers: Vec<Result<Answers, VpnError>>,
    has_code: bool,
    unchecked: bool,
}
type MakeFiles = fn(&Path, &Bundle) -> Result<Files, VpnError>;
struct Fake {
    /// Keys that the plugin does not know.
    unknown: Vec<&'static str>,
    /// The hints of each request for secrets.
    asks: Vec<Vec<&'static str>>,
    fails: Option<VpnError>,
    /// Never comes up.
    hangs: bool,
    resolves: bool,
    /// Instead of files in a test folder.
    files: Option<MakeFiles>,
    folder: tempfile::TempDir,
    seen: Mutex<Seen>,
    kept: Arc<AtomicBool>,
    activations: AtomicUsize,
    stopped: Arc<AtomicBool>,
}
impl Default for Fake {
    fn default() -> Self {
        Self {
            unknown: vec![],
            asks: vec![vec![]],
            fails: None,
            hangs: false,
            resolves: true,
            files: None,
            folder: tempfile::tempdir().unwrap(),
            seen: Mutex::default(),
            kept: Arc::default(),
            activations: AtomicUsize::new(0),
            stopped: Arc::default(),
        }
    }
}
impl Fake {
    fn asking(hints: &[&[&'static str]]) -> Self {
        let mut fake = Self::default();
        fake.asks.extend(hints.iter().map(|h| h.to_vec()));
        fake
    }
    fn data(&self, key: &str) -> Option<String> {
        self.seen.lock().unwrap().data.get(key).cloned()
    }
    /// The secret that was given with this request.
    fn given(&self, request: usize, key: &str) -> Option<String> {
        let seen = self.seen.lock().unwrap();
        let answers = seen.answers.get(request)?.as_ref().ok()?;
        answers.get(key).map(|v| v.to_string())
    }
}
/// Sets the flag while the files exist.
struct Keep(Arc<AtomicBool>);
impl Drop for Keep {
    fn drop(&mut self) {
        self.0.store(false, SeqCst);
    }
}
impl System for Fake {
    async fn available(&self) -> Result<(), VpnError> {
        Ok(())
    }
    async fn resolve(&self, _: &[Remote]) -> Result<(), VpnError> {
        self.resolves.then_some(()).ok_or(VpnError::Dns)
    }
    fn supports(&self, key: &str) -> bool {
        !self.unknown.contains(&key)
    }
    fn files(&self, db: &Path, material: &Bundle) -> Result<Files, VpnError> {
        if let Some(files) = self.files {
            return files(db, material);
        }
        let mut paths = BTreeMap::new();
        for kind in Material::ALL {
            if material.contains(kind) {
                paths.insert(kind, self.folder.path().join(kind.name()));
            }
        }
        self.kept.store(true, SeqCst);
        Ok(Files {
            paths,
            keep: Box::new(Keep(self.kept.clone())),
        })
    }
    async fn activate(
        &self,
        request: nm::Request,
        mut secrets: Box<dyn nm::Secrets>,
        _ask: Asker,
        stage: &StageSender,
    ) -> Result<Box<dyn Tunnel>, VpnError> {
        self.activations.fetch_add(1, SeqCst);
        assert_eq!(request.service, SERVICE);
        // The files are there before NetworkManager hears of them.
        assert!(self.files.is_some() || self.kept.load(SeqCst));
        for key in ["password", "cert-pass", RESPONSE] {
            assert!(!request.data.contains_key(key));
        }
        assert!(!format!("{:?}", request.data).contains(MARK));
        {
            let mut seen = self.seen.lock().unwrap();
            seen.data = request.data;
            seen.unchecked = secrets.unchecked_passphrase();
        }
        stage.send_replace(Stage::Configuring);
        for hints in &self.asks {
            let hints: Vec<String> = hints.iter().map(|h| h.to_string()).collect();
            let answer = secrets.answer(&hints).await;
            let error = answer.as_ref().err().cloned();
            self.seen.lock().unwrap().answers.push(answer);
            if let Some(error) = error {
                return Err(error);
            }
        }
        self.seen.lock().unwrap().has_code = secrets.has_code();
        if self.hangs {
            std::future::pending::<()>().await;
        }
        if let Some(error) = &self.fails {
            return Err(error.clone());
        }
        Ok(Box::new(Up {
            kept: self.kept.clone(),
            real: self.files.is_some(),
            stopped: self.stopped.clone(),
        }))
    }
}
struct Up {
    kept: Arc<AtomicBool>,
    real: bool,
    stopped: Arc<AtomicBool>,
}
impl Tunnel for Up {
    fn info(&self) -> TunnelInfo {
        TunnelInfo {
            server: "vpn.example.invalid".into(),
            ..TunnelInfo::default()
        }
    }
    fn next(&mut self) -> BoxFuture<'_, TunnelEvent> {
        Box::pin(async { TunnelEvent::Interrupted })
    }
    fn traffic(&self) -> Option<(u64, u64)> {
        Some((1, 2))
    }
    fn stop(self: Box<Self>, _: bool) -> BoxFuture<'static, Result<(), VpnError>> {
        Box::pin(async move {
            // The client may read its files until it has ended.
            assert!(self.real || self.kept.load(SeqCst));
            self.stopped.store(true, SeqCst);
            Err(VpnError::Cleanup)
        })
    }
    fn session(&self) -> Option<Session> {
        None
    }
}

/// One attempt, and the user behind it.
struct Test {
    attempt: Attempt,
    broker: Broker,
    stages: watch::Receiver<Stage>,
    _folder: tempfile::TempDir,
}
fn spec(needs: &[&str], change: serde_json::Value) -> serde_json::Value {
    let mut spec = serde_json::json!({
        "remotes": [{"host": "127.0.0.1", "port": 1194, "proto": "udp"}],
        "needs": needs, "password": true, "routing": "all",
        "options": {"remote-cert-tls": "server"},
    });
    for (name, value) in change.as_object().unwrap() {
        spec[name] = value.clone();
    }
    spec
}
async fn test(spec: serde_json::Value, material: &[(Material, &[u8])], silent: bool) -> Test {
    let folder = tempfile::tempdir().unwrap();
    let db: Arc<Path> = folder.path().join("test.db").into();
    let profile: NetworkProfile = {
        let spec = serde_json::from_value(serde_json::json!({
            "name": "Office", "kind": "openvpn", "username": "alice", "openvpn": spec,
        }));
        NetworkProfile {
            id: "1".into(),
            revision: "1".into(),
            spec: spec.unwrap(),
        }
    };
    let mut bundle = Bundle::new();
    for (kind, data) in material {
        bundle.insert(*kind, data).unwrap();
    }
    let broker = Broker::new(Duration::from_secs(20));
    let interaction = if silent {
        Interaction::Silent
    } else {
        Interaction::Ask(Purpose::Vpn)
    };
    let (stage, stages) = watch::channel(Stage::Off);
    let attempt = Attempt {
        login: vault::Login {
            db,
            password: Some(Password("planted-pw".into())),
            passphrase: None,
            pins: BTreeMap::new(),
        },
        profile,
        material: Some(bundle),
        trusted_once: vec![],
        session: None,
        ask: Asker::new(broker.clone(), "1".into(), "Office".into(), interaction),
        stage,
    };
    Test {
        attempt,
        broker,
        stages,
        _folder: folder,
    }
}
const TLS: &[(Material, &[u8])] = &[
    (Material::Ca, CA.as_bytes()),
    (Material::Cert, CA.as_bytes()),
    (Material::Key, PLAIN),
];
const NAMES: &[&str] = &["ca", "cert", "key"];
async fn password() -> Test {
    let spec = spec(&["ca"], serde_json::json!({}));
    test(spec, &TLS[..1], false).await
}

/// Answers the questions in order. Returns them with the result.
async fn run(
    test: Test,
    fake: &Fake,
    answers: Vec<Answer>,
) -> (Result<Box<dyn Tunnel>, VpnError>, Vec<Prompt>) {
    let Test {
        attempt,
        broker,
        mut stages,
        _folder,
    } = test;
    let user = async {
        let mut asked = vec![];
        for answer in answers {
            let prompt = loop {
                match broker.list().pop() {
                    Some(prompt) => break prompt,
                    None => tokio::time::sleep(Duration::from_millis(5)).await,
                }
            };
            broker.answer(&prompt.id, answer).unwrap();
            asked.push(prompt);
        }
        asked
    };
    let both = async { tokio::join!(connect_on(fake, attempt), user) };
    let out = timeout(Duration::from_secs(30), both).await.unwrap();
    // Nobody keeps a clone of the stage, or the supervisor would wait for it.
    assert!(stages.changed().await.is_ok() && stages.changed().await.is_err());
    if let Err(error) = &out.0 {
        assert!(!format!("{error:?} {error}").contains(MARK));
    }
    out
}
fn typed(value: &str) -> Answer {
    Answer::Secret {
        value: Secret::from(value),
        remember: false,
    }
}
fn field(value: &str) -> Answer {
    Answer::Fields {
        values: vec![Secret::from(value)],
    }
}

#[tokio::test]
async fn the_type_of_connection_follows_certificate_and_password() {
    let p12: &[(Material, &[u8])] = &[(Material::Pkcs12, PKCS12)];
    for (needs, material, password, expected, secret) in [
        (&["ca"][..], &TLS[..1], true, "password", "planted-pw"),
        (NAMES, TLS, true, "password-tls", "planted-pw"),
        (NAMES, TLS, false, "tls", ""),
        (&["pkcs12"], p12, false, "tls", ""),
    ] {
        let fake = Fake::default();
        let spec = spec(needs, serde_json::json!({ "password": password }));
        let mut test = test(spec, material, false).await;
        // More than the profile needs is not written.
        let bundle = test.attempt.material.as_mut().unwrap();
        bundle
            .insert(
                Material::Crl,
                CA.replace("CERTIFICATE", "X509 CRL").as_bytes(),
            )
            .unwrap();
        test.attempt.login.passphrase =
            (needs == ["pkcs12"]).then(|| Password("planted-key".into()));
        let tunnel = run(test, &fake, vec![]).await.0.ok().unwrap();
        assert_eq!(fake.data("connection-type").as_deref(), Some(expected));
        assert_eq!(fake.data("crl-verify-file"), None);
        assert_eq!(fake.data("username").is_some(), password);
        assert_eq!(fake.data("password-flags").is_some(), password);
        assert_eq!(fake.given(0, "password").unwrap_or_default(), secret);
        let p12 = needs == ["pkcs12"];
        assert_eq!(fake.given(0, "cert-pass").is_some(), p12);
        // Only the client can check the passphrase of such a file.
        assert_eq!(fake.seen.lock().unwrap().unchecked, p12);
        assert!(!fake.seen.lock().unwrap().has_code);

        // Everything else is the tunnel's own, and the files stay until it has ended.
        let mut tunnel = tunnel;
        assert_eq!(tunnel.info().server, "vpn.example.invalid");
        assert_eq!(tunnel.traffic(), Some((1, 2)));
        assert!(matches!(tunnel.next().await, TunnelEvent::Interrupted));
        assert!(fake.kept.load(SeqCst));
        assert_eq!(tunnel.stop(false).await, Err(VpnError::Cleanup));
        assert!(fake.stopped.load(SeqCst) && !fake.kept.load(SeqCst));
    }
}

#[tokio::test]
async fn an_old_plugin_is_found_before_anything_starts() {
    let options = serde_json::json!({"options": {
        "remote-cert-tls": "server", "cipher": "AES-256-CBC",
        "data-ciphers-fallback": "AES-256-CBC",
    }});
    // Left out, because only very old servers need it.
    let fake = Fake {
        unknown: NEW.to_vec(),
        ..Fake::default()
    };
    let old = test(spec(&["ca"], options.clone()), &TLS[..1], false).await;
    run(old, &fake, vec![]).await.0.ok().unwrap();
    assert_eq!(fake.data("cipher").as_deref(), Some("AES-256-CBC"));
    assert_eq!(fake.data("data-ciphers-fallback"), None);
    assert_eq!(fake.data("challenge-response-flags"), None);

    let fake = Fake::default();
    let new = test(spec(&["ca"], options.clone()), &TLS[..1], false).await;
    run(new, &fake, vec![]).await.0.ok().unwrap();
    assert!(fake.data("data-ciphers-fallback").is_some());
    assert_eq!(fake.data("challenge-response-flags").as_deref(), Some("2"));

    // Any other one ends the attempt, without a question or a file.
    let fake = Fake {
        unknown: vec!["remote-cert-tls"],
        ..Fake::default()
    };
    let mut old = test(spec(&["ca"], options), &TLS[..1], false).await;
    old.attempt.login.password = None;
    let (result, asked) = run(old, &fake, vec![]).await;
    assert_eq!(result.err(), Some(VpnError::PluginOutdated));
    assert!(asked.is_empty() && fake.activations.load(SeqCst) == 0);
}

#[tokio::test]
async fn a_static_code_is_asked_first_and_sent_in_the_servers_format() {
    for (concat, expected) in [
        (false, "SCRV1:cGxhbnRlZC1wdw==:MTIzNDU2"),
        (true, "planted-pw123456"),
    ] {
        let fake = Fake::default();
        let challenge = serde_json::json!({
            "challenge": {"text": "Your\u{202e} code?", "echo": true, "concat": concat}
        });
        let ask = test(spec(&["ca"], challenge), &TLS[..1], false).await;
        // An empty answer cannot be sent.
        let answers = vec![field(""), field("123456")];
        let (result, asked) = run(ask, &fake, answers).await;
        result.ok().unwrap();
        assert_eq!(fake.given(0, "password").as_deref(), Some(expected));
        assert!(fake.seen.lock().unwrap().has_code);
        assert_eq!(asked.len(), 2);
        let PromptKind::Interactive {
            instructions,
            fields,
            ..
        } = &asked[1].kind
        else {
            panic!("another question");
        };
        assert_eq!(instructions, "Your code?");
        assert!(fields[0].echo);
    }
}

#[tokio::test]
async fn a_dynamic_code_is_asked_during_the_activation() {
    const HINTS: &[&str] = &[
        "x-dynamic-challenge-echo:challenge-response",
        "x-vpn-message:Enter the\u{202e} code we sent",
    ];
    let fake = Fake::asking(&[HINTS]);
    let ask = password().await;
    let answers = ask.attempt.ask.answers.clone();
    let (result, asked) = run(ask, &fake, vec![field("123456")]).await;
    result.ok().unwrap();
    assert_eq!(fake.given(0, "password").as_deref(), Some("planted-pw"));
    assert_eq!(fake.given(1, RESPONSE).as_deref(), Some("123456"));
    assert_eq!(fake.given(1, "password"), None);
    // A later refusal is then blamed on the code, and the saved password stays.
    assert!(fake.seen.lock().unwrap().has_code);
    {
        let answers = answers.lock().unwrap();
        assert!(answers.code && !answers.refused);
    }
    // NetworkManager waits for 120 s, whether or not a window is open.
    assert!((100_000..=110_000).contains(&asked[0].expires_in_ms));
    let PromptKind::Interactive {
        instructions,
        fields,
        ..
    } = &asked[0].kind
    else {
        panic!("another question");
    };
    assert_eq!(instructions, "Enter the code we sent");
    assert!(fields[0].echo);

    // A silent attempt asks nothing, and an answer can be refused by the user.
    let hidden: &[&str] = &["x-dynamic-challenge:challenge-response"];
    let silent = test(spec(&["ca"], serde_json::json!({})), &TLS[..1], true).await;
    let (result, _) = run(silent, &Fake::asking(&[hidden]), vec![]).await;
    assert_eq!(result.err(), Some(VpnError::NeedsSignIn(Need::Code)));
    let fake = Fake::asking(&[hidden]);
    let (result, asked) = run(password().await, &fake, vec![Answer::Cancel]).await;
    assert_eq!(result.err(), Some(VpnError::Cancelled));
    assert!(matches!(&asked[0].kind, PromptKind::Interactive { fields, .. } if !fields[0].echo));
    assert!(!fake.kept.load(SeqCst));

    // The first plugin asks for the password again. We have none left to repeat, and
    // `nm.rs` tells a question of the server from a refusal.
    let fake = Fake::asking(&[&["password", "x-vpn-message:Enter the code"]]);
    run(password().await, &fake, vec![]).await.0.ok().unwrap();
    assert_eq!(fake.given(1, "password"), None);
}

/// Linux and the broker path decide this in one place.
#[tokio::test]
async fn random_host_names_are_not_looked_up_beforehand() {
    for (options, expected) in [
        (serde_json::json!({"remote-cert-tls": "server"}), true),
        (
            serde_json::json!({"remote-cert-tls": "server", "remote-random-hostname": "yes"}),
            false,
        ),
    ] {
        let spec = spec(&["ca"], serde_json::json!({ "options": options }));
        let test = test(spec, &TLS[..1], false).await;
        let ready = Ready::check(&test.attempt).await.ok().unwrap();
        assert_eq!(ready.names_to_resolve().is_some(), expected);
    }
}

#[tokio::test]
async fn an_empty_dynamic_code_is_asked_again_and_is_not_a_refusal() {
    const HINTS: &[&str] = &["x-dynamic-challenge:challenge-response"];
    let fake = Fake::asking(&[HINTS]);
    let answers = vec![field(""), field("1\n2"), field("123456")];
    let (result, asked) = run(password().await, &fake, answers).await;
    result.ok().unwrap();
    assert_eq!(asked.len(), 3);
    // All within the one time limit of NetworkManager.
    assert!(asked[2].expires_in_ms <= asked[0].expires_in_ms);
    assert_eq!(fake.given(1, RESPONSE).as_deref(), Some("123456"));
}

#[tokio::test]
async fn what_is_missing_is_asked_before_the_activation() {
    let fake = Fake::default();
    let spec = spec(NAMES, serde_json::json!({}));
    let encrypted = [TLS[0], TLS[1], (Material::Key, ENCRYPTED)];
    let mut ask = test(spec.clone(), &encrypted, false).await;
    ask.attempt.login.password = None;
    ask.attempt.profile.spec.username.clear();
    let answers = vec![field("bob"), typed("planted-new"), typed(PASSPHRASE)];
    let (result, asked) = run(ask, &fake, answers).await;
    result.ok().unwrap();
    assert!(matches!(
        asked[1].kind,
        PromptKind::Password { retry: false, .. }
    ));
    assert!(matches!(asked[2].kind, PromptKind::Passphrase { .. }));
    assert_eq!(fake.data("username").as_deref(), Some("bob"));
    assert_eq!(fake.given(0, "password").as_deref(), Some("planted-new"));
    assert_eq!(fake.given(0, "cert-pass").as_deref(), Some(PASSPHRASE));
    assert!(!fake.seen.lock().unwrap().unchecked);

    // Wrong: nothing is started.
    let fake = Fake::default();
    let ask = test(spec.clone(), &encrypted, false).await;
    let (result, _) = run(ask, &fake, vec![typed("planted-wrong")]).await;
    assert_eq!(result.err(), Some(VpnError::PassphraseWrong));
    assert_eq!(fake.activations.load(SeqCst), 0);

    // A PKCS#12 file may have no passphrase, but the plugin insists on one.
    let fake = Fake::default();
    let p12 = super::tests::spec(&["pkcs12"], serde_json::json!({}));
    let ask = test(p12, &[(Material::Pkcs12, PKCS12)], false).await;
    run(ask, &fake, vec![typed("")]).await.0.ok().unwrap();
    assert_eq!(fake.given(0, "cert-pass").as_deref(), Some("-"));

    // Too long for the client: not `rejected`, which would accuse the password.
    let mut long = password().await;
    long.attempt.login.password = Some(Password(MARK.repeat(40)));
    let (result, _) = run(long, &fake, vec![]).await;
    assert_eq!(result.err(), Some(VpnError::Internal));

    for (need, password) in [(Need::Password, None), (Need::Passphrase, Some("x"))] {
        let mut silent = test(spec.clone(), &encrypted, true).await;
        silent.attempt.login.password = password.map(|p| Password(p.into()));
        let (result, _) = run(silent, &Fake::default(), vec![]).await;
        assert_eq!(result.err(), Some(VpnError::NeedsSignIn(need)));
    }
}

#[tokio::test]
async fn failures_leave_nothing_behind() {
    let fake = Fake {
        fails: Some(VpnError::Timeout),
        ..Fake::default()
    };
    let (result, _) = run(password().await, &fake, vec![]).await;
    assert_eq!(result.err(), Some(VpnError::Timeout));
    assert!(!fake.kept.load(SeqCst));

    let fake = Fake {
        resolves: false,
        ..Fake::default()
    };
    let (result, _) = run(password().await, &fake, vec![]).await;
    assert_eq!(result.err(), Some(VpnError::Dns));
    assert_eq!(fake.activations.load(SeqCst), 0);
    // The name in the file is only the end of the real ones.
    let random = serde_json::json!({"options": {
        "remote-cert-tls": "server", "remote-random-hostname": "yes",
    }});
    let random = test(spec(&["ca"], random), &TLS[..1], false).await;
    run(random, &fake, vec![]).await.0.ok().unwrap();

    // The system's policy does not allow the label of a key file.
    let fake = Fake {
        files: Some(|_, _| Err(VpnError::KeyAccess)),
        ..Fake::default()
    };
    let (result, _) = run(password().await, &fake, vec![]).await;
    assert_eq!(result.err(), Some(VpnError::KeyAccess));
    assert_eq!(fake.activations.load(SeqCst), 0);

    // Dropped while it waits for NetworkManager.
    let fake = Fake {
        hangs: true,
        ..Fake::default()
    };
    let Test {
        attempt,
        mut stages,
        _folder,
        ..
    } = password().await;
    let up = connect_on(&fake, attempt);
    assert!(timeout(Duration::from_millis(500), up).await.is_err());
    assert_eq!(fake.activations.load(SeqCst), 1);
    assert!(!fake.kept.load(SeqCst));
    stages.borrow_and_update();
    assert!(stages.changed().await.is_err());
}

/// Through the entry point of the supervisor. All of these end before NetworkManager.
#[tokio::test]
async fn a_profile_that_cannot_work_starts_nothing() {
    use crate::network::vpn::VpnBackend;
    let tls = || spec(NAMES, serde_json::json!({}));
    let missing = test(tls(), &TLS[..2], false).await;
    let mut none = test(tls(), &[], false).await;
    none.attempt.material = None;
    let encrypted = [TLS[0], TLS[1], (Material::Key, ENCRYPTED)];
    let mut wrong = test(tls(), &encrypted, false).await;
    wrong.attempt.login.passphrase = Some(Password("planted-wrong".into()));
    let mut invalid = test(tls(), TLS, false).await;
    let changed = invalid.attempt.profile.spec.openvpn.as_mut().unwrap();
    changed.remotes[0].host = "x\nplugin y".into();
    for (test, expected) in [
        (missing, VpnError::MaterialMissing),
        (none, VpnError::MaterialMissing),
        (wrong, VpnError::PassphraseWrong),
        (invalid, VpnError::ProfileChanged),
    ] {
        let result = OpenVpn.connect(test.attempt).await;
        assert_eq!(result.err(), Some(expected));
        assert_eq!(*test.stages.borrow(), Stage::Off);
    }
}

#[tokio::test]
async fn one_name_with_an_address_is_enough() {
    let remote = |host: &str| Remote {
        host: host.into(),
        port: 1194,
        proto: rs_termix_core::openvpn::Proto::Udp,
    };
    // Not even asked of a name server: too long for a name, and an address.
    let bad = remote(&"x".repeat(300));
    assert_eq!(
        resolve(std::slice::from_ref(&bad)).await,
        Err(VpnError::Dns)
    );
    assert_eq!(resolve(&[bad, remote("127.0.0.1")]).await, Ok(()));
    assert_eq!(resolve(&[remote("::1")]).await, Ok(()));
}

/// The real folder needs `XDG_RUNTIME_DIR`, so the test runs itself again with one.
#[tokio::test]
async fn real_key_files_exist_only_while_the_vpn_is_up() {
    const NAME: &str = "RS_TERMIX_TEST_KEY_FILES";
    if std::env::var_os(NAME).is_none() {
        let runtime = tempfile::tempdir().unwrap();
        let this = "real_key_files_exist_only_while_the_vpn_is_up";
        let test = format!("{}::{this}", module_path!().split_once("::").unwrap().1);
        for with in [true, false] {
            let mut command = std::process::Command::new(std::env::current_exe().unwrap());
            command.args(["--exact", &test, "--nocapture"]);
            command.env(NAME, "1").env_remove("XDG_RUNTIME_DIR");
            if with {
                command.env("XDG_RUNTIME_DIR", runtime.path());
            }
            let output = command.output().unwrap();
            let text = String::from_utf8_lossy(&output.stdout);
            assert!(
                output.status.success() && text.contains("1 passed"),
                "{text}"
            );
        }
        return;
    }
    let real = || Fake {
        files: Some(|db, material| Desktop.files(db, material)),
        ..Fake::default()
    };
    let spec = || spec(NAMES, serde_json::json!({}));
    let Some(runtime) = std::env::var_os("XDG_RUNTIME_DIR") else {
        let (result, _) = run(test(spec(), TLS, false).await, &real(), vec![]).await;
        assert_eq!(result.err(), Some(VpnError::Internal));
        return;
    };
    let folders = || {
        let hashes = std::fs::read_dir(Path::new(&runtime).join("rs-termix")).unwrap();
        let folders = hashes.flat_map(|hash| std::fs::read_dir(hash.unwrap().path()).unwrap());
        folders.count()
    };
    let fake = real();
    let tunnel = run(test(spec(), TLS, false).await, &fake, vec![]).await.0;
    let key = PathBuf::from(fake.data("key").unwrap());
    assert!(key.starts_with(&runtime));
    assert!(
        std::fs::read(&key)
            .unwrap()
            .starts_with(b"-----BEGIN PRIVATE KEY")
    );
    assert_eq!(folders(), 1);
    let _ = tunnel.ok().unwrap().stop(false).await;
    assert_eq!(folders(), 0);
    // Without a stop, and for an attempt that is given up.
    let tunnel = run(test(spec(), TLS, false).await, &real(), vec![]).await.0;
    assert_eq!(folders(), 1);
    drop(tunnel);
    assert_eq!(folders(), 0);
    let fake = Fake {
        hangs: true,
        ..real()
    };
    let test = test(spec(), TLS, false).await;
    let up = connect_on(&fake, test.attempt);
    assert!(timeout(Duration::from_millis(500), up).await.is_err());
    assert!(fake.data("key").is_some());
    assert_eq!(folders(), 0);
}
