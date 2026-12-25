use super::{
    super::{BoxFuture, Session, Stage, StageSender, Tunnel, TunnelEvent, TunnelInfo, VpnError},
    broker::{PROBE, READY},
    client::{BrokerTunnel, Channel, Question, start_on},
    openconnect::{Host, Limits, Line, arguments, drive, parse},
    protocol::{FromBroker, LIMIT, ToBroker, read, write},
    *,
};
use rs_termix_core::{
    OpenVpnSpec,
    vpn_material::{Bundle, Material},
};
use std::{
    net::IpAddr,
    process::Stdio,
    sync::{Arc, Mutex},
};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt, DuplexStream, duplex},
    process::Child,
    sync::{mpsc, watch},
};
use zeroize::Zeroizing;

const PIN: &str = "pin-sha256:AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA=";
fn secret(text: &str) -> Zeroizing<String> {
    Zeroizing::new(text.into())
}
fn openconnect() -> ToBroker {
    ToBroker::OpenConnect {
        protocol: "gp".into(),
        cookie: secret("test-cookie"),
        connect_url: secret("https://gw.invalid:443/"),
        fingerprint: secret(PIN),
        resolve: Some(secret("gw.invalid:192.0.2.7")),
    }
}
fn certificate(size: usize) -> Vec<u8> {
    use base64::{Engine, engine::general_purpose::STANDARD};
    let body = STANDARD.encode(vec![7u8; size]);
    format!("-----BEGIN CERTIFICATE-----\n{body}\n-----END CERTIFICATE-----\n").into_bytes()
}
fn openvpn() -> serde_json::Value {
    let mut material = Bundle::new();
    material.insert(Material::Ca, &certificate(90)).unwrap();
    let request = ToBroker::OpenVpn {
        spec: serde_json::from_value::<OpenVpnSpec>(serde_json::json!({
            "remotes": [{"host": "vpn.example.invalid", "port": 1194, "proto": "udp"}],
            "needs": ["ca"], "password": true, "routing": "all",
            "options": {"remote-cert-tls": "server"},
        }))
        .unwrap(),
        material,
        username: Some("tester".into()),
        password: Some(secret("synthetic")),
        passphrase: None,
    };
    serde_json::to_value(&request).unwrap()
}

#[test]
fn messages_have_fixed_names_and_refuse_unknown_fields() {
    let stop = serde_json::to_string(&ToBroker::Stop { keep_session: true }).unwrap();
    assert_eq!(stop, r#"{"stop":{"keepSession":true}}"#);
    for text in [
        r#"{"stop":{"keepSession":true,"path":"/bin/sh"}}"#,
        r#"{"answer":{"value":"1"},"stop":{"keepSession":true}}"#,
        r#"{"run":{}}"#,
    ] {
        assert!(serde_json::from_str::<ToBroker>(text).is_err(), "{text}");
    }
    let bytes = FromBroker::Traffic { r#in: 1, out: 2 };
    assert_eq!(
        serde_json::to_string(&bytes).unwrap(),
        r#"{"traffic":{"in":1,"out":2}}"#
    );
    assert!(matches!(
        serde_json::from_str(r#"{"stage":"signing-in"}"#),
        Ok(FromBroker::Stage(Stage::SigningIn))
    ));
}

#[test]
fn every_field_refuses_line_ends_nul_and_lengths_out_of_range() {
    let parse = |value: &serde_json::Value| serde_json::from_value::<ToBroker>(value.clone());
    let valid = |value: &serde_json::Value| parse(value).is_ok_and(|r| r.valid());
    let connect = serde_json::to_value(openconnect()).unwrap();
    let vpn = openvpn();
    assert!(valid(&connect) && valid(&vpn));

    let connect_fields = ["protocol", "cookie", "connectUrl", "fingerprint", "resolve"];
    let connect_fields = connect_fields.map(|f| format!("/openConnect/{f}"));
    let vpn_fields = [
        "username",
        "password",
        "spec/remotes/0/host",
        "spec/options/remote-cert-tls",
        "spec/needs/0",
        "material/ca",
    ];
    let vpn_fields = vpn_fields.map(|f| format!("/openVpn/{f}"));
    for (base, fields) in [(&connect, &connect_fields[..]), (&vpn, &vpn_fields[..])] {
        for field in fields {
            let old = base.pointer(field).unwrap().as_str().unwrap().to_owned();
            for end in ["\n", "\r", "\0", "\r\nplugin x"] {
                let mut bad = base.clone();
                *bad.pointer_mut(field).unwrap() = format!("{old}{end}").into();
                if field == "/openVpn/material/ca" && end != "\0" {
                    // Text around the envelope is dropped, so nothing of it is left.
                    let Ok(ToBroker::OpenVpn { material, .. }) = parse(&bad) else {
                        continue;
                    };
                    let kept = material.get(Material::Ca).unwrap();
                    assert!(!String::from_utf8_lossy(kept).contains("plugin"));
                    continue;
                }
                assert!(!valid(&bad), "{field} {end:?}");
            }
            let mut bad = base.clone();
            *bad.pointer_mut(field).unwrap() = "".into();
            assert!(!valid(&bad), "{field} empty");
        }
    }
    for (base, field, most) in [
        (&vpn, "/openVpn/username", 256),
        (&vpn, "/openVpn/password", 1024),
    ] {
        let mut value = base.clone();
        *value.pointer_mut(field).unwrap() = "a".repeat(most).into();
        assert!(valid(&value), "{field}");
        *value.pointer_mut(field).unwrap() = "a".repeat(most + 1).into();
        assert!(!valid(&value), "{field}");
    }
    // A passphrase without a key, a file that the profile does not name, a missing login.
    for (field, value) in [
        ("passphrase", "x".into()),
        ("material", serde_json::json!({})),
        ("username", serde_json::Value::Null),
        ("path", "/bin/sh".into()),
    ] {
        let mut bad = vpn.clone();
        bad["openVpn"][field] = value;
        assert!(!valid(&bad), "{field}");
    }
    for (field, value) in [
        ("protocol", "--script"),
        ("resolve", "other.invalid:192.0.2.7"),
        ("connectUrl", "http://gw.invalid/"),
        ("connectUrl", "https://gw.invalid/?x=1"),
        ("fingerprint", "sha1:ab"),
        ("cookie", "a'; exit 0; '"),
    ] {
        let mut bad = connect.clone();
        bad["openConnect"][field] = value.into();
        assert!(!valid(&bad), "{field}");
    }
    for (value, expected) in [("1", true), ("", false), ("1\n2", false)] {
        let value = secret(value);
        assert_eq!(ToBroker::Answer { value }.valid(), expected);
    }
}

#[tokio::test]
async fn the_largest_bundle_fits_one_frame_and_longer_frames_are_refused() -> Result<()> {
    let mut material = Bundle::new();
    material.insert(Material::Ca, &certificate(128 * 1024))?;
    let ToBroker::OpenVpn { spec, .. } = serde_json::from_value(openvpn())? else {
        unreachable!()
    };
    let request = ToBroker::OpenVpn {
        spec,
        material,
        username: Some("u".repeat(256)),
        password: Some(secret(&"\"".repeat(1024))),
        passphrase: None,
    };
    let (mut left, mut right) = duplex(4096);
    let (sent, got) = tokio::join!(write(&mut left, &request), read::<ToBroker>(&mut right));
    sent?;
    assert!(got?.valid());

    let long = ToBroker::Answer {
        value: secret(&"a".repeat(LIMIT)),
    };
    assert!(write(&mut left, &long).await.is_err());
    for length in [0, LIMIT as u32 + 1, u32::MAX] {
        left.write_u32(length).await?;
        assert!(read::<ToBroker>(&mut right).await.is_err());
    }
    // Something after the message, inside the same frame.
    left.write_u32(4).await?;
    left.write_all(b"{}{}").await?;
    assert!(read::<ToBroker>(&mut right).await.is_err());
    Ok(())
}

// ---- The service side. ----

fn failed(report: &FromBroker, expected: &str) -> bool {
    matches!(report, FromBroker::Failed { code } if code == expected)
}

#[tokio::test]
async fn setup_probe_only_acknowledges_the_service() -> Result<()> {
    let (mut client, server) = duplex(64);
    client.write_u32(PROBE).await?;
    broker::serve(server, std::future::pending(), async |_, _, _| {
        panic!("a probe starts nothing")
    })
    .await?;
    assert_eq!(client.read_u8().await?, READY);
    Ok(())
}

#[tokio::test]
async fn an_invalid_first_message_starts_nothing() -> Result<()> {
    let stop = br#"{"stop":{"keepSession":false}}"#.to_vec();
    let mut bad = openvpn();
    bad["openVpn"]["spec"]["options"]["plugin"] = "x".into();
    for body in [stop, b"{".to_vec(), serde_json::to_vec(&bad)?] {
        let (mut client, server) = duplex(LIMIT);
        client.write_u32(body.len() as u32).await?;
        client.write_all(&body).await?;
        let result = broker::serve(server, std::future::pending(), async |_, _, _| {
            panic!("started")
        });
        assert!(result.await.is_err());
        assert!(failed(&read(&mut client).await?, "internal"));
    }
    // The end of the channel in the length, and in the body.
    for bytes in [&b"\0\0"[..], b"\0\0\0\x09{"] {
        let (mut client, server) = duplex(64);
        client.write_all(bytes).await?;
        drop(client);
        let result = broker::serve(server, std::future::pending(), async |_, _, _| {
            panic!("started")
        });
        assert!(result.await.is_err());
    }
    Ok(())
}

/// What the client process was told to do, by the end of its commands or by a message.
async fn told(end: &str) -> Result<Vec<String>> {
    let (mut client, server) = duplex(LIMIT);
    write(&mut client, &openconnect()).await?;
    let (stop, stopped) = tokio::sync::oneshot::channel::<()>();
    let seen = Arc::new(Mutex::new(Vec::new()));
    let log = seen.clone();
    let broker = broker::serve(
        server,
        async {
            if stopped.await.is_err() {
                std::future::pending::<()>().await;
            }
        },
        async move |_, mut commands, reports| {
            let _ = reports.send(FromBroker::Interrupted).await;
            while let Some(command) = commands.recv().await {
                log.lock().unwrap().push(match command {
                    ToBroker::Answer { value } => format!("answer {}", *value),
                    ToBroker::Stop { keep_session } => format!("stop {keep_session}"),
                    _ => "request".into(),
                });
            }
            let _ = reports.send(FromBroker::Down { clean: true }).await;
        },
    );
    let peer = async {
        let first: FromBroker = read(&mut client).await?;
        assert!(matches!(first, FromBroker::Interrupted));
        let value = secret("42");
        write(&mut client, &ToBroker::Answer { value }).await?;
        match end {
            "stop" => {
                write(&mut client, &ToBroker::Stop { keep_session: true }).await?;
                // Keeps the channel open: the message alone does not end the commands.
                client.shutdown().await?;
            }
            "second request" => write(&mut client, &openconnect()).await?,
            "garbage" => client.write_all(b"\xff\xff\xff\xff").await?,
            "half a frame" => {
                client.write_all(b"\0\0\0\x20{").await?;
                client.shutdown().await?;
            }
            "bad answer" => {
                let value = secret("1\n2");
                write(&mut client, &ToBroker::Answer { value }).await?;
            }
            "closed" => {
                drop(client);
                return Ok(());
            }
            _ => stop.send(()).unwrap(),
        }
        let last: FromBroker = read(&mut client).await?;
        assert!(matches!(last, FromBroker::Down { clean: true }), "{end}");
        anyhow::Ok(())
    };
    let both = async { tokio::join!(broker, peer) };
    let (served, peer) = timeout(Duration::from_secs(5), both).await?;
    served?;
    peer?;
    Ok(Arc::try_unwrap(seen).unwrap().into_inner().unwrap())
}

#[tokio::test]
async fn whatever_ends_the_channel_stops_the_client() -> Result<()> {
    assert_eq!(told("stop").await?, ["answer 42", "stop true"]);
    for end in [
        "second request",
        "garbage",
        "half a frame",
        "bad answer",
        "closed",
        "service stop",
    ] {
        let told = told(end).await?;
        // A command that crosses the end may be lost, which only stops it sooner.
        assert!(told.is_empty() || told == ["answer 42"], "{end}: {told:?}");
    }
    Ok(())
}

// ---- The unprivileged side. ----

fn no_question() -> Question {
    Box::new(|_, _| Box::pin(async { panic!("nothing is asked") }))
}
fn ended() -> BoxFuture<'static, Result<(), VpnError>> {
    Box::pin(async { Ok(()) })
}
fn still_running() -> BoxFuture<'static, Result<(), VpnError>> {
    Box::pin(async { Err(VpnError::Cleanup) })
}
fn boxed(channel: DuplexStream) -> Box<dyn Channel> {
    Box::new(channel)
}
fn info() -> TunnelInfo {
    TunnelInfo {
        address: "192.0.2.19".parse().ok(),
        server: "gw.invalid".into(),
        ..TunnelInfo::default()
    }
}
async fn started(ended: client::Ended) -> Result<(Box<BrokerTunnel>, DuplexStream)> {
    let (client, mut server) = duplex(LIMIT);
    let stage = StageSender::new(Stage::Resolving);
    let start = start_on(boxed(client), openconnect(), no_question(), &stage, ended);
    let peer = async {
        let request: ToBroker = read(&mut server).await?;
        assert!(request.valid());
        // `Connected` is not for the broker to say.
        for next in [Stage::Configuring, Stage::Connected] {
            write(&mut server, &FromBroker::Stage(next)).await?;
        }
        write(&mut server, &FromBroker::Up(info())).await?;
        anyhow::Ok(server)
    };
    let (tunnel, server) = tokio::join!(start, peer);
    assert_eq!(*stage.subscribe().borrow(), Stage::Configuring);
    Ok((Box::new(tunnel?), server?))
}

#[tokio::test]
async fn a_tunnel_reports_events_traffic_and_its_session() -> Result<()> {
    let (mut tunnel, mut server) = started(ended).await?;
    assert_eq!(tunnel.info().address, info().address);
    let session: Session = tunnel.session().unwrap();
    assert_eq!(*session.cookie, "test-cookie");
    assert_eq!(tunnel.traffic(), None);
    for report in [
        FromBroker::Traffic { r#in: 3, out: 4 },
        FromBroker::Interrupted,
        FromBroker::Resumed,
        FromBroker::Info(TunnelInfo::default()),
    ] {
        write(&mut server, &report).await?;
    }
    assert!(matches!(tunnel.next().await, TunnelEvent::Interrupted));
    assert_eq!(tunnel.traffic(), Some((3, 4)));
    assert!(matches!(tunnel.next().await, TunnelEvent::Resumed));
    assert!(matches!(tunnel.next().await, TunnelEvent::Info(_)));
    assert_eq!(tunnel.info().address, None);

    // A disconnect waits for the last message and for the end of the service.
    let peer = async {
        let stop: ToBroker = read(&mut server).await?;
        assert!(matches!(stop, ToBroker::Stop { keep_session: true }));
        write(&mut server, &FromBroker::Interrupted).await?;
        write(&mut server, &FromBroker::Down { clean: true }).await?;
        drop(server);
        anyhow::Ok(())
    };
    let (stopped, peer) = tokio::join!(tunnel.stop(true), peer);
    stopped?;
    peer
}

#[tokio::test]
async fn only_a_clean_end_counts_as_disconnected() -> Result<()> {
    let cleanup = |result: Result<(), VpnError>| matches!(result, Err(VpnError::Cleanup));
    for report in [None, Some(FromBroker::Down { clean: false })] {
        let (tunnel, mut server) = started(ended).await?;
        if let Some(report) = report {
            write(&mut server, &report).await?;
        }
        drop(server);
        assert!(cleanup(tunnel.stop(false).await));
    }
    // Also if `next` has already read the end. A broker that vanished said nothing about it.
    let code = |code: &str| FromBroker::Failed { code: code.into() };
    for (report, clean) in [
        (Some(FromBroker::Down { clean: false }), false),
        (Some(code("cleanup")), false),
        (None, false),
        (Some(FromBroker::Down { clean: true }), true),
        (Some(code("lost")), true),
    ] {
        let (mut tunnel, mut server) = started(ended).await?;
        if let Some(report) = report {
            write(&mut server, &report).await?;
        }
        drop(server);
        assert!(matches!(tunnel.next().await, TunnelEvent::Lost(_)));
        assert_eq!(cleanup(tunnel.stop(false).await), !clean);
    }
    let (tunnel, mut server) = started(still_running).await?;
    write(&mut server, &FromBroker::Down { clean: true }).await?;
    drop(server);
    assert!(cleanup(tunnel.stop(false).await));
    Ok(())
}

#[tokio::test]
async fn a_lost_tunnel_says_why_once() -> Result<()> {
    let code = || "rejected".into();
    let ask = FromBroker::Challenge {
        text: "Code?".into(),
        echo: false,
    };
    for (report, expected) in [
        (
            Some(FromBroker::Failed { code: code() }),
            VpnError::Rejected,
        ),
        (Some(FromBroker::Down { clean: true }), VpnError::Lost),
        (Some(FromBroker::Down { clean: false }), VpnError::Cleanup),
        (Some(ask), VpnError::from_code("needs-sign-in")),
        (None, VpnError::Lost),
    ] {
        let (mut tunnel, mut server) = started(ended).await?;
        if let Some(report) = report {
            write(&mut server, &report).await?;
        }
        drop(server);
        let TunnelEvent::Lost(error) = tunnel.next().await else {
            panic!("still up")
        };
        assert_eq!(error, expected);
        let more = timeout(Duration::from_millis(50), tunnel.next()).await;
        assert!(more.is_err());
    }
    Ok(())
}

#[tokio::test]
async fn failures_before_the_tunnel_and_dropping_close_the_channel() -> Result<()> {
    for (report, expected) in [
        (
            Some(FromBroker::Failed { code: "dns".into() }),
            VpnError::Dns,
        ),
        (
            Some(FromBroker::Failed {
                code: "/etc".into(),
            }),
            VpnError::Internal,
        ),
        (Some(FromBroker::Down { clean: false }), VpnError::Cleanup),
        (None, VpnError::Activation),
    ] {
        let (client, mut server) = duplex(LIMIT);
        let stage = StageSender::new(Stage::Resolving);
        let start = start_on(boxed(client), openconnect(), no_question(), &stage, ended);
        let peer = async {
            let _: ToBroker = read(&mut server).await?;
            if let Some(report) = report {
                write(&mut server, &report).await?;
            }
            drop(server);
            anyhow::Ok(())
        };
        let (tunnel, peer) = tokio::join!(start, peer);
        peer?;
        assert_eq!(tunnel.err(), Some(expected));
    }

    let (tunnel, mut server) = started(ended).await?;
    drop(tunnel);
    let mut rest = Vec::new();
    timeout(Duration::from_secs(5), server.read_to_end(&mut rest)).await??;
    assert!(rest.is_empty());

    Ok(())
}

// ---- The old sign-in. Its bridge is compiled once, on Linux in `nm`. ----

#[cfg(target_os = "linux")]
use super::super::nm::legacy;
use super::super::{Login, Status, Worker, oneshot, supervised, vault::Secret};
#[cfg(not(target_os = "linux"))]
use super::legacy;

/// A connected tunnel as the supervisor gets it, or one that still saves the sign-in.
async fn bridged(saves: bool) -> Result<(Box<Worker>, DuplexStream, tempfile::TempDir)> {
    let folder = tempfile::tempdir()?;
    let db = folder.path().join("test.db");
    let store = rs_termix_core::Store::open(&db).await?;
    let spec = serde_json::from_value(serde_json::json!({
        "name": "Office", "kind": "openconnect", "gateway": "vpn.example.invalid",
        "protocol": "gp", "username": "tester"
    }))?;
    let login = Login {
        db: Arc::from(db.as_path()),
        profile: store.save_network_profile(None, spec).await?,
        store,
        password: None,
        passphrase: None,
        pins: Default::default(),
        remember: false,
        tunnel: None,
    };
    let mut saved = Secret::default();
    if saves {
        saved.password = Some(crate::credentials::HANGS.into());
        saved.dirty = true;
    }
    let (tunnel, server) = started(ended).await?;
    let (stop, cancel) = oneshot::channel();
    let (tx, mut status) = watch::channel(Status::Starting);
    let task = supervised(StageSender::new(Stage::Configuring), async move {
        let start = async { Ok(tunnel as Box<dyn Tunnel>) };
        legacy::run(start, login, saved, &tx, cancel).await
    });
    let changed = timeout(Duration::from_millis(200), status.changed()).await;
    assert_eq!(changed.is_err(), saves);
    let worker = Worker {
        status,
        stop: Some(stop),
        task,
        ended: None,
        server: String::new(),
    };
    Ok((Box::new(worker), server, folder))
}

/// Without a confirmed end, the supervisor must not reconnect.
#[tokio::test]
async fn the_old_sign_in_confirms_the_end_of_a_lost_tunnel() -> Result<()> {
    let down = |clean| Some(FromBroker::Down { clean });
    for saves in [false, true] {
        for (last, expected) in [
            (None, VpnError::Cleanup),
            (down(false), VpnError::Cleanup),
            (down(true), VpnError::Lost),
        ] {
            let (mut worker, mut server, _folder) = bridged(saves).await?;
            if let Some(last) = last {
                write(&mut server, &last).await?;
            }
            drop(server);
            let event = timeout(Duration::from_secs(5), worker.next()).await?;
            assert!(matches!(event, TunnelEvent::Lost(error) if error == expected));
            let clean = expected != VpnError::Cleanup;
            assert_eq!(worker.stop(true).await.is_ok(), clean);
        }
    }
    Ok(())
}

#[tokio::test]
async fn a_disconnect_does_not_wait_for_the_keyring() -> Result<()> {
    let (worker, mut server, _folder) = bridged(true).await?;
    let peer = async {
        let stop: ToBroker = read(&mut server).await?;
        assert!(matches!(
            stop,
            ToBroker::Stop {
                keep_session: false
            }
        ));
        write(&mut server, &FromBroker::Down { clean: true }).await?;
        drop(server);
        anyhow::Ok(())
    };
    let both = async { tokio::join!(worker.stop(false), peer) };
    let (stopped, peer) = timeout(Duration::from_secs(5), both).await?;
    stopped?;
    peer
}

/// Nobody waits for the attempt any more, but the supervisor waits for its stage.
#[tokio::test]
async fn an_abandoned_start_holds_the_stage_until_the_broker_has_ended() -> Result<()> {
    let down = |clean| Some(FromBroker::Down { clean });
    for (last, ended, confirmed) in [
        (down(true), ended as client::Ended, true),
        (down(false), ended, false),
        (None, ended, false),
        (down(true), still_running, false),
    ] {
        let (client, mut server) = duplex(LIMIT);
        let (stage, mut stages) = watch::channel(Stage::Resolving);
        let start = start_on(boxed(client), openconnect(), no_question(), &stage, ended);
        assert!(timeout(Duration::from_millis(50), start).await.is_err());
        drop(stage);
        let _: ToBroker = read(&mut server).await?;
        let stop: ToBroker = read(&mut server).await?;
        assert!(matches!(stop, ToBroker::Stop { .. }));
        let early = timeout(Duration::from_millis(50), stages.changed()).await;
        assert!(early.is_err(), "released before the broker has ended");
        if let Some(last) = last {
            write(&mut server, &last).await?;
        }
        drop(server);
        while timeout(Duration::from_secs(5), stages.changed())
            .await?
            .is_ok()
        {}
        assert_eq!(*stages.borrow() != Stage::Failed, confirmed);
    }
    Ok(())
}

#[tokio::test]
async fn a_challenge_is_asked_once_and_ends_with_the_attempt() -> Result<()> {
    let (client, mut server) = duplex(LIMIT);
    let stage = StageSender::new(Stage::Resolving);
    let question: Question = Box::new(|text, echo| {
        // Without control and direction characters.
        assert_eq!((text.as_str(), echo), ("Your code", true));
        Box::pin(async { Ok(secret("123456")) })
    });
    let start = start_on(boxed(client), openconnect(), question, &stage, ended);
    let ask = || FromBroker::Challenge {
        text: "Your\n\u{202e}code\u{7}".into(),
        echo: true,
    };
    let peer = async {
        let _: ToBroker = read(&mut server).await?;
        write(&mut server, &ask()).await?;
        let answer: ToBroker = read(&mut server).await?;
        assert!(matches!(answer, ToBroker::Answer { value } if *value == "123456"));
        write(&mut server, &FromBroker::Up(info())).await?;
        anyhow::Ok(())
    };
    let (tunnel, peer) = tokio::join!(start, peer);
    peer?;
    assert!(tunnel.is_ok());

    // The client gives up while the user still thinks.
    let (client, mut server) = duplex(LIMIT);
    let question: Question = Box::new(|_, _| Box::pin(std::future::pending()));
    let start = start_on(boxed(client), openconnect(), question, &stage, ended);
    let peer = async {
        let _: ToBroker = read(&mut server).await?;
        write(&mut server, &ask()).await?;
        let code = "timeout".into();
        write(&mut server, &FromBroker::Failed { code }).await?;
        anyhow::Ok(())
    };
    let (tunnel, peer) = tokio::join!(start, peer);
    peer?;
    assert_eq!(tunnel.err(), Some(VpnError::Timeout));
    Ok(())
}

// ---- The OpenConnect process. ----

#[test]
fn the_command_holds_only_a_pinned_destination() {
    let request = openconnect();
    let (args, cookie) = arguments(&request).unwrap();
    assert_eq!(cookie, "test-cookie");
    assert!(!args.join(" ").contains(cookie));
    assert_eq!(&args[args.len() - 2..], ["--", "https://gw.invalid:443/"]);
    let resolve = ["--resolve", "gw.invalid:192.0.2.7"];
    assert!(args.windows(2).any(|a| a == resolve));
    assert!(args.contains(&"--servercert") && args.contains(&"--non-inter"));
    assert!(
        arguments(&ToBroker::Stop {
            keep_session: false
        })
        .is_none()
    );
}

#[test]
fn lines_of_the_client() {
    let ip = |text: &str| text.parse::<IpAddr>().ok();
    for (line, v4, v6) in [
        ("Configured as 10.1.2.3, with SSL connected", "10.1.2.3", ""),
        ("Connected as 10.1.2.3, using SSL", "10.1.2.3", ""),
        ("Connected as 10.1.2.3", "10.1.2.3", ""),
        ("Configured as 10.1.2.3 with anything", "10.1.2.3", ""),
        (
            "Configured as 2001:db8::1/64, with SSL connected\r",
            "",
            "2001:db8::1",
        ),
        (
            "Configured as 10.1.2.3/8 + 2001:db8::1/64, with SSL",
            "10.1.2.3",
            "2001:db8::1",
        ),
    ] {
        assert_eq!(
            parse(line),
            Some(Line::Configured(ip(v4), ip(v6))),
            "{line}"
        );
    }
    for line in [
        "Connected to 192.0.2.1:443",
        "Configured as 0.0.0.0, with SSL",
        "Configured as 127.0.0.1, with SSL connected",
        "Configured as example.invalid, with SSL",
        "DTLS Dead Peer Detection detected dead peer!",
        "",
    ] {
        assert_eq!(parse(line), None, "{line}");
    }
    let problem = |line| match parse(line) {
        Some(Line::Problem(error)) => error.code(),
        _ => panic!("{line}"),
    };
    assert_eq!(
        problem("Cookie was rejected by server; exiting."),
        "needs-sign-in"
    );
    assert_eq!(problem("getaddrinfo failed for host 'gw.invalid'"), "dns");
    assert_eq!(problem("Failed to connect: Connection refused"), "refused");
    assert_eq!(problem("connect: Network is unreachable"), "unreachable");
    assert_eq!(
        parse("sleep 10s, remaining timeout 300s"),
        Some(Line::Waiting)
    );
    assert_eq!(
        parse("Connected to HTTPS on gw.invalid with x"),
        Some(Line::Back)
    );
}

/// A shell script takes the place of the client. The first argument is the script.
#[cfg(unix)]
fn script(text: &str) -> Command {
    let mut command = Command::new("/bin/sh");
    command.env_clear().args(["-c", text, "client"]);
    command
}
struct Fixture {
    local: bool,
    /// Whether the client ends by itself. Otherwise it is killed.
    obeys: bool,
    /// Whether the client was interrupted.
    signals: Arc<Mutex<Vec<bool>>>,
}
impl Host for Fixture {
    fn started(&mut self, child: &Child) -> Result<()> {
        assert!(child.id().is_some());
        Ok(())
    }
    fn local(&self, ip: IpAddr) -> bool {
        self.local && ip.to_string() == "192.0.2.19"
    }
    async fn stop(&self, child: &mut Child, keep_session: bool) -> bool {
        self.signals.lock().unwrap().push(keep_session);
        child.kill().await.unwrap();
        self.obeys
    }
}
struct Driven {
    commands: mpsc::Sender<ToBroker>,
    reports: mpsc::Receiver<FromBroker>,
    signals: Arc<Mutex<Vec<bool>>>,
}
fn driven(command: Command, settle: Duration, local: bool) -> Driven {
    driven_by(command, settle, local, true)
}
fn driven_by(command: Command, settle: Duration, local: bool, obeys: bool) -> Driven {
    let (commands, inbox) = mpsc::channel(4);
    let (outbox, reports) = mpsc::channel(32);
    let signals = Arc::default();
    let host = Fixture {
        local,
        obeys,
        signals: Arc::clone(&signals),
    };
    let limits = Limits {
        settle,
        ..Limits::default()
    };
    tokio::spawn(drive(command, openconnect(), host, inbox, outbox, limits));
    Driven {
        commands,
        reports,
        signals,
    }
}
impl Driven {
    async fn next(&mut self) -> FromBroker {
        loop {
            let report = timeout(Duration::from_secs(10), self.reports.recv()).await;
            match report.unwrap().expect("a last report") {
                FromBroker::Stage(Stage::Configuring) => (),
                report => return report,
            }
        }
    }
    async fn stop(&mut self, keep_session: bool) {
        let stop = ToBroker::Stop { keep_session };
        self.commands.send(stop).await.unwrap();
    }
}
#[cfg(unix)]
const LONG: Duration = Duration::from_secs(10);

#[cfg(unix)]
#[tokio::test]
async fn a_client_is_up_only_with_its_address_and_stops_cleanly() {
    // The cookie arrives through the input, never as an argument.
    let text =
        "read c; [ \"$c\" = test-cookie ] || exit 1; case \"$*\" in *test-cookie*) exit 1;; esac
        echo 'Connected to HTTPS on gw.invalid'; echo 'Configured as 192.0.2.19, with SSL connected'
        echo 'sleep 10s, remaining timeout 300s'; echo 'sleep 10s, remaining timeout 290s'
        echo 'Connected to HTTPS on gw.invalid'; exec sleep 30";
    let mut run = driven(script(text), LONG, true);
    let FromBroker::Up(info) = run.next().await else {
        panic!("not up")
    };
    assert_eq!(info.address, "192.0.2.19".parse().ok());
    assert_eq!(info.server, "gw.invalid:443");
    assert!(matches!(run.next().await, FromBroker::Interrupted));
    assert!(matches!(run.next().await, FromBroker::Resumed));
    run.stop(true).await;
    assert!(matches!(run.next().await, FromBroker::Down { clean: true }));
    assert_eq!(*run.signals.lock().unwrap(), [true]);
    // The last report really is the last.
    assert!(run.reports.recv().await.is_none());
}

#[cfg(unix)]
#[tokio::test]
async fn a_stop_waits_for_a_client_that_still_configures() {
    // Slow, but it finishes: the signal comes after the address, and the end is clean.
    let slow = "read c; sleep 1; echo 'Configured as 192.0.2.19, with SSL'; exec sleep 30";
    let mut run = driven(script(slow), LONG, true);
    tokio::time::sleep(Duration::from_millis(200)).await;
    let before = std::time::Instant::now();
    run.stop(false).await;
    assert!(matches!(run.next().await, FromBroker::Down { clean: true }));
    assert!(before.elapsed() > Duration::from_millis(500));
    assert_eq!(*run.signals.lock().unwrap(), [false]);

    // It never finishes: nobody knows what its script has changed.
    let mut run = driven(
        script("read c; exec sleep 30"),
        Duration::from_millis(200),
        true,
    );
    tokio::time::sleep(Duration::from_millis(200)).await;
    run.stop(false).await;
    assert!(matches!(
        run.next().await,
        FromBroker::Down { clean: false }
    ));

    // It ends by itself: it was not interrupted. The end of the channel also stops.
    let run = driven(script("read c; sleep 1"), LONG, true);
    let Driven {
        commands,
        mut reports,
        signals,
    } = run;
    drop(commands);
    let mut last = None;
    while let Some(report) = reports.recv().await {
        last = Some(report);
    }
    assert!(matches!(last, Some(FromBroker::Down { clean: true })));
    assert!(signals.lock().unwrap().is_empty());
}

#[cfg(unix)]
#[tokio::test]
async fn a_client_that_ends_gives_only_a_code() {
    let up = "read c; echo 'Configured as 192.0.2.19, with SSL'; sleep 0.3; echo";
    for (text, expected) in [
        (
            "read c; echo 'Connection refused: test-cookie' >&2",
            "refused",
        ),
        (
            "read c; echo 'Cookie was rejected by server' >&2",
            "needs-sign-in",
        ),
        ("read c; echo unknown", "activation"),
        // Only the regular output says that the tunnel is there.
        (
            "read c; echo 'Configured as 192.0.2.19, with SSL' >&2; sleep 0.3",
            "activation",
        ),
        // A long line is skipped, and the next one still counts.
        (
            "read c; printf '%5000d\\n' 0; echo 'getaddrinfo failed for host'",
            "dns",
        ),
        (up, "lost"),
    ] {
        let mut run = driven(script(text), LONG, true);
        let mut report = run.next().await;
        if text == up {
            assert!(matches!(report, FromBroker::Up(_)));
            report = run.next().await;
        }
        assert!(failed(&report, expected), "{text}");
        assert!(run.signals.lock().unwrap().is_empty());
    }
    // The address never appears on this computer. If the client had to be killed as well,
    // what its script changed can be left.
    for (obeys, expected) in [(true, "configuration"), (false, "cleanup")] {
        let mut run = driven_by(
            script("read c; echo 'Configured as 192.0.2.19'; exec sleep 30"),
            LONG,
            false,
            obeys,
        );
        assert!(failed(&run.next().await, expected), "{expected}");
        assert_eq!(run.signals.lock().unwrap().len(), 1);
        assert!(run.reports.recv().await.is_none());
    }
}

#[cfg(unix)]
#[tokio::test]
async fn a_client_that_never_reports_an_address_is_a_timeout_only_if_it_ends() {
    for (obeys, expected) in [(true, "timeout"), (false, "cleanup")] {
        let (_commands, inbox) = mpsc::channel(4);
        let (outbox, mut reports) = mpsc::channel(32);
        let host = Fixture {
            local: true,
            obeys,
            signals: Arc::default(),
        };
        let limits = Limits {
            configure: Duration::from_millis(200),
            settle: LONG,
        };
        let command = script("read c; exec sleep 30");
        let run = drive(command, openconnect(), host, inbox, outbox, limits);
        timeout(Duration::from_secs(10), run).await.unwrap();
        let mut last = None;
        while let Some(report) = reports.recv().await {
            last = Some(report);
        }
        assert!(failed(&last.unwrap(), expected), "{expected}");
    }
}

#[cfg(unix)]
#[tokio::test]
async fn a_killed_client_is_never_a_clean_end() {
    let text = "read c; echo 'Configured as 192.0.2.19, with SSL'; exec sleep 30";
    let mut run = driven_by(script(text), LONG, true, false);
    assert!(matches!(run.next().await, FromBroker::Up(_)));
    run.stop(false).await;
    assert!(matches!(
        run.next().await,
        FromBroker::Down { clean: false }
    ));
}

#[tokio::test]
async fn a_client_that_cannot_start_is_an_activation_failure() {
    let mut run = driven(
        Command::new("/nonexistent/openconnect"),
        Duration::ZERO,
        true,
    );
    assert!(failed(&run.next().await, "activation"));
}

#[tokio::test]
#[ignore = "Requires scripts/test-vpn-client.rs built into an isolated test directory"]
async fn native_vpn_process_roundtrip() {
    for mode in ["success", "eof", "failed", "pending"] {
        let program = std::env::var_os("RS_TERMIX_TEST_VPN_CLIENT").expect("fixture");
        let mut command = Command::new(program);
        command.env_clear().env("SYNTHETIC_VPN_MODE", mode);
        #[cfg(windows)]
        command.env("SystemRoot", std::env::var_os("SystemRoot").unwrap());
        command.stdin(Stdio::null());
        let mut run = driven(command, Duration::from_millis(500), true);
        match mode {
            "failed" => {
                assert!(failed(&run.next().await, "activation"));
                continue;
            }
            "pending" => {
                run.stop(false).await;
                assert!(matches!(
                    run.next().await,
                    FromBroker::Down { clean: false }
                ));
                continue;
            }
            _ => assert!(matches!(run.next().await, FromBroker::Up(_)), "{mode}"),
        }
        if mode == "eof" {
            let (closed, _) = mpsc::channel(1);
            drop(std::mem::replace(&mut run.commands, closed));
        } else {
            run.stop(false).await;
        }
        assert!(matches!(run.next().await, FromBroker::Down { clean: true }));
        assert_eq!(*run.signals.lock().unwrap(), [false]);
    }
}
