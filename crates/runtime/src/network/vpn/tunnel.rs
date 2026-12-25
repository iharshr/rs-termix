//! Tunnels on Windows and macOS: one client process per connection, started by a small
//! privileged broker. A private channel with checked peers owns it. Closing either end of
//! the channel stops the client.
#[cfg(test)]
use super::{Command, Duration, timeout};
#[cfg(any(windows, target_os = "macos"))]
use super::{VpnError, platform};
use anyhow::Result;
#[cfg(any(windows, target_os = "macos"))]
use anyhow::ensure;
#[cfg(any(windows, target_os = "macos"))]
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};

mod broker;
mod client;
mod openconnect;
pub(super) mod protocol;

#[cfg(any(windows, target_os = "macos"))]
pub(super) use client::available;
#[cfg(any(windows, target_os = "macos"))]
pub(super) use openconnect::Host;

/// One connection of a verified client.
#[cfg(any(windows, target_os = "macos"))]
pub(super) async fn serve_channel(
    channel: impl AsyncRead + AsyncWrite,
    shutdown: impl Future<Output = ()>,
) -> Result<()> {
    use protocol::ToBroker;
    broker::serve(channel, shutdown, async |request, commands, reports| {
        if let ToBroker::OpenVpn { .. } = request {
            if platform::openvpn().is_none() {
                let code = VpnError::missing().code().into();
                let _ = reports.send(protocol::FromBroker::Failed { code }).await;
                return;
            }
            super::openvpn::helper::run(request, commands, reports).await;
        } else {
            openconnect::run(request, commands, reports).await;
        }
    })
    .await
}

/// The elevated helper of a portable copy, for one connection.
#[cfg(any(windows, target_os = "macos"))]
pub(crate) async fn tunnel_helper(id: &str) -> Result<()> {
    ensure!(!platform::installed(), "Use the installed VPN service.");
    serve_channel(platform::accept(id).await?, std::future::pending()).await
}

#[cfg(any(windows, target_os = "macos"))]
pub(super) async fn probe() -> Result<()> {
    ensure!(
        platform::installed(),
        "Setup check requires the installed application."
    );
    let mut channel = platform::channel().await?;
    channel.write_u32(broker::PROBE).await?;
    channel.flush().await?;
    match channel.read_u8().await? {
        broker::READY => Ok(()),
        6 => anyhow::bail!("VPN service rejected client"),
        _ => anyhow::bail!("VPN service check failed."),
    }
}

#[cfg(test)]
mod tests;
