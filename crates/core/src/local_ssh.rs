//! Device-local state of the built-in SSH engine: trusted host keys,
//! preferences and references to operating-system keyring entries. None of it
//! is a secret and none of it is part of a sync snapshot.
use super::{Endpoint, Store, db_error, valid_address};
use anyhow::{Result, ensure};
use sqlx::{Row, Sqlite, Transaction};
use std::collections::HashMap;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HostKey {
    pub algorithm: String,
    /// One OpenSSH public key line without a comment.
    pub public_key: String,
    pub added_at: i64,
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SshSecretRef {
    pub marker: String,
    pub binding: String,
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SshPreferences {
    pub auth: String,
    pub engine: String,
}
impl Default for SshPreferences {
    fn default() -> Self {
        Self {
            auth: "auto".into(),
            engine: "builtin".into(),
        }
    }
}

/// Detach everything whose host is gone or has a new destination. The secret is
/// unreachable from then on; its keyring entry is deleted later, on demand.
pub(super) async fn reconcile(tx: &mut Transaction<'_, Sqlite>) -> Result<()> {
    sqlx::query(
        "UPDATE local_ssh_secrets AS s SET host_id=NULL
        WHERE host_id IS NOT NULL AND NOT EXISTS (
            SELECT 1 FROM hosts h WHERE h.id=s.host_id AND s.address=h.address COLLATE BINARY
            AND s.port=h.port AND s.username=h.username)",
    )
    .execute(&mut **tx)
    .await
    .map_err(db_error)?;
    sqlx::query("DELETE FROM local_ssh_hosts WHERE host_id NOT IN (SELECT id FROM hosts)")
        .execute(&mut **tx)
        .await
        .map_err(db_error)?;
    Ok(())
}

async fn retire(tx: &mut Transaction<'_, Sqlite>, host_id: &str, kind: &str) -> Result<()> {
    sqlx::query("UPDATE local_ssh_secrets SET host_id=NULL WHERE host_id=? AND kind=?")
        .bind(host_id)
        .bind(kind)
        .execute(&mut **tx)
        .await
        .map_err(db_error)?;
    Ok(())
}

/// A passphrase belongs to one attached key and goes with it.
pub(super) async fn retire_passphrase(
    tx: &mut Transaction<'_, Sqlite>,
    host_id: &str,
) -> Result<()> {
    retire(tx, host_id, "passphrase").await
}

fn secret_ref(row: sqlx::sqlite::SqliteRow) -> Result<SshSecretRef> {
    Ok(SshSecretRef {
        marker: row.try_get("marker").map_err(db_error)?,
        binding: row.try_get("binding").map_err(db_error)?,
    })
}

const KEYS: &str = "SELECT algorithm,public_key,added_at FROM local_host_keys
    WHERE address=? AND port=? ORDER BY added_at,algorithm";

fn host_key(row: sqlx::sqlite::SqliteRow) -> Result<HostKey> {
    Ok(HostKey {
        algorithm: row.try_get("algorithm").map_err(db_error)?,
        public_key: row.try_get("public_key").map_err(db_error)?,
        added_at: row.try_get("added_at").map_err(db_error)?,
    })
}

impl Store {
    pub async fn host_keys(&self, address: &str, port: u16) -> Result<Vec<HostKey>> {
        sqlx::query(KEYS)
            .bind(address)
            .bind(port)
            .fetch_all(&self.pool)
            .await
            .map_err(db_error)?
            .into_iter()
            .map(host_key)
            .collect()
    }

    /// Fails if any different key is stored for this address and port. A changed
    /// key is accepted only after the old one was forgotten.
    pub async fn trust_host_key(
        &self,
        address: &str,
        port: u16,
        algorithm: &str,
        public_key: &str,
    ) -> Result<()> {
        ensure!(
            valid_address(address)
                && port != 0
                && !algorithm.is_empty()
                && algorithm.len() <= 128
                && !public_key.is_empty()
                && public_key.len() <= 16384
                && !public_key.chars().any(char::is_control),
            "Invalid host key"
        );
        let mut tx = self.write_tx().await?;
        let stored: Vec<HostKey> = sqlx::query(KEYS)
            .bind(address)
            .bind(port)
            .fetch_all(&mut *tx)
            .await
            .map_err(db_error)?
            .into_iter()
            .map(host_key)
            .collect::<Result<_>>()?;
        if stored
            .iter()
            .any(|k| k.algorithm == algorithm && k.public_key == public_key)
        {
            return Ok(());
        }
        ensure!(
            stored.is_empty(),
            "Another host key is already stored for this server"
        );
        sqlx::query(
            "INSERT INTO local_host_keys(address,port,algorithm,public_key,added_at)
             VALUES (?,?,?,?,unixepoch())",
        )
        .bind(address)
        .bind(port)
        .bind(algorithm)
        .bind(public_key)
        .execute(&mut *tx)
        .await
        .map_err(db_error)?;
        tx.commit().await.map_err(db_error)
    }

    pub async fn forget_host_keys(&self, address: &str, port: u16) -> Result<u64> {
        Ok(
            sqlx::query("DELETE FROM local_host_keys WHERE address=? AND port=?")
                .bind(address)
                .bind(port)
                .execute(&self.pool)
                .await
                .map_err(db_error)?
                .rows_affected(),
        )
    }

    /// The defaults if this host has no preferences of its own.
    pub async fn ssh_preferences(&self, host_id: &str) -> Result<SshPreferences> {
        let row = sqlx::query("SELECT auth,engine FROM local_ssh_hosts WHERE host_id=?")
            .bind(host_id)
            .fetch_optional(&self.pool)
            .await
            .map_err(db_error)?;
        let Some(row) = row else {
            return Ok(SshPreferences::default());
        };
        Ok(SshPreferences {
            auth: row.try_get("auth").map_err(db_error)?,
            engine: row.try_get("engine").map_err(db_error)?,
        })
    }

    /// Only hosts that differ from the defaults.
    pub async fn all_ssh_preferences(&self) -> Result<HashMap<String, SshPreferences>> {
        sqlx::query("SELECT host_id,auth,engine FROM local_ssh_hosts")
            .fetch_all(&self.pool)
            .await
            .map_err(db_error)?
            .into_iter()
            .map(|row| {
                Ok((
                    row.try_get("host_id").map_err(db_error)?,
                    SshPreferences {
                        auth: row.try_get("auth").map_err(db_error)?,
                        engine: row.try_get("engine").map_err(db_error)?,
                    },
                ))
            })
            .collect()
    }

    pub async fn set_ssh_preferences(&self, host_id: &str, value: &SshPreferences) -> Result<()> {
        let mut tx = self.write_tx().await?;
        let exists: bool = sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM hosts WHERE id=?)")
            .bind(host_id)
            .fetch_one(&mut *tx)
            .await
            .map_err(db_error)?;
        ensure!(exists, "Profile not found");
        if *value == SshPreferences::default() {
            sqlx::query("DELETE FROM local_ssh_hosts WHERE host_id=?")
                .bind(host_id)
                .execute(&mut *tx)
                .await
        } else {
            sqlx::query(
                "INSERT OR REPLACE INTO local_ssh_hosts(host_id,auth,engine) VALUES (?,?,?)",
            )
            .bind(host_id)
            .bind(&value.auth)
            .bind(&value.engine)
            .execute(&mut *tx)
            .await
        }
        .map_err(db_error)?;
        tx.commit().await.map_err(db_error)
    }

    /// Only for the exact destination the secret was saved for.
    pub async fn ssh_secret(&self, host: &Endpoint, kind: &str) -> Result<Option<SshSecretRef>> {
        sqlx::query(
            "SELECT s.marker,s.binding FROM local_ssh_secrets s JOIN hosts h ON h.id=s.host_id
             WHERE s.host_id=?1 AND s.kind=?2
             AND h.address=?3 COLLATE BINARY AND h.port=?4 AND h.username=?5
             AND s.address=?3 COLLATE BINARY AND s.port=?4 AND s.username=?5",
        )
        .bind(&host.id)
        .bind(kind)
        .bind(&host.address)
        .bind(host.port)
        .bind(&host.username)
        .fetch_optional(&self.pool)
        .await
        .map_err(db_error)?
        .map(secret_ref)
        .transpose()
    }

    /// Every (host ID, kind) with a saved secret.
    pub async fn ssh_secret_hosts(&self) -> Result<Vec<(String, String)>> {
        sqlx::query_as("SELECT host_id,kind FROM local_ssh_secrets WHERE host_id IS NOT NULL")
            .fetch_all(&self.pool)
            .await
            .map_err(db_error)
    }

    /// Replace the reference and retire the previous one in one transaction.
    pub async fn set_ssh_secret(
        &self,
        host: &Endpoint,
        kind: &str,
        entry: Option<&SshSecretRef>,
    ) -> Result<()> {
        let mut tx = self.write_tx().await?;
        let current: bool = sqlx::query_scalar(
            "SELECT EXISTS(SELECT 1 FROM hosts
             WHERE id=? AND address=? COLLATE BINARY AND port=? AND username=?)",
        )
        .bind(&host.id)
        .bind(&host.address)
        .bind(host.port)
        .bind(&host.username)
        .fetch_one(&mut *tx)
        .await
        .map_err(db_error)?;
        ensure!(current, "Saved profile changed or no longer exists");
        retire(&mut tx, &host.id, kind).await?;
        if let Some(entry) = entry {
            sqlx::query(
                "INSERT INTO local_ssh_secrets(marker,host_id,address,port,username,kind,binding)
                 VALUES (?,?,?,?,?,?,?)",
            )
            .bind(&entry.marker)
            .bind(&host.id)
            .bind(&host.address)
            .bind(host.port)
            .bind(&host.username)
            .bind(kind)
            .bind(&entry.binding)
            .execute(&mut *tx)
            .await
            .map_err(db_error)?;
        }
        tx.commit().await.map_err(db_error)
    }

    /// Keyring entries that still have to be deleted, a few at a time.
    pub async fn retired_ssh_secrets(&self) -> Result<Vec<SshSecretRef>> {
        sqlx::query("SELECT marker,binding FROM local_ssh_secrets WHERE host_id IS NULL LIMIT 8")
            .fetch_all(&self.pool)
            .await
            .map_err(db_error)?
            .into_iter()
            .map(secret_ref)
            .collect()
    }

    pub async fn clear_retired_ssh_secret(&self, marker: &str) -> Result<()> {
        sqlx::query("DELETE FROM local_ssh_secrets WHERE marker=? AND host_id IS NULL")
            .bind(marker)
            .execute(&self.pool)
            .await
            .map_err(db_error)?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Host, KeyChange, NewHost};

    fn draft(address: &str) -> NewHost {
        NewHost {
            name: "Synthetic".into(),
            address: address.into(),
            port: 22,
            username: "tester".into(),
            folder: String::new(),
            tags: vec![],
            pinned: false,
        }
    }
    fn entry(name: &str) -> SshSecretRef {
        SshSecretRef {
            marker: format!("marker-{name}"),
            binding: format!("binding-{name}"),
        }
    }
    async fn store() -> (tempfile::TempDir, Store) {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(&dir.path().join("ssh.db")).await.unwrap();
        (dir, store)
    }
    async fn retired(store: &Store) -> Vec<String> {
        let mut names: Vec<_> = store
            .retired_ssh_secrets()
            .await
            .unwrap()
            .into_iter()
            .map(|e| e.marker)
            .collect();
        names.sort();
        names
    }
    async fn both(store: &Store, host: &Host) {
        for kind in ["password", "passphrase"] {
            store
                .set_ssh_secret(&host.into(), kind, Some(&entry(kind)))
                .await
                .unwrap();
        }
    }

    #[tokio::test]
    async fn a_different_host_key_is_never_added_beside_a_stored_one() {
        let (_dir, s) = store().await;
        s.trust_host_key("One.Invalid", 22, "ssh-ed25519", "ssh-ed25519 AAAA")
            .await
            .unwrap();
        // The same key again is harmless, in any letter case of the address.
        s.trust_host_key("one.invalid", 22, "ssh-ed25519", "ssh-ed25519 AAAA")
            .await
            .unwrap();
        for (algorithm, key) in [
            ("ssh-ed25519", "ssh-ed25519 BBBB"),
            ("ssh-rsa", "ssh-rsa CCCC"),
        ] {
            assert!(
                s.trust_host_key("ONE.invalid", 22, algorithm, key)
                    .await
                    .is_err()
            );
        }
        let keys = s.host_keys("one.INVALID", 22).await.unwrap();
        assert_eq!(keys.len(), 1);
        assert_eq!(keys[0].public_key, "ssh-ed25519 AAAA");
        assert!(keys[0].added_at > 1_700_000_000);
        // Another port is another server.
        assert!(s.host_keys("one.invalid", 2222).await.unwrap().is_empty());
        s.trust_host_key("one.invalid", 2222, "ssh-rsa", "ssh-rsa CCCC")
            .await
            .unwrap();
        assert_eq!(s.forget_host_keys("one.invalid", 22).await.unwrap(), 1);
        assert_eq!(s.forget_host_keys("one.invalid", 22).await.unwrap(), 0);
        assert_eq!(s.host_keys("one.invalid", 2222).await.unwrap().len(), 1);
        s.trust_host_key("one.invalid", 22, "ssh-ed25519", "ssh-ed25519 BBBB")
            .await
            .unwrap();
        for (address, port, algorithm, key) in [
            ("bad host", 22, "a", "a b"),
            ("two.invalid", 0, "a", "a b"),
            ("two.invalid", 22, "", "a b"),
            ("two.invalid", 22, "a", "a b\nc"),
        ] {
            assert!(
                s.trust_host_key(address, port, algorithm, key)
                    .await
                    .is_err()
            );
        }
    }

    #[tokio::test]
    async fn preferences_default_validate_and_follow_the_host() {
        let (_dir, s) = store().await;
        let host = s.add_host(draft("one.invalid")).await.unwrap();
        let default = SshPreferences::default();
        assert_eq!(s.ssh_preferences(&host.id).await.unwrap(), default);
        let value = SshPreferences {
            auth: "password".into(),
            engine: "system".into(),
        };
        s.set_ssh_preferences(&host.id, &value).await.unwrap();
        assert!(s.set_ssh_preferences("missing", &value).await.is_err());
        for (auth, engine) in [("other", "builtin"), ("auto", "other")] {
            let bad = SshPreferences {
                auth: auth.into(),
                engine: engine.into(),
            };
            assert!(s.set_ssh_preferences(&host.id, &bad).await.is_err());
        }
        // Kept for a new destination.
        s.update_host(&host.id, draft("two.invalid")).await.unwrap();
        assert_eq!(s.ssh_preferences(&host.id).await.unwrap(), value);
        assert_eq!(
            s.all_ssh_preferences().await.unwrap(),
            HashMap::from([(host.id.clone(), value.clone())])
        );
        s.set_ssh_preferences(&host.id, &default).await.unwrap();
        assert!(s.all_ssh_preferences().await.unwrap().is_empty());
        s.set_ssh_preferences(&host.id, &value).await.unwrap();
        s.delete_host(&host.id).await.unwrap();
        assert!(s.all_ssh_preferences().await.unwrap().is_empty());
    }

    #[tokio::test]
    async fn replaced_and_forgotten_secrets_are_retired_until_cleared() {
        let (_dir, s) = store().await;
        let host = s.add_host(draft("one.invalid")).await.unwrap();
        let endpoint = Endpoint::from(&host);
        both(&s, &host).await;
        assert_eq!(s.ssh_secret_hosts().await.unwrap().len(), 2);
        s.set_ssh_secret(&endpoint, "password", Some(&entry("next")))
            .await
            .unwrap();
        assert_eq!(
            s.ssh_secret(&endpoint, "password").await.unwrap(),
            Some(entry("next"))
        );
        assert_eq!(retired(&s).await, ["marker-password"]);
        // Only a retired entry can be cleared.
        s.clear_retired_ssh_secret("marker-next").await.unwrap();
        s.clear_retired_ssh_secret("marker-password").await.unwrap();
        assert!(retired(&s).await.is_empty());
        s.set_ssh_secret(&endpoint, "password", None).await.unwrap();
        assert_eq!(s.ssh_secret(&endpoint, "password").await.unwrap(), None);
        assert_eq!(retired(&s).await, ["marker-next"]);
        // A stale caller neither reads nor writes for another destination.
        for change in 0..4 {
            let mut other = endpoint.clone();
            match change {
                0 => other.id = "other".into(),
                1 => other.address = "One.invalid".into(),
                2 => other.port = 2222,
                _ => other.username = "root".into(),
            }
            assert_eq!(s.ssh_secret(&other, "passphrase").await.unwrap(), None);
            assert!(
                s.set_ssh_secret(&other, "password", Some(&entry("stale")))
                    .await
                    .is_err()
            );
        }
        assert!(
            s.set_ssh_secret(&endpoint, "token", Some(&entry("kind")))
                .await
                .is_err()
        );
        for i in 0..12 {
            s.set_ssh_secret(&endpoint, "password", Some(&entry(&i.to_string())))
                .await
                .unwrap();
        }
        assert_eq!(retired(&s).await.len(), 8);
    }

    #[tokio::test]
    async fn retargeting_deleting_and_key_changes_detach_secrets() {
        let (_dir, s) = store().await;
        let host = s.add_host(draft("one.invalid")).await.unwrap();
        both(&s, &host).await;
        let mut renamed = draft("one.invalid");
        renamed.name = "Renamed".into();
        let host = s.update_host(&host.id, renamed).await.unwrap();
        assert!(retired(&s).await.is_empty());
        for change in [KeyChange::Replace(vec![1; 90]), KeyChange::Remove] {
            both_again(&s, &host).await;
            s.save_host(Some(&host.id), draft("one.invalid"), |_| Ok(change))
                .await
                .unwrap();
            let endpoint = Endpoint::from(&host);
            assert!(
                s.ssh_secret(&endpoint, "passphrase")
                    .await
                    .unwrap()
                    .is_none()
            );
            assert!(s.ssh_secret(&endpoint, "password").await.unwrap().is_some());
            assert_eq!(retired(&s).await, ["marker-passphrase"]);
        }
        both_again(&s, &host).await;
        let moved = s.update_host(&host.id, draft("two.invalid")).await.unwrap();
        assert!(s.ssh_secret_hosts().await.unwrap().is_empty());
        assert_eq!(retired(&s).await.len(), 2);
        // Moving back does not bring them back.
        s.update_host(&host.id, draft("one.invalid")).await.unwrap();
        assert!(s.ssh_secret_hosts().await.unwrap().is_empty());
        let host = s
            .update_host(&moved.id, draft("two.invalid"))
            .await
            .unwrap();
        both_again(&s, &host).await;
        s.delete_host(&host.id).await.unwrap();
        assert!(s.ssh_secret_hosts().await.unwrap().is_empty());
        assert_eq!(retired(&s).await.len(), 2);
    }
    async fn both_again(store: &Store, host: &Host) {
        sqlx::query("DELETE FROM local_ssh_secrets")
            .execute(&store.pool)
            .await
            .unwrap();
        both(store, host).await;
    }

    #[tokio::test]
    async fn nothing_here_syncs_and_sync_detaches_changed_destinations() {
        let (_dir, s) = store().await;
        let host = s.add_host(draft("one.invalid")).await.unwrap();
        let (before, _) = s.sync_state("repo").await.unwrap();
        let tick = s.sync_tick().await.unwrap();
        s.trust_host_key("one.invalid", 22, "ssh-ed25519", "ssh-ed25519 AAAA")
            .await
            .unwrap();
        let preferences = SshPreferences {
            auth: "agent".into(),
            engine: "system".into(),
        };
        s.set_ssh_preferences(&host.id, &preferences).await.unwrap();
        both(&s, &host).await;
        let (after, _) = s.sync_state("repo").await.unwrap();
        assert_eq!(before, after);
        assert_eq!(s.sync_tick().await.unwrap(), tick);

        // Sync rewrites every host. Unchanged destinations keep their state.
        let mut profiles = after.profiles().to_vec();
        profiles[0].name = "Renamed elsewhere".into();
        let renamed = rs_termix_sync::Snapshot::new(profiles.clone()).unwrap();
        s.apply_sync("repo", &after, None, &renamed, b"base")
            .await
            .unwrap();
        assert_eq!(s.ssh_secret_hosts().await.unwrap().len(), 2);
        assert_eq!(s.ssh_preferences(&host.id).await.unwrap(), preferences);

        profiles[0].port = 2222;
        let moved = rs_termix_sync::Snapshot::new(profiles).unwrap();
        let (local, _) = s.sync_state("repo").await.unwrap();
        s.apply_sync("repo", &local, Some(b"base"), &moved, b"next")
            .await
            .unwrap();
        assert!(s.ssh_secret_hosts().await.unwrap().is_empty());
        assert_eq!(retired(&s).await.len(), 2);
        assert_eq!(s.ssh_preferences(&host.id).await.unwrap(), preferences);
        assert_eq!(s.host_keys("one.invalid", 22).await.unwrap().len(), 1);
    }
}
