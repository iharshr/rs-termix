//! Portable network definitions. Saving and synchronization never start a connection.
use super::{Host, Store, db_error, valid_address, valid_username};
use anyhow::{Result, anyhow, ensure};
use serde::{Deserialize, Serialize};
use sqlx::{Row, SqlitePool};
use uuid::Uuid;

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase", deny_unknown_fields)]
pub enum NetworkKind {
    Local,
    Remote,
    Dynamic,
    Openconnect,
}

pub use rs_termix_sync::Endpoint;
impl From<&Host> for Endpoint {
    fn from(h: &Host) -> Self {
        Self {
            id: h.id.clone(),
            address: h.address.clone(),
            port: h.port,
            username: h.username.clone(),
        }
    }
}
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct NetworkSpec {
    pub name: String,
    pub kind: NetworkKind,
    #[serde(default)]
    pub host: Option<Endpoint>,
    #[serde(default)]
    pub listen_port: u16,
    #[serde(default)]
    pub target: String,
    #[serde(default)]
    pub target_port: u16,
    #[serde(default)]
    pub gateway: String,
    #[serde(default)]
    pub protocol: String,
    #[serde(default)]
    pub username: String,
}
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct NetworkProfile {
    pub id: String,
    pub revision: String,
    pub spec: NetworkSpec,
}

/// A device-only pointer. The keyring contains all login material, including pins.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct VpnLogin {
    pub marker: String,
    pub binding: String,
    pub has_password: bool,
    pub pin_count: u8,
}

impl NetworkSpec {
    pub fn same_vpn(&self, other: &Self) -> bool {
        self.kind == NetworkKind::Openconnect
            && other.kind == self.kind
            && self.gateway == other.gateway
            && self.protocol == other.protocol
            && self.username == other.username
    }
}
pub fn valid_gateway(s: &str) -> bool {
    if s.is_empty()
        || s.len() > 2048
        || !s
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b".-_:[]/".contains(&b))
    {
        return false;
    }
    let s = s.strip_prefix("https://").unwrap_or(s);
    let (authority, path) = s.split_once('/').unwrap_or((s, ""));
    if !path.is_empty()
        && path.split('/').any(|p| {
            p.is_empty()
                || p == "."
                || p == ".."
                || !p
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b))
        })
    {
        return false;
    }
    let (host, port) = if let Some(rest) = authority.strip_prefix('[') {
        let Some((ip, suffix)) = rest.split_once(']') else {
            return false;
        };
        if ip.parse::<std::net::Ipv6Addr>().is_err() {
            return false;
        }
        if suffix.is_empty() {
            (ip, None)
        } else if let Some(port) = suffix.strip_prefix(':') {
            (ip, Some(port))
        } else {
            return false;
        }
    } else {
        if authority.matches(':').count() > 1 {
            return false;
        }
        let (h, p) = authority
            .split_once(':')
            .map_or((authority, None), |(h, p)| (h, Some(p)));
        (h, p)
    };
    valid_address(host)
        && port.is_none_or(|p| {
            !p.is_empty()
                && p.bytes().all(|b| b.is_ascii_digit())
                && p.parse::<u16>().is_ok_and(|p| p > 0)
        })
}
pub fn valid_vpn_protocol(protocol: &str) -> bool {
    ["anyconnect", "gp", "pulse", "nc", "fortinet", "f5", "array"].contains(&protocol)
}

impl NetworkSpec {
    pub fn validate(&self) -> Result<()> {
        ensure!(
            !self.name.trim().is_empty()
                && self.name == self.name.trim()
                && self.name.len() <= 100
                && !self.name.chars().any(char::is_control),
            "Invalid network profile name"
        );
        if self.kind == NetworkKind::Openconnect {
            ensure!(
                self.host.is_none()
                    && self.listen_port == 0
                    && self.target.is_empty()
                    && self.target_port == 0,
                "VPN profile contains SSH fields"
            );
            ensure!(valid_gateway(&self.gateway), "Invalid VPN gateway");
            ensure!(valid_vpn_protocol(&self.protocol), "Invalid VPN protocol");
            ensure!(
                self.username.len() <= 256
                    && !self.username.starts_with('-')
                    && self
                        .username
                        .bytes()
                        .all(|b| b.is_ascii_alphanumeric() || b"_.-@+".contains(&b)),
                "Invalid VPN username hint"
            );
        } else {
            let h = self
                .host
                .as_ref()
                .ok_or_else(|| anyhow!("Select a saved SSH host"))?;
            ensure!(
                Uuid::parse_str(&h.id).is_ok()
                    && valid_address(&h.address)
                    && h.port > 0
                    && valid_username(&h.username),
                "Invalid SSH endpoint"
            );
            ensure!(
                self.listen_port > 0
                    && self.gateway.is_empty()
                    && self.protocol.is_empty()
                    && self.username.is_empty(),
                "Invalid SSH forwarding fields"
            );
            if self.kind == NetworkKind::Dynamic {
                ensure!(
                    self.target.is_empty() && self.target_port == 0,
                    "Dynamic forwarding has no target"
                );
            } else {
                ensure!(
                    valid_address(&self.target) && self.target_port > 0,
                    "Invalid forwarding target"
                );
            }
        }
        Ok(())
    }
}
pub(super) async fn init(pool: &SqlitePool) -> Result<()> {
    sqlx::query("CREATE TABLE IF NOT EXISTS network_profiles (id TEXT PRIMARY KEY, revision TEXT NOT NULL, name TEXT NOT NULL UNIQUE COLLATE NOCASE, spec TEXT NOT NULL)").execute(pool).await.map_err(db_error)?;
    sqlx::query(
        "CREATE TABLE IF NOT EXISTS local_vpn_logins (
        profile_id TEXT UNIQUE, revision TEXT NOT NULL, marker TEXT PRIMARY KEY, binding TEXT NOT NULL,
        has_password INTEGER NOT NULL, pin_count INTEGER NOT NULL
    )",
    )
    .execute(pool)
    .await
    .map_err(db_error)?;
    Ok(())
}
impl Store {
    /// Match the local revision too. A profile replaced by sync cannot claim a prior login.
    pub async fn vpn_logins(&self) -> Result<std::collections::HashMap<String, VpnLogin>> {
        let rows = sqlx::query("SELECT l.profile_id,l.marker,l.binding,l.has_password,l.pin_count
            FROM local_vpn_logins l JOIN network_profiles p ON l.profile_id=p.id AND l.revision=p.revision")
            .fetch_all(&self.pool).await.map_err(db_error)?;
        rows.into_iter()
            .map(|r| {
                Ok((
                    r.try_get("profile_id")?,
                    VpnLogin {
                        marker: r.try_get("marker")?,
                        binding: r.try_get("binding")?,
                        has_password: r.try_get("has_password")?,
                        pin_count: r.try_get("pin_count")?,
                    },
                ))
            })
            .collect()
    }

    /// Sync or a concurrent local edit can retire a device login. It can no longer
    /// be used to connect, but we keep its opaque key until the OS confirms deletion.
    pub async fn retired_vpn_logins(&self) -> Result<Vec<(String, String)>> {
        sqlx::query_as(
            "SELECT marker,binding FROM local_vpn_logins WHERE profile_id IS NULL LIMIT 8",
        )
        .fetch_all(&self.pool)
        .await
        .map_err(db_error)
    }

    pub async fn clear_retired_vpn_login(&self, marker: &str) -> Result<()> {
        sqlx::query("DELETE FROM local_vpn_logins WHERE profile_id IS NULL AND marker=?")
            .bind(marker)
            .execute(&self.pool)
            .await
            .map_err(db_error)?;
        Ok(())
    }

    pub async fn set_vpn_login(
        &self,
        profile: &NetworkProfile,
        old: Option<&str>,
        new: Option<&VpnLogin>,
    ) -> Result<()> {
        let mut tx = self
            .pool
            .begin_with("BEGIN IMMEDIATE")
            .await
            .map_err(db_error)?;
        let stored: Option<String> =
            sqlx::query_scalar("SELECT spec FROM network_profiles WHERE id=? AND revision=?")
                .bind(&profile.id)
                .bind(&profile.revision)
                .fetch_optional(&mut *tx)
                .await
                .map_err(db_error)?;
        ensure!(
            profile.spec.kind == NetworkKind::Openconnect
                && stored
                    .as_deref()
                    .map(serde_json::from_str::<NetworkSpec>)
                    .transpose()?
                    .as_ref()
                    == Some(&profile.spec),
            "VPN profile changed. Refresh before continuing."
        );
        let current: Option<String> =
            sqlx::query_scalar("SELECT marker FROM local_vpn_logins WHERE profile_id=?")
                .bind(&profile.id)
                .fetch_optional(&mut *tx)
                .await
                .map_err(db_error)?;
        ensure!(
            current.as_deref() == old,
            "Saved VPN login changed. Refresh before continuing."
        );
        if let Some(entry) = new {
            ensure!(
                Uuid::parse_str(&entry.marker).is_ok()
                    && entry.binding.len() == 64
                    && entry.binding.bytes().all(|b| b.is_ascii_hexdigit())
                    && entry.pin_count <= 8
                    && (entry.has_password || entry.pin_count > 0),
                "Invalid VPN login marker"
            );
            sqlx::query("UPDATE local_vpn_logins SET profile_id=NULL WHERE profile_id=?")
                .bind(&profile.id)
                .execute(&mut *tx)
                .await
                .map_err(db_error)?;
            sqlx::query("INSERT INTO local_vpn_logins(profile_id,revision,marker,binding,has_password,pin_count) VALUES(?,?,?,?,?,?)")
               .bind(&profile.id).bind(&profile.revision).bind(&entry.marker).bind(&entry.binding).bind(entry.has_password).bind(entry.pin_count)
               .execute(&mut *tx).await.map_err(db_error)?;
        } else {
            sqlx::query("DELETE FROM local_vpn_logins WHERE profile_id=?")
                .bind(&profile.id)
                .execute(&mut *tx)
                .await
                .map_err(db_error)?;
        }
        tx.commit().await.map_err(db_error)
    }

    pub async fn list_network_profiles(&self) -> Result<Vec<NetworkProfile>> {
        let rows = sqlx::query(
            "SELECT id,revision,spec FROM network_profiles ORDER BY name COLLATE NOCASE,id",
        )
        .fetch_all(&self.pool)
        .await
        .map_err(db_error)?;
        rows.into_iter()
            .map(|r| {
                Ok(NetworkProfile {
                    id: r.try_get("id").map_err(db_error)?,
                    revision: r.try_get("revision").map_err(db_error)?,
                    spec: serde_json::from_str(r.try_get("spec").map_err(db_error)?)
                        .map_err(|_| anyhow!("Invalid stored network profile"))?,
                })
            })
            .collect()
    }
    pub async fn save_network_profile(
        &self,
        previous: Option<(&str, &str)>,
        spec: NetworkSpec,
    ) -> Result<NetworkProfile> {
        spec.validate()?;
        let mut tx = self.pool.begin().await.map_err(db_error)?;
        // Acquire SQLite's write reservation before checking the reviewed endpoint.
        sqlx::query("UPDATE network_profiles SET revision=revision WHERE 0")
            .execute(&mut *tx)
            .await
            .map_err(db_error)?;
        if let Some(h) = &spec.host {
            let exists: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM hosts WHERE id=? AND address=? COLLATE BINARY AND port=? AND username=?").bind(&h.id).bind(&h.address).bind(h.port).bind(&h.username).fetch_one(&mut *tx).await.map_err(db_error)?;
            ensure!(
                exists == 1,
                "SSH destination changed; select the saved host again"
            );
        }
        let id = previous.map_or_else(|| Uuid::new_v4().to_string(), |(id, _)| id.to_owned());
        let duplicate: bool = sqlx::query_scalar(
            "SELECT EXISTS(SELECT 1 FROM network_profiles WHERE name=? AND id<>?)",
        )
        .bind(&spec.name)
        .bind(&id)
        .fetch_one(&mut *tx)
        .await
        .map_err(db_error)?;
        ensure!(!duplicate, "A network profile already uses that name");
        let revision = Uuid::new_v4().to_string();
        let json = serde_json::to_string(&spec)?;
        if let Some((_, old)) = previous {
            let existing: Option<String> =
                sqlx::query_scalar("SELECT spec FROM network_profiles WHERE id=? AND revision=?")
                    .bind(&id)
                    .bind(old)
                    .fetch_optional(&mut *tx)
                    .await
                    .map_err(db_error)?;
            let existing = existing
                .as_deref()
                .map(serde_json::from_str::<NetworkSpec>)
                .transpose()?;
            if existing.as_ref() == Some(&spec) {
                tx.commit().await.map_err(db_error)?;
                return Ok(NetworkProfile {
                    id,
                    revision: old.to_owned(),
                    spec,
                });
            }
            let result = sqlx::query(
                "UPDATE network_profiles SET revision=?,name=?,spec=? WHERE id=? AND revision=?",
            )
            .bind(&revision)
            .bind(&spec.name)
            .bind(json)
            .bind(&id)
            .bind(old)
            .execute(&mut *tx)
            .await
            .map_err(db_error)?;
            ensure!(
                result.rows_affected() == 1,
                "Network profile changed; reload before saving"
            );
            if existing.as_ref().is_some_and(|prev| prev.same_vpn(&spec)) {
                sqlx::query(
                    "UPDATE local_vpn_logins SET revision=? WHERE profile_id=? AND revision=?",
                )
                .bind(&revision)
                .bind(&id)
                .bind(old)
                .execute(&mut *tx)
                .await
                .map_err(db_error)?;
            } else {
                sqlx::query("UPDATE local_vpn_logins SET profile_id=NULL WHERE profile_id=?")
                    .bind(&id)
                    .execute(&mut *tx)
                    .await
                    .map_err(db_error)?;
            }
        } else {
            let count: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM network_profiles")
                .fetch_one(&mut *tx)
                .await
                .map_err(db_error)?;
            ensure!(count < 64, "At most 64 network profiles are supported");
            sqlx::query("INSERT INTO network_profiles(id,revision,name,spec) VALUES(?,?,?,?)")
                .bind(&id)
                .bind(&revision)
                .bind(&spec.name)
                .bind(json)
                .execute(&mut *tx)
                .await
                .map_err(db_error)?;
        }
        tx.commit().await.map_err(db_error)?;
        Ok(NetworkProfile { id, revision, spec })
    }
    pub async fn remove_network_profile(&self, id: &str, revision: &str) -> Result<()> {
        let mut tx = self.pool.begin().await.map_err(db_error)?;
        let result = sqlx::query("DELETE FROM network_profiles WHERE id=? AND revision=?")
            .bind(id)
            .bind(revision)
            .execute(&mut *tx)
            .await
            .map_err(db_error)?;
        ensure!(
            result.rows_affected() == 1,
            "Network profile changed; reload before deleting"
        );
        sqlx::query("UPDATE local_vpn_logins SET profile_id=NULL WHERE profile_id=?")
            .bind(id)
            .execute(&mut *tx)
            .await
            .map_err(db_error)?;
        tx.commit().await.map_err(db_error)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn vpn() -> NetworkSpec {
        NetworkSpec {
            name: "Work VPN".into(),
            kind: NetworkKind::Openconnect,
            host: None,
            listen_port: 0,
            target: String::new(),
            target_port: 0,
            gateway: "https://vpn.example.org:443/group".into(),
            protocol: "anyconnect".into(),
            username: "user@example.org".into(),
        }
    }
    #[test]
    fn strict_validation() {
        assert!(vpn().validate().is_ok());
        for gateway in [
            "vpn.example.org",
            "[::1]:443/group",
            "https://[2001:db8::1]/group",
        ] {
            let mut s = vpn();
            s.gateway = gateway.into();
            assert!(s.validate().is_ok(), "{gateway}");
        }
        for gateway in [
            "http://vpn.example.org",
            "https://user:pass@vpn.example.org",
            "vpn.example.org?x=y",
            "vpn.example.org/#x",
            "vpn.example.org/%20",
            "vpn.example.org/a/../b",
            "vpn.example.org:0",
            "vpn.example.org:65536",
            "vpn.example.org,other",
            "vpn.example.org/a b",
            "::1",
        ] {
            let mut s = vpn();
            s.gateway = gateway.into();
            assert!(s.validate().is_err(), "{gateway}");
        }
        let mut s = vpn();
        s.listen_port = 8080;
        assert!(s.validate().is_err());
        assert!(
            serde_json::from_value::<NetworkSpec>(
                serde_json::json!({"name":"x","kind":"openconnect","password":"secret"})
            )
            .is_err()
        );
        let minimal: NetworkSpec =
            serde_json::from_value(serde_json::json!({"name":"x","kind":"openconnect"})).unwrap();
        assert_eq!(minimal.listen_port, 0);
    }
    #[tokio::test]
    async fn persistence_revisions_limits_and_local_only() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("network.db");
        let store = Store::open(&path).await.unwrap();
        let saved = store.save_network_profile(None, vpn()).await.unwrap();
        assert!(store.save_network_profile(None, vpn()).await.is_err());
        let mut changed = saved.spec.clone();
        changed.name = "Renamed".into();
        let updated = store
            .save_network_profile(Some((&saved.id, &saved.revision)), changed)
            .await
            .unwrap();
        assert!(
            store
                .save_network_profile(Some((&saved.id, &saved.revision)), vpn())
                .await
                .is_err()
        );
        assert!(
            store
                .remove_network_profile(&saved.id, &saved.revision)
                .await
                .is_err()
        );
        let reopened = Store::open(&path).await.unwrap();
        assert_eq!(
            reopened.list_network_profiles().await.unwrap(),
            vec![updated.clone()]
        );
        assert!(
            store
                .sync_state("synthetic")
                .await
                .unwrap()
                .0
                .profiles()
                .is_empty()
        );
        for i in 1..64 {
            let mut s = vpn();
            s.name = format!("VPN {i}");
            store.save_network_profile(None, s).await.unwrap();
        }
        assert!(store.save_network_profile(None, vpn()).await.is_err());
        store
            .remove_network_profile(&updated.id, &updated.revision)
            .await
            .unwrap();
        assert!(
            store
                .remove_network_profile(&updated.id, &updated.revision)
                .await
                .is_err()
        );
    }
    #[tokio::test]
    async fn endpoint_review_survives_host_changes() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(&dir.path().join("network.db")).await.unwrap();
        let input = crate::NewHost {
            name: "SSH".into(),
            address: "ssh.example.org".into(),
            port: 22,
            username: "demo".into(),
            folder: String::new(),
            tags: vec![],
            pinned: false,
        };
        let host = store.add_host(input.clone()).await.unwrap();
        let mut spec = vpn();
        spec.kind = NetworkKind::Local;
        spec.host = Some(Endpoint::from(&host));
        spec.listen_port = 8080;
        spec.target = "db.example.org".into();
        spec.target_port = 5432;
        spec.gateway.clear();
        spec.protocol.clear();
        spec.username.clear();
        let saved = store
            .save_network_profile(None, spec.clone())
            .await
            .unwrap();
        let mut dynamic = spec.clone();
        dynamic.kind = NetworkKind::Dynamic;
        assert!(dynamic.validate().is_err());
        dynamic.target.clear();
        dynamic.target_port = 0;
        assert!(dynamic.validate().is_ok());
        let mut remote = spec.clone();
        remote.kind = NetworkKind::Remote;
        assert!(remote.validate().is_ok());
        let mut changed = input;
        changed.address = "other.example.org".into();
        store.update_host(&host.id, changed).await.unwrap();
        assert!(
            store
                .save_network_profile(Some((&saved.id, &saved.revision)), spec.clone())
                .await
                .is_err()
        );
        assert_eq!(
            store.list_network_profiles().await.unwrap(),
            vec![saved.clone()]
        );
        store.delete_host(&host.id).await.unwrap();
        assert!(store.save_network_profile(None, spec).await.is_err());
        assert_eq!(store.list_network_profiles().await.unwrap(), vec![saved]);
    }
}
