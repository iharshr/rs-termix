//! Passwords and key passphrases: in memory for this run, and in the operating
//! system's keyring when the user asked to remember one. Never anywhere else.
use super::{SecretKind, SshError, Target};
use crate::credentials;
use anyhow::{Result, anyhow, ensure};
use rs_termix_core::{Endpoint, SshSecretRef, Store};
use sha2::{Digest, Sha256};
use std::{
    collections::HashMap,
    path::Path,
    sync::{Arc, Mutex, MutexGuard, Weak},
};
use zeroize::Zeroizing;

pub(super) const NOT_SAVED_PASSWORD: &str =
    "Connected. Could not save the password in the system keyring.";
pub(super) const NOT_SAVED_PASSPHRASE: &str =
    "Connected. Could not save the passphrase in the system keyring.";
const LIMIT: usize = 1024;

impl SecretKind {
    pub(super) fn name(self) -> &'static str {
        match self {
            Self::Password => "password",
            Self::Passphrase => "passphrase",
        }
    }
}

/// Lives as long as the engine. Values are wiped when they are removed.
///
/// A value belongs to the exact host, address, port and username that it was
/// entered for and is found only by them. So a host that moves takes nothing
/// along, whoever moved it. One that moves back finds its old value again, which
/// goes only where the user has already sent it, behind the same trusted host
/// key.
#[derive(Default)]
pub(super) struct Memory {
    held: Mutex<Held>,
    /// Held over every change of a host's secrets, in memory and keyring
    /// together, and while a finished sign-in stores what it used. So a sign-in
    /// sees all of a change or nothing of it.
    changing: Mutex<HashMap<String, Weak<tokio::sync::Mutex<()>>>>,
}
#[derive(Default)]
struct Held {
    values: HashMap<(Target, SecretKind), Zeroizing<String>>,
    /// How often secrets of a host were entered or forgotten outside a sign-in.
    edits: HashMap<String, u64>,
}
impl Held {
    fn edits(&self, host_id: &str) -> u64 {
        self.edits.get(host_id).copied().unwrap_or_default()
    }
    /// A sign-in that began earlier must not store its secrets any more.
    fn edited(&mut self, host_id: &str) {
        *self.edits.entry(host_id.to_owned()).or_default() += 1;
    }
}
impl Memory {
    fn held(&self) -> MutexGuard<'_, Held> {
        self.held.lock().unwrap_or_else(|e| e.into_inner())
    }
    pub(super) async fn change(&self, host_id: &str) -> tokio::sync::OwnedMutexGuard<()> {
        let lock = {
            let mut changing = self.changing.lock().unwrap_or_else(|e| e.into_inner());
            changing.retain(|_, lock| lock.strong_count() > 0);
            let known = changing.get(host_id).and_then(Weak::upgrade);
            known.unwrap_or_else(|| {
                let lock = Arc::default();
                changing.insert(host_id.to_owned(), Arc::downgrade(&lock));
                lock
            })
        };
        lock.lock_owned().await
    }
    pub(super) fn edits(&self, host_id: &str) -> u64 {
        self.held().edits(host_id)
    }
    pub(super) fn get(&self, target: &Target, kind: SecretKind) -> Option<Zeroizing<String>> {
        self.held().values.get(&(target.clone(), kind)).cloned()
    }
    /// Entered by the user, outside a sign-in.
    pub(super) fn enter(&self, target: &Target, values: Vec<(SecretKind, Zeroizing<String>)>) {
        let mut held = self.held();
        for (kind, value) in values {
            held.values.insert((target.clone(), kind), value);
        }
        if let Some(id) = &target.host_id {
            held.edited(id);
        }
    }
    /// What a sign-in used, unless secrets of the host were entered or forgotten
    /// since it read `edits`. Whether it was stored.
    pub(super) fn commit(
        &self,
        target: &Target,
        edits: u64,
        values: Vec<(SecretKind, Zeroizing<String>)>,
    ) -> bool {
        let mut held = self.held();
        if let Some(id) = &target.host_id
            && held.edits(id) != edits
        {
            return false;
        }
        for (kind, value) in values {
            held.values.insert((target.clone(), kind), value);
        }
        true
    }
    /// Remove this value, but not one that was entered meanwhile.
    pub(super) fn reject(&self, target: &Target, kind: SecretKind, value: &Zeroizing<String>) {
        let (mut held, key) = (self.held(), (target.clone(), kind));
        if held.values.get(&key) == Some(value) {
            held.values.remove(&key);
        }
    }
    /// The user forgot these secrets of a host, or the host itself.
    pub(super) fn forget(&self, host_id: &str, kinds: &[SecretKind]) {
        let mut held = self.held();
        held.values.retain(|(target, kind), _| {
            target.host_id.as_deref() != Some(host_id) || !kinds.contains(kind)
        });
        held.edited(host_id);
    }
    pub(super) fn retain(&self, keep: impl Fn(&Target, SecretKind) -> bool) {
        let mut held = self.held();
        held.values.retain(|(target, kind), _| keep(target, *kind));
    }
}

/// What every supported credential store accepts without changing it.
pub(super) fn rememberable(value: &str) -> bool {
    (1..=LIMIT).contains(&value.len()) && !value.contains(['\r', '\n', '\0'])
}

/// The exact destination, the kind and a random marker known only to this
/// database. A synced host ID alone retrieves nothing.
fn binding(host: &Endpoint, kind: SecretKind, marker: &str) -> String {
    let mut hash = Sha256::new();
    for field in [
        host.id.as_str(),
        &host.address,
        &host.port.to_string(),
        &host.username,
        kind.name(),
        marker,
    ] {
        hash.update([0]);
        hash.update(field.as_bytes());
    }
    format!("{:x}", hash.finalize())
}
fn key(db: &Path, binding: &str) -> Result<String> {
    let mut hash = Sha256::new();
    hash.update(b"rs-termix/ssh/1\0");
    hash.update(
        db.canonicalize()
            .map_err(|_| anyhow!("Cannot locate the profile database."))?
            .as_os_str()
            .as_encoded_bytes(),
    );
    hash.update([0]);
    hash.update(binding.as_bytes());
    Ok(format!("{:x}", hash.finalize()))
}

/// A missing, locked or failing keyring is the same as nothing saved. The
/// reference stays, so it works again once the keyring does.
pub(super) async fn load(
    store: &Store,
    db: &Path,
    host: &Endpoint,
    kind: SecretKind,
) -> Option<Zeroizing<String>> {
    let entry = store.ssh_secret(host, kind.name()).await.ok()??;
    if binding(host, kind, &entry.marker) != entry.binding {
        return None;
    }
    match credentials::get(&key(db, &entry.binding).ok()?).await {
        Ok(value) if rememberable(&value) => Some(value),
        _ => {
            log::warn!("ssh keyring read failed for host {}", host.id);
            None
        }
    }
}

/// Write the keyring entry first and swap the reference only afterwards. Returns
/// the new marker.
pub(super) async fn save(
    store: &Store,
    db: &Path,
    host: &Endpoint,
    kind: SecretKind,
    value: &str,
) -> Result<String> {
    ensure!(
        rememberable(value),
        "This value cannot be saved in the system keyring."
    );
    let marker = uuid::Uuid::new_v4().to_string();
    let entry = SshSecretRef {
        binding: binding(host, kind, &marker),
        marker,
    };
    let id = key(db, &entry.binding)?;
    credentials::set_ssh(&id, value).await?;
    if let Err(error) = store.set_ssh_secret(host, kind.name(), Some(&entry)).await {
        let _ = credentials::delete(&id).await;
        return Err(error);
    }
    reap(store, db).await;
    Ok(entry.marker)
}

/// The secret is unreachable at once, even if the keyring entry cannot be
/// deleted right now.
pub(super) async fn forget(
    store: &Store,
    db: &Path,
    host: &Endpoint,
    kind: SecretKind,
) -> Result<()> {
    store.set_ssh_secret(host, kind.name(), None).await?;
    reap(store, db).await;
    Ok(())
}

/// Delete keyring entries that nothing refers to. Only on an explicit save,
/// delete or forget, never while listing or syncing.
pub(super) async fn reap(store: &Store, db: &Path) {
    let result: Result<()> = async {
        for entry in store.retired_ssh_secrets().await? {
            credentials::delete(&key(db, &entry.binding)?).await?;
            store.clear_retired_ssh_secret(&entry.marker).await?;
        }
        Ok(())
    }
    .await;
    if result.is_err() {
        log::warn!("ssh keyring cleanup postponed");
    }
}

/// Part of the credential stamp: which secrets are saved, not their values.
pub(super) async fn markers(store: &Store, host: &Endpoint) -> Result<Vec<String>, SshError> {
    let mut markers = vec![];
    for kind in [SecretKind::Password, SecretKind::Passphrase] {
        let entry = store.ssh_secret(host, kind.name()).await;
        let entry = entry.map_err(super::error::internal)?;
        markers.push(entry.map(|e| e.marker).unwrap_or_default());
    }
    Ok(markers)
}

#[cfg(test)]
pub(super) async fn keyring_id(
    store: &Store,
    db: &Path,
    host: &Endpoint,
    kind: SecretKind,
) -> Option<String> {
    let entry = store.ssh_secret(host, kind.name()).await.unwrap()?;
    Some(key(db, &entry.binding).unwrap())
}
