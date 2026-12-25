//! The broker's OpenConnect process: only the tunnel of a session that is already signed in.
use super::{
    super::{Command, Duration, Need, Stage, Stdio, TunnelInfo, VpnError, timeout},
    protocol::{FromBroker, ToBroker},
};
use anyhow::{Context, Result};
use std::net::IpAddr;
use tokio::{
    io::{AsyncRead, AsyncReadExt, AsyncWriteExt},
    process::Child,
    sync::mpsc,
};
use zeroize::Zeroizing;

const START: Duration = Duration::from_secs(8);
/// How long a client may take for its configuration.
pub(super) struct Limits {
    pub configure: Duration,
    /// After a stop. Interrupting its routing script would leave the VPN's DNS behind.
    pub settle: Duration,
}
impl Default for Limits {
    fn default() -> Self {
        Self {
            configure: Duration::from_secs(90),
            settle: Duration::from_secs(10),
        }
    }
}
const LINE: usize = 2048;

/// What the operating system does for a client process.
pub(in crate::network::vpn) trait Host {
    /// Called before the client gets any input, so before it can start another program.
    fn started(&mut self, child: &Child) -> Result<()>;
    /// Whether this address is on an interface of this computer.
    fn local(&self, ip: IpAddr) -> bool;
    /// True if the client ended by itself and so undid its routes and DNS.
    fn stop(&self, child: &mut Child, keep_session: bool) -> impl Future<Output = bool>;
}

#[cfg(any(windows, target_os = "macos"))]
pub(super) async fn run(
    request: ToBroker,
    commands: mpsc::Receiver<ToBroker>,
    reports: mpsc::Sender<FromBroker>,
) {
    use super::super::platform;
    let Some(program) = platform::executable() else {
        return fail(&reports, &VpnError::missing()).await;
    };
    // Nothing is damaged here: another VPN of rs-termix can still be ending.
    let Ok(host) = platform::Lease::take().await else {
        return fail(&reports, &VpnError::Activation).await;
    };
    let mut command = Command::new(program);
    command.env_clear().env("LC_ALL", "C");
    platform::prepare(&mut command, true);
    drive(command, request, host, commands, reports, Limits::default()).await;
}

async fn fail(reports: &mpsc::Sender<FromBroker>, error: &VpnError) {
    let code = error.code().into();
    let _ = reports.send(FromBroker::Failed { code }).await;
}

/// No `--script`, option or path comes from the request.
pub(super) fn arguments(request: &ToBroker) -> Option<(Vec<&str>, &str)> {
    let ToBroker::OpenConnect {
        protocol,
        cookie,
        connect_url,
        fingerprint,
        resolve,
    } = request
    else {
        return None;
    };
    if !request.valid() {
        return None;
    }
    let mut args = vec![
        "--non-inter",
        "--cookie-on-stdin",
        "--no-system-trust",
        "--protocol",
        protocol,
        "--servercert",
        fingerprint,
    ];
    if let Some(resolve) = resolve {
        args.extend(["--resolve", resolve]);
    }
    args.extend(["--", connect_url]);
    Some((args, cookie))
}

async fn spawn(mut command: Command, request: &ToBroker, host: &mut impl Host) -> Result<Child> {
    let (args, cookie) = arguments(request).context("Invalid tunnel session")?;
    let mut child = command
        .args(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true)
        .spawn()?;
    host.started(&child)?;
    let mut input = child.stdin.take().context("No VPN input")?;
    input.write_all(cookie.as_bytes()).await?;
    input.write_all(b"\n").await?;
    input.shutdown().await?;
    Ok(child)
}

/// A line of the client that matters. Its text goes no further.
#[derive(Debug, PartialEq)]
pub(super) enum Line {
    /// The routing script has finished.
    Configured(Option<IpAddr>, Option<IpAddr>),
    Waiting,
    Back,
    Problem(VpnError),
}
pub(super) fn parse(line: &str) -> Option<Line> {
    if let Some(rest) = ["Configured as ", "Connected as "]
        .iter()
        .find_map(|p| line.strip_prefix(p))
    {
        let (mut v4, mut v6) = (None, None);
        // `ADDR[/PREFIX] + ADDR[/PREFIX], with …`, with any ending.
        for word in rest.split(',').next()?.split(" + ") {
            let word = word.split([' ', '/']).next()?;
            match word.parse::<IpAddr>() {
                Ok(ip) if ip.is_unspecified() || ip.is_multicast() || ip.is_loopback() => (),
                Ok(ip @ IpAddr::V4(_)) => v4 = Some(ip),
                Ok(ip @ IpAddr::V6(_)) => v6 = Some(ip),
                Err(_) => (),
            }
        }
        return (v4.is_some() || v6.is_some()).then_some(Line::Configured(v4, v6));
    }
    let has = |text: &str| line.contains(text);
    if has("CSTP Dead Peer Detection detected dead peer")
        || (line.starts_with("sleep ") && has("remaining timeout"))
    {
        return Some(Line::Waiting);
    }
    if line.starts_with("Connected to HTTPS on ") {
        return Some(Line::Back);
    }
    Some(Line::Problem(
        if has("Cookie was rejected")
            || has("Cookie is no longer valid")
            || has("Cookie is not acceptable")
            || (has("HTTP") && has(" 401"))
        {
            VpnError::NeedsSignIn(Need::Password)
        } else if has("getaddrinfo failed") {
            VpnError::Dns
        } else if has("Connection refused") {
            VpnError::Refused
        } else if has("Network is unreachable") || has("No route to host") {
            VpnError::Unreachable
        } else {
            return None;
        },
    ))
}

/// Reads to the end even if nobody listens, because a full pipe would block the client.
/// Errors can quote the server, so `errors` never report an address.
async fn watch(mut output: impl AsyncRead + Unpin, errors: bool, lines: mpsc::Sender<Line>) {
    let mut buffer = Zeroizing::new([0u8; LINE]);
    let mut line = Zeroizing::new(Vec::with_capacity(LINE));
    let mut whole = true;
    while let Ok(n @ 1..) = output.read(&mut *buffer).await {
        for &byte in &buffer[..n] {
            if byte != b'\n' {
                // A longer line is no message we know.
                whole &= line.len() < LINE;
                if whole {
                    line.push(byte);
                }
                continue;
            }
            if whole
                && let Some(found) = std::str::from_utf8(&line).ok().and_then(parse)
                && !(errors && matches!(found, Line::Configured(..)))
            {
                let _ = lines.send(found).await;
            }
            line.clear();
            whole = true;
        }
    }
}

enum End {
    /// `None` is the end of the channel.
    Stop(Option<bool>),
    Exited,
    Failed(VpnError),
}
/// The next command that means something here.
async fn stop_command(commands: &mut mpsc::Receiver<ToBroker>) -> Option<bool> {
    loop {
        match commands.recv().await {
            Some(ToBroker::Stop { keep_session }) => return Some(keep_session),
            Some(ToBroker::Answer { .. }) => (),
            _ => return None,
        }
    }
}

/// Neither a spawned process nor a connection counts as a tunnel: only an address that
/// the client reports and this computer has.
pub(super) async fn drive(
    command: Command,
    request: ToBroker,
    mut host: impl Host,
    mut commands: mpsc::Receiver<ToBroker>,
    reports: mpsc::Sender<FromBroker>,
    limits: Limits,
) {
    let _ = reports.send(FromBroker::Stage(Stage::Configuring)).await;
    let server = match &request {
        ToBroker::OpenConnect { connect_url, .. } => connect_url
            .strip_prefix("https://")
            .and_then(|url| url.split('/').next())
            .unwrap_or_default()
            .to_owned(),
        _ => String::new(),
    };
    let child = timeout(START, spawn(command, &request, &mut host)).await;
    drop(request);
    let Ok(Ok(mut child)) = child else {
        return fail(&reports, &VpnError::Activation).await;
    };
    let (send, mut lines) = mpsc::channel(32);
    if let Some(output) = child.stdout.take() {
        tokio::spawn(watch(output, false, send.clone()));
    }
    if let Some(output) = child.stderr.take() {
        tokio::spawn(watch(output, true, send));
    }

    let mut cause = None;
    let mut open = true;
    let mut configured = None;
    let deadline = tokio::time::Instant::now() + limits.configure;
    let mut end = loop {
        tokio::select! {
            biased;
            keep = stop_command(&mut commands) => break End::Stop(keep),
            line = lines.recv(), if open => match line {
                Some(Line::Configured(address, address6)) => {
                    configured = Some((address, address6));
                    break End::Exited;
                }
                Some(Line::Problem(error)) => cause = Some(error),
                Some(_) => (),
                None => open = false,
            },
            _ = child.wait() => break End::Exited,
            () = tokio::time::sleep_until(deadline) => break End::Failed(VpnError::Timeout),
        }
    };

    if let Some((address, address6)) = configured {
        end = up(
            &mut child,
            &host,
            TunnelInfo {
                address,
                address6,
                server,
                interface: None,
                routing: None,
            },
            &mut commands,
            &mut lines,
            &reports,
        )
        .await;
    } else if let End::Exited = end {
        // The last lines can arrive after the process has ended.
        while let Ok(Some(line)) = timeout(Duration::from_millis(500), lines.recv()).await {
            if let Line::Problem(error) = line {
                cause = Some(error);
            }
        }
        return fail(&reports, &cause.unwrap_or(VpnError::Activation)).await;
    } else if let End::Stop(keep) = end {
        // Let the script finish. A client that ends by itself was not interrupted.
        let report = async {
            loop {
                tokio::select! {
                    biased;
                    line = lines.recv(), if open => match line {
                        Some(Line::Configured(..)) => return Some(false),
                        Some(_) => (),
                        None => open = false,
                    },
                    _ = child.wait() => return Some(true),
                }
            }
        };
        match timeout(limits.settle, report).await.ok().flatten() {
            Some(true) => {
                let _ = reports.send(FromBroker::Down { clean: true }).await;
                return;
            }
            Some(false) => (),
            None => {
                drop(lines);
                host.stop(&mut child, keep.unwrap_or(false)).await;
                let _ = reports.send(FromBroker::Down { clean: false }).await;
                return;
            }
        }
    }

    // From here nobody reads the lines, and `watch` only empties the pipes.
    drop(lines);
    match end {
        End::Exited => fail(&reports, &VpnError::Lost).await,
        End::Stop(keep) => {
            let clean = host.stop(&mut child, keep.unwrap_or(false)).await;
            let _ = reports.send(FromBroker::Down { clean }).await;
        }
        End::Failed(error) => {
            // A client that is still in its script ignores the signal. If it had to be
            // killed, its routes and DNS can be left, which matters more than the reason.
            let clean = host.stop(&mut child, false).await;
            fail(&reports, if clean { &error } else { &VpnError::Cleanup }).await;
        }
    }
}

/// From the reported address to the end of the tunnel.
async fn up(
    child: &mut Child,
    host: &impl Host,
    info: TunnelInfo,
    commands: &mut mpsc::Receiver<ToBroker>,
    lines: &mut mpsc::Receiver<Line>,
    reports: &mpsc::Sender<FromBroker>,
) -> End {
    let assigned = async {
        for _ in 0..50 {
            if info
                .address
                .or(info.address6)
                .is_some_and(|ip| host.local(ip))
            {
                return true;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        false
    };
    tokio::select! {
        biased;
        keep = stop_command(commands) => return End::Stop(keep),
        _ = child.wait() => return End::Exited,
        assigned = assigned => if !assigned {
            return End::Failed(VpnError::Configuration);
        },
    }
    let _ = reports.send(FromBroker::Up(info)).await;
    let (mut open, mut waiting) = (true, false);
    loop {
        let report = tokio::select! {
            biased;
            keep = stop_command(commands) => return End::Stop(keep),
            _ = child.wait() => return End::Exited,
            line = lines.recv(), if open => match line {
                Some(Line::Waiting) if !waiting => {
                    waiting = true;
                    FromBroker::Interrupted
                }
                Some(Line::Back) if waiting => {
                    waiting = false;
                    FromBroker::Resumed
                }
                Some(_) => continue,
                None => {
                    open = false;
                    continue;
                }
            },
        };
        let _ = reports.send(report).await;
    }
}
