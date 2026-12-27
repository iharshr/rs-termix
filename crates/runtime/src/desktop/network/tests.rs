//! The Network page, the questions of a VPN, and what goes on without a window. Called by
//! the one window test, because Slint accepts one platform for each process.
use super::*;
use crate::{
    desktop::{Tray, TrayMark, ssh_tests::Stage as Test},
    network::{
        ErrorView, VpnError,
        testing::{add_unreadable, remove_unreadable},
    },
    ssh::{
        Answer, PromptKind, Purpose, Subject,
        testing::{Lab, Server},
    },
};
use rs_termix_core::{DesktopSettings, NetworkProfile};
use slint::{CloseRequestResponse, platform::Key};

const CA: &str = "-----BEGIN CERTIFICATE-----\nMAMCAQE=\n-----END CERTIFICATE-----\n";
const KEY: &str = "-----BEGIN PRIVATE KEY-----\nMAMCAQI=\n-----END PRIVATE KEY-----\n";

pub(in crate::desktop) async fn vpn(stage: &Test<'_>, server: &Server, lab: &Lab) {
    let (office, home) = rows_and_chip(stage).await;
    editing(stage, &office, &home).await;
    form_errors(stage).await;
    imported(stage).await;
    prompts(stage, lab, &office).await;
    questions(stage, &office, &home).await;
    tray(stage, &office).await;
    without_a_window(stage, server, lab, &office).await;
}

async fn settled(stage: &Test<'_>) {
    stage.until(|| !stage.client.network_busy()).await;
}
async fn refresh(stage: &Test<'_>) {
    stage.act("network-refresh", "");
    settled(stage).await;
}
fn row(stage: &Test<'_>, id: &str) -> NetRow {
    let page = stage.ui.global::<NetworkUi>();
    page.get_vpns().iter().find(|r| r.id == id).unwrap()
}
/// As if the supervisor had published it.
fn publish(stage: &Test<'_>, status: VpnStatus) {
    *stage.client.background.vpn.borrow_mut() = Some(status.clone());
    stage.client.vpn_changed(stage.ui, Some(&status));
}
fn told(stage: &Test<'_>) -> Vec<String> {
    std::mem::take(&mut *stage.client.background.told.borrow_mut())
}
async fn saved(stage: &Test<'_>, id: &str) -> NetworkProfile {
    let list = stage.client.store.list_network_profiles().await.unwrap();
    list.profiles.into_iter().find(|p| p.id == id).unwrap()
}

async fn rows_and_chip(stage: &Test<'_>) -> (String, String) {
    let page = stage.ui.global::<NetworkUi>();
    stage.act("network-open", "");
    settled(stage).await;
    // Only a tunnel is left, so there is nothing to say about a VPN.
    assert_eq!(page.get_chip(), "");
    stage.paint("network-no-vpn");
    let add = async |spec: serde_json::Value| {
        let spec = serde_json::from_value(spec).unwrap();
        let store = &stage.client.store;
        store.save_network_profile(None, spec).await.unwrap().id
    };
    let office = add(serde_json::json!({
        "name": "Office", "kind": "openconnect", "gateway": "vpn.invalid",
        "protocol": "anyconnect", "group": "Staff", "os": "win",
        "needs": ["cert", "key"]
    }))
    .await;
    let home = add(serde_json::json!({
        "name": "Home", "kind": "openvpn",
        "openvpn": {
            "remotes": [{"host": "vpn.invalid", "port": 1194, "proto": "udp"}],
            "needs": ["ca", "cert", "key"], "password": true, "routing": "vpn-only",
            "routes": ["10.0.0.0/8"], "options": {"remote-cert-tls": "server"}
        }
    }))
    .await;
    // Profiles of a newer version are not listed, so the page says how many there are.
    add_unreadable(&stage.client.db, 2).await;
    refresh(stage).await;
    assert_eq!(page.get_unreadable(), 2);
    assert_eq!(page.get_vpns().row_count(), 2);
    remove_unreadable(&stage.client.db).await;
    refresh(stage).await;
    assert_eq!(page.get_unreadable(), 0);
    assert_eq!(page.get_chip(), "VPN off");
    assert_eq!(page.get_chip_dot(), DotState::Off);

    // Certificates do not sync. The row says so before anybody connects.
    let missing = row(stage, &home);
    assert_eq!(missing.button, "Add file");
    assert!(missing.text.contains("not on this device"));
    assert_eq!(missing.caption, "OpenVPN · vpn.invalid:1194");
    assert_eq!(row(stage, &office).caption, "AnyConnect · vpn.invalid");
    assert_eq!(row(stage, &office).button, "Edit");

    // Every stage changes one row in place, and the chip.
    let (vpns, tunnels) = (page.get_vpns(), page.get_tunnels());
    let other = row(stage, &home);
    let off = || VpnStatus::off(&office, "Office");
    let failed = |stage, error: VpnError| VpnStatus {
        stage,
        error: Some(ErrorView::from(&error)),
        ..off()
    };
    for (status, text, on, busy, dot, chip) in [
        (
            VpnStatus {
                stage: Stage::Resolving,
                ..off()
            },
            "Finding the server…",
            false,
            true,
            DotState::Busy,
            "Connecting…",
        ),
        (
            VpnStatus {
                stage: Stage::SigningIn,
                ..off()
            },
            "Signing in…",
            false,
            true,
            DotState::Busy,
            "Connecting…",
        ),
        (
            VpnStatus {
                stage: Stage::SigningIn,
                asking: true,
                ..off()
            },
            "Waiting for your answer",
            false,
            true,
            DotState::Warn,
            "Connecting…",
        ),
        (
            VpnStatus {
                stage: Stage::Approval,
                ..off()
            },
            "Waiting for approval from your system…",
            false,
            true,
            DotState::Busy,
            "Connecting…",
        ),
        (
            VpnStatus {
                stage: Stage::Configuring,
                ..off()
            },
            "Setting up the connection…",
            false,
            true,
            DotState::Busy,
            "Connecting…",
        ),
        (
            VpnStatus {
                stage: Stage::Connected,
                address: Some("10.8.0.2".into()),
                since: Some(now()),
                ..off()
            },
            "Connected · 10.8.0.2 · less than a minute",
            true,
            false,
            DotState::On,
            "Office",
        ),
        (
            VpnStatus {
                stage: Stage::Reconnecting,
                attempt: 3,
                retry_in_ms: Some(8000),
                ..off()
            },
            "Connection lost. Trying again in 8 s (attempt 3).",
            false,
            true,
            DotState::Busy,
            "Reconnecting…",
        ),
        (
            VpnStatus {
                stage: Stage::Disconnecting,
                ..off()
            },
            "Disconnecting…",
            false,
            true,
            DotState::Busy,
            "Disconnecting…",
        ),
        (
            failed(Stage::NeedsSignIn, VpnError::from_code("needs-sign-in")),
            "This VPN needs a password or code.",
            false,
            false,
            DotState::Warn,
            "VPN: sign in",
        ),
        (
            failed(Stage::Failed, VpnError::Dns),
            "The server name could not be found. Check the address and your internet connection.",
            false,
            false,
            DotState::Bad,
            "VPN off",
        ),
        (
            off(),
            "The certificate or key for this VPN is not on this device.",
            false,
            false,
            DotState::Off,
            "VPN off",
        ),
    ] {
        let name = format!("network-stage-{}", text::state(&status).replace(' ', "-"));
        publish(stage, status);
        let row = row(stage, &office);
        assert_eq!(row.text, text);
        assert_eq!((row.on, row.busy, row.dot), (on, busy, dot), "{text}");
        assert_eq!((&*page.get_chip(), page.get_chip_dot()), (chip, dot));
        stage.paint(&name);
        assert!(page.get_vpns() == vpns && page.get_tunnels() == tunnels);
        assert_eq!(self::row(stage, &home), other);
        // Only the shown duration needs a clock.
        assert_eq!(stage.client.network_waits(), on);
    }
    // Longer texts wrap instead of being cut.
    publish(stage, failed(Stage::Failed, VpnError::Timeout));
    let failed = row(stage, &office);
    assert!(failed.bad && failed.button == "Edit");
    stage.paint("network-failed");
    publish(stage, off());
    (office, home)
}

/// The forms do not show every field of a VPN, and must not lose one.
async fn editing(stage: &Test<'_>, office: &str, home: &str) {
    let page = stage.ui.global::<NetworkUi>();
    let before = saved(stage, office).await.spec;
    stage.act("network-vpn-edit", office);
    assert_eq!((&*page.get_view(), page.get_editing()), ("vpn", true));
    assert_eq!((&*page.get_group(), page.get_type()), ("Staff", 0));
    page.set_advanced(true);
    stage.paint("network-edit-vpn");
    page.set_name("Renamed".into());
    page.set_reconnect(false);
    stage.act("network-vpn-save", "");
    settled(stage).await;
    assert_eq!((&*page.get_view(), &*page.get_notice()), ("", ""));
    let mut expected = before.clone();
    expected.name = "Renamed".into();
    assert_eq!(saved(stage, office).await.spec, expected);
    assert!(!row(stage, office).reconnect);
    stage.act("network-vpn-reconnect", office);
    settled(stage).await;
    assert!(row(stage, office).reconnect);
    stage.act("network-vpn-edit", office);
    page.set_name("Office".into());
    stage.act("network-vpn-save", "");
    settled(stage).await;
    assert_eq!(saved(stage, office).await.spec, before);

    let before = saved(stage, home).await.spec;
    stage.act("network-vpn-edit", home);
    assert_eq!((&*page.get_view(), page.get_routing()), ("openvpn", 1));
    assert_eq!(page.get_servers(), "vpn.invalid:1194");
    stage.paint("network-edit-openvpn");
    page.set_routing(0);
    page.set_username("demo".into());
    stage.act("network-vpn-save", "");
    settled(stage).await;
    let mut expected = before;
    expected.username = "demo".into();
    expected.openvpn.as_mut().unwrap().routing = rs_termix_core::openvpn::Routing::All;
    assert_eq!(saved(stage, home).await.spec, expected);

    // One VPN at most connects on launch, and the page says which one loses it.
    stage.act("network-vpn-launch", office);
    settled(stage).await;
    assert!(row(stage, office).launch && page.get_notice().is_empty());
    stage.act("network-vpn-launch", home);
    assert_eq!(page.get_notice(), "Replaces Office.");
    settled(stage).await;
    assert!(row(stage, home).launch && !row(stage, office).launch);
    stage.act("network-vpn-launch", home);
    settled(stage).await;

    // A VPN that runs is not edited.
    let connected = VpnStatus {
        stage: Stage::Connected,
        ..VpnStatus::off(office, "Office")
    };
    publish(stage, connected);
    stage
        .client
        .network_state
        .borrow_mut()
        .items
        .iter_mut()
        .for_each(|r| r.running |= r.profile.id == office);
    stage.act("network-vpn-edit", office);
    assert_eq!(page.get_view(), "");
    assert_eq!(page.get_notice(), "Disconnect this VPN before changing it.");
    publish(stage, VpnStatus::off(office, "Office"));
    refresh(stage).await;
}

async fn form_errors(stage: &Test<'_>) {
    let page = stage.ui.global::<NetworkUi>();
    let dir = tempfile::tempdir().unwrap();
    let file = |name: &str, text: &str| {
        let path = dir.path().join(name);
        std::fs::write(&path, text).unwrap();
        path
    };
    stage.act("network-vpn-new", "");
    assert_eq!(page.get_type(), -1);
    stage.paint("network-add");
    // The first field has the focus, and Enter submits.
    stage.press(Key::Return);
    assert_eq!(
        page.get_server_error(),
        "Enter the server address your provider gave you."
    );
    assert!(page.get_type_error().starts_with("Choose the VPN type."));
    stage.paint("network-add-errors");
    stage.write("a b");
    assert_eq!(page.get_server(), "a b");
    page.set_type(0);
    page.set_username("-x".into());
    page.set_password("x".repeat(1025).into());
    page.set_name("Office".into());
    stage.act("network-vpn-save", "");
    assert_eq!(
        page.get_server_error(),
        "This is not a valid server address."
    );
    assert_eq!(page.get_type_error(), "");
    assert_eq!(
        page.get_username_error(),
        "This username contains characters that are not allowed."
    );
    assert_eq!(
        page.get_password_error(),
        "Passwords can have up to 1024 bytes on one line."
    );
    assert_eq!(
        page.get_name_error(),
        "Another profile already uses this name."
    );
    assert!(page.get_advanced() && !stage.client.network_busy());

    // The certificate decides which fields follow.
    let certificate = |target, path| async {
        stage.client.open_files(stage.ui, target, vec![path]);
        // Reading is a task of its own.
        for _ in 0..5 {
            tokio::time::sleep(Duration::from_millis(20)).await;
            stage.until(|| true).await;
        }
    };
    use form::Target;
    certificate(Target::Certificate, file("notes.txt", "hello")).await;
    assert_eq!(
        page.get_certificate_error(),
        "This is not a PEM or PKCS#12 certificate file."
    );
    certificate(Target::Certificate, file("me.crt", CA)).await;
    assert_eq!(
        (&*page.get_certificate(), page.get_ask_key()),
        ("me.crt", true)
    );
    assert_eq!(
        page.get_key_error(),
        "This file has no private key. Add the key file too."
    );
    assert!(!page.get_ask_passphrase());
    let locked = KEY.replace("BEGIN PRIVATE", "BEGIN ENCRYPTED PRIVATE");
    certificate(Target::Key, file("me.key", &locked)).await;
    assert_eq!(
        (&*page.get_key_file(), &*page.get_key_error()),
        ("me.key", "")
    );
    assert!(page.get_ask_passphrase());
    stage.paint("network-add-certificate");
    stage.act("network-vpn-files-remove", "");
    assert!(!page.get_ask_key() && !page.get_ask_passphrase());

    // Without a VPN client here the profile is saved, and the page says why it is off.
    page.set_server("new.invalid".into());
    page.set_username("CORP\\demo user".into());
    page.set_password("synthetic".into());
    page.set_name("".into());
    stage.act("network-vpn-save-connect", "");
    assert!(page.get_busy());
    assert_eq!(page.get_password(), "synthetic");
    settled(stage).await;
    assert_eq!((&*page.get_view(), &*page.get_password()), ("", ""));
    let notice = page.get_notice();
    assert!(
        notice.starts_with("The VPN was saved, but not connected."),
        "{notice}"
    );
    let new = page
        .get_vpns()
        .iter()
        .find(|r| r.name == "new.invalid")
        .unwrap();
    // Removing asks once, and Cancel has the focus.
    for (key, left) in [(Key::Return, true), (Key::Tab, false)] {
        stage.act("network-vpn-remove", &new.id);
        assert_eq!(page.get_ask_title(), "Remove new.invalid?");
        stage.paint("network-remove");
        stage.press(key);
        if !left {
            stage.press(Key::Return);
        }
        settled(stage).await;
        assert_eq!(page.get_ask(), "");
        assert_eq!(page.get_vpns().iter().any(|r| r.id == new.id), left);
    }
    // A typed value stays until Cancel.
    stage.act("network-vpn-new", "");
    page.set_password("synthetic".into());
    stage.act("network-vpn-save", "");
    assert_eq!(
        (&*page.get_view(), &*page.get_password()),
        ("vpn", "synthetic")
    );
    stage.act("network-cancel", "");
    assert_eq!((&*page.get_view(), &*page.get_password()), ("", ""));
}

async fn imported(stage: &Test<'_>) {
    let page = stage.ui.global::<NetworkUi>();
    let dir = tempfile::tempdir().unwrap();
    let file = |name: &str, text: &str| {
        let path = dir.path().join(name);
        std::fs::write(&path, text).unwrap();
        path.to_str().unwrap().to_owned()
    };
    // Not a profile: said on the page, and nothing opens.
    stage.act("network-vpn-import-path", &file("bad.ovpn", "hello\n"));
    stage.until(|| !page.get_notice().is_empty()).await;
    assert_eq!(
        page.get_notice(),
        "This does not look like an OpenVPN profile."
    );
    assert_eq!(page.get_view(), "");

    let profile = "client\ndev tun\nremote vpn.invalid 1194 udp\nca lab-ca.crt\nauth-user-pass\nsynthetic-setting 1\nup /bin/true\nverb 3\nroute 10.9.0.0 255.255.0.0\n";
    stage.act("network-vpn-import-path", &file("Lab.ovpn", profile));
    stage
        .until(|| page.get_view() == "import" && !page.get_servers().is_empty())
        .await;
    assert_eq!(page.get_name(), "Lab");
    assert_eq!(page.get_signs_in(), "Username and password");
    // It can be saved only when nothing is missing and the unknown line is decided.
    let needed = page.get_needed().row_data(0).unwrap();
    assert_eq!(
        (&*needed.key, &*needed.label),
        ("file:lab-ca.crt", "Certificate authority: lab-ca.crt")
    );
    assert_eq!(page.get_blocked(), "Add the files it needs first.");
    assert!(page.get_asks_check() && page.get_check());
    assert_eq!(page.get_unknown().row_count(), 1);
    assert!(
        page.get_unknown()
            .row_data(0)
            .unwrap()
            .starts_with("Line 6, synthetic-setting: ")
    );
    assert!(page.get_refused().row_count() + page.get_ignored().row_count() >= 1);
    assert!(
        page.get_networks()
            .iter()
            .any(|n| n == "Network: 10.9.0.0/16")
    );
    stage.paint("network-import");
    stage.act("network-vpn-save", "");
    assert!(!stage.client.network_busy());

    // The certificate can also be dropped on the page.
    page.set_username("demo".into());
    let lab_ca = file("lab-ca.crt", CA);
    assert!(
        stage
            .client
            .for_network(stage.ui, lab_ca.as_ref(), Some((700.0, 300.0)))
    );
    stage.client.network_dropped(stage.ui, lab_ca.into());
    stage.until(|| page.get_needed().row_count() == 0).await;
    // What was typed stays.
    assert_eq!(page.get_username(), "demo");
    assert_eq!(
        page.get_blocked(),
        "Tick “Save without these settings” first."
    );
    page.set_skip_unknown(true);
    assert_eq!(page.get_blocked(), "");
    page.set_check(false);
    page.set_routing(1);
    stage.act("network-vpn-save", "");
    settled(stage).await;
    assert_eq!((&*page.get_view(), &*page.get_notice()), ("", ""));
    let new = page.get_vpns().iter().find(|r| r.name == "Lab").unwrap();
    assert_eq!(new.button, "");
    let spec = saved(stage, &new.id).await.spec;
    assert_eq!(spec.username, "demo");
    let openvpn = spec.openvpn.unwrap();
    assert!(openvpn.unchecked && openvpn.needs == ["ca"]);
    assert_eq!(openvpn.routing, rs_termix_core::openvpn::Routing::VpnOnly);

    // Another device has the profile without its file. The same file fills it in.
    let id = new.id;
    stage.act("network-vpn-remove", &id);
    stage.act("network-confirm", "");
    settled(stage).await;
}

async fn prompts(stage: &Test<'_>, lab: &Lab, office: &str) {
    let ui = stage.ui;
    let ask = |kind: PromptKind| {
        let (broker, id) = (lab.engine.prompts().clone(), office.to_owned());
        tokio::spawn(async move {
            let subject = Subject {
                host_id: None,
                profile_id: Some(id),
                target: "Office · vpn.invalid".into(),
            };
            broker.ask_about(subject, Purpose::Vpn, kind, None).await
        })
    };
    let certificate = |changed, can_remember| PromptKind::Certificate {
        server: "vpn.invalid".into(),
        port: Some(443),
        fingerprint: "pin-sha256:synthetic".into(),
        reason: "The certificate issuer is unknown.",
        changed,
        can_remember,
    };
    // Tab goes from Cancel to Trust once and to Trust & remember. Enter alone cancels.
    for (changed, can_remember, tabs, expected) in [
        (false, true, 0, "cancel"),
        (false, true, 1, "once"),
        (false, true, 2, "trust"),
        (false, false, 1, "once"),
        (true, true, 0, "cancel"),
        (true, true, 1, "trust"),
        (true, false, 1, "once"),
    ] {
        let question = ask(certificate(changed, can_remember));
        let name = format!("prompt-certificate-{changed}-{can_remember}");
        stage.asked("certificate", &name).await;
        assert_eq!(ui.get_ssh_prompt_conflict(), changed);
        assert!(ui.get_ssh_prompt_target().starts_with("VPN"));
        assert!(
            ui.get_ssh_prompt_fingerprint()
                .contains("vpn.invalid:443\npin-sha256:synthetic")
        );
        assert!(ui.get_ssh_prompt_detail().contains("issuer is unknown"));
        assert_eq!(ui.get_ssh_prompt_title().contains("has changed"), changed);
        stage.press_times(Key::Tab, tabs);
        stage.press(Key::Return);
        let answer = match question.await.unwrap() {
            Ok(Answer::Trust) => "trust",
            Ok(Answer::TrustOnce) => "once",
            Err(_) => "cancel",
            _ => "other",
        };
        assert_eq!(answer, expected, "{changed} {can_remember} {tabs}");
        stage.until(|| ui.get_ssh_prompt_id().is_empty()).await;
    }

    // The arrows choose, and Enter sends.
    let names = |count: usize| (0..count).map(|i| format!("Group {i}")).collect();
    for (count, downs) in [(3, 2), (12, 5)] {
        let question = ask(PromptKind::Choice {
            title: "GROUP".into(),
            choices: names(count),
            can_remember: true,
        });
        stage
            .asked("choice", &format!("prompt-choice-{count}"))
            .await;
        stage.press_times(Key::DownArrow, downs);
        ui.set_ssh_prompt_remember(true);
        if count > 8 {
            // Enter would open the long list.
            stage.act("ssh-choice", &ui.get_ssh_prompt_id());
        } else {
            stage.press(Key::Return);
        }
        let answer = question.await.unwrap();
        let Ok(Answer::Choice { index, remember }) = answer else {
            panic!("not a choice");
        };
        assert_eq!((index, remember), (downs, true));
        stage.until(|| ui.get_ssh_prompt_id().is_empty()).await;
    }
    let question = ask(PromptKind::Password {
        retry: false,
        can_remember: true,
    });
    stage.asked("password", "prompt-vpn-password").await;
    assert_eq!(ui.get_ssh_prompt_title(), "Enter the VPN password");

    // A question of the page waits below, and opens again after it.
    let page = ui.global::<NetworkUi>();
    stage.act("network-vpn-forget", office);
    assert_eq!(page.get_ask_title(), "Forget the sign-in of Office?");
    stage.paint("network-forget-below");
    stage.press(Key::Escape);
    assert!(question.await.unwrap().is_err());
    stage.until(|| ui.get_ssh_prompt_id().is_empty()).await;
    assert_eq!(page.get_ask(), "forget");
    stage.paint("network-forget");
    stage.press(Key::Escape);
    assert_eq!(page.get_ask(), "");
}

/// What a refused start leads to.
async fn questions(stage: &Test<'_>, office: &str, home: &str) {
    let (ui, client) = (stage.ui, stage.client);
    let page = ui.global::<NetworkUi>();
    let refuse = |reason: ConnectRefusal, want: Want| {
        let refusal = anyhow::Error::from(Refusal::from(reason));
        client.refused(ui, refusal, Some(want), None)
    };
    let review = "OpenVPN · vpn.invalid:1194 on this device\nChanged since you last approved it: server check.";
    let refused = refuse(
        ConnectRefusal::ReviewNeeded {
            review: review.into(),
        },
        Want::connect(home),
    );
    assert_eq!(refused, None);
    assert_eq!(page.get_ask_title(), "Review Home");
    assert!(page.get_ask_text().ends_with(review));
    assert_eq!(page.get_ask_action(), "Connect");
    stage.paint("network-review");
    // Cancel has the focus. The accepted text goes back with the request.
    stage.press(Key::Return);
    assert_eq!(page.get_ask(), "");
    assert!(!client.network_busy());
    refuse(
        ConnectRefusal::ReviewNeeded {
            review: review.into(),
        },
        Want::connect(home),
    );
    {
        let state = client.network_state.borrow();
        let Some(Asked::Start(want)) = &state.asked else {
            panic!("no review");
        };
        assert_eq!(want.review.as_deref(), Some(review));
        assert!(!want.replace);
    }
    stage.act("network-dismiss", "escape");
    // The dialog sees that it closed, as it does between two answers of a server.
    slint::platform::update_timers_and_animations();

    let active = ConnectRefusal::VpnActive {
        id: office.into(),
        name: "Office".into(),
    };
    refuse(active, Want::connect(home));
    assert_eq!(page.get_ask_title(), "Switch to Home?");
    assert_eq!(page.get_ask_action(), "Switch to Home");
    assert!(page.get_ask_text().contains("Office"));
    stage.paint("network-switch");
    {
        let state = client.network_state.borrow();
        assert!(matches!(&state.asked, Some(Asked::Start(want)) if want.replace));
    }
    // One click is enough. There is no VPN client here, which the page then says.
    stage.press(Key::Return);
    assert_eq!(page.get_ask(), "");
    assert!(client.network_busy());
    settled(stage).await;
    assert!(page.get_notice_bad() && !page.get_notice().is_empty());

    let text = refuse(ConnectRefusal::Changed, Want::connect(home));
    assert!(text.is_some());
    settled(stage).await;

    // The help names what to install.
    publish(
        stage,
        VpnStatus {
            stage: Stage::Failed,
            error: Some(ErrorView::from(&VpnError::Permission)),
            ..VpnStatus::off(office, "Office")
        },
    );
    let failed = row(stage, office);
    assert_eq!(failed.button, "Setup help");
    stage.act(&failed.act, office);
    assert!(
        page.get_ask_text()
            .contains("org.freedesktop.NetworkManager.network-control")
    );
    stage.paint("network-help");
    stage.press(Key::Escape);
    assert_eq!(page.get_ask(), "");
    publish(stage, VpnStatus::off(office, "Office"));
}

async fn tray(stage: &Test<'_>, office: &str) {
    let client = stage.client;
    let tray = Tray::new().unwrap();
    // Never on the desktop of whoever runs this.
    tray.hide().unwrap();
    client.install_tray(tray);
    let tray = client.tray().upgrade().unwrap();
    client.show_network(stage.ui);
    assert_eq!(tray.get_tip(), "rs-termix — VPN off");
    assert_eq!(
        (tray.get_mark(), &*tray.get_quit_text()),
        (TrayMark::Off, "Quit")
    );
    assert_eq!(tray.get_vpns().row_count(), 2);
    let status = |stage| VpnStatus {
        stage,
        ..VpnStatus::off(office, "Office")
    };
    publish(stage, status(Stage::Connected));
    assert_eq!(tray.get_tip(), "rs-termix — Office connected");
    assert_eq!(tray.get_mark(), TrayMark::On);
    assert_eq!(tray.get_quit_text(), "Quit and disconnect VPN");
    let on: Vec<_> = tray
        .get_vpns()
        .iter()
        .filter(|v| v.on)
        .map(|v| v.id)
        .collect();
    assert_eq!(on, [office]);
    publish(stage, status(Stage::Reconnecting));
    assert_eq!(tray.get_mark(), TrayMark::Attention);
    // A click ticks an entry by itself, so every entry is made anew. Here it cancels.
    let before = tray.get_vpns();
    tray.invoke_toggled(office.into());
    assert!(tray.get_vpns() != before);
    assert!(tray.get_vpns().iter().eq(before.iter()));

    // Eight at most, with the active one among them.
    let mut many: Vec<_> = (0..12)
        .map(|i| NetRow {
            id: format!("{i}").into(),
            name: format!("a_{i}").into(),
            ..Default::default()
        })
        .collect();
    many[11].busy = true;
    client.show_tray(&many);
    let ids: Vec<_> = tray.get_vpns().iter().map(|v| v.id.to_string()).collect();
    assert_eq!(ids, ["0", "1", "2", "3", "4", "5", "6", "11"]);
    if cfg!(target_os = "linux") {
        assert_eq!(tray.get_vpns().row_data(0).unwrap().name, "a__0");
    }
    publish(stage, VpnStatus::off(office, "Office"));
}

async fn without_a_window(stage: &Test<'_>, _server: &Server, lab: &Lab, office: &str) {
    let (ui, client) = (stage.ui, stage.client);
    let page = ui.global::<NetworkUi>();
    let state = &client.background;
    let status = |stage| VpnStatus {
        stage,
        ..VpnStatus::off(office, "Office")
    };
    let error = |stage, error| VpnStatus {
        error: Some(ErrorView::from(&error)),
        ..status(stage)
    };
    let close = |value: &str| {
        let on_close = value.into();
        let settings = DesktopSettings {
            on_close,
            notify: true,
        };
        client.set_desktop_settings(ui, settings);
        state.quit_again();
        let hides = client.close_requested(ui) == CloseRequestResponse::HideWindow;
        assert!(hides);
        (state.hidden(), state.quitting())
    };
    let shown = || {
        client.action(ui, "window-open", "");
        assert!(!state.hidden() && !lab.engine.prompts().hidden());
    };
    let sessions = client.sessions.borrow().len();
    assert!(sessions > 0);
    // The parts before this one leave a project command and a Docker job behind.
    let end_project = || {
        let request = crate::projects::Request {
            action: "status".into(),
            ..Default::default()
        };
        client.project_reply(ui, request, Default::default());
    };
    end_project();
    ui.set_docker_running(false);
    client.closing.set(false);
    told(stage);

    // Each value, without and with a connection.
    assert_eq!(close("auto"), (false, true));
    assert_eq!(close("quit"), (false, true));
    assert_eq!(close("background"), (true, false));
    shown();
    publish(stage, status(Stage::Connected));
    assert_eq!(close("quit"), (false, true));
    client.count_uptime(ui);
    assert!(state.waits());
    assert_eq!(close("auto"), (true, false));
    // Nothing runs that only a window needs.
    assert!(!state.waits() && !client.network_waits());
    assert!(lab.engine.prompts().hidden());
    // The first time, it says how to come back. This desktop has no tray.
    stage.until(|| !state.told.borrow().is_empty()).await;
    assert_eq!(
        told(stage),
        ["rs-termix is still running. Start rs-termix again to open it."]
    );
    shown();
    assert_eq!(client.sessions.borrow().len(), sessions);
    assert_eq!(close("auto"), (true, false));

    // A short interruption is not told, a longer one and its end are.
    let wait = |ms| async move {
        tokio::time::sleep(Duration::from_millis(ms)).await;
        slint::platform::update_timers_and_animations();
    };
    publish(stage, status(Stage::Reconnecting));
    publish(stage, status(Stage::Connected));
    publish(stage, status(Stage::Reconnecting));
    wait(5100).await;
    publish(stage, status(Stage::Connected));
    assert_eq!(
        told(stage),
        [
            "Office was disconnected. Trying to reconnect.",
            "Office is connected again."
        ]
    );

    // An automatic question only notifies. One of a click in the tray opens the window.
    let ask = || {
        let (broker, id) = (lab.engine.prompts().clone(), office.to_owned());
        tokio::spawn(async move {
            let subject = Subject {
                host_id: None,
                profile_id: Some(id),
                target: "Office · vpn.invalid".into(),
            };
            let kind = PromptKind::Password {
                retry: false,
                can_remember: false,
            };
            broker
                .ask_about(subject, Purpose::Vpn, kind, None)
                .await
                .is_ok()
        })
    };
    for from_tray in [false, true] {
        if from_tray {
            state.clicked(office);
        }
        let question = ask();
        stage.until(|| !ui.get_ssh_prompt_id().is_empty()).await;
        assert_eq!(state.hidden(), !from_tray);
        let expected: &[&str] = if from_tray {
            &[]
        } else {
            &["Office is waiting for your answer."]
        };
        assert_eq!(told(stage), expected);
        stage.act("ssh-cancel", &ui.get_ssh_prompt_id());
        assert!(!question.await.unwrap());
        stage.until(|| ui.get_ssh_prompt_id().is_empty()).await;
        assert_eq!(close("auto"), (true, false));
    }

    // Without a tray, nothing stays behind once the connection ended for good.
    state.quit_again();
    publish(stage, status(Stage::Reconnecting));
    assert!(!state.quitting());
    publish(stage, error(Stage::Failed, VpnError::Rejected));
    assert_eq!(
        told(stage),
        ["Office is disconnected. The VPN rejected the sign-in. Check the username and password."]
    );
    wait(2100).await;
    assert!(state.quitting());
    assert_eq!(
        told(stage),
        ["Nothing is connected any more, so rs-termix has quit."]
    );
    // With one, it stays.
    shown();
    publish(stage, status(Stage::Connected));
    state.desktop_has_tray.set(true);
    assert_eq!(close("auto"), (true, false));
    wait(100).await;
    stage.until(|| state.shows_tray()).await;
    publish(
        stage,
        error(Stage::NeedsSignIn, VpnError::from_code("needs-sign-in")),
    );
    assert_eq!(told(stage), ["Office needs you to sign in."]);
    wait(2100).await;
    assert!(!state.quitting() && !state.waits());
    shown();
    // Nobody is told what they are watching.
    state.clicked(office);
    publish(stage, status(Stage::SigningIn));
    publish(stage, error(Stage::Failed, VpnError::Dns));
    assert_eq!(told(stage), [""; 0]);

    // A command of a project or a job of Docker ends with the process, so a hidden window
    // without a tray stays until it is done.
    state.desktop_has_tray.set(false);
    // A pull that runs at once is not yet shown as running.
    for job in ["apply", "docker", "pull"] {
        let mut held = None;
        publish(stage, status(Stage::Connected));
        state.quit_again();
        assert_eq!(close("auto"), (true, false));
        wait(100).await;
        stage.until(|| !state.shows_tray()).await;
        if job == "apply" {
            client.project_state.borrow_mut().start(job);
        } else if job == "docker" {
            ui.set_docker_running(true);
        } else {
            held = Some(client.docker.hold_job());
        }
        publish(stage, error(Stage::Failed, VpnError::Rejected));
        wait(2100).await;
        assert!(!state.quitting(), "{job}");
        if job == "apply" {
            end_project();
        } else {
            drop(held.take());
            stage.until(|| client.docker.busy().is_empty()).await;
            ui.set_docker_running(false);
            client.connections_changed(ui);
        }
        wait(2100).await;
        assert!(state.quitting(), "{job}");
        shown();
        told(stage);
    }

    // So would unsaved changes in the host editor, a pasted key included.
    publish(stage, status(Stage::Connected));
    state.quit_again();
    client.action(ui, "new-host", "");
    ui.set_edit_address("unsaved.invalid".into());
    assert_eq!(close("auto"), (true, false));
    wait(100).await;
    stage.until(|| !state.shows_tray()).await;
    publish(stage, error(Stage::Failed, VpnError::Rejected));
    wait(2100).await;
    assert!(!state.quitting());
    state.quit_again();
    ui.set_edit_address("".into());
    client.connections_changed(ui);
    wait(2100).await;
    assert!(state.quitting());
    shown();
    client.action(ui, "editor-cancel", "");
    assert!(!ui.get_editor_open());
    told(stage);

    // A running tunnel is a connection too. Its end lets a window without a tray go.
    publish(stage, VpnStatus::off(office, "Office"));
    let tunnel = |running| {
        let mut network = client.network_state.borrow_mut();
        let items = network.items.iter_mut();
        let row = items.filter(|r| !r.profile.spec.kind.is_vpn()).last();
        row.unwrap().running = running;
    };
    tunnel(true);
    state.quit_again();
    assert_eq!(close("auto"), (true, false));
    // Armed once it is known that there is no tray.
    stage.until(|| client.network_waits()).await;
    assert!(!state.quitting());
    // While a VPN is active, nothing asks for the tunnels out of sight, because asking
    // also counts the bytes of the VPN.
    publish(stage, status(Stage::Connected));
    assert!(!client.network_waits());
    publish(stage, VpnStatus::off(office, "Office"));
    assert!(client.network_waits());
    tunnel(false);
    client.connections_changed(ui);
    assert!(!client.network_waits());
    wait(2100).await;
    assert!(state.quitting());
    shown();
    told(stage);

    // Nothing is polled for a window that is not there.
    ui.set_account_automatic(true);
    assert!(!ui.get_window_hidden() && ui.get_account_polls());
    state.quit_again();
    assert_eq!(close("background"), (true, false));
    assert!(ui.get_window_hidden() && !ui.get_account_polls() && !ui.get_account_checks());
    shown();
    assert!(ui.get_account_polls());
    ui.set_account_automatic(false);

    // A start from the tray that is refused opens the window at the reason.
    assert_eq!(close("background"), (true, false));
    client
        .tray()
        .upgrade()
        .unwrap()
        .invoke_toggled("missing".into());
    stage.until(|| !state.hidden()).await;
    settled(stage).await;
    assert!(ui.invoke_page_shown("network".into()));
    assert!(!page.get_notice().is_empty());
    client.set_desktop_settings(
        ui,
        DesktopSettings {
            on_close: "auto".into(),
            notify: true,
        },
    );
    told(stage);

    // Quit asks once in the window, and not in the tray, which says it.
    state.quit_again();
    client.action(ui, "app-quit", "");
    assert!(state.quitting());
    state.quit_again();
    publish(stage, status(Stage::Connected));
    // The menu of macOS can quit while another dialog is open. The question goes above it
    // and takes the keys.
    ui.set_editor_open(true);
    stage.until(|| true).await;
    client.action(ui, "app-quit", "");
    assert_eq!(page.get_ask(), "quit");
    stage.until(|| true).await;
    stage.paint("quit-over-editor");
    stage.press(Key::Escape);
    assert!(page.get_ask().is_empty() && ui.get_editor_open());
    stage.until(|| true).await;
    stage.press(Key::Escape);
    assert!(!ui.get_editor_open() && !state.quitting());
    client.action(ui, "app-quit", "");
    assert_eq!(page.get_ask_title(), "Quit and disconnect Office?");
    assert_eq!(page.get_ask_cancel(), "Keep running in background");
    stage.paint("quit");
    stage.press(Key::Escape);
    assert!(!state.quitting() && !state.hidden());
    client.action(ui, "app-quit", "");
    stage.act("network-dismiss", "button");
    assert!(!state.quitting() && state.hidden());
    shown();
    client.action(ui, "app-quit", "");
    stage.act("network-confirm", "");
    assert!(state.quitting());
    state.quit_again();
    client.tray().upgrade().unwrap().invoke_quit();
    assert!(state.quitting() && page.get_ask().is_empty());

    // A running project is asked about first, and only if closing would end it.
    state.quit_again();
    client.closing.set(false);
    client.project_state.borrow_mut().start("apply");
    assert_eq!(close("auto"), (true, false));
    assert_eq!(ui.get_close_warning(), "");
    shown();
    client.action(ui, "app-quit", "");
    assert_eq!(ui.get_close_warning(), "apply");
    assert_eq!(page.get_ask(), "");
    stage.act("window-close", "");
    assert_eq!(ui.get_close_warning(), "");
    assert_eq!(page.get_ask(), "quit");
    stage.act("network-dismiss", "escape");
    // Keeping the app running keeps the warning for the next time.
    client.action(ui, "app-quit", "");
    assert_eq!(ui.get_close_warning(), "apply");
    stage.act("window-close", "");
    stage.act("network-dismiss", "button");
    assert!(state.hidden() && !state.quitting());
    shown();
    publish(stage, VpnStatus::off(office, "Office"));
    assert_eq!(
        client.close_requested(ui),
        CloseRequestResponse::KeepWindowShown
    );
    stage.act("window-close", "");
    assert!(state.quitting());

    // The settings survive a restart, and silence is possible.
    stage.act("network-on-close", "1");
    stage.act("network-notify", "off");
    let stored = async || client.store.desktop_settings().await.unwrap();
    for _ in 0..100 {
        stage.until(|| true).await;
        if !stored().await.notify {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert_eq!(stored().await.on_close, "background");
    publish(stage, status(Stage::Connected));
    publish(stage, error(Stage::Failed, VpnError::Lost));
    assert_eq!(told(stage), [""; 0]);
    *state.vpn.borrow_mut() = None;
}
