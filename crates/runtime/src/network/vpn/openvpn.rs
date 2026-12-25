//! OpenVPN: import, settings and the connection on each platform.
#[cfg(any(windows, target_os = "macos", test))]
#[allow(dead_code)] // scaffold: removed by vpn-openvpn
pub(super) mod helper;
#[allow(dead_code)] // scaffold: removed by vpn-openvpn
pub(crate) mod import;
#[cfg(target_os = "linux")]
mod linux;
#[allow(dead_code)] // scaffold: removed by vpn-openvpn
pub(super) mod options;

use super::{Attempt, Tunnel, VpnBackend, VpnError};

#[cfg(target_os = "linux")]
pub(super) use options::IpOptions;

pub(super) struct OpenVpn;
impl VpnBackend for OpenVpn {
    async fn connect(&self, attempt: Attempt) -> Result<Box<dyn Tunnel>, VpnError> {
        #[cfg(target_os = "linux")]
        return linux::connect(attempt).await;
        // scaffold: body by vpn-openvpn
        #[cfg(not(target_os = "linux"))]
        {
            drop(attempt);
            Err(VpnError::missing())
        }
    }
}
