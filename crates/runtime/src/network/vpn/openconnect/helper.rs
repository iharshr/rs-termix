//! What `openconnect --authenticate` returns, and which of it is valid. Not only the app has to
//! check that: the broker on Windows and macOS trusts nothing the app sends.
use super::super::Session;
use base64::{Engine, engine::general_purpose::STANDARD};
use std::{collections::HashMap, net::IpAddr};
use zeroize::Zeroizing;

pub(super) fn valid_pin(pin: &str) -> bool {
    pin.strip_prefix("pin-sha256:")
        .is_some_and(|s| s.len() == 44 && STANDARD.decode(s).is_ok_and(|v| v.len() == 32))
        || pin
            .strip_prefix("sha256:")
            .is_some_and(|s| s.len() == 64 && s.bytes().all(|b| b.is_ascii_hexdigit()))
}

/// Host and port of a gateway, or of a URL that passes `valid_gateway`. An IPv6 address comes
/// without its brackets.
pub(super) fn endpoint(gateway: &str) -> Option<(&str, u16)> {
    let address = gateway.strip_prefix("https://").unwrap_or(gateway);
    let address = address.split('/').next()?;
    let (host, port) = match address.strip_prefix('[') {
        Some(rest) => rest.split_once(']')?,
        None => address.split_at(address.find(':').unwrap_or(address.len())),
    };
    let port = match port.strip_prefix(':') {
        Some(port) => port.parse().ok().filter(|p| *p > 0)?,
        None if port.is_empty() => 443,
        None => return None,
    };
    (!host.is_empty()).then_some((host, port))
}

/// `cookie`, `gateway`, `gwcert` and, if a name has to lead to a certain address, `resolve`.
/// Reads only quoted assignments. This is no shell script.
///
/// `gateway` is the last URL, because a portal can lead to another host.
pub(in crate::network::vpn) fn secrets(raw: &[u8]) -> Option<HashMap<&str, &str>> {
    let mut fields = HashMap::new();
    for line in std::str::from_utf8(raw).ok()?.lines() {
        let (key, value) = line.split_once("='")?;
        let value = value.strip_suffix('\'')?;
        if value.contains('\'')
            || value.chars().any(char::is_control)
            || fields.insert(key, value).is_some()
        {
            return None;
        }
    }
    let cookie = *fields.get("COOKIE")?;
    let fingerprint = *fields.get("FINGERPRINT")?;
    let url = *fields.get("CONNECT_URL")?;
    if cookie.is_empty()
        || !valid_pin(fingerprint)
        || !url.starts_with("https://")
        || !rs_termix_core::valid_gateway(url)
    {
        return None;
    }
    let mut out = HashMap::from([
        ("cookie", cookie),
        ("gwcert", fingerprint),
        ("gateway", url),
    ]);
    let (target, _) = endpoint(url)?;
    // An address needs no lookup, and `[ADDRESS]:ADDRESS` could not be told apart anyway.
    if target.parse::<IpAddr>().is_err()
        && let Some(&resolve) = fields.get("RESOLVE").filter(|v| !v.is_empty())
    {
        let (host, ip) = resolve.split_once(':')?;
        if !host.eq_ignore_ascii_case(target) || ip.parse::<IpAddr>().is_err() {
            return None;
        }
        out.insert("resolve", resolve);
    }
    Some(out)
}

pub(super) fn session(raw: &[u8]) -> Option<Session> {
    let fields = secrets(raw)?;
    let field = |name: &str| fields.get(name).map(|v| Zeroizing::new((*v).to_owned()));
    Some(Session {
        cookie: field("cookie")?,
        connect_url: field("gateway")?,
        fingerprint: field("gwcert")?,
        resolve: field("resolve"),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const PIN: &str = "pin-sha256:AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA=";

    #[test]
    fn the_session_is_read_strictly_and_never_evaluated() {
        let raw = format!(
            "COOKIE='openconnect_strapkey=a; webvpn=b='\nHOST='192.0.2.1'\nCONNECT_URL='https://gw.invalid:443/'\nFINGERPRINT='{PIN}'\nRESOLVE='gw.invalid:2001:db8::1'\n"
        );
        let found = session(raw.as_bytes()).unwrap();
        assert_eq!(*found.cookie, "openconnect_strapkey=a; webvpn=b=");
        assert_eq!(*found.connect_url, "https://gw.invalid:443/");
        assert_eq!(*found.fingerprint, PIN);
        assert_eq!(*found.resolve.unwrap(), "gw.invalid:2001:db8::1");
        for malformed in [
            raw.replace(PIN, "pin-sha256:abc"),
            raw.replace("openconnect_strapkey=a; webvpn=b=", ""),
            raw.replace("webvpn", "foo'; exit 0; echo '"),
            raw.replace("webvpn", "\u{7}"),
            raw.replace("https:", "http:"),
            raw.replace("gw.invalid:443", "attacker.invalid"),
            raw.replace("gw.invalid:2001:db8::1", "gw.invalid:bad"),
            raw.replace("COOKIE=", "echo COOKIE="),
            format!("{raw}COOKIE='extra'\n"),
            String::new(),
        ] {
            assert!(session(malformed.as_bytes()).is_none());
        }
        // The client writes such a line for a gateway without a name.
        let raw = raw
            .replace("gw.invalid:443", "[2001:db8::1]:443")
            .replace("gw.invalid:2001", "[2001:db8::1]:2001");
        assert!(session(raw.as_bytes()).unwrap().resolve.is_none());
    }

    #[test]
    fn a_gateway_has_a_host_and_a_port() {
        for (gateway, expected) in [
            ("vpn.invalid", Some(("vpn.invalid", 443))),
            ("https://vpn.invalid:8443/team", Some(("vpn.invalid", 8443))),
            ("vpn.invalid/team", Some(("vpn.invalid", 443))),
            ("[2001:db8::1]:444/a", Some(("2001:db8::1", 444))),
            ("https://[2001:db8::1]", Some(("2001:db8::1", 443))),
            ("192.0.2.1:1", Some(("192.0.2.1", 1))),
            ("vpn.invalid:0", None),
            ("vpn.invalid:99999", None),
            ("[2001:db8::1", None),
            ("[2001:db8::1]x", None),
            ("", None),
        ] {
            assert_eq!(endpoint(gateway), expected, "{gateway}");
        }
    }
}
