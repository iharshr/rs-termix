//! The OpenConnect family: AnyConnect, GlobalProtect, Pulse, NC, Fortinet, F5 and Array.
#[allow(dead_code)] // scaffold: removed by vpn-openconnect
mod form;
#[cfg(any(windows, target_os = "macos", test))]
#[allow(dead_code)] // scaffold: removed by vpn-openconnect
pub(super) mod helper;
pub(super) mod login;
#[allow(dead_code)] // scaffold: removed by vpn-openconnect
mod trust;

use super::{Attempt, Tunnel, VpnBackend, VpnError};

pub(super) struct OpenConnect;
impl VpnBackend for OpenConnect {
    // scaffold: body by vpn-openconnect
    async fn connect(&self, _attempt: Attempt) -> Result<Box<dyn Tunnel>, VpnError> {
        Err(VpnError::missing())
    }
}
