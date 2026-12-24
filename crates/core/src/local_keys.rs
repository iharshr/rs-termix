//! Device-local encrypted identities. The portable Host and sync snapshots
//! deliberately have no credential field, reference or private path.
use super::{Endpoint, Host, NewHost, Store, db_error, insert, validate};
use anyhow::{Result, ensure};
use sqlx::{Sqlite, SqlitePool, Transaction};
use std::collections::HashSet;

pub enum KeyChange {
    Keep,
    Remove,
    Replace(Vec<u8>),
}

pub(super) async fn init(pool: &SqlitePool) -> Result<()> {
    // Sync temporarily rebuilds the catalog. Reconcile after the final insert
    // instead of cascading a transient deletion to the device credentials.
    sqlx::query(
        "CREATE TABLE IF NOT EXISTS local_ssh_keys (
        host_id TEXT PRIMARY KEY, address TEXT NOT NULL, port INTEGER NOT NULL,
        username TEXT NOT NULL, ciphertext BLOB NOT NULL
    )",
    )
    .execute(pool)
    .await
    .map_err(db_error)?;
    Ok(())
}

pub(super) async fn reconcile(tx: &mut Transaction<'_, Sqlite>) -> Result<()> {
    sqlx::query(
        "DELETE FROM local_ssh_keys AS k WHERE NOT EXISTS (
        SELECT 1 FROM hosts h WHERE h.id=k.host_id AND k.address=h.address COLLATE BINARY
        AND k.port=h.port AND k.username=h.username
    )",
    )
    .execute(&mut **tx)
    .await
    .map_err(db_error)?;
    Ok(())
}

impl Store {
    /// Seal only once the final host ID is known. A bad key or failed update
    /// rolls back the entire edit, including bookmark and script invalidation.
    pub async fn save_host(
        &self,
        id: Option<&str>,
        draft: NewHost,
        key: impl FnOnce(&Host) -> Result<KeyChange> + Send,
    ) -> Result<Host> {
        validate(&draft)?;
        let mut tx = self.pool.begin().await.map_err(db_error)?;
        let host = if let Some(id) = id {
            let host = Self::update_in(&mut tx, id, draft).await?;
            reconcile(&mut tx).await?;
            host
        } else {
            insert(&mut tx, draft).await?
        };
        match key(&host)? {
            KeyChange::Keep => {}
            KeyChange::Remove => {
                sqlx::query("DELETE FROM local_ssh_keys WHERE host_id=?")
                    .bind(&host.id)
                    .execute(&mut *tx)
                    .await
                    .map_err(db_error)?;
            }
            KeyChange::Replace(ciphertext) => {
                ensure!(
                    (40..=66000).contains(&ciphertext.len()),
                    "Invalid encrypted identity"
                );
                sqlx::query(
                    "INSERT OR REPLACE INTO local_ssh_keys
                    (host_id,address,port,username,ciphertext) VALUES (?,?,?,?,?)",
                )
                .bind(&host.id)
                .bind(&host.address)
                .bind(host.port)
                .bind(&host.username)
                .bind(ciphertext)
                .execute(&mut *tx)
                .await
                .map_err(db_error)?;
            }
        }
        tx.commit().await.map_err(db_error)?;
        Ok(host)
    }

    pub async fn has_private_key(&self, id: &str) -> Result<bool> {
        sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM local_ssh_keys WHERE host_id=?)")
            .bind(id)
            .fetch_one(&self.pool)
            .await
            .map_err(db_error)
    }

    pub async fn private_key_hosts(&self) -> Result<HashSet<String>> {
        Ok(sqlx::query_scalar("SELECT host_id FROM local_ssh_keys")
            .fetch_all(&self.pool)
            .await
            .map_err(db_error)?
            .into_iter()
            .collect())
    }

    /// Recheck the reviewed host and retrieve its optional identity in one read.
    /// A removed or retargeted profile is never treated as an agent-only host.
    pub async fn encrypted_identity(&self, host: &Endpoint) -> Result<Option<Vec<u8>>> {
        sqlx::query_scalar(
            "SELECT k.ciphertext FROM hosts h
            LEFT JOIN local_ssh_keys k ON k.host_id=h.id
            WHERE h.id=? AND h.address=? COLLATE BINARY AND h.port=? AND h.username=?",
        )
        .bind(&host.id)
        .bind(&host.address)
        .bind(host.port)
        .bind(&host.username)
        .fetch_one(&self.pool)
        .await
        .map_err(db_error)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn draft(name: &str, address: &str) -> NewHost {
        NewHost {
            name: name.into(),
            address: address.into(),
            username: "tester".into(),
            port: 22,
            folder: String::new(),
            tags: vec![],
            pinned: false,
        }
    }

    #[tokio::test]
    async fn sync_retains_local_keys_only_for_unchanged_destinations() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(&dir.path().join("sync.db")).await.unwrap();
        let host = store
            .save_host(None, draft("Test", "one.invalid"), |_| {
                Ok(KeyChange::Replace(vec![8; 90]))
            })
            .await
            .unwrap();
        let (snapshot, _) = store.sync_state("repo").await.unwrap();
        store
            .apply_sync("repo", &snapshot, None, &snapshot, b"base")
            .await
            .unwrap();
        assert_eq!(
            store
                .encrypted_identity(&Endpoint::from(&host))
                .await
                .unwrap(),
            Some(vec![8; 90])
        );
        let mut profiles = snapshot.profiles().to_vec();
        profiles[0].username = "changed".into();
        let changed = rs_termix_sync::Snapshot::new(profiles).unwrap();
        store
            .apply_sync("repo", &snapshot, Some(b"base"), &changed, b"new")
            .await
            .unwrap();
        assert!(!store.has_private_key(&host.id).await.unwrap());
    }

    #[tokio::test]
    async fn credentials_follow_metadata_only_and_failed_writes_roll_back() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(&dir.path().join("test.db")).await.unwrap();
        let host = store
            .save_host(None, draft("Test", "one.invalid"), |_| {
                Ok(KeyChange::Replace(vec![7; 90]))
            })
            .await
            .unwrap();
        let endpoint = Endpoint::from(&host);
        assert!(store.has_private_key(&host.id).await.unwrap());
        let result = store
            .save_host(Some(&host.id), draft("Other", "two.invalid"), |_| {
                anyhow::bail!("sealing failed")
            })
            .await;
        assert!(result.is_err());
        store
            .update_host(&host.id, draft("Updated", "one.invalid"))
            .await
            .unwrap();
        assert_eq!(
            store.encrypted_identity(&endpoint).await.unwrap(),
            Some(vec![7; 90])
        );
        store
            .update_host(&host.id, draft("Changed", "two.invalid"))
            .await
            .unwrap();
        assert!(store.encrypted_identity(&endpoint).await.is_err());
        store
            .update_host(&host.id, draft("Back", "one.invalid"))
            .await
            .unwrap();
        assert_eq!(store.encrypted_identity(&endpoint).await.unwrap(), None);
        store
            .save_host(Some(&host.id), draft("Back", "one.invalid"), |_| {
                Ok(KeyChange::Replace(vec![9; 90]))
            })
            .await
            .unwrap();
        store.delete_host(&host.id).await.unwrap();
        assert!(store.private_key_hosts().await.unwrap().is_empty());
    }
}
