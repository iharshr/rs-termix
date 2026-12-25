//! Device-local state of network profiles: options, reviews, sealed certificates and
//! keys, and references to key passphrases in the OS keyring. The profile itself syncs.
//! Nothing here does, and nothing here is a readable secret.
use super::{NetworkSpec, Store, db_error, network::stored_spec, vpn_material::Material};
use anyhow::{Result, anyhow, ensure};
use serde::{Deserialize, Serialize};
use sqlx::{Row, Sqlite, Transaction};
use std::collections::{BTreeSet, HashMap};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct VpnOptions {
    pub reconnect: bool,
    pub on_launch: bool,
    /// [`NetworkSpec::approval`] of what the user last reviewed here, or empty.
    pub approved: String,
    /// That profile as JSON, to name what a sync changed. May be from a newer release.
    pub approved_spec: String,
    /// The VPN refused the saved password.
    pub rejected: bool,
}
impl Default for VpnOptions {
    fn default() -> Self {
        Self {
            reconnect: true,
            on_launch: false,
            approved: String::new(),
            approved_spec: String::new(),
            rejected: false,
        }
    }
}

/// What a save does to the sealed certificates and keys.
pub enum MaterialChange {
    Keep,
    Remove,
    Replace {
        /// Names of [`Material`], in any order.
        kinds: Vec<String>,
        ciphertext: Vec<u8>,
    },
}
impl MaterialChange {
    pub(super) fn validate(&self) -> Result<()> {
        if let Self::Replace { kinds, ciphertext } = self {
            ensure!(
                !kinds.is_empty()
                    && kinds.iter().all(|k| Material::from_name(k).is_some())
                    && kinds.iter().collect::<BTreeSet<_>>().len() == kinds.len()
                    && (40..=200_000).contains(&ciphertext.len()),
                "Invalid encrypted certificates"
            );
        }
        Ok(())
    }
}

/// A device-only pointer to a key passphrase in the OS keyring.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct VpnPassphrase {
    pub marker: String,
    pub binding: String,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct DesktopSettings {
    /// `auto`, `background` or `quit`.
    pub on_close: String,
    pub notify: bool,
}

async fn run(tx: &mut Transaction<'_, Sqlite>, sql: &'static str, id: &str) -> Result<()> {
    sqlx::query(sql)
        .bind(id)
        .execute(&mut **tx)
        .await
        .map_err(db_error)?;
    Ok(())
}

/// Detach everything whose profile is gone. Keyring entries are deleted later, on demand.
pub(super) async fn reconcile(tx: &mut Transaction<'_, Sqlite>) -> Result<()> {
    // One query each: a future that holds `sqlx::raw_sql` cannot be spawned.
    for sql in [
        "DELETE FROM local_vpn_options WHERE profile_id NOT IN (SELECT id FROM network_profiles)",
        "DELETE FROM local_vpn_material WHERE profile_id NOT IN (SELECT id FROM network_profiles)",
        "UPDATE local_vpn_passphrases SET profile_id=NULL WHERE profile_id IS NOT NULL
            AND profile_id NOT IN (SELECT profile_id FROM local_vpn_material)",
        "UPDATE local_vpn_logins SET profile_id=NULL WHERE profile_id IS NOT NULL AND NOT EXISTS (
            SELECT 1 FROM network_profiles p
            WHERE p.id=local_vpn_logins.profile_id AND p.revision=local_vpn_logins.revision)",
    ] {
        sqlx::query(sql)
            .execute(&mut **tx)
            .await
            .map_err(db_error)?;
    }
    Ok(())
}

/// A profile has a new revision. Its sign-in stays only for the same VPN; certificates and
/// keys stay for the same kind, because the server still has to prove itself to them.
pub(super) async fn carry(
    tx: &mut Transaction<'_, Sqlite>,
    id: &str,
    (old, before): (&str, &NetworkSpec),
    (new, after): (&str, &NetworkSpec),
) -> Result<()> {
    if before.same_vpn(after) {
        sqlx::query("UPDATE local_vpn_logins SET revision=? WHERE profile_id=? AND revision=?")
            .bind(new)
            .bind(id)
            .bind(old)
            .execute(&mut **tx)
            .await
            .map_err(db_error)?;
    } else {
        run(
            tx,
            "UPDATE local_vpn_logins SET profile_id=NULL WHERE profile_id=?",
            id,
        )
        .await?;
        run(
            tx,
            "UPDATE local_vpn_options SET rejected=0 WHERE profile_id=?",
            id,
        )
        .await?;
    }
    if before.kind != after.kind {
        change_material(tx, id, MaterialChange::Remove).await?;
    }
    if !after.kind.is_vpn() {
        run(
            tx,
            "UPDATE local_vpn_options SET on_launch=0 WHERE profile_id=?",
            id,
        )
        .await?;
    }
    Ok(())
}

/// Sync gave an equal record another ID. Sealed data is bound to the old one, so only the
/// options and the review move.
pub(super) async fn rename(tx: &mut Transaction<'_, Sqlite>, old: &str, new: &str) -> Result<()> {
    sqlx::query("UPDATE OR IGNORE local_vpn_options SET profile_id=? WHERE profile_id=?")
        .bind(new)
        .bind(old)
        .execute(&mut **tx)
        .await
        .map_err(db_error)?;
    Ok(())
}

/// A passphrase belongs to one key and goes with it.
async fn retire_passphrase(tx: &mut Transaction<'_, Sqlite>, id: &str) -> Result<()> {
    run(
        tx,
        "UPDATE local_vpn_passphrases SET profile_id=NULL WHERE profile_id=?",
        id,
    )
    .await
}

pub(super) async fn change_material(
    tx: &mut Transaction<'_, Sqlite>,
    id: &str,
    change: MaterialChange,
) -> Result<()> {
    if matches!(change, MaterialChange::Keep) {
        return Ok(());
    }
    retire_passphrase(tx, id).await?;
    run(tx, "DELETE FROM local_vpn_material WHERE profile_id=?", id).await?;
    if let MaterialChange::Replace {
        mut kinds,
        ciphertext,
    } = change
    {
        kinds.sort();
        sqlx::query("INSERT INTO local_vpn_material(profile_id,kinds,ciphertext) VALUES (?,?,?)")
            .bind(id)
            .bind(serde_json::to_string(&kinds)?)
            .bind(ciphertext)
            .execute(&mut **tx)
            .await
            .map_err(db_error)?;
    }
    Ok(())
}

pub(super) async fn approve(
    tx: &mut Transaction<'_, Sqlite>,
    id: &str,
    spec: &NetworkSpec,
) -> Result<()> {
    sqlx::query(
        "INSERT INTO local_vpn_options(profile_id,approved,approved_spec) VALUES (?,?,?)
         ON CONFLICT(profile_id) DO UPDATE SET
         approved=excluded.approved, approved_spec=excluded.approved_spec",
    )
    .bind(id)
    .bind(spec.approval())
    .bind(serde_json::to_string(spec)?)
    .execute(&mut **tx)
    .await
    .map_err(db_error)?;
    Ok(())
}

/// The stored profile, or an error if it is gone or not a VPN.
async fn vpn(tx: &mut Transaction<'_, Sqlite>, id: &str) -> Result<()> {
    let spec = stored(tx, id).await?;
    ensure!(spec.kind.is_vpn(), "Not a VPN profile");
    Ok(())
}
async fn stored(tx: &mut Transaction<'_, Sqlite>, id: &str) -> Result<NetworkSpec> {
    let spec: Option<String> = sqlx::query_scalar("SELECT spec FROM network_profiles WHERE id=?")
        .bind(id)
        .fetch_optional(&mut **tx)
        .await
        .map_err(db_error)?;
    stored_spec(&spec.ok_or_else(|| anyhow!("VPN profile changed. Refresh before continuing."))?)
}

fn kinds(json: &str) -> Result<Vec<String>> {
    serde_json::from_str(json).map_err(|_| anyhow!("Invalid stored certificates"))
}

impl Store {
    /// Every profile that has a row. The others have [`VpnOptions::default`].
    pub async fn vpn_options(&self) -> Result<HashMap<String, VpnOptions>> {
        sqlx::query("SELECT * FROM local_vpn_options")
            .fetch_all(&self.pool)
            .await
            .map_err(db_error)?
            .into_iter()
            .map(|r| {
                Ok((
                    r.try_get("profile_id").map_err(db_error)?,
                    VpnOptions {
                        reconnect: r.try_get("reconnect").map_err(db_error)?,
                        on_launch: r.try_get("on_launch").map_err(db_error)?,
                        approved: r.try_get("approved").map_err(db_error)?,
                        approved_spec: r.try_get("approved_spec").map_err(db_error)?,
                        rejected: r.try_get("rejected").map_err(db_error)?,
                    },
                ))
            })
            .collect()
    }

    /// Turning `on_launch` on takes it from the profile that had it.
    pub async fn set_vpn_options(&self, id: &str, reconnect: bool, on_launch: bool) -> Result<()> {
        let mut tx = self.write_tx().await?;
        vpn(&mut tx, id).await?;
        if on_launch {
            run(
                &mut tx,
                "UPDATE local_vpn_options SET on_launch=0 WHERE on_launch=1 AND profile_id<>?",
                id,
            )
            .await?;
        }
        sqlx::query(
            "INSERT INTO local_vpn_options(profile_id,reconnect,on_launch) VALUES (?,?,?)
             ON CONFLICT(profile_id) DO UPDATE SET
             reconnect=excluded.reconnect, on_launch=excluded.on_launch",
        )
        .bind(id)
        .bind(reconnect)
        .bind(on_launch)
        .execute(&mut *tx)
        .await
        .map_err(db_error)?;
        tx.commit().await.map_err(db_error)
    }

    /// Record that the user reviewed exactly this version of a stored profile.
    pub async fn approve_network(&self, id: &str, spec: &NetworkSpec) -> Result<()> {
        let mut tx = self.write_tx().await?;
        ensure!(
            stored(&mut tx, id).await? == *spec,
            "Network profile changed. Refresh before continuing."
        );
        approve(&mut tx, id, spec).await?;
        tx.commit().await.map_err(db_error)
    }

    pub async fn set_vpn_rejected(&self, id: &str, rejected: bool) -> Result<()> {
        let mut tx = self.write_tx().await?;
        vpn(&mut tx, id).await?;
        sqlx::query(
            "INSERT INTO local_vpn_options(profile_id,rejected) VALUES (?,?)
             ON CONFLICT(profile_id) DO UPDATE SET rejected=excluded.rejected",
        )
        .bind(id)
        .bind(rejected)
        .execute(&mut *tx)
        .await
        .map_err(db_error)?;
        tx.commit().await.map_err(db_error)
    }

    /// The sorted kinds and the sealed bundle.
    pub async fn vpn_material(&self, id: &str) -> Result<Option<(Vec<String>, Vec<u8>)>> {
        let row: Option<(String, Vec<u8>)> =
            sqlx::query_as("SELECT kinds,ciphertext FROM local_vpn_material WHERE profile_id=?")
                .bind(id)
                .fetch_optional(&self.pool)
                .await
                .map_err(db_error)?;
        row.map(|(names, ciphertext)| Ok((kinds(&names)?, ciphertext)))
            .transpose()
    }

    /// What each profile has on this device, without unlocking anything.
    pub async fn vpn_material_kinds(&self) -> Result<HashMap<String, Vec<String>>> {
        let rows: Vec<(String, String)> =
            sqlx::query_as("SELECT profile_id,kinds FROM local_vpn_material")
                .fetch_all(&self.pool)
                .await
                .map_err(db_error)?;
        rows.into_iter()
            .map(|(id, names)| Ok((id, kinds(&names)?)))
            .collect()
    }

    /// Profiles whose login, passphrase or sealed material is bound to their ID. Pass them
    /// to a sync as `DeviceData::network_logins`, or it may replace that ID.
    pub async fn vpn_device_profiles(&self) -> Result<BTreeSet<String>> {
        let ids: Vec<String> = sqlx::query_scalar(
            "SELECT profile_id FROM local_vpn_material
             UNION SELECT profile_id FROM local_vpn_logins WHERE profile_id IS NOT NULL
             UNION SELECT profile_id FROM local_vpn_passphrases WHERE profile_id IS NOT NULL",
        )
        .fetch_all(&self.pool)
        .await
        .map_err(db_error)?;
        Ok(ids.into_iter().collect())
    }

    pub async fn vpn_passphrase(&self, id: &str) -> Result<Option<VpnPassphrase>> {
        let row: Option<(String, String)> =
            sqlx::query_as("SELECT marker,binding FROM local_vpn_passphrases WHERE profile_id=?")
                .bind(id)
                .fetch_optional(&self.pool)
                .await
                .map_err(db_error)?;
        Ok(row.map(|(marker, binding)| VpnPassphrase { marker, binding }))
    }

    /// Replace the reference and retire the previous one in one transaction. Needs stored
    /// material, because the passphrase belongs to its key.
    pub async fn set_vpn_passphrase(&self, id: &str, entry: Option<&VpnPassphrase>) -> Result<()> {
        let mut tx = self.write_tx().await?;
        vpn(&mut tx, id).await?;
        retire_passphrase(&mut tx, id).await?;
        if let Some(entry) = entry {
            let exists: bool = sqlx::query_scalar(
                "SELECT EXISTS(SELECT 1 FROM local_vpn_material WHERE profile_id=?)",
            )
            .bind(id)
            .fetch_one(&mut *tx)
            .await
            .map_err(db_error)?;
            ensure!(exists, "This VPN has no key on this device");
            ensure!(
                uuid::Uuid::parse_str(&entry.marker).is_ok()
                    && entry.binding.len() == 64
                    && entry.binding.bytes().all(|b| b.is_ascii_hexdigit()),
                "Invalid VPN passphrase marker"
            );
            sqlx::query(
                "INSERT INTO local_vpn_passphrases(marker,profile_id,binding) VALUES (?,?,?)",
            )
            .bind(&entry.marker)
            .bind(id)
            .bind(&entry.binding)
            .execute(&mut *tx)
            .await
            .map_err(db_error)?;
        }
        tx.commit().await.map_err(db_error)
    }

    /// Keyring entries that still have to be deleted, a few at a time.
    pub async fn retired_vpn_passphrases(&self) -> Result<Vec<VpnPassphrase>> {
        let rows: Vec<(String, String)> = sqlx::query_as(
            "SELECT marker,binding FROM local_vpn_passphrases WHERE profile_id IS NULL LIMIT 8",
        )
        .fetch_all(&self.pool)
        .await
        .map_err(db_error)?;
        Ok(rows
            .into_iter()
            .map(|(marker, binding)| VpnPassphrase { marker, binding })
            .collect())
    }

    pub async fn clear_retired_vpn_passphrase(&self, marker: &str) -> Result<()> {
        sqlx::query("DELETE FROM local_vpn_passphrases WHERE marker=? AND profile_id IS NULL")
            .bind(marker)
            .execute(&self.pool)
            .await
            .map_err(db_error)?;
        Ok(())
    }

    pub async fn desktop_settings(&self) -> Result<DesktopSettings> {
        let (on_close, notify) =
            sqlx::query_as("SELECT on_close,notify FROM local_desktop WHERE id=1")
                .fetch_one(&self.pool)
                .await
                .map_err(db_error)?;
        Ok(DesktopSettings { on_close, notify })
    }

    pub async fn set_desktop_settings(&self, value: &DesktopSettings) -> Result<()> {
        ensure!(
            ["auto", "background", "quit"].contains(&value.on_close.as_str()),
            "Invalid desktop settings"
        );
        sqlx::query("UPDATE local_desktop SET on_close=?,notify=? WHERE id=1")
            .bind(&value.on_close)
            .bind(value.notify)
            .execute(&self.pool)
            .await
            .map_err(db_error)?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::NetworkProfile;
    use rs_termix_sync::{Network, Settings, Snapshot};
    use uuid::Uuid;

    fn spec(name: &str) -> NetworkSpec {
        serde_json::from_value(serde_json::json!({
            "name": name, "kind": "openvpn", "username": "user@corp.invalid",
            "openvpn": {
                "remotes": [{"host": "vpn.invalid", "port": 1194, "proto": "udp"}],
                "needs": ["ca", "cert", "key"], "password": true, "routing": "all",
                "options": {"remote-cert-tls": "server"}
            }
        }))
        .unwrap()
    }
    fn openconnect(name: &str) -> NetworkSpec {
        serde_json::from_value(serde_json::json!({
            "name": name, "kind": "openconnect", "gateway": "vpn.invalid", "protocol": "gp"
        }))
        .unwrap()
    }
    fn sealed(fill: u8) -> MaterialChange {
        MaterialChange::Replace {
            kinds: vec!["key".into(), "ca".into(), "cert".into()],
            ciphertext: vec![fill; 50],
        }
    }
    fn passphrase() -> VpnPassphrase {
        VpnPassphrase {
            marker: Uuid::new_v4().to_string(),
            binding: "ab".repeat(32),
        }
    }
    async fn store() -> (tempfile::TempDir, Store) {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(&dir.path().join("vpn.db")).await.unwrap();
        (dir, store)
    }
    async fn save(store: &Store, name: &str) -> NetworkProfile {
        store
            .save_vpn(None, spec(name), |_| Ok(sealed(1)))
            .await
            .unwrap()
    }
    async fn sign_in(store: &Store, profile: &NetworkProfile) {
        let login = crate::VpnLogin {
            marker: Uuid::new_v4().to_string(),
            binding: "a".repeat(64),
            has_password: true,
            pin_count: 0,
        };
        store
            .set_vpn_login(profile, None, Some(&login))
            .await
            .unwrap();
    }
    fn with(snapshot: &Snapshot, networks: Vec<Network>) -> Snapshot {
        Snapshot::with_workspace(
            snapshot.profiles().to_vec(),
            snapshot.bookmarks().clone(),
            snapshot.scripts().to_vec(),
            networks,
            Settings::default(),
        )
        .unwrap()
    }
    /// Apply `networks` as if another device had published them.
    async fn receive(store: &Store, networks: Vec<Network>) {
        let (local, base) = store.sync_state("repo").await.unwrap();
        let merged = with(&local, networks);
        store
            .apply_sync("repo", &local, base.as_deref(), &merged, b"base")
            .await
            .unwrap();
    }

    #[tokio::test]
    async fn options_have_one_launch_profile_and_follow_their_profile() {
        let (_dir, s) = store().await;
        let a = save(&s, "A").await;
        let b = s
            .save_network_profile(None, openconnect("B"))
            .await
            .unwrap();
        s.set_vpn_options(&a.id, false, true).await.unwrap();
        s.set_vpn_options(&b.id, true, true).await.unwrap();
        let options = s.vpn_options().await.unwrap();
        assert!(!options[&a.id].on_launch && !options[&a.id].reconnect);
        assert!(options[&b.id].on_launch && options[&b.id].reconnect);
        assert_eq!(options[&a.id].approved, a.spec.approval());
        s.set_vpn_rejected(&a.id, true).await.unwrap();
        assert!(s.vpn_options().await.unwrap()[&a.id].rejected);
        // Setting options keeps the review and the other way round.
        s.set_vpn_options(&a.id, true, false).await.unwrap();
        s.approve_network(&a.id, &a.spec).await.unwrap();
        let expected = VpnOptions {
            approved: a.spec.approval(),
            approved_spec: serde_json::to_string(&a.spec).unwrap(),
            rejected: true,
            ..Default::default()
        };
        assert_eq!(s.vpn_options().await.unwrap()[&a.id], expected);

        assert!(s.set_vpn_options("missing", true, true).await.is_err());
        assert!(s.set_vpn_rejected("missing", true).await.is_err());
        assert!(s.vpn_options().await.unwrap()[&b.id].on_launch);
        s.remove_network_profile(&b.id, &b.revision).await.unwrap();
        assert_eq!(s.vpn_options().await.unwrap().len(), 1);

        let host = s
            .add_host(crate::NewHost {
                name: "SSH".into(),
                address: "ssh.invalid".into(),
                port: 22,
                username: "tester".into(),
                folder: String::new(),
                tags: vec![],
                pinned: false,
            })
            .await
            .unwrap();
        let mut tunnel = openconnect("Proxy");
        tunnel.kind = crate::NetworkKind::Dynamic;
        tunnel.host = Some((&host).into());
        tunnel.listen_port = 1080;
        tunnel.gateway.clear();
        tunnel.protocol.clear();
        let tunnel = s.save_network_profile(None, tunnel).await.unwrap();
        // A tunnel is reviewed like a VPN, but has no VPN options.
        assert_eq!(
            s.vpn_options().await.unwrap()[&tunnel.id].approved,
            tunnel.spec.approval()
        );
        assert!(s.set_vpn_options(&tunnel.id, true, true).await.is_err());
        assert!(
            s.save_vpn(None, tunnel.spec, |_| panic!("sealed for a tunnel"))
                .await
                .is_err()
        );
    }

    #[tokio::test]
    async fn material_is_saved_with_its_profile_or_not_at_all() {
        let (_dir, s) = store().await;
        let mut sealed_for = String::new();
        let a = s
            .save_vpn(None, spec("A"), |id| {
                sealed_for = id.to_owned();
                Ok(sealed(1))
            })
            .await
            .unwrap();
        assert_eq!(sealed_for, a.id);
        let names = ["ca", "cert", "key"].map(str::to_owned).to_vec();
        assert_eq!(
            s.vpn_material(&a.id).await.unwrap(),
            Some((names.clone(), vec![1; 50]))
        );
        assert_eq!(s.vpn_material_kinds().await.unwrap()[&a.id], names);
        assert_eq!(s.vpn_material("missing").await.unwrap(), None);
        s.set_vpn_passphrase(&a.id, Some(&passphrase()))
            .await
            .unwrap();

        // Adding files changes nothing that syncs.
        let tick = s.sync_tick().await.unwrap();
        let previous = Some((a.id.as_str(), a.revision.as_str()));
        let same = s
            .save_vpn(previous, a.spec.clone(), |_| Ok(sealed(2)))
            .await
            .unwrap();
        assert_eq!(same, a);
        assert_eq!(s.sync_tick().await.unwrap(), tick);
        assert_eq!(s.vpn_material(&a.id).await.unwrap().unwrap().1, [2; 50]);
        // The old key's passphrase does not outlive it.
        assert_eq!(s.vpn_passphrase(&a.id).await.unwrap(), None);
        assert_eq!(s.retired_vpn_passphrases().await.unwrap().len(), 1);

        let bad = |kinds: &[&str], size: usize| MaterialChange::Replace {
            kinds: kinds.iter().map(|k| (*k).to_owned()).collect(),
            ciphertext: vec![0; size],
        };
        for change in [
            bad(&[], 50),
            bad(&["plugin"], 50),
            bad(&["ca", "ca"], 50),
            bad(&["ca"], 39),
            bad(&["ca"], 200_001),
        ] {
            assert!(s.save_vpn(None, spec("B"), |_| Ok(change)).await.is_err());
        }
        let largest = bad(&["ca"], crate::vpn_material::BUNDLE_MAX + 40);
        s.save_vpn(None, spec("Large"), |_| Ok(largest))
            .await
            .unwrap();
        // A failed seal, a taken name and a stale revision leave everything as it was.
        assert!(
            s.save_vpn(None, spec("B"), |_| Err(anyhow!("no device key")))
                .await
                .is_err()
        );
        assert!(
            s.save_vpn(None, spec("A"), |_| Ok(sealed(3)))
                .await
                .is_err()
        );
        assert!(
            s.save_vpn(Some((&a.id, "stale")), spec("C"), |_| Ok(sealed(3)))
                .await
                .is_err()
        );
        assert_eq!(s.vpn_material(&a.id).await.unwrap().unwrap().1, [2; 50]);
        assert_eq!(s.vpn_material_kinds().await.unwrap().len(), 2);

        s.save_vpn(previous, a.spec.clone(), |_| Ok(MaterialChange::Remove))
            .await
            .unwrap();
        assert_eq!(s.vpn_material(&a.id).await.unwrap(), None);
        // Another kind of VPN cannot use the old files.
        let a = s
            .save_vpn(previous, a.spec.clone(), |_| Ok(sealed(4)))
            .await
            .unwrap();
        s.save_network_profile(Some((&a.id, &a.revision)), openconnect("A"))
            .await
            .unwrap();
        assert_eq!(s.vpn_material(&a.id).await.unwrap(), None);
    }

    #[tokio::test]
    async fn passphrases_are_retired_until_cleared() {
        let (_dir, s) = store().await;
        let a = save(&s, "A").await;
        let first = passphrase();
        s.set_vpn_passphrase(&a.id, Some(&first)).await.unwrap();
        assert_eq!(s.vpn_passphrase(&a.id).await.unwrap(), Some(first.clone()));
        let second = passphrase();
        s.set_vpn_passphrase(&a.id, Some(&second)).await.unwrap();
        assert_eq!(
            s.retired_vpn_passphrases().await.unwrap(),
            vec![first.clone()]
        );
        // Only a retired entry can be cleared.
        s.clear_retired_vpn_passphrase(&second.marker)
            .await
            .unwrap();
        s.clear_retired_vpn_passphrase(&first.marker).await.unwrap();
        assert!(s.retired_vpn_passphrases().await.unwrap().is_empty());
        assert_eq!(s.vpn_passphrase(&a.id).await.unwrap(), Some(second.clone()));
        for (marker, binding) in [("x", "ab".repeat(32)), (&first.marker, "ab".into())] {
            let bad = VpnPassphrase {
                marker: marker.into(),
                binding,
            };
            assert!(s.set_vpn_passphrase(&a.id, Some(&bad)).await.is_err());
        }
        assert_eq!(s.vpn_passphrase(&a.id).await.unwrap(), Some(second.clone()));
        let b = s.save_network_profile(None, spec("B")).await.unwrap();
        assert!(
            s.set_vpn_passphrase(&b.id, Some(&passphrase()))
                .await
                .is_err()
        );
        s.remove_network_profile(&a.id, &a.revision).await.unwrap();
        assert_eq!(s.retired_vpn_passphrases().await.unwrap(), vec![second]);
        assert!(s.vpn_material_kinds().await.unwrap().is_empty());
        assert_eq!(s.vpn_options().await.unwrap().len(), 1);
    }

    #[tokio::test]
    async fn sync_keeps_material_but_never_a_review() {
        let (_dir, s) = store().await;
        let a = save(&s, "A").await;
        sign_in(&s, &a).await;
        s.set_vpn_passphrase(&a.id, Some(&passphrase()))
            .await
            .unwrap();
        s.set_vpn_options(&a.id, false, true).await.unwrap();
        s.set_vpn_rejected(&a.id, true).await.unwrap();
        assert_eq!(
            s.vpn_device_profiles().await.unwrap(),
            BTreeSet::from([a.id.clone()])
        );
        let (local, _) = s.sync_state("repo").await.unwrap();
        assert_eq!(local.version(), 5);
        let json = String::from_utf8(local.to_json().unwrap()).unwrap();
        for private in ["approved", "onLaunch", "ciphertext", "marker"] {
            assert!(!json.contains(private));
        }
        let reviewed = |options: &HashMap<String, VpnOptions>, spec: &NetworkSpec| {
            options[&a.id].approved == spec.approval()
        };
        let current = async || s.list_network_profiles().await.unwrap().profiles[0].clone();

        // A new name elsewhere: nothing to review, and the sign-in stays.
        let mut networks = local.networks().to_vec();
        networks[0].spec.name = "Renamed".into();
        receive(&s, networks.clone()).await;
        assert!(reviewed(
            &s.vpn_options().await.unwrap(),
            &current().await.spec
        ));
        assert_eq!(s.vpn_logins().await.unwrap().len(), 1);

        // The server check removed elsewhere: same VPN, but a review is needed.
        let openvpn = networks[0].spec.openvpn.as_mut().unwrap();
        openvpn.options.clear();
        openvpn.unchecked = true;
        receive(&s, networks.clone()).await;
        let options = s.vpn_options().await.unwrap();
        let profile = current().await;
        assert!(!reviewed(&options, &profile.spec));
        let before: NetworkSpec = serde_json::from_str(&options[&a.id].approved_spec).unwrap();
        assert!(before == a.spec);
        assert!(options[&a.id].on_launch && options[&a.id].rejected);
        assert_eq!(s.vpn_logins().await.unwrap().len(), 1);
        assert!(s.vpn_material(&a.id).await.unwrap().is_some());
        // Only for exactly what is stored.
        assert!(s.approve_network(&a.id, &a.spec).await.is_err());
        s.approve_network(&a.id, &profile.spec).await.unwrap();
        assert!(reviewed(&s.vpn_options().await.unwrap(), &profile.spec));

        // Another server: the password belongs to the old one, the CA still decides.
        networks[0].spec.openvpn.as_mut().unwrap().remotes[0].host = "other.invalid".into();
        receive(&s, networks.clone()).await;
        assert!(s.vpn_logins().await.unwrap().is_empty());
        assert_eq!(s.retired_vpn_logins().await.unwrap().len(), 1);
        assert!(s.vpn_passphrase(&a.id).await.unwrap().is_some());
        let options = s.vpn_options().await.unwrap();
        assert!(!reviewed(&options, &current().await.spec) && !options[&a.id].rejected);
        // Saving it here is a review.
        let profile = current().await;
        s.save_network_profile(Some((&profile.id, &profile.revision)), profile.spec.clone())
            .await
            .unwrap();
        assert!(reviewed(&s.vpn_options().await.unwrap(), &profile.spec));

        // Removed elsewhere.
        receive(&s, vec![]).await;
        assert!(s.vpn_options().await.unwrap().is_empty());
        assert!(s.vpn_material_kinds().await.unwrap().is_empty());
        assert_eq!(s.retired_vpn_passphrases().await.unwrap().len(), 1);
        // The same ID again brings nothing back.
        receive(&s, networks).await;
        assert!(s.vpn_options().await.unwrap().is_empty());
        assert_eq!(s.vpn_passphrase(&a.id).await.unwrap(), None);
    }

    #[tokio::test]
    async fn two_devices_and_an_old_snapshot_converge() {
        let (_a, a) = store().await;
        let (_b, b) = store().await;
        // What an earlier release published.
        let old = Snapshot::from_json(
            br#"{"scripts":[],"networks":[{"id":"11111111-2222-4333-8444-555555555555","spec":{"name":"Old","kind":"openconnect","host":null,"listenPort":0,"target":"","targetPort":0,"gateway":"vpn.invalid","protocol":"gp","username":"u"}}],"settings":{"railPinned":false,"sidebarOpen":true,"splitStacked":false,"sidebarWidth":290},"version":3,"profiles":[],"bookmarks":{}}"#,
        )
        .unwrap();
        for device in [&a, &b] {
            receive(device, old.networks().to_vec()).await;
            // It arrived through sync, so nobody has reviewed it here.
            assert!(device.vpn_options().await.unwrap().is_empty());
            let read = device.sync_state("repo").await.unwrap().0;
            assert_eq!(read.version(), 3);
            assert_eq!(read.to_json().unwrap(), old.to_json().unwrap());
        }
        let new = save(&a, "New").await;
        let published = a.sync_state("repo").await.unwrap().0;
        assert_eq!(published.version(), 5);
        let published = Snapshot::from_json(&published.to_json().unwrap()).unwrap();
        let ours = b.sync_state("repo").await.unwrap().0;
        let merged = rs_termix_sync::merge(&old, &ours, &published)
            .unwrap()
            .into_snapshot()
            .unwrap();
        receive(&b, merged.networks().to_vec()).await;
        assert_eq!(b.sync_state("repo").await.unwrap().0, published);
        let copy = b.list_network_profiles().await.unwrap().profiles;
        let copy = copy.iter().find(|p| p.id == new.id).unwrap();
        assert!(copy.spec == new.spec);
        // The files stay on the first device.
        assert!(b.vpn_material_kinds().await.unwrap().is_empty());
        assert!(b.vpn_options().await.unwrap().is_empty());
        assert_eq!(b.workspace_counts().await.unwrap().vpns, 2);
    }

    #[tokio::test]
    async fn an_equal_record_under_a_published_id_keeps_its_review() {
        let (_dir, s) = store().await;
        let a = s.save_network_profile(None, spec("A")).await.unwrap();
        s.set_vpn_options(&a.id, false, true).await.unwrap();
        assert!(s.vpn_device_profiles().await.unwrap().is_empty());
        let mut networks = s.sync_state("repo").await.unwrap().0.networks().to_vec();
        networks[0].id = Uuid::new_v4().to_string();
        let mut similar = networks[0].clone();
        similar.id = Uuid::new_v4().to_string();
        similar.spec.name = "Similar".into();
        receive(&s, vec![networks[0].clone(), similar.clone()]).await;
        let options = s.vpn_options().await.unwrap();
        assert_eq!(options.len(), 1);
        let kept = &options[&networks[0].id];
        assert_eq!(kept.approved, a.spec.approval());
        assert!(kept.on_launch && !kept.reconnect);
    }

    #[tokio::test]
    async fn desktop_settings_are_checked_and_local() {
        let (_dir, s) = store().await;
        let tick = s.sync_tick().await.unwrap();
        let mut value = s.desktop_settings().await.unwrap();
        assert_eq!((value.on_close.as_str(), value.notify), ("auto", true));
        value.on_close = "background".into();
        value.notify = false;
        s.set_desktop_settings(&value).await.unwrap();
        assert_eq!(s.desktop_settings().await.unwrap(), value);
        let bad = DesktopSettings {
            on_close: "explode".into(),
            notify: true,
        };
        assert!(s.set_desktop_settings(&bad).await.is_err());
        assert_eq!(s.desktop_settings().await.unwrap(), value);
        assert_eq!(s.sync_tick().await.unwrap(), tick);
    }
}
