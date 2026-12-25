//! Host-key decisions. An unknown key needs the user, a different key is
//! refused until the user has forgotten the stored one.
use super::{HostKeyInfo, prompt::OpensshRecord};
use rs_termix_core::HostKey;
use russh::keys::{Algorithm, HashAlg, PublicKey, known_hosts::known_host_keys_path};
use std::path::Path;

/// OpenSSH and this store name RSA keys by type, not by signature hash.
pub(super) fn name(algorithm: &Algorithm) -> String {
    match algorithm {
        Algorithm::Rsa { .. } => "ssh-rsa".into(),
        other => other.to_string(),
    }
}
pub(super) fn info(address: &str, port: u16, key: &PublicKey) -> HostKeyInfo {
    HostKeyInfo {
        address: address.into(),
        port,
        algorithm: name(&key.algorithm()),
        fingerprint: fingerprint(key),
    }
}
pub(super) fn fingerprint(key: &PublicKey) -> String {
    key.fingerprint(HashAlg::Sha256).to_string()
}
/// The stored form, without a comment.
pub(super) fn line(key: &PublicKey) -> Option<String> {
    let bare = PublicKey::from(key.key_data().clone());
    Some(bare.to_openssh().ok()?.trim().to_owned())
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum Verdict {
    Accept,
    Unknown,
    Changed(Vec<HostKeyInfo>),
}

pub(super) fn stored_info(address: &str, port: u16, key: &HostKey) -> HostKeyInfo {
    HostKeyInfo {
        address: address.into(),
        port,
        algorithm: key.algorithm.clone(),
        fingerprint: PublicKey::from_openssh(&key.public_key)
            .map(|k| fingerprint(&k))
            .unwrap_or_else(|_| "unreadable".into()),
    }
}

/// Any stored key makes every other key a changed one, also of a new type:
/// known types are requested first, so an honest server presents the known key.
pub(super) fn judge(address: &str, port: u16, stored: &[HostKey], offered: &PublicKey) -> Verdict {
    if stored.is_empty() {
        return Verdict::Unknown;
    }
    let same = stored.iter().any(|k| {
        PublicKey::from_openssh(&k.public_key).is_ok_and(|k| k.key_data() == offered.key_data())
    });
    if same {
        return Verdict::Accept;
    }
    Verdict::Changed(
        stored
            .iter()
            .map(|k| stored_info(address, port, k))
            .collect(),
    )
}

/// russh skips marker lines. A revoked key must never be accepted because an
/// ordinary line also lists it. Hosts are not compared, which only errs on the
/// side of refusing.
fn revoked(path: &Path, key: &PublicKey) -> bool {
    let Ok(text) = std::fs::read(path) else {
        return false;
    };
    let Some(blob) = line(key).and_then(|l| l.split_whitespace().nth(1).map(str::to_owned)) else {
        return true;
    };
    String::from_utf8_lossy(&text)
        .lines()
        .filter(|l| l.trim_start().starts_with("@revoked"))
        .any(|l| l.split_whitespace().any(|word| word == blob))
}

/// What a `--known-hosts` file lists for this server. An unreadable or malformed
/// file trusts nothing.
fn recorded(path: &Path, address: &str, port: u16) -> Vec<PublicKey> {
    known_host_keys_path(&address.to_ascii_lowercase(), port, path)
        .unwrap_or_default()
        .into_iter()
        .map(|(_, key)| key)
        .collect()
}

/// The key types to request first: those that `judge_file` could accept.
pub(super) fn known_types(path: &Path, address: &str, port: u16) -> Vec<String> {
    recorded(path, address, port)
        .iter()
        .filter(|key| !revoked(path, key))
        .map(|key| name(&key.algorithm()))
        .collect()
}

/// Verdict of a dedicated `--known-hosts` file. Never written, never extended.
pub(super) fn judge_file(path: &Path, address: &str, port: u16, offered: &PublicKey) -> Verdict {
    let recorded = recorded(path, address, port);
    let changed = || Verdict::Changed(recorded.iter().map(|k| info(address, port, k)).collect());
    if revoked(path, offered) {
        return changed();
    }
    if recorded.iter().any(|k| k.key_data() == offered.key_data()) {
        Verdict::Accept
    } else if recorded.is_empty() {
        Verdict::Unknown
    } else {
        changed()
    }
}

/// Advice only: a match never replaces the question.
pub(super) fn openssh_record(
    home: &Path,
    address: &str,
    port: u16,
    offered: &PublicKey,
) -> OpensshRecord {
    let path = home.join(".ssh").join("known_hosts");
    if revoked(&path, offered) {
        return OpensshRecord::Conflict;
    }
    let Ok(recorded) = known_host_keys_path(&address.to_ascii_lowercase(), port, &path) else {
        return OpensshRecord::None;
    };
    if recorded
        .iter()
        .any(|(_, k)| k.key_data() == offered.key_data())
    {
        OpensshRecord::Match
    } else if recorded
        .iter()
        .any(|(_, k)| name(&k.algorithm()) == name(&offered.algorithm()))
    {
        OpensshRecord::Conflict
    } else {
        OpensshRecord::None
    }
}
