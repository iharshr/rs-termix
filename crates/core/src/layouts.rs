//! Named layouts are portable. The opt-in desktop resume slot is device-local.
use super::{Store, db_error};
use anyhow::{Result, ensure};
pub use rs_termix_sync::{Layout, LayoutTab};
use sqlx::{SqliteConnection, SqlitePool};
use std::collections::BTreeMap;

const MAX_LAYOUT_BYTES: usize = 128 * 1024;

pub(super) async fn init(pool: &SqlitePool) -> Result<()> {
    // Reuse existing desktop saves, including databases created before layout sync.
    sqlx::query(
        "CREATE TABLE IF NOT EXISTS local_layouts(name TEXT PRIMARY KEY, layout TEXT NOT NULL)",
    )
    .execute(pool)
    .await
    .map_err(db_error)?;
    sqlx::query(
        "CREATE TABLE IF NOT EXISTS layout_state(
            id INTEGER PRIMARY KEY CHECK(id=1),
            synced INTEGER NOT NULL DEFAULT 0,
            restore INTEGER NOT NULL DEFAULT 0,
            last_workspace TEXT
        )",
    )
    .execute(pool)
    .await
    .map_err(db_error)?;
    Ok(())
}

fn encode(layout: &Layout) -> Result<String> {
    layout.validate()?;
    let data = serde_json::to_string(layout)?;
    ensure!(data.len() <= MAX_LAYOUT_BYTES, "Layout too large");
    Ok(data)
}

fn decode(data: &str) -> Result<Layout> {
    ensure!(data.len() <= MAX_LAYOUT_BYTES, "Layout too large");
    let layout: Layout = serde_json::from_str(data)?;
    layout.validate()?;
    Ok(layout)
}

// Read on the caller's connection so the sync snapshot and stale-check see
// exactly the same transaction as profiles, scripts and preferences.
pub(super) async fn read_all(conn: &mut SqliteConnection) -> Result<BTreeMap<String, Layout>> {
    let rows: Vec<(String, String)> =
        sqlx::query_as("SELECT name, layout FROM local_layouts LIMIT 33")
            .fetch_all(conn)
            .await
            .map_err(db_error)?;
    ensure!(rows.len() <= 32, "Too many saved layouts");
    rows.into_iter()
        .map(|(name, data)| {
            Layout::validate_name(&name)?;
            Ok((name, decode(&data)?))
        })
        .collect()
}

pub(super) async fn snapshot(
    conn: &mut SqliteConnection,
    workspace: rs_termix_sync::Snapshot,
) -> Result<rs_termix_sync::Snapshot> {
    let layouts = read_all(conn).await?;
    // An empty v4 list can be a deliberate deletion of the last layout.
    // Legacy clients with no layout history can continue publishing v3.
    let synced: bool =
        sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM layout_state WHERE synced=1)")
            .fetch_one(&mut *conn)
            .await
            .map_err(db_error)?;
    if synced || !layouts.is_empty() {
        Ok(workspace.with_layouts(layouts)?)
    } else {
        Ok(workspace)
    }
}

pub(super) async fn apply(
    conn: &mut SqliteConnection,
    merged: &rs_termix_sync::Snapshot,
    local: &rs_termix_sync::Snapshot,
) -> Result<()> {
    if !merged.has_layout_data() {
        return Ok(());
    }
    sqlx::query(
        "INSERT INTO layout_state(id,synced) VALUES(1,1)
                 ON CONFLICT(id) DO UPDATE SET synced=1 WHERE synced=0",
    )
    .execute(&mut *conn)
    .await
    .map_err(db_error)?;
    for name in local.layouts().keys() {
        if !merged.layouts().contains_key(name) {
            sqlx::query("DELETE FROM local_layouts WHERE name=?")
                .bind(name)
                .execute(&mut *conn)
                .await
                .map_err(db_error)?;
        }
    }
    for (name, layout) in merged.layouts() {
        if local.layouts().get(name) != Some(layout) {
            sqlx::query(
                "INSERT INTO local_layouts(name,layout) VALUES(?,?)
                         ON CONFLICT(name) DO UPDATE SET layout=excluded.layout",
            )
            .bind(name)
            .bind(encode(layout)?)
            .execute(&mut *conn)
            .await
            .map_err(db_error)?;
        }
    }
    Ok(())
}

impl Store {
    pub async fn desktop_startup(&self) -> Result<(bool, Option<Layout>)> {
        let row: Option<(bool, Option<String>)> =
            sqlx::query_as("SELECT restore,last_workspace FROM layout_state WHERE id=1")
                .fetch_optional(&self.pool)
                .await
                .map_err(db_error)?;
        let Some((true, data)) = row else {
            return Ok((false, None));
        };
        // A malformed resume slot must not prevent the user opening the app.
        Ok((true, data.as_deref().and_then(|value| decode(value).ok())))
    }

    pub async fn save_desktop_startup(&self, enabled: bool, layout: Option<&Layout>) -> Result<()> {
        let data = if enabled {
            layout.map(encode).transpose()?
        } else {
            None
        };
        sqlx::query("INSERT INTO layout_state(id,restore,last_workspace) VALUES(1,?,?)
                     ON CONFLICT(id) DO UPDATE SET restore=excluded.restore,last_workspace=excluded.last_workspace")
            .bind(enabled).bind(data).execute(&self.pool).await.map_err(db_error)?;
        Ok(())
    }

    pub async fn record_desktop_exit(&self, layout: &Layout) -> Result<()> {
        // A window closing later cannot undo opt-out in another window.
        sqlx::query("UPDATE layout_state SET last_workspace=? WHERE id=1 AND restore=1")
            .bind(encode(layout)?)
            .execute(&self.pool)
            .await
            .map_err(db_error)?;
        Ok(())
    }

    pub async fn list_layouts(&self) -> Result<BTreeMap<String, Layout>> {
        let mut conn = self.pool.acquire().await.map_err(db_error)?;
        read_all(&mut conn).await
    }

    pub async fn layout_names(&self) -> Result<Vec<String>> {
        sqlx::query_scalar("SELECT name FROM local_layouts ORDER BY name COLLATE NOCASE LIMIT 32")
            .fetch_all(&self.pool)
            .await
            .map_err(db_error)
    }

    pub async fn save_layout(&self, name: &str, layout: &Layout) -> Result<()> {
        self.put_layout(name, layout, true).await
    }

    /// Migration is create-only, even if an automatic pull races the request.
    pub async fn import_layout(&self, name: &str, layout: &Layout) -> Result<()> {
        self.put_layout(name, layout, false).await
    }

    async fn put_layout(&self, name: &str, layout: &Layout, overwrite: bool) -> Result<()> {
        let name = name.trim();
        Layout::validate_name(name)?;
        let data = encode(layout)?;
        let mut tx = self
            .pool
            .begin_with("BEGIN IMMEDIATE")
            .await
            .map_err(db_error)?;
        let existing: Option<String> =
            sqlx::query_scalar("SELECT layout FROM local_layouts WHERE name=?")
                .bind(name)
                .fetch_optional(&mut *tx)
                .await
                .map_err(db_error)?;
        if let Some(prior) = existing {
            if overwrite && prior != data {
                sqlx::query("UPDATE local_layouts SET layout=? WHERE name=?")
                    .bind(data)
                    .bind(name)
                    .execute(&mut *tx)
                    .await
                    .map_err(db_error)?;
            }
        } else {
            let saved = sqlx::query(
                "INSERT INTO local_layouts(name,layout) SELECT ?,?
                WHERE (SELECT COUNT(*) FROM local_layouts)<32",
            )
            .bind(name)
            .bind(data)
            .execute(&mut *tx)
            .await
            .map_err(db_error)?;
            ensure!(saved.rows_affected() == 1, "Remove a saved layout first");
        }
        tx.commit().await.map_err(db_error)
    }

    pub async fn load_layout(&self, name: &str) -> Result<Layout> {
        let data: String = sqlx::query_scalar(
            "SELECT layout FROM local_layouts WHERE name=? AND length(layout)<=131072",
        )
        .bind(name)
        .fetch_one(&self.pool)
        .await
        .map_err(db_error)?;
        decode(&data)
    }

    pub async fn delete_layout(&self, name: &str) -> Result<()> {
        Layout::validate_name(name)?;
        sqlx::query("DELETE FROM local_layouts WHERE name=?")
            .bind(name)
            .execute(&self.pool)
            .await
            .map_err(db_error)?;
        Ok(())
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[tokio::test]
    async fn only_named_changes_advance_sync_and_last_deletion_survives_reopening() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("layouts.db");
        let store = Store::open(&path).await.unwrap();
        let repo = "test/repo";
        let before = store.sync_state(repo).await.unwrap();
        assert_eq!(before.0.version(), 3);
        let tick = store.sync_tick().await.unwrap();
        let mut layout = Layout {
            tabs: vec![LayoutTab::Dashboard, LayoutTab::Network],
            visible: vec![1, 0],
            stacked: true,
            split: 0.6,
            cross: 0.35,
            assistant: false,
        };
        assert_eq!(store.desktop_startup().await.unwrap(), (false, None));
        store.record_desktop_exit(&layout).await.unwrap();
        assert_eq!(store.desktop_startup().await.unwrap(), (false, None));
        store
            .save_desktop_startup(true, Some(&layout))
            .await
            .unwrap();
        layout.assistant = true;
        store.record_desktop_exit(&layout).await.unwrap();
        assert_eq!(store.sync_state(repo).await.unwrap(), before);
        assert_eq!(store.sync_tick().await.unwrap(), tick);
        store.save_layout("Daily", &layout).await.unwrap();
        let named_tick = store.sync_tick().await.unwrap();
        assert!(named_tick > tick);
        store.save_layout("Daily", &layout).await.unwrap();
        let mut old = layout.clone();
        old.split = 0.4;
        store.import_layout("Daily", &old).await.unwrap();
        assert_eq!(store.sync_tick().await.unwrap(), named_tick);
        let current = store.sync_state(repo).await.unwrap().0;
        assert_eq!(current.version(), 4);
        assert_eq!(current.layouts()["Daily"], layout);
        assert!(
            store
                .apply_sync(repo, &before.0, None, &before.0, b"old")
                .await
                .is_err()
        );
        store
            .apply_sync(repo, &current, None, &current, b"base")
            .await
            .unwrap();
        assert_eq!(store.sync_tick().await.unwrap(), named_tick);
        store.delete_layout("Daily").await.unwrap();
        assert!(store.sync_tick().await.unwrap() > named_tick);
        let second = Store::open(&path).await.unwrap();
        let deleted = second.sync_state(repo).await.unwrap().0;
        assert_eq!(deleted.version(), 4);
        assert!(deleted.layouts().is_empty());
        assert_eq!(
            second.desktop_startup().await.unwrap(),
            (true, Some(layout.clone()))
        );
        second.save_desktop_startup(false, None).await.unwrap();
        store.record_desktop_exit(&layout).await.unwrap();
        assert_eq!(second.desktop_startup().await.unwrap(), (false, None));
        let cleared: Option<String> = sqlx::query_scalar("SELECT last_workspace FROM layout_state")
            .fetch_one(&second.pool)
            .await
            .unwrap();
        assert!(cleared.is_none());
        assert_eq!(second.sync_state(repo).await.unwrap().0, deleted);
    }

    #[tokio::test]
    async fn local_layout_round_trip_and_invalid_selection() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("test.db");
        let store = Store::open(&path).await.unwrap();
        let mut layout = Layout {
            tabs: vec![
                LayoutTab::Dashboard,
                LayoutTab::Projects,
                LayoutTab::Network,
                LayoutTab::Mcp,
            ],
            visible: vec![1, 3, 0, 2],
            stacked: false,
            split: 0.55,
            cross: 0.45,
            assistant: true,
        };
        store.save_layout("Daily", &layout).await.unwrap();
        let reopened = Store::open(&path).await.unwrap();
        assert_eq!(reopened.layout_names().await.unwrap(), ["Daily"]);
        let recovered = reopened.load_layout("Daily").await.unwrap();
        assert_eq!(recovered.visible, layout.visible);
        assert_eq!(recovered.tabs, layout.tabs);
        layout.visible = vec![0, 0];
        assert!(store.save_layout("Daily", &layout).await.is_err());
        layout.visible = vec![2];
        reopened.save_layout("Daily", &layout).await.unwrap();
        assert_eq!(store.load_layout("Daily").await.unwrap().visible, [2]);
        reopened.delete_layout("Daily").await.unwrap();
        assert!(store.layout_names().await.unwrap().is_empty());
    }
}
