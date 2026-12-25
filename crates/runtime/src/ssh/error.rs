//! Failures with a stable code and a fixed message. Nothing a server, a key
//! file or the user supplied is ever part of the text.
use serde::Serialize;
use std::{fmt, io::ErrorKind};

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct HostKeyInfo {
    pub address: String,
    pub port: u16,
    pub algorithm: String,
    pub fingerprint: String,
}

/// What a silent caller would have had to ask for.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub(crate) enum Need {
    Password,
    Passphrase,
    Interactive,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum SshError {
    HostKeyUnknown(HostKeyInfo),
    HostKeyChanged {
        offered: HostKeyInfo,
        stored: Vec<HostKeyInfo>,
    },
    /// Only for silent callers. Empty if somebody else's sign-in, which this one
    /// waited for, was rejected.
    AuthNeeded(Vec<Need>),
    AuthFailed,
    BadPassphrase,
    KeyUnsupported,
    KeyLocked,
    Cancelled,
    PromptTimeout,
    HostChanged,
    HostInvalid,
    Dns,
    Refused,
    Unreachable,
    Timeout,
    Closed,
    Incompatible,
    ChannelRefused,
    /// The server granted a session, but no SFTP in it.
    SftpRefused,
    ForwardDenied,
    TargetUnreachable,
    /// Trust comes from a `--known-hosts` file, which is never written.
    HostKeyFile,
    Internal,
}

impl SshError {
    pub(crate) fn code(&self) -> &'static str {
        match self {
            Self::HostKeyUnknown(_) => "host-key-unknown",
            Self::HostKeyChanged { .. } => "host-key-changed",
            Self::AuthNeeded(_) => "auth-needed",
            Self::AuthFailed => "auth-failed",
            Self::BadPassphrase => "bad-passphrase",
            Self::KeyUnsupported => "key-unsupported",
            Self::KeyLocked => "key-locked",
            Self::Cancelled => "cancelled",
            Self::PromptTimeout => "prompt-timeout",
            Self::HostChanged => "host-changed",
            Self::HostInvalid => "host-invalid",
            Self::Dns => "dns",
            Self::Refused => "refused",
            Self::Unreachable => "unreachable",
            Self::Timeout => "timeout",
            Self::Closed => "closed",
            Self::Incompatible => "incompatible",
            Self::ChannelRefused => "channel-refused",
            Self::SftpRefused => "sftp-refused",
            Self::ForwardDenied => "forward-denied",
            Self::TargetUnreachable => "target-unreachable",
            Self::HostKeyFile => "host-key-file",
            Self::Internal => "internal",
        }
    }

    pub(crate) fn message(&self) -> &'static str {
        match self {
            Self::HostKeyUnknown(_) => {
                "This server's host key is not trusted yet. Check the fingerprint and accept it to connect."
            }
            Self::HostKeyChanged { .. } => {
                "WARNING: this server's host key has CHANGED. Someone may be intercepting the connection. Verify the new fingerprint with the server's administrator before you forget the old key."
            }
            Self::AuthNeeded(_) => "This server needs you to sign in again. Connect to continue.",
            Self::AuthFailed => {
                "The server rejected the sign-in. Check the username, password or key."
            }
            Self::BadPassphrase => "The passphrase does not unlock this private key.",
            Self::KeyUnsupported => {
                "This key uses an old encryption format. Run ssh-keygen -p -f KEYFILE to convert it, or use system OpenSSH for this host."
            }
            Self::KeyLocked => {
                "Cannot unlock this SSH key on this device. Reattach it in Edit Host."
            }
            Self::Cancelled => "Connection cancelled.",
            Self::PromptTimeout => "No answer was given in time. Connect again to retry.",
            Self::HostChanged => "The saved host changed. Reopen it to review the destination.",
            Self::HostInvalid => "Check the address, port and username.",
            Self::Dns => "The host name could not be resolved. Check the address.",
            Self::Refused => {
                "Connection refused. Check the port and that the SSH server is running."
            }
            Self::Unreachable => "The server is unreachable. Check the network, VPN and address.",
            Self::Timeout => "The server did not respond in time.",
            Self::Closed => "The SSH connection was lost.",
            Self::Incompatible => {
                "No secure algorithm in common. The server only offers outdated SSH algorithms."
            }
            Self::ChannelRefused => "The server refused another session. Close one and retry.",
            Self::SftpRefused => {
                "The server does not offer SFTP to this user. Ask its administrator to enable the SFTP subsystem."
            }
            Self::ForwardDenied => {
                "The server refused the forward. Check its forwarding policy and that the port is free."
            }
            Self::TargetUnreachable => "The SSH server could not reach the forwarding target.",
            Self::HostKeyFile => {
                "Trusted host keys come from the --known-hosts file, which rs-termix never changes. Remove the old key from that file yourself."
            }
            Self::Internal => "The SSH engine failed unexpectedly.",
        }
    }

    /// Whether trying again later can help without the user doing anything.
    pub(crate) fn retryable(&self) -> bool {
        matches!(
            self,
            Self::Dns | Self::Refused | Self::Unreachable | Self::Timeout | Self::Closed
        )
    }

    pub(super) fn from_io(error: &std::io::Error) -> Self {
        match error.kind() {
            ErrorKind::ConnectionRefused => Self::Refused,
            ErrorKind::TimedOut => Self::Timeout,
            ErrorKind::HostUnreachable
            | ErrorKind::NetworkUnreachable
            | ErrorKind::NetworkDown
            | ErrorKind::AddrNotAvailable
            | ErrorKind::PermissionDenied => Self::Unreachable,
            _ => Self::Closed,
        }
    }

    pub(super) fn from_russh(error: &russh::Error) -> Self {
        use russh::Error as E;
        match error {
            E::IO(error) => Self::from_io(error),
            E::NoCommonAlgo { .. } | E::UnknownAlgo | E::Version => Self::Incompatible,
            E::ConnectionTimeout | E::KeepaliveTimeout | E::InactivityTimeout | E::Elapsed(_) => {
                Self::Timeout
            }
            E::HUP | E::Disconnect | E::SendError | E::RecvError => Self::Closed,
            E::ChannelOpenFailure(_) => Self::ChannelRefused,
            E::RequestDenied => Self::ForwardDenied,
            _ => Self::Internal,
        }
    }
}

impl fmt::Display for SshError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.message())
    }
}
impl std::error::Error for SshError {}

/// Storage and task failures. The cause is already typed and logged where it
/// matters; it never reaches the user as an SSH problem.
pub(super) fn internal(error: anyhow::Error) -> SshError {
    match error.downcast::<SshError>() {
        Ok(error) => error,
        Err(_) => SshError::Internal,
    }
}
