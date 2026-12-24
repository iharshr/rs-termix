//! One authenticated tunnel per OS-authorized helper. A private, verified IPC
//! connection owns the session. Closing its UI/runtime end also requests teardown.
use super::{
    CLEANUP, Command, Duration, Login, Outcome, Status, Stdio, login, oneshot, timeout,
    vault::Secret, watch,
};
use anyhow::{Context, Result, ensure};
use std::net::IpAddr;
use tokio::{
    io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt},
    process::Child,
};
use zeroize::Zeroizing;

const LIMIT: usize = 64 * 1024;
const UP: u8 = 1;
const STOP: u8 = 2;
const DOWN: u8 = 3;
const FAILED: u8 = 4;
// Reserved length outside the valid request range. No credentials or tunnel.
const PROBE: u32 = u32::MAX - 1;
const READY: u8 = 5;
const ACTIVATE: &str = "OpenConnect could not start the system VPN. Check the installation, driver and routing script.";
const LOST: &str = "VPN disconnected. Check the system network settings.";

#[cfg(any(windows, target_os = "macos"))]
pub(super) async fn connect(
    login: Login,
    saved: Secret,
    session: Zeroizing<Vec<u8>>,
    status: &watch::Sender<Status>,
    mut cancel: oneshot::Receiver<()>,
) -> Outcome {
    let request = encode(&login.profile.spec.protocol, &session).ok_or(ACTIVATE)?;
    drop(session);
    let channel = tokio::select! {
        biased;
        _ = &mut cancel => return Ok(()),
        result = timeout(Duration::from_secs(125), super::platform::channel()) =>
            result.ok().and_then(Result::ok).ok_or(if super::platform::installed() {
                "VPN service unavailable. Use a local desktop session, disconnect any active VPN or repair the installation."
            } else {
                "VPN authorization cancelled or unavailable. Check administrator permissions."
            })?,
    };
    run_session(channel, request, login, saved, status, cancel).await
}

// Forward only the final gateway, authenticated pin, optional resolution and
// opaque cookie. Never forward a profile, password, executable or script path.
fn encode(protocol: &str, session: &[u8]) -> Option<Zeroizing<Vec<u8>>> {
    if !rs_termix_core::valid_vpn_protocol(protocol) {
        return None;
    }
    let fields = login::secrets(session)?;
    let mut wire = Zeroizing::new(Vec::with_capacity(LIMIT));
    wire.extend_from_slice(protocol.as_bytes());
    for (field, key) in [
        ("COOKIE", "cookie"),
        ("CONNECT_URL", "gateway"),
        ("FINGERPRINT", "gwcert"),
        ("RESOLVE", "resolve"),
    ] {
        if let Some(value) = fields.get(key) {
            if wire.len() + field.len() + value.len() + 4 > LIMIT {
                return None;
            }
            wire.push(b'\n');
            wire.extend_from_slice(field.as_bytes());
            wire.extend_from_slice(b"='");
            wire.extend_from_slice(value.as_bytes());
            wire.push(b'\'');
        }
    }
    Some(wire)
}

async fn run_session(
    mut channel: impl AsyncRead + AsyncWrite + Unpin,
    request: Zeroizing<Vec<u8>>,
    login: Login,
    saved: Secret,
    status: &watch::Sender<Status>,
    mut cancel: oneshot::Receiver<()>,
) -> Outcome {
    let send = async {
        channel.write_u32(request.len() as u32).await?;
        channel.write_all(&request).await?;
        channel.flush().await
    };
    if !matches!(timeout(Duration::from_secs(5), send).await, Ok(Ok(()))) {
        return Err(ACTIVATE);
    }
    drop(request);
    let result = tokio::select! {
        biased;
        _ = &mut cancel => Ok(()),
        message = timeout(Duration::from_secs(95), channel.read_u8()) => match message {
            Ok(Ok(UP)) => {
                login::activated(status, login, saved).await;
                tokio::select! {
                    biased;
                    _ = &mut cancel => Ok(()),
                    _ = channel.read_u8() => return Err(LOST),
                }
            }
            Ok(_) => return Err(ACTIVATE),
            Err(_) => Err(ACTIVATE),
        }
    };
    let stop = async {
        channel.write_u8(STOP).await?;
        let mut reply = channel.read_u8().await?;
        if reply == UP {
            reply = channel.read_u8().await?;
        }
        Ok::<_, std::io::Error>(reply)
    };
    match timeout(Duration::from_secs(20), stop).await {
        Ok(Ok(DOWN)) => result,
        _ => Err(CLEANUP),
    }
}

async fn receive(
    channel: &mut (impl AsyncRead + AsyncWrite + Unpin),
) -> Result<Option<Zeroizing<Vec<u8>>>> {
    let length = channel.read_u32().await?;
    if length == PROBE {
        channel.write_u8(READY).await?;
        channel.flush().await?;
        return Ok(None);
    }
    let n = length as usize;
    ensure!((1..=LIMIT).contains(&n), "Invalid VPN session length");
    let mut packet = Zeroizing::new(vec![0; n]);
    channel.read_exact(&mut packet).await?;
    Ok(Some(packet))
}

// The helper distrusts even the local client. It accepts no shell fragment,
// launch options, files, username or password. Nothing here evaluates a script.
fn arguments(packet: &[u8]) -> Option<(Vec<&str>, &str)> {
    let (protocol, raw) = std::str::from_utf8(packet).ok()?.split_once('\n')?;
    if !rs_termix_core::valid_vpn_protocol(protocol) {
        return None;
    }
    let fields = login::secrets(raw.as_bytes())?;
    let mut args = vec![
        "--non-inter",
        "--cookie-on-stdin",
        "--no-system-trust",
        "--protocol",
        protocol,
        "--servercert",
        fields["gwcert"],
    ];
    if let Some(&resolution) = fields.get("resolve") {
        args.extend(["--resolve", resolution]);
    }
    args.extend(["--", fields["gateway"]]);
    Some((args, fields["cookie"]))
}

async fn spawn_tunnel(mut command: Command, packet: &[u8]) -> Result<Child> {
    let (args, cookie) = arguments(packet).context("Invalid tunnel session")?;
    let mut child = command
        .args(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .kill_on_drop(true)
        .spawn()?;
    let mut input = child.stdin.take().context("No VPN input")?;
    input.write_all(cookie.as_bytes()).await?;
    input.write_all(b"\n").await?;
    input.shutdown().await?;
    Ok(child)
}

fn assigned_ip(line: &[u8]) -> Option<IpAddr> {
    let value = std::str::from_utf8(line)
        .ok()?
        .strip_prefix("Configured as ")?
        .split_once(", with SSL")?
        .0
        .split(" + ")
        .next()?
        .split('/')
        .next()?;
    let ip = value.parse::<IpAddr>().ok()?;
    (!ip.is_unspecified() && !ip.is_multicast() && !ip.is_loopback()).then_some(ip)
}

// Treat a spawned process, a successful portal login or a TLS connection as
// "starting". Only the post-configuration message and a local interface address
// count as activation. Never log raw client output or allow an unbounded line.
async fn configured(output: &mut (impl AsyncRead + Unpin)) -> Result<IpAddr> {
    let mut buffer = Zeroizing::new([0u8; 2048]);
    let mut line = Zeroizing::new(Vec::with_capacity(2048));
    loop {
        let n = output.read(&mut *buffer).await?;
        ensure!(n != 0, "VPN client exited");
        for &b in &buffer[..n] {
            if b == b'\n' {
                if let Some(ip) = assigned_ip(&line) {
                    return Ok(ip);
                }
                line.clear();
            } else {
                ensure!(line.len() < 2048, "Invalid VPN client output");
                line.push(b);
            }
        }
    }
}

async fn monitor(
    mut channel: impl AsyncRead + AsyncWrite + Unpin,
    mut child: Child,
    local: impl Fn(IpAddr) -> bool,
    stop: impl AsyncFnOnce(&mut Child) -> bool,
) -> Result<()> {
    let mut output = child.stdout.take().context("No VPN status channel")?;
    let ready = async {
        let ip = configured(&mut output).await?;
        for _ in 0..50 {
            if local(ip) {
                return Ok::<_, anyhow::Error>(());
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        anyhow::bail!("VPN address is not assigned")
    };
    let mut stopped_by_user = false;
    let connected = tokio::select! {
        biased;
        message = channel.read_u8() => {
            stopped_by_user = matches!(message, Ok(STOP));
            false
        },
        _ = child.wait() => { channel.write_u8(FAILED).await?;return Ok(()); },
        result = timeout(Duration::from_secs(90),ready) => matches!(result, Ok(Ok(()))),
    };
    // Keep the client unblocked through shutdown even on a noisy connection.
    let drain = tokio::spawn(async move {
        let _ = tokio::io::copy(&mut output, &mut tokio::io::sink()).await;
    });
    if connected && channel.write_u8(UP).await.is_ok() {
        tokio::select! {
            message = channel.read_u8() => stopped_by_user = matches!(message, Ok(STOP)),
            _ = child.wait() => (),
        }
    }
    let clean = stop(&mut child).await;
    drain.abort();
    let reply = if clean && stopped_by_user {
        DOWN
    } else {
        FAILED
    };
    let _ = channel.write_u8(reply).await;
    Ok(())
}

#[cfg(any(windows, target_os = "macos"))]
pub(crate) async fn tunnel_helper(id: &str) -> Result<()> {
    use super::platform;
    ensure!(!platform::installed(), "Use the installed VPN service.");
    serve_channel(platform::accept(id).await?).await
}

#[cfg(any(windows, target_os = "macos"))]
pub(super) async fn probe() -> Result<()> {
    ensure!(
        super::platform::installed(),
        "Setup check requires the installed application."
    );
    let mut channel = super::platform::channel().await?;
    channel.write_u32(PROBE).await?;
    channel.flush().await?;
    match channel.read_u8().await? {
        READY => Ok(()),
        6 => anyhow::bail!("VPN service rejected client"),
        _ => anyhow::bail!("VPN service check failed."),
    }
}

#[cfg(any(windows, target_os = "macos"))]
pub(super) async fn serve_channel(mut channel: impl AsyncRead + AsyncWrite + Unpin) -> Result<()> {
    use super::platform;
    let Some(packet) = timeout(Duration::from_secs(10), receive(&mut channel)).await?? else {
        return Ok(());
    };
    #[cfg(windows)]
    platform::initialize_helper()?;
    let mut command = Command::new(platform::executable().context("OpenConnect unavailable")?);
    command.env_clear().env("LC_ALL", "C");
    platform::prepare(&mut command, true);
    let child = timeout(Duration::from_secs(8), spawn_tunnel(command, &packet)).await??;
    drop(packet);
    // An assigned unicast address is bindable locally. No packets are sent.
    monitor(
        channel,
        child,
        |ip| std::net::UdpSocket::bind((ip, 0)).is_ok(),
        platform::stop,
    )
    .await
}

#[cfg(test)]
mod tests;
