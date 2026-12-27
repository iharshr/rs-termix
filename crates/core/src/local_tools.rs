//! Device-local choices for Files, Docker, Monitor and Projects. None of it is a
//! secret and none of it is part of a sync snapshot, an AI draft or MCP.
//!
//! A choice for a host ends when its destination `username@address:port`
//! changes. The rows carry that destination, except the file endpoints, which
//! carry only the address: `before_change` covers their port and username.
use super::{Endpoint, Store, db_error, valid_address, valid_directory, valid_username};
use anyhow::{Result, anyhow, ensure};
use serde::Deserialize;
use sqlx::{Row, Sqlite, Transaction};

const MAX_MONITORED: i64 = 32;
const MAX_COMPOSE_PROJECTS: i64 = 100;
const MAX_COMPOSE_FILES: usize = 32;
const MAX_USERNAME: usize = 256;
/// Room for a path of 4096 bytes with JSON escapes.
const MAX_ENGINE: usize = 9000;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FileProtocol {
    Ftps,
    Ftp,
}
impl FileProtocol {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Ftps => "ftps",
            Self::Ftp => "ftp",
        }
    }
    pub fn from_name(name: &str) -> Option<Self> {
        [Self::Ftps, Self::Ftp]
            .into_iter()
            .find(|protocol| protocol.as_str() == name)
    }
}

/// How Files reaches a host that does not use SFTP.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FileEndpoint {
    pub protocol: FileProtocol,
    pub port: u16,
    /// Empty: the username of the host.
    pub username: String,
    /// The user accepted FTP without encryption for this address and port. The
    /// caller clears it when the port changes.
    pub plain_accepted: bool,
}
impl FileEndpoint {
    fn valid(&self) -> bool {
        self.port != 0
            && self.username.len() <= MAX_USERNAME
            && !self.username.chars().any(char::is_control)
    }
}

/// A Compose project that was used here, kept while it has no containers.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ComposeProject {
    /// The resolved address of its Docker engine.
    pub endpoint: String,
    pub project: String,
    /// Absolute. Empty only while the files are unknown.
    pub directory: String,
    /// Absolute paths in the order Compose reads them. Empty if unknown.
    pub files: Vec<String>,
    /// Set by the store in Unix seconds, ignored when saving.
    pub used_at: i64,
}
impl ComposeProject {
    fn valid(&self) -> bool {
        valid_directory(&self.endpoint)
            && valid_project(&self.project)
            && (absolute(&self.directory) || self.directory.is_empty() && self.files.is_empty())
            && self.files.len() <= MAX_COMPOSE_FILES
            && self.files.iter().all(|file| absolute(file))
    }
}

/// The stored form of an engine choice, as JSON.
#[derive(Deserialize)]
#[serde(tag = "kind", rename_all = "lowercase", deny_unknown_fields)]
enum DockerChoice {
    // With braces, because serde ignores unknown fields of a unit variant.
    Auto {},
    Context { name: String },
    Socket { path: String },
}

fn valid_engine(json: &str) -> bool {
    json.len() <= MAX_ENGINE
        && match serde_json::from_str(json) {
            Ok(DockerChoice::Auto {}) => true,
            Ok(DockerChoice::Context { name }) => valid_name(&name, b"_.+-"),
            Ok(DockerChoice::Socket { path }) => {
                valid_directory(&path)
                    && ["/", "unix:///", "npipe:///"]
                        .iter()
                        .any(|start| path.starts_with(start))
            }
            Err(_) => false,
        }
}
/// ASCII letters, digits and, after the first character, the given signs.
fn valid_name(name: &str, signs: &[u8]) -> bool {
    name.len() <= 128
        && name.starts_with(|c: char| c.is_ascii_alphanumeric())
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || signs.contains(&b))
}
fn valid_project(name: &str) -> bool {
    valid_name(name, b"_.-") && !name.bytes().any(|b| b.is_ascii_uppercase())
}
fn absolute(path: &str) -> bool {
    valid_directory(path)
        && (path.starts_with('/') || cfg!(windows) && std::path::Path::new(path).is_absolute())
}
/// One spelling, so that equal fingerprints compare equal.
fn fingerprint(sha256: &str) -> Result<String> {
    ensure!(
        sha256.len() == 64 && sha256.bytes().all(|b| b.is_ascii_hexdigit()),
        "Invalid certificate fingerprint"
    );
    Ok(sha256.to_ascii_lowercase())
}
fn check_server(address: &str, port: u16) -> Result<()> {
    ensure!(
        valid_address(address) && port != 0,
        "Invalid server address"
    );
    Ok(())
}
fn check_path(path: &str) -> Result<()> {
    ensure!(valid_directory(path), "Unsupported project path");
    Ok(())
}

fn destination(host: &Endpoint) -> String {
    format!("{}@{}:{}", host.username, host.address, host.port)
}
/// Host ID and destination of a row. Both are empty for this device.
fn key(host: Option<&Endpoint>) -> (&str, String) {
    host.map_or(("", String::new()), |host| (&host.id, destination(host)))
}

/// Refuse a choice for a host that is gone or has another destination by now.
async fn ensure_current(tx: &mut Transaction<'_, Sqlite>, host: &Endpoint) -> Result<()> {
    let current: bool = sqlx::query_scalar(
        "SELECT EXISTS(SELECT 1 FROM hosts
         WHERE id=? AND address=? COLLATE BINARY AND port=? AND username=?)",
    )
    .bind(&host.id)
    .bind(&host.address)
    .bind(host.port)
    .bind(&host.username)
    .fetch_one(&mut **tx)
    .await
    .map_err(db_error)?;
    // An empty ID would name the rows of this device.
    ensure!(
        current && !host.id.is_empty(),
        "Saved profile changed or no longer exists"
    );
    Ok(())
}

/// Run before a host gets this port and username, here or by sync: a file
/// endpoint does not store them, so `reconcile` cannot see that they changed.
/// Without this, an empty FTP username would silently mean another account.
pub(super) async fn before_change(
    tx: &mut Transaction<'_, Sqlite>,
    host_id: &str,
    port: u16,
    username: &str,
) -> Result<()> {
    sqlx::query(
        "DELETE FROM local_file_endpoints WHERE host_id=?1 AND EXISTS (
            SELECT 1 FROM hosts WHERE id=?1 AND (port<>?2 OR username<>?3))",
    )
    .bind(host_id)
    .bind(port)
    .bind(username)
    .execute(&mut **tx)
    .await
    .map_err(db_error)?;
    Ok(())
}

/// Forget what was chosen for a host that is gone or has a new destination.
/// Certificate pins belong to an address, and an empty host ID to this device.
pub(super) async fn reconcile(tx: &mut Transaction<'_, Sqlite>) -> Result<()> {
    for sql in [
        "DELETE FROM local_file_endpoints AS t WHERE NOT EXISTS (
            SELECT 1 FROM hosts h WHERE h.id=t.host_id AND t.address=h.address COLLATE BINARY)",
        "DELETE FROM local_monitored_hosts AS t WHERE NOT EXISTS (
            SELECT 1 FROM hosts h WHERE h.id=t.host_id
            AND t.destination=h.username||'@'||h.address||':'||h.port)",
        "DELETE FROM local_docker_engines AS t WHERE host_id<>'' AND NOT EXISTS (
            SELECT 1 FROM hosts h WHERE h.id=t.host_id
            AND t.destination=h.username||'@'||h.address||':'||h.port)",
        "DELETE FROM local_compose_projects AS t WHERE host_id<>'' AND NOT EXISTS (
            SELECT 1 FROM hosts h WHERE h.id=t.host_id
            AND t.destination=h.username||'@'||h.address||':'||h.port)",
    ] {
        sqlx::query(sql)
            .execute(&mut **tx)
            .await
            .map_err(db_error)?;
    }
    Ok(())
}

impl Store {
    /// None if this host uses SFTP.
    pub async fn file_endpoint(&self, host: &Endpoint) -> Result<Option<FileEndpoint>> {
        let row: Option<(String, i64, String, bool)> = sqlx::query_as(
            "SELECT f.protocol,f.port,f.username,f.plain_accepted
             FROM local_file_endpoints f JOIN hosts h ON h.id=f.host_id
             WHERE h.id=? AND h.address=? COLLATE BINARY AND h.port=? AND h.username=?
             AND f.address=h.address COLLATE BINARY",
        )
        .bind(&host.id)
        .bind(&host.address)
        .bind(host.port)
        .bind(&host.username)
        .fetch_optional(&self.pool)
        .await
        .map_err(db_error)?;
        row.map(|(protocol, port, username, plain_accepted)| {
            let invalid = || anyhow!("Invalid stored file connection");
            let value = FileEndpoint {
                protocol: FileProtocol::from_name(&protocol).ok_or_else(invalid)?,
                port: u16::try_from(port).map_err(|_| invalid())?,
                username,
                plain_accepted,
            };
            ensure!(value.valid(), invalid());
            Ok(value)
        })
        .transpose()
    }

    /// None returns to SFTP.
    pub async fn set_file_endpoint(
        &self,
        host: &Endpoint,
        value: Option<&FileEndpoint>,
    ) -> Result<()> {
        ensure!(
            value.is_none_or(FileEndpoint::valid),
            "Invalid FTP port or username"
        );
        let mut tx = self.write_tx().await?;
        ensure_current(&mut tx, host).await?;
        match value {
            None => sqlx::query("DELETE FROM local_file_endpoints WHERE host_id=?").bind(&host.id),
            Some(value) => sqlx::query(
                "INSERT OR REPLACE INTO local_file_endpoints
                 (host_id,address,protocol,port,username,plain_accepted) VALUES (?,?,?,?,?,?)",
            )
            .bind(&host.id)
            .bind(&host.address)
            .bind(value.protocol.as_str())
            .bind(value.port)
            .bind(&value.username)
            .bind(value.plain_accepted),
        }
        .execute(&mut *tx)
        .await
        .map_err(db_error)?;
        tx.commit().await.map_err(db_error)
    }

    /// The trusted certificate's SHA-256 in lower-case hexadecimal. A damaged
    /// pin is an error, never "no pin".
    pub async fn tls_pin(&self, address: &str, port: u16) -> Result<Option<String>> {
        check_server(address, port)?;
        sqlx::query_scalar::<_, String>(
            "SELECT sha256 FROM local_tls_pins WHERE address=? AND port=?",
        )
        .bind(address)
        .bind(port)
        .fetch_optional(&self.pool)
        .await
        .map_err(db_error)?
        .map(|pin| fingerprint(&pin))
        .transpose()
    }

    /// Fails if another certificate is trusted for this address and port. It is
    /// accepted only after the old one was forgotten.
    pub async fn trust_tls(&self, address: &str, port: u16, sha256: &str) -> Result<()> {
        check_server(address, port)?;
        // One statement decides: the same pin counts as a changed row, a
        // different one changes nothing.
        let accepted = sqlx::query(
            "INSERT INTO local_tls_pins(address,port,sha256,added_at) VALUES (?,?,?,unixepoch())
             ON CONFLICT(address,port) DO UPDATE SET sha256=excluded.sha256
             WHERE sha256=excluded.sha256 COLLATE NOCASE",
        )
        .bind(address)
        .bind(port)
        .bind(fingerprint(sha256)?)
        .execute(&self.pool)
        .await
        .map_err(db_error)?
        .rows_affected();
        ensure!(
            accepted == 1,
            "Another certificate is already trusted for this server"
        );
        Ok(())
    }

    /// Only the pin the user saw. False if it is not the stored one. A damaged
    /// pin matches no certificate and cannot be shown, so any fingerprint
    /// removes it; otherwise it would block the server for good.
    pub async fn forget_tls(&self, address: &str, port: u16, sha256: &str) -> Result<bool> {
        check_server(address, port)?;
        let sha256 = fingerprint(sha256)?;
        let mut tx = self.write_tx().await?;
        let stored = sqlx::query("SELECT sha256 FROM local_tls_pins WHERE address=? AND port=?")
            .bind(address)
            .bind(port)
            .fetch_optional(&mut *tx)
            .await
            .map_err(db_error)?;
        let Some(stored) = stored else {
            return Ok(false);
        };
        let stored = stored.try_get::<String, _>(0).ok();
        if stored
            .and_then(|pin| fingerprint(&pin).ok())
            .is_some_and(|pin| pin != sha256)
        {
            return Ok(false);
        }
        sqlx::query("DELETE FROM local_tls_pins WHERE address=? AND port=?")
            .bind(address)
            .bind(port)
            .execute(&mut *tx)
            .await
            .map_err(db_error)?;
        tx.commit().await.map_err(db_error)?;
        Ok(true)
    }

    /// The chosen engine as JSON: `{"kind":"auto"}`, `{"kind":"context","name":…}`
    /// or `{"kind":"socket","path":…}`. A host of None is this device.
    pub async fn docker_engine(&self, host: Option<&Endpoint>) -> Result<Option<String>> {
        let (id, destination) = key(host);
        let engine: Option<String> = sqlx::query_scalar(
            "SELECT engine FROM local_docker_engines WHERE host_id=? AND destination=?",
        )
        .bind(id)
        .bind(destination)
        .fetch_optional(&self.pool)
        .await
        .map_err(db_error)?;
        ensure!(
            engine.as_deref().is_none_or(valid_engine),
            "Invalid stored Docker engine"
        );
        Ok(engine)
    }

    /// None removes the choice. The caller has checked that the engine is listed.
    pub async fn set_docker_engine(
        &self,
        host: Option<&Endpoint>,
        value: Option<&str>,
    ) -> Result<()> {
        ensure!(value.is_none_or(valid_engine), "Unsupported Docker engine");
        let (id, destination) = key(host);
        let mut tx = self.write_tx().await?;
        if let Some(host) = host {
            ensure_current(&mut tx, host).await?;
        }
        match value {
            None => sqlx::query("DELETE FROM local_docker_engines WHERE host_id=?").bind(id),
            Some(engine) => sqlx::query(
                "INSERT OR REPLACE INTO local_docker_engines(host_id,destination,engine)
                 VALUES (?,?,?)",
            )
            .bind(id)
            .bind(destination)
            .bind(engine),
        }
        .execute(&mut *tx)
        .await
        .map_err(db_error)?;
        tx.commit().await.map_err(db_error)
    }

    /// Hosts that Monitor may contact, in the order they were switched on. One
    /// that could not have been saved is left out.
    pub async fn monitored_hosts(&self) -> Result<Vec<Endpoint>> {
        let rows: Vec<(String, String, i64, String)> = sqlx::query_as(
            "SELECT h.id,h.address,h.port,h.username
             FROM local_monitored_hosts m JOIN hosts h ON h.id=m.host_id
             WHERE m.destination=h.username||'@'||h.address||':'||h.port
             ORDER BY m.rowid LIMIT ?",
        )
        .bind(MAX_MONITORED)
        .fetch_all(&self.pool)
        .await
        .map_err(db_error)?;
        Ok(rows
            .into_iter()
            .filter_map(|(id, address, port, username)| {
                let port = u16::try_from(port).ok().filter(|port| *port != 0)?;
                (valid_address(&address) && valid_username(&username)).then_some(Endpoint {
                    id,
                    address,
                    port,
                    username,
                })
            })
            .collect())
    }

    pub async fn set_monitored(&self, host: &Endpoint, on: bool) -> Result<()> {
        let mut tx = self.write_tx().await?;
        ensure_current(&mut tx, host).await?;
        if on {
            let others: i64 =
                sqlx::query_scalar("SELECT COUNT(*) FROM local_monitored_hosts WHERE host_id<>?")
                    .bind(&host.id)
                    .fetch_one(&mut *tx)
                    .await
                    .map_err(db_error)?;
            ensure!(
                others < MAX_MONITORED,
                "Monitor is limited to {MAX_MONITORED} hosts. Turn it off for another host first."
            );
            sqlx::query(
                "INSERT INTO local_monitored_hosts(host_id,destination) VALUES (?,?)
                 ON CONFLICT(host_id) DO UPDATE SET destination=excluded.destination",
            )
            .bind(&host.id)
            .bind(destination(host))
        } else {
            sqlx::query("DELETE FROM local_monitored_hosts WHERE host_id=?").bind(&host.id)
        }
        .execute(&mut *tx)
        .await
        .map_err(db_error)?;
        tx.commit().await.map_err(db_error)
    }

    /// The projects of one engine, last used first. A damaged entry is left out,
    /// so that it cannot hide the others.
    pub async fn compose_projects(
        &self,
        host: Option<&Endpoint>,
        endpoint: &str,
    ) -> Result<Vec<ComposeProject>> {
        let (id, destination) = key(host);
        let rows = sqlx::query(
            "SELECT endpoint,project,directory,files,used_at FROM local_compose_projects
             WHERE host_id=? AND destination=? AND endpoint=?
             ORDER BY used_at DESC, rowid DESC LIMIT ?",
        )
        .bind(id)
        .bind(destination)
        .bind(endpoint)
        .bind(MAX_COMPOSE_PROJECTS)
        .fetch_all(&self.pool)
        .await
        .map_err(db_error)?;
        Ok(rows
            .into_iter()
            .filter_map(|row| {
                Some(ComposeProject {
                    endpoint: row.try_get("endpoint").ok()?,
                    project: row.try_get("project").ok()?,
                    directory: row.try_get("directory").ok()?,
                    files: serde_json::from_str(row.try_get("files").ok()?).ok()?,
                    used_at: row.try_get("used_at").ok()?,
                })
                .filter(ComposeProject::valid)
            })
            .collect())
    }

    /// Adds or replaces the project and marks it as the last used one. Beyond the
    /// limit of an engine the project unused for longest is dropped.
    pub async fn save_compose_project(
        &self,
        host: Option<&Endpoint>,
        value: &ComposeProject,
    ) -> Result<()> {
        ensure!(value.valid(), "Unsupported Compose project");
        let (id, destination) = key(host);
        let mut tx = self.write_tx().await?;
        if let Some(host) = host {
            ensure_current(&mut tx, host).await?;
        }
        // Never older than another entry, even if the clock was set back.
        // Replacing a row gives it a new rowid, which orders equal seconds.
        // A damaged time must not spread to this entry, and goes first below.
        sqlx::query(
            "INSERT OR REPLACE INTO local_compose_projects
             (host_id,destination,endpoint,project,directory,files,used_at)
             VALUES (?1,?2,?3,?4,?5,?6,max(unixepoch(),(
                SELECT coalesce(max(used_at),0) FROM local_compose_projects
                WHERE host_id=?1 AND endpoint=?3 AND typeof(used_at)='integer')))",
        )
        .bind(id)
        .bind(destination)
        .bind(&value.endpoint)
        .bind(&value.project)
        .bind(&value.directory)
        .bind(serde_json::to_string(&value.files)?)
        .execute(&mut *tx)
        .await
        .map_err(db_error)?;
        sqlx::query(
            "DELETE FROM local_compose_projects WHERE host_id=?1 AND endpoint=?2
             AND rowid NOT IN (
                SELECT rowid FROM local_compose_projects WHERE host_id=?1 AND endpoint=?2
                ORDER BY typeof(used_at)='integer' DESC, used_at DESC, rowid DESC LIMIT ?3)",
        )
        .bind(id)
        .bind(&value.endpoint)
        .bind(MAX_COMPOSE_PROJECTS)
        .execute(&mut *tx)
        .await
        .map_err(db_error)?;
        tx.commit().await.map_err(db_error)
    }

    /// Removes only the entry, never a file. False if there is none.
    pub async fn forget_compose_project(
        &self,
        host: Option<&Endpoint>,
        endpoint: &str,
        project: &str,
    ) -> Result<bool> {
        let (id, destination) = key(host);
        Ok(sqlx::query(
            "DELETE FROM local_compose_projects
             WHERE host_id=? AND destination=? AND endpoint=? AND project=?",
        )
        .bind(id)
        .bind(destination)
        .bind(endpoint)
        .bind(project)
        .execute(&self.pool)
        .await
        .map_err(db_error)?
        .rows_affected()
            != 0)
    }

    /// Whether the user trusted exactly this path on this device.
    pub async fn project_trusted(&self, path: &str) -> Result<bool> {
        check_path(path)?;
        sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM local_project_trust WHERE path=?)")
            .bind(path)
            .fetch_one(&self.pool)
            .await
            .map_err(db_error)
    }

    pub async fn set_project_trusted(&self, path: &str, on: bool) -> Result<()> {
        check_path(path)?;
        sqlx::query(if on {
            "INSERT INTO local_project_trust(path,trusted_at) VALUES (?,unixepoch())
             ON CONFLICT(path) DO NOTHING"
        } else {
            "DELETE FROM local_project_trust WHERE path=?"
        })
        .bind(path)
        .execute(&self.pool)
        .await
        .map_err(db_error)?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Host, NewHost};

    const SOCKET: &str = "unix:///var/run/docker.sock";
    const CONTEXT: &str = r#"{"kind":"context","name":"rootless"}"#;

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
    async fn store() -> (tempfile::TempDir, Store) {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(&dir.path().join("tools.db")).await.unwrap();
        (dir, store)
    }
    async fn host(store: &Store, address: &str) -> Endpoint {
        Endpoint::from(&store.add_host(draft(address)).await.unwrap())
    }
    /// Damage that this version would not write.
    async fn raw(store: &Store, sql: &str) {
        sqlx::raw_sql(sql).execute(&store.pool).await.unwrap();
    }
    fn ftp(port: u16, username: &str) -> FileEndpoint {
        FileEndpoint {
            protocol: FileProtocol::Ftp,
            port,
            username: username.into(),
            plain_accepted: true,
        }
    }
    fn project(name: &str) -> ComposeProject {
        ComposeProject {
            endpoint: SOCKET.into(),
            project: name.into(),
            directory: "/srv/app".into(),
            files: vec![
                "/srv/app/compose.yaml".into(),
                "/srv/app/ünï \"x\".yml".into(),
            ],
            used_at: 0,
        }
    }
    /// The same endpoint with one part changed.
    fn stale(host: &Endpoint) -> Vec<Endpoint> {
        (0..5)
            .map(|change| {
                let mut other = host.clone();
                match change {
                    0 => other.id = "other".into(),
                    1 => other.address = "One.invalid".into(),
                    2 => other.port = 2222,
                    3 => other.username = "root".into(),
                    _ => other.id = String::new(),
                }
                other
            })
            .collect()
    }

    #[tokio::test]
    async fn file_endpoints_round_trip_and_refuse_bad_values() {
        let (_dir, s) = store().await;
        let one = host(&s, "one.invalid").await;
        assert_eq!(s.file_endpoint(&one).await.unwrap(), None);
        let first = FileEndpoint {
            protocol: FileProtocol::Ftps,
            port: 21,
            username: String::new(),
            plain_accepted: false,
        };
        let longest = "u".repeat(MAX_USERNAME);
        for value in [first, ftp(65535, "user@corp.invalid"), ftp(1, &longest)] {
            s.set_file_endpoint(&one, Some(&value)).await.unwrap();
            assert_eq!(s.file_endpoint(&one).await.unwrap(), Some(value));
        }
        for bad in [
            ftp(0, ""),
            ftp(21, &"u".repeat(MAX_USERNAME + 1)),
            ftp(21, "a\r\nDELE x"),
        ] {
            assert!(s.set_file_endpoint(&one, Some(&bad)).await.is_err());
        }
        assert_eq!(s.file_endpoint(&one).await.unwrap(), Some(ftp(1, &longest)));
        for other in stale(&one) {
            assert_eq!(s.file_endpoint(&other).await.unwrap(), None);
            assert!(s.set_file_endpoint(&other, None).await.is_err());
            assert!(
                s.set_file_endpoint(&other, Some(&ftp(21, "")))
                    .await
                    .is_err()
            );
        }

        // The table refuses these as well, and a damaged row is not used.
        for change in [
            "protocol='sftp'",
            "protocol='FTP'",
            "port=0",
            "port=65536",
            "username=x'FF'",
            "username='a'||char(10)",
        ] {
            let sql = format!("UPDATE local_file_endpoints SET {change}");
            if !change.starts_with("username") {
                assert!(sqlx::raw_sql(&sql).execute(&s.pool).await.is_err());
            }
            raw(
                &s,
                &format!(
                    "PRAGMA ignore_check_constraints=1; {sql}; PRAGMA ignore_check_constraints=0"
                ),
            )
            .await;
            assert!(s.file_endpoint(&one).await.is_err(), "{change}");
            s.set_file_endpoint(&one, Some(&ftp(21, ""))).await.unwrap();
        }
        s.set_file_endpoint(&one, None).await.unwrap();
        assert_eq!(s.file_endpoint(&one).await.unwrap(), None);
        assert_eq!(FileProtocol::from_name("sftp"), None);
    }

    #[tokio::test]
    async fn a_different_certificate_is_never_trusted_beside_a_stored_one() {
        let (_dir, s) = store().await;
        let (a, b) = ("ab".repeat(32), "cd".repeat(32));
        assert_eq!(s.tls_pin("one.invalid", 21).await.unwrap(), None);
        s.trust_tls("One.Invalid", 21, &a).await.unwrap();
        raw(&s, "UPDATE local_tls_pins SET added_at=5").await;
        // The same pin again is harmless, in any letter case.
        s.trust_tls("one.invalid", 21, &a.to_uppercase())
            .await
            .unwrap();
        let added: i64 = sqlx::query_scalar("SELECT added_at FROM local_tls_pins")
            .fetch_one(&s.pool)
            .await
            .unwrap();
        assert_eq!(added, 5);
        let error = s.trust_tls("ONE.invalid", 21, &b).await.unwrap_err();
        assert!(error.to_string().contains("already trusted"));
        assert_eq!(s.tls_pin("one.INVALID", 21).await.unwrap(), Some(a.clone()));
        // Another port is another server.
        assert_eq!(s.tls_pin("one.invalid", 990).await.unwrap(), None);
        s.trust_tls("one.invalid", 990, &b).await.unwrap();

        assert!(!s.forget_tls("one.invalid", 21, &b).await.unwrap());
        assert!(s.tls_pin("one.invalid", 21).await.unwrap().is_some());
        assert!(
            s.forget_tls("one.invalid", 21, &a.to_uppercase())
                .await
                .unwrap()
        );
        assert!(!s.forget_tls("one.invalid", 21, &a).await.unwrap());
        s.trust_tls("one.invalid", 21, &b).await.unwrap();
        assert_eq!(s.tls_pin("one.invalid", 990).await.unwrap(), Some(b));

        for bad in [
            "",
            &a[1..],
            &format!("{a}0"),
            &"g".repeat(64),
            &format!("{}\n", &a[1..]),
            &"é".repeat(32),
        ] {
            assert!(s.trust_tls("two.invalid", 21, bad).await.is_err());
            assert!(s.forget_tls("two.invalid", 21, bad).await.is_err());
        }
        for (address, port) in [("", 21), ("bad host", 21), ("a\nb", 21), ("two.invalid", 0)] {
            assert!(s.trust_tls(address, port, &a).await.is_err());
            assert!(s.tls_pin(address, port).await.is_err());
            assert!(s.forget_tls(address, port, &a).await.is_err());
        }
        // Never "no pin", which would offer to trust a new certificate.
        raw(&s, "UPDATE local_tls_pins SET sha256='damaged'").await;
        assert!(s.tls_pin("one.invalid", 21).await.is_err());
        assert!(s.trust_tls("one.invalid", 21, &a).await.is_err());
    }

    #[tokio::test]
    async fn a_pin_written_differently_can_still_be_forgotten() {
        let (_dir, s) = store().await;
        let (a, b) = ("ab".repeat(32), "cd".repeat(32));
        s.trust_tls("one.invalid", 21, &a).await.unwrap();
        raw(&s, "UPDATE local_tls_pins SET sha256=upper(sha256)").await;
        assert!(s.trust_tls("one.invalid", 21, &b).await.is_err());
        assert!(!s.forget_tls("one.invalid", 21, &b).await.unwrap());
        let shown = s.tls_pin("one.invalid", 21).await.unwrap().unwrap();
        assert_eq!(shown, a);
        assert!(s.forget_tls("one.invalid", 21, &shown).await.unwrap());

        // The same certificate stays trusted and gets the usual spelling.
        s.trust_tls("one.invalid", 21, &a).await.unwrap();
        raw(&s, "UPDATE local_tls_pins SET sha256=upper(sha256)").await;
        s.trust_tls("one.invalid", 21, &a).await.unwrap();
        let stored: String = sqlx::query_scalar("SELECT sha256 FROM local_tls_pins")
            .fetch_one(&s.pool)
            .await
            .unwrap();
        assert_eq!(stored, a);

        // A damaged pin blocks the server until it is forgotten on purpose.
        s.trust_tls("two.invalid", 21, &b).await.unwrap();
        for damaged in ["'damaged'", "''", "x'FF'", "sha256||'0'"] {
            raw(
                &s,
                &format!("UPDATE local_tls_pins SET sha256={damaged} WHERE address='one.invalid'"),
            )
            .await;
            assert!(s.tls_pin("one.invalid", 21).await.is_err(), "{damaged}");
            assert!(s.trust_tls("one.invalid", 21, &a).await.is_err());
            assert!(s.forget_tls("one.invalid", 21, "damaged").await.is_err());
            assert!(s.forget_tls("one.invalid", 21, &a).await.unwrap());
            assert_eq!(s.tls_pin("one.invalid", 21).await.unwrap(), None);
            s.trust_tls("one.invalid", 21, &a).await.unwrap();
        }
        assert_eq!(s.tls_pin("two.invalid", 21).await.unwrap(), Some(b));
    }

    #[tokio::test]
    async fn docker_engines_round_trip_and_refuse_bad_values() {
        let (_dir, s) = store().await;
        let one = host(&s, "one.invalid").await;
        for target in [None, Some(&one)] {
            assert_eq!(s.docker_engine(target).await.unwrap(), None);
            for good in [
                r#"{"kind":"auto"}"#,
                r#"{"kind":"socket","path":"/run/user/1000/docker.sock"}"#,
                r#"{"kind":"socket","path":"npipe:////./pipe/docker_engine"}"#,
                r#"{"kind":"context","name":"k3s+dev"}"#,
                CONTEXT,
            ] {
                s.set_docker_engine(target, Some(good)).await.unwrap();
                assert_eq!(
                    s.docker_engine(target).await.unwrap().as_deref(),
                    Some(good)
                );
            }
            for bad in [
                "",
                "auto",
                "{}",
                r#"{"kind":"other"}"#,
                r#"{"kind":"auto","path":"/x"}"#,
                r#"{"kind":"context"}"#,
                r#"{"kind":"context","name":""}"#,
                r#"{"kind":"context","name":"--host"}"#,
                r#"{"kind":"context","name":"+dev"}"#,
                r#"{"kind":"context","name":"a b"}"#,
                r#"{"kind":"context","name":"a","path":"/x"}"#,
                r#"{"kind":"socket","path":"ssh://root@one.invalid"}"#,
                r#"{"kind":"socket","path":"tcp://one.invalid:2375"}"#,
                r#"{"kind":"socket","path":"docker.sock"}"#,
                r#"{"kind":"socket","path":"/a\nb"}"#,
                &format!(r#"{{"kind":"context","name":"{}"}}"#, "a".repeat(129)),
                &format!(r#"{{"kind":"socket","path":"/{}"}}"#, "a".repeat(4096)),
                &format!("{}{CONTEXT}", " ".repeat(MAX_ENGINE)),
            ] {
                assert!(s.set_docker_engine(target, Some(bad)).await.is_err());
            }
            assert_eq!(
                s.docker_engine(target).await.unwrap().as_deref(),
                Some(CONTEXT)
            );
        }
        for other in stale(&one) {
            assert_eq!(s.docker_engine(Some(&other)).await.unwrap(), None);
            for value in [Some(CONTEXT), None] {
                assert!(s.set_docker_engine(Some(&other), value).await.is_err());
            }
        }
        // Removing one leaves the other.
        s.set_docker_engine(Some(&one), None).await.unwrap();
        assert_eq!(s.docker_engine(Some(&one)).await.unwrap(), None);
        assert!(s.docker_engine(None).await.unwrap().is_some());
        raw(&s, "UPDATE local_docker_engines SET engine='ssh://x'").await;
        assert!(s.docker_engine(None).await.is_err());
        s.set_docker_engine(None, None).await.unwrap();
        assert_eq!(s.docker_engine(None).await.unwrap(), None);
    }

    #[tokio::test]
    async fn at_most_32_hosts_are_monitored() {
        let (_dir, s) = store().await;
        assert!(s.monitored_hosts().await.unwrap().is_empty());
        let mut hosts = vec![];
        for i in 0..33 {
            hosts.push(host(&s, &format!("h{i}.invalid")).await);
        }
        for host in &hosts[..32] {
            s.set_monitored(host, true).await.unwrap();
        }
        let error = s.set_monitored(&hosts[32], true).await.unwrap_err();
        assert!(error.to_string().contains("limited to 32 hosts"));
        // One that is on already stays on.
        s.set_monitored(&hosts[0], true).await.unwrap();
        assert!(s.monitored_hosts().await.unwrap() == hosts[..32]);
        s.set_monitored(&hosts[32], false).await.unwrap();
        s.set_monitored(&hosts[0], false).await.unwrap();
        s.set_monitored(&hosts[32], true).await.unwrap();
        assert!(s.monitored_hosts().await.unwrap() == hosts[1..]);
        for other in stale(&hosts[1]) {
            assert!(s.set_monitored(&other, true).await.is_err());
            assert!(s.set_monitored(&other, false).await.is_err());
        }
        raw(
            &s,
            "UPDATE local_monitored_hosts SET destination='root@h1.invalid:22'
             WHERE destination='tester@h1.invalid:22'",
        )
        .await;
        assert!(s.monitored_hosts().await.unwrap() == hosts[2..]);
    }

    #[tokio::test]
    async fn compose_projects_round_trip_and_refuse_bad_values() {
        let (_dir, s) = store().await;
        let one = host(&s, "one.invalid").await;
        for target in [None, Some(&one)] {
            assert!(s.compose_projects(target, SOCKET).await.unwrap().is_empty());
            s.save_compose_project(target, &project("app"))
                .await
                .unwrap();
            let unknown = ComposeProject {
                directory: String::new(),
                files: vec![],
                ..project("unknown")
            };
            s.save_compose_project(target, &unknown).await.unwrap();
            let list = s.compose_projects(target, SOCKET).await.unwrap();
            assert!(list.iter().all(|p| p.used_at > 1_700_000_000));
            let list: Vec<_> = list
                .into_iter()
                .map(|p| ComposeProject { used_at: 0, ..p })
                .collect();
            assert_eq!(list, [unknown, project("app")]);

            let moved = ComposeProject {
                directory: "/srv/new".into(),
                files: vec!["/srv/new/compose.yaml".into()],
                ..project("app")
            };
            s.save_compose_project(target, &moved).await.unwrap();
            let list = s.compose_projects(target, SOCKET).await.unwrap();
            assert_eq!(list.len(), 2);
            assert_eq!(list[0].files, moved.files);
            // Another engine on the same target has its own projects.
            assert!(
                s.compose_projects(target, "unix:///other.sock")
                    .await
                    .unwrap()
                    .is_empty()
            );
        }
        let long = format!("/{}", "a".repeat(4096));
        let with = |change: fn(&mut ComposeProject, &str)| {
            let mut value = project("bad");
            change(&mut value, &long);
            value
        };
        for bad in [
            with(|p, _| p.endpoint.clear()),
            with(|p, long| p.endpoint = long.into()),
            with(|p, _| p.endpoint = "unix:///a\nb".into()),
            with(|p, _| p.project.clear()),
            with(|p, _| p.project = "Upper".into()),
            with(|p, _| p.project = "-p".into()),
            with(|p, _| p.project = "a+b".into()),
            with(|p, _| p.project = "a\tb".into()),
            with(|p, _| p.project = "a".repeat(129)),
            with(|p, _| p.directory.clear()),
            with(|p, _| p.directory = "srv".into()),
            with(|p, long| p.directory = long.into()),
            with(|p, _| p.files = vec![String::new()]),
            with(|p, _| p.files = vec!["compose.yaml".into()]),
            with(|p, _| p.files = vec!["/a\0b".into()]),
            with(|p, long| p.files = vec![long.into()]),
            with(|p, _| p.files = vec!["/a.yaml".into(); MAX_COMPOSE_FILES + 1]),
        ] {
            assert!(s.save_compose_project(None, &bad).await.is_err(), "{bad:?}");
        }
        for other in stale(&one) {
            let other = Some(&other);
            assert!(s.compose_projects(other, SOCKET).await.unwrap().is_empty());
            assert!(
                s.save_compose_project(other, &project("app"))
                    .await
                    .is_err()
            );
            assert!(
                !s.forget_compose_project(other, SOCKET, "app")
                    .await
                    .unwrap()
            );
        }
        assert!(
            s.forget_compose_project(Some(&one), SOCKET, "app")
                .await
                .unwrap()
        );
        assert!(
            !s.forget_compose_project(Some(&one), SOCKET, "app")
                .await
                .unwrap()
        );
        assert_eq!(
            s.compose_projects(Some(&one), SOCKET).await.unwrap().len(),
            1
        );
        // A damaged entry does not hide the other one.
        for files in ["no JSON", "[1]", r#"["relative"]"#] {
            raw(
                &s,
                &format!("UPDATE local_compose_projects SET files='{files}' WHERE project='app'"),
            )
            .await;
            let list = s.compose_projects(None, SOCKET).await.unwrap();
            assert_eq!(list.len(), 1);
            assert_eq!(list[0].project, "unknown");
        }
        for damage in ["used_at='x'", "files=x'FF'", "directory=x'FF'"] {
            s.save_compose_project(None, &project("app")).await.unwrap();
            raw(
                &s,
                &format!("UPDATE local_compose_projects SET {damage} WHERE project='app'"),
            )
            .await;
            // Nor does it damage one that is saved afterwards.
            s.save_compose_project(None, &project("new")).await.unwrap();
            let list = s.compose_projects(None, SOCKET).await.unwrap();
            let names: Vec<_> = list.iter().map(|p| p.project.as_str()).collect();
            assert_eq!(names, ["new", "unknown"], "{damage}");
        }
    }

    /// Two stores on one file, as with two running processes.
    #[tokio::test(flavor = "multi_thread")]
    async fn limits_and_pins_hold_for_concurrent_stores() {
        let (dir, a) = store().await;
        let b = Store::open(&dir.path().join("tools.db")).await.unwrap();
        let pick = |i: usize| if i % 2 == 0 { a.clone() } else { b.clone() };

        let mut tasks = vec![];
        for i in 0..40 {
            let (s, host) = (pick(i), host(&a, &format!("h{i}.invalid")).await);
            tasks.push(async move { s.set_monitored(&host, true).await.is_ok() });
        }
        let tasks: Vec<_> = tasks.into_iter().map(tokio::spawn).collect();
        let mut on = 0;
        for task in tasks {
            on += usize::from(task.await.unwrap());
        }
        assert_eq!(on, 32);
        assert_eq!(b.monitored_hosts().await.unwrap().len(), 32);

        let (x, y) = ("ab".repeat(32), "cd".repeat(32));
        for port in 1..40 {
            let (first, second) = tokio::join!(
                a.trust_tls("One.invalid", port, &x),
                b.trust_tls("one.invalid", port, &y)
            );
            assert!(first.is_ok() != second.is_ok());
            let kept = if first.is_ok() { &x } else { &y };
            let pin = a.tls_pin("one.invalid", port).await.unwrap();
            assert_eq!(pin.as_ref(), Some(kept));
        }

        let tasks: Vec<_> = (0..130)
            .map(|i| {
                let s = pick(i);
                tokio::spawn(async move {
                    s.save_compose_project(None, &project(&format!("p{i}")))
                        .await
                })
            })
            .collect();
        for task in tasks {
            task.await.unwrap().unwrap();
        }
        let list = a.compose_projects(None, SOCKET).await.unwrap();
        assert_eq!(list.len(), 100);
    }

    #[tokio::test]
    async fn the_compose_project_unused_for_longest_makes_room() {
        let (_dir, s) = store().await;
        let one = host(&s, "one.invalid").await;
        s.save_compose_project(Some(&one), &project("p0"))
            .await
            .unwrap();
        for i in 0..100 {
            s.save_compose_project(None, &project(&format!("p{i}")))
                .await
                .unwrap();
        }
        // Used again, so p1 is the oldest now, even after the clock went back.
        raw(
            &s,
            "UPDATE local_compose_projects SET used_at=used_at+100000",
        )
        .await;
        s.save_compose_project(None, &project("p0")).await.unwrap();
        s.save_compose_project(None, &project("new")).await.unwrap();
        let names: Vec<_> = s
            .compose_projects(None, SOCKET)
            .await
            .unwrap()
            .into_iter()
            .map(|p| p.project)
            .collect();
        assert_eq!(names.len(), 100);
        assert_eq!(names[..3], ["new", "p0", "p99"]);
        assert_eq!(names[99], "p2");
        // An entry with a damaged time makes room before any other.
        raw(
            &s,
            "UPDATE local_compose_projects SET used_at='x' WHERE host_id='' AND project='p50'",
        )
        .await;
        s.save_compose_project(None, &project("newer"))
            .await
            .unwrap();
        let list = s.compose_projects(None, SOCKET).await.unwrap();
        assert_eq!(list.len(), 100);
        assert_eq!(list[99].project, "p2");
        // The limit counts one engine of one target.
        let other = ComposeProject {
            endpoint: "unix:///other.sock".into(),
            ..project("p1")
        };
        s.save_compose_project(None, &other).await.unwrap();
        assert_eq!(s.compose_projects(None, SOCKET).await.unwrap().len(), 100);
        assert_eq!(
            s.compose_projects(Some(&one), SOCKET).await.unwrap().len(),
            1
        );
    }

    #[tokio::test]
    async fn trust_belongs_to_one_path() {
        let (_dir, s) = store().await;
        assert!(!s.project_trusted("/srv/plan").await.unwrap());
        s.set_project_trusted("/srv/plan", true).await.unwrap();
        s.set_project_trusted("/srv/plan", true).await.unwrap();
        assert!(s.project_trusted("/srv/plan").await.unwrap());
        for other in ["/srv/plan/", "/srv/Plan", "/srv/plan/sub", "/srv"] {
            assert!(!s.project_trusted(other).await.unwrap());
        }
        s.set_project_trusted("/srv/plan", false).await.unwrap();
        s.set_project_trusted("/srv/plan", false).await.unwrap();
        assert!(!s.project_trusted("/srv/plan").await.unwrap());
        for bad in ["", "/a\nb", &"a".repeat(4097)] {
            assert!(s.set_project_trusted(bad, true).await.is_err());
            assert!(s.project_trusted(bad).await.is_err());
        }
    }

    /// One row in every table for this host and for this device.
    async fn fill(s: &Store, host: &Endpoint) {
        s.set_file_endpoint(host, Some(&ftp(21, ""))).await.unwrap();
        s.set_monitored(host, true).await.unwrap();
        for target in [None, Some(host)] {
            s.set_docker_engine(target, Some(CONTEXT)).await.unwrap();
            s.save_compose_project(target, &project("app"))
                .await
                .unwrap();
        }
        s.trust_tls(&host.address, 21, &"ab".repeat(32))
            .await
            .unwrap();
        s.set_project_trusted("/srv/plan", true).await.unwrap();
    }
    /// Which of file endpoint, Monitor, Docker engine and projects a host has.
    async fn kept(s: &Store, id: &str) -> [bool; 4] {
        let mut found = [false; 4];
        for (found, table) in found.iter_mut().zip([
            "local_file_endpoints",
            "local_monitored_hosts",
            "local_docker_engines",
            "local_compose_projects",
        ]) {
            let sql = format!("SELECT EXISTS(SELECT 1 FROM {table} WHERE host_id=?)");
            *found = sqlx::query_scalar(&sql)
                .bind(id)
                .fetch_one(&s.pool)
                .await
                .unwrap();
        }
        found
    }

    #[tokio::test]
    async fn local_edits_and_sync_forget_changed_hosts_only() {
        type Case = (&'static str, fn(&mut Host), [bool; 4]);
        let cases: [Case; 5] = [
            ("name", |h| h.name = "Renamed".into(), [true; 4]),
            ("address", |h| h.address = "two.invalid".into(), [false; 4]),
            ("case", |h| h.address = "One.invalid".into(), [false; 4]),
            ("port", |h| h.port = 2222, [false; 4]),
            ("username", |h| h.username = "root".into(), [false; 4]),
        ];
        for sync in [false, true] {
            for (name, change, expected) in cases {
                let (_dir, s) = store().await;
                let saved = s.add_host(draft("one.invalid")).await.unwrap();
                let other = host(&s, "other.invalid").await;
                fill(&s, &Endpoint::from(&saved)).await;
                fill(&s, &other).await;
                let mut changed = saved.clone();
                change(&mut changed);
                replace(&s, sync, &saved.id, Some(&changed)).await;
                assert_eq!(kept(&s, &saved.id).await, expected, "{name} {sync}");
                let mut monitored = vec![other.clone()];
                if name == "name" {
                    monitored.insert(0, Endpoint::from(&saved));
                }
                assert!(s.monitored_hosts().await.unwrap() == monitored);
                let new = Endpoint::from(&changed);
                assert_eq!(
                    s.file_endpoint(&new).await.unwrap().is_some(),
                    name == "name"
                );
                assert_eq!(
                    s.docker_engine(Some(&new)).await.unwrap().is_some(),
                    name == "name"
                );
                // Moving back does not bring anything back.
                replace(&s, sync, &saved.id, Some(&saved)).await;
                assert_eq!(kept(&s, &saved.id).await, expected, "{name} {sync}");

                replace(&s, sync, &saved.id, None).await;
                assert_eq!(kept(&s, &saved.id).await, [false; 4]);
                assert_eq!(kept(&s, &other.id).await, [true; 4]);
                assert_eq!(kept(&s, "").await, [false, false, true, true]);
                assert!(s.docker_engine(None).await.unwrap().is_some());
                assert_eq!(s.compose_projects(None, SOCKET).await.unwrap().len(), 1);
                // A pin belongs to the address, as a host key does.
                assert!(s.tls_pin("one.invalid", 21).await.unwrap().is_some());
                assert!(s.project_trusted("/srv/plan").await.unwrap());
            }
        }
    }
    /// Change or remove one host, here or as a sync from another device.
    async fn replace(s: &Store, sync: bool, id: &str, host: Option<&Host>) {
        if !sync {
            match host {
                Some(h) => {
                    let draft = NewHost {
                        name: h.name.clone(),
                        address: h.address.clone(),
                        port: h.port,
                        username: h.username.clone(),
                        ..draft("")
                    };
                    s.update_host(id, draft).await.unwrap();
                }
                None => assert!(s.delete_host(id).await.unwrap()),
            }
            return;
        }
        let (local, base) = s.sync_state("repo").await.unwrap();
        let mut profiles = local.profiles().to_vec();
        profiles.retain_mut(|p| {
            if let (true, Some(h)) = (p.id == id, host) {
                p.name = h.name.clone();
                p.address = h.address.clone();
                p.port = h.port;
                p.username = h.username.clone();
            }
            p.id != id || host.is_some()
        });
        let merged = rs_termix_sync::Snapshot::new(profiles).unwrap();
        s.apply_sync("repo", &local, base.as_deref(), &merged, b"base")
            .await
            .unwrap();
    }

    #[tokio::test]
    async fn nothing_here_syncs() {
        let (_dir, s) = store().await;
        let one = host(&s, "one.invalid").await;
        let snapshot = async || s.sync_state("repo").await.unwrap().0.to_json().unwrap();
        let before = snapshot().await;
        let tick = s.sync_tick().await.unwrap();
        fill(&s, &one).await;
        for table in [
            "local_file_endpoints",
            "local_tls_pins",
            "local_docker_engines",
            "local_monitored_hosts",
            "local_project_trust",
            "local_compose_projects",
        ] {
            let rows: i64 = sqlx::query_scalar(&format!("SELECT COUNT(*) FROM {table}"))
                .fetch_one(&s.pool)
                .await
                .unwrap();
            assert!(rows > 0, "{table}");
        }
        assert_eq!(snapshot().await, before);
        assert_eq!(s.sync_tick().await.unwrap(), tick);
    }
}
