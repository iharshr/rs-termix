//! Read-only projections shared by the assistant preview and local MCP clients.
use super::{Host, Store, db_error, host_from_row};
use anyhow::Result;
use serde::Serialize;
use sqlx::sqlite::{SqliteConnectOptions, SqlitePoolOptions};
use std::path::Path;

#[derive(Debug, Serialize, PartialEq, Eq)]
pub struct WorkspaceCounts {
    pub hosts: i64,
    pub bookmarks: i64,
    pub scripts: i64,
    pub tunnels: i64,
    pub vpns: i64,
}

impl Store {
    /// Open an existing workspace without running startup migrations or taking a write lock.
    pub async fn open_read_only(path: &Path) -> Result<Self> {
        let pool = SqlitePoolOptions::new()
            .max_connections(1)
            .connect_with(SqliteConnectOptions::new().filename(path).read_only(true))
            .await
            .map_err(db_error)?;
        Ok(Self { pool })
    }

    /// One consistent snapshot. No user-supplied names, addresses, paths or script bodies
    /// cross the SQLite boundary, including when preparing context for a provider.
    pub async fn workspace_counts(&self) -> Result<WorkspaceCounts> {
        let (hosts, bookmarks, scripts, tunnels, vpns) = sqlx::query_as(
            "SELECT (SELECT COUNT(*) FROM hosts),
                    (SELECT COUNT(*) FROM directory_bookmarks),
                    (SELECT COUNT(*) FROM host_scripts),
                    COUNT(*) FILTER (WHERE json_extract(spec,'$.kind') IN ('local','remote','dynamic')),
                    COUNT(*) FILTER (WHERE json_extract(spec,'$.kind')='openconnect')
             FROM network_profiles",
        )
        .fetch_one(&self.pool).await.map_err(db_error)?;
        Ok(WorkspaceCounts {
            hosts,
            bookmarks,
            scripts,
            tunnels,
            vpns,
        })
    }

    /// Literal, case-insensitive (SQLite ASCII) search. A wildcard is just another character.
    pub async fn search_hosts(&self, query: &str, limit: u16) -> Result<Vec<Host>> {
        let rows = sqlx::query(
            "SELECT * FROM hosts
             WHERE instr(lower(name), lower(?1)) OR instr(lower(address), lower(?1))
             ORDER BY pinned DESC, name COLLATE NOCASE, id LIMIT ?2",
        )
        .bind(query)
        .bind(i64::from(limit))
        .fetch_all(&self.pool)
        .await
        .map_err(db_error)?;
        rows.into_iter().map(host_from_row).collect()
    }
}
