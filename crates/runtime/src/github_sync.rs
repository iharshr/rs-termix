//! Shared reviewed and automatic sync; the transport only ever receives age ciphertext.
use anyhow::{Context, Result, bail, ensure};
use base64::{Engine, engine::general_purpose::STANDARD};
use rs_termix_core::{Store, validate_sync};
use rs_termix_sync::{MAX_CIPHERTEXT_BYTES, Passphrase, Snapshot};
use serde_json::{Value, json};
const GITHUB_CIPHERTEXT_LIMIT: usize = 1_000_000;
const REMOTE_PATH: &str = "rs-termix/profiles.age";
#[derive(PartialEq, Eq)]
pub(super) struct Remote {
    sha: String,
    pub(super) bytes: Vec<u8>,
}
pub(super) trait Transport {
    async fn verify_private(&self, repo: &str) -> Result<()>;
    async fn read(&self, repo: &str) -> Result<Option<Remote>>;
    async fn publish(&self, repo: &str, previous: Option<&str>, bytes: &[u8]) -> Result<()>;
}
// OAuth's repo grant is broad. Bind all sync operations to the verified
// personal repository even if a UI sends a different target.
pub(super) struct OAuthRepo {
    pub name: String,
    pub owner_id: u64,
    pub id: Option<u64>,
}
pub(super) struct Github {
    pub(super) client: reqwest::Client,
    pub(super) token: zeroize::Zeroizing<String>,
    pub(super) oauth: Option<OAuthRepo>,
    #[cfg(test)]
    pub(super) origin: Option<String>,
    #[cfg(test)]
    pub(super) test_branch: Option<String>,
}
impl Github {
    pub(super) fn request(&self, method: reqwest::Method, path: &str) -> reqwest::RequestBuilder {
        let origin = "https://api.github.com";
        #[cfg(test)]
        let origin = self.origin.as_deref().unwrap_or(origin);
        self.client
            .request(method, format!("{origin}/{path}"))
            .bearer_auth(&*self.token)
            .header("accept", "application/vnd.github+json")
            .header("x-github-api-version", "2022-11-28")
    }
}
pub(super) async fn bounded_json(mut response: reqwest::Response) -> Result<Value> {
    let mut bytes = Vec::new();
    while let Some(chunk) = response
        .chunk()
        .await
        .map_err(|_| anyhow::anyhow!("GitHub response read failed"))?
    {
        if bytes.len() + chunk.len() > 2 * MAX_CIPHERTEXT_BYTES {
            bail!("GitHub response exceeds size limit")
        }
        bytes.extend_from_slice(&chunk);
    }
    serde_json::from_slice(&bytes).map_err(|_| anyhow::anyhow!("Invalid GitHub response"))
}
impl Github {
    fn allow_repo(&self, repo: &str, contents: bool) -> Result<()> {
        if let Some(binding) = &self.oauth {
            ensure!(
                repo == binding.name,
                "OAuth sync is limited to your personal rs-termix-config repository."
            );
            ensure!(
                !contents || binding.id.is_some(),
                "Finish OAuth repository setup before syncing."
            );
        }
        Ok(())
    }
    pub(super) fn check_owner(repo: &str, data: &Value, owner_id: u64) -> Result<u64> {
        Self::check_private(repo, data)?;
        ensure!(
            data["owner"]["id"].as_u64() == Some(owner_id)
                && data["owner"]["type"] == "User"
                && data["visibility"] == "private"
                && data["fork"] == false,
            "A dedicated private repository owned by this personal account is required."
        );
        data["id"]
            .as_u64()
            .filter(|n| *n > 0)
            .context("Invalid GitHub repository identity")
    }
    /// Only an explicit 404 permits onboarding to attempt a new private repository.
    /// Existing repositories must pass the same checks as ordinary sync.
    pub(super) async fn private_repo(&self, repo: &str) -> Result<Option<Value>> {
        self.allow_repo(repo, false)?;
        let response = self
            .request(reqwest::Method::GET, &format!("repos/{repo}"))
            .send()
            .await
            .map_err(|_| anyhow::anyhow!("GitHub repository request failed"))?;
        if response.status() == reqwest::StatusCode::NOT_FOUND {
            return Ok(None);
        }
        if !response.status().is_success() {
            bail!(
                "Cannot access existing private repository; check repository and token permissions"
            )
        }
        let data = bounded_json(response).await?;
        if let Some(binding) = &self.oauth {
            let id = Self::check_owner(repo, &data, binding.owner_id)?;
            ensure!(
                binding.id.is_none_or(|pinned| pinned == id),
                "The OAuth repository identity changed. Review the repository and sign in again."
            );
            ensure!(
                data["permissions"]["push"] == true,
                "GitHub did not grant write access to your private sync repository."
            );
        } else {
            Self::check_private(repo, &data)?;
        }
        Ok(Some(data))
    }
    pub(super) fn check_private(repo: &str, data: &Value) -> Result<()> {
        if data["private"] != true
            || data.get("visibility").is_some_and(|v| v != "private")
            || data["archived"] == true
            || data["disabled"] == true
            || data["full_name"]
                .as_str()
                .map(str::to_ascii_lowercase)
                .as_deref()
                != Some(repo)
        {
            bail!(
                "Sync requires the exact existing, active, private repository; redirects and public repositories are refused"
            )
        }
        Ok(())
    }
}
impl Transport for Github {
    async fn verify_private(&self, repo: &str) -> Result<()> {
        self.allow_repo(repo, true)?;
        self.private_repo(repo).await?.context(
            "Cannot access that private repository. Check the name and GitHub permissions.",
        )?;
        Ok(())
    }
    async fn read(&self, repo: &str) -> Result<Option<Remote>> {
        self.allow_repo(repo, true)?;
        let request = self.request(
            reqwest::Method::GET,
            &format!("repos/{repo}/contents/{REMOTE_PATH}"),
        );
        #[cfg(test)]
        let request = if let Some(branch) = &self.test_branch {
            request.query(&[("ref", branch)])
        } else {
            request
        };
        let response = request
            .send()
            .await
            .map_err(|_| anyhow::anyhow!("GitHub snapshot request failed"))?;
        if response.status() == reqwest::StatusCode::NOT_FOUND {
            return Ok(None);
        }
        if !response.status().is_success() {
            bail!("Cannot read encrypted snapshot from GitHub")
        }
        let data = bounded_json(response).await?;
        if data["type"] != "file"
            || data["encoding"] != "base64"
            || data["size"]
                .as_u64()
                .is_none_or(|n| n > GITHUB_CIPHERTEXT_LIMIT as u64)
        {
            bail!(
                "Unsupported remote snapshot or encrypted data exceeds GitHub Contents API limit of 1,000,000 bytes"
            )
        }
        let sha = data["sha"]
            .as_str()
            .filter(|s| s.len() == 40 && s.bytes().all(|b| b.is_ascii_hexdigit()))
            .context("Invalid remote revision")?
            .to_owned();
        let content = data["content"]
            .as_str()
            .context("Missing remote snapshot")?;
        let bytes = STANDARD
            .decode(content.replace(['\r', '\n'], ""))
            .map_err(|_| anyhow::anyhow!("Invalid remote snapshot encoding"))?;
        check_ciphertext(&bytes)?;
        Ok(Some(Remote { sha, bytes }))
    }
    async fn publish(&self, repo: &str, previous: Option<&str>, bytes: &[u8]) -> Result<()> {
        self.allow_repo(repo, true)?;
        check_ciphertext(bytes)?;
        let mut payload = json!({"message":"Update encrypted rs-termix profiles","content":STANDARD.encode(bytes)});
        #[cfg(test)]
        if let Some(branch) = &self.test_branch {
            payload["branch"] = json!(branch);
        }
        if let Some(sha) = previous {
            payload["sha"] = json!(sha);
        }
        let response = self
            .request(
                reqwest::Method::PUT,
                &format!("repos/{repo}/contents/{REMOTE_PATH}"),
            )
            .json(&payload)
            .send()
            .await
            .map_err(|_| {
                anyhow::anyhow!("GitHub publish outcome unknown; rerun preview before retrying")
            })?;
        if !response.status().is_success() {
            bail!(
                "GitHub refused conditional snapshot update; remote may have changed. Rerun preview; no local state was applied"
            )
        }
        Ok(())
    }
}
pub(super) fn repository(input: &str) -> Result<String> {
    let repo = input.to_ascii_lowercase();
    let parts: Vec<_> = repo.split('/').collect();
    if parts.len() != 2
        || parts.iter().any(|part| {
            part.is_empty()
                || part.len() > 100
                || *part == "."
                || *part == ".."
                || !part
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'))
        })
        || parts[1] == "rs-termix"
    {
        bail!(
            "Use OWNER/REPO for an existing private configuration repository, separate from rs-termix source"
        )
    }
    Ok(repo)
}
pub async fn run(store: &Store, repo: &str, apply: bool, workspace: bool) -> Result<String> {
    let repo = repository(repo)?;
    let token = std::env::var("RS_TERMIX_GITHUB_TOKEN")
        .ok()
        .filter(|s| !s.trim().is_empty())
        .context(
            "Set RS_TERMIX_GITHUB_TOKEN with access to the existing private config repository",
        )?;
    let secret = std::env::var("RS_TERMIX_SYNC_PASSPHRASE")
        .context("Set RS_TERMIX_SYNC_PASSPHRASE (at least 12 characters)")?;
    if secret.trim().is_empty() || secret.chars().count() < 12 || secret.len() > 4096 {
        bail!("Sync passphrase must contain 12–4096 characters (at most 4096 bytes)")
    }
    let passphrase = Passphrase::from(secret);
    let client = reqwest::Client::builder()
        .user_agent(concat!("rs-termix/", env!("CARGO_PKG_VERSION")))
        .redirect(reqwest::redirect::Policy::none())
        .timeout(std::time::Duration::from_secs(30))
        .build()?;
    let transport = Github {
        client,
        token: zeroize::Zeroizing::new(token),
        oauth: None,
        #[cfg(test)]
        origin: None,
        #[cfg(test)]
        test_branch: None,
    };
    let plan = prepare(store, &repo, passphrase.clone(), &transport, workspace).await?;
    if apply {
        commit(store, &repo, passphrase, &transport, plan).await
    } else {
        Ok(format!(
            "Preview. {} No changes written. Use --apply to commit.",
            plan.summary
        ))
    }
}
async fn decrypt(bytes: Vec<u8>, passphrase: Passphrase) -> Result<Snapshot> {
    tokio::task::spawn_blocking(move || rs_termix_sync::decrypt(&bytes, passphrase))
        .await
        .context("Snapshot worker failed")?
        .map_err(Into::into)
}
/// A user approval is tied to the exact three-way merge shown in the preview.
/// No source, credentials or decrypted values are exposed to the frontends.
pub(super) struct Plan {
    local: Snapshot,
    base_bytes: Option<Vec<u8>>,
    remote: Option<Remote>,
    merged: Snapshot,
    remote_changed: bool,
    pub(super) summary: String,
}
impl Plan {
    pub(super) fn incoming(&self) -> bool {
        self.local != self.merged
    }
}

pub(super) async fn prepare(
    store: &Store,
    repo: &str,
    passphrase: Passphrase,
    transport: &impl Transport,
    workspace: bool,
) -> Result<Plan> {
    transport.verify_private(repo).await?;
    let (local, base_bytes) = store.sync_state(repo).await?;
    let remote = transport.read(repo).await?;
    if base_bytes.is_some() && remote.is_none() {
        bail!(
            "Remote snapshot is missing but a prior sync exists. Restore the remote file before syncing."
        )
    }
    let empty = Snapshot::new(vec![])?;
    let base = match &base_bytes {
        Some(bytes) => decrypt(bytes.clone(), passphrase.clone()).await?,
        None => empty.clone(),
    };
    let remote_snapshot = match &remote {
        Some(r) if base_bytes.as_ref() == Some(&r.bytes) => base.clone(),
        Some(r) => decrypt(r.bytes.clone(), passphrase).await?,
        None => empty,
    };
    if !workspace && (remote_snapshot.has_workspace_data() || base.has_workspace_data()) {
        bail!(
            "This vault includes workspace definitions. Review with sync OWNER/REPO --workspace before applying."
        )
    }
    let remote_legacy = remote_snapshot.is_legacy();
    if base_bytes.is_some()
        && ((remote_legacy && !base.is_legacy())
            || (base.has_workspace_data() && !remote_snapshot.has_workspace_data())
            || (base.has_layout_data() && !remote_snapshot.has_layout_data()))
    {
        bail!(
            "Remote snapshot predates the saved sync format. Restore the latest snapshot before syncing."
        );
    }
    validate_sync(&remote_snapshot)?;
    let local_for_merge = if workspace {
        local.clone()
    } else {
        // Existing scripts invoking the v2 CLI never start publishing commands
        // or network definitions without a new, explicit --workspace opt-in.
        Snapshot::with_bookmarks(local.profiles().to_vec(), local.bookmarks().clone())?
    };
    let remote_for_merge = remote_snapshot.clone();
    let merged = tokio::task::spawn_blocking(move || {
        rs_termix_sync::merge(&base, &local_for_merge, &remote_for_merge)
    })
    .await
    .context("Merge worker failed")??;
    if !merged.layout_conflicts().is_empty() {
        bail!(
            "Sync has {} conflicting saved layout(s). Save a copy under a different name and reconcile the original on both devices. Nothing was published or applied.",
            merged.layout_conflicts().len()
        )
    }
    if !merged.conflicts().is_empty() {
        bail!(
            "Sync has {} unresolved conflicts. Nothing was published or applied. Reconcile the edits on the devices and retry.",
            merged.conflicts().len()
        )
    }
    let merged = merged.into_snapshot()?;
    validate_sync(&merged)?;
    let remote_changed = remote_legacy || merged != remote_snapshot;
    let local_counts = counts(&local, &merged);
    let remote_counts = counts(&remote_snapshot, &merged);
    let path_counts = |before: &Snapshot, after: &Snapshot| {
        let paths = |s: &Snapshot| {
            s.bookmarks()
                .iter()
                .flat_map(|(id, paths)| paths.iter().map(move |path| (id.clone(), path.clone())))
                .collect::<std::collections::BTreeSet<_>>()
        };
        let b = paths(before);
        let a = paths(after);
        (a.difference(&b).count(), b.difference(&a).count())
    };
    let folders = path_counts(&local, &merged);
    let published = path_counts(&remote_snapshot, &merged);
    let mut summary = format!(
        "{} merged profiles. Local {} added, {} changed, {} deleted. Remote {} added, {} changed, {} deleted. Saved folders local {} added, {} deleted; remote {} added, {} deleted.",
        merged.profiles().len(),
        local_counts.0,
        local_counts.1,
        local_counts.2,
        remote_counts.0,
        remote_counts.1,
        remote_counts.2,
        folders.0,
        folders.1,
        published.0,
        published.1
    );
    if local_counts.2 + remote_counts.2 + folders.1 + published.1 > 0 {
        summary.push_str(" Applying removes profiles or saved folders.");
    }
    if workspace {
        let vpn = merged
            .networks()
            .iter()
            .filter(|n| n.spec.kind == rs_termix_sync::NetworkKind::Openconnect)
            .count();
        summary.push_str(&format!(
            " {} scripts, {} tunnels, {} VPN profiles, {} saved layouts.",
            merged.scripts().len(),
            merged.networks().len() - vpn,
            vpn,
            merged.layouts().len()
        ));
        for (side, before) in [("Local", &local), ("Remote", &remote_snapshot)] {
            let script_delta = delta(before.scripts(), merged.scripts(), |s| &s.id);
            let network_delta = delta(before.networks(), merged.networks(), |n| &n.id);
            let preferences = if before.settings() != merged.settings() {
                "changed"
            } else {
                "unchanged"
            };
            summary.push_str(&format!(
                " {side} settings {preferences}. Scripts {script_delta}. Network {network_delta}."
            ));
            if merged.has_layout_data() {
                let layouts = merged.layouts();
                let old = before.layouts();
                let added = layouts.keys().filter(|k| !old.contains_key(*k)).count();
                let edited = layouts
                    .iter()
                    .filter(|(k, v)| old.get(*k).is_some_and(|prior| prior != *v))
                    .count();
                let deleted = old.len() + added - layouts.len();
                summary.push_str(&format!(
                    " Layouts +{added} / {edited} edited / {deleted} deleted."
                ));
            }
        }
    } else {
        let affected = store.script_removals(&merged).await?;
        if affected > 0 {
            summary.push_str(&format!(
                " Changed or deleted destinations remove {affected} local script(s)."
            ))
        }
    }
    if remote.is_some() && (remote_legacy || merged.version() > remote_snapshot.version()) {
        summary.push_str(&format!(
            " Applying upgrades the snapshot to version {}. Update all devices first.",
            merged.version()
        ));
    }
    Ok(Plan {
        local,
        base_bytes,
        remote,
        merged,
        remote_changed,
        summary,
    })
}

fn delta<T: PartialEq>(before: &[T], after: &[T], id: fn(&T) -> &str) -> String {
    let prior: std::collections::BTreeMap<_, _> = before.iter().map(|x| (id(x), x)).collect();
    let mut added = 0;
    let mut changed = 0;
    for row in after {
        match prior.get(id(row)) {
            None => added += 1,
            Some(v) if *v != row => changed += 1,
            _ => (),
        }
    }
    format!(
        "+{added} / {changed} edited / {} deleted",
        before.len() + added - after.len()
    )
}

pub(super) async fn commit(
    store: &Store,
    repo: &str,
    passphrase: Passphrase,
    transport: &impl Transport,
    plan: Plan,
) -> Result<String> {
    let Plan {
        local,
        base_bytes,
        remote,
        merged,
        remote_changed,
        summary,
    } = plan;
    let summary = format!("Applied. {summary}");
    if !remote_changed && remote.is_none() {
        return Ok(summary);
    }
    let ciphertext = if remote_changed {
        let snapshot = merged.clone();
        tokio::task::spawn_blocking(move || rs_termix_sync::encrypt(&snapshot, passphrase))
            .await
            .context("Encryption worker failed")??
    } else {
        remote
            .as_ref()
            .context("Missing encrypted snapshot")?
            .bytes
            .clone()
    };
    check_ciphertext(&ciphertext)?;
    // A review may have been on screen for two minutes. Require both the
    // observed SHA and the exact encrypted bytes even for pull-only changes.
    transport.verify_private(repo).await?;
    if transport.read(repo).await? != remote {
        bail!("GitHub changed after review. Nothing was written. Preview again.")
    }
    let (current, current_base) = store.sync_state(repo).await?;
    if current != local || current_base != base_bytes {
        bail!("Local workspace or sync base changed. Nothing was written. Preview again.")
    }
    if remote_changed {
        transport
            .publish(repo, remote.as_ref().map(|r| r.sha.as_str()), &ciphertext)
            .await?;
    }
    let unchanged = merged == local
        || (!merged.has_workspace_data()
            && merged.profiles() == local.profiles()
            && merged.bookmarks() == local.bookmarks());
    if unchanged && base_bytes.as_deref() == Some(ciphertext.as_slice()) {
        return Ok(summary);
    }
    if store
        .apply_sync(repo, &local, base_bytes.as_deref(), &merged, &ciphertext)
        .await
        .is_err()
    {
        if remote_changed {
            bail!(
                "Encrypted snapshot was published but local state changed. Keep this database and passphrase and retry to reconcile."
            )
        }
        bail!("Local state changed. No remote update was needed. Retry the preview.")
    }
    Ok(summary)
}

#[cfg(test)]
async fn synchronize(
    store: &Store,
    repo: &str,
    apply: bool,
    passphrase: Passphrase,
    transport: &impl Transport,
) -> Result<String> {
    let plan = prepare(store, repo, passphrase.clone(), transport, true).await?;
    if apply {
        commit(store, repo, passphrase, transport, plan).await
    } else {
        Ok(format!("Preview. {}", plan.summary))
    }
}

fn check_ciphertext(bytes: &[u8]) -> Result<()> {
    if bytes.len() > GITHUB_CIPHERTEXT_LIMIT {
        bail!("Encrypted snapshot exceeds GitHub Contents API limit of 1,000,000 bytes")
    }
    Ok(())
}
fn counts(before: &Snapshot, after: &Snapshot) -> (usize, usize, usize) {
    use std::collections::BTreeMap;
    let before: BTreeMap<_, _> = before.profiles().iter().map(|p| (&p.id, p)).collect();
    let after: BTreeMap<_, _> = after.profiles().iter().map(|p| (&p.id, p)).collect();
    (
        after.keys().filter(|id| !before.contains_key(*id)).count(),
        after
            .iter()
            .filter(|(id, p)| before.get(*id).is_some_and(|old| old != *p))
            .count(),
        before.keys().filter(|id| !after.contains_key(*id)).count(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;
    #[derive(Default)]
    struct Mock {
        remote: Mutex<Option<Remote>>,
        puts: Mutex<usize>,
        private: bool,
        reject_publish: bool,
    }
    impl Transport for Mock {
        async fn verify_private(&self, _: &str) -> Result<()> {
            if !self.private {
                bail!("Private repository required")
            }
            Ok(())
        }
        async fn read(&self, _: &str) -> Result<Option<Remote>> {
            Ok(self.remote.lock().unwrap().as_ref().map(|r| Remote {
                sha: r.sha.clone(),
                bytes: r.bytes.clone(),
            }))
        }
        async fn publish(&self, _: &str, previous: Option<&str>, bytes: &[u8]) -> Result<()> {
            if self.reject_publish {
                bail!("Revision changed; conditional update rejected")
            }
            let mut remote = self.remote.lock().unwrap();
            if remote.as_ref().map(|r| r.sha.as_str()) != previous {
                bail!("Revision conflict")
            }
            assert!(bytes.starts_with(b"age-encryption.org/v1\n"));
            assert!(
                !bytes
                    .windows(b"example.test".len())
                    .any(|w| w == b"example.test")
            );
            let mut count = self.puts.lock().unwrap();
            *count += 1;
            *remote = Some(Remote {
                sha: format!("{:040x}", *count),
                bytes: bytes.to_vec(),
            });
            Ok(())
        }
    }
    fn pass() -> Passphrase {
        Passphrase::from("test secret passphrase only".to_owned())
    }
    fn host(name: &str) -> rs_termix_core::NewHost {
        rs_termix_core::NewHost {
            name: name.into(),
            address: "example.test".into(),
            port: 22,
            username: "user".into(),
            folder: String::new(),
            tags: vec![],
            pinned: false,
        }
    }
    async fn store() -> (Store, std::path::PathBuf) {
        let path = std::env::temp_dir().join(format!(
            "rs-termix-sync-test-{}.sqlite",
            uuid::Uuid::new_v4()
        ));
        (Store::open(&path).await.unwrap(), path)
    }
    #[test]
    fn validates_repository_and_redacts_credentials() {
        assert_eq!(repository("Owner/Config").unwrap(), "owner/config");
        for bad in [
            "owner/rs-termix",
            "owner/repo/other",
            "../config",
            "https://evil/repo",
            "owner/repo?token=secret",
        ] {
            assert!(repository(bad).is_err());
        }
        let transport = Github {
            client: reqwest::Client::new(),
            token: zeroize::Zeroizing::new("secret-token-value".into()),
            oauth: None,
            origin: None,
            test_branch: None,
        };
        let req = transport
            .request(reqwest::Method::GET, "repos/owner/config")
            .build()
            .unwrap();
        assert_eq!(req.url().host_str(), Some("api.github.com"));
        assert!(!req.url().as_str().contains("secret-token-value"));
        assert!(req.headers().get("authorization").unwrap().is_sensitive());
    }
    #[tokio::test]
    async fn saved_layout_upgrades_only_on_apply_and_conflicts_never_publish() {
        use rs_termix_core::{Layout, LayoutTab};
        let (a, path_a) = store().await;
        let (b, path_b) = store().await;
        let remote = Mock {
            private: true,
            ..Default::default()
        };
        let repo = "owner/config";
        let name = "Private grid";
        synchronize(&a, repo, true, pass(), &remote).await.unwrap();
        let v3 = a.sync_state(repo).await.unwrap().1.unwrap();
        let mut layout = Layout {
            tabs: vec![LayoutTab::Dashboard, LayoutTab::Network],
            visible: vec![0, 1],
            split: 0.5,
            cross: 0.6,
            stacked: true,
            assistant: true,
        };
        a.save_layout(name, &layout).await.unwrap();
        let plan = prepare(&a, repo, pass(), &remote, true).await.unwrap();
        assert_eq!(plan.merged.version(), 4);
        assert!(!plan.summary.contains(name));
        assert_eq!(*remote.puts.lock().unwrap(), 1);
        assert_eq!(a.sync_state(repo).await.unwrap().1.as_ref(), Some(&v3));
        commit(&a, repo, pass(), &remote, plan).await.unwrap();
        synchronize(&b, repo, true, pass(), &remote).await.unwrap();
        assert_eq!(b.load_layout(name).await.unwrap(), layout);
        layout.split = 0.7;
        a.save_layout(name, &layout).await.unwrap();
        layout.split = 0.4;
        b.save_layout(name, &layout).await.unwrap();
        let state_b = b.sync_state(repo).await.unwrap();
        synchronize(&a, repo, true, pass(), &remote).await.unwrap();
        let count = *remote.puts.lock().unwrap();
        let conflict = synchronize(&b, repo, true, pass(), &remote)
            .await
            .unwrap_err()
            .to_string();
        assert!(conflict.contains("conflicting saved layout") && !conflict.contains(name));
        assert_eq!(b.sync_state(repo).await.unwrap(), state_b);
        remote.remote.lock().unwrap().as_mut().unwrap().bytes = v3;
        let err = synchronize(&b, repo, true, pass(), &remote)
            .await
            .unwrap_err()
            .to_string();
        assert!(err.contains("predates"));
        assert_eq!(*remote.puts.lock().unwrap(), count);
        assert_eq!(b.sync_state(repo).await.unwrap(), state_b);
        drop((a, b));
        let _ = std::fs::remove_file(path_a);
        let _ = std::fs::remove_file(path_b);
    }
    #[tokio::test]
    async fn two_device_cycle_preview_unchanged_and_conflict() {
        let (a, path_a) = store().await;
        let (b, path_b) = store().await;
        let remote = Mock {
            private: true,
            ..Default::default()
        };
        let repo = "owner/config";
        let initial = a.add_host(host("First")).await.unwrap();
        let preview = synchronize(&a, repo, false, pass(), &remote).await.unwrap();
        assert!(preview.contains("Preview"));
        assert_eq!(*remote.puts.lock().unwrap(), 0);
        assert!(a.sync_state(repo).await.unwrap().1.is_none());
        synchronize(&a, repo, true, pass(), &remote).await.unwrap();
        assert_eq!(*remote.puts.lock().unwrap(), 1);
        synchronize(&a, repo, true, pass(), &remote).await.unwrap();
        assert_eq!(*remote.puts.lock().unwrap(), 1);
        synchronize(&b, repo, true, pass(), &remote).await.unwrap();
        assert_eq!(b.list_hosts().await.unwrap()[0].id, initial.id);
        assert_eq!(*remote.puts.lock().unwrap(), 1);
        a.save_bookmark(&initial, "/a").await.unwrap();
        let b_host = b.list_hosts().await.unwrap().remove(0);
        b.save_bookmark(&b_host, "/b").await.unwrap();
        let before_preview = a.sync_state(repo).await.unwrap();
        let preview = synchronize(&a, repo, false, pass(), &remote).await.unwrap();
        assert!(preview.contains("local 0 added, 0 deleted; remote 1 added, 0 deleted"));
        assert!(!preview.contains("/a"));
        assert_eq!(a.sync_state(repo).await.unwrap(), before_preview);
        assert_eq!(*remote.puts.lock().unwrap(), 1);
        synchronize(&a, repo, true, pass(), &remote).await.unwrap();
        synchronize(&b, repo, true, pass(), &remote).await.unwrap();
        synchronize(&a, repo, true, pass(), &remote).await.unwrap();
        assert_eq!(a.list_bookmarks(&initial).await.unwrap(), ["/a", "/b"]);
        a.remove_bookmark(&initial, "/a").await.unwrap();
        b.save_bookmark(&b_host, "/c").await.unwrap();
        synchronize(&a, repo, true, pass(), &remote).await.unwrap();
        synchronize(&b, repo, true, pass(), &remote).await.unwrap();
        synchronize(&a, repo, true, pass(), &remote).await.unwrap();
        assert_eq!(a.list_bookmarks(&initial).await.unwrap(), ["/b", "/c"]);
        let mut second = host("Second");
        second.address = "second.example.test".into();
        b.add_host(second).await.unwrap();
        synchronize(&b, repo, true, pass(), &remote).await.unwrap();
        synchronize(&a, repo, true, pass(), &remote).await.unwrap();
        assert_eq!(a.list_hosts().await.unwrap().len(), 2);
        a.update_host(&initial.id, host("Device A edit"))
            .await
            .unwrap();
        b.update_host(&initial.id, host("Device B edit"))
            .await
            .unwrap();
        synchronize(&a, repo, true, pass(), &remote).await.unwrap();
        let writes = *remote.puts.lock().unwrap();
        let error = synchronize(&b, repo, true, pass(), &remote)
            .await
            .unwrap_err()
            .to_string();
        assert!(error.contains("conflicts"));
        assert!(!error.contains("Device B edit"));
        assert!(!error.contains("test secret"));
        assert_eq!(*remote.puts.lock().unwrap(), writes);
        remote.remote.lock().unwrap().take();
        let err = synchronize(&a, repo, true, pass(), &remote)
            .await
            .unwrap_err()
            .to_string();
        assert!(err.contains("missing"));
        drop(a);
        drop(b);
        let _ = tokio::fs::remove_file(path_a).await;
        let _ = tokio::fs::remove_file(path_b).await;
    }
    #[tokio::test]
    async fn folder_edit_conflicts_with_remote_host_removal_without_writes() {
        let (store, path) = store().await;
        let repo = "owner/config";
        let target = store.add_host(host("Sensitive")).await.unwrap();
        let (original, _) = store.sync_state(repo).await.unwrap();
        let bytes = rs_termix_sync::encrypt(&original, pass()).unwrap();
        store
            .apply_sync(repo, &original, None, &original, &bytes)
            .await
            .unwrap();
        store
            .save_bookmark(&target, "/private/reports")
            .await
            .unwrap();
        let before = store.sync_state(repo).await.unwrap();
        let remote = Mock {
            private: true,
            remote: Mutex::new(Some(Remote {
                sha: "1".repeat(40),
                // A host deletion on a peer using the same schema must reach
                // the conflict check, independently of downgrade protection.
                bytes: rs_termix_sync::encrypt(
                    &Snapshot::with_workspace(
                        vec![],
                        Default::default(),
                        vec![],
                        vec![],
                        Default::default(),
                    )
                    .unwrap(),
                    pass(),
                )
                .unwrap(),
            })),
            ..Default::default()
        };
        let error = synchronize(&store, repo, true, pass(), &remote)
            .await
            .unwrap_err()
            .to_string();
        assert!(error.contains("conflicts"));
        assert!(!error.contains("/private") && !error.contains("Sensitive"));
        assert_eq!(*remote.puts.lock().unwrap(), 0);
        assert_eq!(store.sync_state(repo).await.unwrap(), before);
        drop(store);
        let _ = tokio::fs::remove_file(path).await;
    }

    #[tokio::test]
    async fn legacy_remote_preview_upgrade_and_downgrade_protection() {
        let (store, path) = store().await;
        let repo = "owner/config";
        let pass = || Passphrase::from("synthetic-legacy-fixture-only".to_owned());
        let legacy = include_bytes!("../../sync/tests/fixtures/age-0.11-passphrase.age");
        let remote = Mock {
            private: true,
            remote: Mutex::new(Some(Remote {
                sha: "0".repeat(40),
                bytes: legacy.to_vec(),
            })),
            ..Default::default()
        };
        let host = store.add_host(host("Example")).await.unwrap();
        let folder = "/local/owner's 雪";
        store.save_bookmark(&host, folder).await.unwrap();
        let summary = synchronize(&store, repo, false, pass(), &remote)
            .await
            .unwrap();
        assert!(summary.contains("version 3") && summary.contains("remote 1 added, 0 deleted"));
        assert_eq!(*remote.puts.lock().unwrap(), 0);
        synchronize(&store, repo, true, pass(), &remote)
            .await
            .unwrap();
        let before = store.sync_state(repo).await.unwrap();
        let published = remote
            .remote
            .lock()
            .unwrap()
            .as_ref()
            .unwrap()
            .bytes
            .clone();
        assert!(
            !published
                .windows(folder.len())
                .any(|w| w == folder.as_bytes())
        );
        assert_eq!(
            rs_termix_sync::decrypt(&published, pass()).unwrap(),
            before.0
        );
        remote.remote.lock().unwrap().as_mut().unwrap().bytes = legacy.to_vec();
        let error = synchronize(&store, repo, true, pass(), &remote)
            .await
            .unwrap_err()
            .to_string();
        assert!(error.contains("predates"));
        assert_eq!(*remote.puts.lock().unwrap(), 1);
        assert_eq!(store.sync_state(repo).await.unwrap(), before);
        drop(store);
        let _ = tokio::fs::remove_file(path).await;
    }

    #[tokio::test]
    async fn stale_revision_is_rejected_before_mutation() {
        let remote = Mock {
            private: true,
            ..Default::default()
        };
        let bytes = b"age-encryption.org/v1\nmock ciphertext";
        remote.publish("owner/config", None, bytes).await.unwrap();
        assert!(remote.publish("owner/config", None, bytes).await.is_err());
        assert!(
            remote
                .publish("owner/config", Some("wrong"), bytes)
                .await
                .is_err()
        );
        assert_eq!(*remote.puts.lock().unwrap(), 1);
        assert!(check_ciphertext(&vec![0; GITHUB_CIPHERTEXT_LIMIT + 1]).is_err());
    }
    #[tokio::test]
    async fn rejected_publication_leaves_local_base_unchanged() {
        let (store, path) = store().await;
        let original = store.add_host(host("Local profile")).await.unwrap();
        let remote = Mock {
            private: true,
            reject_publish: true,
            ..Default::default()
        };
        assert!(
            synchronize(&store, "owner/config", true, pass(), &remote)
                .await
                .is_err()
        );
        assert!(store.sync_state("owner/config").await.unwrap().1.is_none());
        assert_eq!(store.list_hosts().await.unwrap()[0].id, original.id);
        assert_eq!(*remote.puts.lock().unwrap(), 0);
        drop(store);
        let _ = tokio::fs::remove_file(path).await;
    }
    #[test]
    fn counts_include_deletions_without_profile_details() {
        let mut value = serde_json::to_value(host("Private profile")).unwrap();
        value["id"] = json!(uuid::Uuid::new_v4().to_string());
        let profile = serde_json::from_value(value).unwrap();
        let populated = Snapshot::new(vec![profile]).unwrap();
        let empty = Snapshot::new(vec![]).unwrap();
        assert_eq!(counts(&populated, &empty), (0, 0, 1));
        assert_eq!(counts(&empty, &populated), (1, 0, 0));
    }
    #[tokio::test]
    async fn legacy_cli_requires_explicit_workspace_opt_in_and_never_downgrades() {
        let (s, path) = store().await;
        let repo = "owner/config";
        let user = s.add_host(host("Example")).await.unwrap();
        s.save_script(
            &user,
            None,
            rs_termix_core::NewScript {
                name: "Cleanup".into(),
                command: "echo local".into(),
                directory: String::new(),
            },
        )
        .await
        .unwrap();
        let mock = Mock {
            private: true,
            ..Default::default()
        };
        let legacy = prepare(&s, repo, pass(), &mock, false).await.unwrap();
        assert_eq!(legacy.merged.version(), 2);
        assert!(legacy.merged.scripts().is_empty());
        commit(&s, repo, pass(), &mock, legacy).await.unwrap();
        let old_snapshot = mock.remote.lock().unwrap().as_ref().unwrap().bytes.clone();
        assert_eq!(s.list_scripts(&user).await.unwrap().len(), 1);
        let preview = prepare(&s, repo, pass(), &mock, true).await.unwrap();
        assert!(preview.summary.contains("version 3"));
        assert_eq!(preview.merged.scripts().len(), 1);
        commit(&s, repo, pass(), &mock, preview).await.unwrap();
        assert!(prepare(&s, repo, pass(), &mock, false).await.is_err());
        mock.remote.lock().unwrap().as_mut().unwrap().bytes = old_snapshot;
        assert!(
            prepare(&s, repo, pass(), &mock, true)
                .await
                .err()
                .unwrap()
                .to_string()
                .contains("predates")
        );
        assert_eq!(*mock.puts.lock().unwrap(), 2);
        drop(s);
        let _ = tokio::fs::remove_file(path).await;
    }

    #[tokio::test]
    async fn refuses_non_private_repository() {
        let (store, path) = store().await;
        let remote = Mock::default();
        assert!(
            synchronize(&store, "owner/config", true, pass(), &remote)
                .await
                .is_err()
        );
        assert_eq!(*remote.puts.lock().unwrap(), 0);
        drop(store);
        let _ = tokio::fs::remove_file(path).await;
    }
}
