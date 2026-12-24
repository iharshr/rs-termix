//! Two-phase OpenConnect login. The unprivileged CLI talks to the portal.
//! NetworkManager gets only the authenticated session on a private bus connection.
use super::{
    Command, Duration, NetworkSpec, Outcome, Password, Status, Stdio, executable, mpsc, oneshot,
    sleep, timeout, watch,
};
use super::{Login, vault::Secret};
use crate::network::Certificate;
use base64::{Engine, engine::general_purpose::STANDARD};
use std::{collections::HashMap, net::IpAddr};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use zbus::{
    Connection,
    zvariant::{ObjectPath, OwnedObjectPath, OwnedValue, Value},
};
use zeroize::{Zeroize, Zeroizing};

const LOGIN: &str = "VPN login failed. Check the server, username and password or try OS sign-in.";
const OTHER: &str = "Additional sign-in needed. Use OS sign-in for MFA, SSO or gateway selection.";
const CERT: &str = "Could not verify the VPN server. Check its certificate or use OS sign-in.";
const ACTIVATE: &str = "VPN login succeeded but NetworkManager could not connect. Check permissions and the OpenConnect plugin.";
const LOST: &str = "VPN disconnected. Check NetworkManager.";
const NM: &str = "org.freedesktop.NetworkManager";
const MANAGER: &str = "/org/freedesktop/NetworkManager";
const LIMIT: usize = 64 * 1024;
const UNLOCK: &str =
    "Can't read saved VPN login. Unlock your OS keyring, or forget the login and enter it again.";

fn valid_pin(pin: &str) -> bool {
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
                .map(|p| format!("{}:{p}", cert.server.to_ascii_lowercase()));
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
    let mut child = command
        .env_clear()
        .env("LC_ALL", "C")
        .env("PATH", "/usr/bin:/usr/sbin:/bin")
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
                format!("{host}:{}", gateway.port_or_known_default().ok_or(LOGIN)?),
                fields["gwcert"].to_owned(),
            );
        }
    }
    Ok(session)
}

// Parse only quoted assignments from --authenticate. Never source shell output.
// Use the final URL and DNS override, since a GP portal may redirect to another host.
fn secrets(raw: &[u8]) -> Option<HashMap<&str, &str>> {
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

async fn activate(
    spec: &NetworkSpec,
    user: &str,
    session: &[u8],
) -> Result<(Connection, OwnedObjectPath), &'static str> {
    let secrets = secrets(session).ok_or(LOGIN)?;
    let id = uuid::Uuid::new_v4().to_string();
    let data = HashMap::from([
        ("gateway", spec.gateway.as_str()),
        ("protocol", spec.protocol.as_str()),
    ]);
    let settings = HashMap::from([
        (
            "connection",
            HashMap::from([
                ("id", Value::from(format!("rs-termix-{id}"))),
                ("uuid", Value::from(id)),
                ("type", Value::from("vpn")),
                ("autoconnect", Value::from(false)),
                ("permissions", Value::from(vec![format!("user:{user}:")])),
            ]),
        ),
        (
            "vpn",
            HashMap::from([
                (
                    "service-type",
                    Value::from("org.freedesktop.NetworkManager.openconnect"),
                ),
                ("data", Value::from(data)),
                ("secrets", Value::from(secrets)),
            ]),
        ),
    ]);
    // A dedicated bus connection binds this volatile VPN's lifetime to this
    // job even if we exit during activation or before receiving its path.
    let options = HashMap::from([
        ("persist", Value::from("volatile")),
        ("bind-activation", Value::from("dbus-client")),
    ]);
    let bus = Connection::system().await.map_err(|_| ACTIVATE)?;
    let any = ObjectPath::from_static_str_unchecked("/");
    let reply = bus
        .call_method(
            Some(NM),
            MANAGER,
            Some(NM),
            "AddAndActivateConnection2",
            &(settings, &any, &any, options),
        )
        .await
        .map_err(|_| ACTIVATE)?;
    let (_, active, _): (
        OwnedObjectPath,
        OwnedObjectPath,
        HashMap<String, OwnedValue>,
    ) = reply.body().deserialize().map_err(|_| ACTIVATE)?;
    Ok((bus, active))
}

async fn monitor(
    bus: &Connection,
    path: &OwnedObjectPath,
    status: &watch::Sender<Status>,
    login: Login,
    saved: Secret,
) -> Outcome {
    let mut pending = Some((login, saved));
    let started = tokio::time::Instant::now();
    loop {
        let state = async {
            let reply = bus
                .call_method(
                    Some(NM),
                    path.as_str(),
                    Some("org.freedesktop.DBus.Properties"),
                    "Get",
                    &("org.freedesktop.NetworkManager.Connection.Active", "State"),
                )
                .await
                .ok()?;
            u32::try_from(reply.body().deserialize::<OwnedValue>().ok()?).ok()
        };
        match timeout(Duration::from_secs(6), state).await.ok().flatten() {
            Some(1) if pending.is_some() && started.elapsed() < Duration::from_secs(90) => {}
            Some(2) => {
                if let Some((login, saved)) = pending.take() {
                    // Only an activated connection can commit a new password or pin.
                    status.send_replace(if login.save(&saved).await.is_ok() {
                        Status::Running
                    } else {
                        Status::RunningWarning(
                            "Connected. Could not save the VPN login. Check your OS keyring.",
                        )
                    });
                }
            }
            _ => return Err(if pending.is_none() { LOST } else { ACTIVATE }),
        }
        sleep(Duration::from_secs(if pending.is_none() { 4 } else { 1 })).await;
    }
}

pub(super) async fn connect(
    mut login: Login,
    user: &str,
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
        let (bus, active) = timeout(Duration::from_secs(60), activate(spec, user, &session))
            .await
            .map_err(|_| ACTIVATE)??;
        Ok::<_, &'static str>((bus, active, saved))
    };
    let (bus, active, saved) = tokio::select! {
        biased;
        _ = &mut cancel => return Ok(()),
        result = start => result?,
    };
    let result = tokio::select! {
        _ = cancel => Ok(()),
        outcome = monitor(&bus,&active,status,login,saved) => outcome,
    };
    let stop = bus.call_method(Some(NM), MANAGER, Some(NM), "DeactivateConnection", &active);
    let stopped = matches!(timeout(Duration::from_secs(8), stop).await, Ok(Ok(_)));
    if result.is_ok() && !stopped {
        return Err(super::CLEANUP);
    }
    result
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
