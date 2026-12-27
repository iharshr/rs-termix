//! Schema lifecycle: checks, backups and ordered upgrades. `PRAGMA user_version`
//! records how many entries of [`MIGRATIONS`] a database has had applied.
use super::{StoreError, db_error, error::io_error};
use anyhow::Result;
use sqlx::{
    Connection, SqliteConnection, SqlitePool,
    sqlite::{SqliteConnectOptions, SqlitePoolOptions, SqliteSynchronous},
};
use std::{
    path::{Path, PathBuf},
    time::{Duration, Instant},
};

/// Append only. The position of an entry is the version it upgrades from.
pub(super) const MIGRATIONS: &[&str] = &[
    include_str!("../migrations/0001_initial.sql"),
    include_str!("../migrations/0002_ssh_engine.sql"),
    include_str!("../migrations/0003_vpn.sql"),
    include_str!("../migrations/0004_tools.sql"),
];
const BUSY_TIMEOUT: Duration = Duration::from_secs(5);
const KEEP_BACKUPS: usize = 3;
/// A copy takes seconds, so an older unfinished one was abandoned.
const STALE_PARTIAL: Duration = Duration::from_secs(60 * 60);

/// Applied to every pooled connection. The journal mode is stored in the file.
fn options(path: &Path) -> SqliteConnectOptions {
    SqliteConnectOptions::new()
        .filename(path)
        .busy_timeout(BUSY_TIMEOUT)
        .foreign_keys(true)
}

async fn connect(options: SqliteConnectOptions) -> Result<SqlitePool> {
    SqlitePoolOptions::new()
        .max_connections(1)
        .connect_with(options)
        .await
        .map_err(db_error)
}

pub(super) async fn open(path: &Path, migrations: &[&str]) -> Result<SqlitePool> {
    let options = options(path)
        .create_if_missing(true)
        .synchronous(SqliteSynchronous::Normal);
    let result: Result<_> = async {
        inspect(path, migrations.len()).await?;
        remove_stale_partials(path);
        let pool = connect(options).await?;
        let prepared = prepare(&pool, path, migrations).await;
        checked(pool, prepared).await
    }
    .await;
    result.map_err(|error| with_backup_hint(error, path))
}

/// Never migrates or takes a write lock. An older schema stays as it is.
pub(super) async fn open_read_only(path: &Path) -> Result<SqlitePool> {
    let result: Result<_> = async {
        inspect(path, MIGRATIONS.len()).await?;
        let read_only = options(path).read_only(true);
        match verified(read_only.clone()).await {
            // A WAL database needs side files even to be read, and they cannot
            // be created in a read-only directory. Ignoring them is safe only
            // while they hold nothing.
            Err(error)
                if error.downcast_ref() == Some(&StoreError::ReadOnly) && !unmerged(path) =>
            {
                verified(read_only.immutable(true)).await
            }
            result => result,
        }
    }
    .await;
    result.map_err(|error| with_backup_hint(error, path))
}

async fn verified(options: SqliteConnectOptions) -> Result<SqlitePool> {
    let pool = connect(options).await?;
    let result: Result<_> = async {
        let mut conn = pool.acquire().await.map_err(db_error)?;
        version(&mut conn, MIGRATIONS.len()).await?;
        quick_check(&mut conn).await
    }
    .await;
    checked(pool, result).await
}

/// SQLite keeps its side files next to the target of a symbolic link.
fn real_path(path: &Path) -> PathBuf {
    std::fs::canonicalize(path).unwrap_or_else(|_| path.to_owned())
}

/// Metadata only: closing a descriptor would drop this process's locks.
fn used(real: &Path, suffix: &str) -> bool {
    let mut name = real.as_os_str().to_owned();
    name.push(suffix);
    std::fs::metadata(name).is_ok_and(|file| file.len() > 0)
}

/// Whether a `-wal` or `-journal` may hold what the main file lacks.
fn unmerged(path: &Path) -> bool {
    let real = real_path(path);
    used(&real, "-wal") || used(&real, "-journal")
}

/// Release the file before reporting a failure, so it can be replaced.
async fn checked(pool: SqlitePool, result: Result<()>) -> Result<SqlitePool> {
    if let Err(error) = result {
        pool.close().await;
        return Err(error);
    }
    Ok(pool)
}

/// Refuse a newer or damaged database before anything opens it for writing:
/// closing a writable connection merges a leftover `-wal` into the main file.
/// Only the derived `-shm` index may be rebuilt here, and only beside a `-wal`.
async fn inspect(path: &Path, supported: usize) -> Result<()> {
    let real = real_path(path);
    let state = || {
        let file = std::fs::metadata(&real).ok()?;
        Some((
            file.len(),
            file.modified().ok(),
            used(&real, "-wal"),
            used(&real, "-journal"),
        ))
    };
    let before = state();
    let Some((len, _, wal, journal)) = before else {
        return Ok(()); // New, in memory, or reported by the real open.
    };
    if len == 0 {
        // SQLite would start an empty catalog here and delete the `-wal`.
        if wal || !backups(path).is_empty() {
            return Err(StoreError::Corrupt { backup: None }.into());
        }
        return Ok(());
    }
    let read_only = options(path).read_only(true);
    // Ignores locks and side files, and therefore creates none.
    let immutable = read_only.clone().immutable(true);
    if !wal && !journal {
        let result = examine(&immutable, supported, true).await;
        match result.as_ref().err().map(|error| error.downcast_ref()) {
            None | Some(Some(StoreError::NewerSchema { .. })) => return result,
            // Believe damage only if no other process was writing meanwhile.
            Some(Some(StoreError::Corrupt { .. })) if state() == before => return result,
            _ => {}
        }
    }
    let result = examine(&read_only, supported, true).await;
    let Err(error) = &result else {
        return Ok(());
    };
    if journal && error.downcast_ref() == Some(&StoreError::ReadOnly) {
        // An interrupted write has to be rolled back by a writable connection,
        // which repeats these checks. Until then only the version is reliable.
        return match examine(&immutable, supported, false).await {
            Err(error) if matches!(error.downcast_ref(), Some(StoreError::NewerSchema { .. })) => {
                Err(error)
            }
            _ => Ok(()),
        };
    }
    result
}

async fn examine(options: &SqliteConnectOptions, supported: usize, content: bool) -> Result<()> {
    let mut conn = SqliteConnection::connect_with(options)
        .await
        .map_err(db_error)?;
    let result: Result<_> = async {
        version(&mut conn, supported).await?;
        if content {
            quick_check(&mut conn).await?;
        }
        Ok(())
    }
    .await;
    let closed = conn.close().await.map_err(db_error);
    result.and(closed)
}

async fn prepare(pool: &SqlitePool, path: &Path, migrations: &[&str]) -> Result<()> {
    let mut conn = pool.acquire().await.map_err(db_error)?;
    // Again, because another process may have changed the file since `inspect`.
    let from = version(&mut conn, migrations.len()).await?;
    quick_check(&mut conn).await?;
    if from < migrations.len() {
        let existing: bool = sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM sqlite_master)")
            .fetch_one(&mut *conn)
            .await
            .map_err(db_error)?;
        if existing {
            backup(&mut conn, path, from).await?;
        }
        migrate(&mut conn, migrations).await?;
        prune_backups(path);
    }
    enable_wal(&mut conn).await
}

async fn version(conn: &mut SqliteConnection, supported: usize) -> Result<usize> {
    let found: i64 = sqlx::query_scalar("PRAGMA user_version")
        .fetch_one(conn)
        .await
        .map_err(db_error)?;
    usize::try_from(found)
        .ok()
        .filter(|found| *found <= supported)
        .ok_or_else(|| {
            StoreError::NewerSchema {
                found,
                supported: supported as i64,
            }
            .into()
        })
}

/// Stops at the first problem. The report itself is not surfaced.
async fn quick_check(conn: &mut SqliteConnection) -> Result<()> {
    let report: String = sqlx::query_scalar("PRAGMA quick_check(1)")
        .fetch_one(conn)
        .await
        .map_err(db_error)?;
    if report != "ok" {
        return Err(StoreError::Corrupt { backup: None }.into());
    }
    Ok(())
}

/// All pending steps commit together, or the database keeps its old version.
async fn migrate(conn: &mut SqliteConnection, migrations: &[&str]) -> Result<()> {
    let mut tx = conn.begin_with("BEGIN IMMEDIATE").await.map_err(db_error)?;
    // Another process may have upgraded while this one waited for the lock.
    let from = version(&mut tx, migrations.len()).await?;
    for sql in &migrations[from..] {
        sqlx::raw_sql(sql)
            .execute(&mut *tx)
            .await
            .map_err(db_error)?;
    }
    sqlx::raw_sql(&format!("PRAGMA user_version={}", migrations.len()))
        .execute(&mut *tx)
        .await
        .map_err(db_error)?;
    tx.commit().await.map_err(db_error)
}

/// Readers and one writer in separate processes no longer block each other.
/// SQLite keeps the previous mode where WAL is unavailable.
async fn enable_wal(conn: &mut SqliteConnection) -> Result<()> {
    let mode: String = sqlx::query_scalar("PRAGMA journal_mode")
        .fetch_one(&mut *conn)
        .await
        .map_err(db_error)?;
    if mode == "wal" {
        return Ok(());
    }
    let start = Instant::now();
    loop {
        let result = sqlx::raw_sql("PRAGMA journal_mode=WAL")
            .execute(&mut *conn)
            .await
            .map_err(db_error);
        match result {
            // SQLite does not apply the busy timeout to this switch.
            Err(error)
                if error.downcast_ref() == Some(&StoreError::Busy)
                    && start.elapsed() < BUSY_TIMEOUT =>
            {
                tokio::time::sleep(Duration::from_millis(25)).await;
            }
            result => return result.map(drop),
        }
    }
}

fn file_name(path: &Path) -> Result<&str> {
    path.file_name()
        .and_then(|name| name.to_str())
        .ok_or_else(|| StoreError::Other { code: None }.into())
}

/// Copy a consistent snapshot to `NAME.vVERSION-TIMESTAMP.bak`, prove that it
/// opens. Older copies stay until the upgrade has succeeded, except identical
/// ones, so retrying a failed upgrade does not pile them up.
async fn backup(conn: &mut SqliteConnection, path: &Path, from: usize) -> Result<()> {
    let time: String = sqlx::query_scalar("SELECT strftime('%Y%m%dT%H%M%fZ','now')")
        .fetch_one(&mut *conn)
        .await
        .map_err(db_error)?;
    let name = format!("{}.v{from}-{}.bak", file_name(path)?, time.replace('.', ""));
    let target = path.with_file_name(&name);
    let partial = path.with_file_name(format!("{name}.{}.partial", uuid::Uuid::new_v4()));
    let saved: Result<bool> = async {
        if !write_copy(conn, &partial, from).await? {
            return Ok(false);
        }
        std::fs::rename(&partial, &target).map_err(io_error)?;
        Ok(true)
    }
    .await;
    if !matches!(saved, Ok(true)) {
        let _ = std::fs::remove_file(&partial);
    }
    if saved? {
        remove_identical(path, &target, from);
    }
    Ok(())
}

/// Drop earlier copies that equal `target`. Best effort: another process with an
/// identical, later copy may already have removed `target`.
fn remove_identical(path: &Path, target: &Path, from: usize) {
    let Ok(name) = file_name(path) else { return };
    let prefix = format!("{name}.v{from}-");
    let Ok(copy) = std::fs::read(target) else {
        return;
    };
    // Only copies that sort before this one, so that two processes doing this at
    // once cannot remove each other's.
    for old in backups(path).iter().take_while(|old| *old != target) {
        if file_name(old).is_ok_and(|old| old.starts_with(&prefix))
            && std::fs::read(old).is_ok_and(|old| old == copy)
        {
            let _ = std::fs::remove_file(old);
        }
    }
}

/// Keep the newest copy of every schema version, then the most recent others up
/// to [`KEEP_BACKUPS`] in total.
fn prune_backups(path: &Path) {
    let mut versions = std::collections::HashSet::new();
    let (newest, repeated): (Vec<_>, Vec<_>) = siblings(path)
        .into_iter()
        .rev()
        .filter(|file| file.rest.is_empty())
        .partition(|file| versions.insert(file.version));
    for old in repeated
        .iter()
        .skip(KEEP_BACKUPS.saturating_sub(newest.len()))
    {
        let _ = std::fs::remove_file(&old.path);
    }
}

/// A process killed while copying leaves a file that may hold the full catalog.
fn remove_stale_partials(path: &Path) {
    for file in siblings(path) {
        let partial = file
            .rest
            .strip_prefix('.')
            .and_then(|rest| rest.split_once(".partial"))
            .is_some_and(|(id, side)| {
                uuid::Uuid::parse_str(id).is_ok()
                    && matches!(side, "" | "-journal" | "-wal" | "-shm")
            });
        // Another process may still be writing a recent one.
        let stale = || {
            let modified = std::fs::symlink_metadata(&file.path)?.modified()?;
            std::io::Result::Ok(modified.elapsed().is_ok_and(|age| age > STALE_PARTIAL))
        };
        if partial && stale().unwrap_or(false) {
            let _ = std::fs::remove_file(&file.path);
        }
    }
}

/// False when another process finished the upgrade first and made its own copy.
async fn write_copy(conn: &mut SqliteConnection, target: &Path, from: usize) -> Result<bool> {
    // Claim the file first: SQLite accepts an empty target, and the copy holds
    // the whole catalog, so keep it private to this user.
    let mut create = std::fs::OpenOptions::new();
    create.write(true).create_new(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut create, 0o600);
    let file = create.open(target).map_err(io_error)?;
    sqlx::query("VACUUM INTO ?")
        .bind(target.to_str())
        .execute(&mut *conn)
        .await
        .map_err(db_error)?;
    file.sync_all().map_err(io_error)?;
    drop(file);
    let mut copy = SqliteConnection::connect_with(&options(target).read_only(true))
        .await
        .map_err(db_error)?;
    let verified: Result<_> = async {
        quick_check(&mut copy).await?;
        sqlx::query_scalar::<_, i64>("PRAGMA user_version")
            .fetch_one(&mut copy)
            .await
            .map_err(db_error)
    }
    .await;
    copy.close().await.map_err(db_error)?;
    Ok(verified? == from as i64)
}

/// A file named `NAME.vVERSION-TIMESTAMP.bak`, plus `rest` if it is unfinished.
#[derive(PartialEq, Eq, PartialOrd, Ord)]
struct Sibling {
    time: String,
    version: u32,
    rest: String,
    path: PathBuf,
}

/// Everything `backup` has written for this database, oldest first.
fn siblings(path: &Path) -> Vec<Sibling> {
    let Ok(name) = file_name(path) else {
        return vec![];
    };
    let prefix = format!("{name}.v");
    let dir = match path.parent() {
        Some(dir) if !dir.as_os_str().is_empty() => dir,
        _ => Path::new("."),
    };
    let mut found: Vec<_> = std::fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|entry| {
            let file = entry.file_name();
            let (version, rest) = file.to_str()?.strip_prefix(&prefix)?.split_once('-')?;
            let (time, rest) = rest.split_once(".bak")?;
            let version = version.parse().ok()?;
            (time.len() == 19 && time.bytes().all(|b| b.is_ascii_alphanumeric())).then(|| Sibling {
                time: time.to_owned(),
                version,
                rest: rest.to_owned(),
                path: path.with_file_name(&file),
            })
        })
        .collect();
    found.sort();
    found
}

/// Finished automatic backups of this database, oldest first.
fn backups(path: &Path) -> Vec<PathBuf> {
    siblings(path)
        .into_iter()
        .filter(|file| file.rest.is_empty())
        .map(|file| file.path)
        .collect()
}

fn with_backup_hint(error: anyhow::Error, path: &Path) -> anyhow::Error {
    if !matches!(error.downcast_ref(), Some(StoreError::Corrupt { .. })) {
        return error;
    }
    let backup = backups(path).pop().and_then(|backup| {
        let name = file_name(&backup).ok()?;
        Some(name.chars().filter(|c| !c.is_control()).collect())
    });
    StoreError::Corrupt { backup }.into()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{NewHost, Store};

    // The complete schema of release 0.1.
    const RELEASE_0_1: &str = "
        CREATE TABLE hosts (id TEXT PRIMARY KEY, name TEXT NOT NULL, address TEXT NOT NULL COLLATE NOCASE, port INTEGER NOT NULL CHECK(port BETWEEN 1 AND 65535), username TEXT NOT NULL, folder TEXT NOT NULL, tags TEXT NOT NULL, pinned INTEGER NOT NULL, UNIQUE(address,port,username));
        CREATE TABLE sync_bases (repo TEXT PRIMARY KEY, ciphertext BLOB NOT NULL);";
    const ROWS: &str = "
        INSERT INTO hosts VALUES ('synthetic-id','Old','old.invalid',2222,'tester','lab','[\"a\"]',1);
        INSERT INTO sync_bases VALUES ('repo',x'0102');";
    const DEVICE: &str = "11111111-2222-4333-8444-555555555555";
    const HOST: &str = "11111111-2222-4333-8444-555555555556";

    fn host(address: &str) -> NewHost {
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
    async fn raw(path: &Path, sql: &str) {
        let mut conn = SqliteConnection::connect_with(&options(path).create_if_missing(true))
            .await
            .unwrap();
        sqlx::raw_sql(sql).execute(&mut conn).await.unwrap();
        conn.close().await.unwrap();
    }
    async fn text(store: &Store, sql: &str) -> String {
        sqlx::query_scalar(sql)
            .fetch_one(&store.pool)
            .await
            .unwrap()
    }
    async fn number(store: &Store, sql: &str) -> i64 {
        sqlx::query_scalar(sql)
            .fetch_one(&store.pool)
            .await
            .unwrap()
    }
    fn kind(error: &anyhow::Error) -> &StoreError {
        error.downcast_ref().unwrap()
    }

    #[tokio::test]
    async fn fresh_database_needs_no_backup_and_sets_connection_modes() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("fresh.db");
        let store = Store::open(&path).await.unwrap();
        assert!(backups(&path).is_empty());
        assert_eq!(
            number(&store, "PRAGMA user_version").await,
            MIGRATIONS.len() as i64
        );
        assert_eq!(text(&store, "PRAGMA journal_mode").await, "wal");
        assert_eq!(number(&store, "PRAGMA foreign_keys").await, 1);
        assert_eq!(number(&store, "PRAGMA synchronous").await, 1);
        assert_eq!(number(&store, "PRAGMA busy_timeout").await, 5000);
        assert_eq!(store.settings().await.unwrap(), Default::default());
        assert_eq!(store.remembered_device().await.unwrap(), None);
        assert!(store.project_paths(None).await.unwrap().is_empty());
    }

    #[tokio::test]
    async fn first_release_is_adopted_and_its_backup_restores() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("old.db");
        raw(&path, &format!("{RELEASE_0_1}{ROWS}")).await;
        let store = Store::open(&path).await.unwrap();
        let hosts = store.list_hosts().await.unwrap();
        assert_eq!(hosts.len(), 1);
        assert_eq!(hosts[0].id, "synthetic-id");
        assert_eq!(hosts[0].tags, ["a"]);
        assert!(store.has_sync_base("repo").await.unwrap());
        store.save_bookmark(&hosts[0], "/new").await.unwrap();
        store.delete_host("synthetic-id").await.unwrap();
        store.pool.close().await;

        let saved = backups(&path);
        assert_eq!(saved.len(), 1);
        assert!(file_name(&saved[0]).unwrap().starts_with("old.db.v0-"));
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(&saved[0]).unwrap().permissions().mode();
            assert_eq!(mode & 0o777, 0o600);
        }
        let restored = dir.path().join("restored.db");
        std::fs::copy(&saved[0], &restored).unwrap();
        let store = Store::open(&restored).await.unwrap();
        assert_eq!(store.list_hosts().await.unwrap(), hosts);
        assert!(store.has_sync_base("repo").await.unwrap());
        // Nothing left to upgrade, so reopening makes no further copy.
        store.pool.close().await;
        Store::open(&restored).await.unwrap();
        assert_eq!(backups(&restored).len(), 1);
    }

    #[tokio::test]
    async fn unversioned_current_schema_keeps_every_row_and_the_sync_clock() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("current.db");
        // What 0.3 left behind: the same tables with no version recorded.
        raw(&path, MIGRATIONS[0]).await;
        raw(
            &path,
            &format!(
                "{ROWS}
                INSERT INTO sync_device VALUES (1,'{DEVICE}');
                INSERT INTO project_paths VALUES (7,'/synthetic');
                INSERT INTO local_ssh_keys VALUES ('synthetic-id','old.invalid',2222,'tester',x'0A');
                UPDATE workspace_settings SET value=replace(value,'290','300');"
            ),
        )
        .await;
        let store = Store::open(&path).await.unwrap();
        assert_eq!(
            store.remembered_device().await.unwrap().as_deref(),
            Some(DEVICE)
        );
        assert_eq!(store.project_paths(None).await.unwrap(), ["/synthetic"]);
        assert!(store.has_private_key("synthetic-id").await.unwrap());
        assert_eq!(store.settings().await.unwrap().sidebar_width, 300);
        assert_eq!(store.sync_tick().await.unwrap(), 2);
        assert_eq!(backups(&path).len(), 1);
    }

    #[tokio::test]
    async fn version_one_gains_the_ssh_tables_and_keeps_every_row() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("one.db");
        raw(&path, MIGRATIONS[0]).await;
        raw(
            &path,
            &format!(
                "{ROWS}
                INSERT INTO local_ssh_keys VALUES ('synthetic-id','old.invalid',2222,'tester',x'0A');
                PRAGMA user_version=1;"
            ),
        )
        .await;
        // Read-only tools accept the older version as it is.
        let reader = Store::open_read_only(&path).await.unwrap();
        assert_eq!(reader.list_hosts().await.unwrap().len(), 1);
        reader.pool.close().await;
        assert!(backups(&path).is_empty());

        let store = Store::open(&path).await.unwrap();
        assert_eq!(
            number(&store, "PRAGMA user_version").await,
            MIGRATIONS.len() as i64
        );
        assert_eq!(store.list_hosts().await.unwrap()[0].id, "synthetic-id");
        assert!(store.has_private_key("synthetic-id").await.unwrap());
        assert!(store.has_sync_base("repo").await.unwrap());
        assert!(
            store
                .host_keys("old.invalid", 2222)
                .await
                .unwrap()
                .is_empty()
        );
        assert!(store.all_ssh_preferences().await.unwrap().is_empty());
        assert!(store.ssh_secret_hosts().await.unwrap().is_empty());
        let saved = backups(&path);
        assert_eq!(saved.len(), 1);
        assert!(file_name(&saved[0]).unwrap().starts_with("one.db.v1-"));
    }

    /// A catalog as release 0.4 left it: hosts, profiles, logins, keys and SSH state.
    async fn version_two(path: &Path) {
        raw(path, MIGRATIONS[0]).await;
        raw(path, MIGRATIONS[1]).await;
        let vpn = r#"{"name":"Work","kind":"openconnect","host":null,"listenPort":0,"target":"","targetPort":0,"gateway":"vpn.invalid","protocol":"gp","username":"user@corp.invalid"}"#;
        let tunnel = r#"{"name":"Proxy","kind":"dynamic","host":{"id":"11111111-2222-4333-8444-555555555556","address":"old.invalid","port":2222,"username":"tester"},"listenPort":1080,"target":"","targetPort":0,"gateway":"","protocol":"","username":""}"#;
        raw(
            path,
            &format!(
                "{ROWS} UPDATE hosts SET id='{HOST}';
                INSERT INTO local_ssh_keys VALUES ('{HOST}','old.invalid',2222,'tester',x'0A');
                INSERT INTO local_ssh_hosts VALUES ('{HOST}','agent','system');
                INSERT INTO local_host_keys VALUES ('old.invalid',2222,'ssh-ed25519','ssh-ed25519 AAAA',1);
                INSERT INTO network_profiles(id,revision,name,spec) VALUES
                    ('{DEVICE}','r1','Work','{vpn}'),('11111111-2222-4333-8444-555555555557','r2','Proxy','{tunnel}');
                INSERT INTO local_vpn_logins(profile_id,revision,marker,binding,has_password,pin_count)
                    VALUES ('{DEVICE}','r1','m','b',1,2);
                PRAGMA user_version=2;"
            ),
        )
        .await;
    }
    async fn assert_version_two_rows(store: &Store) {
        assert_eq!(store.list_hosts().await.unwrap()[0].id, HOST);
        assert!(store.has_private_key(HOST).await.unwrap());
        assert_eq!(store.all_ssh_preferences().await.unwrap().len(), 1);
        assert_eq!(store.host_keys("old.invalid", 2222).await.unwrap().len(), 1);
        assert!(store.has_sync_base("repo").await.unwrap());
        let list = store.list_network_profiles().await.unwrap();
        assert_eq!((list.profiles.len(), list.unreadable), (2, 0));
        let login = &store.vpn_logins().await.unwrap()[DEVICE];
        assert_eq!((login.has_password, login.pin_count), (true, 2));
    }

    #[tokio::test]
    async fn version_two_gains_the_vpn_tables_and_keeps_every_row() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("two.db");
        version_two(&path).await;
        let reader = Store::open_read_only(&path).await.unwrap();
        assert_version_two_rows(&reader).await;
        reader.pool.close().await;

        let store = Store::open(&path).await.unwrap();
        assert_eq!(
            number(&store, "PRAGMA user_version").await,
            MIGRATIONS.len() as i64
        );
        assert_version_two_rows(&store).await;
        assert!(store.vpn_options().await.unwrap().is_empty());
        assert!(store.vpn_material_kinds().await.unwrap().is_empty());
        let settings = store.desktop_settings().await.unwrap();
        assert_eq!(
            (settings.on_close.as_str(), settings.notify),
            ("auto", true)
        );
        // Older releases read what this one publishes.
        assert_eq!(store.sync_state("repo").await.unwrap().0.version(), 3);
        store.pool.close().await;

        // The copy is a working version two database.
        let saved = backups(&path);
        assert_eq!(saved.len(), 1);
        assert!(file_name(&saved[0]).unwrap().starts_with("two.db.v2-"));
        let old = Store::open_read_only(&saved[0]).await.unwrap();
        assert_eq!(number(&old, "PRAGMA user_version").await, 2);
        assert_version_two_rows(&old).await;
    }

    #[tokio::test]
    async fn failed_vpn_upgrade_leaves_version_two() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("two.db");
        version_two(&path).await;
        // One failure after every new table exists, one in the middle.
        let late = format!("{} SELECT * FROM missing_table;", MIGRATIONS[2]);
        assert!(
            open(&path, &[MIGRATIONS[0], MIGRATIONS[1], &late])
                .await
                .is_err()
        );
        raw(&path, "CREATE TABLE local_desktop (x)").await;
        assert!(Store::open(&path).await.is_err());

        let old = open(&path, &MIGRATIONS[..2]).await.unwrap();
        let tables: i64 =
            sqlx::query_scalar("SELECT COUNT(*) FROM sqlite_master WHERE name LIKE 'local_vpn_%' AND name NOT LIKE '%logins%'")
                .fetch_one(&old)
                .await
                .unwrap();
        assert_eq!(tables, 0);
        old.close().await;
        assert_eq!(backups(&path).len(), 2);

        raw(&path, "DROP TABLE local_desktop").await;
        assert_version_two_rows(&Store::open(&path).await.unwrap()).await;
    }

    /// Version three with rows in every table it has.
    async fn version_three(path: &Path) {
        version_two(path).await;
        raw(path, MIGRATIONS[2]).await;
        raw(
            path,
            &format!(
                "INSERT INTO directory_bookmarks VALUES ('{HOST}','old.invalid',2222,'tester','/srv');
                INSERT INTO host_scripts VALUES
                    ('{DEVICE}','r1','{HOST}','old.invalid',2222,'tester','Uptime','uptime','/srv');
                INSERT INTO local_layouts VALUES ('Synthetic','{{}}');
                INSERT INTO layout_state VALUES (1,1,1,'Synthetic');
                INSERT INTO project_paths VALUES (7,'/synthetic');
                INSERT INTO sync_device VALUES (1,'{DEVICE}');
                INSERT INTO local_ssh_secrets VALUES
                    ('marker','{HOST}','old.invalid',2222,'tester','password','binding');
                INSERT INTO local_vpn_options VALUES ('{DEVICE}',0,1,'v1:x','{{}}',1);
                INSERT INTO local_vpn_material VALUES ('{DEVICE}','[\"ca\"]',zeroblob(40));
                INSERT INTO local_vpn_passphrases VALUES ('marker','{DEVICE}','binding');
                UPDATE local_desktop SET on_close='quit',notify=0;
                PRAGMA user_version=3;"
            ),
        )
        .await;
    }
    /// Every object of the schema: its name and SQL.
    async fn objects(conn: &mut SqliteConnection) -> Vec<(String, String)> {
        sqlx::query_as("SELECT name,coalesce(sql,'') FROM sqlite_master ORDER BY name")
            .fetch_all(conn)
            .await
            .unwrap()
    }
    /// Every row of every table, exactly as stored.
    async fn dump(conn: &mut SqliteConnection) -> std::collections::BTreeMap<String, Vec<String>> {
        let tables: Vec<(String, String)> = sqlx::query_as(
            "SELECT m.name,(SELECT group_concat('quote('||c.name||')','||'',''||')
                FROM pragma_table_info(m.name) c)
             FROM sqlite_master m WHERE m.type='table'",
        )
        .fetch_all(&mut *conn)
        .await
        .unwrap();
        let mut rows = std::collections::BTreeMap::new();
        for (table, columns) in tables {
            let sql = format!("SELECT {columns} FROM {table} ORDER BY 1");
            let found = sqlx::query_scalar(&sql).fetch_all(&mut *conn).await;
            rows.insert(table, found.unwrap());
        }
        rows
    }
    async fn connection(path: &Path) -> SqliteConnection {
        SqliteConnection::connect_with(&options(path).read_only(true))
            .await
            .unwrap()
    }

    #[tokio::test]
    async fn version_three_gains_the_tool_tables_and_keeps_every_row() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("three.db");
        version_three(&path).await;
        let mut old = connection(&path).await;
        let (old_objects, old_rows) = (objects(&mut old).await, dump(&mut old).await);
        old.close().await.unwrap();
        assert_eq!(old_rows.len(), 20);
        assert!(old_rows.values().all(|rows| !rows.is_empty()));

        let store = Store::open(&path).await.unwrap();
        assert_eq!(number(&store, "PRAGMA user_version").await, 4);
        assert_version_two_rows(&store).await;
        assert!(store.monitored_hosts().await.unwrap().is_empty());
        assert_eq!(store.docker_engine(None).await.unwrap(), None);
        store.pool.close().await;
        let mut new = connection(&path).await;
        let mut rows = dump(&mut new).await;
        let new_objects = objects(&mut new).await;
        new.close().await.unwrap();
        let added: Vec<_> = rows
            .extract_if(.., |table, _| !old_rows.contains_key(table))
            .collect();
        assert_eq!(rows, old_rows);
        assert_eq!(added.len(), 6);
        assert!(added.iter().all(|(_, rows)| rows.is_empty()));
        assert!(old_objects.iter().all(|o| new_objects.contains(o)));
        // No trigger, neither for sync nor for anything else.
        assert!(
            new_objects
                .iter()
                .filter(|o| !old_objects.contains(o))
                .all(|(_, sql)| sql.is_empty() || sql.starts_with("CREATE TABLE"))
        );

        // A new database gets the same schema.
        let fresh = dir.path().join("fresh.db");
        Store::open(&fresh).await.unwrap().pool.close().await;
        let mut fresh = connection(&fresh).await;
        assert_eq!(objects(&mut fresh).await, new_objects);
        fresh.close().await.unwrap();

        // The copy is a working version three database, and there is only one.
        Store::open(&path).await.unwrap().pool.close().await;
        let saved = backups(&path);
        assert_eq!(saved.len(), 1);
        assert!(file_name(&saved[0]).unwrap().starts_with("three.db.v3-"));
        let mut copy = connection(&saved[0]).await;
        assert_eq!(version(&mut copy, 3).await.unwrap(), 3);
        assert_eq!(dump(&mut copy).await, old_rows);
        copy.close().await.unwrap();
    }

    #[tokio::test]
    async fn failed_tools_upgrade_leaves_version_three() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("three.db");
        version_three(&path).await;
        // The last table exists already, so the step fails near its end.
        raw(&path, "CREATE TABLE local_compose_projects (x)").await;
        assert!(Store::open(&path).await.is_err());
        let mut old = connection(&path).await;
        assert_eq!(version(&mut old, 3).await.unwrap(), 3);
        assert_eq!(dump(&mut old).await.len(), 21);
        old.close().await.unwrap();
        raw(&path, "DROP TABLE local_compose_projects").await;
        assert_version_two_rows(&Store::open(&path).await.unwrap()).await;
    }

    #[tokio::test]
    async fn newer_schema_is_refused_without_changes() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("newer.db");
        raw(&path, &format!("{RELEASE_0_1} PRAGMA user_version=99;")).await;
        let before = std::fs::read(&path).unwrap();
        for result in [Store::open(&path).await, Store::open_read_only(&path).await] {
            let error = result.err().unwrap();
            assert_eq!(
                kind(&error),
                &StoreError::NewerSchema {
                    found: 99,
                    supported: MIGRATIONS.len() as i64
                }
            );
            assert!(error.to_string().contains("Update rs-termix"));
        }
        assert_eq!(std::fs::read(&path).unwrap(), before);
        assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 1);
    }

    #[tokio::test]
    async fn later_steps_run_in_order_roll_back_together_and_rotate_backups() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("steps.db");
        let store = Store::open(&path).await.unwrap();
        store.add_host(host("one.invalid")).await.unwrap();
        store.pool.close().await;

        let mut steps = MIGRATIONS.to_vec();
        steps.push("ALTER TABLE hosts ADD COLUMN note TEXT");
        steps.push("UPDATE hosts SET note='kept'; SELECT * FROM missing_table");
        assert!(open(&path, &steps).await.is_err());
        let store = Store::open(&path).await.unwrap();
        assert_eq!(
            number(&store, "SELECT COUNT(*) FROM pragma_table_info('hosts')").await,
            8
        );
        store.pool.close().await;

        steps[MIGRATIONS.len() + 1] = "UPDATE hosts SET note='kept'";
        for _ in 0..KEEP_BACKUPS {
            open(&path, &steps).await.unwrap().close().await;
            steps.push("UPDATE hosts SET note=note||'+'");
        }
        let pool = open(&path, &steps).await.unwrap();
        let note: String = sqlx::query_scalar("SELECT note FROM hosts")
            .fetch_one(&pool)
            .await
            .unwrap();
        assert_eq!(note, "kept+++");
        // One for each version that was upgraded, in order.
        let saved: Vec<_> = siblings(&path).iter().map(|file| file.version).collect();
        let first = MIGRATIONS.len() as u32;
        assert_eq!(saved, [first, first + 2, first + 3, first + 4]);
        assert!(
            !std::fs::read_dir(dir.path())
                .unwrap()
                .flatten()
                .any(|e| e.file_name().to_string_lossy().ends_with(".partial"))
        );
    }

    #[tokio::test]
    async fn damaged_files_name_the_backup_and_are_not_replaced() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("damaged.db");
        raw(&path, &format!("{RELEASE_0_1}{ROWS}")).await;
        Store::open(&path).await.unwrap().pool.close().await;
        let backup = file_name(&backups(&path)[0]).unwrap().to_owned();

        let whole = std::fs::read(&path).unwrap();
        let mut garbled = whole.clone();
        garbled[4096..12288].fill(0xA5);
        for bytes in [
            whole[..whole.len() / 2].to_vec(),
            whole[..700].to_vec(),
            garbled,
            vec![0x5A; 5000],
        ] {
            std::fs::write(&path, &bytes).unwrap();
            for result in [Store::open(&path).await, Store::open_read_only(&path).await] {
                let error = result.err().unwrap();
                assert_eq!(
                    kind(&error),
                    &StoreError::Corrupt {
                        backup: Some(backup.clone())
                    }
                );
                assert!(error.to_string().contains(&backup));
                assert!(!error.to_string().contains(dir.path().to_str().unwrap()));
            }
            assert_eq!(std::fs::read(&path).unwrap(), bytes);
        }
    }

    fn listing(dir: &Path) -> Vec<String> {
        let mut names: Vec<_> = std::fs::read_dir(dir)
            .unwrap()
            .map(|entry| entry.unwrap().file_name().into_string().unwrap())
            .collect();
        names.sort();
        names
    }
    fn side(path: &Path, suffix: &str) -> PathBuf {
        path.with_file_name(format!("{}{suffix}", file_name(path).unwrap()))
    }
    /// Run `sql` and copy the files while the writer is still open, as a crash
    /// would leave them.
    async fn crashed(path: &Path, sql: &str, suffix: &str) {
        let live = path.with_file_name("live.db");
        std::fs::copy(path, &live).unwrap();
        let mut conn = SqliteConnection::connect_with(&options(&live))
            .await
            .unwrap();
        sqlx::raw_sql(sql).execute(&mut conn).await.unwrap();
        std::fs::copy(&live, path).unwrap();
        std::fs::copy(side(&live, suffix), side(path, suffix)).unwrap();
        conn.close().await.unwrap();
        std::fs::remove_file(&live).unwrap();
    }

    #[tokio::test]
    async fn refused_files_with_a_leftover_wal_are_not_modified() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("wal.db");
        let wal = side(&path, "-wal");
        raw(
            &path,
            &format!("{RELEASE_0_1}{ROWS} PRAGMA journal_mode=WAL;"),
        )
        .await;
        let clean = std::fs::read(&path).unwrap();
        let grow = "INSERT INTO sync_bases VALUES ('big',zeroblob(60000));";

        // The newer version is recorded only in the -wal.
        crashed(&path, &format!("{grow} PRAGMA user_version=99;"), "-wal").await;
        assert_eq!(std::fs::read(&path).unwrap(), clean);
        let log = std::fs::read(&wal).unwrap();
        assert!(!log.is_empty());
        for _ in 0..2 {
            for result in [Store::open_read_only(&path).await, Store::open(&path).await] {
                assert!(matches!(
                    kind(&result.err().unwrap()),
                    StoreError::NewerSchema { found: 99, .. }
                ));
                assert_eq!(std::fs::read(&path).unwrap(), clean);
                assert_eq!(std::fs::read(&wal).unwrap(), log);
            }
        }

        // Damage in pages that the -wal does not replace.
        std::fs::remove_file(&wal).unwrap();
        crashed(&path, grow, "-wal").await;
        let log = std::fs::read(&wal).unwrap();
        for damaged in [
            clean[..clean.len() / 2].to_vec(),
            [&clean[..4096], &vec![0xA5; clean.len() - 4096]].concat(),
            vec![],
        ] {
            std::fs::write(&path, &damaged).unwrap();
            for result in [Store::open_read_only(&path).await, Store::open(&path).await] {
                assert_eq!(
                    kind(&result.err().unwrap()),
                    &StoreError::Corrupt { backup: None }
                );
                assert_eq!(std::fs::read(&path).unwrap(), damaged);
                assert_eq!(std::fs::read(&wal).unwrap(), log);
            }
        }

        // An undamaged file still recovers what the -wal holds.
        std::fs::write(&path, &clean).unwrap();
        let store = Store::open(&path).await.unwrap();
        assert!(store.has_sync_base("big").await.unwrap());
    }

    #[tokio::test]
    async fn refused_wal_database_gains_no_side_files() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("cl?ean %41.db");
        raw(
            &path,
            &format!("{RELEASE_0_1} PRAGMA journal_mode=WAL; PRAGMA user_version=99;"),
        )
        .await;
        let before = std::fs::read(&path).unwrap();
        for result in [Store::open_read_only(&path).await, Store::open(&path).await] {
            assert!(matches!(
                kind(&result.err().unwrap()),
                StoreError::NewerSchema { found: 99, .. }
            ));
        }
        assert_eq!(std::fs::read(&path).unwrap(), before);
        assert_eq!(listing(dir.path()), ["cl?ean %41.db"]);
    }

    #[tokio::test]
    async fn interrupted_write_of_an_old_release_is_rolled_back() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("hot.db");
        raw(&path, &format!("{RELEASE_0_1}{ROWS}")).await;
        let clean = std::fs::read(&path).unwrap();
        // A tiny cache makes SQLite write uncommitted pages to the file.
        let sql = "PRAGMA cache_size=1; BEGIN IMMEDIATE; DELETE FROM hosts;
            INSERT INTO sync_bases VALUES ('a',zeroblob(90000));
            INSERT INTO sync_bases VALUES ('b',zeroblob(90000));";
        crashed(&path, sql, "-journal").await;
        assert_ne!(std::fs::read(&path).unwrap(), clean);
        let store = Store::open(&path).await.unwrap();
        assert_eq!(store.list_hosts().await.unwrap().len(), 1);
        assert!(!store.has_sync_base("a").await.unwrap());
        store.pool.close().await;

        // The same leftovers under a newer version are refused as they are.
        std::fs::write(&path, &clean).unwrap();
        raw(&path, "PRAGMA user_version=99").await;
        crashed(&path, sql, "-journal").await;
        let journal = side(&path, "-journal");
        let before = (
            std::fs::read(&path).unwrap(),
            std::fs::read(&journal).unwrap(),
        );
        let error = Store::open(&path).await.err().unwrap();
        assert!(matches!(kind(&error), StoreError::NewerSchema { .. }));
        let after = (
            std::fs::read(&path).unwrap(),
            std::fs::read(&journal).unwrap(),
        );
        assert!(before == after);
    }

    #[tokio::test]
    async fn failed_upgrades_keep_the_backups_of_earlier_versions() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("retry.db");
        raw(&path, &format!("{RELEASE_0_1}{ROWS}")).await;
        Store::open(&path).await.unwrap().pool.close().await;
        let original = backups(&path);
        assert_eq!(original.len(), 1);

        let mut steps = MIGRATIONS.to_vec();
        steps.push("SELECT * FROM missing_table");
        for _ in 0..KEEP_BACKUPS + 2 {
            assert!(open(&path, &steps).await.is_err());
            // Unchanged data needs one copy, however often this is retried.
            assert_eq!(backups(&path).len(), 2);
        }
        assert_eq!(backups(&path)[0], original[0]);

        // Different data gets its own copy, and none is dropped before success.
        for i in 0..KEEP_BACKUPS {
            raw(
                &path,
                &format!("INSERT INTO sync_bases VALUES ('r{i}',x'00')"),
            )
            .await;
            assert!(open(&path, &steps).await.is_err());
        }
        assert_eq!(backups(&path).len(), 2 + KEEP_BACKUPS);
        let newest = backups(&path).pop().unwrap();
        *steps.last_mut().unwrap() = "ALTER TABLE hosts ADD COLUMN note TEXT";
        open(&path, &steps).await.unwrap().close().await;
        let kept = backups(&path);
        assert_eq!(kept.len(), KEEP_BACKUPS);
        assert_eq!(kept[0], original[0]);
        assert!(kept[2] >= newest);
    }

    #[test]
    fn deduplication_tolerates_a_copy_removed_by_another_process() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("race.db");
        let copy = |time: &str| side(&path, &format!(".v0-{time}.bak"));
        let earlier = copy("20200101T000000000Z");
        std::fs::write(&earlier, b"same").unwrap();
        // Gone already: nothing to compare with, so nothing is removed.
        remove_identical(&path, &copy("20200102T000000000Z"), 0);
        assert!(earlier.exists());
        let later = copy("20200103T000000000Z");
        std::fs::write(&later, b"same").unwrap();
        remove_identical(&path, &later, 0);
        assert!(!earlier.exists() && later.exists());
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn wal_database_in_a_read_only_directory_can_be_read() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("sealed.db");
        let store = Store::open(&path).await.unwrap();
        store.add_host(host("one.invalid")).await.unwrap();
        store.pool.close().await;
        let mode =
            |mode| std::fs::set_permissions(dir.path(), std::fs::Permissions::from_mode(mode));
        mode(0o555).unwrap();
        // Permissions do not bind root, so there is nothing to test then.
        if std::fs::write(dir.path().join("probe"), b"").is_ok() {
            mode(0o700).unwrap();
            return;
        }
        let hosts = match Store::open_read_only(&path).await {
            Ok(store) => store.list_hosts().await,
            Err(error) => Err(error),
        };
        mode(0o700).unwrap();
        assert_eq!(hosts.unwrap().len(), 1);
    }

    #[tokio::test]
    async fn abandoned_partial_copies_are_removed_on_open() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("partial.db");
        let id = uuid::Uuid::new_v4();
        let time = "20200101T000000000Z";
        let old = std::time::SystemTime::now() - 2 * STALE_PARTIAL;
        let make = |name: String, stale: bool| {
            let file = std::fs::File::create(dir.path().join(name)).unwrap();
            if stale {
                file.set_modified(old).unwrap();
            }
        };
        make(format!("partial.db.v0-{time}.bak.{id}.partial"), true);
        make(
            format!("partial.db.v0-{time}.bak.{id}.partial-journal"),
            true,
        );
        // In progress, of another database, or not written by this program.
        let mut kept = vec![
            format!("partial.db.v1-{time}.bak.{id}.partial"),
            format!("other.db.v0-{time}.bak.{id}.partial"),
            format!("partial.db.v0-{time}.bak.mine.partial"),
            "partial.db.partial".to_owned(),
        ];
        for (i, name) in kept.iter().enumerate() {
            make(name.clone(), i > 0);
        }
        Store::open(&path).await.unwrap().pool.close().await;
        kept.push("partial.db".into());
        kept.sort();
        assert_eq!(listing(dir.path()), kept);
    }

    #[tokio::test]
    async fn emptied_database_is_damaged_only_if_it_has_backups() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("empty.db");
        raw(&path, &format!("{RELEASE_0_1}{ROWS}")).await;
        Store::open(&path).await.unwrap().pool.close().await;
        let backup = backups(&path).pop().unwrap();
        std::fs::write(&path, b"").unwrap();
        let before = listing(dir.path());
        for result in [Store::open(&path).await, Store::open_read_only(&path).await] {
            assert_eq!(
                kind(&result.err().unwrap()),
                &StoreError::Corrupt {
                    backup: Some(file_name(&backup).unwrap().to_owned())
                }
            );
        }
        assert_eq!(std::fs::metadata(&path).unwrap().len(), 0);
        assert_eq!(listing(dir.path()), before);

        std::fs::remove_file(&backup).unwrap();
        let store = Store::open(&path).await.unwrap();
        assert!(store.list_hosts().await.unwrap().is_empty());
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn two_handles_interleave_and_wait_for_each_other() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("shared.db");
        raw(&path, &format!("{RELEASE_0_1}{ROWS}")).await;
        // Both race to back up, upgrade and switch the journal mode.
        let (a, b) = tokio::join!(Store::open(&path), Store::open(&path));
        let (a, b) = (a.unwrap(), b.unwrap());
        let writes = |store: Store, name: &'static str| {
            tokio::spawn(async move {
                for i in 0..40 {
                    let address = format!("{name}-{i}.invalid");
                    let saved = store.add_host(host(&address)).await.unwrap();
                    store.save_bookmark(&saved, "/data").await.unwrap();
                    store.project_paths(Some(&address)).await.unwrap();
                    let row =
                        serde_json::json!([{"ip": format!("import-{address}"), "username": "u"}]);
                    let row = serde_json::to_vec(&row).unwrap();
                    store.import_termix(&row, true).await.unwrap();
                }
            })
        };
        let (left, right) = tokio::join!(writes(a.clone(), "a"), writes(b.clone(), "b"));
        left.unwrap();
        right.unwrap();
        assert_eq!(a.list_hosts().await.unwrap().len(), 161);
        assert_eq!(b.list_hosts().await.unwrap().len(), 161);

        // A held write lock blocks neither reads nor opening, and a second
        // writer waits for it instead of failing.
        let lock = a.write_tx().await.unwrap();
        assert_eq!(b.list_hosts().await.unwrap().len(), 161);
        let third = Store::open(&path).await.unwrap();
        let waiting = tokio::spawn(async move { third.add_host(host("late.invalid")).await });
        tokio::time::sleep(Duration::from_millis(200)).await;
        assert!(!waiting.is_finished());
        lock.commit().await.unwrap();
        waiting.await.unwrap().unwrap();
        assert_eq!(b.list_hosts().await.unwrap().len(), 162);
    }
}
