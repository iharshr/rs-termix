//! Device-local workspace arrangements. No commands, session output, secrets or drafts.
use super::{Endpoint, Store, db_error};
use anyhow::{Result, ensure};
use serde::{Deserialize, Serialize};
use sqlx::SqlitePool;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub enum LayoutTab {
    Dashboard,
    Files(Endpoint),
    Scripts(Endpoint),
    Terminal(Endpoint),
    Account,
    Docker,
    Projects,
    Network,
    Mcp,
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Layout {
    pub tabs: Vec<LayoutTab>,
    pub visible: Vec<usize>,
    pub stacked: bool,
    pub split: f32,
    pub cross: f32,
    pub assistant: bool,
}

impl Layout {
    fn validate(&self) -> Result<()> {
        ensure!(
            self.tabs.len() <= 100
                && self.tabs.first() == Some(&LayoutTab::Dashboard)
                && (1..=4).contains(&self.visible.len())
                && self
                    .visible
                    .iter()
                    .enumerate()
                    .all(|(pos, i)| *i < self.tabs.len() && !self.visible[..pos].contains(i))
                && (0.2..=0.8).contains(&self.split)
                && (0.2..=0.8).contains(&self.cross),
            "Invalid workspace layout"
        );
        Ok(())
    }
}

pub(super) async fn init(pool: &SqlitePool) -> Result<()> {
    sqlx::query(
        "CREATE TABLE IF NOT EXISTS local_layouts(name TEXT PRIMARY KEY, layout TEXT NOT NULL)",
    )
    .execute(pool)
    .await
    .map_err(db_error)?;
    Ok(())
}

impl Store {
    pub async fn layout_names(&self) -> Result<Vec<String>> {
        sqlx::query_scalar("SELECT name FROM local_layouts ORDER BY name COLLATE NOCASE LIMIT 32")
            .fetch_all(&self.pool)
            .await
            .map_err(db_error)
    }

    pub async fn save_layout(&self, name: &str, layout: &Layout) -> Result<()> {
        ensure!(
            !name.trim().is_empty() && name.len() <= 96 && !name.chars().any(char::is_control),
            "Invalid layout name"
        );
        layout.validate()?;
        let data = serde_json::to_string(layout)?;
        ensure!(data.len() <= 131072, "Layout too large");
        let saved = sqlx::query("INSERT INTO local_layouts(name,layout) SELECT ?1,?2
            WHERE (SELECT COUNT(*) FROM local_layouts)<32 OR EXISTS(SELECT 1 FROM local_layouts WHERE name=?1)
            ON CONFLICT(name) DO UPDATE SET layout=excluded.layout")
            .bind(name.trim()).bind(data).execute(&self.pool).await.map_err(db_error)?;
        ensure!(saved.rows_affected() == 1, "Remove a saved layout first");
        Ok(())
    }

    pub async fn load_layout(&self, name: &str) -> Result<Layout> {
        let data: String = sqlx::query_scalar(
            "SELECT layout FROM local_layouts WHERE name=? AND length(layout)<=131072",
        )
        .bind(name)
        .fetch_one(&self.pool)
        .await
        .map_err(db_error)?;
        let layout: Layout = serde_json::from_str(&data)?;
        layout.validate()?;
        Ok(layout)
    }

    pub async fn delete_layout(&self, name: &str) -> Result<()> {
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
