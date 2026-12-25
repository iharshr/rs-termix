//! OpenVPN through NetworkManager's plugin.
//! scaffold: body by vpn-openvpn.
use super::{Attempt, Tunnel, VpnError};

pub(super) async fn connect(_attempt: Attempt) -> Result<Box<dyn Tunnel>, VpnError> {
    Err(VpnError::missing())
}
