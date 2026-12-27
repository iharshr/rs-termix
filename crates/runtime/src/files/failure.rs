//! The reasons a file operation can fail, in words that are safe to show.

use crate::{diagnostics::redact, ssh::SshError};
use serde::Serialize;

/// Longest excerpt of child or server output that may reach a user.
const EXCERPT: usize = 200;

/// Why an FTPS certificate was not accepted by itself.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub(crate) enum Reason {
    UnknownIssuer,
    WrongName,
    Expired,
    Other,
}

/// A certificate that needs the user's decision.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Certificate {
    /// SHA-256 of the DER certificate in lower-case hexadecimal.
    pub(crate) sha256: String,
    pub(crate) reason: Reason,
}

#[derive(Clone, Debug, PartialEq, Eq)]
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
    /// Over the editor's limit, which is this many bytes.
    TooLong(usize),
    DiskFull,
    WriteFailed,
    /// SFTP v3 does not say whether the folder or the disk is the reason.
    TemporaryFailed,
    /// There is something at the destination already.
    Exists,
    /// The folder to remove is not empty.
    NotEmpty,
    /// SFTP v3 has no code for it: a rename that failed for no visible reason.
    CrossDevice,
    Cancelled,
    /// The file is not the one that was opened in the editor.
    FileChanged,
    /// Binary or not UTF-8.
    NotText,
    TooManyEntries,
    ReviewExpired,
    /// The transfer has no slot yet.
    Queued,
    /// The transfer takes nothing more, or not this.
    Closed,
    /// FTPS was asked for and the server does not offer it. Nothing was sent.
    EncryptionUnavailable,
    CertificateUntrusted(Certificate),
    CertificateChanged {
        offered: String,
        stored: String,
    },
    /// A copy over the original failed after it was emptied. The file at this
    /// path holds the whole new content and must not be removed unasked.
    KeptCopy(String),
    /// A replacement over FTP did not finish, and the original stayed under this
    /// path. It must not be removed.
    Displaced(String),
    /// Ask before a password is sent in clear.
    PlainUnconfirmed,
    /// The FTP password is not known in this run.
    PasswordRequired,
    /// A complete sentence for the user.
    Unsupported(&'static str),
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
                "This server only accepts encrypted FTP, which plain FTP cannot do. Use FTPS or SFTP if the server offers it."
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
            Self::TooLarge => "The file is too large for Files.",
            Self::TooLong(limit) => {
                let (size, unit) = match limit % (1024 * 1024) {
                    0 => (limit / (1024 * 1024), "MiB"),
                    _ => (limit / 1024, "KiB"),
                };
                return write!(
                    f,
                    "The file is larger than the editor's {size} {unit} limit. Download it instead."
                );
            }
            Self::DiskFull => "The server's disk is full or your quota is exceeded.",
            Self::WriteFailed => {
                "The server could not write the file. Its disk may be full or your quota exceeded."
            }
            Self::TemporaryFailed => {
                "Could not create a temporary file beside the original, so it was not changed. The folder may be read-only or the disk full."
            }
            Self::Exists => "The destination already exists.",
            Self::NotEmpty => "The folder is not empty.",
            Self::CrossDevice => {
                "The server cannot move this item to another file system. Download it and upload it there, or use a terminal."
            }
            Self::Cancelled => "Cancelled.",
            Self::FileChanged => "The file changed on the server since you opened it.",
            Self::NotText => "This file is not UTF-8 text. Download it instead.",
            Self::TooManyEntries => {
                "Too many items to review. Delete subfolders separately or use a terminal."
            }
            Self::ReviewExpired => "This review is too old. Review the list again.",
            Self::Queued => "The transfer is waiting for its turn.",
            Self::Closed => "The transfer is over.",
            Self::EncryptionUnavailable => {
                "This server does not offer encrypted FTP. Nothing was sent. Choose FTP without encryption only if you accept that the password and files can be read on the network."
            }
            Self::CertificateUntrusted(certificate) => match certificate.reason {
                Reason::UnknownIssuer => {
                    "This server's certificate was not issued by a known authority. Check its fingerprint with the server's administrator before you trust it."
                }
                Reason::WrongName => {
                    "This server's certificate belongs to another name. Check its fingerprint with the server's administrator before you trust it."
                }
                Reason::Expired => {
                    "This server's certificate has expired. Check its fingerprint with the server's administrator before you trust it."
                }
                Reason::Other => {
                    "This server's certificate could not be verified. Check its fingerprint with the server's administrator before you trust it."
                }
            },
            Self::CertificateChanged { .. } => {
                "WARNING: this server's certificate has CHANGED. Someone may be intercepting the connection. Do not trust it until you have verified the new fingerprint with the server's administrator."
            }
            Self::KeptCopy(path) => {
                return write!(
                    f,
                    "The original file may be damaged. The complete new content is kept on the server as {path}. Copy it over the original; do not delete it before that."
                );
            }
            Self::Displaced(path) => {
                return write!(
                    f,
                    "Replacing the file did not finish. The original is kept on the server as {path}. Check the file, and do not delete the original before that."
                );
            }
            Self::PlainUnconfirmed => {
                "FTP without encryption sends the password and files readable over the network. Confirm that you accept this for this server."
            }
            Self::PasswordRequired => "Enter the FTP password for this host.",
            Self::Unsupported(why) => why,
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
                    .map_or("The session ended unexpectedly.", SshError::message);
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
    /// Stable, for clients. A failure of the SSH engine keeps its own.
    pub(crate) fn code(&self) -> &'static str {
        match self {
            Self::HostKeyUnknown => "host-key-unknown",
            Self::HostKeyChanged => "host-key-changed",
            Self::AuthFailed => "auth-failed",
            Self::LoginRejected => "login-rejected",
            Self::EncryptionRequired => "encryption-required",
            Self::Refused => "refused",
            Self::Unreachable => "unreachable",
            Self::Dns => "dns",
            Self::Timeout => "timeout",
            Self::PermissionDenied => "permission-denied",
            Self::NotFound => "not-found",
            Self::TooLarge | Self::TooLong(_) => "too-large",
            Self::DiskFull => "disk-full",
            Self::WriteFailed => "write-failed",
            Self::TemporaryFailed => "temporary-failed",
            Self::Exists => "exists",
            Self::NotEmpty => "not-empty",
            Self::CrossDevice => "cross-device",
            Self::Cancelled => "cancelled",
            Self::FileChanged => "file-changed",
            Self::NotText => "not-text",
            Self::TooManyEntries => "too-many-entries",
            Self::ReviewExpired => "review-expired",
            Self::Queued => "transfer-queued",
            Self::Closed => "transfer-closed",
            Self::EncryptionUnavailable => "encryption-unavailable",
            Self::CertificateUntrusted(_) => "certificate-untrusted",
            Self::CertificateChanged { .. } => "certificate-changed",
            Self::KeptCopy(_) => "unfinished",
            Self::Unsupported(_) => "unsupported",
            Self::Displaced(_) => "unfinished",
            Self::PlainUnconfirmed => "plain-ftp-unconfirmed",
            Self::PasswordRequired => "password-required",
            Self::Ssh(error) => error.code(),
            Self::Unfinished(_) => "unfinished",
            Self::Other(_) => "other",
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
    let mut text = redact(&text);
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
        assert!(FileFailure::TooLarge.to_string().contains("too large"));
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
