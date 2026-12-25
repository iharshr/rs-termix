//! The broker's side of OpenConnect on Windows and macOS. It runs with administrator rights and
//! trusts nothing it receives.
//! scaffold: body by vpn-openconnect.
use super::super::{
    VpnError, mpsc,
    tunnel::protocol::{FromBroker, ToBroker},
};

/// Run one client until it ends. `request` is `ToBroker::OpenConnect`. `commands` brings
/// `Answer` and `Stop`; its end means `Stop`. The last report is `Failed` or `Down`.
pub(in crate::network::vpn) async fn run(
    _request: ToBroker,
    _commands: mpsc::Receiver<ToBroker>,
    reports: mpsc::Sender<FromBroker>,
) {
    let code = VpnError::missing().code().into();
    let _ = reports.send(FromBroker::Failed { code }).await;
}
