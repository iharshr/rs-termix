//! Local, credential-free SSH profiles and conservative Termix imports.
mod import_credentials;
mod network;
pub use network::*;
mod account;
mod error;
pub use error::StoreError;
use error::db_error;
mod inventory;
mod layouts;
mod local_keys;
mod local_ssh;
mod local_tools;
mod local_vpn;
pub use inventory::WorkspaceCounts;
pub use layouts::{Layout, LayoutTab};
pub use local_keys::KeyChange;
pub use local_ssh::{HostKey, SshPreferences, SshSecretRef};
pub use local_tools::{ComposeProject, FileEndpoint, FileProtocol};
pub use local_vpn::{DesktopSettings, MaterialChange, VpnOptions, VpnPassphrase};
pub mod vpn_material;
/// The portable OpenVPN settings and their only validation.
pub use rs_termix_sync::openvpn;
pub use rs_termix_sync::openvpn::OpenVpnSpec;
mod schema;
mod scripts;
mod workspace;
pub use scripts::*;

use anyhow::{Result, anyhow, bail};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sqlx::{Row, Sqlite, SqlitePool, Transaction};
use std::{
    collections::{HashMap, HashSet},
    path::Path,
};

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct Host {
    pub id: String,
    pub name: String,
    pub address: String,
    pub port: u16,
    pub username: String,
    pub folder: String,
    pub tags: Vec<String>,
    pub pinned: bool,
}
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct NewHost {
    pub name: String,
    pub address: String,
    #[serde(default = "default_port")]
    pub port: u16,
    pub username: String,
    #[serde(default)]
    pub folder: String,
    #[serde(default)]
    pub tags: Vec<String>,
    #[serde(default)]
    pub pinned: bool,
}
fn default_port() -> u16 {
    22
}
#[derive(Debug, Serialize)]
pub struct ImportReport {
    pub hosts: Vec<NewHost>,
    pub skipped: usize,
    pub warnings: Vec<String>,
    pub applied: bool,
    pub keys_new: usize,
    pub keys_matching: usize,
    pub keys_unavailable: usize,
    pub keys_existing: usize,
}
#[derive(Clone)]
pub struct Store {
    pool: SqlitePool,
}
fn validate(h: &NewHost) -> Result<()> {
    if !valid_address(&h.address)
        || !valid_username(&h.username)
        || h.port == 0
        || [&h.name, &h.address, &h.username]
            .iter()
            .any(|v| v.trim().is_empty() || v.chars().any(char::is_control))
        || h.address.starts_with('-')
        || h.username.starts_with('-')
        || h.address.chars().any(char::is_whitespace)
        || h.username.chars().any(char::is_whitespace)
        || h.folder.len() > 4096
        || h.folder.chars().any(char::is_control)
        || h.tags.len() > 100
        || h.tags
            .iter()
            .any(|t| t.len() > 256 || t.chars().any(char::is_control))
    {
        bail!("Invalid SSH profile fields");
    }
    // The tightest sync limit. Address, user, folder and tag bounds above are
    // already within theirs, so each saved host is acceptable to sync.
    if h.name.len() > rs_termix_sync::MAX_NAME_BYTES {
        bail!("Host name is longer than 256 bytes");
    }
    Ok(())
}
pub use rs_termix_sync::valid_directory;
pub fn valid_address(address: &str) -> bool {
    if address.parse::<std::net::IpAddr>().is_ok() {
        return true;
    }
    let name = address.strip_suffix('.').unwrap_or(address);
    !name.is_empty()
        && name.len() <= 253
        && name.split('.').all(|label| {
            !label.is_empty()
                && label.len() <= 63
                && !label.starts_with('-')
                && !label.ends_with('-')
                && label
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b == b'-')
        })
}
pub fn valid_username(user: &str) -> bool {
    !user.is_empty()
        && user.len() <= 128
        && !user.starts_with('-')
        && user
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"_.-".contains(&b))
}
fn identity(h: &NewHost) -> (String, u16, String) {
    (h.address.to_lowercase(), h.port, h.username.clone())
}
impl Store {
    /// Open or create the catalog, upgrading an older schema in place. An
    /// existing database is copied next to itself before any upgrade.
    /// Failures carry a [`StoreError`].
    pub async fn open(path: &Path) -> Result<Self> {
        schema::open(path, schema::MIGRATIONS)
            .await
            .map(|pool| Self { pool })
    }
    /// Take the write lock up front. A deferred transaction that reads first
    /// cannot wait for another process once it needs to write.
    async fn write_tx(&self) -> Result<Transaction<'static, Sqlite>> {
        self.pool
            .begin_with("BEGIN IMMEDIATE")
            .await
            .map_err(db_error)
    }
    pub async fn list_hosts(&self) -> Result<Vec<Host>> {
        let rows = sqlx::query("SELECT * FROM hosts ORDER BY pinned DESC, name COLLATE NOCASE, id")
            .fetch_all(&self.pool)
            .await
            .map_err(db_error)?;
        rows.into_iter().map(host_from_row).collect()
    }

    /// Local paths only. Never include project data in the profile sync snapshot.
    pub async fn project_paths(&self, opened: Option<&str>) -> Result<Vec<String>> {
        let mut transaction = if opened.is_some() {
            self.write_tx().await?
        } else {
            self.pool.begin().await.map_err(db_error)?
        };
        if let Some(path) = opened {
            if path.is_empty() || path.len() > 4096 || path.chars().any(char::is_control) {
                bail!("Unsupported project path")
            }
            sqlx::query("INSERT OR REPLACE INTO project_paths(path) VALUES (?)")
                .bind(path)
                .execute(&mut *transaction)
                .await
                .map_err(db_error)?;
            sqlx::query("DELETE FROM project_paths WHERE id NOT IN (SELECT id FROM project_paths ORDER BY id DESC LIMIT 12)")
                .execute(&mut *transaction).await.map_err(db_error)?;
        }
        let paths = sqlx::query_scalar(
            "SELECT path FROM project_paths WHERE length(path) <= 4096 ORDER BY id DESC LIMIT 12",
        )
        .fetch_all(&mut *transaction)
        .await
        .map_err(db_error)?;
        transaction.commit().await.map_err(db_error)?;
        Ok(paths)
    }
    pub async fn get_host(&self, id: &str) -> Result<Option<Host>> {
        sqlx::query("SELECT * FROM hosts WHERE id=?")
            .bind(id)
            .fetch_optional(&self.pool)
            .await
            .map_err(db_error)?
            .map(host_from_row)
            .transpose()
    }
    pub async fn add_host(&self, host: NewHost) -> Result<Host> {
        self.save_host(None, host, |_| Ok(KeyChange::Keep)).await
    }
    pub async fn update_host(&self, id: &str, h: NewHost) -> Result<Host> {
        self.save_host(Some(id), h, |_| Ok(KeyChange::Keep)).await
    }
    async fn update_in(tx: &mut Transaction<'_, Sqlite>, id: &str, h: NewHost) -> Result<Host> {
        let tags = serde_json::to_string(&h.tags).map_err(|_| anyhow!("Invalid profile tags"))?;
        let result = sqlx::query("UPDATE hosts SET name=?,address=?,port=?,username=?,folder=?,tags=?,pinned=? WHERE id=?")
            .bind(&h.name).bind(&h.address).bind(i64::from(h.port)).bind(&h.username).bind(&h.folder).bind(tags).bind(h.pinned).bind(id).execute(&mut **tx).await.map_err(db_error)?;
        if result.rows_affected() == 0 {
            bail!("Profile not found");
        }
        Ok(Host {
            id: id.into(),
            name: h.name,
            address: h.address,
            port: h.port,
            username: h.username,
            folder: h.folder,
            tags: h.tags,
            pinned: h.pinned,
        })
    }
    pub async fn delete_host(&self, id: &str) -> Result<bool> {
        let mut tx = self.write_tx().await?;
        sqlx::query("DELETE FROM directory_bookmarks WHERE host_id=?")
            .bind(id)
            .execute(&mut *tx)
            .await
            .map_err(db_error)?;
        let deleted = sqlx::query("DELETE FROM hosts WHERE id=?")
            .bind(id)
            .execute(&mut *tx)
            .await
            .map_err(db_error)?
            .rows_affected()
            != 0;
        scripts::reconcile(&mut tx).await?;
        local_keys::reconcile(&mut tx).await?;
        local_ssh::reconcile(&mut tx).await?;
        local_tools::reconcile(&mut tx).await?;
        tx.commit().await.map_err(db_error)?;
        Ok(deleted)
    }
    pub async fn list_bookmarks(&self, host: &Host) -> Result<Vec<String>> {
        self.bookmarks(host, None).await
    }
    pub async fn save_bookmark(&self, host: &Host, path: &str) -> Result<Vec<String>> {
        self.bookmarks(host, Some((path, true))).await
    }
    pub async fn remove_bookmark(&self, host: &Host, path: &str) -> Result<Vec<String>> {
        self.bookmarks(host, Some((path, false))).await
    }
    async fn bookmarks(&self, host: &Host, change: Option<(&str, bool)>) -> Result<Vec<String>> {
        if change.is_some_and(|(path, _)| !valid_directory(path)) {
            bail!("Invalid saved directory");
        }
        let mut tx = if change.is_some() {
            self.write_tx().await?
        } else {
            self.pool.begin().await.map_err(db_error)?
        };
        let current: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM hosts
             WHERE id=? AND address=? COLLATE BINARY AND port=? AND username=?",
        )
        .bind(&host.id)
        .bind(&host.address)
        .bind(i64::from(host.port))
        .bind(&host.username)
        .fetch_one(&mut *tx)
        .await
        .map_err(db_error)?;
        if current != 1 {
            bail!("Saved profile changed or no longer exists");
        }
        let mut paths: Vec<String> = sqlx::query_scalar(
            "SELECT path FROM directory_bookmarks WHERE host_id=? ORDER BY path COLLATE BINARY",
        )
        .bind(&host.id)
        .fetch_all(&mut *tx)
        .await
        .map_err(db_error)?;
        if let Some((path, save)) = change {
            if save && !paths.iter().any(|p| p == path) {
                if paths.len() >= 64 {
                    bail!("Saved directory limit reached");
                }
                sqlx::query(
                    "INSERT INTO directory_bookmarks (host_id,address,port,username,path)
                     VALUES (?,?,?,?,?)",
                )
                .bind(&host.id)
                .bind(&host.address)
                .bind(i64::from(host.port))
                .bind(&host.username)
                .bind(path)
                .execute(&mut *tx)
                .await
                .map_err(db_error)?;
                paths.push(path.to_owned());
                paths.sort();
            } else if !save {
                sqlx::query("DELETE FROM directory_bookmarks WHERE host_id=? AND path=?")
                    .bind(&host.id)
                    .bind(path)
                    .execute(&mut *tx)
                    .await
                    .map_err(db_error)?;
                paths.retain(|p| p != path);
            }
        }
        tx.commit().await.map_err(db_error)?;
        Ok(paths)
    }
    pub async fn sync_state(
        &self,
        repo: &str,
    ) -> Result<(rs_termix_sync::Snapshot, Option<Vec<u8>>)> {
        let mut tx = self.pool.begin().await.map_err(db_error)?;
        let snapshot = transaction_snapshot(&mut tx).await?;
        let base =
            sqlx::query_scalar::<_, Vec<u8>>("SELECT ciphertext FROM sync_bases WHERE repo=?")
                .bind(repo)
                .fetch_optional(&mut *tx)
                .await
                .map_err(db_error)?;
        tx.commit().await.map_err(db_error)?;
        Ok((snapshot, base))
    }
    pub async fn apply_sync(
        &self,
        repo: &str,
        expected_local: &rs_termix_sync::Snapshot,
        expected_base: Option<&[u8]>,
        merged: &rs_termix_sync::Snapshot,
        encrypted_base: &[u8],
    ) -> Result<()> {
        validate_sync(merged)?;
        if encrypted_base.is_empty() || encrypted_base.len() > rs_termix_sync::MAX_CIPHERTEXT_BYTES
        {
            bail!("Invalid encrypted sync base size");
        }
        let mut tx = self.write_tx().await?;
        let local = transaction_snapshot(&mut tx).await?;
        let base =
            sqlx::query_scalar::<_, Vec<u8>>("SELECT ciphertext FROM sync_bases WHERE repo=?")
                .bind(repo)
                .fetch_optional(&mut *tx)
                .await
                .map_err(db_error)?;
        if &local != expected_local || base.as_deref() != expected_base {
            bail!("Local profiles or sync base changed; retry sync");
        }
        // An outbound-only sync advances the encrypted base without rewriting
        // the catalog or waking the change tracker for another sync.
        let hosts_changed = local.profiles() != merged.profiles();
        if hosts_changed {
            for p in merged.profiles() {
                local_tools::before_change(&mut tx, &p.id, p.port, &p.username).await?;
            }
            sqlx::query("DELETE FROM hosts")
                .execute(&mut *tx)
                .await
                .map_err(db_error)?;
            for p in merged.profiles() {
                let tags =
                    serde_json::to_string(&p.tags).map_err(|_| anyhow!("Invalid profile tags"))?;
                sqlx::query("INSERT INTO hosts (id,name,address,port,username,folder,tags,pinned) VALUES (?,?,?,?,?,?,?,?)").bind(&p.id).bind(&p.name).bind(&p.address).bind(i64::from(p.port)).bind(&p.username).bind(&p.folder).bind(tags).bind(p.pinned).execute(&mut *tx).await.map_err(db_error)?;
            }
        }
        workspace::apply(&mut tx, merged, &local).await?;
        if hosts_changed {
            scripts::reconcile(&mut tx).await?;
            local_keys::reconcile(&mut tx).await?;
            local_ssh::reconcile(&mut tx).await?;
            local_tools::reconcile(&mut tx).await?;
        }
        if hosts_changed || local.bookmarks() != merged.bookmarks() {
            sqlx::query("DELETE FROM directory_bookmarks")
                .execute(&mut *tx)
                .await
                .map_err(db_error)?;
            for p in merged.profiles() {
                if let Some(paths) = merged.bookmarks().get(&p.id) {
                    for path in paths {
                        sqlx::query("INSERT INTO directory_bookmarks(host_id,address,port,username,path) VALUES (?,?,?,?,?)")
                        .bind(&p.id).bind(&p.address).bind(i64::from(p.port)).bind(&p.username).bind(path)
                        .execute(&mut *tx).await.map_err(db_error)?;
                    }
                }
            }
        }
        sqlx::query("INSERT INTO sync_bases (repo,ciphertext) VALUES (?,?) ON CONFLICT(repo) DO UPDATE SET ciphertext=excluded.ciphertext").bind(repo).bind(encrypted_base).execute(&mut *tx).await.map_err(db_error)?;
        tx.commit().await.map_err(db_error)?;
        Ok(())
    }
    pub async fn import_termix(&self, bytes: &[u8], apply: bool) -> Result<ImportReport> {
        self.import_termix_keys(bytes, apply, false, |_, _, _| Ok(None))
            .await
    }
    pub async fn import_termix_keys(
        &self,
        bytes: &[u8],
        apply: bool,
        include_keys: bool,
        mut prepare: impl FnMut(&Host, &str, bool) -> Result<Option<Vec<u8>>> + Send,
    ) -> Result<ImportReport> {
        if bytes.len() > 16 * 1024 * 1024 {
            bail!("Import exceeds size limit");
        }
        let data: Value =
            serde_json::from_slice(bytes).map_err(|_| anyhow!("Invalid import JSON"))?;
        if data.get("encrypted").is_some_and(|v| v != false)
            || data
                .pointer("/metadata/encrypted")
                .is_some_and(|v| v != false)
        {
            bail!("Encrypted exports are unsupported; use a plaintext export");
        }
        let rows = data
            .as_array()
            .or_else(|| data.get("hosts").and_then(Value::as_array))
            .or_else(|| data.pointer("/userData/sshHosts").and_then(Value::as_array))
            .ok_or_else(|| anyhow!("Unsupported import format"))?;
        let credentials = import_credentials::Credentials::index(&data);
        let mut tx = if apply {
            self.write_tx().await?
        } else {
            self.pool.begin().await.map_err(db_error)?
        };
        let existing = sqlx::query("SELECT * FROM hosts")
            .fetch_all(&mut *tx)
            .await
            .map_err(db_error)?;
        let mut seen = HashSet::new();
        let mut matching = HashMap::new();
        for r in existing {
            let h = host_from_row(r)?;
            matching.insert(
                (h.address.to_lowercase(), h.port, h.username.clone()),
                h.clone(),
            );
            seen.insert((h.address.to_lowercase(), h.port, h.username));
        }
        let mut report = ImportReport {
            hosts: vec![],
            skipped: 0,
            warnings: vec![],
            applied: apply,
            keys_new: 0,
            keys_matching: 0,
            keys_unavailable: 0,
            keys_existing: 0,
        };
        for (index, row) in rows.iter().enumerate() {
            let reason = match credentials.resolve(row) {
                Ok((host, key)) => {
                    let fresh = seen.insert(identity(&host));
                    let target = if fresh {
                        let h = if apply {
                            insert(&mut tx, host.clone()).await?
                        } else {
                            Host {
                                id: String::new(),
                                name: host.name.clone(),
                                address: host.address.clone(),
                                port: host.port,
                                username: host.username.clone(),
                                folder: host.folder.clone(),
                                tags: host.tags.clone(),
                                pinned: host.pinned,
                            }
                        };
                        report.hosts.push(host.clone());
                        Some(h)
                    } else {
                        matching.remove(&identity(&host))
                    };
                    if let Some(target) = target {
                        let exists: bool = sqlx::query_scalar(
                            "SELECT EXISTS(SELECT 1 FROM local_ssh_keys WHERE host_id=?)",
                        )
                        .bind(&target.id)
                        .fetch_one(&mut *tx)
                        .await
                        .map_err(db_error)?;
                        if exists {
                            report.keys_existing += 1;
                        } else if include_keys {
                            let prepared = key.and_then(|key| prepare(&target, key, apply).ok());
                            if let Some(ciphertext) = prepared {
                                if fresh {
                                    report.keys_new += 1;
                                } else {
                                    report.keys_matching += 1;
                                }
                                if apply {
                                    let ciphertext = ciphertext
                                        .ok_or_else(|| anyhow!("Identity preparation failed"))?;
                                    if !(40..=66000).contains(&ciphertext.len()) {
                                        bail!("Invalid encrypted identity");
                                    }
                                    sqlx::query("INSERT INTO local_ssh_keys (host_id,address,port,username,ciphertext) VALUES (?,?,?,?,?)").bind(&target.id).bind(&target.address).bind(target.port).bind(&target.username).bind(ciphertext).execute(&mut *tx).await.map_err(db_error)?;
                                }
                            } else {
                                report.keys_unavailable += 1;
                            }
                        }
                    }
                    (!fresh).then(|| "Duplicate endpoint: profile skipped; missing key considered separately when enabled".to_owned())
                }
                Err(error) => Some(error.to_string()),
            };
            if let Some(reason) = reason {
                report.skipped += 1;
                if report.warnings.len() < 20 {
                    report
                        .warnings
                        .push(format!("Row {}: {}", index + 1, reason));
                }
            }
        }
        if report.skipped > 20 {
            report
                .warnings
                .push("Additional skipped row details omitted.".into());
        }
        report.warnings.push("Passwords are excluded. Unavailable keys (missing, invalid, or not saved): attach your private key in Edit Host on this device. Non-routing SSH options are ignored.".into());
        if apply {
            tx.commit().await.map_err(db_error)?;
        } else {
            tx.rollback().await.map_err(db_error)?;
        }
        Ok(report)
    }
}
fn host_from_row(r: sqlx::sqlite::SqliteRow) -> Result<Host> {
    Ok(Host {
        id: r.try_get("id").map_err(db_error)?,
        name: r.try_get("name").map_err(db_error)?,
        address: r.try_get("address").map_err(db_error)?,
        port: u16::try_from(r.try_get::<i64, _>("port").map_err(db_error)?)
            .map_err(|_| anyhow!("Invalid stored profile"))?,
        username: r.try_get("username").map_err(db_error)?,
        folder: r.try_get("folder").map_err(db_error)?,
        tags: serde_json::from_str(&r.try_get::<String, _>("tags").map_err(db_error)?)
            .map_err(|_| anyhow!("Invalid stored profile"))?,
        pinned: r.try_get("pinned").map_err(db_error)?,
    })
}
async fn insert(tx: &mut Transaction<'_, Sqlite>, h: NewHost) -> Result<Host> {
    let id = uuid::Uuid::new_v4().to_string();
    let tags = serde_json::to_string(&h.tags).map_err(|_| anyhow!("Invalid profile tags"))?;
    sqlx::query("INSERT INTO hosts (id,name,address,port,username,folder,tags,pinned) VALUES (?,?,?,?,?,?,?,?)").bind(&id).bind(&h.name).bind(&h.address).bind(i64::from(h.port)).bind(&h.username).bind(&h.folder).bind(tags).bind(h.pinned).execute(&mut **tx).await.map_err(db_error)?;
    Ok(Host {
        id,
        name: h.name,
        address: h.address,
        port: h.port,
        username: h.username,
        folder: h.folder,
        tags: h.tags,
        pinned: h.pinned,
    })
}
fn import_flag(value: Option<&Value>, default: bool) -> Result<bool> {
    match value {
        None => Ok(default),
        Some(Value::Bool(v)) => Ok(*v),
        Some(v) if v == 0 || v == "false" => Ok(false),
        Some(v) if v == 1 || v == "true" => Ok(true),
        _ => bail!("Invalid or ambiguous SSH/proxy flag"),
    }
}
fn nonempty_setting(v: &Value) -> bool {
    !v.is_null() && v != "" && v != "[]" && v != &serde_json::json!([])
}
fn validate_import_options(value: &Value) -> Result<()> {
    if value.is_null() || value == "" {
        return Ok(());
    }
    let mut value = value.clone();
    for _ in 0..2 {
        if let Value::String(s) = &value {
            value = serde_json::from_str(s).map_err(|_| anyhow!("Invalid SSH options"))?;
        }
    }
    let options = value
        .as_object()
        .ok_or_else(|| anyhow!("Invalid SSH options"))?;
    const SAFE: &[&str] = &[
        "keepaliveInterval",
        "keepaliveCountMax",
        "allowLegacyAlgorithms",
        "agentSocketPath",
        "agentIdentity",
        "agentForwarding",
        "environmentVariables",
        "ipFamily",
    ];
    if options.keys().any(|key| !SAFE.contains(&key.as_str())) {
        bail!("Unknown or routing SSH options are unsupported");
    }
    Ok(())
}

fn aliases<'a>(row: &'a Value, keys: &[&str]) -> Result<Option<&'a Value>> {
    let mut selected = None;
    for key in keys {
        if let Some(value) = row.get(*key).filter(|v| !v.is_null()) {
            if selected.is_some_and(|previous| previous != value) {
                bail!("Contradictory profile aliases");
            }
            selected = Some(value);
        }
    }
    Ok(selected)
}

fn parse_row(row: &Value) -> Result<NewHost> {
    let o = row.as_object().ok_or_else(|| anyhow!("Unsupported row"))?;
    if o.get("connectionType").is_some_and(|v| v != "ssh") {
        bail!("Unsupported connection type; SSH required");
    }
    if !import_flag(o.get("enableSsh"), true)? {
        bail!("SSH is disabled");
    }
    let proxy = import_flag(o.get("useSocks5").filter(|v| !v.is_null()), false)?;
    if proxy
        || [
            "portKnockSequence",
            "socks5ProxyChain",
            "jumpHosts",
            "proxyJump",
            "proxyCommand",
            "socks5Host",
            "socks5Port",
        ]
        .iter()
        .any(|key| o.get(*key).is_some_and(nonempty_setting))
    {
        bail!("Jump, proxy, or port knocking routing is unsupported");
    }
    if let Some(options) = o.get("sshOptions") {
        validate_import_options(options)?;
    }
    let address = aliases(row, &["address", "ip", "host", "hostname"])?
        .and_then(Value::as_str)
        .ok_or_else(|| anyhow!("Missing address"))?
        .to_owned();
    let name = o
        .get("name")
        .and_then(Value::as_str)
        .filter(|s| !s.trim().is_empty())
        .unwrap_or(&address)
        .to_owned();
    let tags = match o.get("tags") {
        None | Some(Value::Null) => vec![],
        Some(Value::String(s)) if s.is_empty() => vec![],
        Some(Value::String(s)) => {
            if s.trim_start().starts_with('[') {
                serde_json::from_str::<Vec<String>>(s).map_err(|_| anyhow!("Invalid tags"))?
            } else {
                s.split(',')
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(str::to_owned)
                    .collect()
            }
        }
        Some(v) => {
            serde_json::from_value::<Vec<String>>(v.clone()).map_err(|_| anyhow!("Invalid tags"))?
        }
    };
    let port = match o.get("port") {
        None => 22,
        Some(v) => v
            .as_u64()
            .and_then(|p| u16::try_from(p).ok())
            .ok_or_else(|| anyhow!("Invalid port"))?,
    };
    let pinned = match o.get("pinned").or_else(|| o.get("pin")) {
        None | Some(Value::Null) => false,
        Some(Value::Bool(v)) => *v,
        Some(v) if v == 0 => false,
        Some(v) if v == 1 => true,
        _ => bail!("Invalid pin"),
    };
    let h = NewHost {
        name,
        address,
        port,
        username: aliases(row, &["username", "user"])?
            .and_then(Value::as_str)
            .ok_or_else(|| anyhow!("Missing username"))?
            .into(),
        folder: match aliases(row, &["folder", "group"])? {
            None | Some(Value::Null) => String::new(),
            Some(Value::String(s)) => s.clone(),
            _ => bail!("Invalid folder"),
        },
        tags,
        pinned,
    };
    validate(&h)?;
    Ok(h)
}

/// Validate portable profiles for this application's UUID and SSH endpoint rules.
pub fn validate_sync(snapshot: &rs_termix_sync::Snapshot) -> Result<()> {
    workspace::validate(snapshot)?;
    let mut ids = HashSet::new();
    let mut endpoints = HashSet::new();
    for p in snapshot.profiles() {
        p.validate().map_err(|_| anyhow!("Invalid sync profile"))?;
        let id = uuid::Uuid::parse_str(&p.id).map_err(|_| anyhow!("Invalid sync profile ID"))?;
        if id.to_string() != p.id || !ids.insert(id) {
            bail!("Invalid or duplicate sync profile ID");
        }
        let h = NewHost {
            name: p.name.clone(),
            address: p.address.clone(),
            port: p.port,
            username: p.username.clone(),
            folder: p.folder.clone(),
            tags: p.tags.clone(),
            pinned: p.pinned,
        };
        validate(&h)?;
        if !endpoints.insert(identity(&h)) {
            bail!("Duplicate sync profile endpoint");
        }
    }
    Ok(())
}
async fn transaction_snapshot(
    tx: &mut Transaction<'_, Sqlite>,
) -> Result<rs_termix_sync::Snapshot> {
    let rows = sqlx::query("SELECT * FROM hosts")
        .fetch_all(&mut **tx)
        .await
        .map_err(db_error)?;
    if rows.len() > rs_termix_sync::MAX_PROFILES {
        bail!(
            "Sync supports up to {} hosts; this device has {}",
            rs_termix_sync::MAX_PROFILES,
            rows.len()
        );
    }
    let mut profiles = Vec::with_capacity(rows.len());
    for r in rows {
        profiles.push(rs_termix_sync::Profile {
            id: r.try_get("id").map_err(db_error)?,
            name: r.try_get("name").map_err(db_error)?,
            address: r.try_get("address").map_err(db_error)?,
            port: u16::try_from(r.try_get::<i64, _>("port").map_err(db_error)?)
                .map_err(|_| anyhow!("Invalid stored profile"))?,
            username: r.try_get("username").map_err(db_error)?,
            folder: r.try_get("folder").map_err(db_error)?,
            tags: serde_json::from_str(&r.try_get::<String, _>("tags").map_err(db_error)?)
                .map_err(|_| anyhow!("Invalid stored profile"))?,
            pinned: r.try_get("pinned").map_err(db_error)?,
        });
    }
    let mut bookmarks = std::collections::BTreeMap::<String, Vec<String>>::new();
    let rows = sqlx::query(
        "SELECT host_id,path FROM directory_bookmarks ORDER BY host_id,path COLLATE BINARY",
    )
    .fetch_all(&mut **tx)
    .await
    .map_err(db_error)?;
    for row in rows {
        bookmarks
            .entry(row.try_get("host_id").map_err(db_error)?)
            .or_default()
            .push(row.try_get("path").map_err(db_error)?);
    }
    let snapshot = workspace::snapshot(tx, profiles, bookmarks).await?;
    validate_sync(&snapshot)?;
    Ok(snapshot)
}

#[cfg(test)]
mod tests {
    use super::*;
    const HOST: &str = r#"{"name":"Demo","ip":"demo.example","port":22,"username":"tester","folder":null,"tags":"[\"lab\"]","pin":1,"password":"SYNTHETIC_SECRET"}"#;
    async fn store() -> (tempfile::TempDir, Store) {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(&dir.path().join("profiles.db")).await.unwrap();
        (dir, store)
    }
    #[tokio::test]
    async fn bookmarks_are_exact_bounded_persistent_and_bound_to_destinations() {
        let (dir, s) = store().await;
        let new: NewHost = serde_json::from_str(
            r#"{"name":"Example","address":"demo.example","username":"user"}"#,
        )
        .unwrap();
        let host = s.add_host(new.clone()).await.unwrap();
        assert_eq!(s.get_host(&host.id).await.unwrap(), Some(host.clone()));
        assert_eq!(s.get_host("missing").await.unwrap(), None);

        let mut expected = vec![];
        for path in ["/", " ../relative ", " /quote'\"/雪 ", " ", "/z"] {
            expected.push(path.to_owned());
            expected.sort();
            assert_eq!(s.save_bookmark(&host, path).await.unwrap(), expected);
            assert_eq!(s.save_bookmark(&host, path).await.unwrap(), expected);
        }
        for path in ["", "secret\n", "\0", "\u{85}"] {
            assert!(!valid_directory(path));
            let error = s.save_bookmark(&host, path).await.unwrap_err();
            assert_eq!(error.to_string(), "Invalid saved directory");
            assert!(s.remove_bookmark(&host, path).await.is_err());
        }
        assert!(valid_directory(&"雪".repeat(1365)));
        assert!(!valid_directory(&"雪".repeat(1366)));
        assert!(valid_directory(&"a".repeat(4096)));
        assert!(!valid_directory(&"a".repeat(4097)));
        let reopened = Store::open(&dir.path().join("profiles.db")).await.unwrap();
        assert_eq!(reopened.list_bookmarks(&host).await.unwrap(), expected);
        for i in expected.len()..64 {
            s.save_bookmark(&host, &format!("/{i}")).await.unwrap();
        }
        assert_eq!(s.save_bookmark(&host, "/").await.unwrap().len(), 64);
        assert!(s.save_bookmark(&host, "overflow").await.is_err());
        assert_eq!(s.remove_bookmark(&host, "missing").await.unwrap().len(), 64);
        assert_eq!(s.remove_bookmark(&host, "/").await.unwrap().len(), 63);
        assert_eq!(s.remove_bookmark(&host, "/").await.unwrap().len(), 63);
        let mut metadata = new.clone();
        metadata.name = "Renamed".into();
        let renamed = s.update_host(&host.id, metadata.clone()).await.unwrap();
        assert_eq!(s.list_bookmarks(&renamed).await.unwrap().len(), 63);
        metadata.port = 2222;
        let changed = s.update_host(&host.id, metadata).await.unwrap();
        assert!(s.list_bookmarks(&host).await.is_err());
        assert!(s.save_bookmark(&host, "stale").await.is_err());
        assert!(s.remove_bookmark(&host, "stale").await.is_err());
        assert!(s.list_bookmarks(&changed).await.unwrap().is_empty());
        let restored = s.update_host(&host.id, new).await.unwrap();
        assert!(s.list_bookmarks(&restored).await.unwrap().is_empty());
        s.save_bookmark(&restored, "/private").await.unwrap();
        let (snapshot, _) = s.sync_state("repo").await.unwrap();
        s.apply_sync("repo", &snapshot, None, &snapshot, b"base")
            .await
            .unwrap();
        assert_eq!(s.list_bookmarks(&restored).await.unwrap(), ["/private"]);
        let mut profiles = snapshot.profiles().to_vec();
        profiles[0].username = "other".into();
        let changed_snapshot = rs_termix_sync::Snapshot::new(profiles).unwrap();
        s.apply_sync(
            "repo",
            &snapshot,
            Some(b"base"),
            &changed_snapshot,
            b"new-base",
        )
        .await
        .unwrap();
        let synced = s.list_hosts().await.unwrap().remove(0);
        assert!(s.list_bookmarks(&synced).await.unwrap().is_empty());
        s.save_bookmark(&synced, "/again").await.unwrap();
        let (changed_snapshot, _) = s.sync_state("repo").await.unwrap();
        let empty = rs_termix_sync::Snapshot::new(vec![]).unwrap();
        s.apply_sync(
            "repo",
            &changed_snapshot,
            Some(b"new-base"),
            &empty,
            b"deleted",
        )
        .await
        .unwrap();
        assert!(s.list_bookmarks(&synced).await.is_err());
        // Reintroducing a profile without paths does not restore deleted local bookmarks.
        let restored_snapshot =
            rs_termix_sync::Snapshot::new(changed_snapshot.profiles().to_vec()).unwrap();
        s.apply_sync(
            "repo",
            &s.sync_state("repo").await.unwrap().0,
            Some(b"deleted"),
            &restored_snapshot,
            b"restored",
        )
        .await
        .unwrap();
        assert!(s.list_bookmarks(&synced).await.unwrap().is_empty());
        s.save_bookmark(&synced, "/last").await.unwrap();
        s.delete_host(&synced.id).await.unwrap();
        assert!(s.list_bookmarks(&synced).await.is_err());
        let count: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM directory_bookmarks")
            .fetch_one(&s.pool)
            .await
            .unwrap();
        assert_eq!(count, 0);
    }
    #[tokio::test]
    async fn bookmark_race_rejects_sync_without_changing_catalog_or_base() {
        let (_dir, s) = store().await;
        let host = s
            .add_host(NewHost {
                name: "Test".into(),
                address: "example.invalid".into(),
                port: 22,
                username: "u".into(),
                folder: String::new(),
                tags: vec![],
                pinned: false,
            })
            .await
            .unwrap();
        let (before, base) = s.sync_state("repo").await.unwrap();
        s.save_bookmark(&host, "/new").await.unwrap();
        assert!(
            s.apply_sync(
                "repo",
                &before,
                base.as_deref(),
                &rs_termix_sync::Snapshot::new(vec![]).unwrap(),
                b"new-base"
            )
            .await
            .is_err()
        );
        assert_eq!(s.list_bookmarks(&host).await.unwrap(), ["/new"]);
        assert_eq!(s.list_hosts().await.unwrap().len(), 1);
        assert!(s.sync_state("repo").await.unwrap().1.is_none());
    }

    #[tokio::test]
    async fn synthetic_v2_and_share_alias_imports() {
        let (_dir, s) = store().await;
        let v2 = serde_json::json!({"version":"v2.0","userId":"synthetic","metadata":{"encrypted":false,"exportType":"user_data"},"userData":{"sshHosts":[{"name":"Lab","ip":"lab.invalid","port":22,"username":"root","folder":null,"tags":"lab,testing","pin":1,"enableSsh":true,"useSocks5":null,"sshOptions":"{\"keepaliveInterval\":30000,\"agentForwarding\":false}","password":"SECRET_A","key":"SECRET_B"}],"sshCredentials":[]}});
        let r = s
            .import_termix(&serde_json::to_vec(&v2).unwrap(), false)
            .await
            .unwrap();
        assert_eq!(r.hosts.len(), 1);
        assert_eq!(r.hosts[0].tags, ["lab", "testing"]);
        let mut share = serde_json::json!({"version":"1","credentials":[{"alias":"synthetic-credential","username":"service","password":"SECRET_C"}],"hosts":[{"ip":"share.invalid","username":null,"credentialAlias":"synthetic-credential","authType":"credential","tags":[],"pin":false}]});
        let r = s
            .import_termix(&serde_json::to_vec(&share).unwrap(), false)
            .await
            .unwrap();
        assert_eq!(r.hosts[0].username, "service");
        assert!(!serde_json::to_string(&r).unwrap().contains("SECRET"));
        share["credentials"]
            .as_array_mut()
            .unwrap()
            .push(serde_json::json!({"alias":"synthetic-credential","username":"other"}));
        let r = s
            .import_termix(&serde_json::to_vec(&share).unwrap(), false)
            .await
            .unwrap();
        assert_eq!(r.skipped, 1);
        assert!(r.warnings[0].contains("ambiguous"));
    }
    #[tokio::test]
    async fn skipped_reasons_are_numbered_bounded_and_safe() {
        let (_dir, s) = store().await;
        let base = serde_json::json!({"ip":"example.invalid","username":"root"});
        let mut rows = vec![base.clone(), base.clone()];
        for (key, value) in [
            ("enableSsh", serde_json::json!("false")),
            ("connectionType", serde_json::json!("rdp")),
            ("jumpHosts", serde_json::json!([42])),
            ("useSocks5", serde_json::json!("true")),
            ("useSocks5", Value::Null),
            ("portKnockSequence", serde_json::json!([123])),
            (
                "sshOptions",
                serde_json::json!({"SECRET_FIELD":"SECRET_VALUE"}),
            ),
        ] {
            let mut row = base.clone();
            row[key] = value;
            rows.push(row);
        }
        rows.extend(
            (0..25).map(|_| serde_json::json!({"ip":"SECRET_VALUE", "username":"root","port":0})),
        );
        let r = s
            .import_termix(&serde_json::to_vec(&rows).unwrap(), false)
            .await
            .unwrap();
        assert_eq!(r.hosts.len(), 1);
        assert_eq!(r.skipped, rows.len() - 1);
        assert!(r.warnings[0].starts_with("Row 2: Duplicate"));
        assert!(r.warnings.iter().any(|w| w.contains("SSH is disabled")));
        assert!(
            r.warnings
                .iter()
                .any(|w| w.contains("routing is unsupported"))
        );
        assert_eq!(
            r.warnings.iter().filter(|w| w.starts_with("Row ")).count(),
            20
        );
        assert!(!r.warnings.join(" ").contains("SECRET"));
    }
    #[test]
    fn aliases_and_explicit_flags() {
        assert!(parse_row(&serde_json::json!({"ip":"example.invalid","username":"root","useSocks5":null,"sshOptions":{"keepaliveInterval":30000}})).is_ok());
        assert!(parse_row(&serde_json::json!({"ip":"example.invalid","username":"root","useSocks5":null,"socks5Host":"proxy.invalid"})).is_err());
        assert!(parse_row(&serde_json::json!({"ip":"example.invalid","username":"root","sshOptions":"{\"ProxyCommand\":\"secret\"}"})).is_err());
        for address in ["ip", "address", "host", "hostname"] {
            let row = serde_json::json!({address:"alias.invalid","user":"root","group":"lab","enableSsh":"true","useSocks5":"false"});
            let h = parse_row(&row).unwrap();
            assert_eq!(h.folder, "lab");
            assert_eq!(h.username, "root");
        }
        assert!(
            parse_row(
                &serde_json::json!({"ip":"first.invalid","address":"other.invalid","user":"root"})
            )
            .is_err()
        );
        assert!(parse_row(&serde_json::json!({"ip":"same.invalid","host":"same.invalid","user":"root","username":"root"})).is_ok());
        for value in [
            Value::Null,
            serde_json::json!("unknown"),
            serde_json::json!({}),
            serde_json::json!(2),
        ] {
            assert!(
                parse_row(
                    &serde_json::json!({"ip":"example.invalid","username":"root","enableSsh":value})
                )
                .is_err()
            );
        }
    }
    #[tokio::test]
    async fn sync_roundtrip_and_stale_edits_are_atomic() {
        let (_dir, s) = store().await;
        let (empty, base) = s.sync_state("repo").await.unwrap();
        assert!(empty.profiles().is_empty());
        assert!(base.is_none());
        let p = rs_termix_sync::Profile {
            id: uuid::Uuid::new_v4().to_string(),
            name: "Synthetic".into(),
            address: "example.invalid".into(),
            port: 22,
            username: "root".into(),
            folder: String::new(),
            tags: vec!["test".into()],
            pinned: true,
        };
        let incoming = rs_termix_sync::Snapshot::new(vec![p.clone()]).unwrap();
        s.apply_sync("repo", &empty, None, &incoming, b"synthetic-ciphertext")
            .await
            .unwrap();
        let (current, base) = s.sync_state("repo").await.unwrap();
        assert_eq!(current.profiles(), incoming.profiles());
        assert!(current.has_workspace_data());
        assert_eq!(base.as_deref(), Some(b"synthetic-ciphertext".as_slice()));
        assert_eq!(s.list_hosts().await.unwrap()[0].id, p.id);
        assert!(
            s.apply_sync("repo", &empty, None, &empty, b"other")
                .await
                .is_err()
        );
        assert!(
            s.apply_sync("repo", &current, Some(b"wrong"), &empty, b"other")
                .await
                .is_err()
        );
        assert_eq!(
            s.sync_state("repo").await.unwrap(),
            (current.clone(), base.clone())
        );
        let mut h = s.list_hosts().await.unwrap().remove(0);
        h.name = "Edited".into();
        s.update_host(
            &h.id,
            NewHost {
                name: h.name,
                address: h.address,
                port: h.port,
                username: h.username,
                folder: h.folder,
                tags: h.tags,
                pinned: h.pinned,
            },
        )
        .await
        .unwrap();
        assert!(
            s.apply_sync("repo", &current, base.as_deref(), &empty, b"other")
                .await
                .is_err()
        );
        assert_eq!(s.list_hosts().await.unwrap()[0].name, "Edited");
        assert_eq!(s.sync_state("repo").await.unwrap().1, base);
    }
    #[tokio::test]
    async fn invalid_sync_never_writes() {
        let (_dir, s) = store().await;
        let (empty, _) = s.sync_state("repo").await.unwrap();
        let p = rs_termix_sync::Profile {
            id: uuid::Uuid::new_v4().to_string(),
            name: "Synthetic".into(),
            address: "example.invalid".into(),
            port: 22,
            username: "root".into(),
            folder: String::new(),
            tags: vec![],
            pinned: false,
        };
        assert!(rs_termix_sync::Snapshot::new(vec![p.clone(), p.clone()]).is_err());
        let mut duplicate = p.clone();
        duplicate.id = uuid::Uuid::new_v4().to_string();
        let endpoints = rs_termix_sync::Snapshot::new(vec![p.clone(), duplicate]).unwrap();
        assert!(validate_sync(&endpoints).is_err());
        let mut invalid = p.clone();
        invalid.address = "ssh://bad".into();
        let invalid = rs_termix_sync::Snapshot::new(vec![invalid]).unwrap();
        assert!(validate_sync(&invalid).is_err());
        assert!(
            s.apply_sync("repo", &empty, None, &invalid, b"other")
                .await
                .is_err()
        );
        let mut bad_id = p;
        bad_id.id = "not-a-uuid".into();
        assert!(validate_sync(&rs_termix_sync::Snapshot::new(vec![bad_id]).unwrap()).is_err());
        assert_eq!(s.sync_state("repo").await.unwrap(), (empty, None));
    }
    #[tokio::test]
    async fn formats_preview_apply_and_idempotence() {
        for document in [
            format!("[{HOST}]"),
            format!("{{\"hosts\":[{HOST}]}}"),
            format!(
                "{{\"metadata\":{{\"encrypted\":false}},\"userData\":{{\"sshHosts\":[{HOST}]}}}}"
            ),
        ] {
            let (dir, s) = store().await;
            let report = s.import_termix(document.as_bytes(), false).await.unwrap();
            assert_eq!(report.hosts.len(), 1);
            assert!(!report.applied);
            assert!(
                !serde_json::to_string(&report)
                    .unwrap()
                    .contains("SYNTHETIC_SECRET")
            );
            assert!(s.list_hosts().await.unwrap().is_empty());
            let report = s.import_termix(document.as_bytes(), true).await.unwrap();
            assert!(report.applied);
            assert_eq!(report.hosts[0].tags, ["lab"]);
            assert!(report.hosts[0].pinned);
            assert_eq!(
                s.import_termix(document.as_bytes(), true)
                    .await
                    .unwrap()
                    .skipped,
                1
            );
            let reopened = Store::open(&dir.path().join("profiles.db")).await.unwrap();
            assert_eq!(reopened.list_hosts().await.unwrap().len(), 1);
        }
    }
    #[tokio::test]
    async fn rejects_encryption_and_redacts_bad_input() {
        let (_dir, s) = store().await;
        for data in [
            r#"{"metadata":{"encrypted":true},"userData":{"sshHosts":[]}}"#,
            "SYNTHETIC_SECRET",
            r#"{"password":"SYNTHETIC_SECRET"}"#,
        ] {
            let error = s.import_termix(data.as_bytes(), true).await.unwrap_err();
            assert!(!format!("{error:?}").contains("SYNTHETIC_SECRET"));
        }
        assert!(s.list_hosts().await.unwrap().is_empty());
    }
    #[tokio::test]
    async fn invalid_unsupported_and_duplicate_rows_skip_safely() {
        let (_dir, s) = store().await;
        let data = format!(
            "[{HOST},{HOST},{{\"ip\":\"SYNTHETIC_SECRET\",\"username\":\"u\",\"port\":0}},{{\"connectionType\":\"rdp\"}},null]"
        );
        let r = s.import_termix(data.as_bytes(), true).await.unwrap();
        assert_eq!(r.hosts.len(), 1);
        assert_eq!(r.skipped, 4);
        assert!(!format!("{:?}", r.warnings).contains("SYNTHETIC_SECRET"));
        assert_eq!(s.list_hosts().await.unwrap().len(), 1);
    }
    #[tokio::test]
    async fn update_delete_and_validation() {
        let (_dir, s) = store().await;
        let h: NewHost = serde_json::from_str(
            r#"{"name":"Example","address":"demo.example","username":"root"}"#,
        )
        .unwrap();
        let saved = s.add_host(h.clone()).await.unwrap();
        let mut updated = h.clone();
        updated.name = "Renamed".into();
        assert_eq!(
            s.update_host(&saved.id, updated).await.unwrap().name,
            "Renamed"
        );
        assert!(s.update_host("missing", h.clone()).await.is_err());
        for address in [
            "user@host",
            "ssh://host",
            "-host",
            "host/path",
            "host,other",
            "a;id",
            "bad label",
        ] {
            let mut bad = h.clone();
            bad.address = address.into();
            assert!(s.update_host(&saved.id, bad).await.is_err());
        }
        for address in ["127.0.0.1", "::1", "host.example.", "my-host"] {
            assert!(valid_address(address));
        }
        for user in ["root", "_service", "first.last", "my-user"] {
            assert!(valid_username(user));
        }
        for user in ["-bad", "u@host", "has space", "a;id"] {
            assert!(!valid_username(user));
        }
        assert!(s.delete_host(&saved.id).await.unwrap());
        assert!(!s.delete_host(&saved.id).await.unwrap());
    }
    #[test]
    fn termix_raw_tags_and_export_tags() {
        for tags in [
            serde_json::json!("lab, test"),
            serde_json::json!(["lab", "test"]),
        ] {
            let row = serde_json::json!({"ip":"demo.example", "username":"demo", "tags":tags});
            let h = parse_row(&row).unwrap();
            assert_eq!(h.tags, ["lab", "test"]);
            assert_eq!(h.name, "demo.example");
        }
    }
    #[tokio::test]
    async fn saved_hosts_stay_within_sync_limits() {
        let (_dir, s) = store().await;
        let mut h: NewHost = serde_json::from_str(
            r#"{"name":"Example","address":"demo.example","username":"user"}"#,
        )
        .unwrap();
        h.name = "\u{96ea}".repeat(86);
        let error = s.add_host(h.clone()).await.unwrap_err();
        assert_eq!(error.to_string(), "Host name is longer than 256 bytes");
        h.name = "x".repeat(256);
        h.folder = "f".repeat(4096);
        h.tags = vec!["t".repeat(256); 100];
        s.add_host(h).await.unwrap();
        s.sync_state("repo").await.unwrap();

        sqlx::raw_sql(
            "WITH RECURSIVE n(i) AS (SELECT 1 UNION ALL SELECT i+1 FROM n WHERE i<1024)
             INSERT INTO hosts SELECT 'id-'||i,'n','h'||i||'.invalid',22,'u','','[]',0 FROM n",
        )
        .execute(&s.pool)
        .await
        .unwrap();
        assert_eq!(
            s.sync_state("repo").await.unwrap_err().to_string(),
            "Sync supports up to 1024 hosts; this device has 1025"
        );
    }
    #[tokio::test]
    async fn add_validates_and_enforces_uniqueness() {
        let (_dir, s) = store().await;
        let h: NewHost = serde_json::from_str(
            r#"{"name":"Example","address":"demo.example","username":"user"}"#,
        )
        .unwrap();
        assert_eq!(h.port, 22);
        let saved = s.add_host(h.clone()).await.unwrap();
        assert!(!saved.id.is_empty());
        assert!(s.add_host(h.clone()).await.is_err());
        let mut bad = h;
        bad.port = 0;
        assert!(s.add_host(bad).await.is_err());
        assert_eq!(s.list_hosts().await.unwrap().len(), 1);
    }
}
