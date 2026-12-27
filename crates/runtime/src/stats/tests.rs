//! The manager against the embedded server. The parsers have their own tests.
use super::{
    COLLECT, HostStats, Manager, OUTPUT_LIMIT,
    manager::{NEEDS_BUILTIN, Phase, Timing, run},
};
use crate::{
    ssh::{
        ExecOptions, Interaction, Lease, Purpose, SshError, StderrMode, Target,
        testing::{Account, End, Lab, Reply, Server, agreeable, eventually, options},
    },
    streams::Reader,
    tests::{app, app_enabled, call, cleanup},
};
use rs_termix_core::{Endpoint, Host, NewHost, SshPreferences};
use serde_json::json;
use std::time::Duration;

const SCRIPT: &str = "exec /bin/sh -s";
const LINUX: &str = "rs-termix-stats 1\n@cpu\ncpu 10 0 10 80 0 0 0 0\ncpu 20 0 20 160 0 0 0 0\n\
@mem\nMemTotal: 1000 kB\nMemAvailable: 250 kB\n@disk\n/dev/x 100 40 60 40% /\n@end\n";
const PROCESS_LIST: &str = "rs-termix-processes 1\n@bsd\n@cores\n1\n@ps\n1 1.0 2.0 (a) b)\n@end\n";

fn timing() -> Timing {
    Timing {
        tick: Duration::from_millis(10),
        interval: Duration::from_millis(50),
        monitor_interval: Duration::from_millis(100),
        linger: Duration::from_millis(300),
        first: Duration::from_millis(20),
        spread: Duration::ZERO,
        minute: Duration::from_millis(100),
        timeout: Duration::from_millis(1000),
    }
}

/// Answers both scripts, telling them apart by their input.
fn answers(server: &Server, stats: impl Fn() -> Reply + Send + Sync + 'static) {
    server.on_exec(|_| Reply {
        stdin: true,
        ..Reply::default()
    });
    server.on_input(move |line, input| match line {
        "/bin/sh -s" if input == COLLECT.as_bytes() => stats(),
        "/bin/sh -s" => Reply::text(PROCESS_LIST),
        _ => Reply {
            exit: End::Hang,
            ..Reply::default()
        },
    });
}

struct Fixture {
    server: Server,
    lab: Lab,
    host: Host,
    manager: Manager,
}
impl Fixture {
    async fn new() -> Self {
        Self::with(options()).await
    }
    async fn with(options: crate::ssh::Options) -> Self {
        let server = Server::start(Account::password("right")).await;
        answers(&server, || Reply::text(LINUX));
        let lab = Lab::new(options).await;
        let host = lab.trusted(&server).await;
        let manager = Manager::with_timing(lab.engine.clone(), timing());
        Self {
            server,
            lab,
            host,
            manager,
        }
    }
    fn endpoint(&self) -> Endpoint {
        Endpoint::from(&self.host)
    }
    fn target(&self) -> Target {
        Target::new(&self.host).unwrap()
    }
    /// As another tool would.
    async fn sign_in(&self) -> Lease {
        let user = self.lab.answer(agreeable("right"));
        let ask = Interaction::Ask(Purpose::Terminal);
        let lease = self.lab.engine.connect(&self.target(), ask).await.unwrap();
        drop(user);
        lease
    }
    fn phase(&self) -> Option<Phase> {
        let all = self.manager.snapshot();
        all.iter()
            .find(|h| h.host_id == self.host.id)
            .map(|h| h.state)
    }
    fn samples(&self) -> usize {
        let all = self.manager.snapshot();
        all.iter().map(|h| h.history.at.len()).sum()
    }
    fn message(&self) -> Option<&'static str> {
        self.manager.snapshot().first().and_then(|h| h.message)
    }
}

#[tokio::test]
async fn show_load_asks_and_sampling_does_not() {
    let mut short = options();
    short.limits.idle = Duration::from_millis(200);
    let f = Fixture::with(short).await;
    let user = f.lab.answer(agreeable("right"));
    let mut reader = f.manager.watch();
    eventually("the card", || f.phase() == Some(Phase::Idle)).await;
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert_eq!((f.server.accepted(), user.asked()), (0, 0));

    f.manager.connect(&f.endpoint()).await.unwrap();
    assert_eq!(user.asked(), 1);
    eventually("samples", || f.samples() > 2).await;
    let host = f.manager.snapshot().remove(0);
    assert_eq!(host.state, Phase::Live);
    assert_eq!(host.history.memory.last(), Some(&Some(75.0)));
    assert!(host.sample.unwrap().disk.is_some());
    assert!(reader.next().await.is_some());
    assert_eq!((f.server.accepted(), user.asked()), (1, 1));

    // Without a dashboard the connection is let go after the linger.
    drop(reader);
    eventually("the connection to close", || f.server.live() == 0).await;
    assert_eq!(f.phase(), Some(Phase::Idle));
    let taken = f.server.count(SCRIPT);
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert_eq!(f.server.count(SCRIPT), taken);
}

#[tokio::test]
async fn samples_borrow_and_never_keep_a_connection_open() {
    let mut short = options();
    short.limits.idle = Duration::from_millis(400);
    let f = Fixture::with(short).await;
    let lease = f.sign_in().await;
    let user = f.lab.answer(|_| None);
    let _reader = f.manager.watch();
    eventually("samples", || f.samples() > 3).await;
    drop(lease);
    eventually("the connection to close", || f.server.live() == 0).await;
    eventually("the card", || f.phase() == Some(Phase::Idle)).await;
    assert_eq!((f.server.accepted(), user.asked()), (1, 0));
}

#[tokio::test]
async fn a_full_connection_causes_no_dial() {
    let f = Fixture::new().await;
    let lease = f.sign_in().await;
    let options = ExecOptions {
        stdin: false,
        stderr: StderrMode::Pipe,
    };
    let mut busy = vec![];
    for _ in 0..8 {
        busy.push(lease.exec("wait", options).await.unwrap());
    }
    let _reader = f.manager.watch();
    tokio::time::sleep(Duration::from_millis(400)).await;
    assert_eq!(f.server.accepted(), 1);
    assert_eq!((f.server.count(SCRIPT), f.samples()), (0, 0));
    busy.truncate(6);
    eventually("samples", || f.samples() > 0).await;
    assert_eq!(f.server.accepted(), 1);
}

#[tokio::test]
async fn a_hang_times_out_and_a_flood_is_bounded() {
    let f = Fixture::new().await;
    answers(&f.server, || Reply {
        exit: End::Hang,
        ..Reply::default()
    });
    let lease = f.sign_in().await;
    let _reader = f.manager.watch();
    eventually("the timeout", || {
        f.message() == Some(SshError::Timeout.message())
    })
    .await;
    eventually("another try", || f.server.count(SCRIPT) > 1).await;
    assert_eq!(f.samples(), 0);

    answers(&f.server, || {
        let flood = "x".repeat(1024 * 1024);
        Reply::text(&format!("rs-termix-stats 1\n@os\n{flood}"))
    });
    eventually("a sample of the flood", || f.samples() > 0).await;
    let sample = f.manager.snapshot().remove(0).sample.unwrap();
    assert!(sample.os.is_none() && sample.memory.is_none());
    let within = Duration::from_secs(5);
    let output = run(&lease, COLLECT, OUTPUT_LIMIT, within).await.unwrap();
    assert_eq!(output.len(), OUTPUT_LIMIT);
}

/// Every item sent until the reader is quiet.
async fn sent(reader: &mut Reader<HostStats>) -> Vec<HostStats> {
    let quiet = Duration::from_millis(300);
    let mut items = vec![];
    while let Ok(Some(batch)) = tokio::time::timeout(quiet, reader.next()).await {
        items.extend(batch.items);
    }
    items
}

#[tokio::test]
async fn new_and_retargeted_hosts_are_sent() {
    let f = Fixture::new().await;
    let mut reader = f.manager.watch();
    let items = sent(&mut reader).await;
    assert!(items.iter().any(|h| h.host_id == f.host.id));

    let _lease = f.sign_in().await;
    eventually("samples", || f.samples() > 0).await;
    let other = Server::start(Account::password("right")).await;
    let draft = NewHost {
        port: other.port(),
        ..f.server.draft()
    };
    f.lab.store.update_host(&f.host.id, draft).await.unwrap();
    eventually("the new destination", || f.samples() == 0).await;
    let last = sent(&mut reader).await.pop().unwrap();
    assert!(last.state == Phase::Idle && last.sample.is_none());
}

#[tokio::test]
async fn the_engine_state_ends_with_the_system_engine() {
    let f = Fixture::new().await;
    let engine = |engine: &str| SshPreferences {
        engine: engine.into(),
        ..SshPreferences::default()
    };
    let store = &f.lab.store;
    let (system, builtin) = (engine("system"), engine("builtin"));
    store
        .set_ssh_preferences(&f.host.id, &system)
        .await
        .unwrap();
    let _reader = f.manager.watch();
    eventually("the engine state", || f.phase() == Some(Phase::Engine)).await;
    assert_eq!(f.message(), Some(NEEDS_BUILTIN));
    store
        .set_ssh_preferences(&f.host.id, &builtin)
        .await
        .unwrap();
    eventually("the card", || f.phase() == Some(Phase::Idle)).await;
    assert_eq!((f.message(), f.server.accepted()), (None, 0));
}

#[tokio::test]
async fn a_server_without_the_script_is_unavailable() {
    let f = Fixture::new().await;
    answers(&f.server, || Reply::fail(1, "not recognized\n"));
    let _lease = f.sign_in().await;
    let _reader = f.manager.watch();
    eventually("the state", || f.phase() == Some(Phase::Unavailable)).await;
}

#[tokio::test]
async fn monitor_never_prompts() {
    let f = Fixture::new().await;
    let user = f.lab.answer(agreeable("right"));
    f.manager.set_monitor(&f.endpoint(), true).await.unwrap();
    eventually("the refusal", || f.phase() == Some(Phase::SignIn)).await;
    let tried = f.server.accepted();
    tokio::time::sleep(Duration::from_millis(400)).await;
    assert_eq!((f.server.accepted(), user.asked()), (tried, 0));
    // Switching it off and on is not a sign-in.
    f.manager.set_monitor(&f.endpoint(), false).await.unwrap();
    f.manager.set_monitor(&f.endpoint(), true).await.unwrap();
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert_eq!(f.server.accepted(), tried);
    assert_eq!(f.phase(), Some(Phase::SignIn));
    // Show load ends the refusal.
    f.manager.connect(&f.endpoint()).await.unwrap();
    eventually("samples", || f.samples() > 0).await;
    assert_eq!(user.asked(), 1);
}

#[tokio::test]
async fn monitor_tries_a_wrong_password_once() {
    let f = Fixture::new().await;
    // Kept in memory, then changed on the server.
    drop(f.sign_in().await);
    f.server.set_account(Account::password("changed"));
    f.server.drop_connections();
    let before = f.server.accepted();
    f.manager.set_monitor(&f.endpoint(), true).await.unwrap();
    eventually("the refusal", || f.phase() == Some(Phase::SignIn)).await;
    tokio::time::sleep(Duration::from_millis(500)).await;
    assert_eq!(f.server.accepted(), before + 1);
    // The password was sent once. Asking for another would need the user.
    assert_eq!(f.server.count("password no"), 1);
}

#[tokio::test]
async fn monitor_holds_one_connection_and_starts_on_its_own() {
    let f = Fixture::new().await;
    drop(f.sign_in().await);
    f.lab
        .store
        .set_monitored(&f.endpoint(), true)
        .await
        .unwrap();
    // As after a start: the switch is read from the store, nobody watches.
    let manager = Manager::with_timing(f.lab.engine.clone(), timing());
    eventually("samples", || f.server.count(SCRIPT) > 2).await;
    assert_eq!(f.server.accepted(), 1);
    let host = manager.snapshot().remove(0);
    assert!(host.monitor && host.state == Phase::Live);
    // A lost connection is tried again.
    f.server.drop_connections();
    eventually("another connection", || f.server.accepted() == 2).await;
    manager.set_monitor(&f.endpoint(), false).await.unwrap();
    assert!(f.lab.store.monitored_hosts().await.unwrap().is_empty());
    manager.shutdown().await;
    assert!(manager.snapshot().is_empty());
    let mut reader = manager.watch();
    assert!(reader.next().await.is_none());
}

#[tokio::test]
async fn monitor_is_off_after_a_retarget() {
    let f = Fixture::new().await;
    drop(f.sign_in().await);
    f.manager.set_monitor(&f.endpoint(), true).await.unwrap();
    eventually("samples", || f.samples() > 0).await;
    let other = Server::start(Account::password("right")).await;
    let draft = NewHost {
        port: other.port(),
        ..f.server.draft()
    };
    f.lab.store.update_host(&f.host.id, draft).await.unwrap();
    eventually("monitor to end", || {
        f.manager.snapshot().iter().all(|h| !h.monitor)
    })
    .await;
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert_eq!(other.accepted(), 0);
    assert_eq!(
        f.manager.connect(&f.endpoint()).await,
        Err(SshError::HostChanged)
    );
}

#[tokio::test]
async fn processes_borrow_and_end_without_a_connection() {
    let f = Fixture::new().await;
    let mut reader = f.manager.processes(&f.endpoint());
    assert!(reader.next().await.is_none());
    assert_eq!(reader.end().unwrap().code, "idle");
    assert_eq!(f.server.accepted(), 0);

    let _lease = f.sign_in().await;
    let mut reader = f.manager.processes(&f.endpoint());
    let batch = reader.next().await.unwrap();
    assert_eq!(batch.items[0].memory[0].name, "(a) b)");
    drop(reader);
    tokio::time::sleep(Duration::from_millis(100)).await;
    let taken = f.server.count(SCRIPT);
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert_eq!(f.server.count(SCRIPT), taken);
}

#[tokio::test]
async fn the_route_needs_the_terminal_switch_and_strict_requests() {
    let (router, token, path) = app().await;
    let watch = json!({"action": "watch"});
    let (status, _) = call(&router, &token, "POST", "/api/stats", watch.clone()).await;
    assert_eq!(status, 403);
    cleanup(router, path);

    let (router, token, path) = app_enabled(true).await;
    let (status, reply) = call(&router, &token, "POST", "/api/stats", watch).await;
    assert!(status == 200 && reply["ticket"].is_string());
    let extra = json!({"action": "watch", "extra": 1});
    let (status, _) = call(&router, &token, "POST", "/api/stats", extra).await;
    assert_eq!(status, 400);
    let target = json!({"id": "quick-1", "address": "127.0.0.1", "port": 22, "username": "demo"});
    let connect = json!({"action": "connect", "target": target});
    let (status, reply) = call(&router, &token, "POST", "/api/stats", connect).await;
    assert_eq!(status, 400);
    assert_eq!(reply["error"], NEEDS_BUILTIN);
    cleanup(router, path);
}
