//! The privileged side of one connection. It trusts nothing it receives, reports only codes
//! and stops the client when the channel ends for any reason.
use super::{
    super::{Duration, VpnError, timeout},
    protocol::{FromBroker, ToBroker, body, read, write},
};
use anyhow::{Result, bail};
use tokio::{
    io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt},
    sync::{Notify, mpsc},
};

/// A reserved length outside the valid range: no credentials and no tunnel.
pub(super) const PROBE: u32 = u32::MAX - 1;
pub(super) const READY: u8 = 5;
const REQUEST: Duration = Duration::from_secs(10);
/// For a peer that does not read. The client must not wait for it.
const REPORT: Duration = Duration::from_secs(5);

/// `run` drives the client. The end of its commands means stop, and its last report is
/// `Failed` or `Down`. `shutdown` ends when the service itself has to stop.
pub(super) async fn serve(
    channel: impl AsyncRead + AsyncWrite,
    shutdown: impl Future<Output = ()>,
    run: impl AsyncFnOnce(ToBroker, mpsc::Receiver<ToBroker>, mpsc::Sender<FromBroker>),
) -> Result<()> {
    let (mut input, mut output) = tokio::io::split(channel);
    let request = async {
        let length = input.read_u32().await?;
        if length == PROBE {
            output.write_u8(READY).await?;
            output.flush().await?;
            return Ok(None);
        }
        body::<ToBroker>(&mut input, length).await.map(Some)
    };
    let request = match timeout(REQUEST, request).await {
        Ok(Ok(None)) => return Ok(()),
        Ok(Ok(Some(request @ (ToBroker::OpenConnect { .. } | ToBroker::OpenVpn { .. }))))
            if request.valid() =>
        {
            request
        }
        _ => {
            let code = VpnError::Internal.code().into();
            let _ = timeout(REPORT, write(&mut output, &FromBroker::Failed { code })).await;
            bail!("Invalid VPN request");
        }
    };

    let (commands, inbox) = mpsc::channel(4);
    let (reports, mut outbox) = mpsc::channel(32);
    let unread = Notify::new();
    let listen = async {
        let commands = commands;
        let forward = async {
            // Anything but these two, such as a second request, ends the connection.
            while let Ok(command @ (ToBroker::Answer { .. } | ToBroker::Stop { .. })) =
                read::<ToBroker>(&mut input).await
            {
                if !command.valid() || commands.send(command).await.is_err() {
                    break;
                }
            }
        };
        tokio::select! {
            () = forward => (),
            () = shutdown => (),
            () = unread.notified() => (),
        }
        drop(commands);
        std::future::pending::<()>().await;
    };
    let tell = async {
        let mut open = true;
        while let Some(report) = outbox.recv().await {
            if open
                && !matches!(
                    timeout(REPORT, write(&mut output, &report)).await,
                    Ok(Ok(()))
                )
            {
                open = false;
                unread.notify_one();
            }
        }
    };
    tokio::select! {
        () = listen => (),
        _ = async { tokio::join!(run(request, inbox, reports), tell) } => (),
    }
    let _ = timeout(REPORT, output.shutdown()).await;
    Ok(())
}
