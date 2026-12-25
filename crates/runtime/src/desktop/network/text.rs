//! What the Network page, the chip and the tray say. The web page uses the same words.
use crate::network::{Row, Stage, VpnStatus};
use rs_termix_core::{Host, NetworkKind, NetworkSpec, vpn_material::Material};

pub(super) fn size(bytes: u64) -> String {
    let mut value = bytes as f64;
    let mut unit = "B";
    for next in ["KiB", "MiB", "GiB", "TiB"] {
        // Not "1024.0 KiB".
        if value < 1023.95 {
            break;
        }
        value /= 1024.0;
        unit = next;
    }
    if unit == "B" {
        return format!("{bytes} B");
    }
    format!("{value:.1} {unit}")
}

/// Whole minutes, so that the line changes once a minute.
fn duration(ms: i64) -> String {
    let minutes = ms.max(0) / 60_000;
    let (days, hours) = (minutes / 1440, minutes / 60 % 24);
    match (days, hours, minutes % 60) {
        (0, 0, 0) => "less than a minute".into(),
        (0, 0, m) => format!("{m} min"),
        (0, h, 0) => format!("{h} h"),
        (0, h, m) => format!("{h} h {m} min"),
        (d, 0, _) => format!("{d} d"),
        (d, h, _) => format!("{d} d {h} h"),
    }
}

/// The second line of a VPN. `now` in Unix ms.
pub(super) fn vpn(status: &VpnStatus, now: i64) -> String {
    let error = || {
        let error = status.error.as_ref();
        error.map_or_else(
            || "The VPN failed unexpectedly.".into(),
            |e| e.message.clone(),
        )
    };
    match status.stage {
        Stage::Off => "Not connected".into(),
        Stage::Resolving => "Finding the server…".into(),
        Stage::SigningIn if status.asking => "Waiting for your answer".into(),
        Stage::SigningIn => "Signing in…".into(),
        Stage::Approval => "Waiting for approval from your system…".into(),
        // OpenVPN on Linux signs in during this stage.
        Stage::Configuring if status.asking => "Waiting for your answer".into(),
        Stage::Configuring => "Setting up the connection…".into(),
        Stage::Connected => {
            let mut parts = vec!["Connected".to_owned()];
            parts.extend(status.address.clone());
            parts.extend(status.since.map(|since| duration(now - since)));
            if let (Some(received), Some(sent)) = (status.bytes_in, status.bytes_out) {
                parts.push(format!("↓ {} ↑ {}", size(received), size(sent)));
            }
            parts.extend(status.routing.map(|r| routing(r).to_owned()));
            parts.join(" · ")
        }
        Stage::Reconnecting => match (status.attempt, status.retry_in_ms) {
            (0, _) => "No answer from the VPN server. Waiting…".into(),
            (attempt, Some(ms)) => format!(
                "Connection lost. Trying again in {} s (attempt {attempt}).",
                ms.div_ceil(1000)
            ),
            (attempt, None) => {
                format!("Connection lost. Trying again now (attempt {attempt}).")
            }
        },
        Stage::Disconnecting => "Disconnecting…".into(),
        Stage::NeedsSignIn | Stage::Failed => error(),
    }
}

/// One or two words for the dot, the switch and screen readers.
pub(super) fn state(status: &VpnStatus) -> &'static str {
    match status.stage {
        Stage::Off => "Not connected",
        Stage::Connected => "Connected",
        Stage::Reconnecting => "Reconnecting",
        Stage::Disconnecting => "Disconnecting",
        Stage::NeedsSignIn => "Needs you to sign in",
        Stage::Failed => "Failed",
        _ if status.asking => "Waiting for your answer",
        _ => "Connecting",
    }
}

/// From the names of its JSON, because the type is private to the network module.
pub(super) fn routing(routing: impl serde::Serialize) -> &'static str {
    match serde_json::to_value(routing)
        .ok()
        .as_ref()
        .and_then(|v| v.as_str())
    {
        Some("all") => "All traffic",
        Some("all-ipv4") => "All IPv4 traffic",
        Some("vpn-only") => "Only the VPN's networks",
        _ => "",
    }
}

/// The button of section 7.1 of the contract, and its action.
pub(super) fn button(
    code: &str,
    kind: NetworkKind,
    desktop: bool,
) -> Option<(&'static str, &'static str)> {
    const CONNECT: &str = "network-vpn-connect";
    const EDIT: &str = "network-vpn-edit";
    Some(match code {
        "needs-sign-in" | "rejected" | "passphrase-wrong" => ("Sign in", CONNECT),
        "approval-needed" => ("Connect", CONNECT),
        "certificate-unknown" | "certificate-changed" => ("Check certificate", CONNECT),
        "certificate-needed" | "dns" | "refused" | "timeout" | "tls" => ("Edit", EDIT),
        "sso-unsupported" if desktop => ("Desktop sign-in", "network-vpn-desktop-sign-in"),
        "sso-unsupported" => return None,
        "challenge-unsupported"
        | "plugin-outdated"
        | "permission"
        | "client-missing"
        | "key-access" => ("Setup help", "network-vpn-help"),
        // The certificate of an OpenConnect profile is part of its form.
        "material-missing" | "key-locked" if kind == NetworkKind::Openconnect => ("Edit", EDIT),
        "material-missing" | "key-locked" => ("Add file", "network-vpn-files"),
        "profile-changed" => ("Review", CONNECT),
        _ => ("Try again", CONNECT),
    })
}

/// What "Setup help" shows below the message.
pub(super) fn help(code: &str) -> &'static str {
    match code {
        "client-missing" => "",
        "permission" => {
            "Without a desktop session on that computer, the account needs the polkit actions org.freedesktop.NetworkManager.network-control and org.freedesktop.NetworkManager.settings.modify.own."
        }
        "key-access" => {
            "With SELinux, files of the type home_cert_t have to be readable for NetworkManager."
        }
        _ => {
            "The package is named network-manager-openvpn on Debian and Ubuntu, and NetworkManager-openvpn on Fedora and others."
        }
    }
}

fn host_port(host: &str, port: u16) -> String {
    if host.contains(':') {
        format!("[{host}]:{port}")
    } else {
        format!("{host}:{port}")
    }
}
/// "GlobalProtect · vpn.example.com · as ada"
pub(super) fn caption(spec: &NetworkSpec) -> String {
    let (kind, server) = match &spec.openvpn {
        Some(openvpn) => {
            let first = openvpn.remotes.first();
            let mut server = first.map_or_else(String::new, |r| host_port(&r.host, r.port));
            if openvpn.remotes.len() > 1 {
                server.push_str(&format!(" and {} more", openvpn.remotes.len() - 1));
            }
            ("OpenVPN", server)
        }
        None => {
            let kind = super::form::protocol(&spec.protocol);
            let server = spec.gateway.strip_prefix("https://");
            (kind, server.unwrap_or(&spec.gateway).to_owned())
        }
    };
    if spec.username.is_empty() {
        return format!("{kind} · {server}");
    }
    format!("{kind} · {server} · as {}", spec.username)
}

/// `127.0.0.1:15432 → db.internal:5432 through web-1`
pub(super) fn route(row: &Row, hosts: &[Host]) -> String {
    let spec = &row.profile.spec;
    let host = spec.host.as_ref().map_or_else(String::new, |endpoint| {
        let saved = hosts.iter().find(|h| h.id == endpoint.id);
        saved.map_or_else(|| endpoint.address.clone(), |h| h.name.clone())
    });
    let target = host_port(&spec.target, spec.target_port);
    let listen = format!("127.0.0.1:{}", spec.listen_port);
    match spec.kind {
        NetworkKind::Remote => format!(
            "{host} port {} → {target} from this device",
            spec.listen_port
        ),
        NetworkKind::Dynamic => format!("{listen} → SOCKS proxy through {host}"),
        _ => format!("{listen} → {target} through {host}"),
    }
}

/// The state in words. Closing a question is not a failure.
pub(super) fn tunnel(row: &Row) -> &'static str {
    match (row.state.as_str(), row.code) {
        ("starting", _) => "Connecting",
        ("running", _) => "Running",
        ("reconnecting", _) => "Reconnecting",
        ("stopping", _) => "Stopping",
        ("needs-login", _) => "Needs sign-in",
        ("failed", Some("cancelled")) => "Cancelled",
        ("failed", _) => "Failed",
        _ => "Stopped",
    }
}
pub(super) fn traffic(row: &Row) -> Option<String> {
    row.traffic.as_ref().map(|t| {
        let (received, sent) = (size(t.received), size(t.sent));
        format!("↓ {received} ↑ {sent}")
    })
}

pub(super) fn material(kind: Material) -> &'static str {
    match kind {
        Material::Ca => "Certificate authority",
        Material::Cert => "Client certificate",
        Material::Key => "Private key",
        Material::Pkcs12 => "Certificate and key (PKCS#12)",
        Material::ExtraCerts => "Additional certificates",
        Material::Crl => "Revocation list",
        Material::TlsAuth => "TLS authentication key",
        Material::TlsCrypt | Material::TlsCryptV2 => "TLS encryption key",
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::network::{ErrorView, VpnError};

    #[test]
    fn sizes_are_short() {
        for (bytes, text) in [
            (0, "0 B"),
            (1023, "1023 B"),
            (1024, "1.0 KiB"),
            (1536, "1.5 KiB"),
            (1024 * 1024 - 1, "1.0 MiB"),
            (5 << 30, "5.0 GiB"),
            (u64::MAX, "16777216.0 TiB"),
        ] {
            assert_eq!(size(bytes), text);
        }
    }

    #[test]
    fn durations_name_their_two_largest_parts() {
        for (minutes, text) in [
            (0, "less than a minute"),
            (59, "59 min"),
            (60, "1 h"),
            (72, "1 h 12 min"),
            (1440, "1 d"),
            (1440 * 3 + 130, "3 d 2 h"),
        ] {
            assert_eq!(duration(minutes * 60_000 + 59_999), text);
        }
        assert_eq!(duration(-5), "less than a minute");
    }

    #[test]
    fn each_stage_has_its_line() {
        let status = |stage| VpnStatus {
            stage,
            ..VpnStatus::off("1", "Office")
        };
        for (stage, text) in [
            (Stage::Off, "Not connected"),
            (Stage::Resolving, "Finding the server…"),
            (Stage::SigningIn, "Signing in…"),
            (Stage::Approval, "Waiting for approval from your system…"),
            (Stage::Configuring, "Setting up the connection…"),
            (Stage::Connected, "Connected"),
            (
                Stage::Reconnecting,
                "No answer from the VPN server. Waiting…",
            ),
            (Stage::Disconnecting, "Disconnecting…"),
        ] {
            assert_eq!(vpn(&status(stage), 0), text);
        }
        let connected = VpnStatus {
            address: Some("10.8.0.2".into()),
            since: Some(1_000),
            bytes_in: Some(24 << 20),
            bytes_out: Some(3 << 20),
            ..status(Stage::Connected)
        };
        assert_eq!(
            vpn(&connected, 1_000 + 72 * 60_000),
            "Connected · 10.8.0.2 · 1 h 12 min · ↓ 24.0 MiB ↑ 3.0 MiB"
        );
        let waiting = VpnStatus {
            attempt: 3,
            retry_in_ms: Some(7_200),
            ..status(Stage::Reconnecting)
        };
        assert_eq!(
            vpn(&waiting, 0),
            "Connection lost. Trying again in 8 s (attempt 3)."
        );
        let asking = VpnStatus {
            asking: true,
            ..status(Stage::SigningIn)
        };
        assert_eq!(vpn(&asking, 0), "Waiting for your answer");
        let failed = VpnStatus {
            error: Some(ErrorView::from(&VpnError::Dns)),
            ..status(Stage::Failed)
        };
        assert_eq!(vpn(&failed, 0), VpnError::Dns.message());
    }

    #[test]
    fn what_is_routed_is_a_sentence() {
        assert_eq!(routing("all"), "All traffic");
        assert_eq!(routing("all-ipv4"), "All IPv4 traffic");
        assert_eq!(routing("vpn-only"), "Only the VPN's networks");
        assert_eq!(routing(()), "");
    }

    #[test]
    fn each_error_has_the_button_of_the_contract() {
        for (code, expected) in [
            ("cancelled", "Try again"),
            ("prompt-timeout", "Try again"),
            ("needs-sign-in", "Sign in"),
            ("approval-needed", "Connect"),
            ("rejected", "Sign in"),
            ("passphrase-wrong", "Sign in"),
            ("certificate-refused", "Try again"),
            ("certificate-unknown", "Check certificate"),
            ("certificate-changed", "Check certificate"),
            ("certificate-needed", "Edit"),
            ("challenge-unsupported", "Setup help"),
            ("prompt-unknown", "Try again"),
            ("dns", "Edit"),
            ("refused", "Edit"),
            ("unreachable", "Try again"),
            ("timeout", "Edit"),
            ("tls", "Edit"),
            ("lost", "Try again"),
            ("activation", "Try again"),
            ("plugin-outdated", "Setup help"),
            ("configuration", "Try again"),
            ("permission", "Setup help"),
            ("client-missing", "Setup help"),
            ("material-missing", "Add file"),
            ("key-locked", "Add file"),
            ("key-access", "Setup help"),
            ("profile-changed", "Review"),
            ("cleanup", "Try again"),
            ("internal", "Try again"),
        ] {
            let button = button(code, NetworkKind::Openvpn, false).unwrap();
            assert_eq!(button.0, expected, "{code}");
        }
        let sso = |desktop| button("sso-unsupported", NetworkKind::Openconnect, desktop);
        assert_eq!(sso(false), None);
        assert_eq!(sso(true).unwrap().0, "Desktop sign-in");
    }
}
