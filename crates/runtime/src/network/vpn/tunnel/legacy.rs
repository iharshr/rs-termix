//! Runs a tunnel for the old password sign-in in `openconnect::login`. Shared by `nm.rs` and
//! `tunnel.rs`, and removed together with that file.
use super::super::{
    CLEANUP, Login, Outcome, Session, Status, Tunnel, TunnelEvent, VpnError, login, oneshot,
    vault::Secret, watch,
};
use std::borrow::Cow;
use zeroize::Zeroizing;

pub(in crate::network::vpn) fn session(raw: &[u8]) -> Option<Session> {
    let fields = login::secrets(raw)?;
    let field = |name: &str| fields.get(name).map(|v| Zeroizing::new((*v).to_owned()));
    Some(Session {
        cookie: field("cookie")?,
        connect_url: field("gateway")?,
        fingerprint: field("gwcert")?,
        resolve: field("resolve"),
    })
}

fn text(error: &VpnError) -> &'static str {
    match error.message() {
        Cow::Borrowed(text) => text,
        Cow::Owned(_) => "The VPN failed unexpectedly.",
    }
}

/// If `start` is given up or fails, what is left of it holds the supervisor's stage until it
/// is gone. So this may return before that.
pub(in crate::network::vpn) async fn run(
    start: impl Future<Output = Result<Box<dyn Tunnel>, VpnError>>,
    login: Login,
    saved: Secret,
    status: &watch::Sender<Status>,
    mut cancel: oneshot::Receiver<()>,
) -> Outcome {
    let mut tunnel = tokio::select! {
        biased;
        _ = &mut cancel => return Ok(()),
        result = start => result.map_err(|e| text(&e))?,
    };
    // None: the user disconnects.
    let lost = {
        // It can wait for the user to unlock the keyring, which must not hold up anything. The
        // supervisor saves too, but only after `Running`, so the two never write at once.
        let mut saving = std::pin::pin!(login::activated(status, login, saved));
        let mut done = false;
        loop {
            tokio::select! {
                biased;
                _ = &mut cancel => break None,
                event = tunnel.next() => if let TunnelEvent::Lost(error) = event {
                    break Some(error);
                },
                () = &mut saving, if !done => done = true,
            }
        }
    };
    // Also after a loss: only this tells whether routes and DNS are restored.
    if tunnel.stop(lost.is_some()).await.is_err() {
        return Err(CLEANUP);
    }
    match lost {
        // Stopped by the user, here or outside rs-termix.
        None | Some(VpnError::Cancelled) => Ok(()),
        Some(error) => Err(text(&error)),
    }
}
