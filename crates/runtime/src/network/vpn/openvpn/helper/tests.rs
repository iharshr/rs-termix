//! A scripted client: the test plays its management interface, and a shell its process.
use super::*;
use std::{
    path::PathBuf,
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering::SeqCst},
    },
};
use tokio::io::DuplexStream;

/// Planted in every secret.
const MARK: &str = "planted";
const SOON: Duration = Duration::from_secs(10);
const CA: &str = "-----BEGIN CERTIFICATE-----\nBwcHBwcHBwcHBwcH\n-----END CERTIFICATE-----\n";
const KEY: &str =
    "-----BEGIN ENCRYPTED PRIVATE KEY-----\ncGxhbnRlZA==\n-----END ENCRYPTED PRIVATE KEY-----\n";

fn secret(text: &str) -> Zeroizing<String> {
    Zeroizing::new(text.into())
}
fn spec(change: serde_json::Value) -> OpenVpnSpec {
    let mut spec = serde_json::json!({
        "remotes": [{"host": "vpn.example.invalid", "port": 1194, "proto": "udp"}],
        "needs": ["ca", "cert", "key"], "password": true, "routing": "server",
        "options": {"remote-cert-tls": "server"},
    });
    for (name, value) in change.as_object().unwrap() {
        spec[name] = value.clone();
    }
    serde_json::from_value(spec).unwrap()
}
fn request(spec: OpenVpnSpec, username: &str, password: &str, passphrase: &str) -> ToBroker {
    let mut material = Bundle::new();
    material.insert(Material::Ca, CA.as_bytes()).unwrap();
    material.insert(Material::Cert, CA.as_bytes()).unwrap();
    material.insert(Material::Key, KEY.as_bytes()).unwrap();
    ToBroker::OpenVpn {
        username: spec.password.then(|| username.into()),
        password: spec.password.then(|| secret(password)),
        passphrase: Some(secret(passphrase)),
        spec,
        material,
    }
}

/// The end of a connection that is already open, or none that never opens.
struct Given {
    stream: Option<DuplexStream>,
    /// Appears when the client has read its configuration.
    read: PathBuf,
}
impl Door for Given {
    type Stream = DuplexStream;
    fn address(&self) -> Vec<OsString> {
        vec!["ADDRESS".into(), "unix".into()]
    }
    async fn accept(self, _pid: u32) -> Result<DuplexStream> {
        match self.stream {
            Some(stream) => {
                while !self.read.exists() {
                    tokio::time::sleep(Duration::from_millis(5)).await;
                }
                Ok(stream)
            }
            None => std::future::pending().await,
        }
    }
}
struct Host {
    end: PathBuf,
    /// Whether an interrupt ends the client.
    obeys: bool,
    interrupts: Arc<AtomicUsize>,
}
impl Owner for Host {
    fn started(&mut self, child: &Child) -> Result<()> {
        assert!(child.id().is_some());
        Ok(())
    }
    async fn interrupt(&self, child: &mut Child) -> bool {
        self.interrupts.fetch_add(1, SeqCst);
        if self.obeys {
            std::fs::write(&self.end, "").unwrap();
        }
        child.wait().await.is_ok()
    }
}

struct Test {
    folder: tempfile::TempDir,
    peer: Option<DuplexStream>,
    read: Vec<u8>,
    commands: Option<mpsc::Sender<ToBroker>>,
    reports: mpsc::Receiver<FromBroker>,
    interrupts: Arc<AtomicUsize>,
    /// Everything that went back to the app.
    told: String,
}
struct Setup {
    connects: bool,
    obeys: bool,
    limits: Limits,
}
impl Default for Setup {
    fn default() -> Self {
        Self {
            connects: true,
            obeys: true,
            limits: Limits::default(),
        }
    }
}
fn start(request: ToBroker) -> Test {
    start_with(request, Setup::default())
}
fn start_with(request: ToBroker, setup: Setup) -> Test {
    let folder = tempfile::tempdir().unwrap();
    let (ours, theirs) = tokio::io::duplex(64 * 1024);
    let door = Given {
        stream: setup.connects.then_some(theirs),
        read: folder.path().join("complete"),
    };
    let mut command = Command::new("/bin/sh");
    let script = r#"cd "$0" && printf '%s\n' "$@" > args && env > env && echo $$ > pid && cat > config
        mv config complete; while [ ! -e end ]; do sleep 0.02; done"#;
    command.env_clear().env("PATH", "/usr/bin:/bin");
    command.arg("-c").arg(script).arg(folder.path());
    command.args(arguments(&door.address(), Some(Path::new("/fixed/dns"))));
    let interrupts = Arc::<AtomicUsize>::default();
    let host = Host {
        end: folder.path().join("end"),
        obeys: setup.obeys,
        interrupts: interrupts.clone(),
    };
    let (commands, inbox) = mpsc::channel(4);
    let (outbox, reports) = mpsc::channel(64);
    let limits = setup.limits;
    tokio::spawn(drive(
        command,
        Platform::MacOs,
        request,
        host,
        door,
        inbox,
        outbox,
        limits,
    ));
    Test {
        folder,
        peer: Some(ours),
        read: vec![],
        commands: Some(commands),
        reports,
        interrupts,
        told: String::new(),
    }
}
impl Test {
    /// What our side writes next, whole lines.
    async fn expect(&mut self, expected: &str) {
        while self.read.len() < expected.len() {
            let peer = self.peer.as_mut().unwrap();
            let read = timeout(SOON, peer.read_buf(&mut self.read)).await;
            assert_ne!(read.expect(expected).unwrap(), 0, "{expected}");
        }
        let rest = self.read.split_off(expected.len());
        assert_eq!(String::from_utf8_lossy(&self.read), expected);
        self.read = rest;
    }
    async fn say(&mut self, lines: &str) {
        let peer = self.peer.as_mut().unwrap();
        peer.write_all(lines.as_bytes()).await.unwrap();
    }
    /// The opening of every session.
    async fn open(&mut self) {
        self.say(
            ">INFO:OpenVPN Management Interface Version 5\r\n>HOLD:Waiting for hold release:0\r\n",
        )
        .await;
        self.expect("state on\nbytecount 2\nhold release\nhold release\n")
            .await;
    }
    async fn next(&mut self) -> FromBroker {
        let report = timeout(SOON, self.reports.recv()).await;
        let report = report.expect("a report").expect("a last report");
        self.told += &serde_json::to_string(&report).unwrap();
        report
    }
    async fn stage(&mut self, expected: Stage) {
        let report = self.next().await;
        assert!(
            matches!(report, FromBroker::Stage(s) if s == expected),
            "{expected:?}, {}",
            self.told
        );
    }
    /// Plays a client that obeys the management interface, and returns the code.
    async fn failed(&mut self) -> String {
        loop {
            // It may already have gone.
            if self.peer.is_some() {
                self.expect("signal SIGTERM\n").await;
                self.end();
            }
            match self.next().await {
                FromBroker::Failed { code } => return self.closed(code).await,
                FromBroker::Stage(_) | FromBroker::Interrupted => (),
                _ => panic!("{}", self.told),
            }
        }
    }
    /// The process ends, and with it the connection.
    fn end(&mut self) {
        std::fs::write(self.folder.path().join("end"), "").unwrap();
        self.peer = None;
    }
    /// The last report was the last, and nothing of the secrets was in any.
    async fn closed<T>(&mut self, last: T) -> T {
        assert!(self.reports.recv().await.is_none());
        assert!(!self.told.contains(MARK), "{}", self.told);
        for name in ["args", "env"] {
            let text = std::fs::read_to_string(self.folder.path().join(name));
            assert!(!text.unwrap_or_default().contains(MARK), "{name}");
        }
        last
    }
    async fn command(&self, command: ToBroker) {
        self.commands.as_ref().unwrap().send(command).await.unwrap();
    }
    async fn stop(&self) {
        self.command(ToBroker::Stop {
            keep_session: false,
        })
        .await;
    }
    async fn down(&mut self) -> bool {
        let FromBroker::Down { clean } = self.next().await else {
            panic!("{}", self.told);
        };
        self.closed(clean).await
    }
    async fn up(&mut self) {
        self.say(">STATE:1,CONNECTED,SUCCESS,10.72.1.2,192.0.2.10,1194,,\n")
            .await;
        while !matches!(self.next().await, FromBroker::Up(_)) {}
    }
}
fn plain() -> ToBroker {
    request(
        spec(serde_json::json!({})),
        "alice",
        "planted-pw",
        "planted-key",
    )
}
const AUTH: &str = "username \"Auth\" \"alice\"\npassword \"Auth\" \"planted-pw\"\n";
const NEED: &str = ">PASSWORD:Need 'Auth' username/password\n";

#[tokio::test]
async fn a_client_signs_in_reconnects_by_itself_and_stops_cleanly() {
    let mut test = start(plain());
    test.open().await;
    test.say("SUCCESS: hold release succeeded\n>PASSWORD:Need 'Private Key' password\n")
        .await;
    test.expect("password \"Private Key\" \"planted-key\"\n")
        .await;
    test.say(NEED).await;
    test.expect(AUTH).await;
    test.say("SUCCESS: 'Auth' password entered, but not yet verified\n")
        .await;
    for (names, stage) in [
        (&["RESOLVE"][..], Stage::Resolving),
        (&["TCP_CONNECT", "WAIT", "AUTH"], Stage::SigningIn),
        (
            &["GET_CONFIG", "ASSIGN_IP", "ADD_ROUTES"],
            Stage::Configuring,
        ),
    ] {
        for name in names {
            test.say(&format!(">STATE:1798160827,{name},,,,,,\n")).await;
        }
        test.stage(stage).await;
    }
    // Counts before the tunnel say nothing to the user.
    test.say(
        ">BYTECOUNT:1,2\n>UPDOWN:ENV,common_name=x\n\
         >STATE:1,CONNECTED,SUCCESS,10.72.1.2,192.0.2.10,1194,,,2001:db8::2\n>BYTECOUNT:3945,3774\n",
    )
    .await;
    let FromBroker::Up(info) = test.next().await else {
        panic!("{}", test.told);
    };
    assert_eq!(info.address, "10.72.1.2".parse().ok());
    assert_eq!(info.address6, "2001:db8::2".parse().ok());
    assert_eq!(info.server, "vpn.example.invalid");
    let report = test.next().await;
    assert!(matches!(
        report,
        FromBroker::Traffic {
            r#in: 3945,
            out: 3774
        }
    ));

    // The server went away. Every later hold is released, and both secrets are given again.
    test.say(
        ">STATE:2,RECONNECTING,ping-restart,,,,,\n>HOLD:Waiting for hold release:1\n\
         >STATE:2,RECONNECTING,ping-restart,,,,,\n",
    )
    .await;
    test.expect("hold release\n").await;
    test.say(">PASSWORD:Need 'Private Key' password\n").await;
    test.expect("password \"Private Key\" \"planted-key\"\n")
        .await;
    test.say(NEED).await;
    test.expect(AUTH).await;
    test.say(">STATE:3,CONNECTED,SUCCESS,10.72.1.9,192.0.2.10,1194,,\n")
        .await;
    assert!(matches!(test.next().await, FromBroker::Interrupted));
    assert!(matches!(test.next().await, FromBroker::Resumed));
    let report = test.next().await;
    assert!(matches!(report, FromBroker::Info(info) if info.address == "10.72.1.9".parse().ok()));

    test.stop().await;
    test.expect("signal SIGTERM\n").await;
    test.say(">STATE:4,EXITING,SIGTERM,,,,,\n").await;
    // The key went through the input, and only there.
    let config = std::fs::read_to_string(test.folder.path().join("complete")).unwrap();
    assert!(config.contains("<key>\n-----BEGIN ENCRYPTED PRIVATE KEY-----"));
    assert!(!config.contains(MARK));
    let args = std::fs::read_to_string(test.folder.path().join("args")).unwrap();
    assert!(!args.contains("PRIVATE KEY"));
    test.end();
    assert!(test.down().await);
    assert_eq!(test.interrupts.load(SeqCst), 0);
}

#[tokio::test]
async fn quotes_and_backslashes_are_escaped() {
    let spec = spec(serde_json::json!({}));
    let mut test = start(request(spec, r"CORP\al", r#"pw"\"#, r#"a\"b"#));
    test.open().await;
    test.say(">PASSWORD:Need 'Private Key' password\n").await;
    test.expect("password \"Private Key\" \"a\\\\\\\"b\"\n")
        .await;
    test.say(NEED).await;
    test.expect("username \"Auth\" \"CORP\\\\al\"\npassword \"Auth\" \"pw\\\"\\\\\"\n")
        .await;
    // The client went away before the tunnel was up.
    test.end();
    assert_eq!(test.failed().await, "activation");
}

#[tokio::test]
async fn line_ends_and_long_values_start_nothing() {
    let long = "x".repeat(PARAMETER + 1);
    for bad in ["a\nb", "a\rb", "a\0b", "a\u{1b}b", "", long.as_str()] {
        for index in 0..3 {
            let mut values = ["alice", "planted-pw", "planted-key"];
            values[index] = bad;
            let [username, password, passphrase] = values;
            let spec = spec(serde_json::json!({}));
            let mut test = start(request(spec, username, password, passphrase));
            let FromBroker::Failed { code } = test.next().await else {
                panic!("{bad:?} {index}");
            };
            assert_eq!(code, "internal");
            // Before the process exists.
            assert!(!test.folder.path().join("args").exists());
        }
        assert!(answer("password", "Auth", bad).is_none());
    }
    // The longest that fits, also when every character needs an escape.
    let longest = "\\".repeat(PARAMETER);
    let line = answer("password", "Auth", &longest).unwrap();
    assert_eq!(line.len(), "password \"Auth\" \"\"\n".len() + 2 * PARAMETER);
    // A profile that was changed on the way is refused by the broker itself.
    let mut wrong = spec(serde_json::json!({}));
    wrong.remotes[0].host = "x\nplugin y".into();
    let mut test = start(request(wrong, "alice", "pw", "key"));
    assert!(matches!(test.next().await, FromBroker::Failed { code } if code == "profile-changed"));
}

#[tokio::test]
async fn a_refusal_has_its_own_code() {
    for (lines, code) in [
        (">PASSWORD:Verification Failed: 'Auth'\n", "rejected"),
        (
            ">PASSWORD:Verification Failed: 'Auth' ['planted reason']\n",
            "rejected",
        ),
        (">STATE:1,EXITING,auth-failure,,,,,\n", "rejected"),
        (
            ">PASSWORD:Verification Failed: 'Private Key'\n>FATAL:Error: private key password verification failed\n",
            "passphrase-wrong",
        ),
        (">FATAL:Cannot open planted device\n", "activation"),
        (
            "ERROR: Options error: Parameter at TCP:0 is too long: planted\n",
            "activation",
        ),
        (
            ">STATE:1,WAIT,,,,,,\n>STATE:1,AUTH,,,,,,\n>STATE:1,RECONNECTING,tls-error,,,,,\n",
            "tls",
        ),
        (">STATE:1,EXITING,tls-error,,,,,\n", "tls"),
        (
            ">STATE:1,ADD_ROUTES,,,,,,\n>STATE:1,CONNECTED,ERROR,10.72.1.2,192.0.2.10,1194,,\n",
            "configuration",
        ),
        (
            ">PASSWORD:Need 'planted token' token-insertion-request\n",
            "prompt-unknown",
        ),
        (
            ">PASSWORD:Verification Failed: 'Auth' ['CRV1:R:planted']\n",
            "prompt-unknown",
        ),
    ] {
        let mut test = start(plain());
        test.open().await;
        test.say(lines).await;
        assert_eq!(test.failed().await, code, "{lines}");
    }
    // Without one, a key that needs a passphrase cannot be used.
    let mut none = plain();
    if let ToBroker::OpenVpn { passphrase, .. } = &mut none {
        *passphrase = None;
    }
    let mut test = start(none);
    test.open().await;
    test.say(">PASSWORD:Need 'Private Key' password\n").await;
    assert_eq!(test.failed().await, "passphrase-wrong");
}

#[tokio::test]
async fn a_busy_or_silent_server_is_not_a_refusal() {
    let mut test = start_with(
        plain(),
        Setup {
            limits: Limits {
                configure: Duration::from_millis(300),
                ..Limits::default()
            },
            ..Setup::default()
        },
    );
    test.open().await;
    test.say(NEED).await;
    test.expect(AUTH).await;
    // The client tries again by itself, and without any answer it is not the encryption.
    test.say(">PASSWORD:Verification Failed: 'Auth' ['TEMP[backoff 1]: busy']\n>STATE:1,WAIT,,,,,,\n>STATE:1,RECONNECTING,tls-error,,,,,\n")
        .await;
    test.say(NEED).await;
    test.expect(AUTH).await;
    assert_eq!(test.failed().await, "timeout");
}

const CRV1: &str =
    ">PASSWORD:Verification Failed: 'Auth' ['CRV1:R,E:state42:YWxpY2U=:Enter the\u{202e} code']\n";
async fn asked(test: &mut Test) {
    test.open().await;
    test.say(NEED).await;
    test.expect(AUTH).await;
    test.say(CRV1).await;
    let FromBroker::Challenge { text, echo } = test.next().await else {
        panic!("{}", test.told);
    };
    assert_eq!((text.as_str(), echo), ("Enter the code", true));
}
fn code(text: &str) -> ToBroker {
    ToBroker::Answer {
        value: secret(text),
    }
}

#[tokio::test]
async fn a_dynamic_challenge_holds_the_client_until_the_answer() {
    let mut test = start_with(
        plain(),
        Setup {
            limits: Limits {
                configure: Duration::from_millis(400),
                ..Limits::default()
            },
            ..Setup::default()
        },
    );
    asked(&mut test).await;
    test.say(">STATE:1,RECONNECTING,auth-failure,,,,,\n>HOLD:Waiting for hold release:1\n")
        .await;
    // The time in which the user thinks does not count, and the client is not released.
    tokio::time::sleep(Duration::from_millis(600)).await;
    test.command(code("planted-\"1")).await;
    test.expect("hold release\n").await;
    test.say(NEED).await;
    test.expect(
        "username \"Auth\" \"alice\"\npassword \"Auth\" \"CRV1::state42::planted-\\\"1\"\n",
    )
    .await;
    test.up().await;
    // A new sign-in would need a new code.
    test.say(">STATE:2,RECONNECTING,ping-restart,,,,,\n").await;
    test.say(NEED).await;
    assert_eq!(test.failed().await, "needs-sign-in");
}

#[tokio::test]
async fn a_second_challenge_is_a_wrong_code_and_a_stop_ends_the_question() {
    let mut test = start(plain());
    asked(&mut test).await;
    test.say(NEED).await;
    test.command(code("000000")).await;
    test.expect("username \"Auth\" \"alice\"\npassword \"Auth\" \"CRV1::state42::000000\"\n")
        .await;
    test.say(CRV1).await;
    assert_eq!(test.failed().await, "rejected");

    let mut test = start(plain());
    asked(&mut test).await;
    test.commands = None;
    test.expect("signal SIGTERM\n").await;
    test.end();
    assert!(test.down().await);
}

#[tokio::test]
async fn an_answer_cannot_add_a_line() {
    for bad in ["1\nsignal SIGHUP", "1\r", "1\0", ""] {
        let mut test = start(plain());
        asked(&mut test).await;
        test.command(code(bad)).await;
        // Nothing of it is written: the next line is the stop.
        assert_eq!(test.failed().await, "internal", "{bad:?}");
    }
}

#[tokio::test]
async fn a_static_code_is_sent_once() {
    let text = "SCRV1:cGxhbnRlZA==:MTIzNDU2";
    let spec = spec(serde_json::json!({
        "challenge": {"text": "Code?", "echo": false, "concat": false}
    }));
    let mut test = start(request(spec, "alice", text, "key"));
    test.open().await;
    test.say(">PASSWORD:Need 'Auth' username/password SC:0,Code?\n")
        .await;
    test.expect(&format!(
        "username \"Auth\" \"alice\"\npassword \"Auth\" \"{text}\"\n"
    ))
    .await;
    test.up().await;
    test.say(">STATE:2,RECONNECTING,ping-restart,,,,,\n>PASSWORD:Need 'Auth' username/password SC:0,Code?\n")
        .await;
    assert_eq!(test.failed().await, "needs-sign-in");
}

#[tokio::test]
async fn a_line_that_is_too_long_ends_the_session() {
    // The longest one is still read.
    let mut test = start(plain());
    test.open().await;
    let filler = "x".repeat(LINE - ">LOG:".len());
    test.say(&format!(">LOG:{filler}\n{NEED}")).await;
    test.expect(AUTH).await;
    test.up().await;
    // More without an end, and the client still writes.
    test.say(&format!(">LOG:x{filler}")).await;
    assert_eq!(test.failed().await, "lost");
}

#[tokio::test]
async fn a_client_that_is_slow_to_connect_can_be_cancelled() {
    for obeys in [true, false] {
        let mut test = start_with(
            plain(),
            Setup {
                connects: false,
                obeys,
                limits: Limits {
                    interrupt: Duration::from_millis(100),
                    ..Limits::default()
                },
            },
        );
        test.stop().await;
        // It was never released, so it changed nothing even if it had to be killed.
        assert!(test.down().await);
        assert_eq!(test.interrupts.load(SeqCst), 1);
    }
    let mut test = start_with(
        plain(),
        Setup {
            connects: false,
            limits: Limits {
                start: Duration::from_millis(100),
                ..Limits::default()
            },
            ..Setup::default()
        },
    );
    assert!(matches!(test.next().await, FromBroker::Failed { code } if code == "activation"));
}

#[tokio::test]
async fn the_stop_goes_from_management_to_interrupt_to_kill() {
    let short = || Limits {
        settle: Duration::from_millis(100),
        terminate: Duration::from_millis(100),
        interrupt: Duration::from_millis(100),
        ..Limits::default()
    };
    // Ignores the management interface; then also the interrupt.
    for (obeys, clean) in [(true, true), (false, false)] {
        let setup = || Setup {
            obeys,
            limits: short(),
            ..Setup::default()
        };
        let mut test = start_with(plain(), setup());
        test.open().await;
        test.up().await;
        test.stop().await;
        test.expect("signal SIGTERM\n").await;
        assert_eq!(test.down().await, clean);
        assert_eq!(test.interrupts.load(SeqCst), 1);

        // The same after a failure: what may be left matters more than the reason.
        let mut test = start_with(plain(), setup());
        test.open().await;
        test.say(">PASSWORD:Verification Failed: 'Auth'\n").await;
        let expected = if clean { "rejected" } else { "cleanup" };
        assert!(matches!(test.next().await, FromBroker::Failed { code } if code == expected));
    }
}

#[tokio::test]
async fn a_stop_waits_for_a_client_that_changes_routes() {
    let mut test = start(plain());
    test.open().await;
    test.say(">STATE:1,ASSIGN_IP,,10.72.1.2,,,,\n").await;
    test.stage(Stage::Configuring).await;
    test.stop().await;
    // Nothing is sent before it has finished.
    let early = timeout(Duration::from_millis(200), test.expect("signal SIGTERM\n")).await;
    assert!(early.is_err());
    test.say(">STATE:1,ADD_ROUTES,,,,,,\n>STATE:1,CONNECTED,SUCCESS,10.72.1.2,192.0.2.10,1194,,\n")
        .await;
    test.expect("signal SIGTERM\n").await;
    test.end();
    assert!(test.down().await);

    // It never finishes, so nobody knows what it left.
    let limits = Limits {
        settle: Duration::from_millis(100),
        ..Limits::default()
    };
    let mut test = start_with(
        plain(),
        Setup {
            limits,
            ..Setup::default()
        },
    );
    test.open().await;
    test.say(">STATE:1,ASSIGN_IP,,10.72.1.2,,,,\n").await;
    test.stage(Stage::Configuring).await;
    test.stop().await;
    test.expect("signal SIGTERM\n").await;
    test.end();
    assert!(!test.down().await);
}

#[tokio::test]
async fn a_stop_does_not_wait_for_the_server_or_a_client_that_gave_up() {
    // Far longer than the test waits, so only the client's own words can end the wait.
    let patient = || Setup {
        limits: Limits {
            settle: Duration::from_secs(60),
            ..Limits::default()
        },
        ..Setup::default()
    };
    // The server still decides on the sign-in: nothing is changed, so no wait at all.
    let mut test = start_with(plain(), patient());
    test.open().await;
    test.say(">STATE:1,GET_CONFIG,,,,,,\n").await;
    test.stage(Stage::Configuring).await;
    test.stop().await;
    test.expect("signal SIGTERM\n").await;
    test.end();
    assert!(test.down().await);

    for gave_up in [
        "RECONNECTING,connection-reset",
        "EXITING,exit-with-notification",
    ] {
        let mut test = start_with(plain(), patient());
        test.open().await;
        test.say(">STATE:1,ASSIGN_IP,,10.72.1.2,,,,\n").await;
        test.stage(Stage::Configuring).await;
        test.stop().await;
        test.say(&format!(">STATE:1,{gave_up},,,,,\n")).await;
        test.expect("signal SIGTERM\n").await;
        test.end();
        assert!(test.down().await, "{gave_up}");
    }
}

#[tokio::test]
async fn a_client_that_crashes_is_not_a_clean_end() {
    let mut test = start(plain());
    test.open().await;
    test.up().await;
    let pid = std::fs::read_to_string(test.folder.path().join("pid")).unwrap();
    let killed = Command::new("/bin/sh")
        .args(["-c", "kill -s SEGV \"$0\"", pid.trim()])
        .status();
    assert!(killed.await.unwrap().success());
    test.peer = None;
    assert!(matches!(test.next().await, FromBroker::Failed { code } if code == "cleanup"));
}

#[tokio::test]
async fn only_the_client_itself_gets_the_management_socket() {
    let own = std::process::id();
    let base = tempfile::tempdir().unwrap();
    for (pid, accepted) in [(own, true), (own + 1, false)] {
        let door = Socket::open(base.path()).unwrap();
        let address = door.address();
        assert_eq!(address[1], "unix");
        let path = PathBuf::from(&address[0]);
        use std::os::unix::fs::PermissionsExt;
        let folder = std::fs::metadata(path.parent().unwrap()).unwrap();
        assert_eq!(folder.permissions().mode() & 0o777, 0o700);
        let _client = tokio::net::UnixStream::connect(&path).await.unwrap();
        assert_eq!(door.accept(pid).await.is_ok(), accepted);
        // The folder goes with the listener.
        assert!(!path.parent().unwrap().exists());
    }
}
