//! Atomic portable workspace persistence. Runtime state and run values stay local.
use super::*;
use anyhow::ensure;
use rs_termix_sync::{Settings, Snapshot};

impl Store {
    pub async fn sync_tick(&self) -> Result<i64> {
        sqlx::query_scalar("SELECT tick FROM sync_clock WHERE id=1")
            .fetch_one(&self.pool)
            .await
            .map_err(db_error)
    }
    pub async fn settings(&self) -> Result<Settings> {
        let json: String = sqlx::query_scalar("SELECT value FROM workspace_settings WHERE id=1")
            .fetch_one(&self.pool)
            .await
            .map_err(db_error)?;
        let settings: Settings =
            serde_json::from_str(&json).map_err(|_| anyhow!("Invalid stored settings"))?;
        settings.validate()?;
        Ok(settings)
    }
    pub async fn save_settings(&self, settings: &Settings) -> Result<()> {
        settings.validate()?;
        sqlx::query("UPDATE workspace_settings SET value=? WHERE id=1 AND value<>?")
            .bind(serde_json::to_string(settings)?)
            .bind(serde_json::to_string(settings)?)
            .execute(&self.pool)
            .await
            .map_err(db_error)?;
        Ok(())
    }
}
pub(super) async fn snapshot(
    tx: &mut Transaction<'_, Sqlite>,
    profiles: Vec<rs_termix_sync::Profile>,
    bookmarks: std::collections::BTreeMap<String, Vec<String>>,
) -> Result<Snapshot> {
    let rows = sqlx::query("SELECT * FROM host_scripts")
        .fetch_all(&mut **tx)
        .await
        .map_err(db_error)?;
    let mut scripts = Vec::new();
    for r in rows {
        scripts.push(rs_termix_sync::Script {
            id: r.try_get("id")?,
            host_id: r.try_get("host_id")?,
            address: r.try_get("address")?,
            port: r.try_get("port")?,
            username: r.try_get("username")?,
            name: r.try_get("name")?,
            command: r.try_get("command")?,
            directory: r.try_get("directory")?,
        });
    }
    let rows = sqlx::query("SELECT id,spec FROM network_profiles")
        .fetch_all(&mut **tx)
        .await
        .map_err(db_error)?;
    let mut networks = Vec::new();
    for r in rows {
        networks.push(rs_termix_sync::Network {
            id: r.try_get("id")?,
            // Refuse to sync rather than lose a record that this version cannot read.
            spec: portable(&network::stored_spec(r.try_get("spec")?)?)?,
        });
    }
    let json: String = sqlx::query_scalar("SELECT value FROM workspace_settings WHERE id=1")
        .fetch_one(&mut **tx)
        .await
        .map_err(db_error)?;
    let snapshot = Snapshot::with_workspace(
        profiles,
        bookmarks,
        scripts,
        networks,
        serde_json::from_str(&json)?,
    )?;
    layouts::snapshot(tx, snapshot).await
}
/// The two definitions of a network profile have the same JSON.
fn portable(spec: &network::NetworkSpec) -> Result<rs_termix_sync::NetworkSpec> {
    Ok(serde_json::from_value(serde_json::to_value(spec)?)?)
}
fn local_spec(spec: &rs_termix_sync::NetworkSpec) -> Result<network::NetworkSpec> {
    Ok(serde_json::from_value(serde_json::to_value(spec)?)?)
}
pub(super) fn validate(snapshot: &Snapshot) -> Result<()> {
    if let Some(settings) = snapshot.settings() {
        settings.validate()?;
    }
    let mut names = HashSet::new();
    let mut counts = HashMap::<&str, usize>::new();
    for s in snapshot.scripts() {
        ensure!(uuid::Uuid::parse_str(&s.id).is_ok(), "Invalid script ID");
        ensure!(
            names.insert((s.host_id.clone(), s.name.to_lowercase())),
            "Duplicate script name"
        );
        let count = counts.entry(&s.host_id).or_default();
        *count += 1;
        ensure!(*count <= 64, "Too many scripts for host");
        let checked = scripts::Script::checked(
            s.id.clone(),
            String::new(),
            scripts::NewScript {
                name: s.name.clone(),
                command: s.command.clone(),
                directory: s.directory.clone(),
            },
        )?;
        ensure!(
            checked.name == s.name && checked.command == s.command,
            "Noncanonical script"
        );
    }
    let mut names = HashSet::new();
    ensure!(snapshot.networks().len() <= 64, "Too many network profiles");
    for n in snapshot.networks() {
        ensure!(uuid::Uuid::parse_str(&n.id).is_ok(), "Invalid network ID");
        let spec = local_spec(&n.spec)?;
        spec.validate()?;
        ensure!(
            names.insert(spec.name.to_lowercase()),
            "Duplicate network name"
        );
    }
    Ok(())
}
pub(super) async fn apply(
    tx: &mut Transaction<'_, Sqlite>,
    snapshot: &Snapshot,
    local: &Snapshot,
) -> Result<()> {
    if !snapshot.has_workspace_data() {
        return Ok(());
    }
    layouts::apply(tx, snapshot, local).await?;
    if snapshot.scripts() != local.scripts() {
        // Preserve local execution tokens only when source AND destination are unchanged.
        let rows = sqlx::query("SELECT id,revision FROM host_scripts")
            .fetch_all(&mut **tx)
            .await
            .map_err(db_error)?;
        let revisions: HashMap<String, String> = rows
            .into_iter()
            .map(|r| Ok((r.try_get("id")?, r.try_get("revision")?)))
            .collect::<Result<_>>()?;
        sqlx::query("DELETE FROM host_scripts")
            .execute(&mut **tx)
            .await
            .map_err(db_error)?;
        for s in snapshot.scripts() {
            let revision = if local.scripts().contains(s) {
                revisions
                    .get(&s.id)
                    .cloned()
                    .unwrap_or_else(|| uuid::Uuid::new_v4().to_string())
            } else {
                uuid::Uuid::new_v4().to_string()
            };
            sqlx::query("INSERT INTO host_scripts(id,revision,host_id,address,port,username,name,command,directory) VALUES (?,?,?,?,?,?,?,?,?)").bind(&s.id).bind(revision).bind(&s.host_id).bind(&s.address).bind(s.port).bind(&s.username).bind(&s.name).bind(&s.command).bind(&s.directory).execute(&mut **tx).await.map_err(db_error)?;
        }
    }
    if snapshot.networks() != local.networks() {
        let rows = sqlx::query("SELECT id,revision FROM network_profiles")
            .fetch_all(&mut **tx)
            .await
            .map_err(db_error)?;
        let revisions: HashMap<String, String> = rows
            .into_iter()
            .map(|r| Ok((r.try_get("id")?, r.try_get("revision")?)))
            .collect::<Result<_>>()?;
        sqlx::query("DELETE FROM network_profiles")
            .execute(&mut **tx)
            .await
            .map_err(db_error)?;
        for n in snapshot.networks() {
            let revision = if local.networks().contains(n) {
                revisions
                    .get(&n.id)
                    .cloned()
                    .unwrap_or_else(|| uuid::Uuid::new_v4().to_string())
            } else {
                uuid::Uuid::new_v4().to_string()
            };
            sqlx::query("INSERT INTO network_profiles(id,revision,name,spec) VALUES (?,?,?,?)")
                .bind(&n.id)
                .bind(&revision)
                .bind(&n.spec.name)
                .bind(serde_json::to_string(&n.spec)?)
                .execute(&mut **tx)
                .await
                .map_err(db_error)?;
            let known = local.networks().iter().find(|old| old.id == n.id);
            let replaced = local.networks().iter().find(|old| {
                old.spec == n.spec && !snapshot.networks().iter().any(|m| m.id == old.id)
            });
            if let Some(before) = known {
                if before != n
                    && let Some(old) = revisions.get(&n.id)
                {
                    let (before, after) = (local_spec(&before.spec)?, local_spec(&n.spec)?);
                    local_vpn::carry(tx, &n.id, (old, &before), (&revision, &after)).await?;
                }
            } else if let Some(before) = replaced {
                // The same record under the ID that another device published.
                local_vpn::rename(tx, &before.id, &n.id).await?;
            }
        }
        // Never give a replacement destination an existing login. Sync must
        // not access the keyring, even when removing a profile.
        local_vpn::reconcile(tx).await?;
    }
    if let Some(settings) = snapshot.settings()
        && Some(settings) != local.settings()
    {
        sqlx::query("UPDATE workspace_settings SET value=? WHERE id=1")
            .bind(serde_json::to_string(settings)?)
            .execute(&mut **tx)
            .await
            .map_err(db_error)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    /// The runtime spawns these. Only a type check: nothing runs.
    #[allow(dead_code)]
    fn futures_are_send(store: &Store, snapshot: &Snapshot, spec: network::NetworkSpec) {
        fn check(_: impl Send) {}
        check(store.apply_sync("", snapshot, None, snapshot, b""));
        check(store.sync_state(""));
        check(store.save_network_profile(None, spec.clone()));
        check(store.save_vpn(None, spec.clone(), |_| Ok(MaterialChange::Keep)));
        check(store.remove_network_profile("", ""));
        check(store.approve_network("", &spec));
        check(store.set_vpn_options("", true, true));
        check(store.set_vpn_passphrase("", None));
    }
    #[tokio::test]
    async fn settings_poll_external_writes_and_atomic_stale_guard() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("workspace.sqlite");
        let store = Store::open(&path).await.unwrap();
        let other = Store::open(&path).await.unwrap();
        let tick = store.sync_tick().await.unwrap();
        let (before, base) = store.sync_state("synthetic").await.unwrap();
        let mut settings = store.settings().await.unwrap();
        settings.sidebar_width = 360;
        other.save_settings(&settings).await.unwrap();
        assert!(store.sync_tick().await.unwrap() > tick);
        assert!(
            store
                .apply_sync(
                    "synthetic",
                    &before,
                    base.as_deref(),
                    &before,
                    b"ciphertext"
                )
                .await
                .is_err()
        );
        assert_eq!(store.settings().await.unwrap(), settings);
        assert!(store.sync_state("synthetic").await.unwrap().1.is_none());
        let stable = store.sync_tick().await.unwrap();
        other.save_settings(&settings).await.unwrap();
        assert_eq!(stable, store.sync_tick().await.unwrap());
        settings.sidebar_width = 229;
        assert!(store.save_settings(&settings).await.is_err());
    }
    #[tokio::test]
    async fn workspace_roundtrip_preserves_and_invalidates_script_reviews() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(&dir.path().join("a.sqlite")).await.unwrap();
        let host = store
            .add_host(NewHost {
                name: "Synthetic".into(),
                address: "test.invalid".into(),
                port: 22,
                username: "tester".into(),
                folder: String::new(),
                tags: vec![],
                pinned: false,
            })
            .await
            .unwrap();
        let script = store
            .save_script(
                &host,
                None,
                scripts::NewScript {
                    name: "Hello".into(),
                    command: "printf hello".into(),
                    directory: String::new(),
                },
            )
            .await
            .unwrap();
        let (snapshot, _) = store.sync_state("synthetic").await.unwrap();
        assert_eq!(snapshot.version(), 3);
        assert_eq!(snapshot.scripts().len(), 1);
        let tick = store.sync_tick().await.unwrap();
        store
            .apply_sync("synthetic", &snapshot, None, &snapshot, b"ciphertext")
            .await
            .unwrap();
        assert_eq!(
            store.sync_tick().await.unwrap(),
            tick,
            "publishing local edits must not trigger another sync"
        );
        assert_eq!(
            store.list_scripts(&host).await.unwrap()[0].revision,
            script.revision
        );
        let mut scripts = snapshot.scripts().to_vec();
        scripts[0].command = "printf changed".into();
        let changed = Snapshot::with_workspace(
            snapshot.profiles().to_vec(),
            snapshot.bookmarks().clone(),
            scripts,
            vec![],
            Settings::default(),
        )
        .unwrap();
        store
            .apply_sync(
                "synthetic",
                &snapshot,
                Some(b"ciphertext"),
                &changed,
                b"changed",
            )
            .await
            .unwrap();
        assert_ne!(
            store.list_scripts(&host).await.unwrap()[0].revision,
            script.revision
        );
        let second = Store::open(&dir.path().join("b.sqlite")).await.unwrap();
        let (empty, _) = second.sync_state("synthetic").await.unwrap();
        second
            .apply_sync("synthetic", &empty, None, &changed, b"changed")
            .await
            .unwrap();
        assert_eq!(second.sync_state("synthetic").await.unwrap().0, changed);
    }
    #[tokio::test]
    async fn networks_roundtrip_legacy_preservation_and_validation_rollback() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(&dir.path().join("vpn.sqlite")).await.unwrap();
        let spec = network::NetworkSpec {
            name: "Synthetic VPN".into(),
            kind: network::NetworkKind::Openconnect,
            host: None,
            listen_port: 0,
            target: String::new(),
            target_port: 0,
            gateway: "vpn.invalid/group".into(),
            protocol: "anyconnect".into(),
            username: "tester".into(),
            group: String::new(),
            os: String::new(),
            needs: vec![],
            openvpn: None,
        };
        let saved = store
            .save_network_profile(None, spec.clone())
            .await
            .unwrap();
        let stable = store
            .save_network_profile(Some((&saved.id, &saved.revision)), spec)
            .await
            .unwrap();
        assert_eq!(saved.revision, stable.revision);
        let login = network::VpnLogin {
            marker: uuid::Uuid::new_v4().to_string(),
            binding: "a".repeat(64),
            has_password: true,
            pin_count: 2,
        };
        store
            .set_vpn_login(&saved, None, Some(&login))
            .await
            .unwrap();
        assert!(
            store
                .set_vpn_login(&saved, None, Some(&login))
                .await
                .is_err()
        );
        let mut preferences = store.settings().await.unwrap();
        preferences.sidebar_width = 400;
        store.save_settings(&preferences).await.unwrap();
        let (before, _) = store.sync_state("synthetic").await.unwrap();
        let legacy = Snapshot::new(vec![]).unwrap();
        store
            .apply_sync("synthetic", &before, None, &legacy, b"legacy")
            .await
            .unwrap();
        assert_eq!(store.settings().await.unwrap(), preferences);
        assert_eq!(
            store.list_network_profiles().await.unwrap().profiles[0].revision,
            saved.revision
        );
        let (current, _) = store.sync_state("synthetic").await.unwrap();
        let mut duplicates = current.networks().to_vec();
        let mut duplicate = duplicates[0].clone();
        duplicate.id = uuid::Uuid::new_v4().to_string();
        duplicates.push(duplicate);
        let invalid =
            Snapshot::with_workspace(vec![], Default::default(), vec![], duplicates, preferences)
                .unwrap();
        assert!(
            store
                .apply_sync("synthetic", &current, Some(b"legacy"), &invalid, b"invalid")
                .await
                .is_err()
        );
        assert_eq!(store.sync_state("synthetic").await.unwrap().0, current);
        assert_eq!(
            store.sync_state("synthetic").await.unwrap().1.as_deref(),
            Some(b"legacy".as_slice())
        );
        let second = Store::open(&dir.path().join("copy.sqlite")).await.unwrap();
        let (empty, _) = second.sync_state("synthetic").await.unwrap();
        second
            .apply_sync("synthetic", &empty, None, &current, b"copy")
            .await
            .unwrap();
        assert_eq!(second.sync_state("synthetic").await.unwrap().0, current);
        assert!(second.vpn_logins().await.unwrap().is_empty());
        assert_eq!(store.vpn_logins().await.unwrap()[&saved.id], login);
        let mut changed = current.networks().to_vec();
        changed[0].spec.gateway = "other.invalid".into();
        let replacement = Snapshot::with_workspace(
            vec![],
            Default::default(),
            vec![],
            changed,
            Settings::default(),
        )
        .unwrap();
        store
            .apply_sync("synthetic", &current, Some(b"legacy"), &replacement, b"new")
            .await
            .unwrap();
        assert!(store.vpn_logins().await.unwrap().is_empty());
        assert!(
            store
                .set_vpn_login(&saved, None, Some(&login))
                .await
                .is_err()
        );
        assert_eq!(
            store.retired_vpn_logins().await.unwrap(),
            vec![(login.marker, login.binding)]
        );
    }
}
