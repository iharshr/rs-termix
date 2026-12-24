//! Device-only VPN login references. The portable profile contains no secrets or trust.
use super::{NetworkKind, NetworkSpec, Password};
use crate::credentials;
use anyhow::{Result, anyhow, ensure};
use rs_termix_core::VpnLogin;
use rs_termix_core::{NetworkProfile, Store};
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::{path::Path, sync::Arc};
use zeroize::{ZeroizeOnDrop, Zeroizing};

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
        credentials::delete_vpn(&key(db, &binding)?).await?;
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
    credentials::delete_vpn(&key(db, &entry.binding)?)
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

pub(super) fn peer(host: &str, port: u16) -> String {
    let endpoint = format!("{}:{port}", host.to_ascii_lowercase());
    // Bound Windows records even for eight full-length hostnames.
    #[cfg(windows)]
    return format!("{:x}", Sha256::digest(endpoint.as_bytes()));
    #[cfg(not(windows))]
    endpoint
}

// Credential Manager has a 2,560-byte blob limit. Base64 here bounds the
// worst-case JSON escape overhead for a 1,024-byte password. The OS protects it.
#[cfg(windows)]
mod windows_password {
    use base64::{Engine, engine::general_purpose::STANDARD};
    use serde::{Deserialize, Deserializer, Serializer, de::Error};
    use zeroize::Zeroizing;
    pub(super) fn serialize<S: Serializer>(
        value: &Option<String>,
        out: S,
    ) -> Result<S::Ok, S::Error> {
        match value {
            None => out.serialize_none(),
            Some(p) => out.serialize_str(&Zeroizing::new(STANDARD.encode(p))),
        }
    }
    pub(super) fn deserialize<'de, D: Deserializer<'de>>(
        input: D,
    ) -> Result<Option<String>, D::Error> {
        Option::<&str>::deserialize(input)?
            .map(|s| {
                let bytes = Zeroizing::new(
                    STANDARD
                        .decode(s)
                        .map_err(|_| D::Error::custom("Invalid VPN credential"))?,
                );
                std::str::from_utf8(&bytes)
                    .map(str::to_owned)
                    .map_err(|_| D::Error::custom("Invalid VPN credential"))
            })
            .transpose()
    }
}

#[derive(Default, serde::Serialize, serde::Deserialize, ZeroizeOnDrop)]
#[serde(deny_unknown_fields)]
pub(crate) struct Secret {
    #[cfg_attr(windows, serde(with = "windows_password"))]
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
        let value = credentials::get_vpn(&id).await?;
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
            let _ = credentials::delete_vpn(&id).await;
            return Err(e);
        }
        reap(&self.store, &self.db).await
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(windows)]
    #[test]
    fn largest_login_fits_one_local_credential() {
        let secret = Secret {
            password: Some("\\".repeat(1024)),
            pins: (0..8)
                .map(|i| {
                    (
                        peer(&"a".repeat(253), 443 + i),
                        format!("sha256:{}", "a".repeat(64)),
                    )
                })
                .collect(),
            previous: None,
            dirty: false,
        };
        let encoded = serde_json::to_string(&secret).unwrap();
        assert!(encoded.len() <= 2560);
        let decoded: Secret = serde_json::from_str(&encoded).unwrap();
        assert_eq!(decoded.password, secret.password);
        assert_eq!(decoded.pins, secret.pins);
    }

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
        assert!(credentials::get_vpn(&key_id).await.is_err());
        assert!(store.retired_vpn_logins().await?.is_empty());
        login.load().await?;
        assert!(login.password.take().is_some_and(|p| p.0 == "replacement"));
        forget(&store, &db, &next.id, &next.revision).await?;
        assert!(login.load().await.is_err());
        assert!(store.vpn_logins().await?.is_empty());
        Ok(())
    }
}
