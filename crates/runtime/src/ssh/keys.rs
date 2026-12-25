//! Private-key envelopes, read in process. Never logs or returns key text.
use super::SshError;
use russh::keys::{Error, PrivateKey, decode_secret_key};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum KeyState {
    Plain,
    Encrypted,
    /// A private key, but not in a form this engine can read.
    Unsupported,
}

/// Decide from the envelope whether a passphrase is needed. The decoder rejects
/// a passphrase for some plain keys and does not report every encrypted one.
pub(crate) fn classify(pem: &str) -> KeyState {
    let text = pem.trim_start();
    let kind = text
        .lines()
        .next()
        .and_then(|l| l.trim_end().strip_prefix("-----BEGIN "))
        .and_then(|l| l.strip_suffix("-----"));
    let plain = || match decode_secret_key(text, None) {
        Ok(_) => KeyState::Plain,
        Err(Error::KeyIsEncrypted) => KeyState::Encrypted,
        Err(_) => KeyState::Unsupported,
    };
    match kind {
        Some("ENCRYPTED PRIVATE KEY") => KeyState::Encrypted,
        Some("RSA PRIVATE KEY" | "EC PRIVATE KEY") if text.contains("Proc-Type: 4,ENCRYPTED") => {
            if kind == Some("RSA PRIVATE KEY") && text.contains("DEK-Info: AES-128-CBC,") {
                KeyState::Encrypted
            } else {
                KeyState::Unsupported
            }
        }
        Some("OPENSSH PRIVATE KEY" | "RSA PRIVATE KEY" | "EC PRIVATE KEY" | "PRIVATE KEY") => {
            plain()
        }
        _ => KeyState::Unsupported,
    }
}

/// Slow for encrypted keys: call it from a blocking thread. A passphrase for a
/// plain key is ignored.
pub(crate) fn decode(pem: &str, passphrase: Option<&str>) -> Result<PrivateKey, SshError> {
    let text = pem.trim_start();
    match classify(text) {
        KeyState::Plain => decode_secret_key(text, None).map_err(|_| SshError::KeyUnsupported),
        // A wrong passphrase shows up as any of several padding errors.
        KeyState::Encrypted => passphrase
            .and_then(|p| decode_secret_key(text, Some(p)).ok())
            .ok_or(SshError::BadPassphrase),
        KeyState::Unsupported => Err(SshError::KeyUnsupported),
    }
}
