//! The OpenConnect family: AnyConnect, GlobalProtect, Pulse, NC, Fortinet, F5 and Array.
mod form;
pub(super) mod helper;
mod login;
mod trust;

use super::{Attempt, Tunnel, VpnBackend, VpnError};

/// One type of server, for a list in which nothing is selected at first.
#[derive(Clone, Copy, serde::Serialize)]
#[cfg_attr(not(any(feature = "desktop", test)), allow(dead_code))] // The desktop form's list.
pub(crate) struct Protocol {
    /// `spec.protocol`
    pub id: &'static str,
    pub name: &'static str,
    /// The app that people know it by.
    pub app: &'static str,
}
#[cfg_attr(not(any(feature = "desktop", test)), allow(dead_code))]
pub(crate) const PROTOCOLS: [Protocol; 7] = {
    const fn row(id: &'static str, name: &'static str, app: &'static str) -> Protocol {
        Protocol { id, name, app }
    }
    [
        row("anyconnect", "AnyConnect", "Cisco Secure Client, ocserv"),
        row("gp", "GlobalProtect", "Palo Alto GlobalProtect"),
        row("pulse", "Pulse", "Pulse or Ivanti Secure"),
        row("nc", "NC", "Juniper Network Connect"),
        row("fortinet", "Fortinet", "FortiClient"),
        row("f5", "F5", "BIG-IP Edge Client"),
        row("array", "Array", "Array Networks"),
    ]
};

pub(super) struct OpenConnect;
impl VpnBackend for OpenConnect {
    async fn connect(&self, attempt: Attempt) -> Result<Box<dyn Tunnel>, VpnError> {
        login::Client::default().connect(attempt).await
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn every_protocol_is_listed_once() {
        let ids: std::collections::BTreeSet<_> = super::PROTOCOLS.iter().map(|p| p.id).collect();
        assert_eq!(ids.len(), super::PROTOCOLS.len());
        assert!(ids.iter().all(|id| rs_termix_core::valid_vpn_protocol(id)));
        assert!(!rs_termix_core::valid_vpn_protocol("h3c"));
    }
}
