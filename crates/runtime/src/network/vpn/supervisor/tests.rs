use super::*;
use crate::{
    credentials,
    network::{
        Action, Refusal,
        profiles::approve,
        vpn::{Routing, TunnelInfo},
    },
    ssh::Prompt,
};
use futures_util::future::BoxFuture;
use std::{
    collections::VecDeque,
    sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering::SeqCst},
};

/// Planted in every secret.
const MARK: &str = "planted";

/// Moved by hand.
pub(super) struct Time {
    base: Instant,
    wall: SystemTime,
    /// Passed time, and how much more of it the computer slept.
    passed: watch::Sender<(Duration, Duration)>,
    sleepers: AtomicUsize,
}
impl Time {
    pub(super) fn now(&self) -> Instant {
        self.base + self.passed.borrow().0
    }
    pub(super) fn wall(&self) -> SystemTime {
        let (passed, slept) = *self.passed.borrow();
        self.wall + passed + slept
    }
    pub(super) async fn sleep_until(&self, at: Instant) {
        struct Awake<'a>(&'a AtomicUsize);
        impl Drop for Awake<'_> {
            fn drop(&mut self) {
                self.0.fetch_sub(1, SeqCst);
            }
        }
        self.sleepers.fetch_add(1, SeqCst);
        let _awake = Awake(&self.sleepers);
        let mut passed = self.passed.subscribe();
        let _ = passed.wait_for(|(p, _)| self.base + *p >= at).await;
    }
}

/// What a backend was given.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Seen {
    password: Option<String>,
    passphrase: Option<String>,
    session: bool,
    silent: bool,
    trusted: usize,
    pins: usize,
    material: bool,
}
type Connected = Result<Box<dyn Tunnel>, VpnError>;
enum Step {
    Fail(VpnError),
    Up(Fake),
    Hang,
    Run(Box<dyn FnOnce(Attempt) -> BoxFuture<'static, Connected> + Send>),
}
fn run<F: Future<Output = Connected> + Send + 'static>(
    step: impl FnOnce(Attempt) -> F + Send + 'static,
) -> Step {
    Step::Run(Box::new(move |attempt| Box::pin(step(attempt))))
}

/// Plays its steps in order. Without one, an attempt hangs.
#[derive(Clone, Default)]
struct Script(Arc<Played>);
#[derive(Default)]
struct Played {
    steps: Mutex<VecDeque<Step>>,
    seen: Mutex<Vec<Seen>>,
    /// Attempts that were dropped before they ended.
    dropped: AtomicUsize,
}
impl VpnBackend for Script {
    async fn connect(&self, attempt: Attempt) -> Connected {
        struct Open<'a>(&'a AtomicUsize, bool);
        impl Drop for Open<'_> {
            fn drop(&mut self) {
                self.0.fetch_add(usize::from(self.1), SeqCst);
            }
        }
        let text = |p: &Option<Password>| p.as_ref().map(|p| p.0.clone());
        lock(&self.0.seen).push(Seen {
            password: text(&attempt.login.password),
            passphrase: text(&attempt.login.passphrase),
            session: attempt.session.is_some(),
            silent: attempt.ask.interaction == Interaction::Silent,
            trusted: attempt.trusted_once.len(),
            pins: attempt.login.pins.len(),
            material: attempt.material.is_some(),
        });
        let mut open = Open(&self.0.dropped, true);
        let step = lock(&self.0.steps).pop_front().unwrap_or(Step::Hang);
        let result = match step {
            Step::Fail(error) => Err(error),
            Step::Up(tunnel) => Ok(Box::new(tunnel) as Box<dyn Tunnel>),
            Step::Hang => {
                attempt.stage.send_replace(Stage::Configuring);
                std::future::pending().await
            }
            Step::Run(step) => step(attempt).await,
        };
        open.1 = false;
        result
    }
}

struct Fake {
    events: mpsc::UnboundedReceiver<TunnelEvent>,
    control: Arc<Control>,
}
struct Control {
    events: mpsc::UnboundedSender<TunnelEvent>,
    received: AtomicU64,
    stops: Mutex<Vec<bool>>,
    unclean: AtomicBool,
    session: AtomicBool,
    dropped: AtomicBool,
    routing: Mutex<Option<Routing>>,
}
fn tunnel() -> (Fake, Arc<Control>) {
    let (sender, events) = mpsc::unbounded_channel();
    let control = Arc::new(Control {
        events: sender,
        received: AtomicU64::new(1),
        stops: Mutex::default(),
        unclean: AtomicBool::new(false),
        session: AtomicBool::new(false),
        dropped: AtomicBool::new(false),
        routing: Mutex::default(),
    });
    let fake = Fake {
        events,
        control: control.clone(),
    };
    (fake, control)
}
impl Control {
    fn send(&self, event: TunnelEvent) {
        self.events.send(event).ok().unwrap();
    }
    fn stops(&self) -> Vec<bool> {
        lock(&self.stops).clone()
    }
}
impl Drop for Fake {
    fn drop(&mut self) {
        self.control.dropped.store(true, SeqCst);
    }
}
impl Tunnel for Fake {
    fn info(&self) -> TunnelInfo {
        TunnelInfo {
            address: Some("10.8.0.2".parse().unwrap()),
            address6: None,
            server: "192.0.2.1:443".into(),
            interface: None,
            routing: *lock(&self.control.routing),
        }
    }
    fn next(&mut self) -> BoxFuture<'_, TunnelEvent> {
        Box::pin(async {
            match self.events.recv().await {
                Some(event) => event,
                None => std::future::pending().await,
            }
        })
    }
    fn traffic(&self) -> Option<(u64, u64)> {
        Some((self.control.received.load(SeqCst), 7))
    }
    fn stop(self: Box<Self>, keep_session: bool) -> BoxFuture<'static, Result<(), VpnError>> {
        lock(&self.control.stops).push(keep_session);
        let unclean = self.control.unclean.load(SeqCst);
        Box::pin(async move {
            if unclean {
                Err(VpnError::Cleanup)
            } else {
                Ok(())
            }
        })
    }
    fn session(&self) -> Option<Session> {
        let text = || zeroize::Zeroizing::new(format!("{MARK}-cookie"));
        self.control.session.load(SeqCst).then(|| Session {
            cookie: text(),
            connect_url: text(),
            fingerprint: text(),
            resolve: None,
        })
    }
}

struct Lab {
    dir: tempfile::TempDir,
    store: Store,
    manager: Manager,
    time: Arc<Time>,
    script: Script,
    local: Arc<Mutex<Option<IpAddr>>>,
    /// Names that were looked up.
    looked: Arc<Mutex<Vec<String>>>,
}
fn openconnect(name: &str) -> NetworkSpec {
    serde_json::from_value(serde_json::json!({
        "name": name, "kind": "openconnect", "gateway": "192.0.2.1:443",
        "protocol": "anyconnect", "username": "tester"
    }))
    .unwrap()
}
fn openvpn(name: &str) -> NetworkSpec {
    serde_json::from_value(serde_json::json!({
        "name": name, "kind": "openvpn", "username": "tester",
        "openvpn": {
            "remotes": [{"host": "192.0.2.1", "port": 1194, "proto": "udp"}],
            "needs": ["ca"], "password": true, "routing": "all",
            "options": {"remote-cert-tls": "server"}
        }
    }))
    .unwrap()
}
impl Lab {
    async fn new() -> Self {
        Self::with(false).await
    }
    /// `guessed`: interruptions are found as on Linux.
    async fn with(guessed: bool) -> Self {
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("test.db");
        let store = Store::open(&db).await.unwrap();
        let time = Arc::new(Time {
            base: Instant::now(),
            wall: SystemTime::now(),
            passed: watch::Sender::default(),
            sleepers: AtomicUsize::new(0),
        });
        let local = Arc::new(Mutex::new(Some("198.51.100.1".parse().unwrap())));
        let address = local.clone();
        let looked = Arc::new(Mutex::new(vec![]));
        let names = looked.clone();
        let system = System {
            clock: Clock {
                manual: Some(time.clone()),
            },
            resolve: Box::new(move |name| {
                let address = name.parse().ok();
                lock(&names).push(name);
                Box::pin(std::future::ready(address))
            }),
            local: Box::new(move |_| *lock(&address)),
            guessed,
            setup: Some(Setup::default()),
        };
        let script = Script::default();
        let backend = script.clone();
        let mut manager = Manager::new(&db, true, true);
        manager.supervisor = Supervisor::new(system, move |_, _| backend.clone());
        Self {
            dir,
            store,
            manager,
            time,
            script,
            local,
            looked,
        }
    }
    async fn save(&self, spec: NetworkSpec) -> NetworkProfile {
        self.store.save_network_profile(None, spec).await.unwrap()
    }
    fn play(&self, step: Step) {
        lock(&self.script.0.steps).push_back(step);
    }
    fn up(&self) -> Arc<Control> {
        let (fake, control) = tunnel();
        self.play(Step::Up(fake));
        control
    }
    fn seen(&self) -> Vec<Seen> {
        lock(&self.script.0.seen).clone()
    }
    fn passwords(&self) -> Vec<Option<String>> {
        self.seen().into_iter().map(|s| s.password).collect()
    }
    fn request(profile: &NetworkProfile, password: Option<&str>) -> Connect {
        Connect {
            id: profile.id.clone(),
            revision: profile.revision.clone(),
            password: password.map(|p| Password(p.into())),
            passphrase: None,
            remember: false,
            replace: false,
            review: None,
        }
    }
    async fn connect(&self, profile: &NetworkProfile, password: Option<&str>) {
        let request = Self::request(profile, password);
        self.manager
            .vpn_connect(&self.store, request)
            .await
            .unwrap();
    }
    async fn remember(&self, profile: &NetworkProfile, password: &str) {
        let password = Password(password.into());
        let permit = Permit::default();
        let (store, db) = (&self.store, &self.manager.db);
        vault::remember(store, db, profile, Some(&password), &[], &permit)
            .await
            .unwrap();
    }
    async fn rejected(&self, id: &str) -> bool {
        self.store.vpn_options().await.unwrap()[id].rejected
    }
    fn status(&self) -> VpnStatus {
        self.manager.vpn_status().borrow().clone().unwrap()
    }
    fn stage(&self) -> Stage {
        self.status().stage
    }
    fn code(&self) -> Option<&'static str> {
        self.status().error.map(|e| e.code)
    }
    async fn until(&self, what: &str, done: impl Fn(&VpnStatus) -> bool) -> VpnStatus {
        let mut status = self.manager.vpn_status();
        let wait = status.wait_for(|s| s.as_ref().is_some_and(&done));
        let found = timeout(seconds(20), wait).await;
        match found {
            Ok(found) => found.unwrap().clone().unwrap(),
            Err(_) => panic!("{what}: still {:?} {:?}", self.stage(), self.code()),
        }
    }
    async fn reach(&self, stage: Stage) -> VpnStatus {
        self.until(&format!("{stage:?}"), |s| s.stage == stage)
            .await
    }
    /// Everything that can happen now has happened, and the task waits for time.
    async fn settled(&self) {
        for _ in 0..2000 {
            for _ in 0..10 {
                tokio::task::yield_now().await;
            }
            if self.time.sleepers.load(SeqCst) > 0 {
                return;
            }
            tokio::time::sleep(Duration::from_millis(1)).await;
        }
        panic!("the supervisor does not wait for time: {:?}", self.stage());
    }
    /// Second by second.
    async fn pass(&self, seconds_: u64) {
        for _ in 0..seconds_ {
            self.settled().await;
            self.time.passed.send_modify(|(p, _)| *p += seconds(1));
        }
        self.settled().await;
    }
    /// The same for a run that ends by itself.
    async fn pass_until(&self, stage: Stage) {
        for _ in 0..20_000 {
            if self.stage() == stage {
                return;
            }
            if self.time.sleepers.load(SeqCst) > 0 {
                self.time.passed.send_modify(|(p, _)| *p += seconds(1));
            }
            tokio::time::sleep(Duration::from_millis(1)).await;
        }
        panic!("{stage:?}: still {:?} {:?}", self.stage(), self.code());
    }
    async fn question(&self) -> Prompt {
        for _ in 0..5000 {
            if let Some(prompt) = self.manager.prompts.list().pop() {
                return prompt;
            }
            tokio::time::sleep(Duration::from_millis(1)).await;
        }
        panic!("no question: {:?} {:?}", self.stage(), self.code());
    }
    async fn answer(&self, json: serde_json::Value) {
        let prompt = self.question().await;
        let answer = serde_json::from_value(json).ok().unwrap();
        self.manager.prompts.answer(&prompt.id, answer).unwrap();
    }
    /// As another device would have changed it.
    async fn sync(&self, profile: &NetworkProfile, spec: &NetworkSpec) -> NetworkProfile {
        use rs_termix_sync::{Network, Settings, Snapshot};
        let (local, base) = self.store.sync_state("repo").await.unwrap();
        let mut networks: Vec<Network> = local.networks().to_vec();
        let network = networks.iter_mut().find(|n| n.id == profile.id);
        let json = serde_json::to_value(spec).unwrap();
        network.unwrap().spec = serde_json::from_value(json).unwrap();
        let merged = Snapshot::with_workspace(
            local.profiles().to_vec(),
            local.bookmarks().clone(),
            local.scripts().to_vec(),
            networks,
            Settings::default(),
        )
        .unwrap();
        self.store
            .apply_sync("repo", &local, base.as_deref(), &merged, b"base")
            .await
            .unwrap();
        let profiles = self.store.list_network_profiles().await.unwrap().profiles;
        profiles.into_iter().find(|p| p.id == profile.id).unwrap()
    }
}
fn ask_password(retry: bool) -> PromptKind {
    PromptKind::Password {
        retry,
        can_remember: true,
    }
}
fn secret(value: &str, remember: bool) -> serde_json::Value {
    serde_json::json!({"type": "secret", "value": value, "remember": remember})
}
/// An attempt whose teardown takes until the sender says whether it was clean.
fn leaves(clean: oneshot::Receiver<bool>) -> Step {
    struct Leave(watch::Sender<Stage>, Option<oneshot::Receiver<bool>>);
    impl Drop for Leave {
        fn drop(&mut self) {
            let (stage, clean) = (self.0.clone(), self.1.take().unwrap());
            tokio::spawn(async move {
                if clean.await != Ok(true) {
                    stage.send_replace(Stage::Failed);
                }
            });
        }
    }
    run(async move |attempt: Attempt| {
        let _leave = Leave(attempt.stage.clone(), Some(clean));
        attempt.stage.send_replace(Stage::Configuring);
        std::future::pending().await
    })
}
/// A moment in which nothing may happen.
async fn a_moment() {
    tokio::time::sleep(Duration::from_millis(50)).await;
}
fn code_prompt() -> PromptKind {
    PromptKind::Interactive {
        title: String::new(),
        instructions: String::new(),
        fields: vec![],
    }
}
fn boxed(fake: Fake) -> Connected {
    Ok(Box::new(fake))
}

#[tokio::test]
async fn a_connection_shows_what_it_is_and_ends_on_disconnect() {
    let lab = Lab::new().await;
    let vpn = lab.save(openconnect("Office")).await;
    let control = lab.up();
    lab.connect(&vpn, Some("planted-typed")).await;
    let status = lab.reach(Stage::Connected).await;
    assert_eq!((&*status.id, &*status.name), (&*vpn.id, "Office"));
    assert_eq!(status.address.as_deref(), Some("10.8.0.2"));
    assert_eq!(status.server.as_deref(), Some("192.0.2.1:443"));
    assert!(status.since.is_some() && status.error.is_none() && !status.asking);
    assert_eq!(lab.passwords(), [Some("planted-typed".into())]);

    // Bytes are counted only while somebody looks.
    lab.pass(10).await;
    assert_eq!(lab.status().bytes_in, None);
    lab.manager.vpn_traffic(true);
    lab.until("bytes", |s| s.bytes_in == Some(1) && s.bytes_out == Some(7))
        .await;
    control.received.store(50, SeqCst);
    lab.pass(2).await;
    assert_eq!(lab.status().bytes_in, Some(50));
    lab.manager.vpn_traffic(false);
    lab.manager.vpn_polled();
    control.received.store(60, SeqCst);
    lab.pass(4).await;
    assert_eq!(lab.status().bytes_in, Some(60));
    lab.pass(8).await;
    control.received.store(70, SeqCst);
    lab.pass(10).await;
    assert_eq!(lab.status().bytes_in, Some(60));

    lab.manager.vpn_disconnect("another").await.unwrap();
    assert_eq!(lab.stage(), Stage::Connected);
    lab.manager.vpn_disconnect(&vpn.id).await.unwrap();
    assert_eq!(lab.stage(), Stage::Off);
    assert_eq!(control.stops(), [false]);
    // Disconnect also forgets what was typed.
    lab.up();
    lab.connect(&vpn, None).await;
    lab.reach(Stage::Connected).await;
    assert_eq!(lab.passwords()[1], None);

    lab.manager.shutdown().await;
    let refused = lab
        .manager
        .vpn_connect(&lab.store, Lab::request(&vpn, None));
    assert!(refused.await.is_err());
}

#[tokio::test]
async fn first_attempts_fail_and_later_ones_retry_only_network_errors() {
    use VpnError::*;
    let errors = [
        (Cancelled, None),
        (PromptTimeout, Some(false)),
        (NeedsSignIn(Need::Code), Some(false)),
        (NeedsSignIn(Need::Certificate), Some(false)),
        (ApprovalNeeded, Some(false)),
        (Rejected, Some(false)),
        (PassphraseWrong, Some(false)),
        (CertificateRefused, Some(false)),
        (CertificateChanged, Some(false)),
        (CertificateNeeded, Some(false)),
        (SsoUnsupported, Some(false)),
        (ChallengeUnsupported, Some(false)),
        (PromptUnknown("text".into()), Some(false)),
        (Dns, Some(true)),
        (Refused, Some(true)),
        (Unreachable, Some(true)),
        (Timeout, Some(true)),
        (Tls, Some(false)),
        (Lost, Some(true)),
        (Activation, Some(false)),
        (PluginOutdated, Some(false)),
        (Configuration, Some(false)),
        (Permission, Some(false)),
        (ClientMissing(setup::NO_NETWORK_MANAGER), Some(false)),
        (MaterialMissing, Some(false)),
        (KeyLocked, Some(false)),
        (KeyAccess, Some(false)),
        (ProfileChanged, Some(false)),
        (Cleanup, Some(false)),
        (Internal, Some(false)),
    ];
    let lab = Lab::new().await;
    let vpn = lab.save(openconnect("Office")).await;
    let sign_in = |code: &str, silent: bool| {
        ["needs-sign-in", "approval-needed", "certificate-unknown"].contains(&code)
            || silent && ["certificate-changed", "rejected", "profile-changed"].contains(&code)
    };
    for (error, again) in errors {
        let code = error.code();
        let ended = |silent| {
            if sign_in(code, silent) {
                Stage::NeedsSignIn
            } else {
                Stage::Failed
            }
        };
        lab.play(Step::Fail(error.clone()));
        lab.connect(&vpn, None).await;
        let status = lab.until(code, |s| s.error.is_some()).await;
        assert_eq!(status.stage, ended(false), "first {code}");
        assert_eq!(status.error.unwrap().code, code);

        // The loss of a tunnel. None: somebody stopped it on purpose.
        let control = lab.up();
        lab.connect(&vpn, None).await;
        lab.reach(Stage::Connected).await;
        control.send(TunnelEvent::Lost(error.clone()));
        let status = lab
            .until(code, |s| {
                s.stage != Stage::Connected
                    && s.since.is_none()
                    && (s.error.is_some() || s.stage == Stage::Off)
            })
            .await;
        let expected = match again {
            None => Stage::Off,
            Some(true) => Stage::Reconnecting,
            Some(false) => ended(true),
        };
        assert_eq!(status.stage, expected, "lost {code}");
        if again == Some(true) {
            // The same from an attempt of the loop.
            lab.play(Step::Fail(error));
            while lab.status().attempt < 2 {
                lab.pass(1).await;
            }
            let status = lab.until(code, |s| s.attempt == 2).await;
            assert_eq!(status.error.unwrap().code, code);
        }
        lab.manager.vpn_disconnect(&vpn.id).await.unwrap();
        lock(&lab.script.0.steps).clear();
    }
}

#[tokio::test]
async fn waits_grow_reset_after_a_minute_and_end_early_when_the_network_is_back() {
    let lab = Lab::new().await;
    let vpn = lab.save(openconnect("Office")).await;
    let control = lab.up();
    lab.connect(&vpn, Some("planted")).await;
    lab.reach(Stage::Connected).await;
    lab.pass(59).await;
    control.send(TunnelEvent::Lost(VpnError::Lost));
    for (attempt, step) in [1, 2, 5, 10, 20, 30, 60, 60, 60u64].into_iter().enumerate() {
        let attempt = attempt as u32 + 1;
        let status = lab
            .until("a wait", |s| {
                s.attempt == attempt && s.retry_in_ms.is_some()
            })
            .await;
        let wait = status.retry_in_ms.unwrap();
        assert!((step * 800..=step * 1200).contains(&wait), "{step}: {wait}");
        assert_eq!(status.stage, Stage::Reconnecting);
        lab.play(Step::Fail(VpnError::Unreachable));
        let mut passed = 0;
        while lab.seen().len() == attempt as usize {
            lab.pass(1).await;
            passed += 1;
        }
        assert_eq!(passed, wait.div_ceil(1000), "{step}");
    }
    let seen = lab.seen().len();
    let status = lab
        .until("the next wait", |s| s.retry_in_ms.is_some())
        .await;
    assert_eq!(status.error.unwrap().code, "unreachable");

    // Another address, a sleep and the hook each end the wait of a minute.
    *lock(&lab.local) = None;
    lab.pass(4).await;
    assert_eq!(lab.seen().len(), seen, "no address is no reason to try");
    lab.play(Step::Fail(VpnError::Unreachable));
    *lock(&lab.local) = Some("198.51.100.2".parse().unwrap());
    lab.pass(3).await;
    assert_eq!(lab.seen().len(), seen + 1);
    lab.play(Step::Fail(VpnError::Unreachable));
    lab.time.passed.send_modify(|(_, s)| *s += seconds(600));
    lab.pass(3).await;
    assert_eq!(lab.seen().len(), seen + 2);
    lab.settled().await;
    let short = lab.up();
    lab.manager.resumed();
    lab.reach(Stage::Connected).await;
    assert_eq!(lab.seen().len(), seen + 3);
    assert_eq!(lab.status().attempt, 0);

    // A short connection goes on with the long waits, one of a minute starts again.
    short.send(TunnelEvent::Lost(VpnError::Lost));
    let status = lab.until("a wait", |s| s.retry_in_ms.is_some()).await;
    assert!(status.attempt > 9 && status.retry_in_ms.unwrap() >= 48_000);
    let long = lab.up();
    lab.pass(75).await;
    lab.reach(Stage::Connected).await;
    lab.pass(61).await;
    long.send(TunnelEvent::Lost(VpnError::Lost));
    let status = lab.until("a wait", |s| s.retry_in_ms.is_some()).await;
    assert!(status.attempt == 1 && status.retry_in_ms.unwrap() <= 1200);
    assert!(lab.seen().iter().skip(1).all(|s| s.silent));
    assert!(
        lab.passwords()
            .iter()
            .all(|p| p.as_deref() == Some("planted"))
    );
}

#[tokio::test]
async fn reconnecting_can_be_turned_off_and_one_rejection_stops_it() {
    let lab = Lab::new().await;
    let vpn = lab.save(openconnect("Office")).await;
    lab.store
        .set_vpn_options(&vpn.id, false, false)
        .await
        .unwrap();
    let control = lab.up();
    lab.connect(&vpn, Some("planted")).await;
    lab.reach(Stage::Connected).await;
    control.send(TunnelEvent::Lost(VpnError::Lost));
    lab.reach(Stage::Failed).await;
    assert_eq!(lab.code(), Some("lost"));

    lab.store
        .set_vpn_options(&vpn.id, true, false)
        .await
        .unwrap();
    let control = lab.up();
    lab.connect(&vpn, None).await;
    lab.reach(Stage::Connected).await;
    lab.play(Step::Fail(VpnError::Rejected));
    control.send(TunnelEvent::Lost(VpnError::Lost));
    lab.pass_until(Stage::NeedsSignIn).await;
    assert_eq!(
        (lab.stage(), lab.code()),
        (Stage::NeedsSignIn, Some("rejected"))
    );
    assert_eq!(lab.seen().len(), 3);
    // The typed one is gone as well.
    lab.connect(&vpn, None).await;
    lab.until("the next attempt", |_| lab.seen().len() == 4)
        .await;
    assert_eq!(lab.passwords()[3], None);
}

#[tokio::test]
async fn a_refused_saved_password_is_never_sent_again() {
    let lab = Lab::new().await;
    let vpn = lab.save(openconnect("Office")).await;
    lab.remember(&vpn, "planted-old").await;
    lab.store
        .set_vpn_options(&vpn.id, true, true)
        .await
        .unwrap();

    // Silent, on launch.
    lab.play(Step::Fail(VpnError::Rejected));
    lab.manager.vpn_launch(&lab.store).await;
    lab.reach(Stage::NeedsSignIn).await;
    assert_eq!(lab.code(), Some("rejected"));
    assert!(lab.rejected(&vpn.id).await);
    // The next start does not contact the server.
    lab.manager.vpn_launch(&lab.store).await;
    lab.until("sign-in", |s| {
        s.stage == Stage::NeedsSignIn && s.error.as_ref().is_some_and(|e| e.code == "needs-sign-in")
    })
    .await;
    assert_eq!(lab.passwords(), [Some("planted-old".into())]);

    // A click asks at once. An answer that is not remembered leaves the old one refused.
    lab.play(run(async |attempt: Attempt| {
        assert!(attempt.login.password.is_none());
        let answer = attempt.ask.ask(Need::Password, ask_password(false)).await?;
        assert!(matches!(answer, Answer::Secret { .. }));
        boxed(tunnel().0)
    }));
    lab.connect(&vpn, None).await;
    lab.until("asking", |s| s.asking).await;
    let prompt = lab.question().await;
    assert_eq!(prompt.profile_id.as_deref(), Some(&*vpn.id));
    assert!(prompt.host_id.is_none() && prompt.target == "Office · 192.0.2.1:443");
    lab.answer(secret("planted-new", false)).await;
    assert!(!lab.reach(Stage::Connected).await.asking);
    lab.settled().await;
    assert!(lab.rejected(&vpn.id).await);
    lab.manager.vpn_disconnect(&vpn.id).await.unwrap();

    // Asked again and remembered: the refusal is over, and the new one is used.
    lab.play(run(async |attempt: Attempt| {
        attempt.ask.ask(Need::Password, ask_password(false)).await?;
        boxed(tunnel().0)
    }));
    lab.connect(&vpn, None).await;
    lab.answer(secret("planted-new", true)).await;
    lab.reach(Stage::Connected).await;
    for _ in 0..2000 {
        if !lab.rejected(&vpn.id).await {
            break;
        }
        tokio::time::sleep(Duration::from_millis(1)).await;
    }
    assert!(!lab.rejected(&vpn.id).await);
    lab.manager.vpn_disconnect(&vpn.id).await.unwrap();
    lab.up();
    lab.manager.vpn_launch(&lab.store).await;
    lab.reach(Stage::Connected).await;
    assert_eq!(
        lab.passwords().last().unwrap().as_deref(),
        Some("planted-new")
    );
    lab.manager.vpn_disconnect(&vpn.id).await.unwrap();

    // Refused in the middle of an attempt that the user then cancels.
    lab.play(run(async |attempt: Attempt| {
        attempt.ask.ask(Need::Password, ask_password(true)).await?;
        boxed(tunnel().0)
    }));
    lab.connect(&vpn, None).await;
    lab.question().await;
    lab.manager.vpn_disconnect(&vpn.id).await.unwrap();
    assert!(lab.manager.prompts.list().is_empty());
    assert!(lab.rejected(&vpn.id).await);
}

#[tokio::test]
async fn one_wrong_code_does_not_accuse_the_saved_password_but_two_do() {
    let lab = Lab::new().await;
    let vpn = lab.save(openconnect("Office")).await;
    lab.remember(&vpn, "planted-saved").await;
    for (seen, accused) in [(1, false), (2, true)] {
        lab.play(run(async |attempt: Attempt| {
            attempt.ask.ask(Need::Code, code_prompt()).await?;
            Err(VpnError::Rejected)
        }));
        lab.connect(&vpn, None).await;
        lab.answer(serde_json::json!({"type": "fields", "values": []}))
            .await;
        lab.reach(Stage::Failed).await;
        assert_eq!(lab.code(), Some("rejected"));
        assert_eq!(lab.seen().len(), seen);
        assert_eq!(lab.rejected(&vpn.id).await, accused);
    }
    // The server may have refused the password behind the code, so it is not sent again.
    lab.connect(&vpn, None).await;
    lab.reach(Stage::Configuring).await;
    let saved = Some("planted-saved".to_owned());
    assert_eq!(lab.passwords(), [saved.clone(), saved, None]);
}

#[tokio::test]
async fn a_password_refused_after_connecting_is_not_sent_again() {
    // From the keyring, and typed with its save finished or still waiting.
    for (typed, waiting) in [(false, false), (true, false), (true, true)] {
        let lab = Lab::new().await;
        let vpn = lab.save(openconnect("Office")).await;
        lab.store
            .set_vpn_options(&vpn.id, true, true)
            .await
            .unwrap();
        let control = lab.up();
        if typed {
            let request = Connect {
                remember: true,
                ..Lab::request(&vpn, Some("planted-old"))
            };
            lab.manager.vpn_connect(&lab.store, request).await.unwrap();
        } else {
            lab.remember(&vpn, "planted-old").await;
            lab.connect(&vpn, None).await;
        }
        lab.reach(Stage::Connected).await;
        if typed && !waiting {
            for _ in 0..2000 {
                if !lab.store.vpn_logins().await.unwrap().is_empty() {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(1)).await;
            }
        }
        control.send(TunnelEvent::Lost(VpnError::Rejected));
        lab.reach(Stage::NeedsSignIn).await;
        assert_eq!(lab.code(), Some("rejected"));

        // Neither a click nor a start sends it.
        lab.connect(&vpn, None).await;
        lab.reach(Stage::Configuring).await;
        assert!(lab.rejected(&vpn.id).await);
        lab.manager.vpn_disconnect(&vpn.id).await.unwrap();
        lab.manager.vpn_launch(&lab.store).await;
        lab.reach(Stage::NeedsSignIn).await;
        assert_eq!(lab.code(), Some("needs-sign-in"));
        assert_eq!(lab.passwords(), [Some("planted-old".into()), None]);
    }
}

#[tokio::test]
async fn launch_needs_a_saved_sign_in_and_waits_for_the_network() {
    let lab = Lab::new().await;
    let vpn = lab
        .store
        .save_vpn(None, openvpn("Office"), |id| Ok(ca(id)))
        .await
        .unwrap();
    // Nobody asked for it.
    lab.manager.vpn_launch(&lab.store).await;
    assert!(lab.manager.vpn_status().borrow().is_none());
    lab.store
        .set_vpn_options(&vpn.id, true, true)
        .await
        .unwrap();
    lab.manager.vpn_launch(&lab.store).await;
    lab.reach(Stage::NeedsSignIn).await;
    assert_eq!(lab.code(), Some("needs-sign-in"));
    assert!(lab.seen().is_empty() && lab.manager.prompts.list().is_empty());

    lab.remember(&vpn, "planted-saved").await;
    lab.manager.supervisor.forget(&vpn.id);
    for error in [VpnError::Dns, VpnError::Unreachable, VpnError::Timeout] {
        lab.play(Step::Fail(error));
    }
    lab.up();
    lab.manager.vpn_launch(&lab.store).await;
    lab.pass_until(Stage::Connected).await;
    assert_eq!(lab.seen().len(), 4);
    assert!(
        lab.seen()
            .iter()
            .all(|s| s.silent && s.material && s.password.is_some())
    );
    lab.manager.vpn_disconnect(&vpn.id).await.unwrap();
    // Any other error ends it.
    lab.play(Step::Fail(VpnError::Refused));
    lab.manager.vpn_launch(&lab.store).await;
    lab.reach(Stage::Failed).await;

    // A server without VPN starts nothing.
    let off = Manager::new(&lab.manager.db, true, false);
    off.vpn_launch(&lab.store).await;
    assert!(off.vpn_status().borrow().is_none());
    let refused = off.vpn_connect(&lab.store, Lab::request(&vpn, None)).await;
    assert_eq!(refused, Err(ConnectRefusal::Unavailable(setup::DISABLED)));
}

fn ca(id: &str) -> rs_termix_core::MaterialChange {
    let mut bundle = Bundle::new();
    let text = b"-----BEGIN CERTIFICATE-----\nMAA=\n-----END CERTIFICATE-----\n";
    bundle
        .insert(rs_termix_core::vpn_material::Material::Ca, text)
        .unwrap();
    rs_termix_core::MaterialChange::Replace {
        kinds: vec!["ca".into()],
        ciphertext: material::seal(id, &bundle).unwrap(),
    }
}

#[tokio::test]
async fn silent_attempts_never_ask() {
    let lab = Lab::new().await;
    let vpn = lab.save(openconnect("Office")).await;
    let certificate = |changed| PromptKind::Certificate {
        server: "vpn.invalid".into(),
        port: Some(443),
        fingerprint: "pin-sha256:synthetic".into(),
        reason: "The certificate issuer is unknown.",
        changed,
        can_remember: true,
    };
    let cases = [
        (Need::Password, ask_password(true), "needs-sign-in"),
        (Need::Code, ask_password(false), "needs-sign-in"),
        (Need::Certificate, certificate(false), "certificate-unknown"),
        (
            Need::ChangedCertificate,
            certificate(true),
            "certificate-changed",
        ),
    ];
    for (need, kind, code) in cases {
        let control = lab.up();
        lab.connect(&vpn, None).await;
        lab.reach(Stage::Connected).await;
        lab.play(run(async move |attempt: Attempt| {
            attempt.ask.ask(need, kind).await?;
            panic!("asked");
        }));
        control.send(TunnelEvent::Lost(VpnError::Lost));
        lab.pass_until(Stage::NeedsSignIn).await;
        assert_eq!(lab.code(), Some(code));
        assert!(lab.manager.prompts.list().is_empty());
    }
}

#[tokio::test]
async fn one_vpn_at_a_time_with_a_confirmed_switch() {
    let lab = Lab::new().await;
    let a = lab.save(openconnect("A")).await;
    let b = lab.save(openconnect("B")).await;
    let control = lab.up();
    lab.connect(&a, None).await;
    lab.reach(Stage::Connected).await;
    let refused = lab
        .manager
        .vpn_connect(&lab.store, Lab::request(&b, None))
        .await;
    let active = ConnectRefusal::VpnActive {
        id: a.id.clone(),
        name: "A".into(),
    };
    assert_eq!(refused, Err(active));
    // The same one again changes nothing.
    lab.connect(&a, None).await;
    assert_eq!((lab.seen().len(), lab.stage()), (1, Stage::Connected));

    let second = lab.up();
    let switch = || Connect {
        replace: true,
        ..Lab::request(&b, None)
    };
    lab.manager.vpn_connect(&lab.store, switch()).await.unwrap();
    assert_eq!(control.stops(), [false]);
    assert!(control.dropped.load(SeqCst));
    lab.until("B", |s| s.id == b.id && s.stage == Stage::Connected)
        .await;

    // An unconfirmed teardown: nothing else starts.
    second.unclean.store(true, SeqCst);
    let back = Connect {
        replace: true,
        ..Lab::request(&a, None)
    };
    let refused = lab.manager.vpn_connect(&lab.store, back).await.unwrap_err();
    let text = VpnError::Cleanup.message().into_owned();
    assert_eq!(refused, ConnectRefusal::Invalid(text));
    assert_eq!(lab.seen().len(), 2);
    let status = lab.reach(Stage::Failed).await;
    assert_eq!((status.id, lab.code()), (b.id.clone(), Some("cleanup")));

    // Switch away from an attempt, and disconnect with an unconfirmed teardown.
    lab.connect(&a, None).await;
    lab.reach(Stage::Configuring).await;
    let last = lab.up();
    lab.manager.vpn_connect(&lab.store, switch()).await.unwrap();
    assert_eq!(lab.script.0.dropped.load(SeqCst), 1);
    lab.reach(Stage::Connected).await;
    last.unclean.store(true, SeqCst);
    assert!(lab.manager.vpn_disconnect(&b.id).await.is_err());
    lab.reach(Stage::Failed).await;
    assert_eq!(lab.code(), Some("cleanup"));
}

#[tokio::test]
async fn a_cancelled_attempt_is_torn_down_before_anything_else_starts() {
    for clean in [true, false] {
        let lab = Lab::new().await;
        let a = lab.save(openconnect("A")).await;
        let b = lab.save(openconnect("B")).await;
        let begin = async || {
            let (done, wait) = oneshot::channel();
            lab.play(leaves(wait));
            lab.connect(&a, None).await;
            lab.reach(Stage::Configuring).await;
            done
        };
        // Disconnect answers after the teardown, and says if it is not confirmed.
        let done = begin().await;
        let stop = lab.manager.vpn_disconnect(&a.id);
        tokio::pin!(stop);
        tokio::select! {
            _ = &mut stop => panic!("before the teardown"),
            () = a_moment() => (),
        }
        assert_eq!(lab.stage(), Stage::Disconnecting);
        done.send(clean).unwrap();
        assert_eq!(stop.await.is_ok(), clean);
        let after = if clean { Stage::Off } else { Stage::Failed };
        lab.reach(after).await;
        assert_eq!(lab.code(), (!clean).then_some("cleanup"));

        // Switch.
        let done = begin().await;
        lab.up();
        let request = Connect {
            replace: true,
            ..Lab::request(&b, None)
        };
        let switch = lab.manager.vpn_connect(&lab.store, request);
        tokio::pin!(switch);
        tokio::select! {
            _ = &mut switch => panic!("before the teardown"),
            () = a_moment() => (),
        }
        assert_eq!(lab.seen().len(), 2, "B started early");
        done.send(clean).unwrap();
        assert_eq!(switch.await.is_ok(), clean);
        if clean {
            lab.until("B", |s| s.id == b.id && s.stage == Stage::Connected)
                .await;
            lab.manager.vpn_disconnect(&b.id).await.unwrap();
        } else {
            let status = lab.reach(Stage::Failed).await;
            assert_eq!((status.id, lab.code()), (a.id.clone(), Some("cleanup")));
            assert_eq!(lab.seen().len(), 2);
            lock(&lab.script.0.steps).clear();
        }

        // Quit waits as well, and goes on in any case.
        let done = begin().await;
        let quit = lab.manager.shutdown();
        tokio::pin!(quit);
        tokio::select! {
            () = &mut quit => panic!("before the teardown"),
            () = a_moment() => (),
        }
        done.send(clean).unwrap();
        quit.await;
    }
}

#[tokio::test]
async fn a_click_takes_over_a_silent_attempt() {
    let lab = Lab::new().await;
    let vpn = lab.save(openconnect("Office")).await;
    lab.store
        .set_vpn_options(&vpn.id, true, true)
        .await
        .unwrap();
    // While it runs, and while it waits.
    for waiting in [false, true] {
        lock(&lab.script.0.seen).clear();
        lab.play(if waiting {
            Step::Fail(VpnError::Unreachable)
        } else {
            Step::Hang
        });
        lab.manager.vpn_launch(&lab.store).await;
        if waiting {
            lab.until("a wait", |s| s.retry_in_ms.is_some()).await;
        } else {
            lab.reach(Stage::Configuring).await;
        }
        // Another launch changes nothing.
        lab.manager.vpn_launch(&lab.store).await;
        assert_eq!(lab.seen().len(), 1);
        lab.play(run(async |attempt: Attempt| {
            attempt.ask.ask(Need::Code, code_prompt()).await?;
            boxed(tunnel().0)
        }));
        lab.connect(&vpn, Some("planted-typed")).await;
        // Now it asks, so what somebody else types is refused and not dropped.
        lab.question().await;
        lab.connect(&vpn, None).await;
        let second = Lab::request(&vpn, Some("planted-second"));
        let refused = lab.manager.vpn_connect(&lab.store, second).await;
        assert_eq!(refused, Err(ConnectRefusal::Invalid(BUSY.into())));
        lab.answer(serde_json::json!({"type": "fields", "values": []}))
            .await;
        lab.reach(Stage::Connected).await;
        let seen = lab.seen();
        assert_eq!(seen.len(), 2);
        assert!(seen[0].silent && !seen[1].silent);
        assert_eq!(seen[1].password.as_deref(), Some("planted-typed"));
        lab.manager.vpn_disconnect(&vpn.id).await.unwrap();
    }
}

#[tokio::test]
async fn nothing_waits_for_a_keyring_that_does_not_answer() {
    let lab = Lab::new().await;
    let vpn = lab.save(openconnect("Office")).await;
    let control = lab.up();
    let request = Connect {
        remember: true,
        ..Lab::request(&vpn, Some(crate::credentials::HANGS))
    };
    lab.manager.vpn_connect(&lab.store, request).await.unwrap();
    lab.reach(Stage::Connected).await;
    // The next attempt ends, well or not, while the save still waits.
    lab.play(Step::Fail(VpnError::Unreachable));
    let control_again = lab.up();
    control.send(TunnelEvent::Lost(VpnError::Lost));
    lab.reach(Stage::Reconnecting).await;
    lab.pass_until(Stage::Connected).await;
    control_again.send(TunnelEvent::Lost(VpnError::PassphraseWrong));
    lab.reach(Stage::Failed).await;
    lab.up();
    // A new click without a password uses the one in memory.
    lab.connect(&vpn, None).await;
    lab.reach(Stage::Connected).await;
    let stop = lab.manager.vpn_disconnect(&vpn.id);
    timeout(seconds(5), stop).await.unwrap().unwrap();
    assert_eq!(lab.stage(), Stage::Off);
    timeout(seconds(5), lab.manager.shutdown()).await.unwrap();
}

#[tokio::test]
async fn silent_attempts_do_not_unlock_the_keyring() {
    let lab = Lab::new().await;
    let vpn = lab.save(openconnect("Office")).await;
    lab.remember(&vpn, crate::credentials::LOCKED).await;
    lab.store
        .set_vpn_options(&vpn.id, true, true)
        .await
        .unwrap();
    lab.manager.vpn_launch(&lab.store).await;
    let status = lab.reach(Stage::NeedsSignIn).await;
    assert_eq!(lab.code(), Some("needs-sign-in"));
    assert_eq!(status.notice.as_deref(), Some(UNREADABLE));
    assert!(lab.seen().is_empty() && lock(&lab.looked).is_empty());
    // A click may show the dialog.
    lab.up();
    lab.connect(&vpn, None).await;
    lab.reach(Stage::Connected).await;
    let password = lab.passwords().remove(0);
    assert_eq!(password.as_deref(), Some(crate::credentials::LOCKED));
}

#[tokio::test]
async fn disconnect_wins_in_every_stage() {
    let lab = Lab::new().await;
    let vpn = lab.save(openconnect("Office")).await;
    let off = async |dropped: usize| {
        lab.manager.vpn_disconnect(&vpn.id).await.unwrap();
        let status = lab.status();
        assert_eq!((status.stage, status.asking), (Stage::Off, false));
        assert!(status.error.is_none() && status.retry_in_ms.is_none());
        assert_eq!(lab.script.0.dropped.load(SeqCst), dropped);
    };
    for (i, stage) in [Stage::SigningIn, Stage::Approval, Stage::Configuring]
        .into_iter()
        .enumerate()
    {
        lab.play(run(async move |attempt: Attempt| {
            attempt.stage.send_replace(stage);
            std::future::pending().await
        }));
        lab.connect(&vpn, None).await;
        lab.reach(stage).await;
        off(i + 1).await;
    }
    // A question.
    lab.play(run(async |attempt: Attempt| {
        attempt.ask.ask(Need::Password, ask_password(false)).await?;
        panic!("answered");
    }));
    lab.connect(&vpn, None).await;
    lab.until("asking", |s| s.asking).await;
    off(4).await;
    assert!(lab.manager.prompts.list().is_empty());
    // Interrupted, waiting, and trying again.
    let control = lab.up();
    lab.connect(&vpn, None).await;
    lab.reach(Stage::Connected).await;
    control.send(TunnelEvent::Interrupted);
    lab.reach(Stage::Reconnecting).await;
    off(4).await;
    let control = lab.up();
    lab.connect(&vpn, None).await;
    lab.reach(Stage::Connected).await;
    control.send(TunnelEvent::Lost(VpnError::Lost));
    lab.until("a wait", |s| s.retry_in_ms.is_some()).await;
    off(4).await;
    let control = lab.up();
    lab.connect(&vpn, None).await;
    lab.reach(Stage::Connected).await;
    let attempts = lab.seen().len();
    control.send(TunnelEvent::Lost(VpnError::Lost));
    for _ in 0..5000 {
        if lab.seen().len() > attempts {
            break;
        }
        lab.time.passed.send_modify(|(p, _)| *p += seconds(1));
        tokio::time::sleep(Duration::from_millis(1)).await;
    }
    off(5).await;
    // Not running at all.
    off(5).await;
}

#[tokio::test]
async fn the_session_comes_first_and_the_sign_in_after_it() {
    let lab = Lab::new().await;
    let vpn = lab.save(openconnect("Office")).await;
    let control = lab.up();
    control.session.store(true, SeqCst);
    lab.connect(&vpn, Some("planted")).await;
    lab.reach(Stage::Connected).await;
    // A network error keeps the session, any other answer ends it.
    lab.play(Step::Fail(VpnError::Unreachable));
    lab.play(Step::Fail(VpnError::Activation));
    let second = lab.up();
    control.send(TunnelEvent::Lost(VpnError::Lost));
    lab.reach(Stage::Reconnecting).await;
    lab.pass_until(Stage::Connected).await;
    assert_eq!(control.stops(), [true]);
    let tried: Vec<_> = lab
        .seen()
        .into_iter()
        .map(|s| (s.session, s.password.is_some()))
        .collect();
    assert_eq!(
        tried,
        [(false, true), (true, false), (true, false), (false, true)]
    );
    // The new tunnel has none.
    lab.up();
    second.send(TunnelEvent::Lost(VpnError::Lost));
    lab.reach(Stage::Reconnecting).await;
    lab.pass_until(Stage::Connected).await;
    assert!(!lab.seen()[4].session);
}

#[tokio::test]
async fn a_session_the_server_forgot_is_replaced_by_one_silent_sign_in() {
    let lab = Lab::new().await;
    let vpn = lab.save(openconnect("Office")).await;
    let control = lab.up();
    control.session.store(true, SeqCst);
    lab.connect(&vpn, Some("planted")).await;
    lab.reach(Stage::Connected).await;
    lab.up();
    control.send(TunnelEvent::Lost(VpnError::NeedsSignIn(Need::Password)));
    lab.reach(Stage::Reconnecting).await;
    lab.pass_until(Stage::Connected).await;
    let again = &lab.seen()[1];
    assert!(!again.session && again.silent && again.password.is_some());

    // A refused password ends it: it is not sent a second time.
    let lab = Lab::new().await;
    let vpn = lab.save(openconnect("Office")).await;
    let control = lab.up();
    control.session.store(true, SeqCst);
    lab.connect(&vpn, Some("planted")).await;
    lab.reach(Stage::Connected).await;
    lab.play(Step::Fail(VpnError::Rejected));
    control.send(TunnelEvent::Lost(VpnError::NeedsSignIn(Need::Password)));
    lab.pass_until(Stage::NeedsSignIn).await;
    assert_eq!((lab.code(), lab.seen().len()), (Some("rejected"), 2));
}

#[tokio::test]
async fn the_sign_in_waits_for_what_the_session_left_behind() {
    for clean in [true, false] {
        let lab = Lab::new().await;
        let vpn = lab.save(openconnect("Office")).await;
        let control = lab.up();
        control.session.store(true, SeqCst);
        lab.connect(&vpn, Some("planted")).await;
        lab.reach(Stage::Connected).await;
        let (done, wait) = oneshot::channel::<bool>();
        lab.play(run(async move |attempt: Attempt| {
            let stage = attempt.stage.clone();
            tokio::spawn(async move {
                if wait.await != Ok(true) {
                    stage.send_replace(Stage::Failed);
                }
            });
            Err(VpnError::Activation)
        }));
        lab.up();
        control.send(TunnelEvent::Lost(VpnError::Lost));
        lab.reach(Stage::Reconnecting).await;
        while lab.seen().len() < 2 {
            if lab.time.sleepers.load(SeqCst) > 0 {
                lab.time.passed.send_modify(|(p, _)| *p += seconds(1));
            }
            tokio::time::sleep(Duration::from_millis(1)).await;
        }
        a_moment().await;
        assert_eq!(lab.seen().len(), 2, "the sign-in started too early");
        done.send(clean).unwrap();
        if clean {
            lab.pass_until(Stage::Connected).await;
            assert_eq!(lab.seen().len(), 3);
        } else {
            lab.pass_until(Stage::Failed).await;
            assert_eq!((lab.code(), lab.seen().len()), (Some("cleanup"), 2));
        }
    }
}

#[tokio::test]
async fn an_interruption_restarts_after_one_or_five_minutes() {
    // Found from the counters, sign-in with a code, network changed: seconds.
    for (guessed, code, moved, limit) in [
        (false, false, false, 60),
        (false, true, false, 300),
        (true, false, false, 300),
        (true, false, true, 60),
        (true, true, true, 300),
    ] {
        let lab = Lab::with(guessed).await;
        let vpn = lab.save(openconnect("Office")).await;
        let (fake, control) = tunnel();
        control.session.store(true, SeqCst);
        lab.play(run(async move |attempt: Attempt| {
            if code {
                let kind = PromptKind::Interactive {
                    title: String::new(),
                    instructions: String::new(),
                    fields: vec![],
                };
                attempt.ask.ask(Need::Code, kind).await?;
            }
            boxed(fake)
        }));
        lab.connect(&vpn, None).await;
        if code {
            lab.answer(serde_json::json!({"type": "fields", "values": []}))
                .await;
        }
        let since = lab.reach(Stage::Connected).await.since;
        // A short one ends by itself, and the connection keeps its age.
        control.send(TunnelEvent::Interrupted);
        lab.pass(50).await;
        assert_eq!(lab.status().since, since);
        assert_eq!(lab.stage(), Stage::Reconnecting);
        control.send(TunnelEvent::Resumed);
        let status = lab.reach(Stage::Connected).await;
        assert_eq!(status.since, since);

        if moved {
            *lock(&lab.local) = Some("198.51.100.9".parse().unwrap());
            lab.pass(5).await;
        }
        control.send(TunnelEvent::Interrupted);
        lab.reach(Stage::Reconnecting).await;
        lab.pass(limit - 6).await;
        assert!(control.stops().is_empty(), "{limit}");
        lab.up();
        lab.pass(13).await;
        assert_eq!(control.stops(), [true], "{limit}");
        lab.reach(Stage::Connected).await;
        assert!(lab.seen()[1].session);
    }
}

#[tokio::test]
async fn after_a_sleep_or_a_new_address_the_counters_decide() {
    for slept in [true, false] {
        let lab = Lab::with(true).await;
        let vpn = lab.save(openconnect("Office")).await;
        let control = lab.up();
        lab.connect(&vpn, None).await;
        lab.reach(Stage::Connected).await;
        lab.settled().await;
        let change = || {
            if slept {
                lab.time.passed.send_modify(|(_, s)| *s += seconds(30));
            } else {
                let mut local = lock(&lab.local);
                let next = if *local == Some("198.51.100.2".parse().unwrap()) {
                    "198.51.100.3"
                } else {
                    "198.51.100.2"
                };
                *local = Some(next.parse().unwrap());
            }
        };
        // Something arrives: nothing happened.
        change();
        lab.pass(6).await;
        control.received.fetch_add(1, SeqCst);
        lab.pass(120).await;
        assert_eq!(lab.stage(), Stage::Connected);
        assert!(control.stops().is_empty());
        // Nothing arrives: shown after 15 s, restarted after 60 s in all.
        change();
        lab.pass(14).await;
        assert_eq!(lab.stage(), Stage::Connected);
        lab.pass(8).await;
        assert_eq!(lab.stage(), Stage::Reconnecting);
        lab.pass(30).await;
        assert!(control.stops().is_empty());
        lab.up();
        lab.pass(16).await;
        assert_eq!(control.stops(), [true]);
        lab.reach(Stage::Connected).await;
    }
}

#[tokio::test]
async fn trust_lasts_for_the_run_or_is_saved() {
    let lab = Lab::new().await;
    let vpn = lab.save(openconnect("Office")).await;
    let ask = |once| {
        run(async move |attempt: Attempt| {
            let kind = PromptKind::Certificate {
                server: "Vpn.invalid".into(),
                port: Some(443),
                fingerprint: "pin-sha256:synthetic".into(),
                reason: "The certificate issuer is unknown.",
                changed: false,
                can_remember: true,
            };
            let answer = attempt.ask.ask(Need::Certificate, kind).await?;
            assert_eq!(matches!(answer, Answer::TrustOnce), once);
            boxed(tunnel().0)
        })
    };
    lab.play(ask(true));
    lab.connect(&vpn, None).await;
    let prompt = lab.question().await;
    // Ten minutes for a certificate.
    assert!((590_000..=600_000).contains(&prompt.expires_in_ms));
    lab.answer(serde_json::json!({"type": "trust-once"})).await;
    lab.reach(Stage::Connected).await;
    lab.play(Step::Fail(VpnError::Lost));
    lab.up();
    // The control of the scripted tunnel is gone, so its limit ends it.
    lab.settled().await;
    lab.time.passed.send_modify(|(_, s)| *s += seconds(30));
    lab.pass(80).await;
    lab.pass_until(Stage::Connected).await;
    let trusted: Vec<_> = lab.seen().iter().map(|s| (s.trusted, s.pins)).collect();
    assert_eq!(trusted, [(0, 0), (1, 0), (1, 0)]);
    lab.manager.vpn_disconnect(&vpn.id).await.unwrap();

    lab.play(ask(false));
    lab.connect(&vpn, None).await;
    lab.answer(serde_json::json!({"type": "trust"})).await;
    lab.reach(Stage::Connected).await;
    for _ in 0..2000 {
        if !lab.store.vpn_logins().await.unwrap().is_empty() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(1)).await;
    }
    lab.manager.vpn_disconnect(&vpn.id).await.unwrap();
    lab.up();
    lab.connect(&vpn, None).await;
    lab.reach(Stage::Connected).await;
    let seen = lab.seen();
    assert_eq!((seen[3].trusted, seen[3].pins), (0, 0));
    assert_eq!((seen[4].trusted, seen[4].pins), (0, 1));
    lab.manager.vpn_disconnect(&vpn.id).await.unwrap();

    // Closing the question refuses the certificate. While the window is hidden, every
    // question waits for ten minutes.
    lab.play(ask(true));
    lab.connect(&vpn, None).await;
    lab.answer(serde_json::json!({"type": "cancel"})).await;
    lab.reach(Stage::Failed).await;
    assert_eq!(lab.code(), Some("certificate-refused"));
    for (hidden, limit) in [(false, 120_000), (true, 600_000)] {
        lab.manager.prompts.set_hidden(hidden);
        lab.play(run(async |attempt: Attempt| {
            attempt.ask.ask(Need::Password, ask_password(false)).await?;
            Err(VpnError::Internal)
        }));
        lab.connect(&vpn, None).await;
        let left = lab.question().await.expires_in_ms;
        assert!((limit - 10_000..=limit).contains(&left), "{hidden}: {left}");
        lab.answer(serde_json::json!({"type": "cancel"})).await;
        lab.reach(Stage::Failed).await;
        assert_eq!(lab.code(), Some("cancelled"));
    }
}

#[tokio::test]
async fn a_chosen_group_is_saved_after_the_sign_in() {
    let lab = Lab::new().await;
    let vpn = lab.save(openconnect("Office")).await;
    lab.play(run(async |attempt: Attempt| {
        let kind = PromptKind::Choice {
            title: "Group".into(),
            choices: vec!["Staff".into(), "Admins".into()],
            can_remember: true,
        };
        attempt.ask.ask(Need::Choice, kind).await?;
        boxed(tunnel().0)
    }));
    lab.connect(&vpn, Some("planted")).await;
    lab.answer(serde_json::json!({"type": "choice", "index": 1, "remember": true}))
        .await;
    lab.reach(Stage::Connected).await;
    let mut saved = vpn.clone();
    for _ in 0..2000 {
        saved = lab
            .store
            .list_network_profiles()
            .await
            .unwrap()
            .profiles
            .remove(0);
        if !saved.spec.group.is_empty() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(1)).await;
    }
    assert_eq!(saved.spec.group, "Admins");
    // It needs no review, and a reconnect goes on.
    let approved = &lab.store.vpn_options().await.unwrap()[&vpn.id].approved;
    assert_eq!(*approved, saved.spec.approval());
}

/// Every field that a review covers, for each kind.
fn changed_specs(spec: &NetworkSpec) -> Vec<(&'static str, NetworkSpec)> {
    let mut out = vec![];
    let mut change = |what, edit: &dyn Fn(&mut serde_json::Value)| {
        let mut json = serde_json::to_value(spec).unwrap();
        edit(&mut json);
        let changed: NetworkSpec = serde_json::from_value(json).unwrap();
        changed.validate().unwrap();
        out.push((what, changed));
    };
    use rs_termix_core::NetworkKind::*;
    match spec.kind {
        Openconnect => {
            change("server", &|s| s["gateway"] = "192.0.2.2".into());
            change("server", &|s| s["protocol"] = "gp".into());
            change("sign-in", &|s| s["username"] = "other".into());
            change("sign-in", &|s| s["group"] = "Admins".into());
            change("sign-in", &|s| s["needs"] = serde_json::json!(["pkcs12"]));
            change("reported system", &|s| s["os"] = "win".into());
        }
        Openvpn => {
            change("sign-in", &|s| s["username"] = "other".into());
            change("server", &|s| {
                s["openvpn"]["remotes"][0]["port"] = 1195.into()
            });
            change("server", &|s| {
                s["openvpn"]["remotes"][0]["proto"] = "tcp".into()
            });
            change("sign-in", &|s| {
                s["openvpn"]["needs"] = serde_json::json!(["ca", "cert", "key"]);
            });
            change("sign-in", &|s| {
                s["openvpn"]["challenge"] =
                    serde_json::json!({"text": "Code", "echo": true, "concat": false});
            });
            change("routing", &|s| s["openvpn"]["routing"] = "vpn-only".into());
            change("routing", &|s| {
                s["openvpn"]["routes"] = serde_json::json!(["10.0.0.0/8"])
            });
            change("DNS", &|s| {
                s["openvpn"]["dns"] = serde_json::json!(["192.0.2.53"])
            });
            change("DNS", &|s| {
                s["openvpn"]["domains"] = serde_json::json!(["corp.invalid"])
            });
            change("server check", &|s| {
                s["openvpn"]["options"] = serde_json::json!({});
                s["openvpn"]["unchecked"] = true.into();
            });
            change("encryption", &|s| {
                s["openvpn"]["options"]["cipher"] = "AES-256-GCM".into();
            });
            change("connection settings", &|s| {
                s["openvpn"]["options"]["tun-mtu"] = "1400".into();
            });
        }
        _ => {
            change("listen port", &|s| s["listenPort"] = 18_081.into());
            change("target", &|s| s["target"] = "other.invalid".into());
            change("target", &|s| s["targetPort"] = 81.into());
        }
    }
    out
}

#[tokio::test]
async fn a_synced_change_needs_a_review_and_a_new_name_does_not() {
    let lab = Lab::new().await;
    lab.manager.vpn_launch(&lab.store).await;
    for spec in [openconnect("Office"), openvpn("Import")] {
        // Saved here, without connecting: approved.
        let mut vpn = lab.save(spec.clone()).await;
        lab.store
            .set_vpn_options(&vpn.id, true, true)
            .await
            .unwrap();
        for (what, changed) in changed_specs(&spec) {
            vpn = lab.sync(&vpn, &changed).await;
            let connect = |review| Connect {
                review,
                ..Lab::request(&vpn, Some("planted"))
            };
            let refused = lab.manager.vpn_connect(&lab.store, connect(None)).await;
            let Err(ConnectRefusal::ReviewNeeded { review }) = refused else {
                panic!("{what} needs no review: {refused:?}");
            };
            let line = format!("Changed since you last approved it: {what}.");
            assert!(review.ends_with(&line), "{review}");
            let wrong = lab
                .manager
                .vpn_connect(&lab.store, connect(Some("ok".into())));
            assert!(matches!(
                wrong.await,
                Err(ConnectRefusal::ReviewNeeded { .. })
            ));
            // Automatic attempts do not pass it.
            lab.manager.vpn_launch(&lab.store).await;
            lab.reach(Stage::NeedsSignIn).await;
            assert_eq!(lab.code(), Some("profile-changed"));
            assert!(lab.seen().is_empty());
            // Not even its name is looked up.
            assert!(lock(&lab.looked).is_empty());

            vpn = lab.sync(&vpn, &spec).await;
        }
        // The name alone, and an accepted review.
        let mut renamed = spec.clone();
        renamed.name = format!("{} renamed", spec.name);
        vpn = lab.sync(&vpn, &renamed).await;
        approve(&lab.store, &vpn, None).await.unwrap();
        let mut other = renamed;
        other.username = "other".into();
        vpn = lab.sync(&vpn, &other).await;
        let asked = approve(&lab.store, &vpn, None).await;
        let Err(ConnectRefusal::ReviewNeeded { review }) = asked else {
            panic!("no review");
        };
        assert!(review.contains("as other on this device"), "{review}");
        for accepted in [Some(&*review), None] {
            approve(&lab.store, &vpn, accepted).await.unwrap();
        }
    }
}

#[tokio::test]
async fn a_change_during_a_connection_stops_the_reconnect() {
    let lab = Lab::new().await;
    let vpn = lab.save(openconnect("Office")).await;
    let control = lab.up();
    lab.connect(&vpn, Some("planted")).await;
    lab.reach(Stage::Connected).await;
    let mut changed = vpn.spec.clone();
    changed.gateway = "192.0.2.66".into();
    lab.sync(&vpn, &changed).await;
    assert_eq!(lab.stage(), Stage::Connected);
    control.send(TunnelEvent::Lost(VpnError::Lost));
    lab.pass_until(Stage::NeedsSignIn).await;
    assert_eq!(lab.code(), Some("profile-changed"));
    assert_eq!(lab.seen().len(), 1);
    // The accepted new server does not get the password of the old one.
    let request = |vpn: &NetworkProfile, review| Connect {
        review,
        ..Lab::request(vpn, None)
    };
    let vpn = lab
        .store
        .list_network_profiles()
        .await
        .unwrap()
        .profiles
        .remove(0);
    let refused = lab
        .manager
        .vpn_connect(&lab.store, request(&vpn, None))
        .await;
    let Err(ConnectRefusal::ReviewNeeded { review }) = refused else {
        panic!("no review");
    };
    lab.manager
        .vpn_connect(&lab.store, request(&vpn, Some(review)))
        .await
        .unwrap();
    lab.until("the attempt", |_| lab.seen().len() == 2).await;
    assert_eq!(lab.passwords()[1], None);
}

#[tokio::test]
async fn tunnels_start_without_a_review_only_if_approved_here() {
    let lab = Lab::new().await;
    let host = lab
        .store
        .add_host(rs_termix_core::NewHost {
            name: "SSH".into(),
            address: "ssh.invalid".into(),
            port: 22,
            username: "tester".into(),
            folder: String::new(),
            tags: vec![],
            pinned: false,
        })
        .await
        .unwrap();
    let free = std::net::TcpListener::bind(("127.0.0.1", 0)).unwrap();
    let port = free.local_addr().unwrap().port();
    drop(free);
    let spec: NetworkSpec = serde_json::from_value(serde_json::json!({
        "name": "Web", "kind": "local", "listenPort": port, "target": "web.invalid",
        "targetPort": 80,
        "host": {"id": host.id, "address": "ssh.invalid", "port": 22, "username": "tester"}
    }))
    .unwrap();
    let mut tunnel = lab.save(spec.clone()).await;
    let start = async |tunnel: &NetworkProfile, review: &str| {
        let start = Action::Start {
            id: tunnel.id.clone(),
            revision: tunnel.revision.clone(),
            review: review.into(),
        };
        lab.manager.apply(&lab.store, start).await
    };
    for (what, changed) in changed_specs(&spec) {
        tunnel = lab.sync(&tunnel, &changed).await;
        let error = start(&tunnel, "").await.err().unwrap();
        let refusal = error.downcast_ref::<Refusal>().map(|r| &r.reason);
        let Some(ConnectRefusal::ReviewNeeded { review }) = refusal else {
            panic!("{what}: {error}");
        };
        assert!(
            review.ends_with(&format!("approved it: {what}.")),
            "{review}"
        );
    }
    let mut renamed = spec;
    renamed.name = "Renamed".into();
    tunnel = lab.sync(&tunnel, &renamed).await;
    let listing = start(&tunnel, "").await.unwrap();
    assert!(listing.rows[0].running || listing.rows[0].state == "failed");
    assert!(listing.rows[0].vpn.is_none());
    lab.manager.shutdown().await;
}

#[tokio::test]
async fn secrets_are_in_no_status_listing_error_or_debug_text() {
    let lab = Lab::new().await;
    let vpn = lab.save(openconnect("Office")).await;
    lab.remember(&vpn, "planted-saved").await;
    let control = lab.up();
    control.session.store(true, SeqCst);
    let request = Connect {
        remember: true,
        passphrase: Some(Password("planted-passphrase".into())),
        ..Lab::request(&vpn, Some("planted-typed"))
    };
    let mut texts = vec![];
    lab.manager.vpn_connect(&lab.store, request).await.unwrap();
    let show = async |texts: &mut Vec<String>| {
        let listing = lab.manager.apply(&lab.store, Action::List).await.unwrap();
        texts.push(serde_json::to_string(&listing).unwrap());
        texts.push(serde_json::to_string(&lab.status()).unwrap());
        texts.push(serde_json::to_string(&lab.manager.prompts.list()).unwrap());
    };
    lab.reach(Stage::Connected).await;
    show(&mut texts).await;
    lab.play(Step::Fail(VpnError::Lost));
    control.send(TunnelEvent::Lost(VpnError::Lost));
    lab.reach(Stage::Reconnecting).await;
    show(&mut texts).await;
    let invalid = Lab::request(&vpn, Some("planted\nline"));
    let refused = lab
        .manager
        .vpn_connect(&lab.store, invalid)
        .await
        .unwrap_err();
    texts.push(format!("{refused} {refused:?}"));
    let database = std::fs::read(lab.dir.path().join("test.db")).unwrap();
    texts.push(String::from_utf8_lossy(&database).into_owned());
    let log = std::fs::read(lab.dir.path().join("test.db-wal")).unwrap_or_default();
    texts.push(String::from_utf8_lossy(&log).into_owned());
    for text in texts {
        assert!(!text.contains(MARK), "{text}");
    }
    // The typed one was saved, so it is there after a restart.
    lab.manager.vpn_disconnect(&vpn.id).await.unwrap();
    let saved = vault::read(&lab.store, &lab.manager.db, &vpn)
        .await
        .unwrap();
    assert_eq!(saved.unwrap().password.as_deref(), Some("planted-typed"));
}

#[tokio::test]
async fn an_unreadable_keyring_stops_a_typed_password_only_if_it_holds_pins() {
    let lab = Lab::new().await;
    let vpn = lab.save(openconnect("Office")).await;
    let broken = |pin_count| rs_termix_core::VpnLogin {
        marker: uuid::Uuid::new_v4().to_string(),
        binding: "a".repeat(64),
        has_password: true,
        pin_count,
    };
    let entry = broken(0);
    lab.store
        .set_vpn_login(&vpn, None, Some(&entry))
        .await
        .unwrap();
    let control = lab.up();
    lab.connect(&vpn, Some("planted")).await;
    let status = lab.reach(Stage::Connected).await;
    assert_eq!(status.notice.as_deref(), Some(UNREADABLE));
    assert_eq!(lab.passwords(), [Some("planted".into())]);
    // A reconnect does not try the keyring again: it would find a pin now.
    lab.store
        .set_vpn_login(&vpn, Some(&entry.marker), None)
        .await
        .unwrap();
    let pin = Pin {
        server: "vpn.invalid".into(),
        port: Some(443),
        fingerprint: "pin-sha256:synthetic".into(),
    };
    let permit = Permit::default();
    vault::remember(&lab.store, &lab.manager.db, &vpn, None, &[pin], &permit)
        .await
        .unwrap();
    let control_again = lab.up();
    control.send(TunnelEvent::Lost(VpnError::Lost));
    lab.reach(Stage::Reconnecting).await;
    lab.pass_until(Stage::Connected).await;
    assert_eq!(lab.seen()[1].pins, 0);
    // The next click does.
    control_again.send(TunnelEvent::Lost(VpnError::Activation));
    lab.reach(Stage::Failed).await;
    lab.up();
    lab.connect(&vpn, None).await;
    lab.reach(Stage::Connected).await;
    assert_eq!(lab.seen()[2].pins, 1);
    lab.manager.vpn_disconnect(&vpn.id).await.unwrap();

    // The connection stays if the password cannot be saved.
    lab.up();
    let request = Connect {
        remember: true,
        ..Lab::request(&vpn, Some(crate::credentials::REFUSED))
    };
    lab.manager.vpn_connect(&lab.store, request).await.unwrap();
    let not_saved = |s: &VpnStatus| s.notice.as_deref() == Some(NOT_SAVED);
    let status = lab.until("the notice", not_saved).await;
    assert_eq!(status.stage, Stage::Connected);
    lab.manager.vpn_disconnect(&vpn.id).await.unwrap();

    // Without its pin, a changed certificate would look like a new one. Nothing is sent.
    let marker = lab.store.vpn_logins().await.unwrap()[&vpn.id]
        .marker
        .clone();
    lab.store
        .set_vpn_login(&vpn, Some(&marker), Some(&broken(1)))
        .await
        .unwrap();
    let seen = lab.seen().len();
    lock(&lab.looked).clear();
    lab.connect(&vpn, Some("planted")).await;
    let status = lab.reach(Stage::NeedsSignIn).await;
    assert_eq!(lab.code(), Some("certificate-unknown"));
    assert_eq!(status.notice.as_deref(), Some(PINS_UNREADABLE));
    lab.store
        .set_vpn_options(&vpn.id, true, true)
        .await
        .unwrap();
    lab.manager.vpn_launch(&lab.store).await;
    lab.until("silent", |s| {
        s.error.as_ref().is_some_and(|e| e.code == "needs-sign-in")
    })
    .await;
    assert_eq!(lab.seen().len(), seen);
    assert!(lock(&lab.looked).is_empty());
}

#[tokio::test]
async fn keys_are_unlocked_before_the_server_is_contacted() {
    use rs_termix_core::{MaterialChange, vpn_material::Material};
    const KEY: &[u8] = include_bytes!("../../../ssh/testdata/pkcs8_rsa_encrypted");
    const CERTIFICATE: &[u8] = b"-----BEGIN CERTIFICATE-----\nMAA=\n-----END CERTIFICATE-----\n";
    let lab = Lab::new().await;
    let mut spec = openconnect("Office");
    spec.needs = vec!["cert".into(), "key".into()];
    let vpn = lab.save(spec.clone()).await;
    lab.connect(&vpn, None).await;
    lab.reach(Stage::Failed).await;
    assert_eq!(lab.code(), Some("material-missing"));

    let mut bundle = Bundle::new();
    bundle.insert(Material::Cert, CERTIFICATE).unwrap();
    bundle.insert(Material::Key, KEY).unwrap();
    let previous = Some((&*vpn.id, &*vpn.revision));
    let seal = |id: &str| {
        Ok(MaterialChange::Replace {
            kinds: bundle.kinds(),
            ciphertext: material::seal(id, &bundle)?,
        })
    };
    let vpn = lab.store.save_vpn(previous, spec, seal).await.unwrap();
    let request = |passphrase: Option<&str>, remember| Connect {
        passphrase: passphrase.map(|p| Password(p.into())),
        remember,
        ..Lab::request(&vpn, None)
    };
    let connect = |request| lab.manager.vpn_connect(&lab.store, request);
    connect(request(Some("wrong"), true)).await.unwrap();
    lab.until("wrong", |s| {
        s.error
            .as_ref()
            .is_some_and(|e| e.code == "passphrase-wrong")
    })
    .await;
    assert!(lab.seen().is_empty());

    // Asked, once more after a wrong one, and remembered.
    let control = lab.up();
    connect(request(None, false)).await.unwrap();
    lab.answer(secret("wrong", false)).await;
    for _ in 0..5000 {
        let open = lab.manager.prompts.list();
        if open
            .iter()
            .any(|p| matches!(p.kind, PromptKind::Passphrase { retry: true, .. }))
        {
            break;
        }
        tokio::time::sleep(Duration::from_millis(1)).await;
    }
    lab.answer(secret("synthetic", true)).await;
    lab.reach(Stage::Connected).await;
    // A reconnect does not ask again.
    lab.up();
    control.send(TunnelEvent::Lost(VpnError::Lost));
    lab.reach(Stage::Reconnecting).await;
    lab.pass_until(Stage::Connected).await;
    lab.manager.vpn_disconnect(&vpn.id).await.unwrap();
    // Neither does the next start.
    lab.up();
    connect(request(None, false)).await.unwrap();
    lab.reach(Stage::Connected).await;
    assert!(
        lab.seen()
            .iter()
            .all(|s| s.passphrase.as_deref() == Some("synthetic"))
    );
}

#[tokio::test]
async fn a_running_vpn_is_neither_edited_nor_removed_and_stops_after_a_sync_removed_it() {
    let lab = Lab::new().await;
    let vpn = lab.save(openconnect("Office")).await;
    lab.play(Step::Hang);
    lab.connect(&vpn, Some("planted")).await;
    lab.reach(Stage::Configuring).await;
    let edit = Action::Save {
        id: Some(vpn.id.clone()),
        revision: Some(vpn.revision.clone()),
        spec: Box::new(vpn.spec.clone()),
    };
    let remove = Action::Remove {
        id: vpn.id.clone(),
        revision: vpn.revision.clone(),
    };
    for action in [edit, remove] {
        let error = lab.manager.apply(&lab.store, action).await.err().unwrap();
        assert!(error.to_string().contains("Stop the connection"));
    }
    // One that a sync removed still shows, and can be stopped.
    lab.store
        .remove_network_profile(&vpn.id, &vpn.revision)
        .await
        .unwrap();
    let listing = lab.manager.apply(&lab.store, Action::List).await.unwrap();
    assert!(listing.rows[0].running);
    let stop = Action::Disconnect { id: vpn.id.clone() };
    let listing = lab.manager.apply(&lab.store, stop).await.unwrap();
    assert!(listing.rows.is_empty());
    assert_eq!(lab.stage(), Stage::Off);
}

#[tokio::test]
async fn what_is_routed_shows_only_while_the_tunnel_works() {
    let lab = Lab::new().await;
    let vpn = lab.save(openconnect("Office")).await;
    // Windows and macOS do not tell.
    lab.up();
    lab.connect(&vpn, None).await;
    assert_eq!(lab.reach(Stage::Connected).await.routing, None);
    lab.manager.vpn_disconnect(&vpn.id).await.unwrap();

    let control = lab.up();
    *lock(&control.routing) = Some(Routing::AllIpv4);
    lab.connect(&vpn, None).await;
    let status = lab.reach(Stage::Connected).await;
    assert_eq!(status.routing, Some(Routing::AllIpv4));
    let news = |routing| {
        *lock(&control.routing) = Some(routing);
        control.send(TunnelEvent::Info(TunnelInfo {
            routing: Some(routing),
            ..TunnelInfo::default()
        }));
    };
    news(Routing::All);
    lab.until("all", |s| s.routing == Some(Routing::All)).await;
    control.send(TunnelEvent::Interrupted);
    assert_eq!(lab.reach(Stage::Reconnecting).await.routing, None);
    // Not even news shows it before the tunnel works again.
    news(Routing::VpnOnly);
    lab.settled().await;
    assert_eq!(lab.status().routing, None);
    control.send(TunnelEvent::Resumed);
    let status = lab.reach(Stage::Connected).await;
    assert_eq!(status.routing, Some(Routing::VpnOnly));
    control.send(TunnelEvent::Lost(VpnError::Lost));
    assert_eq!(lab.reach(Stage::Reconnecting).await.routing, None);
    lab.manager.vpn_disconnect(&vpn.id).await.unwrap();
    assert_eq!(lab.status().routing, None);
}

/// An OpenConnect profile whose key may need a passphrase that only the client can check.
async fn with_key(lab: &Lab) -> NetworkProfile {
    use rs_termix_core::{MaterialChange, vpn_material::Material};
    let mut spec = openconnect("Office");
    spec.needs = vec!["pkcs12".into()];
    let mut bundle = Bundle::new();
    bundle
        .insert(Material::Pkcs12, &[0x30, 0x80, 1, 0, 0])
        .unwrap();
    let seal = |id: &str| {
        Ok(MaterialChange::Replace {
            kinds: bundle.kinds(),
            ciphertext: material::seal(id, &bundle)?,
        })
    };
    lab.store.save_vpn(None, spec, seal).await.unwrap()
}
/// Asks for a certificate, and connects once it is trusted.
fn asks_for_trust() -> Step {
    run(async |attempt: Attempt| {
        let kind = PromptKind::Certificate {
            server: "vpn.invalid".into(),
            port: Some(443),
            fingerprint: "pin-sha256:synthetic".into(),
            reason: "The certificate issuer is unknown.",
            changed: false,
            can_remember: true,
        };
        attempt.ask.ask(Need::Certificate, kind).await?;
        boxed(tunnel().0)
    })
}
async fn soon(what: &str, done: impl AsyncFn() -> bool) {
    for _ in 0..5000 {
        if done().await {
            return;
        }
        tokio::time::sleep(Duration::from_millis(1)).await;
    }
    panic!("{what}");
}

#[tokio::test]
async fn no_save_from_before_a_forget_stores_anything_after_it() {
    // Which write waits for the keyring, and whether it ends before the forget.
    for (waits, first) in [
        ("password", false),
        ("password", true),
        ("passphrase", false),
        ("passphrase", true),
    ] {
        let case = format!("{waits} {first}");
        let lab = Lab::new().await;
        let vpn = with_key(&lab).await;
        let unique = uuid::Uuid::new_v4().simple().to_string();
        let secret = |kind: &str| format!("planted-{kind}-{unique}");
        let held = secret(waits);
        credentials::hold(&held);
        let request = |password: &str| Connect {
            remember: true,
            passphrase: Some(Password(secret("passphrase"))),
            ..Lab::request(&vpn, Some(password))
        };
        lab.play(asks_for_trust());
        let start = lab
            .manager
            .vpn_connect(&lab.store, request(&secret("password")));
        start.await.unwrap();
        lab.answer(serde_json::json!({"type": "trust"})).await;
        lab.reach(Stage::Connected).await;
        soon(&case, async || credentials::arrived(&held)).await;
        lab.manager.vpn_disconnect(&vpn.id).await.unwrap();

        let saved = async || {
            let login = lab.store.vpn_logins().await.unwrap().remove(&vpn.id);
            let passphrase = lab.store.vpn_passphrase(&vpn.id).await.unwrap();
            (login.map(|l| (l.has_password, l.pin_count)), passphrase)
        };
        let forget = async || {
            let id = vpn.id.clone();
            let forget = lab.manager.apply(&lab.store, Action::ForgetVpnLogin { id });
            timeout(seconds(5), forget).await.unwrap().unwrap();
        };
        if first {
            credentials::release(&held);
            soon(&case, async || {
                let (login, passphrase) = saved().await;
                login == Some((true, 1)) && passphrase.is_some()
            })
            .await;
            forget().await;
        } else {
            forget().await;
            credentials::release(&held);
        }
        // The next save comes after everything that still waited, and is not affected.
        lab.up();
        let next = Connect {
            passphrase: None,
            ..request(&format!("next-{unique}"))
        };
        lab.manager.vpn_connect(&lab.store, next).await.unwrap();
        lab.reach(Stage::Connected).await;
        assert_eq!(lab.seen()[1].pins, 0, "{case}");
        soon(&case, async || saved().await.0.is_some()).await;
        let (login, passphrase) = saved().await;
        assert_eq!(login, Some((true, 0)), "{case}");
        assert!(passphrase.is_none(), "{case}");
        for kind in ["password", "passphrase"] {
            assert!(!credentials::stored(&secret(kind)), "{case}: {kind}");
        }
        assert!(credentials::stored(&format!("next-{unique}")), "{case}");
        assert_eq!(lab.status().notice, None, "{case}");
        lab.manager.shutdown().await;
    }
}

#[tokio::test]
async fn a_form_that_waits_for_the_keyring_stores_nothing_after_a_forget() {
    let lab = Lab::new().await;
    let vpn = lab.save(openconnect("Office")).await;
    let word = format!("planted-{}", uuid::Uuid::new_v4().simple());
    credentials::hold(&word);
    let save = serde_json::json!({"action": "saveVpn", "id": vpn.id, "revision": vpn.revision,
        "spec": vpn.spec, "password": word, "remember": true, "connect": false});
    let save = lab
        .manager
        .apply(&lab.store, serde_json::from_value(save).ok().unwrap());
    let forget = async {
        soon("the save", async || credentials::arrived(&word)).await;
        let id = vpn.id.clone();
        let forget = Action::ForgetVpnLogin { id };
        lab.manager.apply(&lab.store, forget).await.unwrap();
        credentials::release(&word);
    };
    let (saved, ()) = tokio::join!(save, forget);
    let text = saved.err().unwrap().to_string();
    assert!(text.contains("Could not save") && !text.contains(&word));
    assert!(lab.store.vpn_logins().await.unwrap().is_empty());
    assert!(!credentials::stored(&word));
}

/// The text is a password of this test alone, so [`credentials::stored`] finds only that.
fn word() -> String {
    format!("planted-{}", uuid::Uuid::new_v4().simple())
}
impl Lab {
    async fn forget(&self, vpn: &NetworkProfile) -> anyhow::Result<()> {
        let id = vpn.id.clone();
        let forget = self
            .manager
            .apply(&self.store, Action::ForgetVpnLogin { id });
        forget.await.map(drop)
    }
    /// No save is running or about to: the next one is stored after everything before it. It
    /// also replaces what an earlier one stored, so tests hold what must never arrive.
    async fn saves_are_done(&self, vpn: &NetworkProfile) {
        self.reach(Stage::Connected).await;
        self.manager.vpn_disconnect(&vpn.id).await.unwrap();
        self.up();
        let last = word();
        let request = Connect {
            remember: true,
            ..Self::request(vpn, Some(&last))
        };
        self.manager
            .vpn_connect(&self.store, request)
            .await
            .unwrap();
        soon("the last save", async || credentials::stored(&last)).await;
    }
}

#[tokio::test]
async fn a_forget_during_a_switch_stops_the_save_that_the_switch_asked_for() {
    let lab = Lab::new().await;
    let a = with_key(&lab).await;
    let b = lab.save(openconnect("B")).await;
    let (clean, wait) = oneshot::channel();
    lab.play(leaves(wait));
    lab.connect(&b, None).await;
    lab.reach(Stage::Configuring).await;
    let (password, passphrase) = (word(), word());
    credentials::hold(&password);
    credentials::hold(&passphrase);
    let request = Connect {
        remember: true,
        replace: true,
        passphrase: Some(Password(passphrase.clone())),
        ..Lab::request(&a, Some(&password))
    };
    lab.play(asks_for_trust());
    let forget = async {
        lab.reach(Stage::Disconnecting).await;
        lab.forget(&a).await.unwrap();
        clean.send(true).unwrap();
    };
    let (started, ()) = tokio::join!(lab.manager.vpn_connect(&lab.store, request), forget);
    started.unwrap();
    // This is after the forget, so it is saved.
    lab.answer(serde_json::json!({"type": "trust"})).await;
    lab.reach(Stage::Connected).await;
    // What was typed still signs in.
    assert_eq!(lab.passwords()[1], Some(password.clone()));
    soon("the pin", async || {
        let login = lab.store.vpn_logins().await.unwrap().remove(&a.id);
        login.is_some_and(|l| (l.has_password, l.pin_count) == (false, 1))
    })
    .await;
    lab.saves_are_done(&a).await;
    assert!(!credentials::arrived(&password) && !credentials::arrived(&passphrase));
    assert!(lab.store.vpn_passphrase(&a.id).await.unwrap().is_none());
}

#[tokio::test]
async fn a_forget_also_ends_the_wish_to_save_of_a_failed_attempt() {
    // The keyring entry can be deleted, or it is locked.
    for locked in [false, true] {
        let lab = Lab::new().await;
        let vpn = lab.save(openconnect("Office")).await;
        if locked {
            lab.remember(&vpn, credentials::LOCKED).await;
        }
        let typed = word();
        credentials::hold(&typed);
        let request = Connect {
            remember: true,
            ..Lab::request(&vpn, Some(&typed))
        };
        lab.play(Step::Fail(VpnError::Timeout));
        lab.manager.vpn_connect(&lab.store, request).await.unwrap();
        lab.reach(Stage::Failed).await;
        assert_eq!(lab.forget(&vpn).await.is_err(), locked);
        lab.up();
        lab.connect(&vpn, None).await;
        lab.reach(Stage::Connected).await;
        let left = locked.then(|| credentials::LOCKED.to_owned());
        assert_eq!(lab.passwords()[1], left);
        lab.saves_are_done(&vpn).await;
        assert!(!credentials::arrived(&typed), "{locked}");
    }
}

#[tokio::test]
async fn an_attempt_that_starts_during_a_forget_does_not_save_the_old_wish() {
    let lab = Lab::new().await;
    let vpn = lab.save(openconnect("Office")).await;
    let typed = word();
    credentials::hold(&typed);
    let request = Connect {
        remember: true,
        ..Lab::request(&vpn, Some(&typed))
    };
    lab.play(Step::Fail(VpnError::Timeout));
    lab.manager.vpn_connect(&lab.store, request).await.unwrap();
    lab.reach(Stage::Failed).await;
    // The forget has withdrawn the permit, but the task has not dropped its memory yet.
    lab.up();
    lab.manager.supervisor.withdraw(&vpn.id).await;
    lab.connect(&vpn, None).await;
    lab.manager.supervisor.forget(&vpn.id);
    lab.reach(Stage::Connected).await;
    assert_eq!(lab.passwords()[1], Some(typed.clone()));
    lab.saves_are_done(&vpn).await;
    assert!(!credentials::arrived(&typed));
}

#[tokio::test]
async fn a_request_that_is_still_being_checked_saves_nothing_after_a_forget() {
    // The form that only saves, the form that connects, and Connect.
    for action in ["save", "save and connect", "connect"] {
        let lab = Lab::new().await;
        let vpn = lab.save(openconnect("Office")).await;
        let typed = word();
        credentials::hold(&typed);
        let request = if action == "connect" {
            serde_json::json!({"action": "connect", "id": vpn.id, "revision": vpn.revision,
                "password": typed, "remember": true})
        } else {
            serde_json::json!({"action": "saveVpn", "id": vpn.id, "revision": vpn.revision,
                "spec": vpn.spec, "password": typed, "remember": true,
                "connect": action != "save"})
        };
        let request = serde_json::from_value(request).ok().unwrap();
        lab.up();
        let mut request = Box::pin(lab.manager.vpn_action(&lab.store, request));
        // It waits for the database for the first time.
        assert!(futures_util::poll!(&mut request).is_pending(), "{action}");
        lab.manager.supervisor.withdraw(&vpn.id).await;
        let result = timeout(seconds(5), request).await.expect("no save");
        assert_eq!(result.is_err(), action == "save");
        if action != "save" {
            lab.saves_are_done(&vpn).await;
        }
        assert!(!credentials::arrived(&typed), "{action}");
    }
}

#[tokio::test]
async fn a_failed_save_is_shown_whatever_failed_and_whenever() {
    let refused = || credentials::REFUSED.to_owned();
    let not_saved = |s: &VpnStatus| s.notice.as_deref() == Some(NOT_SAVED);
    // The passphrase alone fails.
    let lab = Lab::new().await;
    let vpn = with_key(&lab).await;
    lab.up();
    let request = Connect {
        remember: true,
        passphrase: Some(Password(refused())),
        ..Lab::request(&vpn, Some("planted"))
    };
    lab.manager.vpn_connect(&lab.store, request).await.unwrap();
    let status = lab.until("passphrase", not_saved).await;
    assert_eq!(status.stage, Stage::Connected);
    assert!(lab.store.vpn_logins().await.unwrap()[&vpn.id].has_password);
    assert!(lab.store.vpn_passphrase(&vpn.id).await.unwrap().is_none());

    // It fails only after the tunnel was lost: while waiting, and after the end.
    for (error, stage) in [
        (VpnError::Lost, Stage::Reconnecting),
        (VpnError::Activation, Stage::Failed),
    ] {
        let lab = Lab::new().await;
        let vpn = lab.save(openconnect("Office")).await;
        let word = format!("planted-{}", uuid::Uuid::new_v4().simple());
        credentials::hold(&word);
        let control = lab.up();
        let request = Connect {
            remember: true,
            ..Lab::request(&vpn, Some(&(word.clone() + credentials::REFUSED)))
        };
        lab.manager.vpn_connect(&lab.store, request).await.unwrap();
        lab.reach(Stage::Connected).await;
        soon("the save", async || credentials::arrived(&word)).await;
        control.send(TunnelEvent::Lost(error));
        assert_eq!(lab.reach(stage).await.notice, None);
        credentials::release(&word);
        let status = lab.until("later", not_saved).await;
        assert_eq!(status.stage, stage);
        let json = serde_json::to_string(&status).unwrap();
        assert!(!json.contains(MARK) && !json.contains(credentials::REFUSED));
        lab.manager.shutdown().await;
    }
}
