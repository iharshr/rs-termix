//! Device-only VPN login references. The portable profile contains no secrets or trust.
use super::{NetworkSpec, Password, Pin};
use crate::credentials;
use anyhow::{Result, anyhow, ensure};
use rs_termix_core::{NetworkProfile, Store, VpnLogin, VpnPassphrase};
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::{path::Path, sync::Arc};
use zeroize::{Zeroize, ZeroizeOnDrop, Zeroizing};

/// Servers whose certificate one profile can remember.
const PINS: usize = 8;
const LOCKED: &str = "Couldn't clear the VPN login. Unlock your OS keyring and try again.";

/// What an attempt may use to sign in. No `Debug`: it carries secrets.
pub(crate) struct Login {
    pub db: Arc<Path>,
    pub store: Store,
    pub profile: NetworkProfile,
    pub password: Option<Password>,
    /// Already checked against the key, except for a PKCS#12 file.
    #[allow(dead_code)] // scaffold: removed by vpn-openconnect and vpn-openvpn
    pub passphrase: Option<Password>,
    /// Pins saved on this device, by [`peer`].
    #[allow(dead_code)] // scaffold: removed by vpn-openconnect
    pub pins: BTreeMap<String, String>,
    /// scaffold: only for `login.rs`. The supervisor saves what is to be remembered.
    pub remember: bool,
    /// scaffold: only for `login.rs`. Where the tunnel reports to, and whether it may not
    /// raise a dialog of the system.
    pub tunnel: Option<(super::StageSender, bool)>,
}
impl Login {
    /// The fingerprint this server has to have.
    #[allow(dead_code)] // scaffold: removed by vpn-openconnect
    pub(super) fn pin(&self, server: &str, port: u16) -> Option<&str> {
        self.pins.get(&peer(server, port)).map(String::as_str)
    }
}

pub(crate) async fn current(store: &Store, id: &str, revision: &str) -> Result<NetworkProfile> {
    let profile = store
        .list_network_profiles()
        .await?
        .profiles
        .into_iter()
        .find(|p| p.id == id && p.revision == revision && p.spec.kind.is_vpn())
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
    scoped_key(b"rs-termix/vpn/1\0", db, binding)
}
fn passphrase_key(db: &Path, binding: &str) -> Result<String> {
    scoped_key(b"rs-termix/vpn-passphrase/1\0", db, binding)
}
fn scoped_key(scope: &[u8], db: &Path, binding: &str) -> Result<String> {
    let mut hash = Sha256::new();
    hash.update(scope);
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
    // OpenConnect entries must stay readable: nothing is added for them.
    if let Some(openvpn) = &profile.spec.openvpn {
        hash.update(b"\0openvpn");
        for remote in &openvpn.remotes {
            hash.update([0]);
            let server = serde_json::to_vec(remote).expect("a server is always valid JSON");
            hash.update(server);
        }
    }
    format!("{:x}", hash.finalize())
}

// Run only on explicit VPN keyring use, never as a side effect of listing or sync.
async fn reap(store: &Store, db: &Path) -> Result<()> {
    for (marker, binding) in store.retired_vpn_logins().await? {
        credentials::delete_vpn(&key(db, &binding)?).await?;
        store.clear_retired_vpn_login(&marker).await?;
    }
    for entry in store.retired_vpn_passphrases().await? {
        credentials::delete_vpn(&passphrase_key(db, &entry.binding)?).await?;
        store.clear_retired_vpn_passphrase(&entry.marker).await?;
    }
    Ok(())
}

/// Password, pins and key passphrase.
pub(crate) async fn forget(store: &Store, db: &Path, id: &str, revision: &str) -> Result<()> {
    let profile = current(store, id, revision).await?;
    forget_passphrase(store, db, id).await?;
    let Some(entry) = store.vpn_logins().await?.remove(id) else {
        return store.set_vpn_rejected(id, false).await;
    };
    ensure!(
        binding(&profile, &entry.marker) == entry.binding,
        "VPN profile changed. Refresh and retry."
    );
    credentials::delete_vpn(&key(db, &entry.binding)?)
        .await
        .map_err(|_| anyhow!(LOCKED))?;
    store
        .set_vpn_login(&profile, Some(&entry.marker), None)
        .await?;
    // Only now: a refused password that is still there must not be sent again.
    store.set_vpn_rejected(id, false).await?;
    let _ = reap(store, db).await;
    Ok(())
}

pub(crate) async fn forget_passphrase(store: &Store, db: &Path, id: &str) -> Result<()> {
    let Some(entry) = store.vpn_passphrase(id).await? else {
        return Ok(());
    };
    credentials::delete_vpn(&passphrase_key(db, &entry.binding)?)
        .await
        .map_err(|_| anyhow!(LOCKED))?;
    store.set_vpn_passphrase(id, None).await?;
    let _ = reap(store, db).await;
    Ok(())
}

/// A passphrase belongs to one sealed key.
async fn passphrase_binding(store: &Store, id: &str, marker: &str) -> Result<String> {
    let sealed = store.vpn_material(id).await?;
    let (_, sealed) = sealed.ok_or_else(|| anyhow!("This VPN has no key on this device"))?;
    let mut hash = Sha256::new();
    for field in [id, marker] {
        hash.update(field.as_bytes());
        hash.update([0]);
    }
    hash.update(&sealed);
    Ok(format!("{:x}", hash.finalize()))
}

pub(super) async fn passphrase(store: &Store, db: &Path, id: &str) -> Result<Option<Password>> {
    let Some(entry) = store.vpn_passphrase(id).await? else {
        return Ok(None);
    };
    ensure!(
        passphrase_binding(store, id, &entry.marker).await? == entry.binding,
        "VPN key changed"
    );
    let value = credentials::get_vpn(&passphrase_key(db, &entry.binding)?).await?;
    let passphrase = Password(value.to_string());
    passphrase.validate()?;
    Ok(Some(passphrase))
}

pub(crate) async fn remember_passphrase(
    store: &Store,
    db: &Path,
    id: &str,
    value: &Password,
) -> Result<()> {
    if matches!(passphrase(store, db, id).await, Ok(Some(saved)) if saved.0 == value.0) {
        return Ok(());
    }
    let marker = uuid::Uuid::new_v4().to_string();
    let entry = VpnPassphrase {
        binding: passphrase_binding(store, id, &marker).await?,
        marker,
    };
    let key = passphrase_key(db, &entry.binding)?;
    credentials::set_vpn(&key, &value.0).await?;
    if let Err(error) = store.set_vpn_passphrase(id, Some(&entry)).await {
        let _ = credentials::delete_vpn(&key).await;
        return Err(error);
    }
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

/// Whether [`read`] shows no dialog of the system. True if nothing was saved.
pub(super) async fn unlocked(store: &Store, db: &Path, id: &str) -> Result<bool> {
    let Some(entry) = store.vpn_logins().await?.remove(id) else {
        return Ok(true);
    };
    Ok(credentials::unlocked(&key(db, &entry.binding)?).await)
}
/// The same for [`passphrase`].
pub(super) async fn passphrase_unlocked(store: &Store, db: &Path, id: &str) -> Result<bool> {
    let Some(entry) = store.vpn_passphrase(id).await? else {
        return Ok(true);
    };
    Ok(credentials::unlocked(&passphrase_key(db, &entry.binding)?).await)
}

/// What the keyring holds for this VPN, if anything was saved.
pub(super) async fn read(
    store: &Store,
    db: &Path,
    profile: &NetworkProfile,
) -> Result<Option<Secret>> {
    let Some(entry) = store.vpn_logins().await?.remove(&profile.id) else {
        return Ok(None);
    };
    ensure!(
        binding(profile, &entry.marker) == entry.binding,
        "VPN profile changed"
    );
    let value = credentials::get_vpn(&key(db, &entry.binding)?).await?;
    // Its message can quote what it read.
    let mut saved: Secret =
        serde_json::from_str(&value).map_err(|_| anyhow!("Invalid VPN login"))?;
    ensure!(
        saved.pins.len() == usize::from(entry.pin_count)
            && saved.pins.len() <= PINS
            && saved.password.is_some() == entry.has_password,
        "Invalid VPN login"
    );
    saved.previous = Some(entry.marker);
    // The keyring may have waited for an unlock while sync changed the target.
    current(store, &profile.id, &profile.revision).await?;
    Ok(Some(saved))
}

async fn write(store: &Store, db: &Path, profile: &NetworkProfile, saved: &Secret) -> Result<()> {
    let marker = uuid::Uuid::new_v4().to_string();
    let entry = VpnLogin {
        binding: binding(profile, &marker),
        marker,
        has_password: saved.password.is_some(),
        pin_count: saved.pins.len().try_into()?,
    };
    let id = key(db, &entry.binding)?;
    let value = Zeroizing::new(serde_json::to_string(saved)?);
    credentials::set_vpn(&id, &value).await?;
    // Swap only after a successful write. A concurrent edit must not
    // attach this login to a replacement target.
    if let Err(e) = store
        .set_vpn_login(profile, saved.previous.as_deref(), Some(&entry))
        .await
    {
        let _ = credentials::delete_vpn(&id).await;
        return Err(e);
    }
    let _ = reap(store, db).await;
    Ok(())
}

/// Add to what is saved for this VPN. `profile` is the stored one.
pub(crate) async fn remember(
    store: &Store,
    db: &Path,
    profile: &NetworkProfile,
    password: Option<&Password>,
    pins: &[Pin],
) -> Result<()> {
    let mut saved = match read(store, db, profile).await {
        Ok(saved) => saved.unwrap_or_default(),
        Err(error) => {
            // Somebody deleted the item, or it cannot be read. It may be replaced only if
            // nothing in it gets lost, and a lost pin would hide a changed certificate.
            let entry = store.vpn_logins().await?.remove(&profile.id);
            let Some(entry) = entry.filter(|e| e.pin_count == 0 && password.is_some()) else {
                return Err(error);
            };
            let mut empty = Secret::default();
            empty.previous = Some(entry.marker);
            empty
        }
    };
    let mut changed = false;
    if let Some(password) = password.filter(|p| saved.password.as_ref() != Some(&p.0)) {
        saved.password.zeroize();
        saved.password = Some(password.0.clone());
        changed = true;
    }
    for pin in pins {
        let port = pin.port.ok_or_else(|| anyhow!("Unknown VPN port"))?;
        let old = saved
            .pins
            .insert(peer(&pin.server, port), pin.fingerprint.clone());
        changed |= old.as_ref() != Some(&pin.fingerprint);
    }
    ensure!(saved.pins.len() <= PINS, "Too many VPN certificates");
    if changed {
        write(store, db, profile, &saved).await?;
    }
    Ok(())
}

// scaffold: both only for `login.rs`, and removed with it.
impl Login {
    pub async fn load(&mut self) -> Result<Secret> {
        let Some(saved) = read(&self.store, &self.db, &self.profile).await? else {
            ensure!(self.password.is_some(), "No saved VPN login");
            return Ok(Secret::default());
        };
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
        Ok(saved)
    }

    pub async fn save(&self, saved: &Secret) -> Result<()> {
        if !saved.dirty {
            if saved.previous.is_some() {
                let _ = reap(&self.store, &self.db).await;
            }
            return Ok(());
        }
        write(&self.store, &self.db, &self.profile, saved).await
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rs_termix_core::NetworkKind;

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
            group: String::new(),
            os: String::new(),
            needs: vec![],
            openvpn: None,
        };
        let profile = store.save_network_profile(None, spec.clone()).await?;
        let mut login = Login {
            db: Arc::from(db.as_path()),
            store: store.clone(),
            profile: profile.clone(),
            password: None,
            passphrase: None,
            pins: Default::default(),
            remember: false,
            tunnel: None,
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

    async fn saved(kind: serde_json::Value) -> (tempfile::TempDir, Store, NetworkProfile) {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(&dir.path().join("test.db")).await.unwrap();
        let spec = serde_json::from_value(kind).unwrap();
        let profile = store.save_network_profile(None, spec).await.unwrap();
        (dir, store, profile)
    }
    fn openvpn() -> serde_json::Value {
        serde_json::json!({
            "name": "Import", "kind": "openvpn", "username": "tester",
            "openvpn": {
                "remotes": [{"host": "vpn.invalid", "port": 1194, "proto": "udp"}],
                "needs": ["ca"], "password": true, "routing": "all",
                "options": {"remote-cert-tls": "server"}
            }
        })
    }

    #[tokio::test]
    async fn openconnect_bindings_stay_and_openvpn_ones_name_the_servers() {
        let openconnect = serde_json::json!({
            "name": "Office", "kind": "openconnect", "gateway": "vpn.invalid",
            "protocol": "gp", "username": "tester"
        });
        let (_dir, _store, mut vpn) = saved(openconnect).await;
        // As released versions computed it.
        let old = |p: &NetworkProfile| {
            let mut hash = Sha256::new();
            for field in [&*p.id, "vpn.invalid", "gp", "tester", "marker"] {
                hash.update([0]);
                hash.update(field.as_bytes());
            }
            format!("{:x}", hash.finalize())
        };
        assert_eq!(binding(&vpn, "marker"), old(&vpn));
        // None of these belongs to the sign-in.
        vpn.spec.group = "Staff".into();
        vpn.spec.os = "win".into();
        vpn.spec.needs = vec!["pkcs12".into()];
        assert_eq!(binding(&vpn, "marker"), old(&vpn));

        let (_dir, _store, vpn) = saved(openvpn()).await;
        let mut other = vpn.clone();
        other.spec.openvpn.as_mut().unwrap().remotes[0].host = "other.invalid".into();
        assert_ne!(binding(&vpn, "marker"), binding(&other, "marker"));
    }

    #[tokio::test]
    async fn a_failed_forget_leaves_the_refusal() {
        let (dir, store, vpn) = saved(openvpn()).await;
        let db = dir.path().join("test.db");
        let password = Password(credentials::LOCKED.into());
        remember(&store, &db, &vpn, Some(&password), &[])
            .await
            .unwrap();
        store.set_vpn_rejected(&vpn.id, true).await.unwrap();
        let error = forget(&store, &db, &vpn.id, &vpn.revision).await;
        assert_eq!(error.unwrap_err().to_string(), LOCKED);
        assert!(read(&store, &db, &vpn).await.unwrap().is_some());
        assert!(store.vpn_options().await.unwrap()[&vpn.id].rejected);
        assert!(!unlocked(&store, &db, &vpn.id).await.unwrap());
        assert!(unlocked(&store, &db, "missing").await.unwrap());
    }

    #[tokio::test]
    async fn an_unreadable_pin_is_not_overwritten() {
        let (dir, store, vpn) = saved(openvpn()).await;
        let entry = VpnLogin {
            marker: uuid::Uuid::new_v4().to_string(),
            binding: "a".repeat(64),
            has_password: true,
            pin_count: 1,
        };
        store.set_vpn_login(&vpn, None, Some(&entry)).await.unwrap();
        let password = Password("synthetic".into());
        let db = dir.path().join("test.db");
        let result = remember(&store, &db, &vpn, Some(&password), &[]).await;
        assert!(result.is_err());
        let kept = &store.vpn_logins().await.unwrap()[&vpn.id];
        assert_eq!((kept.pin_count, &kept.marker), (1, &entry.marker));
    }

    #[tokio::test]
    async fn passwords_pins_and_passphrases_are_added_and_forgotten() {
        let (dir, store, vpn) = saved(openvpn()).await;
        let db = dir.path().join("test.db");
        let password = Password("synthetic".into());
        let pin = |port| Pin {
            server: "VPN.invalid".into(),
            port,
            fingerprint: "pin-sha256:synthetic".into(),
        };
        let add = async |password: Option<&Password>, pins: &[Pin]| {
            remember(&store, &db, &vpn, password, pins).await
        };
        add(None, &[pin(Some(443))]).await.unwrap();
        add(Some(&password), &[]).await.unwrap();
        let read_again = async || read(&store, &db, &vpn).await.unwrap();
        let both = read_again().await.unwrap();
        assert_eq!(both.password.as_deref(), Some("synthetic"));
        assert_eq!(both.pins[&peer("vpn.invalid", 443)], "pin-sha256:synthetic");
        // Without a port, a pin would match another service of the server.
        assert!(add(None, &[pin(None)]).await.is_err());
        let many: Vec<_> = (1..=8).map(|port| pin(Some(port))).collect();
        assert!(add(None, &many).await.is_err());

        // A passphrase needs a key, and goes when the key is replaced.
        assert!(
            remember_passphrase(&store, &db, &vpn.id, &password)
                .await
                .is_err()
        );
        let replace = async |fill: u8| {
            let previous = Some((&*vpn.id, &*vpn.revision));
            let change = rs_termix_core::MaterialChange::Replace {
                kinds: vec!["ca".into()],
                ciphertext: vec![fill; 50],
            };
            let spec = vpn.spec.clone();
            store
                .save_vpn(previous, spec, |_| Ok(change))
                .await
                .unwrap();
        };
        replace(1).await;
        remember_passphrase(&store, &db, &vpn.id, &password)
            .await
            .unwrap();
        let entry = store.vpn_passphrase(&vpn.id).await.unwrap().unwrap();
        let item = passphrase_key(&db, &entry.binding).unwrap();
        assert_ne!(item, key(&db, &entry.binding).unwrap());
        let found = passphrase(&store, &db, &vpn.id).await.unwrap().unwrap();
        assert_eq!(found.0, "synthetic");
        replace(2).await;
        assert!(passphrase(&store, &db, &vpn.id).await.unwrap().is_none());
        remember_passphrase(&store, &db, &vpn.id, &password)
            .await
            .unwrap();
        // The entry of the old key was deleted with the next write.
        assert!(credentials::get_vpn(&item).await.is_err());

        store.set_vpn_rejected(&vpn.id, true).await.unwrap();
        forget(&store, &db, &vpn.id, &vpn.revision).await.unwrap();
        assert!(read_again().await.is_none());
        assert!(passphrase(&store, &db, &vpn.id).await.unwrap().is_none());
        assert!(!store.vpn_options().await.unwrap()[&vpn.id].rejected);
    }
}
