//! Two-phase OpenConnect login. The unprivileged CLI talks to the portal.
//! The OS adapter receives only the authenticated tunnel session.
use super::super::{
    Command, Duration, NetworkSpec, Outcome, Password, Status, Stdio, executable, mpsc, oneshot,
    timeout, watch,
};
use super::super::{Login, vault::Secret};
use crate::network::Certificate;
use base64::{Engine, engine::general_purpose::STANDARD};
use std::{collections::HashMap, net::IpAddr};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use zeroize::{Zeroize, Zeroizing};

#[cfg(target_os = "linux")]
const LOGIN: &str = "VPN login failed. Check the server, username and password or try OS sign-in.";
#[cfg(target_os = "linux")]
const OTHER: &str = "Additional sign-in needed. Use OS sign-in for MFA, SSO or gateway selection.";
#[cfg(not(target_os = "linux"))]
const LOGIN: &str =
    "VPN login failed. Check the OpenConnect installation, server, username and password.";
#[cfg(not(target_os = "linux"))]
const OTHER: &str =
    "Additional sign-in needed. Use your provider's client for MFA, SSO or gateway selection.";
const CERT: &str =
    "Could not verify the VPN server. Check its certificate with your administrator.";
const LIMIT: usize = 64 * 1024;
const UNLOCK: &str =
    "Can't read saved VPN login. Unlock your OS keyring, or forget the login and enter it again.";

pub(super) fn valid_pin(pin: &str) -> bool {
    pin.strip_prefix("pin-sha256:")
        .is_some_and(|s| s.len() == 44 && STANDARD.decode(s).is_ok_and(|v| v.len() == 32))
        || pin
            .strip_prefix("sha256:")
            .is_some_and(|s| s.len() == 64 && s.bytes().all(|b| b.is_ascii_hexdigit()))
}

const PROMPT: &str = "Enter 'yes' to accept, 'no' to abort; anything else to view: ";

fn challenge(text: &str) -> Option<Certificate> {
    let mut lines = text.strip_suffix(PROMPT)?.lines().rev();
    let fingerprint = lines.next()?.strip_prefix("    --servercert ")?;
    if !valid_pin(fingerprint) || !lines.next()?.starts_with("To trust this server ") {
        return None;
    }
    let reason = match lines.next()?.strip_prefix("Reason: ")? {
        "certificate does not match hostname" => "The certificate does not match the server name.",
        "signer not found" => "The certificate issuer is unknown.",
        _ => "OpenConnect could not verify this certificate.",
    };
    let server = lines
        .next()?
        .strip_prefix("Certificate from VPN server \"")?
        .strip_suffix("\" failed verification.")?;
    // Scope approvals to the actual TLS peer, even on a redirected portal.
    // If the CLI did not identify its port, only a one-time decision is allowed.
    let port = lines
        .find_map(|s| s.strip_prefix("Connected to "))
        .and_then(|address| address.rsplit_once(':'))
        .filter(|(ip, _)| ip.trim_matches(['[', ']']).parse::<IpAddr>().is_ok())
        .and_then(|(_, port)| port.parse::<u16>().ok())
        .filter(|p| *p > 0);
    rs_termix_core::valid_address(server).then(|| Certificate {
        port,
        changed: false,
        server: server.into(),
        fingerprint: fingerprint.into(),
        reason,
        token: uuid::Uuid::new_v4().to_string(),
    })
}

// CLI prompts have no trailing newline and can straddle reads. Never expose
// raw diagnostics (which can include cookies, form values or gateway content).
async fn prompts(
    mut err: impl AsyncRead + Unpin,
    mut input: impl AsyncWrite + Unpin,
    status: &watch::Sender<Status>,
    mut approvals: mpsc::Receiver<(String, bool)>,
    saved: &mut Secret,
    once: &mut Vec<String>,
) -> Outcome {
    let mut buf = Zeroizing::new(vec![0u8; LIMIT]);
    let mut len = 0;
    let mut questions = 0;
    loop {
        if len == LIMIT {
            return Err(LOGIN);
        }
        let read = err.read(&mut buf[len..]).await.map_err(|_| LOGIN)?;
        if read == 0 {
            return Ok(());
        }
        len += read;
        let bytes = &buf[..len];
        if bytes.ends_with(PROMPT.as_bytes()) {
            questions += 1;
            if questions > 3 {
                return Err(CERT);
            }
            let mut cert = challenge(&String::from_utf8_lossy(bytes)).ok_or(CERT)?;
            let endpoint = cert
                .port
                .map(|p| super::super::vault::peer(&cert.server, p));
            let expected = endpoint.as_ref().and_then(|key| saved.pins.get(key));
            if expected != Some(&cert.fingerprint) {
                cert.changed = expected.is_some();
                if cert.changed {
                    cert.reason =
                        "VPN certificate changed. Verify the new fingerprint before continuing.";
                }
                let token = cert.token.clone();
                let fingerprint = cert.fingerprint.clone();
                once.push(cert.server.to_ascii_lowercase());
                status.send_replace(Status::Verify(cert));
                loop {
                    let (approval, remember) = approvals.recv().await.ok_or(CERT)?;
                    if approval == token {
                        if remember {
                            let endpoint = endpoint.ok_or(CERT)?;
                            if saved.pins.len() >= 8 && !saved.pins.contains_key(&endpoint) {
                                return Err(CERT);
                            }
                            saved.pins.insert(endpoint, fingerprint);
                            saved.dirty = true;
                        }
                        break;
                    }
                }
                status.send_replace(Status::Starting);
            }
            input.write_all(b"yes\n").await.map_err(|_| CERT)?;
            buf[..len].zeroize();
            len = 0;
        } else if bytes.ends_with(b"Password: ")
            || bytes.ends_with(b"Challenge: ")
            || (bytes.ends_with(b"]:")
                && bytes
                    .rsplit(|b| *b == b'\n')
                    .next()
                    .is_some_and(|line| line.starts_with(b"GATEWAY: [") && line.contains(&b'|')))
        {
            return Err(OTHER);
        }
    }
}

async fn authenticate(
    spec: &NetworkSpec,
    password: Password,
    status: &watch::Sender<Status>,
    approvals: mpsc::Receiver<(String, bool)>,
    saved: &mut Secret,
) -> Result<Zeroizing<Vec<u8>>, &'static str> {
    let mut command = Command::new(executable().ok_or(LOGIN)?);
    let pinned = !saved.pins.is_empty();
    // OpenConnect --servercert pins apply to every redirect. Force a
    // peer-specific check instead, including on newly CA-valid keys.
    if pinned {
        command.arg("--no-system-trust");
    }
    command.env_clear().env("LC_ALL", "C");
    #[cfg(target_os = "linux")]
    command.env("PATH", "/usr/bin:/usr/sbin:/bin");
    #[cfg(any(windows, target_os = "macos"))]
    super::super::platform::prepare(&mut command, false);
    let mut child = command
        .args([
            "--authenticate",
            "--no-external-auth",
            "--passwd-on-stdin",
            "--protocol",
            &spec.protocol,
            "--user",
            &spec.username,
            "--",
            &spec.gateway,
        ])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true)
        .spawn()
        .map_err(|_| LOGIN)?;
    let mut input = child.stdin.take().ok_or(LOGIN)?;
    let mut stdout = child.stdout.take().ok_or(LOGIN)?.take(LIMIT as u64);
    let stderr = child.stderr.take().ok_or(LOGIN)?;
    input
        .write_all(password.0.as_bytes())
        .await
        .map_err(|_| LOGIN)?;
    drop(password);
    input.write_all(b"\n").await.map_err(|_| LOGIN)?;
    let mut session = Zeroizing::new(Vec::with_capacity(LIMIT));
    let mut once = Vec::new();
    tokio::try_join!(
        prompts(stderr, input, status, approvals, saved, &mut once),
        async {
            let n = stdout.read_to_end(&mut session).await.map_err(|_| LOGIN)?;
            if n == LIMIT {
                return Err(LOGIN);
            }
            Ok(())
        },
        async {
            if !child.wait().await.map_err(|_| LOGIN)?.success() {
                return Err(LOGIN);
            }
            Ok(())
        }
    )?;
    // A portal with a certificate exception can redirect to an ordinary
    // CA-verified gateway. Retain that verified peer for the next pinned run.
    // Never convert a Trust once response into persistent trust.
    if !pinned && !saved.pins.is_empty() {
        let fields = secrets(&session).ok_or(LOGIN)?;
        let gateway = reqwest::Url::parse(fields["gateway"]).map_err(|_| LOGIN)?;
        let host = gateway
            .host_str()
            .ok_or(LOGIN)?
            .trim_matches(['[', ']'])
            .to_ascii_lowercase();
        if !once.contains(&host) {
            saved.pins.insert(
                super::super::vault::peer(&host, gateway.port_or_known_default().ok_or(LOGIN)?),
                fields["gwcert"].to_owned(),
            );
        }
    }
    Ok(session)
}

// Parse only quoted assignments from --authenticate. Never source shell output.
// Use the final URL and DNS override, since a GP portal may redirect to another host.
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
    let cert = *fields.get("FINGERPRINT")?;
    let url = *fields.get("CONNECT_URL")?;
    if cookie.is_empty()
        || !valid_pin(cert)
        || !url.starts_with("https://")
        || !rs_termix_core::valid_gateway(url)
    {
        return None;
    }
    let mut out = HashMap::from([("cookie", cookie), ("gwcert", cert), ("gateway", url)]);
    if let Some(&resolve) = fields.get("RESOLVE").filter(|v| !v.is_empty()) {
        let (host, ip) = resolve.split_once(':')?;
        let target = url.strip_prefix("https://")?.split([':', '/']).next()?;
        if !rs_termix_core::valid_address(host)
            || !host.eq_ignore_ascii_case(target)
            || ip.parse::<IpAddr>().is_err()
        {
            return None;
        }
        out.insert("resolve", resolve);
    }
    Some(out)
}

pub(in crate::network::vpn) async fn connect(
    mut login: Login,
    status: &watch::Sender<Status>,
    mut cancel: oneshot::Receiver<()>,
    approvals: mpsc::Receiver<(String, bool)>,
) -> Outcome {
    let start = async {
        let mut saved = login.load().await.map_err(|_| UNLOCK)?;
        let password = login.password.take().ok_or(UNLOCK)?;
        if login.remember {
            saved.password.zeroize();
            saved.password = Some(password.0.clone());
            saved.dirty = true;
        }
        let spec = &login.profile.spec;
        let session = timeout(
            Duration::from_secs(120),
            authenticate(spec, password, status, approvals, &mut saved),
        )
        .await
        .map_err(|_| OTHER)??;
        Ok::<_, &'static str>((session, saved))
    };
    let (session, saved) = tokio::select! {
        biased;
        _ = &mut cancel => return Ok(()),
        result = start => result?,
    };
    #[cfg(target_os = "linux")]
    return super::super::nm::connect(login, saved, session, status, cancel).await;
    #[cfg(any(windows, target_os = "macos"))]
    return super::super::tunnel::connect(login, saved, session, status, cancel).await;
    #[cfg(not(any(windows, target_os = "macos", target_os = "linux")))]
    {
        drop((session, saved));
        Err("VPN activation is unavailable on this platform.")
    }
}

// Neither a portal login nor an accepted certificate proves the interface is up.
pub(in crate::network::vpn) async fn activated(
    status: &watch::Sender<Status>,
    login: Login,
    saved: Secret,
) {
    status.send_replace(if login.save(&saved).await.is_ok() {
        Status::Running
    } else {
        Status::RunningWarning(
            "Connected. Could not save the VPN login. Check your OS credential store.",
        )
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    const PIN: &str = "pin-sha256:AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA=";
    fn prompt() -> String {
        format!(
            "Certificate from VPN server \"portal.invalid\" failed verification.\nReason: certificate does not match hostname\nTo trust this server in future, perhaps add this to your command line:\n    --servercert {PIN}\n{PROMPT}"
        )
    }

    #[test]
    fn final_gateway_cookie_and_pin_are_required_and_never_evaluated() {
        let session = format!(
            "COOKIE='synthetic'\nHOST='192.0.2.1'\nCONNECT_URL='https://gw.invalid:443/'\nFINGERPRINT='{PIN}'\nRESOLVE='gw.invalid:192.0.2.1'\n"
        );
        assert_eq!(
            secrets(session.as_bytes()).unwrap()["gateway"],
            "https://gw.invalid:443/"
        );
        for malformed in [
            session.replace(PIN, "pin-sha256:abc"),
            session.replace("synthetic", ""),
            session.replace("synthetic", "foo'; exit 0; echo '"),
            session.replace("https:", "http:"),
            session.replace("gw.invalid:443", "attacker.invalid"),
            session.replace("gw.invalid:192.0.2.1", "gw.invalid:bad"),
            format!("{session}COOKIE='extra'\n"),
        ] {
            assert!(secrets(malformed.as_bytes()).is_none());
        }
    }

    #[tokio::test]
    async fn only_explicit_matching_approval_answers_a_split_prompt() {
        let (mut child, pipe) = tokio::io::duplex(32);
        let (input, mut reader) = tokio::io::duplex(32);
        let (status, mut changes) = watch::channel(Status::Starting);
        let (approve, approvals) = mpsc::channel(1);
        let task = tokio::spawn(async move {
            prompts(
                pipe,
                input,
                &status,
                approvals,
                &mut Secret::default(),
                &mut Vec::new(),
            )
            .await
        });
        child.write_all(prompt().as_bytes()).await.unwrap();
        child.shutdown().await.unwrap();
        changes.changed().await.unwrap();
        let Status::Verify(cert) = changes.borrow().clone() else {
            panic!("confirmation missing")
        };
        assert_eq!(cert.server, "portal.invalid");
        assert_eq!(
            cert.reason,
            "The certificate does not match the server name."
        );
        assert_eq!(cert.fingerprint, PIN);
        approve.send(("stale".into(), false)).await.unwrap();
        approve.send((cert.token, false)).await.unwrap();
        let mut response = String::new();
        reader.read_to_string(&mut response).await.unwrap();
        assert_eq!(response, "yes\n");
        task.await.unwrap().unwrap();
    }

    #[test]
    fn remembered_trust_needs_the_actual_peer_port() {
        let raw = |addr: &str| {
            format!(
                "Connected to {addr}\nSSL negotiation with portal.invalid\n{}",
                prompt()
            )
        };
        assert_eq!(challenge(&raw("192.0.2.12:4443")).unwrap().port, Some(4443));
        assert_eq!(
            challenge(&raw("[2001:db8::12]:443")).unwrap().port,
            Some(443)
        );
        for address in [
            "portal.invalid:443",
            "192.0.2.1:0",
            "192.0.2.1:99999",
            "192.0.2.1",
        ] {
            assert!(challenge(&raw(address)).unwrap().port.is_none());
        }
    }

    #[test]
    fn incomplete_prompts_do_not_offer_trust() {
        for text in [
            PROMPT.into(),
            prompt().replace(PIN, "sha1:ab"),
            prompt().replace("portal.invalid", "invalid server"),
        ] {
            assert!(challenge(&text).is_none());
        }
    }
}
