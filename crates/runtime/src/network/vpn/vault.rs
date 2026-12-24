//! Device-only VPN login references. The portable profile contains no secrets or trust.
use super::{NetworkKind, NetworkSpec, Password};
use crate::credentials;
use anyhow::{Result, anyhow, ensure};
use rs_termix_core::{NetworkProfile, Store};
use sha2::{Digest, Sha256};
use std::{path::Path, sync::Arc};

#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
pub(crate) struct Login {
    pub db: Arc<Path>,
    pub store: Store,
    pub profile: NetworkProfile,
    pub password: Option<Password>,
    pub remember: bool,
}

pub(crate) async fn current(store: &Store, id: &str, revision: &str) -> Result<NetworkProfile> {
    let profile = store
        .list_network_profiles()
        .await?
        .into_iter()
        .find(|p| p.id == id && p.revision == revision && p.spec.kind == NetworkKind::Openconnect)
        .ok_or_else(|| anyhow!("VPN profile changed. Refresh before continuing."))?;
    profile.spec.validate()?;
    Ok(profile)
}

pub(crate) async fn check_edit(
    store: &Store,
    id: &str,
    revision: Option<&str>,
    spec: &NetworkSpec,
) -> Result<()> {
    if store.vpn_logins().await?.contains_key(id) {
        let old = current(store, id, revision.unwrap_or_default()).await?;
        ensure!(
            old.spec.same_vpn(spec),
            "Forget this VPN login before changing the server, protocol or username."
        );
    }
    Ok(())
}

// Bind the OS entry to the exact target, the local database and an independent,
// random opt-in marker. A synced profile identifier alone cannot retrieve it.
fn key(db: &Path, binding: &str) -> Result<String> {
    let mut hash = Sha256::new();
    hash.update(b"rs-termix/vpn/1\0");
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

fn binding(profile: &NetworkProfile, marker: &str) -> String {
    let mut hash = Sha256::new();
    for field in [
        profile.id.as_str(),
        &profile.spec.gateway,
        &profile.spec.protocol,
        &profile.spec.username,
        marker,
    ] {
        hash.update([0]);
        hash.update(field.as_bytes());
    }
    format!("{:x}", hash.finalize())
}

// Run only on explicit VPN keyring use, never as a side effect of listing or sync.
async fn reap(store: &Store, db: &Path) -> Result<()> {
    for (marker, binding) in store.retired_vpn_logins().await? {
        credentials::delete(&key(db, &binding)?).await?;
        store.clear_retired_vpn_login(&marker).await?;
    }
    Ok(())
}

pub(crate) async fn forget(store: &Store, db: &Path, id: &str, revision: &str) -> Result<()> {
    let profile = current(store, id, revision).await?;
    let Some(entry) = store.vpn_logins().await?.remove(id) else {
        return Ok(());
    };
    ensure!(
        binding(&profile, &entry.marker) == entry.binding,
        "VPN profile changed. Refresh and retry."
    );
    credentials::delete(&key(db, &entry.binding)?)
        .await
        .map_err(|_| {
            anyhow!("Couldn't clear the VPN login. Unlock your OS keyring and try again.")
        })?;
    store
        .set_vpn_login(&profile, Some(&entry.marker), None)
        .await?;
    let _ = reap(store, db).await;
    Ok(())
}

#[cfg(target_os = "linux")]
mod linux {
    use super::*;
    use rs_termix_core::VpnLogin;
    use std::collections::BTreeMap;
    use zeroize::{ZeroizeOnDrop, Zeroizing};

    #[derive(Default, serde::Serialize, serde::Deserialize, ZeroizeOnDrop)]
    #[serde(deny_unknown_fields)]
    pub(crate) struct Secret {
        pub password: Option<String>,
        #[zeroize(skip)]
        pub pins: BTreeMap<String, String>,
        #[serde(skip)]
        pub dirty: bool,
        #[serde(skip)]
        pub previous: Option<String>,
    }

    impl Login {
        pub async fn load(&mut self) -> Result<Secret> {
            let Some(entry) = self.store.vpn_logins().await?.remove(&self.profile.id) else {
                ensure!(self.password.is_some(), "No saved VPN login");
                return Ok(Secret::default());
            };
            ensure!(
                binding(&self.profile, &entry.marker) == entry.binding,
                "VPN profile changed"
            );
            let id = key(&self.db, &entry.binding)?;
            let value = credentials::get(&id).await?;
            let mut saved: Secret = serde_json::from_str(&value)?;
            ensure!(
                saved.pins.len() == usize::from(entry.pin_count)
                    && saved.pins.len() <= 8
                    && saved.password.is_some() == entry.has_password,
                "Invalid VPN login"
            );
            saved.previous = Some(entry.marker);
            if self.password.is_none() {
                let password = Password(
                    saved
                        .password
                        .clone()
                        .ok_or_else(|| anyhow!("No saved password"))?,
                );
                password.validate()?;
                self.password = Some(password);
            }
            // The keyring may have waited for an unlock while sync changed the target.
            current(&self.store, &self.profile.id, &self.profile.revision).await?;
            Ok(saved)
        }

        pub async fn save(&self, saved: &Secret) -> Result<()> {
            if !saved.dirty {
                if saved.previous.is_some() {
                    let _ = reap(&self.store, &self.db).await;
                }
                return Ok(());
            }
            let marker = uuid::Uuid::new_v4().to_string();
            let entry = VpnLogin {
                binding: binding(&self.profile, &marker),
                marker,
                has_password: saved.password.is_some(),
                pin_count: saved.pins.len().try_into()?,
            };
            let id = key(&self.db, &entry.binding)?;
            let value = Zeroizing::new(serde_json::to_string(saved)?);
            credentials::set_vpn(&id, &value).await?;
            // Swap only after a successful write. A concurrent edit must not
            // attach this login to a replacement target.
            if let Err(e) = self
                .store
                .set_vpn_login(&self.profile, saved.previous.as_deref(), Some(&entry))
                .await
            {
                let _ = credentials::delete(&id).await;
                return Err(e);
            }
            reap(&self.store, &self.db).await
        }
    }
}
#[cfg(target_os = "linux")]
pub(super) use linux::Secret;

#[cfg(all(test, target_os = "linux"))]
mod tests {
    use super::*;

    #[tokio::test]
    async fn saved_login_is_bound_to_this_database_profile_and_target() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let db = dir.path().join("workspace.db");
        let store = Store::open(&db).await?;
        let spec = NetworkSpec {
            name: "Fixture".into(),
            kind: NetworkKind::Openconnect,
            host: None,
            listen_port: 0,
            target: String::new(),
            target_port: 0,
            gateway: "https://portal.invalid:443/group".into(),
            protocol: "gp".into(),
            username: "tester".into(),
        };
        let profile = store.save_network_profile(None, spec.clone()).await?;
        let mut login = Login {
            db: Arc::from(db.as_path()),
            store: store.clone(),
            profile: profile.clone(),
            password: None,
            remember: false,
        };
        assert!(login.load().await.is_err());
        let secret = Secret {
            password: Some("fixture-only".into()),
            pins: Default::default(),
            dirty: true,
            previous: None,
        };
        login.save(&secret).await?;
        let entry = store.vpn_logins().await?.remove(&profile.id).unwrap();
        let key_id = key(&db, &entry.binding)?;
        let other_db = tempfile::NamedTempFile::new_in(dir.path())?;
        assert_ne!(key_id, key(other_db.path(), &entry.binding)?);
        assert_ne!(entry.binding, binding(&profile, "different marker"));

        for field in 0..5 {
            let mut target = profile.clone();
            match field {
                0 => target.id = uuid::Uuid::new_v4().to_string(),
                1 => target.spec.gateway = "https://portal.invalid:8443/group".into(),
                2 => target.spec.gateway = "https://portal.invalid:443/other".into(),
                3 => target.spec.username = "someone".into(),
                _ => target.spec.protocol = "anyconnect".into(),
            }
            assert_ne!(entry.binding, binding(&target, &entry.marker));
            login.profile = target;
            assert!(login.load().await.is_err());
            assert!(login.password.is_none());
        }
        let mut renamed = spec;
        renamed.name = "Renamed".into();
        let next = store
            .save_network_profile(Some((&profile.id, &profile.revision)), renamed)
            .await?;
        login.profile = profile.clone();
        assert!(login.save(&secret).await.is_err());
        assert!(
            forget(&store, &db, &profile.id, &profile.revision)
                .await
                .is_err()
        );
        login.profile = next.clone();
        let mut replacement = login.load().await?;
        assert!(login.password.take().is_some_and(|p| p.0 == "fixture-only"));
        replacement.password = Some("replacement".into());
        replacement.dirty = true;
        login.save(&replacement).await?;
        assert!(credentials::get(&key_id).await.is_err());
        assert!(store.retired_vpn_logins().await?.is_empty());
        login.load().await?;
        assert!(login.password.take().is_some_and(|p| p.0 == "replacement"));
        forget(&store, &db, &next.id, &next.revision).await?;
        assert!(login.load().await.is_err());
        assert!(store.vpn_logins().await?.is_empty());
        Ok(())
    }
}
