//! What every front end shows about the VPN: one status, and errors with a stable code,
//! a fixed message and no secret.
use serde::{Deserialize, Serialize};
use std::{borrow::Cow, fmt};

/// `Deserialize` is for the broker protocol.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub(crate) enum Stage {
    Off,
    Resolving,
    SigningIn,
    Approval,
    Configuring,
    Connected,
    Reconnecting,
    Disconnecting,
    NeedsSignIn,
    Failed,
}

/// What the computer's routes really send through the tunnel, whatever the profile asks for.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "kebab-case")]
#[cfg_attr(not(target_os = "linux"), allow(dead_code))] // Only NetworkManager's tunnels tell.
pub(crate) enum Routing {
    /// IPv4 and IPv6.
    All,
    AllIpv4,
    VpnOnly,
}

/// Fields without a value are left out of the JSON.
#[derive(Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct VpnStatus {
    pub id: String,
    pub name: String,
    pub stage: Stage,
    /// Connected since, Unix ms. Survives a short interruption, not a reconnect.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub since: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub address: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub server: Option<String>,
    /// Only while connected, and only where it can be read.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub routing: Option<Routing>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub bytes_in: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub bytes_out: Option<u64>,
    pub attempt: u32,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub retry_in_ms: Option<u64>,
    /// A question is open.
    pub asking: bool,
    /// The last error, kept while reconnecting.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<ErrorView>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub notice: Option<Cow<'static, str>>,
}
impl VpnStatus {
    /// Nothing runs and nothing happened.
    pub(crate) fn off(id: &str, name: &str) -> Self {
        Self {
            id: id.into(),
            name: name.into(),
            stage: Stage::Off,
            since: None,
            address: None,
            server: None,
            routing: None,
            bytes_in: None,
            bytes_out: None,
            attempt: 0,
            retry_in_ms: None,
            asking: false,
            error: None,
            notice: None,
        }
    }
    /// It runs, or is about to start or stop.
    pub(crate) fn active(&self) -> bool {
        !matches!(self.stage, Stage::Off | Stage::NeedsSignIn | Stage::Failed)
    }
}
#[derive(Clone, PartialEq, Eq, Serialize)]
pub(crate) struct ErrorView {
    pub code: &'static str,
    pub message: String,
}
impl From<&VpnError> for ErrorView {
    fn from(error: &VpnError) -> Self {
        Self {
            code: error.code(),
            message: error.message().into_owned(),
        }
    }
}

/// What a silent attempt would have had to ask for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Need {
    Username,
    Password,
    Passphrase,
    /// A one-time code, or any other question of the server.
    Code,
    /// A group or gateway.
    Choice,
    Certificate,
    ChangedCertificate,
}

#[derive(Clone, PartialEq, Eq)]
pub(crate) enum VpnError {
    Cancelled,
    PromptTimeout,
    /// Its code tells a certificate from a sign-in.
    NeedsSignIn(Need),
    ApprovalNeeded,
    Rejected,
    PassphraseWrong,
    CertificateRefused,
    CertificateChanged,
    CertificateNeeded,
    SsoUnsupported,
    ChallengeUnsupported,
    /// The server's text, already through `prompt::plain`. Shown, never logged.
    PromptUnknown(String),
    Dns,
    Refused,
    Unreachable,
    Timeout,
    Tls,
    Lost,
    Activation,
    PluginOutdated,
    Configuration,
    Permission,
    /// One of the texts in [`setup`].
    ClientMissing(&'static str),
    MaterialMissing,
    KeyLocked,
    KeyAccess,
    ProfileChanged,
    Cleanup,
    Internal,
}

/// What to do before a VPN can work here.
pub(crate) mod setup {
    pub(crate) const DISABLED: &str =
        "VPN is off for this server. Start it with serve --enable-vpn.";
    pub(crate) const NO_NETWORK_MANAGER: &str =
        "VPN needs NetworkManager, which is not running on this computer.";
    #[cfg_attr(not(target_os = "linux"), allow(dead_code))] // NetworkManager's.
    pub(crate) const NO_OPENVPN_PLUGIN: &str = "Install the NetworkManager plugin for OpenVPN (network-manager-openvpn or NetworkManager-openvpn).";
    #[cfg_attr(not(target_os = "linux"), allow(dead_code))] // NetworkManager's.
    pub(crate) const NO_OPENCONNECT_PLUGIN: &str = "Install the NetworkManager plugin for OpenConnect (network-manager-openconnect or NetworkManager-openconnect).";
    #[cfg_attr(not(target_os = "linux"), allow(dead_code))] // Elsewhere it is part of ours.
    pub(crate) const NO_OPENCONNECT: &str =
        "Install OpenConnect (package openconnect), version 9 or newer.";
    pub(crate) const NOT_INSTALLED: &str =
        "VPN on this system needs the rs-termix installer, which is not released yet.";
    #[cfg_attr(target_os = "linux", allow(dead_code))] // Only Windows and macOS.
    pub(crate) const PORTABLE_UNSAFE: &str = "To use this VPN, first move rs-termix to a folder that only administrators can change, such as Program Files or /usr/local/bin.";
    #[cfg_attr(not(feature = "desktop"), allow(dead_code))] // Linux reaches it only for tests.
    pub(crate) const DAMAGED: &str =
        "The VPN component is damaged. Repair the rs-termix installation.";
}

impl VpnError {
    /// `client-missing` where no more precise text of [`setup`] applies.
    #[cfg_attr(target_os = "linux", allow(dead_code))] // Linux names what is missing.
    pub(crate) fn missing() -> Self {
        Self::ClientMissing(if cfg!(target_os = "linux") {
            setup::NO_NETWORK_MANAGER
        } else {
            setup::NOT_INSTALLED
        })
    }

    pub(crate) fn code(&self) -> &'static str {
        match self {
            Self::Cancelled => "cancelled",
            Self::PromptTimeout => "prompt-timeout",
            Self::NeedsSignIn(Need::Certificate) => "certificate-unknown",
            Self::NeedsSignIn(Need::ChangedCertificate) | Self::CertificateChanged => {
                "certificate-changed"
            }
            Self::NeedsSignIn(_) => "needs-sign-in",
            Self::ApprovalNeeded => "approval-needed",
            Self::Rejected => "rejected",
            Self::PassphraseWrong => "passphrase-wrong",
            Self::CertificateRefused => "certificate-refused",
            Self::CertificateNeeded => "certificate-needed",
            Self::SsoUnsupported => "sso-unsupported",
            Self::ChallengeUnsupported => "challenge-unsupported",
            Self::PromptUnknown(_) => "prompt-unknown",
            Self::Dns => "dns",
            Self::Refused => "refused",
            Self::Unreachable => "unreachable",
            Self::Timeout => "timeout",
            Self::Tls => "tls",
            Self::Lost => "lost",
            Self::Activation => "activation",
            Self::PluginOutdated => "plugin-outdated",
            Self::Configuration => "configuration",
            Self::Permission => "permission",
            Self::ClientMissing(_) => "client-missing",
            Self::MaterialMissing => "material-missing",
            Self::KeyLocked => "key-locked",
            Self::KeyAccess => "key-access",
            Self::ProfileChanged => "profile-changed",
            Self::Cleanup => "cleanup",
            Self::Internal => "internal",
        }
    }

    /// The reverse of `code`, for what the broker reports. Anything else is `Internal`.
    #[cfg_attr(not(feature = "desktop"), allow(dead_code))] // The broker's, and the window's tests.
    pub(crate) fn from_code(code: &str) -> Self {
        match code {
            "cancelled" => Self::Cancelled,
            "prompt-timeout" => Self::PromptTimeout,
            "needs-sign-in" => Self::NeedsSignIn(Need::Code),
            "certificate-unknown" => Self::NeedsSignIn(Need::Certificate),
            "approval-needed" => Self::ApprovalNeeded,
            "rejected" => Self::Rejected,
            "passphrase-wrong" => Self::PassphraseWrong,
            "certificate-refused" => Self::CertificateRefused,
            "certificate-changed" => Self::CertificateChanged,
            "certificate-needed" => Self::CertificateNeeded,
            "sso-unsupported" => Self::SsoUnsupported,
            "challenge-unsupported" => Self::ChallengeUnsupported,
            "prompt-unknown" => Self::PromptUnknown(String::new()),
            "dns" => Self::Dns,
            "refused" => Self::Refused,
            "unreachable" => Self::Unreachable,
            "timeout" => Self::Timeout,
            "tls" => Self::Tls,
            "lost" => Self::Lost,
            "activation" => Self::Activation,
            "plugin-outdated" => Self::PluginOutdated,
            "configuration" => Self::Configuration,
            "permission" => Self::Permission,
            "client-missing" => Self::ClientMissing(setup::DAMAGED),
            "material-missing" => Self::MaterialMissing,
            "key-locked" => Self::KeyLocked,
            "key-access" => Self::KeyAccess,
            "profile-changed" => Self::ProfileChanged,
            "cleanup" => Self::Cleanup,
            _ => Self::Internal,
        }
    }

    /// Whether an automatic reconnect tries again.
    pub(crate) fn retryable(&self) -> bool {
        matches!(
            self,
            Self::Dns | Self::Refused | Self::Unreachable | Self::Timeout | Self::Lost
        )
    }

    pub(crate) fn message(&self) -> Cow<'static, str> {
        let text = match self {
            Self::PromptUnknown(asked) => {
                let asked: String = asked.chars().take(200).collect();
                return format!(
                    "The VPN server asked something rs-termix does not understand: \"{asked}\". Use your provider's app."
                )
                .into();
            }
            Self::Cancelled => "Connection cancelled.",
            Self::PromptTimeout => "No answer was given in time.",
            Self::NeedsSignIn(Need::Certificate) => {
                "This VPN's certificate has to be checked before connecting."
            }
            Self::NeedsSignIn(Need::ChangedCertificate) | Self::CertificateChanged => {
                "WARNING: this VPN server's certificate has changed. Check the new fingerprint with your administrator before you trust it."
            }
            Self::NeedsSignIn(_) => "This VPN needs a password or code.",
            Self::ApprovalNeeded => "Your system wants to ask you before this VPN starts.",
            Self::Rejected => "The VPN rejected the sign-in. Check the username and password.",
            Self::PassphraseWrong => "The passphrase does not unlock this private key.",
            Self::CertificateRefused => "The VPN server's certificate was not accepted.",
            Self::CertificateNeeded => "This VPN needs a client certificate.",
            Self::SsoUnsupported => {
                "This VPN signs in through a web browser, which rs-termix does not support yet. Use your provider's app."
            }
            Self::ChallengeUnsupported => {
                "This VPN asks for a code in a way your system's OpenVPN plugin does not support. It needs NetworkManager-openvpn 1.12 or newer."
            }
            Self::Dns => {
                "The server name could not be found. Check the address and your internet connection."
            }
            Self::Refused => "The server refused the connection. Check the address and port.",
            Self::Unreachable => "The server cannot be reached. Check your internet connection.",
            Self::Timeout => {
                "The server did not answer in time. Check the address and port. If they are right, its certificate or encryption settings may not match this profile."
            }
            Self::Tls => {
                "A secure connection to the server could not be set up. Its certificate or encryption settings do not match this profile."
            }
            Self::Lost => "The VPN connection was lost.",
            Self::Activation => "Your system could not start the VPN.",
            Self::PluginOutdated => {
                "The installed NetworkManager plugin does not support a setting in this profile. Update NetworkManager-openvpn."
            }
            Self::Configuration => "The server's network settings could not be applied.",
            Self::Permission => {
                "Your system did not allow the VPN. Ask your administrator to allow NetworkManager connections for your account."
            }
            Self::ClientMissing(text) => text,
            Self::MaterialMissing => "The certificate or key for this VPN is not on this device.",
            Self::KeyLocked => {
                "The stored key cannot be read on this device. Import the file again."
            }
            Self::KeyAccess => {
                "Your system's security policy does not let the VPN read its key files."
            }
            Self::ProfileChanged => "This VPN was changed. Review it before connecting.",
            Self::Cleanup => {
                "The VPN may not be fully disconnected. If your internet does not work, restart the computer."
            }
            Self::Internal => "The VPN failed unexpectedly.",
        };
        text.into()
    }
}
/// Only the code: the text of `PromptUnknown` came from the server.
impl fmt::Debug for VpnError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "VpnError({})", self.code())
    }
}
impl fmt::Display for VpnError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.message())
    }
}
impl std::error::Error for VpnError {}

#[cfg(test)]
mod tests {
    use super::*;

    /// Every code of the contract, and whether it is tried again automatically.
    const CODES: [(&str, bool); 30] = [
        ("cancelled", false),
        ("prompt-timeout", false),
        ("needs-sign-in", false),
        ("approval-needed", false),
        ("rejected", false),
        ("passphrase-wrong", false),
        ("certificate-refused", false),
        ("certificate-unknown", false),
        ("certificate-changed", false),
        ("certificate-needed", false),
        ("sso-unsupported", false),
        ("challenge-unsupported", false),
        ("prompt-unknown", false),
        ("dns", true),
        ("refused", true),
        ("unreachable", true),
        ("timeout", true),
        ("tls", false),
        ("lost", true),
        ("activation", false),
        ("plugin-outdated", false),
        ("configuration", false),
        ("permission", false),
        ("client-missing", false),
        ("material-missing", false),
        ("key-locked", false),
        ("key-access", false),
        ("profile-changed", false),
        ("cleanup", false),
        ("internal", false),
    ];

    #[test]
    fn codes_survive_the_broker_and_name_what_is_tried_again() {
        for (code, retry) in CODES {
            let error = VpnError::from_code(code);
            assert_eq!(error.code(), code);
            assert_eq!(error.retryable(), retry, "{code}");
            assert!(error.message().ends_with('.'), "{code}");
        }
        for code in ["", "Rejected", "secret text"] {
            assert_eq!(VpnError::from_code(code), VpnError::Internal);
        }
    }

    #[test]
    fn what_is_routed_has_stable_names_and_is_left_out_if_unknown() {
        let mut status = VpnStatus::off("1", "Office");
        let json = |status: &VpnStatus| serde_json::to_value(status).unwrap();
        assert!(json(&status).get("routing").is_none());
        for (routing, name) in [
            (Routing::All, "all"),
            (Routing::AllIpv4, "all-ipv4"),
            (Routing::VpnOnly, "vpn-only"),
        ] {
            status.routing = Some(routing);
            assert_eq!(json(&status)["routing"], name);
        }
    }

    #[test]
    fn text_of_the_server_is_shown_but_not_in_debug_output() {
        let error = VpnError::PromptUnknown("pin 1234?".into());
        assert!(ErrorView::from(&error).message.contains("pin 1234?"));
        assert_eq!(format!("{error:?}"), "VpnError(prompt-unknown)");
        let long = VpnError::PromptUnknown("ä".repeat(900));
        assert!(long.message().chars().count() < 320);
    }

    #[test]
    fn status_leaves_out_what_is_not_known() {
        let status = VpnStatus {
            stage: Stage::SigningIn,
            asking: true,
            ..VpnStatus::off("1", "Office")
        };
        assert_eq!(
            serde_json::to_value(status).unwrap(),
            serde_json::json!({
                "id": "1", "name": "Office", "stage": "signing-in", "attempt": 0, "asking": true
            })
        );
    }
}
