//! Local opt-in marker. Tokens, sync passphrases and account details live outside SQLite.
use super::{Store, db_error};
use anyhow::{Result, ensure};

impl Store {
    /// A known vault must never be silently replaced when access is lost.
    pub async fn has_sync_base(&self, repo: &str) -> Result<bool> {
        sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM sync_bases WHERE repo=?)")
            .bind(repo)
            .fetch_one(&self.pool)
            .await
            .map_err(db_error)
    }

    /// A random ID binds an opt-in keychain entry to this installation.
    pub async fn remembered_device(&self) -> Result<Option<String>> {
        let exists: bool = sqlx::query_scalar(
            "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type='table' AND name='sync_device')",
        )
        .fetch_one(&self.pool)
        .await
        .map_err(db_error)?;
        if !exists {
            return Ok(None);
        }
        let key: Option<String> = sqlx::query_scalar("SELECT device FROM sync_device WHERE id=1")
            .fetch_optional(&self.pool)
            .await
            .map_err(db_error)?;
        if let Some(s) = &key {
            ensure!(uuid::Uuid::parse_str(s).is_ok(), "Invalid device marker");
        }
        Ok(key)
    }

    /// Only change the marker if another runtime has not replaced it.
    pub async fn set_remembered_device(&self, old: Option<&str>, new: Option<&str>) -> Result<()> {
        if let Some(s) = new {
            ensure!(uuid::Uuid::parse_str(s).is_ok(), "Invalid device marker");
        }
        let mut tx = self
            .pool
            .begin_with("BEGIN IMMEDIATE")
            .await
            .map_err(db_error)?;
        sqlx::query("CREATE TABLE IF NOT EXISTS sync_device (id INTEGER PRIMARY KEY CHECK(id=1), device TEXT NOT NULL)")
            .execute(&mut *tx).await.map_err(db_error)?;
        let current: Option<String> =
            sqlx::query_scalar("SELECT device FROM sync_device WHERE id=1")
                .fetch_optional(&mut *tx)
                .await
                .map_err(db_error)?;
        ensure!(
            current.as_deref() == old,
            "Saved account changed on this device. Restart before continuing."
        );
        if let Some(key) = new {
            sqlx::query("INSERT OR REPLACE INTO sync_device(id,device) VALUES(1,?)")
                .bind(key)
                .execute(&mut *tx)
                .await
                .map_err(db_error)?;
        } else {
            sqlx::query("DELETE FROM sync_device")
                .execute(&mut *tx)
                .await
                .map_err(db_error)?;
        }
        tx.commit().await.map_err(db_error)
    }
}
