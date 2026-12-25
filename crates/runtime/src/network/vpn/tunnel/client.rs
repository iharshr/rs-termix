//! The unprivileged side of the broker protocol: what `nm::activate` is on Linux.
#[cfg(any(windows, target_os = "macos", test))]
use super::super::{Asker, Need};
#[cfg(any(windows, target_os = "macos"))]
use super::super::{Interaction, platform, status::setup};
use super::{
    super::{
        BoxFuture, Duration, Session, Stage, StageSender, Tunnel, TunnelEvent, TunnelInfo,
        VpnError, timeout,
    },
    protocol::{FromBroker, ToBroker, read, write},
};
#[cfg(any(windows, target_os = "macos", test))]
use crate::ssh::{Answer, PromptKind};
use tokio::{
    io::{AsyncRead, AsyncWrite, WriteHalf},
    sync::mpsc,
    task::JoinHandle,
    time::Instant,
};
use zeroize::Zeroizing;

const SEND: Duration = Duration::from_secs(5);
/// Without any message from the broker. Both clients have shorter limits of their own.
const QUIET: Duration = Duration::from_secs(150);
/// The broker waits up to 10 s for a client that is still configuring, and up to 15 s for
/// its end.
const STOP: Duration = Duration::from_secs(35);

pub(super) trait Channel: AsyncRead + AsyncWrite + Send + Unpin + 'static {}
impl<T: AsyncRead + AsyncWrite + Send + Unpin + 'static> Channel for T {}

/// Puts one question of the server to the user. The flag: show what is typed.
pub(super) type Question =
    Box<dyn Fn(String, bool) -> BoxFuture<'static, Result<Zeroizing<String>, VpnError>> + Send>;
/// Waits until the broker itself has ended.
pub(super) type Ended = fn() -> BoxFuture<'static, Result<(), VpnError>>;

/// Dropping it closes the channel, which stops the client.
struct Link {
    output: WriteHalf<Box<dyn Channel>>,
    /// Ends when the channel does.
    reports: mpsc::Receiver<FromBroker>,
    reader: JoinHandle<()>,
}
impl Drop for Link {
    fn drop(&mut self) {
        // The other half of the channel is in there.
        self.reader.abort();
    }
}
impl Link {
    fn new(channel: Box<dyn Channel>) -> Self {
        let (mut input, output) = tokio::io::split(channel);
        let (send, reports) = mpsc::channel(32);
        let reader = tokio::spawn(async move {
            while let Ok(report) = read(&mut input).await {
                if send.send(report).await.is_err() {
                    break;
                }
            }
        });
        Self {
            output,
            reports,
            reader,
        }
    }
    async fn send(&mut self, message: &ToBroker) -> bool {
        matches!(
            timeout(SEND, write(&mut self.output, message)).await,
            Ok(Ok(()))
        )
    }
    /// Stop the client and wait for the end of the channel. The last message says whether
    /// the client ended cleanly. None: there was no last message.
    async fn stop(&mut self, keep_session: bool) -> Option<bool> {
        self.send(&ToBroker::Stop { keep_session }).await;
        let last = async {
            let mut clean = None;
            while let Some(report) = self.reports.recv().await {
                match report {
                    FromBroker::Down { clean: ok } => clean = Some(ok),
                    FromBroker::Failed { code } => {
                        clean = Some(VpnError::from_code(&code) != VpnError::Cleanup);
                    }
                    _ => (),
                }
            }
            clean
        };
        timeout(STOP, last).await.ok().flatten()
    }
}

/// A client that still starts. Dropping it stops the client. The supervisor waits for the
/// clone of its stage.
struct Starting {
    link: Option<Link>,
    ended: Ended,
    stage: StageSender,
}
impl Starting {
    fn link(&mut self) -> &mut Link {
        self.link.as_mut().expect("taken only at the end")
    }
}
impl Drop for Starting {
    fn drop(&mut self) {
        let Some(mut link) = self.link.take() else {
            return;
        };
        let Ok(runtime) = tokio::runtime::Handle::try_current() else {
            return;
        };
        let (ended, stage) = (self.ended, self.stage.clone());
        runtime.spawn(async move {
            let clean = link.stop(false).await;
            if clean != Some(true) || ended().await.is_err() {
                stage.send_replace(Stage::Failed);
            }
        });
    }
}

pub(super) async fn start_on(
    channel: Box<dyn Channel>,
    request: ToBroker,
    question: Question,
    stage: &StageSender,
    ended: Ended,
) -> Result<BrokerTunnel, VpnError> {
    let session = match &request {
        ToBroker::OpenConnect {
            cookie,
            connect_url,
            fingerprint,
            resolve,
            ..
        } => Some(Session {
            cookie: cookie.clone(),
            connect_url: connect_url.clone(),
            fingerprint: fingerprint.clone(),
            resolve: resolve.clone(),
        }),
        _ => None,
    };
    let mut link = Link::new(channel);
    if !link.send(&request).await {
        return Err(VpnError::Activation);
    }
    drop(request);
    let mut starting = Starting {
        link: Some(link),
        ended,
        stage: stage.clone(),
    };
    let mut asking: Option<BoxFuture<'static, _>> = None;
    let mut deadline = Instant::now() + QUIET;
    loop {
        let report = tokio::select! {
            biased;
            report = starting.link().reports.recv() => report.ok_or(VpnError::Activation)?,
            answer = async { asking.as_mut().expect("checked").await }, if asking.is_some() => {
                asking = None;
                deadline = Instant::now() + QUIET;
                let answer = ToBroker::Answer { value: answer? };
                if !starting.link().send(&answer).await {
                    return Err(VpnError::Activation);
                }
                continue;
            }
            // Paused while the user is asked.
            () = tokio::time::sleep_until(deadline), if asking.is_none() => {
                return Err(VpnError::Timeout);
            }
        };
        deadline = Instant::now() + QUIET;
        match report {
            FromBroker::Stage(
                next @ (Stage::Resolving | Stage::SigningIn | Stage::Configuring),
            ) => {
                stage.send_replace(next);
            }
            FromBroker::Challenge { text, echo } => {
                // A newer question replaces an older one.
                asking = Some(question(crate::ssh::plain(&text), echo));
            }
            FromBroker::Up(info) => {
                return Ok(BrokerTunnel {
                    link: starting.link.take().expect("taken only here"),
                    info,
                    traffic: None,
                    session,
                    ended,
                    over: false,
                    unclean: false,
                });
            }
            // The broker has ended the client.
            FromBroker::Failed { code } => {
                starting.link = None;
                return Err(VpnError::from_code(&code));
            }
            FromBroker::Down { clean } => {
                starting.link = None;
                return Err(if clean {
                    VpnError::Activation
                } else {
                    VpnError::Cleanup
                });
            }
            FromBroker::Stage(_)
            | FromBroker::Info(_)
            | FromBroker::Traffic { .. }
            | FromBroker::Interrupted
            | FromBroker::Resumed => (),
        }
    }
}

pub(super) struct BrokerTunnel {
    link: Link,
    info: TunnelInfo,
    traffic: Option<(u64, u64)>,
    session: Option<Session>,
    ended: Ended,
    /// The end was reported.
    over: bool,
    /// `next` already read that the client did not end cleanly, or lost the broker without
    /// a last message.
    unclean: bool,
}
impl BrokerTunnel {
    fn event(&mut self, report: Option<FromBroker>) -> Option<TunnelEvent> {
        let error = match report {
            Some(FromBroker::Info(info)) => {
                self.info = info.clone();
                return Some(TunnelEvent::Info(info));
            }
            Some(FromBroker::Traffic { r#in, out }) => {
                self.traffic = Some((r#in, out));
                return None;
            }
            Some(FromBroker::Interrupted) => return Some(TunnelEvent::Interrupted),
            Some(FromBroker::Resumed) => return Some(TunnelEvent::Resumed),
            Some(FromBroker::Stage(_) | FromBroker::Up(_)) => return None,
            // The client signs in again by itself and would need a new code.
            Some(FromBroker::Challenge { .. }) => VpnError::from_code("needs-sign-in"),
            Some(FromBroker::Failed { code }) => VpnError::from_code(&code),
            Some(FromBroker::Down { clean: false }) => VpnError::Cleanup,
            Some(FromBroker::Down { clean: true }) => VpnError::Lost,
            None => {
                self.unclean = true;
                VpnError::Lost
            }
        };
        self.over = true;
        self.unclean |= error == VpnError::Cleanup;
        Some(TunnelEvent::Lost(error))
    }
}
impl Tunnel for BrokerTunnel {
    fn info(&self) -> TunnelInfo {
        self.info.clone()
    }
    fn next(&mut self) -> BoxFuture<'_, TunnelEvent> {
        Box::pin(async {
            if self.over {
                std::future::pending::<()>().await;
            }
            loop {
                let report = self.link.reports.recv().await;
                if let Some(event) = self.event(report) {
                    return event;
                }
            }
        })
    }
    fn traffic(&self) -> Option<(u64, u64)> {
        self.traffic
    }
    fn stop(mut self: Box<Self>, keep_session: bool) -> BoxFuture<'static, Result<(), VpnError>> {
        Box::pin(async move {
            // Also after a reported end: the last message says whether it was clean.
            let clean = self.link.stop(keep_session).await;
            let ended = (self.ended)().await;
            match clean {
                Some(true) => ended,
                // Its last message was already read by `next`.
                None if self.over && !self.unclean => ended,
                _ => Err(VpnError::Cleanup),
            }
        })
    }
    fn session(&self) -> Option<Session> {
        self.session.clone()
    }
}

/// Whether the broker can start this kind of VPN here.
#[cfg(any(windows, target_os = "macos"))]
pub(in crate::network::vpn) fn available(openvpn: bool) -> Result<(), VpnError> {
    let missing = |text| Err(VpnError::ClientMissing(text));
    if platform::installed() {
        #[cfg(windows)]
        if !platform::check_service() {
            return missing(setup::DAMAGED);
        }
        let complete = if openvpn {
            platform::openvpn().is_some()
        } else {
            platform::executable().is_some()
        };
        return if complete {
            Ok(())
        } else {
            missing(setup::DAMAGED)
        };
    }
    if openvpn || platform::executable().is_none() {
        return missing(setup::NOT_INSTALLED);
    }
    // Another program could replace this one and become administrator.
    if !platform::protected_copy() {
        return missing(setup::PORTABLE_UNSAFE);
    }
    Ok(())
}

#[cfg(any(windows, target_os = "macos"))]
pub(super) async fn open(
    request: ToBroker,
    silent: bool,
    question: Question,
    stage: &StageSender,
) -> Result<Box<dyn Tunnel>, VpnError> {
    available(matches!(request, ToBroker::OpenVpn { .. }))?;
    let installed = platform::installed();
    if !installed {
        if silent {
            return Err(VpnError::ApprovalNeeded);
        }
        stage.send_replace(Stage::Approval);
    }
    let opened = timeout(Duration::from_secs(125), platform::channel()).await;
    let channel = match opened {
        Ok(Ok(channel)) => channel,
        Ok(Err(error)) => {
            return Err(match error.downcast_ref::<VpnError>() {
                Some(error) => error.clone(),
                None if installed => VpnError::ClientMissing(setup::DAMAGED),
                None => VpnError::Cancelled,
            });
        }
        Err(_) if installed => return Err(VpnError::Activation),
        Err(_) => return Err(VpnError::PromptTimeout),
    };
    stage.send_replace(Stage::Configuring);
    let tunnel = start_on(Box::new(channel), request, question, stage, platform::ended).await?;
    Ok(Box::new(tunnel))
}

/// The answer to a question of the client. The broker accepts no empty one and no line end,
/// so such an answer is asked for again.
#[cfg(any(windows, target_os = "macos", test))]
pub(super) async fn one_line(ask: &Asker, kind: PromptKind) -> Result<Zeroizing<String>, VpnError> {
    loop {
        let Answer::Fields { mut values } = ask.ask(Need::Code, kind.clone()).await? else {
            return Err(VpnError::Internal);
        };
        if values.len() != 1 {
            return Err(VpnError::Internal);
        }
        let value = values.remove(0).0;
        if !value.is_empty() && !value.chars().any(char::is_control) {
            return Ok(value);
        }
    }
}

/// Start a client through the broker. Dropping the future stops it again.
#[cfg(any(windows, target_os = "macos"))]
pub(in crate::network::vpn) async fn start(
    request: ToBroker,
    ask: Asker,
    stage: &StageSender,
) -> Result<Box<dyn Tunnel>, VpnError> {
    use crate::ssh::Field;
    let silent = ask.interaction == Interaction::Silent;
    let question: Question = Box::new(move |text, echo| {
        let ask = ask.clone();
        Box::pin(async move {
            let kind = PromptKind::Interactive {
                title: "The server asks:".into(),
                instructions: text,
                fields: vec![Field {
                    label: "Answer".into(),
                    echo,
                }],
            };
            one_line(&ask, kind).await
        })
    });
    open(request, silent, question, stage).await
}
