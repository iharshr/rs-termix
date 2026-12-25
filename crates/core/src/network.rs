//! Portable network definitions. Saving and synchronization never start a connection.
use super::{Host, MaterialChange, Store, db_error, local_vpn, valid_address, valid_username};
use anyhow::{Result, anyhow, ensure};
use rs_termix_sync::OpenVpnSpec;
pub use rs_termix_sync::{REPORTED_SYSTEMS, valid_vpn_group, valid_vpn_username};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};
use sqlx::Row;
use uuid::Uuid;

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase", deny_unknown_fields)]
pub enum NetworkKind {
    Local,
    Remote,
    Dynamic,
    Openconnect,
    Openvpn,
}
impl NetworkKind {
    pub fn is_vpn(self) -> bool {
        matches!(self, Self::Openconnect | Self::Openvpn)
    }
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
    /// OpenConnect group, realm or gateway choice.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub group: String,
    /// One of [`REPORTED_SYSTEMS`], or empty for the real one.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub os: String,
    /// OpenConnect client certificate: `cert` and `key`, or `pkcs12`.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub needs: Vec<String>,
    /// Present for [`NetworkKind::Openvpn`] only.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub openvpn: Option<OpenVpnSpec>,
}
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct NetworkProfile {
    pub id: String,
    pub revision: String,
    pub spec: NetworkSpec,
}

/// The saved profiles in display order.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct NetworkProfiles {
    pub profiles: Vec<NetworkProfile>,
    /// Rows this version does not understand, for example from a newer release. They stay
    /// stored, and sync refuses to run while there are any.
    pub unreadable: usize,
}

/// A device-only pointer. The keyring contains all login material, including pins.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct VpnLogin {
    pub marker: String,
    pub binding: String,
    pub has_password: bool,
    pub pin_count: u8,
}

const UNREADABLE: &str = "A network profile needs a newer version of rs-termix.";
/// Parse and check a stored profile. The error never repeats what was stored.
pub(super) fn stored_spec(json: &str) -> Result<NetworkSpec> {
    serde_json::from_str::<NetworkSpec>(json)
        .ok()
        .filter(|spec| spec.validate().is_ok())
        .ok_or_else(|| anyhow!(UNREADABLE))
}

/// Object keys in order, whatever features `serde_json` was built with.
fn canonical(value: &Value, out: &mut String) {
    match value {
        Value::Object(map) => {
            let mut keys: Vec<_> = map.iter().collect();
            keys.sort_by_key(|(key, _)| *key);
            out.push('{');
            for (i, (key, value)) in keys.into_iter().enumerate() {
                if i > 0 {
                    out.push(',');
                }
                out.push_str(&Value::from(key.as_str()).to_string());
                out.push(':');
                canonical(value, out);
            }
            out.push('}');
        }
        Value::Array(list) => {
            out.push('[');
            for (i, value) in list.iter().enumerate() {
                if i > 0 {
                    out.push(',');
                }
                canonical(value, out);
            }
            out.push(']');
        }
        scalar => out.push_str(&scalar.to_string()),
    }
}

impl NetworkSpec {
    /// Whether a saved sign-in still belongs to this VPN. It says nothing about whether the
    /// profile needs a review: that is [`NetworkSpec::approval`].
    pub fn same_vpn(&self, other: &Self) -> bool {
        let servers = |spec: &Self| spec.openvpn.as_ref().map(|o| o.remotes.clone());
        self.kind.is_vpn()
            && other.kind == self.kind
            && self.gateway == other.gateway
            && self.protocol == other.protocol
            && servers(self) == servers(other)
            && self.username == other.username
    }

    /// Identifies everything the user reviews: the whole profile except its name.
    pub fn approval(&self) -> String {
        let mut value = serde_json::to_value(self).expect("a profile is always valid JSON");
        if let Value::Object(map) = &mut value {
            map.remove("name");
        }
        let mut text = String::new();
        canonical(&value, &mut text);
        format!("v1:{:x}", Sha256::digest(text.as_bytes()))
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
        ensure!(
            self.openvpn.is_some() == (self.kind == NetworkKind::Openvpn),
            "Invalid OpenVPN profile"
        );
        ensure!(
            self.kind == NetworkKind::Openconnect
                || (self.group.is_empty() && self.os.is_empty() && self.needs.is_empty()),
            "Profile contains OpenConnect fields"
        );
        if self.kind.is_vpn() {
            ensure!(
                self.host.is_none()
                    && self.listen_port == 0
                    && self.target.is_empty()
                    && self.target_port == 0,
                "VPN profile contains SSH fields"
            );
            ensure!(valid_vpn_username(&self.username), "Invalid VPN username");
        }
        if let Some(openvpn) = &self.openvpn {
            ensure!(
                self.gateway.is_empty() && self.protocol.is_empty(),
                "Profile contains OpenConnect fields"
            );
            openvpn.validate().map_err(|error| match error {
                rs_termix_sync::Error::InvalidField(field) => {
                    anyhow!("Invalid OpenVPN setting: {field}")
                }
                error => error.into(),
            })?;
        } else if self.kind.is_vpn() {
            ensure!(valid_gateway(&self.gateway), "Invalid VPN gateway");
            ensure!(valid_vpn_protocol(&self.protocol), "Invalid VPN protocol");
            ensure!(valid_vpn_group(&self.group), "Invalid VPN group");
            ensure!(
                self.os.is_empty() || REPORTED_SYSTEMS.contains(&self.os.as_str()),
                "Invalid reported system"
            );
            ensure!(
                rs_termix_sync::valid_openconnect_needs(&self.needs),
                "Invalid client certificate"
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
        let mut tx = self.write_tx().await?;
        let stored: Option<String> =
            sqlx::query_scalar("SELECT spec FROM network_profiles WHERE id=? AND revision=?")
                .bind(&profile.id)
                .bind(&profile.revision)
                .fetch_optional(&mut *tx)
                .await
                .map_err(db_error)?;
        ensure!(
            profile.spec.kind.is_vpn()
                && stored.as_deref().map(stored_spec).transpose()?.as_ref() == Some(&profile.spec),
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

    /// A row that cannot be read is counted and does not hide the others.
    pub async fn list_network_profiles(&self) -> Result<NetworkProfiles> {
        let rows = sqlx::query(
            "SELECT id,revision,spec FROM network_profiles ORDER BY name COLLATE NOCASE,id",
        )
        .fetch_all(&self.pool)
        .await
        .map_err(db_error)?;
        let mut list = NetworkProfiles::default();
        for r in rows {
            match stored_spec(r.try_get("spec").map_err(db_error)?) {
                Ok(spec) => list.profiles.push(NetworkProfile {
                    id: r.try_get("id").map_err(db_error)?,
                    revision: r.try_get("revision").map_err(db_error)?,
                    spec,
                }),
                Err(_) => list.unreadable += 1,
            }
        }
        Ok(list)
    }
    /// Save a definition and record that the user has seen it on this device.
    pub async fn save_network_profile(
        &self,
        previous: Option<(&str, &str)>,
        spec: NetworkSpec,
    ) -> Result<NetworkProfile> {
        self.save_profile(previous, spec, |_| Ok(MaterialChange::Keep))
            .await
    }
    /// The same for a VPN, with its certificates and keys in one transaction. `seal` gets
    /// the profile's final ID and runs before the database is locked.
    pub async fn save_vpn(
        &self,
        previous: Option<(&str, &str)>,
        spec: NetworkSpec,
        seal: impl FnOnce(&str) -> Result<MaterialChange> + Send,
    ) -> Result<NetworkProfile> {
        ensure!(spec.kind.is_vpn(), "Not a VPN profile");
        self.save_profile(previous, spec, seal).await
    }
    async fn save_profile(
        &self,
        previous: Option<(&str, &str)>,
        spec: NetworkSpec,
        seal: impl FnOnce(&str) -> Result<MaterialChange> + Send,
    ) -> Result<NetworkProfile> {
        spec.validate()?;
        let id = previous.map_or_else(|| Uuid::new_v4().to_string(), |(id, _)| id.to_owned());
        let material = seal(&id)?;
        material.validate()?;
        let mut tx = self.write_tx().await?;
        if let Some(h) = &spec.host {
            let exists: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM hosts WHERE id=? AND address=? COLLATE BINARY AND port=? AND username=?").bind(&h.id).bind(&h.address).bind(h.port).bind(&h.username).fetch_one(&mut *tx).await.map_err(db_error)?;
            ensure!(
                exists == 1,
                "SSH destination changed; select the saved host again"
            );
        }
        let duplicate: bool = sqlx::query_scalar(
            "SELECT EXISTS(SELECT 1 FROM network_profiles WHERE name=? AND id<>?)",
        )
        .bind(&spec.name)
        .bind(&id)
        .fetch_one(&mut *tx)
        .await
        .map_err(db_error)?;
        ensure!(!duplicate, "A network profile already uses that name");
        let mut revision = Uuid::new_v4().to_string();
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
                .map(stored_spec)
                .transpose()?
                .ok_or_else(|| anyhow!("Network profile changed; reload before saving"))?;
            if existing == spec {
                revision = old.to_owned();
            } else {
                sqlx::query("UPDATE network_profiles SET revision=?,name=?,spec=? WHERE id=?")
                    .bind(&revision)
                    .bind(&spec.name)
                    .bind(json)
                    .bind(&id)
                    .execute(&mut *tx)
                    .await
                    .map_err(db_error)?;
                local_vpn::carry(&mut tx, &id, (old, &existing), (&revision, &spec)).await?;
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
        local_vpn::change_material(&mut tx, &id, material).await?;
        local_vpn::approve(&mut tx, &id, &spec).await?;
        local_vpn::reconcile(&mut tx).await?;
        tx.commit().await.map_err(db_error)?;
        Ok(NetworkProfile { id, revision, spec })
    }
    pub async fn remove_network_profile(&self, id: &str, revision: &str) -> Result<()> {
        let mut tx = self.write_tx().await?;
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
        local_vpn::reconcile(&mut tx).await?;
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
            group: String::new(),
            os: String::new(),
            needs: vec![],
            openvpn: None,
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
    const VPN_APPROVAL: &str =
        "v1:7deac45a75838598704cc92fb87900dbc3b8642994efef789e0e7304c006883f";
    const OPENVPN_APPROVAL: &str =
        "v1:cb7dddf1473c20c9377b059d02a54f5d88649e71147e578e89389aa2eaaf5f0e";
    const TUNNEL_APPROVAL: &str =
        "v1:f002ddc7fe8f2cd4482e1a9c0006639256a2782dbb4a12ef0177d3d3bf2fa6a8";
    fn openvpn() -> NetworkSpec {
        serde_json::from_value(serde_json::json!({
            "name": "Office", "kind": "openvpn", "username": "CORP\\user",
            "openvpn": {
                "remotes": [
                    {"host": "vpn.invalid", "port": 1194, "proto": "udp"},
                    {"host": "192.0.2.1", "port": 443, "proto": "tcp4"}
                ],
                "needs": ["ca", "tls-crypt"], "password": true, "routing": "all",
                "routes": ["10.0.0.0/8"], "dns": ["192.0.2.53"], "domains": ["corp.invalid"],
                "challenge": {"text": "Code", "echo": true, "concat": false},
                "options": {"remote-cert-tls": "server", "cipher": "AES-256-GCM"}
            }
        }))
        .unwrap()
    }
    fn tunnel() -> NetworkSpec {
        serde_json::from_value(serde_json::json!({
            "name": "Database", "kind": "local", "listenPort": 8080,
            "host": {"id": Uuid::nil().to_string(), "address": "ssh.invalid", "port": 22, "username": "demo"},
            "target": "db.invalid", "targetPort": 5432
        }))
        .unwrap()
    }

    #[test]
    fn vpn_fields_belong_to_their_kind() {
        for user in [
            "CORP\\user",
            "user@corp.invalid",
            "First Last",
            "j\u{f6}rg",
            "a+b",
            "",
        ] {
            for mut s in [vpn(), openvpn()] {
                s.username = user.into();
                s.validate().unwrap();
            }
        }
        for user in [
            "-u",
            "--up",
            " a",
            "a ",
            "a\nb",
            "a\rb",
            "a\0",
            "\u{85}a",
            &"x".repeat(257),
        ] {
            for mut s in [vpn(), openvpn()] {
                s.username = user.into();
                let error = s.validate().unwrap_err().to_string();
                assert_eq!(error, "Invalid VPN username");
            }
        }
        let mut s = vpn();
        s.group = "Staff | Remote".into();
        s.os = "win".into();
        s.needs = vec!["cert".into(), "key".into()];
        s.validate().unwrap();
        let refused = |base: fn() -> NetworkSpec, change: &dyn Fn(&mut NetworkSpec)| {
            let mut s = base();
            s.validate().unwrap();
            change(&mut s);
            assert!(s.validate().is_err());
        };
        for group in ["-g", "g\n", " g", &"x".repeat(129)] {
            refused(vpn, &|s| s.group = group.into());
        }
        refused(vpn, &|s| s.os = "beos".into());
        refused(vpn, &|s| s.needs = vec!["key".into()]);
        refused(vpn, &|s| s.needs = vec!["ca".into()]);
        refused(vpn, &|s| s.openvpn = openvpn().openvpn);
        refused(vpn, &|s| s.kind = NetworkKind::Openvpn);
        for base in [openvpn, tunnel] {
            refused(base, &|s| s.group = "g".into());
            refused(base, &|s| s.os = "win".into());
            refused(base, &|s| s.needs = vec!["pkcs12".into()]);
            refused(base, &|s| s.gateway = "vpn.invalid".into());
            refused(base, &|s| s.protocol = "gp".into());
        }
        refused(tunnel, &|s| s.openvpn = openvpn().openvpn);
        refused(tunnel, &|s| s.username = "u".into());
        refused(openvpn, &|s| s.openvpn = None);
        refused(openvpn, &|s| s.host = tunnel().host);
        let mut s = openvpn();
        let options = &mut s.openvpn.as_mut().unwrap().options;
        options.insert("cipher".into(), "--SECRET".into());
        assert_eq!(
            s.validate().unwrap_err().to_string(),
            "Invalid OpenVPN setting: cipher"
        );
    }

    #[test]
    fn approval_covers_everything_but_the_name() {
        // Stored on devices: a change here asks every user for another review.
        assert_eq!(vpn().approval(), VPN_APPROVAL);
        assert_eq!(openvpn().approval(), OPENVPN_APPROVAL);
        assert_eq!(tunnel().approval(), TUNNEL_APPROVAL);
        let mut value = serde_json::json!({"b": [1, {"d": null, "c": "\""}], "a": true});
        value["\n"] = 0.into();
        let mut text = String::new();
        canonical(&value, &mut text);
        assert_eq!(text, r#"{"\n":0,"a":true,"b":[1,{"c":"\"","d":null}]}"#);

        type Change = fn(&mut NetworkSpec);
        type Case<'a> = (fn() -> NetworkSpec, &'a [Change]);
        fn o(s: &mut NetworkSpec) -> &mut OpenVpnSpec {
            s.openvpn.as_mut().unwrap()
        }
        let changes: [Case; 3] = [
            (
                vpn,
                &[
                    |s| s.gateway = "vpn.example.org".into(),
                    |s| s.protocol = "gp".into(),
                    |s| s.username = "CORP\\user".into(),
                    |s| s.group = "Staff".into(),
                    |s| s.os = "win".into(),
                    |s| s.needs = vec!["pkcs12".into()],
                ],
            ),
            (
                openvpn,
                &[
                    |s| s.username.clear(),
                    |s| o(s).remotes.swap(0, 1),
                    |s| o(s).remotes[0].host = "other.invalid".into(),
                    |s| o(s).remotes[0].port = 1195,
                    |s| o(s).remotes[0].proto = rs_termix_sync::openvpn::Proto::Tcp,
                    |s| o(s).needs.truncate(1),
                    |s| {
                        o(s).challenge = None;
                    },
                    |s| o(s).challenge.as_mut().unwrap().concat = true,
                    |s| o(s).routing = rs_termix_sync::openvpn::Routing::VpnOnly,
                    |s| o(s).routes.clear(),
                    |s| o(s).dns.clear(),
                    |s| o(s).domains.clear(),
                    |s| {
                        o(s).options.insert("cipher".into(), "AES-128-GCM".into());
                    },
                    |s| {
                        o(s).options.remove("remote-cert-tls");
                        o(s).unchecked = true;
                    },
                ],
            ),
            (
                tunnel,
                &[
                    |s| s.kind = NetworkKind::Remote,
                    |s| s.listen_port = 8081,
                    |s| s.target = "other.invalid".into(),
                    |s| s.target_port = 5433,
                    |s| s.host.as_mut().unwrap().address = "other.invalid".into(),
                    |s| s.host.as_mut().unwrap().port = 2222,
                    |s| s.host.as_mut().unwrap().username = "root".into(),
                ],
            ),
        ];
        let mut seen = std::collections::HashSet::new();
        for (base, changes) in changes {
            let mut renamed = base();
            renamed.name = "Another name".into();
            assert_eq!(renamed.approval(), base().approval());
            assert!(seen.insert(base().approval()));
            for change in changes {
                let mut s = base();
                change(&mut s);
                s.validate().unwrap();
                assert!(seen.insert(s.approval()));
            }
        }
    }

    #[test]
    fn a_sign_in_belongs_to_servers_and_username() {
        for base in [vpn, openvpn] {
            let mut s = base();
            s.name = "Other".into();
            if let Some(o) = &mut s.openvpn {
                o.routes.clear();
                o.options.remove("cipher");
            } else {
                s.group = "g".into();
                s.os = "win".into();
            }
            assert!(s.same_vpn(&base()));
            s.username = "other".into();
            assert!(!s.same_vpn(&base()));
        }
        let mut s = openvpn();
        s.openvpn.as_mut().unwrap().remotes.pop();
        assert!(!s.same_vpn(&openvpn()));
        let mut s = vpn();
        s.protocol = "gp".into();
        assert!(!s.same_vpn(&vpn()));
        assert!(!vpn().same_vpn(&openvpn()));
        assert!(!tunnel().same_vpn(&tunnel()));
    }

    #[tokio::test]
    async fn an_unreadable_row_is_counted_kept_and_stops_sync() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(&dir.path().join("network.db")).await.unwrap();
        let good = store.save_network_profile(None, openvpn()).await.unwrap();
        let future = [
            r#"{"name":"A","kind":"SECRET"}"#.to_owned(),
            serde_json::to_string(&vpn())
                .unwrap()
                .replacen('{', r#"{"SECRET":1,"#, 1),
            serde_json::to_string(&openvpn())
                .unwrap()
                .replace("\"cipher\"", "\"SECRET\""),
        ];
        for (i, spec) in future.iter().enumerate() {
            sqlx::query("INSERT INTO network_profiles(id,revision,name,spec) VALUES (?,'r',?,?)")
                .bind(format!("future-{i}"))
                .bind(format!("Future {i}"))
                .bind(spec)
                .execute(&store.pool)
                .await
                .unwrap();
        }
        let list = store.list_network_profiles().await.unwrap();
        assert_eq!(list.profiles, vec![good]);
        assert_eq!(list.unreadable, 3);
        let mut other = vpn();
        other.name = "Another".into();
        store.save_network_profile(None, other).await.unwrap();
        for error in [
            store.sync_state("repo").await.unwrap_err(),
            store
                .save_network_profile(Some(("future-0", "r")), vpn())
                .await
                .unwrap_err(),
        ] {
            assert_eq!(format!("{error:?}").lines().next(), Some(UNREADABLE));
            assert!(!format!("{error:?}").contains("SECRET"));
        }
        assert_eq!(store.list_network_profiles().await.unwrap().unreadable, 3);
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
            reopened.list_network_profiles().await.unwrap().profiles,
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
            store.list_network_profiles().await.unwrap().profiles,
            vec![saved.clone()]
        );
        store.delete_host(&host.id).await.unwrap();
        assert!(store.save_network_profile(None, spec).await.is_err());
        assert_eq!(
            store.list_network_profiles().await.unwrap().profiles,
            vec![saved]
        );
    }
}
