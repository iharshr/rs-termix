//! A synthetic NetworkManager on a private bus. The buses of this computer are never used.
use super::*;
use std::{
    io::{BufRead, BufReader},
    process::{Child, Command, Stdio},
};
use tokio::sync::watch;
use zbus::{object_server::SignalEmitter, zvariant::Value};

const PASSWORD: &str = "synthetic-password";
const CONFIG: &str = r#"<!DOCTYPE busconfig PUBLIC "-//freedesktop//DTD D-Bus Bus Configuration 1.0//EN"
 "http://www.freedesktop.org/standards/dbus/1.0/busconfig.dtd">
<busconfig><type>custom</type><listen>unix:dir=DIR</listen><auth>EXTERNAL</auth>
<policy context="default"><allow send_destination="*" eavesdrop="true"/><allow eavesdrop="true"/>
<allow own="*"/></policy></busconfig>"#;
const ACTIVE_PATH: &str = "/org/freedesktop/NetworkManager/ActiveConnection/7";

struct Bus {
    process: Child,
    address: String,
    folder: tempfile::TempDir,
}
impl Drop for Bus {
    fn drop(&mut self) {
        let _ = self.process.kill();
        let _ = self.process.wait();
    }
}
impl Bus {
    /// None where no dbus-daemon is installed.
    fn start() -> Option<Self> {
        let program = "/usr/bin/dbus-daemon";
        if !Path::new(program).is_file() {
            eprintln!("skipped: no dbus-daemon");
            return None;
        }
        let folder = tempfile::tempdir().unwrap();
        let config = folder.path().join("bus.conf");
        let text = CONFIG.replace("DIR", folder.path().to_str().unwrap());
        std::fs::write(&config, text).unwrap();
        let mut process = Command::new(program)
            .arg(format!("--config-file={}", config.display()))
            .args(["--print-address", "--nofork", "--nosyslog"])
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let mut address = String::new();
        BufReader::new(process.stdout.take().unwrap())
            .read_line(&mut address)
            .unwrap();
        std::fs::write(
            folder.path().join("nm-openvpn-service.name"),
            format!(
                "[VPN Connection]\nname=openvpn\nservice={OPENVPN}\nprogram={}\n",
                folder.path().join("plugin").display()
            ),
        )
        .unwrap();
        std::fs::write(folder.path().join("plugin"), b"\0data-ciphers\0").unwrap();
        Some(Self {
            process,
            address: address.trim().to_owned(),
            folder,
        })
    }
    fn system(&self) -> System {
        System {
            address: Some(self.address.clone()),
            plugins: vec![self.folder.path().into()],
            routes: self.folder.path().into(),
        }
    }
    async fn connect(&self) -> Connection {
        self.system().open().await.unwrap()
    }
}

/// What the synthetic NetworkManager does with an activation.
#[derive(Clone, Copy, PartialEq)]
enum Play {
    /// Asks once, then reports the tunnel.
    Up,
    /// Asks a second time for the password.
    Reject,
    /// The same, and then NetworkManager goes away without another word.
    Vanish,
    /// Reports the tunnel at once and never answers another property read.
    Slow,
    /// Ends with this reason.
    Reason(u32),
    /// Refuses the call.
    Refuse,
    /// polkit is slow: what waits for it is answered later than an ordinary call.
    Stall,
    /// The permission call fails.
    Broken,
    /// Never reports anything.
    Nothing,
}
#[derive(Default)]
struct Seen {
    activations: u32,
    deactivations: u32,
    agent: Option<String>,
    uuid: String,
    settings: String,
    options: String,
    secrets: Vec<Result<HashMap<String, String>, String>>,
    foreign: Option<String>,
    cancelled: Option<String>,
}
type Log = Arc<Mutex<Seen>>;
type Settings = HashMap<String, HashMap<String, OwnedValue>>;

struct Manager {
    play: Play,
    permissions: [&'static str; 2],
    seen: Log,
    /// The system's dialog: with `auth` no answer before the user approved.
    approved: Arc<Notify>,
}
async fn ask(
    bus: &Connection,
    agent: &str,
    uuid: &str,
    setting: &str,
    hints: &[&str],
) -> Result<HashMap<String, String>, String> {
    let connection = HashMap::from([(
        "connection",
        HashMap::from([("uuid", Value::from(uuid.to_owned()))]),
    )]);
    let path = ObjectPath::from_static_str_unchecked("/org/freedesktop/NetworkManager/Settings/7");
    let body = (connection, path, setting, hints, 5u32);
    let interface = "org.freedesktop.NetworkManager.SecretAgent";
    match bus
        .call_method(Some(agent), AGENT, Some(interface), "GetSecrets", &body)
        .await
    {
        Ok(reply) => {
            let body = reply.body();
            let mut all: Settings = body.deserialize().unwrap();
            let secrets = all.remove("vpn").unwrap().remove("secrets").unwrap();
            Ok(HashMap::try_from(secrets).unwrap())
        }
        Err(zbus::Error::MethodError(name, ..)) => Err(name.to_string()),
        Err(error) => panic!("{error}"),
    }
}
#[zbus::interface(name = "org.freedesktop.NetworkManager")]
impl Manager {
    async fn get_permissions(&self) -> zbus::fdo::Result<HashMap<String, String>> {
        match self.play {
            Play::Stall => std::thread::sleep(REPLY + Duration::from_secs(1)),
            Play::Broken => return Err(zbus::fdo::Error::Failed("no".into())),
            _ => (),
        }
        Ok(["network-control", "settings.modify.own"]
            .into_iter()
            .zip(self.permissions)
            .filter(|(_, answer)| !answer.is_empty())
            .map(|(name, answer)| (format!("{NM}.{name}"), answer.to_owned()))
            .collect())
    }
    #[zbus(name = "AddAndActivateConnection2")]
    async fn activate(
        &self,
        #[zbus(connection)] bus: &Connection,
        settings: Settings,
        _device: OwnedObjectPath,
        _object: OwnedObjectPath,
        options: HashMap<String, OwnedValue>,
    ) -> zbus::fdo::Result<(
        OwnedObjectPath,
        OwnedObjectPath,
        HashMap<String, OwnedValue>,
    )> {
        let agent = {
            let mut seen = lock(&self.seen);
            seen.activations += 1;
            seen.settings = format!("{settings:?}");
            seen.options = format!("{options:?}");
            seen.agent.clone().expect("the agent registers first")
        };
        if self.play == Play::Refuse {
            return Err(zbus::fdo::Error::AccessDenied("no".into()));
        }
        let uuid = settings["connection"]["uuid"].downcast_ref::<&str>();
        let uuid = uuid.unwrap().to_owned();
        lock(&self.seen).uuid.clone_from(&uuid);
        if self.permissions.contains(&"auth") {
            self.approved.notified().await;
        }
        let (bus, seen, play) = (bus.clone(), self.seen.clone(), self.play);
        // Before the caller can know the path of the connection.
        if play == Play::Slow {
            state(&bus, 5, 1).await;
        }
        tokio_free(&bus.clone(), async move {
            let password = ["password"];
            match play {
                Play::Up | Play::Reject | Play::Vanish => {
                    let first = ask(&bus, &agent, &uuid, "vpn", &[]).await;
                    lock(&seen).secrets.push(first);
                    if play != Play::Up {
                        let again = ask(&bus, &agent, &uuid, "vpn", &password).await;
                        lock(&seen).secrets.push(again);
                        if play == Play::Vanish {
                            bus.release_name(NM).await.unwrap();
                            return;
                        }
                        return state(&bus, 6, 9).await;
                    }
                    let foreign = ask(&bus, &agent, "another", "vpn", &password).await;
                    let setting = ask(&bus, &agent, &uuid, "802-1x", &password).await;
                    {
                        let mut seen = lock(&seen);
                        seen.foreign = foreign.err();
                        seen.cancelled = setting.err();
                    }
                    // Another connection, which must not matter.
                    signal(
                        &bus,
                        "/org/freedesktop/NetworkManager/ActiveConnection/8",
                        7,
                        2,
                    )
                    .await;
                    state(&bus, 3, 0).await;
                    state(&bus, 5, 1).await;
                }
                Play::Reason(code) => state(&bus, 6, code).await,
                Play::Stall => state(&bus, 5, 1).await,
                Play::Slow | Play::Refuse | Play::Nothing | Play::Broken => (),
            }
        });
        let root = OwnedObjectPath::try_from("/org/freedesktop/NetworkManager/Settings/7");
        let active = OwnedObjectPath::try_from(ACTIVE_PATH);
        Ok((root.unwrap(), active.unwrap(), HashMap::new()))
    }
    async fn deactivate_connection(
        &self,
        #[zbus(connection)] bus: &Connection,
        active: OwnedObjectPath,
    ) {
        assert_eq!(active.as_str(), ACTIVE_PATH);
        lock(&self.seen).deactivations += 1;
        state(bus, 7, 2).await;
    }
}
fn tokio_free(bus: &Connection, task: impl Future<Output = ()> + Send + 'static) {
    bus.executor().spawn(task, "play").detach();
}
async fn signal(bus: &Connection, path: &str, state: u32, reason: u32) {
    SignalEmitter::new(bus, path.to_owned())
        .unwrap()
        .emit(VPN, "VpnStateChanged", &(state, reason))
        .await
        .unwrap();
}
async fn state(bus: &Connection, state: u32, reason: u32) {
    signal(bus, ACTIVE_PATH, state, reason).await;
}

struct Agents(Log, Play);
#[zbus::interface(name = "org.freedesktop.NetworkManager.AgentManager")]
impl Agents {
    async fn register_with_capabilities(
        &self,
        #[zbus(header)] header: Header<'_>,
        identifier: String,
        capabilities: u32,
    ) {
        assert!((3..=255).contains(&identifier.len()) && !identifier.contains(".."));
        assert_eq!(capabilities, 1);
        if self.1 == Play::Stall {
            std::thread::sleep(REPLY + Duration::from_secs(1));
        }
        lock(&self.0).agent = header.sender().map(ToString::to_string);
    }
}
struct Tree {
    slow: bool,
}
#[zbus::interface(name = "org.freedesktop.DBus.ObjectManager")]
impl Tree {
    async fn get_managed_objects(&self) -> Objects {
        if self.slow {
            std::future::pending::<()>().await;
        }
        tree("tun-test")
    }
}
fn tree(interface: &str) -> Objects {
    let path = |text: &str| OwnedObjectPath::try_from(text).unwrap();
    let value = |value: Value<'static>| OwnedValue::try_from(value).unwrap();
    let data = |ip: &str| {
        let entry = HashMap::from([("address", Value::from(ip.to_owned()))]);
        HashMap::from([("AddressData".to_owned(), value(Value::from(vec![entry])))])
    };
    let object = |text: &'static str| value(Value::from(ObjectPath::try_from(text).unwrap()));
    let (ip4, other) = ("/org/freedesktop/a/4", "/org/freedesktop/a/5");
    let ip6 = "/org/freedesktop/a/6";
    let kind4 = "org.freedesktop.NetworkManager.IP4Config";
    let device = "org.freedesktop.NetworkManager.Device";
    HashMap::from([
        (
            path(ip4),
            HashMap::from([(kind4.into(), data("198.51.100.9"))]),
        ),
        (
            path(other),
            HashMap::from([(kind4.into(), data("192.0.2.4"))]),
        ),
        (
            path(ip6),
            HashMap::from([(
                "org.freedesktop.NetworkManager.IP6Config".into(),
                data("fe80::1"),
            )]),
        ),
        (
            path(ACTIVE_PATH),
            HashMap::from([(
                ACTIVE.into(),
                HashMap::from([
                    ("Ip4Config".into(), object(ip4)),
                    ("Ip6Config".into(), object(ip6)),
                    ("Type".into(), value(Value::from("vpn"))),
                    ("Id".into(), value(Value::from("Other office"))),
                    ("State".into(), value(Value::from(2u32))),
                ]),
            )]),
        ),
        (
            path("/org/freedesktop/a/eth"),
            HashMap::from([(
                device.into(),
                HashMap::from([
                    ("Ip4Config".into(), object(other)),
                    ("Interface".into(), value(Value::from("eth-test"))),
                ]),
            )]),
        ),
        (
            path("/org/freedesktop/a/tun"),
            HashMap::from([(
                device.into(),
                HashMap::from([
                    ("Ip4Config".into(), object(ip4)),
                    ("Interface".into(), value(Value::from(interface.to_owned()))),
                ]),
            )]),
        ),
    ])
}

struct Login1;
#[zbus::interface(name = "org.freedesktop.login1.Manager")]
impl Login1 {
    #[zbus(name = "GetSessionByPID")]
    async fn session(&self, pid: u32) -> OwnedObjectPath {
        assert_eq!(pid, std::process::id());
        OwnedObjectPath::try_from("/org/freedesktop/login1/session/1").unwrap()
    }
}
struct Seat {
    remote: bool,
    active: bool,
    kind: &'static str,
}
#[zbus::interface(name = "org.freedesktop.login1.Session")]
impl Seat {
    #[zbus(property)]
    fn remote(&self) -> bool {
        self.remote
    }
    #[zbus(property)]
    fn active(&self) -> bool {
        self.active
    }
    #[zbus(property, name = "Type")]
    fn kind(&self) -> &str {
        self.kind
    }
}

struct Fake {
    bus: Bus,
    nm: Connection,
    seen: Log,
    approved: Arc<Notify>,
}
async fn fake(play: Play, permissions: [&'static str; 2]) -> Option<Fake> {
    let bus = Bus::start()?;
    let nm = bus.connect().await;
    let (seen, approved) = (Log::default(), Arc::new(Notify::new()));
    let server = nm.object_server();
    let manager = Manager {
        play,
        permissions,
        seen: seen.clone(),
        approved: approved.clone(),
    };
    server.at(ROOT, manager).await.unwrap();
    server.at(AGENTS, Agents(seen.clone(), play)).await.unwrap();
    let slow = play == Play::Slow;
    server.at("/org/freedesktop", Tree { slow }).await.unwrap();
    nm.request_name(NM).await.unwrap();
    Some(Fake {
        bus,
        nm,
        seen,
        approved,
    })
}
impl Fake {
    async fn seat(&self, remote: bool, active: bool, kind: &'static str) {
        let server = self.nm.object_server();
        server.at("/org/freedesktop/login1", Login1).await.unwrap();
        let seat = Seat {
            remote,
            active,
            kind,
        };
        let path = "/org/freedesktop/login1/session/1";
        server.at(path, seat).await.unwrap();
        self.nm.request_name(LOGIND).await.unwrap();
    }
    async fn start(&self, silent: bool) -> (Result<NmTunnel, VpnError>, Vec<Stage>) {
        self.start_with(Box::new(Given::default()), silent).await
    }
    async fn start_with(
        &self,
        secrets: Box<dyn Secrets>,
        silent: bool,
    ) -> (Result<NmTunnel, VpnError>, Vec<Stage>) {
        let stage = StageSender::new(Stage::SigningIn);
        let mut seen = stage.subscribe();
        let watch = async {
            let mut stages = Vec::new();
            while seen.changed().await.is_ok() {
                let stage = *seen.borrow_and_update();
                stages.push(stage);
                if stage == Stage::Approval {
                    // The user was told about the dialog before it is answered.
                    self.approved.notify_one();
                }
            }
            stages
        };
        let run = async {
            let result = activate_on(self.bus.system(), request(), secrets, silent, &stage).await;
            drop(stage);
            result
        };
        let both = async { tokio::join!(run, watch) };
        timeout(Duration::from_secs(20), both).await.unwrap()
    }
    /// Waits until a bus connection has ended.
    async fn gone(&self, name: &str) {
        let bus = "org.freedesktop.DBus";
        let path = "/org/freedesktop/DBus";
        let wait = async {
            loop {
                let reply = call(&self.nm, bus, path, bus, "NameHasOwner", &name).await;
                let reply = reply.unwrap().unwrap();
                if !reply.body().deserialize::<bool>().unwrap() {
                    return;
                }
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        };
        timeout(Duration::from_secs(5), wait).await.unwrap();
    }
}

/// The connection's object, for the check after a stop.
struct Active;
#[zbus::interface(name = "org.freedesktop.NetworkManager.Connection.Active")]
impl Active {
    #[zbus(property)]
    fn state(&self) -> u32 {
        2
    }
}
fn request() -> Request {
    Request {
        service: OPENVPN,
        data: HashMap::from([
            ("remote".into(), "vpn.example.invalid:1194:udp".into()),
            ("password-flags".into(), "2".into()),
        ]),
        ip: IpOptions::default(),
    }
}
#[derive(Default)]
struct Given {
    code: bool,
    unchecked: bool,
    waits: bool,
}
impl Secrets for Given {
    fn answer<'a>(&'a mut self, _: &'a [String]) -> BoxFuture<'a, Result<Answers, VpnError>> {
        Box::pin(async {
            if self.waits {
                std::future::pending::<()>().await;
            }
            Ok(Answers::from([(
                "password".into(),
                Zeroizing::new(PASSWORD.into()),
            )]))
        })
    }
    fn has_code(&self) -> bool {
        self.code
    }
    fn unchecked_passphrase(&self) -> bool {
        self.unchecked
    }
}

#[tokio::test]
async fn a_tunnel_comes_up_with_its_secret_only_through_the_agent() {
    let Some(fake) = fake(Play::Up, ["yes", "yes"]).await else {
        return;
    };
    let (tunnel, stages) = fake.start(false).await;
    let tunnel = tunnel.unwrap();
    assert!(!stages.contains(&Stage::Approval));
    let info = tunnel.info();
    assert_eq!(info.address, "198.51.100.9".parse().ok());
    // Link-local addresses say nothing to the user.
    assert_eq!(info.address6, None);
    assert_eq!(info.server, "vpn.example.invalid");
    assert_eq!(info.interface.as_deref(), Some("tun-test"));
    // This interface does not exist: no counts, and no error.
    assert_eq!(tunnel.traffic(), None);
    {
        let seen = lock(&fake.seen);
        assert!(!seen.settings.contains(PASSWORD) && !seen.settings.contains("\"secrets\""));
        for part in ["password-flags", "permissions", "user:", "autoconnect"] {
            assert!(seen.settings.contains(part), "{part}");
        }
        assert!(seen.options.contains("volatile") && seen.options.contains("dbus-client"));
        assert_eq!(seen.secrets.len(), 1);
        assert_eq!(seen.secrets[0].as_ref().unwrap()["password"], PASSWORD);
        let error = "org.freedesktop.NetworkManager.SecretAgent";
        assert_eq!(seen.foreign, Some(format!("{error}.NoSecrets")));
        // For our own connection never `NoSecrets`.
        assert_eq!(seen.cancelled, Some(format!("{error}.UserCanceled")));
    }
    Box::new(tunnel).stop(false).await.unwrap();
    assert_eq!(lock(&fake.seen).deactivations, 1);
}

/// The kernel's tables with a default route of eth0 and of these interfaces, which wins.
fn routes(fake: &Fake, v4: &[&str], v6: &[&str]) {
    let zero = "0".repeat(32);
    let mut table = "Iface Destination Gateway Flags RefCnt Use Metric Mask MTU Window IRTT\n\
        eth0 00000000 0100000A 0003 0 0 100 00000000 0 0 0\n\
        tun-test 0000000A 00000000 0001 0 0 50 000000FF 0 0 0\n"
        .to_owned();
    for name in v4 {
        table += &format!("{name} 00000000 00000000 0001 0 0 50 00000000 0 0 0\n");
    }
    let mut table6 = format!("{zero} 00 {zero} 00 {zero} 00000064 1 0 00000003 eth0\n");
    for name in v6 {
        table6 += &format!("{zero} 00 {zero} 00 {zero} 00000032 1 0 00000003 {name}\n");
    }
    let folder = fake.bus.folder.path();
    std::fs::write(folder.join("route"), table).unwrap();
    std::fs::write(folder.join("ipv6_route"), table6).unwrap();
}

#[tokio::test]
async fn a_tunnel_says_what_the_computer_really_routes_through_it() {
    let Some(fake) = fake(Play::Up, ["yes", "yes"]).await else {
        return;
    };
    const TUNNEL: &[&str] = &["tun-test"];
    // No tables: nothing is claimed.
    let mut tunnel = fake.start(false).await.0.unwrap();
    assert_eq!(tunnel.info().routing, None);
    // NetworkManager sets the routes a moment later. The first look is immediate.
    routes(&fake, TUNNEL, &[]);
    let event = timeout(Duration::from_secs(3), tunnel.next()).await;
    let Ok(TunnelEvent::Info(info)) = event else {
        panic!("no news about the routes");
    };
    assert_eq!(info.routing, Some(Routing::AllIpv4));
    for (v4, v6, expected) in [
        (TUNNEL, TUNNEL, Routing::All),
        (&[], &[], Routing::VpnOnly),
        // Half of the internet goes past it, so this is not "all".
        (&[], TUNNEL, Routing::VpnOnly),
        (&["wlan0"], &[], Routing::VpnOnly),
    ] {
        routes(&fake, v4, v6);
        assert!(tunnel.read_routing() || tunnel.info.routing == Some(expected));
        assert_eq!(tunnel.info().routing, Some(expected));
        assert!(!tunnel.read_routing());
    }
    // Two halves win over a default route, whoever has them.
    let halves = |name: &str| {
        let half = |start: u32| {
            let [start, mask] = [start << 31, 1 << 31].map(u32::to_be);
            format!("{name} {start:08X} 00000000 0001 0 0 900 {mask:08X} 0 0 0\n")
        };
        [half(0), half(1)]
    };
    let blocks = |name: &str, blocks: &[(&str, u8)]| {
        let zero = "0".repeat(32);
        let line = |(start, length): &(&str, u8)| {
            format!("{start:0<32} {length:02x} {zero} 00 {zero} 00000384 1 0 00000001 {name}\n")
        };
        blocks.iter().map(line).collect::<String>()
    };
    let (ours, theirs) = (halves("tun-test"), halves("tun9"));
    // As OpenVPN adds them.
    let public = &[("0", 3), ("2", 4), ("3", 4), ("fc", 7)];
    for (v4, v6, more, more6, expected) in [
        (
            &[][..],
            &[][..],
            ours.concat(),
            String::new(),
            Routing::AllIpv4,
        ),
        (&[], &[], ours[0].clone(), String::new(), Routing::VpnOnly),
        (
            TUNNEL,
            TUNNEL,
            theirs.concat(),
            String::new(),
            Routing::VpnOnly,
        ),
        (
            TUNNEL,
            TUNNEL,
            theirs[1].clone(),
            String::new(),
            Routing::VpnOnly,
        ),
        (
            &[],
            &[],
            ours.concat(),
            blocks("tun-test", public),
            Routing::All,
        ),
        (
            &[],
            &[],
            ours.concat(),
            blocks("tun-test", &[("0", 1), ("8", 1)]),
            Routing::All,
        ),
        (
            TUNNEL,
            TUNNEL,
            String::new(),
            blocks("tun9", public),
            Routing::AllIpv4,
        ),
        // Multicast, and a network too small to matter.
        (
            TUNNEL,
            TUNNEL,
            format!(
                "eth0 {:08X} 00000000 0001 0 0 0 {:08X} 0 0 0\n",
                (0xE000_0000_u32).to_be(),
                (0xF000_0000_u32).to_be()
            ),
            blocks("eth0", &[("fe80", 64), ("ff", 8)]),
            Routing::All,
        ),
    ] {
        routes(&fake, v4, v6);
        for (name, more) in [("route", &more), ("ipv6_route", &more6)] {
            let path = fake.bus.folder.path().join(name);
            let table = std::fs::read_to_string(&path).unwrap();
            std::fs::write(path, table + more).unwrap();
        }
        assert_eq!(tunnel.routing(), Some(expected), "{more}{more6}");
    }
    // A kernel without IPv6.
    routes(&fake, TUNNEL, &[]);
    std::fs::remove_file(fake.bus.folder.path().join("ipv6_route")).unwrap();
    assert_eq!(tunnel.routing(), Some(Routing::AllIpv4));
    Box::new(tunnel).stop(false).await.unwrap();
    // Known at once if the routes are there first.
    let tunnel = fake.start(false).await.0.unwrap();
    assert_eq!(tunnel.info().routing, Some(Routing::AllIpv4));
    Box::new(tunnel).stop(false).await.unwrap();
}

#[tokio::test]
async fn another_program_gets_nothing_from_the_agent() {
    let Some(fake) = fake(Play::Up, ["yes", "yes"]).await else {
        return;
    };
    let tunnel = fake.start(false).await.0.unwrap();
    let agent = lock(&fake.seen).agent.clone().unwrap();
    let stranger = fake.bus.connect().await;
    let answer = ask(&stranger, &agent, "any", "vpn", &["password"]).await;
    let error = "org.freedesktop.NetworkManager.SecretAgent.NotAuthorized";
    assert_eq!(answer, Err(error.into()));
    // Saving and deleting succeed and do nothing.
    let path = ObjectPath::from_static_str_unchecked("/");
    let interface = "org.freedesktop.NetworkManager.SecretAgent";
    for method in ["SaveSecrets", "DeleteSecrets"] {
        let body = (Settings::new(), &path);
        fake.nm
            .call_method(Some(agent.as_str()), AGENT, Some(interface), method, &body)
            .await
            .unwrap();
    }
    drop(tunnel);
}

#[tokio::test]
async fn a_second_request_is_the_rejection() {
    let Some(fake) = fake(Play::Reject, ["yes", "yes"]).await else {
        return;
    };
    let (result, _) = fake.start(false).await;
    // NetworkManager itself says "no secrets".
    assert!(matches!(result, Err(VpnError::Rejected)));
    let seen = lock(&fake.seen);
    assert_eq!(seen.secrets.len(), 2);
    let error = "org.freedesktop.NetworkManager.SecretAgent.UserCanceled";
    assert_eq!(seen.secrets[1], Err(error.into()));
}

#[tokio::test]
async fn a_rejection_counts_even_if_the_service_goes_away() {
    let Some(fake) = fake(Play::Vanish, ["yes", "yes"]).await else {
        return;
    };
    // Not `lost`, which would be tried again with the same password.
    let (result, _) = fake.start(false).await;
    assert_eq!(result.err(), Some(VpnError::Rejected));
}

#[tokio::test]
async fn only_the_service_withdraws_a_question_and_can_ask_again() {
    /// The user does not answer the first question.
    struct Slow {
        asked: Arc<Notify>,
        first: bool,
    }
    impl Secrets for Slow {
        fn answer<'a>(&'a mut self, _: &'a [String]) -> BoxFuture<'a, Result<Answers, VpnError>> {
            Box::pin(async {
                if std::mem::take(&mut self.first) {
                    self.asked.notify_one();
                    std::future::pending::<()>().await;
                }
                Given::default().answer(&[]).await
            })
        }
    }
    let Some(fake) = fake(Play::Nothing, ["yes", "yes"]).await else {
        return;
    };
    let asked = Arc::new(Notify::new());
    let secrets = Box::new(Slow {
        asked: asked.clone(),
        first: true,
    });
    let service = async {
        while lock(&fake.seen).uuid.is_empty() {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        let (agent, uuid) = {
            let seen = lock(&fake.seen);
            (seen.agent.clone().unwrap(), seen.uuid.clone())
        };
        let stranger = fake.bus.connect().await;
        let interface = "org.freedesktop.NetworkManager.SecretAgent";
        let cancel = async |bus: &Connection| {
            let path = "/org/freedesktop/NetworkManager/Settings/7";
            let body = (ObjectPath::from_static_str_unchecked(path), "vpn");
            let method = "CancelGetSecrets";
            match bus
                .call_method(Some(agent.as_str()), AGENT, Some(interface), method, &body)
                .await
            {
                Ok(_) => Ok(()),
                Err(zbus::Error::MethodError(name, ..)) => Err(name.to_string()),
                Err(error) => panic!("{error}"),
            }
        };
        let mut question = std::pin::pin!(ask(&fake.nm, &agent, &uuid, "vpn", &["password"]));
        tokio::select! {
            _ = &mut question => panic!("nobody answered"),
            () = asked.notified() => (),
        }
        let refused = cancel(&stranger).await;
        assert_eq!(refused, Err(format!("{interface}.NotAuthorized")));
        let still = timeout(Duration::from_millis(200), &mut question).await;
        assert!(still.is_err());
        assert_eq!(cancel(&fake.nm).await, Ok(()));
        assert_eq!(question.await, Err(format!("{interface}.AgentCanceled")));
        // Withdrawn is not refused: nothing was given, so the password still counts.
        let again = ask(&fake.nm, &agent, &uuid, "vpn", &["password"]).await;
        assert_eq!(again.unwrap()["password"], PASSWORD);
        state(&fake.nm, 5, 1).await;
    };
    let ((result, _), ()) = tokio::join!(fake.start_with(secrets, false), service);
    Box::new(result.unwrap()).stop(false).await.unwrap();
}

#[tokio::test]
async fn permission_is_read_before_any_call() {
    let cases = [
        // answers, desktop, silent, result, activations, approval shown
        (["yes", "yes"], false, true, None, 1, false),
        (["auth", "yes"], true, false, None, 1, true),
        (
            ["auth", "yes"],
            true,
            true,
            Some(VpnError::ApprovalNeeded),
            0,
            false,
        ),
        (
            ["yes", "auth"],
            false,
            false,
            Some(VpnError::Permission),
            0,
            false,
        ),
        (
            ["no", "auth"],
            true,
            false,
            Some(VpnError::Permission),
            0,
            false,
        ),
        (
            ["yes", "no"],
            true,
            true,
            Some(VpnError::Permission),
            0,
            false,
        ),
        (
            ["yes", ""],
            true,
            false,
            Some(VpnError::Permission),
            0,
            false,
        ),
    ];
    for (answers, desktop, silent, expected, activations, approval) in cases {
        let Some(fake) = fake(Play::Up, answers).await else {
            return;
        };
        if desktop {
            fake.seat(false, true, "wayland").await;
        }
        let (result, stages) = fake.start(silent).await;
        assert_eq!(result.as_ref().err(), expected.as_ref(), "{answers:?}");
        assert_eq!(lock(&fake.seen).activations, activations, "{answers:?}");
        assert_eq!(approval, stages.contains(&Stage::Approval), "{answers:?}");
        if let Ok(tunnel) = result {
            // Who had to approve the start is not asked again for the stop.
            let stop = timeout(Duration::from_secs(5), Box::new(tunnel).stop(false));
            assert_eq!(stop.await, Ok(Ok(())), "{answers:?}");
            assert_eq!(lock(&fake.seen).deactivations, u32::from(!approval));
        }
    }
}

/// Seen with polkit 122: it can take 15 s, and then answers yes.
#[tokio::test]
async fn a_slow_or_failed_permission_check_is_not_a_refusal() {
    for (play, expected) in [
        (Play::Stall, None),
        (Play::Broken, Some(VpnError::Activation)),
    ] {
        let Some(fake) = fake(play, ["yes", "yes"]).await else {
            return;
        };
        let (result, _) = fake.start(false).await;
        assert_eq!(result.as_ref().err(), expected.as_ref());
    }
}

#[tokio::test]
async fn a_stop_after_an_approval_waits_until_the_connection_is_gone() {
    for removed in [true, false] {
        let Some(fake) = fake(Play::Up, ["auth", "auth"]).await else {
            return;
        };
        fake.seat(false, true, "wayland").await;
        let tunnel = fake.start(false).await.0.unwrap();
        let server = fake.nm.object_server();
        assert!(server.at(ACTIVE_PATH, Active).await.unwrap());
        let name = tunnel.link.bus.unique_name().unwrap().to_string();
        let manager = async {
            // The end of the bus connection is what ends the VPN.
            fake.gone(&name).await;
            if removed {
                tokio::time::sleep(Duration::from_millis(500)).await;
                assert!(server.remove::<Active, _>(ACTIVE_PATH).await.unwrap());
            }
            Instant::now()
        };
        let stop = async {
            let result = Box::new(tunnel).stop(false).await;
            (result, Instant::now())
        };
        let both = async { tokio::join!(stop, manager) };
        let ((result, stopped), done) = timeout(GONE * 2, both).await.unwrap();
        if removed {
            assert_eq!(result, Ok(()));
            assert!(stopped > done);
        } else {
            assert_eq!(result, Err(VpnError::Cleanup));
        }
        assert_eq!(lock(&fake.seen).deactivations, 0);
    }
}

#[tokio::test]
async fn no_dialog_could_appear_outside_a_local_desktop_session() {
    for (remote, active, kind) in [
        (true, true, "wayland"),
        (false, false, "x11"),
        (false, true, "tty"),
    ] {
        let Some(fake) = fake(Play::Up, ["auth", "auth"]).await else {
            return;
        };
        fake.seat(remote, active, kind).await;
        let (result, _) = fake.start(false).await;
        assert!(matches!(result, Err(VpnError::Permission)), "{kind}");
        assert_eq!(lock(&fake.seen).activations, 0);
    }
}

#[tokio::test]
async fn reasons_and_refusals_have_their_own_error() {
    let cases = [
        (Play::Reason(2), VpnError::Cancelled),
        (Play::Reason(6), VpnError::Timeout),
        (Play::Reason(8), VpnError::PluginOutdated),
        (Play::Reason(9), VpnError::NeedsSignIn(Need::Password)),
        (Play::Refuse, VpnError::Permission),
    ];
    for (play, expected) in cases {
        let Some(fake) = fake(play, ["yes", "yes"]).await else {
            return;
        };
        let (result, _) = fake.start(true).await;
        assert_eq!(result.err(), Some(expected));
        // A refusal is not tried again.
        assert_eq!(lock(&fake.seen).activations, 1);
    }
}

#[test]
fn reason_table() {
    let get = |code, connected, unchecked| reason(code, connected, unchecked, "missing");
    assert_eq!(get(3, false, false), VpnError::Lost);
    assert_eq!(get(5, false, false), VpnError::Configuration);
    assert_eq!(get(7, false, false), VpnError::ClientMissing("missing"));
    assert_eq!(get(10, false, false), VpnError::Rejected);
    assert_eq!(get(0, false, true), VpnError::PassphraseWrong);
    assert_eq!(get(0, false, false), VpnError::Activation);
    assert_eq!(get(2, true, false), VpnError::Cancelled);
    for code in [0, 3, 4, 7, 8] {
        assert_eq!(get(code, true, true), VpnError::Lost);
    }
}

#[tokio::test]
async fn slow_reads_keep_the_tunnel_and_a_dead_service_ends_it() {
    let Some(fake) = fake(Play::Slow, ["yes", "yes"]).await else {
        return;
    };
    // Its signal came before the reply that names the connection.
    let mut tunnel = fake.start(false).await.0.unwrap();
    assert_eq!(tunnel.info().address, None);
    assert!(
        timeout(Duration::from_secs(3), tunnel.next())
            .await
            .is_err()
    );
    fake.nm.clone().close().await.unwrap();
    let event = timeout(Duration::from_secs(5), tunnel.next()).await;
    assert!(matches!(event, Ok(TunnelEvent::Lost(VpnError::Lost))));
    // Reported once.
    let more = timeout(Duration::from_millis(100), tunnel.next()).await;
    assert!(more.is_err());
    Box::new(tunnel).stop(false).await.unwrap();
}

#[tokio::test]
async fn stopping_elsewhere_and_dropping_both_end_it() {
    let Some(fake) = fake(Play::Up, ["yes", "yes"]).await else {
        return;
    };
    let mut tunnel = fake.start(false).await.0.unwrap();
    state(&fake.nm, 7, 2).await;
    let event = timeout(Duration::from_secs(5), tunnel.next()).await;
    assert!(matches!(event, Ok(TunnelEvent::Lost(VpnError::Cancelled))));

    // The VPN is bound to this name, so the name has to go with the tunnel.
    let name = tunnel.link.bus.unique_name().unwrap().to_string();
    drop(tunnel);
    fake.gone(&name).await;

    // Also in the middle of an activation.
    let Some(fake) = self::fake(Play::Nothing, ["yes", "yes"]).await else {
        return;
    };
    let stage = StageSender::new(Stage::SigningIn);
    let secrets = Box::new(Given::default());
    let start = activate_on(fake.bus.system(), request(), secrets, false, &stage);
    assert!(timeout(Duration::from_secs(2), start).await.is_err());
    let name = lock(&fake.seen).agent.clone().unwrap();
    fake.gone(&name).await;
}

/// The supervisor waits for the clone of its stage before it says "disconnected".
#[tokio::test]
async fn an_abandoned_activation_holds_the_stage_until_the_connection_is_gone() {
    for removed in [true, false] {
        let Some(fake) = fake(Play::Nothing, ["yes", "yes"]).await else {
            return;
        };
        let server = fake.nm.object_server();
        assert!(server.at(ACTIVE_PATH, Active).await.unwrap());
        let (stage, mut stages) = watch::channel(Stage::SigningIn);
        let secrets = Box::new(Given::default());
        let start = activate_on(fake.bus.system(), request(), secrets, false, &stage);
        assert!(timeout(Duration::from_secs(1), start).await.is_err());
        drop(stage);
        let name = lock(&fake.seen).agent.clone().unwrap();
        fake.gone(&name).await;
        let early = timeout(Duration::from_millis(300), async {
            while stages.changed().await.is_ok() {}
        });
        assert!(early.await.is_err(), "released while the VPN was up");
        if removed {
            assert!(server.remove::<Active, _>(ACTIVE_PATH).await.unwrap());
        }
        let released = async { while stages.changed().await.is_ok() {} };
        timeout(GONE * 2, released).await.unwrap();
        assert_eq!(*stages.borrow() == Stage::Failed, !removed);
    }
}

/// The dialog of the system is open, so the path of the connection is not known yet.
#[tokio::test]
async fn an_attempt_given_up_during_the_approval_is_looked_up_by_its_id() {
    let Some(fake) = fake(Play::Nothing, ["auth", "auth"]).await else {
        return;
    };
    fake.seat(false, true, "wayland").await;
    let (stage, mut stages) = watch::channel(Stage::SigningIn);
    let secrets = Box::new(Given::default());
    let start = activate_on(fake.bus.system(), request(), secrets, false, &stage);
    assert!(timeout(Duration::from_secs(2), start).await.is_err());
    assert_eq!(*stages.borrow(), Stage::Approval);
    drop(stage);
    let released = async { while stages.changed().await.is_ok() {} };
    timeout(GONE * 2, released).await.unwrap();
    assert_eq!(*stages.borrow(), Stage::Approval);

    let value = |value: Value<'static>| OwnedValue::try_from(value).unwrap();
    let with = |state: u32| {
        let properties = HashMap::from([
            ("Uuid".to_owned(), value(Value::from("ours"))),
            ("State".to_owned(), value(Value::from(state))),
        ]);
        let path = OwnedObjectPath::try_from(ACTIVE_PATH).unwrap();
        HashMap::from([(path, HashMap::from([(ACTIVE.to_owned(), properties)]))])
    };
    assert!(has_uuid(&with(1), "ours") && !has_uuid(&with(1), "other"));
    assert!(!has_uuid(&with(4), "ours"));
}

#[tokio::test]
async fn only_the_end_of_a_sleep_counts() {
    let Some(fake) = fake(Play::Nothing, ["yes", "yes"]).await else {
        return;
    };
    fake.nm.request_name(LOGIND).await.unwrap();
    let system = fake.bus.system();
    let mut woken = Box::pin(woken_on(&system));
    let sleep = async |sleeps: bool| {
        SignalEmitter::new(&fake.nm, "/org/freedesktop/login1")
            .unwrap()
            .emit("org.freedesktop.login1.Manager", "PrepareForSleep", &sleeps)
            .await
            .unwrap();
    };
    let wait = Duration::from_millis(500);
    assert!(timeout(wait, &mut woken).await.is_err());
    sleep(true).await;
    assert!(timeout(wait, &mut woken).await.is_err());
    sleep(false).await;
    assert!(timeout(GONE, woken).await.unwrap().is_ok());
}

#[tokio::test]
async fn detection_needs_the_service_and_its_plugin() {
    let Some(bus) = Bus::start() else {
        return;
    };
    let missing = |result| match result {
        Err(VpnError::ClientMissing(text)) => text,
        _ => panic!("something is missing"),
    };
    let system = bus.system();
    assert_eq!(
        missing(system.available(OPENVPN).await),
        setup::NO_NETWORK_MANAGER
    );
    let nm = bus.connect().await;
    nm.request_name(NM).await.unwrap();
    system.available(OPENVPN).await.unwrap();
    assert_eq!(
        missing(system.available(OPENCONNECT).await),
        setup::NO_OPENCONNECT_PLUGIN
    );
    let system = System {
        address: Some("unix:path=/nonexistent/bus".into()),
        plugins: Vec::new(),
        routes: PathBuf::new(),
    };
    assert_eq!(
        missing(system.available(OPENVPN).await),
        setup::NO_NETWORK_MANAGER
    );
}

#[test]
fn plugin_options_are_found_in_the_program() {
    let folder = tempfile::tempdir().unwrap();
    let program = folder.path().join("service");
    std::fs::write(&program, b"\x7fELF\0data-ciphers-fallback\0tls-auth\0").unwrap();
    let text = format!(
        "[Other]\nservice={OPENVPN}\n[VPN Connection]\nservice = {OPENVPN}\nprogram={}\n",
        program.display()
    );
    let plugin = Plugin::parse(&text, OPENVPN).unwrap();
    assert!(plugin.supports("data-ciphers-fallback"));
    // The end of a longer string is a shared one, its start is not.
    assert!(plugin.supports("auth"));
    assert!(!plugin.supports("data-ciphers") && !plugin.supports(""));
    assert!(Plugin::parse(&text, OPENCONNECT).is_none());
    assert!(Plugin::parse("service=x", "x").is_none());
}

/// A session has several secrets, and their order decides about the padding between them.
#[test]
fn a_reply_with_several_secrets_is_the_same_each_time() {
    let answers = || {
        let pairs = [("cookie", "a"), ("gateway", "bcd"), ("gwcert", "efghijk")];
        let pairs = pairs.map(|(key, value)| (key.into(), Zeroizing::new(value.into())));
        Reply(HashMap::from(pairs))
    };
    let bytes = |reply: &Reply| {
        let context = zvariant::serialized::Context::new_dbus(zvariant::LE, 0);
        zvariant::to_bytes(context, reply).unwrap().to_vec()
    };
    let first = bytes(&answers());
    for _ in 0..50 {
        assert!(bytes(&answers()) == first);
    }
}

#[tokio::test]
async fn each_secret_is_supplied_once() {
    let limit = Duration::from_secs(5);
    let hints = |text: &[&str]| text.iter().map(ToString::to_string).collect::<Vec<_>>();
    let password = hints(&["password", "x-vpn-message:A password is required."]);
    let question = hints(&["password", "x-vpn-message:Enter your code"]);
    for (connected, code, dynamic, again, expected) in [
        (false, false, true, &password, VpnError::Rejected),
        (
            true,
            true,
            true,
            &password,
            VpnError::NeedsSignIn(Need::Code),
        ),
        (true, false, true, &password, VpnError::Rejected),
        (false, false, false, &password, VpnError::Rejected),
        (
            false,
            false,
            false,
            &question,
            VpnError::ChallengeUnsupported,
        ),
    ] {
        let shared = Shared::default();
        let mut secrets = Given {
            code,
            ..Given::default()
        };
        let first = supply(&mut secrets, &[], &shared, dynamic, limit).await;
        assert_eq!(*first.unwrap()["password"], PASSWORD);
        lock(&shared.record).connected = connected;
        let second = supply(&mut secrets, again, &shared, dynamic, limit).await;
        assert_eq!(second.err(), Some(expected));
    }

    // A dynamic challenge is another secret. Its second request means a wrong code.
    struct Code;
    impl Secrets for Code {
        fn answer<'a>(&'a mut self, _: &'a [String]) -> BoxFuture<'a, Result<Answers, VpnError>> {
            let code = Zeroizing::new("123456".to_owned());
            Box::pin(async { Ok(Answers::from([("challenge-response".into(), code)])) })
        }
    }
    let shared = Shared::default();
    lock(&shared.record).given.insert("password".into());
    let hint = hints(&[
        "x-dynamic-challenge:challenge-response",
        "x-vpn-message:Code?",
    ]);
    assert!(supply(&mut Code, &hint, &shared, true, limit).await.is_ok());
    let again = supply(&mut Code, &hint, &shared, true, limit).await;
    assert_eq!(again.err(), Some(VpnError::Rejected));
}

#[tokio::test]
async fn a_late_answer_ends_the_attempt_and_a_withdrawn_question_does_not() {
    let shared = Shared::default();
    let mut secrets = Given {
        waits: true,
        ..Given::default()
    };
    let late = supply(&mut secrets, &[], &shared, true, Duration::from_millis(20)).await;
    assert_eq!(late.err(), Some(VpnError::PromptTimeout));

    let shared = Arc::new(Shared::default());
    let (questions, waiting) = mpsc::channel(4);
    let keeper = tokio::spawn(keep(Box::new(secrets), waiting, shared.clone(), true));
    let (reply, answer) = oneshot::channel();
    let hints = Vec::new();
    questions
        .send(Question { hints, reply })
        .await
        .ok()
        .unwrap();
    drop(answer);
    drop(questions);
    timeout(Duration::from_secs(5), keeper)
        .await
        .unwrap()
        .unwrap();
    assert!(shared.cause().is_none());
}

#[test]
fn silence_is_an_interruption_until_a_byte_arrives() {
    let start = Instant::now();
    let at = |seconds| start + Duration::from_secs(seconds);
    let mut meter = Meter::default();
    let is = |event: Option<TunnelEvent>| match event {
        None => "",
        Some(TunnelEvent::Interrupted) => "interrupted",
        Some(TunnelEvent::Resumed) => "resumed",
        _ => "other",
    };
    // Idle: nothing goes out, so nothing is missing.
    for seconds in [0, 5, 100, 200] {
        assert_eq!(is(meter.sample(at(seconds), Some((10, 10)))), "");
    }
    for (millis, counts, expected) in [
        // The silence counts from the last sample before something went out.
        (205_000, (10, 11), ""),
        (210_000, (10, 12), ""),
        (215_000, (10, 12), ""),
        // A tick a moment early still counts.
        (219_999, (10, 12), "interrupted"),
        (230_000, (10, 13), ""),
        (300_000, (11, 14), "resumed"),
        (305_000, (12, 14), ""),
        // A byte in between starts the time again.
        (310_000, (12, 15), ""),
        (315_000, (13, 16), ""),
        (320_000, (13, 17), ""),
        (330_000, (13, 18), ""),
        (335_000, (13, 18), "interrupted"),
    ] {
        let now = start + Duration::from_millis(millis);
        assert_eq!(is(meter.sample(now, Some(counts))), expected, "{millis}");
    }
    // The interface is gone: no counts, not an error.
    assert_eq!(is(meter.sample(at(400), None)), "");
}

#[test]
fn counters_routes_and_names_are_read_from_the_system() {
    let folder = tempfile::tempdir().unwrap();
    let statistics = folder.path().join("tun0/statistics");
    std::fs::create_dir_all(&statistics).unwrap();
    std::fs::write(statistics.join("rx_bytes"), "12\n").unwrap();
    std::fs::write(statistics.join("tx_bytes"), "34\n").unwrap();
    assert_eq!(counters(folder.path(), "tun0"), Some((12, 34)));
    for name in ["tun1", "", "..", "../x"] {
        assert_eq!(counters(folder.path(), name), None);
    }

    let v4 = "Iface\tDestination\tGateway\tFlags\tRefCnt\tUse\tMetric\tMask\tMTU\tWindow\tIRTT\n\
        eth0\t00000000\t0100000A\t0003\t0\t0\t100\t00000000\t0\t0\t0\n\
        tun0\t00000000\t00000000\t0001\t0\t0\t50\t00000000\t0\t0\t0\n\
        tun0\t0000000A\t00000000\t0001\t0\t0\t50\t000000FF\t0\t0\t0\n";
    assert!(routes_everything(v4, false, "tun0") && !routes_everything(v4, false, "eth0"));
    let zero = "0".repeat(32);
    let v6 = format!(
        "{zero} 00 {zero} 00 {zero} 00000064 00000001 00000000 00000003 eth0\n\
         {zero} 00 {zero} 00 {zero} ffffffff 00000001 00000000 00200200 lo\n"
    );
    assert!(routes_everything(&v6, true, "eth0") && !routes_everything(&v6, true, "lo"));
    for table in ["", "\n", "x", "eth0 00000000", &zero] {
        assert!(!routes_everything(table, false, "eth0"));
        assert!(!routes_everything(table, true, "eth0"));
    }

    for (remote, expected) in [
        ("vpn.invalid:1194:udp", "vpn.invalid"),
        ("[2001:db8::1]:1194:udp", "2001:db8::1"),
        ("vpn.invalid", "vpn.invalid"),
        ("a.invalid:1:udp, b.invalid:2:tcp", ""),
    ] {
        let mut request = request();
        request.data.insert("remote".into(), remote.into());
        assert_eq!(server(&request), expected);
    }
    assert_eq!(other_in(&tree("tun0")).as_deref(), Some("Other office"));
}

#[tokio::test]
async fn secrets_and_control_characters_in_the_settings_are_refused() {
    for (key, value) in [
        ("password", PASSWORD),
        ("cookie", "c"),
        ("remote", "a\nb"),
        ("x\0y", ""),
    ] {
        let mut request = request();
        request.data.insert(key.into(), value.into());
        let system = System {
            address: Some("unix:path=/nonexistent/bus".into()),
            plugins: Vec::new(),
            routes: PathBuf::new(),
        };
        let stage = StageSender::new(Stage::SigningIn);
        let secrets = Box::new(Given::default());
        let result = activate_on(system, request, secrets, false, &stage).await;
        assert!(matches!(result, Err(VpnError::Internal)));
    }
}
