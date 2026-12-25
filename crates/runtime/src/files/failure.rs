//! The reasons a file operation can fail, in words that are safe to show.

use super::LIMIT;
use crate::ssh::SshError;

/// Longest excerpt of child or server output that may reach a user.
const EXCERPT: usize = 200;

#[derive(Debug, PartialEq, Eq)]
pub(crate) enum FileFailure {
    HostKeyUnknown,
    HostKeyChanged,
    AuthFailed,
    LoginRejected,
    EncryptionRequired,
    Refused,
    Unreachable,
    Dns,
    Timeout,
    PermissionDenied,
    NotFound,
    TooLarge,
    DiskFull,
    WriteFailed,
    /// SFTP v3 does not say whether the folder or the disk is the reason.
    TemporaryFailed,
    /// The built-in SSH engine could not connect or lost the connection.
    Ssh(SshError),
    /// The session was lost while the server may have been changing something.
    /// None: the reason is not known.
    Unfinished(Option<SshError>),
    /// Construct with [`FileFailure::other`] so the text is always redacted.
    Other(String),
}

impl std::fmt::Display for FileFailure {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let text = match self {
            Self::HostKeyUnknown => {
                "This server's host key is not trusted yet. Open a terminal to this host once, check the fingerprint and accept it, then retry."
            }
            Self::HostKeyChanged => {
                "WARNING: this server's host key has CHANGED. Someone may be intercepting the connection. Do not trust it until you have verified the new fingerprint with the server's administrator."
            }
            Self::AuthFailed => {
                "Authentication failed. With system OpenSSH, Files needs an SSH key or agent that works without a prompt. Use the built-in SSH engine for this host to sign in with a password or key passphrase."
            }
            Self::LoginRejected => "The server rejected the FTP username or password.",
            Self::EncryptionRequired => {
                "This server only accepts encrypted FTP, which Files does not support. Use SFTP if the server offers it."
            }
            Self::Refused => {
                "Connection refused. Check the address and port, and that the server is running."
            }
            Self::Unreachable => {
                "The server is unreachable. Check the network, VPN and host address."
            }
            Self::Dns => "The host name could not be resolved. Check the host address.",
            Self::Timeout => {
                "Timed out waiting for the server. Check the connection, then check the destination before retrying."
            }
            Self::PermissionDenied => "Permission denied on the remote path.",
            Self::NotFound => "No such file or directory on the server.",
            Self::TooLarge => {
                return write!(
                    f,
                    "The file is larger than the {} MiB limit for Files.",
                    LIMIT / (1024 * 1024)
                );
            }
            Self::DiskFull => "The server's disk is full or your quota is exceeded.",
            Self::WriteFailed => {
                "The server could not write the file. Its disk may be full or your quota exceeded."
            }
            Self::TemporaryFailed => {
                "Could not create a temporary file beside the original, so it was not changed. The folder may be read-only or the disk full."
            }
            Self::Ssh(SshError::SftpRefused) => {
                "SFTP is not available for this user on this server. Ask its administrator to enable the SFTP subsystem."
            }
            Self::Ssh(SshError::ChannelRefused) => {
                "Too many sessions are open on this server. Close a terminal or another tool that uses it, then retry."
            }
            Self::Ssh(error) => error.message(),
            Self::Unfinished(reason) => {
                let reason = reason
                    .as_ref()
                    .map_or("The SFTP session ended unexpectedly.", SshError::message);
                return write!(
                    f,
                    "{reason} The change may be incomplete. Check the destination before retrying."
                );
            }
            Self::Other(detail) => return write!(f, "File operation failed: {detail}"),
        };
        f.write_str(text)
    }
}
impl std::error::Error for FileFailure {}

impl FileFailure {
    /// The SSH failure behind this one, for its stable code.
    pub(super) fn ssh(&self) -> Option<&SshError> {
        match self {
            Self::Ssh(error) | Self::Unfinished(Some(error)) => Some(error),
            _ => None,
        }
    }

    pub(super) fn other(detail: &str) -> Self {
        let detail = excerpt(detail);
        Self::Other(if detail.is_empty() {
            "no further detail".into()
        } else {
            detail
        })
    }

    /// Classify what the OpenSSH client printed before it exited unsuccessfully.
    pub(super) fn from_ssh(exit: Option<i32>, stderr: &str) -> Self {
        let has = |needle: &str| stderr.contains(needle);
        if has("REMOTE HOST IDENTIFICATION HAS CHANGED")
            || has("REVOKED HOST KEY")
            || has("has changed and you have requested strict checking")
        {
            Self::HostKeyChanged
        } else if has("Host key verification failed") || has("host key is known for") {
            Self::HostKeyUnknown
        } else if has("Permission denied (") || has("Too many authentication failures") {
            Self::AuthFailed
        } else if has("Could not resolve hostname") {
            Self::Dns
        } else if has("Connection refused") {
            Self::Refused
        } else if has("timed out") || has("Timeout, server") {
            Self::Timeout
        } else if has("No route to host") || has("Network is unreachable") || has("Host is down") {
            Self::Unreachable
        } else if excerpt(stderr).is_empty() {
            Self::other(&match exit {
                Some(code) => format!("SSH exited with status {code}"),
                None => "SSH was terminated".into(),
            })
        } else {
            Self::other(stderr)
        }
    }

    /// Classify a failed direct TCP connection (FTP) to a resolved address.
    pub(super) fn from_connect(error: &std::io::Error) -> Self {
        use std::io::ErrorKind;
        match error.kind() {
            ErrorKind::ConnectionRefused => Self::Refused,
            ErrorKind::TimedOut => Self::Timeout,
            _ => Self::Unreachable,
        }
    }
}

/// Reduce untrusted output to one short line made of its last few, without
/// credentials, key material or structured data.
fn excerpt(text: &str) -> String {
    // Control characters could split a word that marks a secret.
    let text: String = text
        .chars()
        .filter(|c| *c == '\n' || !c.is_control())
        .collect();
    let mut text = crate::diagnostics::redact(&text);
    // An unrecognized object may hold anything, on any of its lines.
    if let Some(start) = text.find('{') {
        let end = text.rfind('}').filter(|end| *end > start);
        text.replace_range(start..end.map_or(text.len(), |end| end + 1), "[redacted]");
    }
    let lines: Vec<_> = text
        .lines()
        .map(|line| line.split_whitespace().collect::<Vec<_>>().join(" "))
        .filter(|line| !line.is_empty() && !line.starts_with('@'))
        .collect();
    let joined = lines[lines.len().saturating_sub(3)..].join("; ");
    joined.chars().take(EXCERPT).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn openssh_messages_are_classified() {
        let changed = "@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@\r\n\
            @    WARNING: REMOTE HOST IDENTIFICATION HAS CHANGED!     @\r\n\
            @@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@\r\n\
            IT IS POSSIBLE THAT SOMEONE IS DOING SOMETHING NASTY!\r\n\
            Host key for example.test has changed and you have requested strict checking.\r\n\
            Host key verification failed.\r\n";
        for (stderr, expected) in [
            (changed, FileFailure::HostKeyChanged),
            (
                "No ED25519 host key is known for example.test and you have requested strict checking.\r\nHost key verification failed.\r\n",
                FileFailure::HostKeyUnknown,
            ),
            (
                "user@example.test: Permission denied (publickey,password).\r\n",
                FileFailure::AuthFailed,
            ),
            (
                "Received disconnect from 192.0.2.1 port 22:2: Too many authentication failures\n",
                FileFailure::AuthFailed,
            ),
            (
                "ssh: Could not resolve hostname nope.test: Name or service not known\n",
                FileFailure::Dns,
            ),
            (
                "ssh: connect to host 127.0.0.1 port 1: Connection refused\n",
                FileFailure::Refused,
            ),
            (
                "ssh: connect to host 192.0.2.1 port 22: Connection timed out\n",
                FileFailure::Timeout,
            ),
            (
                "Timeout, server example.test not responding.\n",
                FileFailure::Timeout,
            ),
            (
                "ssh: connect to host 192.0.2.1 port 22: No route to host\n",
                FileFailure::Unreachable,
            ),
            (
                "ssh: connect to host 2001:db8::1 port 22: Network is unreachable\n",
                FileFailure::Unreachable,
            ),
        ] {
            assert_eq!(
                FileFailure::from_ssh(Some(255), stderr),
                expected,
                "{stderr}"
            );
        }
        assert_eq!(
            FileFailure::from_ssh(Some(255), "subsystem request failed on channel 0\r\n")
                .to_string(),
            "File operation failed: subsystem request failed on channel 0"
        );
        assert_eq!(
            FileFailure::from_ssh(Some(255), "").to_string(),
            "File operation failed: SSH exited with status 255"
        );
        assert!(FileFailure::TooLarge.to_string().contains("8 MiB"));
    }

    #[test]
    fn excerpts_are_bounded_and_redacted() {
        for secret in [
            "password=hunter2",
            "Authorization: Bearer hunter2",
            "passphrase: hunter2",
            "pass\x1bword=hunter2",
            "{\"unknown\":\"hunter2\"}",
            "{\n\"unknown\":\n\"hunter2\"\n}",
            "{\"unknown\":\n\"hunter2\"",
            "-----BEGIN OPENSSH PRIVATE KEY-----\nhunter2\n-----END OPENSSH PRIVATE KEY-----",
            "fetch ftp://user:hunter2@example.test failed",
        ] {
            assert!(!excerpt(secret).contains("hunter2"), "{secret}");
        }
        let opaque = "a1B2".repeat(12);
        assert_eq!(
            excerpt(&format!("bad value {opaque} here")),
            "bad value [redacted] here"
        );
        assert_eq!(excerpt("one\ntwo\x1b\nthree\nfour\n"), "two; three; four");
        assert_eq!(excerpt(&"word ".repeat(200)).chars().count(), EXCERPT);
        assert_eq!(excerpt(&"é ".repeat(500)).chars().count(), EXCERPT);
    }
}
