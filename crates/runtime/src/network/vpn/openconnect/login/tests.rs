//! The whole sign-in with a scripted client, scripts/test-vpn-client.rs. No real gateway,
//! and up to the point where the system's tunnel takes over.
use super::{super::super::TunnelEvent, super::super::TunnelInfo, trust::server, *};
use crate::ssh::{Broker, Prompt, Purpose, Secret};
use rs_termix_core::Store;
use std::{collections::BTreeMap, process, sync::OnceLock};
use tokio::{net::TcpListener, sync::watch, task::JoinHandle};

/// Must never appear in an argument, the environment, an error or `Debug` output.
const PASSWORD: &str = "marker-pässword";
const OTHER: &str = "marker-second";
const THIRD: &str = "marker-third";
const CODE: &str = "marker-123456";
const COOKIE: &str = "marker-cookie";
const PIN: &str = "pin-sha256:AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA=";
const CHANGED: &str = "pin-sha256:BAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA=";
/// The client passed the TLS handshake and the server asks who signs in.
const START: &str = "POST https://vpn-server:4431/
Connected to 198.51.100.10:4431
SSL negotiation with vpn-server
Connected to HTTPS on vpn-server with ciphersuite (TLS1.3)
XML POST enabled
Please enter your username.
";
const POST: &str = "POST https://vpn-server:4431/auth\n";

fn recorded(name: &str) -> String {
    let folder = Path::new(env!("CARGO_MANIFEST_DIR")).join("testdata/openconnect");
    let text = std::fs::read_to_string(folder.join(format!("{name}.txt"))).unwrap();
    text.trim_start_matches("# written-from-notes\n").to_owned()
}

/// Compiled once for all tests.
fn program() -> &'static Path {
    static PROGRAM: OnceLock<(tempfile::TempDir, PathBuf)> = OnceLock::new();
    &PROGRAM
        .get_or_init(|| {
            let folder = tempfile::tempdir().unwrap();
            let name = format!("openconnect{}", std::env::consts::EXE_SUFFIX);
            let output = folder.path().join(name);
            let source =
                Path::new(env!("CARGO_MANIFEST_DIR")).join("../../scripts/test-vpn-client.rs");
            let compiled = process::Command::new("rustc")
                .args(["--edition", "2024", "-o"])
                .args([&output, &source])
                .status();
            assert!(compiled.expect("rustc").success());
            (folder, output)
        })
        .1
}

struct Connected;
impl Tunnel for Connected {
    fn info(&self) -> TunnelInfo {
        TunnelInfo::default()
    }
    fn next(&mut self) -> BoxFuture<'_, TunnelEvent> {
        Box::pin(std::future::pending())
    }
    fn traffic(&self) -> Option<(u64, u64)> {
        None
    }
    fn stop(self: Box<Self>, _: bool) -> BoxFuture<'static, Result<(), VpnError>> {
        Box::pin(async { Ok(()) })
    }
    fn session(&self) -> Option<Session> {
        None
    }
}

type Outcome = Result<Box<dyn Tunnel>, VpnError>;
/// One profile, a client beside its scripts, and the user.
struct Lab {
    folder: tempfile::TempDir,
    _gateway: TcpListener,
    port: u16,
    spec: serde_json::Value,
    password: Option<&'static str>,
    passphrase: Option<&'static str>,
    material: Option<Bundle>,
    pins: BTreeMap<String, String>,
    trusted_once: Vec<Pin>,
    session: Option<Session>,
    silent: bool,
    /// The system's tunnel cannot start.
    unready: bool,
    limits: Limits,
    broker: Broker,
    ask: Option<Asker>,
    handed: Arc<Mutex<Vec<Session>>>,
}
impl Lab {
    async fn new(scripts: &[&str]) -> Self {
        let folder = tempfile::tempdir().unwrap();
        let client = folder.path().join(program().file_name().unwrap());
        // A copy could still be open for writing in a process that another test starts.
        std::fs::hard_link(program(), client).unwrap();
        for (number, script) in (1..).zip(scripts) {
            std::fs::write(folder.path().join(format!("{number}.script")), script).unwrap();
        }
        let gateway = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = gateway.local_addr().unwrap().port();
        let lab = Self {
            folder,
            _gateway: gateway,
            port,
            spec: serde_json::json!({
                "name": "Office", "kind": "openconnect", "protocol": "anyconnect",
                "gateway": format!("127.0.0.1:{port}"), "username": "EXAMPLE\\test user"
            }),
            password: Some(PASSWORD),
            passphrase: None,
            material: None,
            pins: BTreeMap::new(),
            trusted_once: vec![],
            session: None,
            silent: false,
            unready: false,
            limits: Limits {
                idle: Duration::from_millis(60),
                ..Limits::default()
            },
            broker: Broker::new(Duration::from_secs(120)),
            ask: None,
            handed: Arc::default(),
        };
        lab.returns("https://gw.invalid:443/", PIN);
        lab
    }
    /// What the client prints after a success.
    fn returns(&self, url: &str, pin: &str) {
        let session = format!("COOKIE='{COOKIE}'\nCONNECT_URL='{url}'\nFINGERPRINT='{pin}'\n");
        std::fs::write(self.folder.path().join("session"), session).unwrap();
    }

    async fn start(&mut self) -> (JoinHandle<Outcome>, watch::Receiver<Stage>) {
        let db = self.folder.path().join("test.db");
        let store = Store::open(&db).await.unwrap();
        let spec = serde_json::from_value(self.spec.clone()).unwrap();
        let profile = store.save_network_profile(None, spec).await.unwrap();
        let interaction = if self.silent {
            Interaction::Silent
        } else {
            Interaction::Ask(Purpose::Vpn)
        };
        let ask = Asker::new(
            self.broker.clone(),
            profile.id.clone(),
            "Office".into(),
            interaction,
        );
        self.ask = Some(ask.clone());
        let secret = |text: Option<&str>| text.map(|t| Password(t.into()));
        let (stage, stages) = watch::channel(Stage::Off);
        let attempt = Attempt {
            login: vault::Login {
                db: Arc::from(db),
                password: secret(self.password),
                passphrase: secret(self.passphrase),
                pins: self.pins.clone(),
            },
            profile,
            material: self.material.clone(),
            trusted_once: self.trusted_once.clone(),
            session: self.session.clone(),
            ask,
            stage,
        };
        let handed = self.handed.clone();
        let client = Client {
            ready: {
                let missing = self.unready;
                Arc::new(move || {
                    Box::pin(async move {
                        match missing {
                            false => Ok(()),
                            true => Err(VpnError::missing()),
                        }
                    })
                })
            },
            program: Some(self.folder.path().join(program().file_name().unwrap())),
            roots: server::roots(),
            limits: self.limits,
            tunnel: Arc::new(move |_, session, _, _| {
                lock(&handed).push(session);
                Box::pin(async { Ok(Box::new(Connected) as Box<dyn Tunnel>) })
            }),
        };
        let run = tokio::spawn(async move { client.connect(attempt).await });
        (run, stages)
    }

    /// Until nothing is left of the attempt. Each answer is for one question, in this order.
    async fn run(&mut self, answers: Vec<Answer>) -> Result<Vec<Prompt>, VpnError> {
        let (run, stages) = self.start().await;
        let user = async {
            let mut asked = Vec::new();
            for answer in answers {
                let prompt = self.question().await;
                self.broker.answer(&prompt.id, answer).unwrap();
                asked.push(prompt);
            }
            asked
        };
        let both = async { tokio::join!(user, run) };
        let both = timeout(Duration::from_secs(20), both).await;
        let (asked, result) = both.expect("a question without an answer, or the reverse");
        gone(stages).await;
        self.nothing_leaked();
        if let Err(error) = result.unwrap() {
            assert!(!format!("{error:?} {error}").contains("marker"));
            assert!(lock(&self.handed).is_empty());
            return Err(error);
        }
        let handed = lock(&self.handed).pop().expect("a session");
        assert_eq!(*handed.cookie, COOKIE);
        Ok(asked)
    }
    async fn question(&self) -> Prompt {
        question(&self.broker).await
    }

    fn file(&self, name: &str) -> String {
        std::fs::read_to_string(self.folder.path().join(name)).unwrap_or_default()
    }
    fn args(&self, number: usize) -> Vec<String> {
        let args = self.file(&format!("{number}.args"));
        args.lines().map(str::to_owned).collect()
    }
    fn has(&self, number: usize, arg: &str) -> bool {
        self.args(number).iter().any(|a| a == arg)
    }
    fn typed(&self, number: usize) -> Vec<String> {
        let input = self.file(&format!("{number}.input"));
        input.lines().map(str::to_owned).collect()
    }
    fn clients(&self) -> usize {
        (1..)
            .take_while(|n| self.folder.path().join(format!("{n}.args")).exists())
            .count()
    }
    fn nothing_leaked(&self) {
        for number in 1..=self.clients() {
            let args = self.args(number);
            assert_eq!(
                args[..2],
                ["--authenticate", "--external-browser=/nonexistent"]
            );
            assert_eq!(args[args.len() - 2], "--");
            let text = args.join(" ") + &self.file(&format!("{number}.env"));
            for never in ["marker", "--no-external-auth", "--key-password", "HOME="] {
                assert!(!text.contains(never), "{never}");
            }
            assert!(text.contains("LC_ALL=C"));
        }
    }
    fn answered(&self) -> std::sync::MutexGuard<'_, super::super::super::Answers> {
        lock(&self.ask.as_ref().unwrap().answers)
    }
}
async fn question(broker: &Broker) -> Prompt {
    let mut changes = broker.subscribe();
    loop {
        if let Some(prompt) = broker.list().pop() {
            return prompt;
        }
        changes.changed().await.unwrap();
    }
}
/// Everything that the attempt began is over.
async fn gone(mut stages: watch::Receiver<Stage>) {
    let gone = async { while stages.changed().await.is_ok() {} };
    timeout(Duration::from_secs(10), gone).await.unwrap();
    assert_ne!(*stages.borrow(), Stage::Failed);
}

fn secret(text: &str) -> Answer {
    Answer::Secret {
        value: Secret::from(text),
        remember: true,
    }
}
fn field(text: &str) -> Answer {
    Answer::Fields {
        values: vec![Secret::from(text)],
    }
}
fn choose(index: usize, remember: bool) -> Answer {
    Answer::Choice { index, remember }
}
fn is_password(prompt: &Prompt, again: bool) -> bool {
    matches!(prompt.kind, PromptKind::Password { retry, .. } if retry == again)
}
/// The same with a success at the end.
fn done(script: &str) -> String {
    format!("{script}{{session}}")
}
/// The client's question about a certificate.
fn certificate(server: &str, address: &str, pin: &str) -> String {
    format!(
        "POST https://{server}/\nConnected to {address}\nSSL negotiation with {server}\nServer certificate verify failed: signer not found\n\nCertificate from VPN server \"{server}\" failed verification.\nReason: signer not found\nTo trust this server in future, perhaps add this to your command line:\n    --servercert {pin}\nEnter 'yes' to accept, 'no' to abort; anything else to view: {{idle}}Connected to HTTPS on {server} with ciphersuite (TLS1.3)\nXML POST enabled\n"
    )
}

// ---- Password, code and username. ----

#[tokio::test]
async fn nothing_is_signed_in_if_no_tunnel_could_start() {
    let mut lab = Lab::new(&[&done(&recorded("9.21/password"))]).await;
    lab.unready = true;
    assert_eq!(lab.run(vec![]).await.err(), Some(VpnError::missing()));
    assert_eq!(lab.clients(), 0);
}

#[tokio::test]
async fn a_known_password_signs_in_without_a_question() {
    let mut lab = Lab::new(&[&done(&recorded("9.21/password"))]).await;
    lab.spec["os"] = "win".into();
    lab.spec["group"] = "SAML-Staff".into();
    assert!(lab.run(vec![]).await.unwrap().is_empty());
    let gateway = format!("127.0.0.1:{}", lab.port);
    assert_eq!(
        lab.args(1),
        [
            "--authenticate",
            "--external-browser=/nonexistent",
            "--passwd-on-stdin",
            "--protocol",
            "anyconnect",
            "--user",
            "EXAMPLE\\test user",
            "--authgroup",
            "SAML-Staff",
            "--os",
            "win",
            "--",
            &gateway,
        ]
    );
    assert_eq!(lab.typed(1), [PASSWORD]);
    assert_eq!(lab.clients(), 1);
}

#[tokio::test]
async fn an_unknown_username_password_and_code_are_asked() {
    let code = format!("{POST}Please enter your OTP password.\nPassword:{{idle}}\n{POST}");
    let script = recorded("9.21/no-username") + &code;
    let mut lab = Lab::new(&[&done(&script)]).await;
    lab.password = None;
    lab.spec["username"] = "".into();
    let answers = vec![
        field("-x"),
        field(" tester "),
        secret("a\nb"),
        secret(PASSWORD),
        field(CODE),
    ];
    let asked = lab.run(answers).await.unwrap();
    assert!(
        matches!(&asked[1].kind, PromptKind::Interactive { fields, .. }
        if fields[0].echo && fields[0].label == "Username:")
    );
    assert!(is_password(&asked[3], false));
    assert!(
        matches!(&asked[4].kind, PromptKind::Interactive { title, instructions, fields }
        if title == "The server asks:" && instructions == "Please enter your OTP password."
            && !fields[0].echo && fields[0].label == "Password:")
    );
    assert_eq!(lab.typed(1), ["tester", PASSWORD, CODE]);
    assert!(!lab.has(1, "--user") && !lab.has(1, "--passwd-on-stdin"));
    let answered = lab.answered();
    assert!(answered.code && !answered.refused);
    assert!(
        answered
            .password
            .as_ref()
            .is_some_and(|(p, keep)| p.0 == PASSWORD && *keep)
    );
}

#[tokio::test]
async fn three_wrong_passwords_are_three_processes_and_then_it_stops() {
    let wrong = recorded("9.21/wrong-password");
    let mut lab = Lab::new(&[&wrong, &wrong, &wrong, &wrong]).await;
    // Refused by the end of the client instead of a new prompt.
    let refused = "Got HTTP response: HTTP/1.1 401 Authentication failed\nFailed to complete authentication\n";
    std::fs::write(
        lab.folder.path().join("2.script"),
        START.to_owned() + POST + refused,
    )
    .unwrap();
    let (run, _stages) = lab.start().await;
    for password in [OTHER, THIRD] {
        let prompt = lab.question().await;
        assert!(is_password(&prompt, true));
        lab.broker.answer(&prompt.id, secret(password)).unwrap();
    }
    assert_eq!(run.await.unwrap().err(), Some(VpnError::Rejected));
    assert_eq!(lab.clients(), 3);
    for (number, password) in [(1, PASSWORD), (2, OTHER), (3, THIRD)] {
        assert_eq!(lab.typed(number), [password]);
    }
    assert!(lab.answered().refused);
    lab.nothing_leaked();
}

#[tokio::test]
async fn globalprotect_refuses_a_password_with_status_512() {
    let wrong = "POST https://vpn-server:4431/global-protect/prelogin.esp
POST https://vpn-server:4431/global-protect/getconfig.esp
Unexpected 512 result from server
Password: {idle}";
    let mut lab = Lab::new(&[wrong]).await;
    lab.spec["protocol"] = "gp".into();
    lab.silent = true;
    assert_eq!(lab.run(vec![]).await.err(), Some(VpnError::Rejected));
}

#[tokio::test]
async fn a_globalprotect_gateway_with_its_own_password_is_asked() {
    // As 9.21 prints it: the portal accepts, the gateway refuses the automatic try.
    let script = "POST https://vpn-server:4431/global-protect/prelogin.esp
POST https://vpn-server:4431/global-protect/getconfig.esp
POST https://vpn-server:4431/ssl-vpn/login.esp
Unexpected 512 result from server
POST https://vpn-server:4431/ssl-vpn/prelogin.esp
Password: {idle}POST https://vpn-server:4431/ssl-vpn/login.esp
";
    for silent in [false, true] {
        let mut lab = Lab::new(&[&done(script)]).await;
        lab.spec["protocol"] = "gp".into();
        lab.silent = silent;
        if silent {
            let needs = Some(VpnError::NeedsSignIn(Need::Code));
            assert_eq!(lab.run(vec![]).await.err(), needs);
        } else {
            let asked = lab.run(vec![field(CODE)]).await.unwrap();
            assert!(matches!(asked[0].kind, PromptKind::Interactive { .. }));
            assert_eq!(lab.typed(1), [PASSWORD, CODE]);
        }
        assert!(!lab.answered().refused);
    }
}

#[tokio::test]
async fn a_typed_password_that_is_wrong_can_be_corrected() {
    let wrong = recorded("9.21/wrong-password-typed");
    let mut lab = Lab::new(&[&wrong, &done(&recorded("9.21/password"))]).await;
    lab.password = None;
    let asked = lab
        .run(vec![secret(PASSWORD), secret(OTHER)])
        .await
        .unwrap();
    assert!(is_password(&asked[0], false) && is_password(&asked[1], true));
    assert_eq!(
        (lab.typed(1), lab.typed(2)),
        (vec![PASSWORD.into()], vec![OTHER.into()])
    );
}

#[tokio::test]
async fn one_wrong_code_asks_for_a_code_and_two_for_the_password() {
    let wrong = recorded("9.21/one-time-code-wrong");
    let right = done(&recorded("9.21/one-time-code"));
    let mut lab = Lab::new(&[&wrong, &right]).await;
    let asked = lab.run(vec![field(CODE), field("marker-2")]).await.unwrap();
    assert!(
        matches!(&asked[1].kind, PromptKind::Interactive { title, .. }
        if title.contains("refused"))
    );
    assert_eq!(lab.typed(1), [PASSWORD, CODE]);
    // The password again, and never the old code.
    assert_eq!(lab.typed(2), [PASSWORD, "marker-2"]);
    assert!(!lab.answered().refused);

    let mut lab = Lab::new(&[&wrong, &wrong, &right]).await;
    let answers = vec![field(CODE), field(CODE), secret(OTHER), field(CODE)];
    let asked = lab.run(answers).await.unwrap();
    assert!(is_password(&asked[2], true));
    assert_eq!(lab.typed(3), [OTHER, CODE]);
}

#[tokio::test]
async fn a_banner_with_the_words_of_a_refusal_is_none() {
    let banner = "Access denied to anyone else\n";
    // In sight of two fields of one form, and with the password typed or not.
    let script = START.to_owned() + POST + banner + "Password:{idle}\nToken:{idle}\n" + POST;
    let mut lab = Lab::new(&[&done(&script)]).await;
    lab.password = None;
    lab.run(vec![secret(PASSWORD), field(CODE)]).await.unwrap();
    assert_eq!(lab.typed(1), [PASSWORD, CODE]);
    // The client used the known password for the first field, which is not seen.
    let script = START.to_owned() + POST + banner + "Token:{idle}\n" + POST;
    let mut lab = Lab::new(&[&done(&script)]).await;
    lab.run(vec![field(CODE)]).await.unwrap();
    assert_eq!(lab.typed(1), [PASSWORD, CODE]);
    let script = format!("POST https://vpn-server/\n{banner}Group: [a|b]:{{idle}}{POST}");
    let mut lab = Lab::new(&[&done(&script)]).await;
    lab.run(vec![choose(1, false)]).await.unwrap();
    assert_eq!(lab.typed(1), [PASSWORD, "b"]);
}

#[tokio::test]
async fn a_silent_attempt_never_asks() {
    let trust = certificate("vpn.invalid", "192.0.2.1:443", CHANGED);
    let port_known = vault::peer("vpn.invalid", 443);
    let group = recorded("9.21/group-select");
    let unknown_group = recorded("9.21/group-unknown");
    for (script, password, expected) in [
        (recorded("9.21/wrong-password"), true, VpnError::Rejected),
        (
            recorded("9.21/password"),
            false,
            VpnError::NeedsSignIn(Need::Password),
        ),
        (
            recorded("9.21/one-time-code"),
            true,
            VpnError::NeedsSignIn(Need::Code),
        ),
        (group, true, VpnError::NeedsSignIn(Need::Choice)),
        (unknown_group, true, VpnError::NeedsSignIn(Need::Choice)),
        (
            trust.clone(),
            true,
            VpnError::NeedsSignIn(Need::Certificate),
        ),
        (trust, true, VpnError::NeedsSignIn(Need::ChangedCertificate)),
    ] {
        // Without the password the client asks for it.
        let script = if password {
            script
        } else {
            recorded("9.21/wrong-password-typed")
        };
        // After a 401 with a saved group, one more client looks at the list and sends nothing.
        let probe = expected == VpnError::NeedsSignIn(Need::Choice)
            && script.contains("401 Authentication failed");
        let second = if probe {
            recorded("9.21/group-select")
        } else {
            String::new()
        };
        let mut lab = Lab::new(&[&script, &second, ""]).await;
        lab.silent = true;
        lab.password = password.then_some(PASSWORD);
        if expected == VpnError::NeedsSignIn(Need::Choice) {
            lab.spec["group"] = "nope".into();
        }
        if expected == VpnError::NeedsSignIn(Need::ChangedCertificate) {
            lab.pins.insert(port_known.clone(), PIN.into());
        }
        assert_eq!(lab.run(vec![]).await.err(), Some(expected));
        assert_eq!(lab.clients(), if probe { 2 } else { 1 });
        assert!(lab.typed(2).is_empty());
        assert!(!lab.answered().refused);
    }
}

// ---- Groups and gateways. ----

#[tokio::test]
async fn a_group_is_asked_once_and_remembered_as_the_client_knows_it() {
    let wrong = recorded("9.21/group-select").replace("Password:{idle}\n", "")
        + "Login failed.\nPassword:{idle}";
    let right = recorded("9.21/group-select").replace("Password:{idle}\n", "");
    let mut lab = Lab::new(&[&wrong, &done(&right)]).await;
    let asked = lab.run(vec![choose(0, true), secret(OTHER)]).await.unwrap();
    assert!(
        matches!(&asked[0].kind, PromptKind::Choice { title, choices, .. }
        if title == "Group" && *choices == ["Staff network", "admins"])
    );
    assert!(is_password(&asked[1], true));
    assert_eq!(lab.typed(1), [PASSWORD, "Staff network"]);
    // The next client gets the same answer.
    assert_eq!(lab.typed(2), [OTHER, "Staff network"]);
    assert_eq!(lab.answered().group.as_deref(), Some("Staff network"));
}

#[tokio::test]
async fn a_saved_group_answers_its_list_and_a_name_like_saml_is_no_browser() {
    let script = START.to_owned()
        + "Staff: SAML REDIRECT authentication is required via the portal\n"
        + "Group: [SAML-Staff|admins]:{idle}"
        + POST;
    let mut lab = Lab::new(&[&done(&script)]).await;
    lab.spec["group"] = "SAML-Staff".into();
    lab.run(vec![]).await.unwrap();
    assert_eq!(lab.typed(1), [PASSWORD, "SAML-Staff"]);
}

#[tokio::test]
async fn a_group_that_is_gone_is_asked_and_replaced() {
    // 9.21 ends with 401, and older clients ask by themselves.
    for (scripts, last) in [
        (
            vec![
                recorded("9.21/group-unknown"),
                done(&recorded("9.21/group-select")),
            ],
            2,
        ),
        (vec![done(&recorded("9.12/group-unknown"))], 1),
        (vec![done(&recorded("9.01/group-unknown"))], 1),
    ] {
        let scripts: Vec<_> = scripts.iter().map(String::as_str).collect();
        let mut lab = Lab::new(&scripts).await;
        lab.spec["group"] = "nope".into();
        lab.run(vec![choose(1, false)]).await.unwrap();
        let typed = lab.typed(last);
        if last == 2 {
            // Not before the list was seen.
            assert_eq!(typed, ["admins", PASSWORD]);
        } else {
            assert!(typed.ends_with(&["admins".into()]));
        }
        assert!(lab.has(1, "--authgroup"));
        assert_eq!(lab.has(last, "--authgroup"), last == 1);
        // Also without a tick, because the old one is useless.
        assert_eq!(lab.answered().group.as_deref(), Some("admins"));
    }
}

#[tokio::test]
async fn a_wrong_password_behind_a_bare_401_keeps_the_saved_group() {
    // 9.21 answers an unknown group and, on some servers, a wrong password alike.
    let refused = recorded("9.21/group-unknown");
    let listed = recorded("9.21/group-select");
    let without_list = recorded("9.21/wrong-password-typed");
    let right = done(&listed.replace("Password:{idle}\n", ""));
    for (second, silent) in [
        (&listed, false),
        (&listed, true),
        (&without_list, false),
        (&without_list, true),
    ] {
        let mut lab = Lab::new(&[&refused, second, &right]).await;
        lab.spec["group"] = "admins".into();
        lab.silent = silent;
        if silent {
            assert_eq!(lab.run(vec![]).await.err(), Some(VpnError::Rejected));
            assert_eq!(lab.clients(), 2);
        } else {
            let asked = lab.run(vec![secret(OTHER)]).await.unwrap();
            assert!(is_password(&asked[0], true));
            assert!(lab.answered().refused);
            assert!(lab.has(3, "--authgroup"));
            assert_eq!(lab.typed(3), [OTHER, "admins"]);
            assert!(lab.answered().group.is_none());
        }
        // The client that looks at the list gets neither the group nor a secret.
        assert!(!lab.has(2, "--authgroup") && !lab.has(2, "--passwd-on-stdin"));
        assert!(lab.typed(2).is_empty());
    }
}

#[tokio::test]
async fn a_gateway_is_a_choice() {
    let mut lab = Lab::new(&[&done(&recorded("9.21/gp-gateways"))]).await;
    lab.spec["protocol"] = "gp".into();
    let asked = lab.run(vec![choose(2, false)]).await.unwrap();
    assert!(matches!(&asked[0].kind, PromptKind::Choice { title, .. } if title == "GATEWAY"));
    assert_eq!(lab.typed(1), [PASSWORD, "baz"]);
    assert!(lab.answered().group.is_none());
}

// ---- What ends an attempt. ----

#[tokio::test]
async fn the_client_and_its_servers_can_give_up() {
    let browser = recorded("9.21/browser") + "{wait 60000}";
    let lost = |line: &str| format!("{START}{line}\nFailed to complete authentication\n");
    for (script, expected) in [
        // At once, although the client goes on waiting.
        (browser, VpnError::SsoUnsupported),
        (recorded("9.21/gp-saml-redirect"), VpnError::SsoUnsupported),
        (recorded("notes/gp-saml-post"), VpnError::SsoUnsupported),
        (recorded("notes/no-sso-handler"), VpnError::SsoUnsupported),
        (recorded("9.21/no-certificate"), VpnError::CertificateNeeded),
        (
            recorded("9.21/no-certificate-password"),
            VpnError::CertificateNeeded,
        ),
        (
            lost("getaddrinfo failed for host 'gw.invalid': Name or service not known"),
            VpnError::Dns,
        ),
        (
            lost("Failed to connect to 192.0.2.1:443: Connection refused"),
            VpnError::Refused,
        ),
        (
            lost("Failed to connect to host gw.invalid"),
            VpnError::Unreachable,
        ),
        (
            lost("SSL connection failure: handshake failed"),
            VpnError::Tls,
        ),
        (lost("marker of the server"), VpnError::Internal),
    ] {
        let mut lab = Lab::new(&[&script, "", ""]).await;
        assert_eq!(lab.run(vec![]).await.err(), Some(expected));
        assert_eq!(lab.clients(), 1);
    }
}

#[tokio::test]
async fn an_unknown_text_ends_in_less_than_four_seconds() {
    let mut lab = Lab::new(&[&format!("{START}Tap\u{202e} your key now{{wait 60000}}")]).await;
    lab.limits = Limits::default();
    let started = Instant::now();
    let error = lab.run(vec![]).await.err().unwrap();
    assert!(
        started.elapsed() < Duration::from_secs(4),
        "{:?}",
        started.elapsed()
    );
    assert!(started.elapsed() >= Duration::from_secs(3));
    assert_eq!(error, VpnError::PromptUnknown("Tap your key now".into()));
}

#[tokio::test]
async fn a_slow_line_is_not_unknown_and_silence_is_a_timeout() {
    let script = format!("{START}One moment{{wait 400}} please\n{POST}");
    let mut lab = Lab::new(&[&done(&script)]).await;
    lab.run(vec![]).await.unwrap();
    let mut lab = Lab::new(&[&format!("{START}{{wait 60000}}")]).await;
    lab.limits.quiet = Duration::from_millis(500);
    assert_eq!(lab.run(vec![]).await.err(), Some(VpnError::Timeout));
}

#[tokio::test]
async fn at_most_ten_questions_are_asked() {
    let script = START.to_owned() + &format!("{POST}Next:{{idle}}\n").repeat(20);
    let mut lab = Lab::new(&[&script]).await;
    let answers = (0..QUESTIONS).map(|_| field(CODE)).collect();
    let error = lab.run(answers).await.err();
    assert_eq!(error, Some(VpnError::PromptUnknown("Next:".into())));
}

#[tokio::test]
async fn a_cancelled_question_or_attempt_leaves_no_client() {
    let mut lab = Lab::new(&[&recorded("9.21/one-time-code")]).await;
    assert_eq!(
        lab.run(vec![Answer::Cancel]).await.err(),
        Some(VpnError::Cancelled)
    );
    let mut lab = Lab::new(&[&recorded("9.21/one-time-code")]).await;
    let (run, stages) = lab.start().await;
    lab.question().await;
    run.abort();
    gone(stages).await;
    assert!(lab.broker.list().is_empty());
    #[cfg(target_os = "linux")]
    assert!(!Path::new("/proc").join(lab.file("1.pid")).exists());
}

#[tokio::test]
async fn the_server_is_found_before_a_client_starts() {
    let mut lab = Lab::new(&[]).await;
    lab.spec["gateway"] = "name.invalid".into();
    assert_eq!(lab.run(vec![]).await.err(), Some(VpnError::Dns));
    // Nobody listens on this port any more.
    let closed = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = closed.local_addr().unwrap().port();
    drop(closed);
    lab.spec["gateway"] = format!("https://127.0.0.1:{port}/team").into();
    lab.spec["name"] = "Second".into();
    assert_eq!(lab.run(vec![]).await.err(), Some(VpnError::Refused));
    assert_eq!((lab.clients(), lab.file("help")), (0, String::new()));
}

#[tokio::test]
async fn a_client_without_the_browser_option_is_not_used_and_each_is_asked_once() {
    let mut lab = Lab::new(&[]).await;
    std::fs::write(lab.folder.path().join("old"), "").unwrap();
    let error = lab.run(vec![]).await.err().unwrap();
    assert_eq!(error.code(), "client-missing");
    assert_eq!(lab.clients(), 0);
    let password = done(&recorded("9.21/password"));
    let mut lab = Lab::new(&[&password, &password]).await;
    lab.run(vec![]).await.unwrap();
    lab.spec["name"] = "Second".into();
    lab.run(vec![]).await.unwrap();
    assert_eq!((lab.file("help"), lab.clients()), ("asked\n".into(), 2));
}

// ---- Certificates. ----

#[tokio::test]
async fn an_unknown_certificate_needs_a_decision() {
    let script = done(&certificate("vpn.invalid", "192.0.2.1:4443", PIN));
    for (answer, saved, once) in [(Answer::Trust, 1, 0), (Answer::TrustOnce, 0, 1)] {
        let mut lab = Lab::new(&[&script]).await;
        lab.returns("https://vpn.invalid:4443/", PIN);
        let asked = lab.run(vec![answer]).await.unwrap();
        assert!(matches!(&asked[0].kind, PromptKind::Certificate {
            server, port: Some(4443), fingerprint, changed: false, reason, ..
        } if server == "vpn.invalid" && fingerprint == PIN && reason.contains("issuer")));
        assert!((500_000..=600_000).contains(&asked[0].expires_in_ms));
        assert!(!lab.has(1, "--no-system-trust"));
        assert_eq!(lab.typed(1), [PASSWORD, "yes"]);
        let answered = lab.answered();
        assert_eq!(
            (answered.pins.len(), answered.trusted_once.len()),
            (saved, once)
        );
    }
    let mut lab = Lab::new(&[&script]).await;
    let refused = lab.run(vec![Answer::Cancel]).await.err();
    assert_eq!(refused, Some(VpnError::CertificateRefused));
    assert_eq!(lab.typed(1), [PASSWORD]);
}

#[tokio::test]
async fn a_certificate_question_may_stay_open_longer_than_any_limit_of_the_client() {
    let mut lab = Lab::new(&[&done(&certificate("vpn.invalid", "192.0.2.1:443", PIN))]).await;
    // As five minutes are to 45 s.
    lab.limits.quiet = Duration::from_millis(300);
    let (run, _stages) = lab.start().await;
    let prompt = lab.question().await;
    tokio::time::sleep(Duration::from_secs(2)).await;
    lab.broker.answer(&prompt.id, Answer::TrustOnce).unwrap();
    assert!(run.await.unwrap().is_ok());
}

#[tokio::test]
async fn a_server_that_did_not_wait_for_the_decision_is_asked_again() {
    let script = certificate("vpn.invalid", "192.0.2.1:443", PIN);
    let (question, _) = script.split_once("Connected to HTTPS").unwrap();
    let closed = format!("{question}SSL connection failure: The TLS connection was closed.\n");
    let mut lab = Lab::new(&[&closed, &done(&script)]).await;
    lab.run(vec![Answer::TrustOnce]).await.unwrap();
    assert_eq!(
        (lab.clients(), lab.typed(2)),
        (2, vec![PASSWORD.into(), "yes".into()])
    );
}

#[tokio::test]
async fn a_pin_answers_and_another_certificate_is_a_change() {
    let peer = vault::peer("vpn.invalid", 443);
    let mut lab = Lab::new(&[&done(&certificate("vpn.invalid", "192.0.2.1:443", PIN))]).await;
    lab.pins.insert(peer.clone(), PIN.into());
    lab.returns("https://vpn.invalid/", PIN);
    lab.run(vec![]).await.unwrap();
    assert!(lab.has(1, "--no-system-trust"));

    // Trusted only for this run.
    let mut lab = Lab::new(&[&done(&certificate("VPN.invalid", "192.0.2.1:443", PIN))]).await;
    lab.trusted_once.push(Pin {
        server: "vpn.invalid".into(),
        port: Some(443),
        fingerprint: PIN.into(),
    });
    lab.run(vec![]).await.unwrap();
    assert!(lab.has(1, "--no-system-trust"));

    // The system trusts the new certificate, which does not matter.
    let address = server::start(server::VALID).await;
    let script = done(&certificate(
        server::NAME,
        &address.to_string(),
        server::PIN,
    ));
    let pins = BTreeMap::from([(vault::peer(server::NAME, address.port()), PIN.into())]);
    let url = format!("https://{}:{}/", server::NAME, address.port());
    let mut lab = Lab::new(&[&script]).await;
    (lab.silent, lab.pins) = (true, pins.clone());
    let error = lab.run(vec![]).await.err().unwrap();
    assert_eq!(error.code(), "certificate-changed");
    assert_eq!(lab.typed(1), [PASSWORD]);
    for (answer, expected) in [
        (Answer::Cancel, Some(VpnError::CertificateRefused)),
        (Answer::Trust, None),
    ] {
        let mut lab = Lab::new(&[&script]).await;
        lab.pins = pins.clone();
        lab.returns(&url, server::PIN);
        let (run, _stages) = lab.start().await;
        let prompt = lab.question().await;
        assert!(matches!(
            prompt.kind,
            PromptKind::Certificate { changed: true, .. }
        ));
        lab.broker.answer(&prompt.id, answer).unwrap();
        assert_eq!(run.await.unwrap().err(), expected);
    }
}

#[tokio::test]
async fn beside_a_pin_the_system_decides_about_another_server() {
    let pins = || BTreeMap::from([(vault::peer("portal.invalid", 443), PIN.into())]);
    let address = server::start(server::VALID).await;
    let script = done(&certificate(
        server::NAME,
        &address.to_string(),
        server::PIN,
    ));
    let mut lab = Lab::new(&[&script]).await;
    (lab.silent, lab.pins) = (true, pins());
    lab.returns(
        &format!("https://{}:{}/", server::NAME, address.port()),
        server::PIN,
    );
    lab.run(vec![]).await.unwrap();
    assert_eq!(lab.typed(1), [PASSWORD, "yes"]);
    let asked =
        |answered: &super::super::super::Answers| answered.pins.len() + answered.trusted_once.len();
    assert_eq!(asked(&lab.answered()), 0);

    let expired = server::start(server::EXPIRED).await;
    let script = certificate(server::NAME, &expired.to_string(), server::PIN);
    let mut lab = Lab::new(&[&script]).await;
    lab.pins = pins();
    let (run, _stages) = lab.start().await;
    let prompt = lab.question().await;
    assert!(
        matches!(prompt.kind, PromptKind::Certificate { changed: false, reason, .. }
        if reason.contains("expired"))
    );
    run.abort();
}

#[tokio::test]
async fn a_change_accepted_without_a_known_port_lets_the_sign_in_finish() {
    // `SocketAddr` does not read this address, so the port stays unknown.
    let script = done(&certificate("127.0.0.1", "[fe80::1%eth0]:443", CHANGED));
    // Neither the saved certificate nor the one the user accepted.
    let third = CHANGED.replace("BAAA", "CAAA");
    for (returned, expected) in [
        (CHANGED, None),
        (&*third, Some(VpnError::CertificateChanged)),
    ] {
        let mut lab = Lab::new(&[&script]).await;
        lab.pins
            .insert(vault::peer("127.0.0.1", lab.port), PIN.into());
        lab.returns(&format!("https://127.0.0.1:{}/", lab.port), returned);
        let (run, _stages) = lab.start().await;
        let prompt = lab.question().await;
        assert!(matches!(
            prompt.kind,
            PromptKind::Certificate {
                changed: true,
                port: None,
                can_remember: false,
                ..
            }
        ));
        lab.broker.answer(&prompt.id, Answer::TrustOnce).unwrap();
        assert_eq!(run.await.unwrap().err(), expected);
    }
}

#[tokio::test]
async fn the_last_server_must_have_its_pin_too() {
    let mut lab = Lab::new(&[&done(&recorded("9.21/password"))]).await;
    lab.pins.insert(vault::peer("gw.invalid", 443), PIN.into());
    lab.returns("https://gw.invalid/", CHANGED);
    assert_eq!(
        lab.run(vec![]).await.err(),
        Some(VpnError::CertificateChanged)
    );
}

// ---- The session. ----

#[tokio::test]
async fn a_session_is_used_without_a_client() {
    let session = |host: &str, port: u16| Session {
        cookie: Zeroizing::new(COOKIE.into()),
        connect_url: Zeroizing::new(format!("https://{host}:{port}/")),
        fingerprint: Zeroizing::new(PIN.into()),
        resolve: Some(Zeroizing::new(format!("{host}:127.0.0.1"))),
    };
    let mut lab = Lab::new(&[]).await;
    (lab.silent, lab.password) = (true, None);
    // The name leads nowhere, but the session knows its address.
    lab.session = Some(session("gw.invalid", lab.port));
    lab.run(vec![]).await.unwrap();
    lab.pins
        .insert(vault::peer("gw.invalid", lab.port), CHANGED.into());
    lab.spec["name"] = "Second".into();
    assert_eq!(
        lab.run(vec![]).await.err(),
        Some(VpnError::CertificateChanged)
    );
    // Without a network the session stays valid.
    lab._gateway = TcpListener::bind("127.0.0.1:0").await.unwrap();
    lab.spec["name"] = "Third".into();
    assert_eq!(lab.run(vec![]).await.err(), Some(VpnError::Refused));
    assert_eq!(lab.clients(), 0);
}

#[cfg(target_os = "linux")]
#[tokio::test]
async fn the_cookie_goes_only_to_the_secret_agent() {
    let session = helper::session(
        format!("COOKIE='{COOKIE}'\nCONNECT_URL='https://gw.invalid/'\nFINGERPRINT='{PIN}'\nRESOLVE='gw.invalid:192.0.2.1'\n").as_bytes(),
    );
    let (request, mut secrets) =
        super::super::super::nm::openconnect("gp", "vpn.invalid", &session.unwrap());
    assert!(!format!("{:?}", request.data).contains("marker"));
    let given = secrets.answer(&[]).await.unwrap();
    assert_eq!(*given["cookie"], COOKIE);
    assert_eq!(*given["resolve"], "gw.invalid:192.0.2.1");
}

// ---- Client certificates. ----

#[cfg(target_os = "linux")]
mod keys {
    use super::*;

    const PASSPHRASE: &str = "marker-passphrase";
    const CERTIFICATE: &[u8] = include_bytes!("../testdata/server");
    /// Synthetic, and encrypted only by name.
    const LOCKED: &str = "-----BEGIN ENCRYPTED PRIVATE KEY-----\nc3ludGhldGljIHN5bnRoZXRpYyBzeW50aGV0aWMgc3ludGhldGlj\n-----END ENCRYPTED PRIVATE KEY-----\n";

    /// The folder of the private files comes from the environment, which a test must not change
    /// for the others. So this runs in a process of its own. True in that process.
    fn alone(test: &str) -> Option<PathBuf> {
        const MARK: &str = "RS_TERMIX_TEST_ALONE";
        if std::env::var_os(MARK).is_some() {
            return Some(std::env::var_os("XDG_RUNTIME_DIR").unwrap().into());
        }
        let folder = tempfile::tempdir().unwrap();
        let module = module_path!().split_once("::").unwrap().1;
        let output = process::Command::new(std::env::current_exe().unwrap())
            .args([&format!("{module}::{test}"), "--exact", "--nocapture"])
            .env(MARK, "1")
            .env("XDG_RUNTIME_DIR", folder.path())
            .output()
            .unwrap();
        let text =
            String::from_utf8_lossy(&output.stdout) + String::from_utf8_lossy(&output.stderr);
        assert!(
            output.status.success() && text.contains("1 passed"),
            "{text}"
        );
        None
    }
    fn private(folder: &Path) -> usize {
        let mut found = 0;
        let mut open = vec![folder.to_owned()];
        while let Some(folder) = open.pop() {
            for entry in std::fs::read_dir(folder).unwrap().flatten() {
                if entry.file_type().unwrap().is_dir() {
                    open.push(entry.path());
                } else {
                    use std::os::unix::fs::MetadataExt;
                    assert_eq!(entry.metadata().unwrap().mode() & 0o777, 0o600);
                    found += 1;
                }
            }
        }
        found
    }
    async fn with_key(scripts: &[&str], key: &str) -> Lab {
        let mut lab = Lab::new(scripts).await;
        let mut bundle = Bundle::new();
        bundle.insert(Material::Cert, CERTIFICATE).unwrap();
        bundle.insert(Material::Key, key.as_bytes()).unwrap();
        lab.material = Some(bundle);
        lab.spec["needs"] = serde_json::json!(["cert", "key"]);
        lab
    }

    #[tokio::test]
    async fn private_files_live_as_long_as_the_client() {
        let Some(folder) = alone("private_files_live_as_long_as_the_client") else {
            return;
        };
        // The handshake comes after the key, so the password is asked for at its own prompt.
        let script = recorded("9.21/pem-passphrase");
        let script = script.replace(
            "Failed to decrypt PKCS#8 certificate file\nEnter PEM pass phrase:{idle}\n",
            "",
        ) + "Password:{idle}\n"
            + POST;
        let mut lab = with_key(&[&done(&script)], LOCKED).await;
        lab.passphrase = Some(PASSPHRASE);
        let handed = lab.handed.clone();
        lab.run(vec![]).await.unwrap();
        drop(handed);
        assert_eq!(lab.typed(1), [PASSPHRASE, PASSWORD]);
        assert!(!lab.has(1, "--passwd-on-stdin"));
        // The client could read both.
        assert!(lab.file("1.sslkey").contains("ENCRYPTED"));
        assert!(lab.file("1.certificate").contains("CERTIFICATE"));
        assert_eq!(private(&folder), 0);

        // While the user is asked, and after the attempt was dropped.
        let mut lab = with_key(&[&script], LOCKED).await;
        let (run, stages) = lab.start().await;
        lab.question().await;
        assert_eq!(private(&folder), 2);
        run.abort();
        gone(stages).await;
        assert_eq!(private(&folder), 0);

        // After a failure.
        let mut lab = with_key(&[&recorded("9.21/no-certificate")], LOCKED).await;
        assert_eq!(
            lab.run(vec![]).await.err(),
            Some(VpnError::CertificateNeeded)
        );
        assert_eq!(private(&folder), 0);
    }

    #[tokio::test]
    async fn a_pkcs12_file_is_one_certificate_and_its_passphrase_is_typed() {
        let Some(folder) = alone("a_pkcs12_file_is_one_certificate_and_its_passphrase_is_typed")
        else {
            return;
        };
        // Synthetic, and a PKCS#12 file only by its first bytes.
        let file = [&[0x30, 0x82, 1, 0][..], &[5; 256]].concat();
        let recorded = recorded("9.21/pkcs12-passphrase");
        let again =
            "Failed to decrypt PKCS#12 certificate file\nEnter PKCS#12 pass phrase:{idle}\n";
        assert!(recorded.contains(again));
        let ending = "Password:{idle}\n".to_owned() + POST;
        let at_once = done(&(recorded.replace(again, "") + &ending));
        let after_a_wrong_one = done(&(recorded + &ending));
        for (script, saved, answers) in [
            (&at_once, PASSPHRASE, vec![]),
            (&after_a_wrong_one, "marker-wrong", vec![secret(PASSPHRASE)]),
        ] {
            let mut lab = Lab::new(&[script]).await;
            let mut bundle = Bundle::new();
            bundle.insert(Material::Pkcs12, &file).unwrap();
            lab.material = Some(bundle);
            lab.spec["needs"] = serde_json::json!(["pkcs12"]);
            lab.passphrase = Some(saved);
            lab.run(answers).await.unwrap();
            let args = lab.args(1);
            let at = args.iter().position(|a| a == "--certificate").unwrap();
            assert!(Path::new(&args[at + 1]).starts_with(&folder));
            assert!(!lab.has(1, "--sslkey") && !lab.has(1, "--passwd-on-stdin"));
            let typed = lab.typed(1);
            assert_eq!(typed[typed.len() - 2..], [PASSPHRASE, PASSWORD]);
            // The client read the file as it was stored.
            let read = std::fs::read(lab.folder.path().join("1.certificate")).unwrap();
            assert_eq!(read, file);
            assert_eq!(private(&folder), 0);
        }
    }

    #[tokio::test]
    async fn a_wrong_passphrase_is_asked_again_in_the_same_client() {
        if alone("a_wrong_passphrase_is_asked_again_in_the_same_client").is_none() {
            return;
        }
        let script = recorded("9.21/pem-passphrase");
        let mut lab = with_key(&[&done(&script)], LOCKED).await;
        lab.passphrase = Some("marker-wrong");
        let asked = lab.run(vec![secret(PASSPHRASE)]).await.unwrap();
        assert!(matches!(
            asked[0].kind,
            PromptKind::Passphrase { retry: true, .. }
        ));
        assert_eq!(lab.typed(1), ["marker-wrong", PASSPHRASE]);

        let mut lab = with_key(&[&script], LOCKED).await;
        (lab.silent, lab.passphrase) = (true, Some("marker-wrong"));
        assert_eq!(lab.run(vec![]).await.err(), Some(VpnError::PassphraseWrong));

        let again = "Failed to decrypt PKCS#8 certificate file\nEnter PEM pass phrase:{idle}\n";
        let script = script.replace(again, &again.repeat(5));
        let mut lab = with_key(&[&script], LOCKED).await;
        let answers = (0..PASSPHRASES).map(|_| secret("marker-wrong")).collect();
        assert_eq!(
            lab.run(answers).await.err(),
            Some(VpnError::PassphraseWrong)
        );
    }
}

#[tokio::test]
async fn a_certificate_that_is_not_here_stops_before_the_client() {
    let mut lab = Lab::new(&[]).await;
    lab.spec["needs"] = serde_json::json!(["pkcs12"]);
    assert_eq!(lab.run(vec![]).await.err(), Some(VpnError::MaterialMissing));
    assert_eq!(lab.clients(), 0);
}

#[test]
fn the_end_of_a_long_message_is_shown() {
    let context: Vec<String> = (0..100).map(|n| format!("line number {n}")).collect();
    let shown = plain(&tail(&context));
    assert!(shown.ends_with("line number 99") && !shown.contains("number 1 "));
    assert_eq!(tail(&["x".repeat(900)]).len(), 900);
    assert_eq!(tail(&[]), "");
}
