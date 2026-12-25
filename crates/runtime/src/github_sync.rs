//! Shared reviewed and automatic sync; the transport only ever receives age ciphertext.
use anyhow::{Context, Result, bail, ensure};
use base64::{Engine, engine::general_purpose::STANDARD};
use rs_termix_core::{Store, validate_sync};
use rs_termix_sync::{
    Change, Conflict, ConflictKind, Decision, DeviceData, HeldChange, MAX_CIPHERTEXT_BYTES,
    Passphrase, Reconciled, RecordKind, Snapshot, SyncPlan,
};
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
        let done = commit(store, &repo, passphrase, &transport, plan).await?;
        Ok(done.summary)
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
async fn encrypt(snapshot: Snapshot, passphrase: Passphrase) -> Result<Vec<u8>> {
    tokio::task::spawn_blocking(move || rs_termix_sync::encrypt(&snapshot, passphrase))
        .await
        .context("Encryption worker failed")?
        .map_err(Into::into)
}
/// Every record that stops a sync, for callers that downcast. The message counts
/// categories only; names and versions stay in the structured records.
#[derive(Debug)]
pub(super) struct SyncConflicts(pub(super) Vec<Conflict>);
impl std::error::Error for SyncConflicts {}
impl std::fmt::Display for SyncConflicts {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let count = |test: fn(&Conflict) -> bool| self.0.iter().filter(|c| test(c)).count();
        let layouts = count(|c| c.record == RecordKind::Layout);
        if layouts == self.0.len() {
            return write!(
                f,
                "Sync has {layouts} conflicting saved layout(s). Save a copy under a different name and reconcile the original on both devices. Nothing was published or applied."
            );
        }
        write!(f, "Sync has {} unresolved conflicts:", self.0.len())?;
        let mut separator = " ";
        for (number, what) in [
            (
                count(|c| {
                    c.record == RecordKind::Host && c.kind != ConflictKind::DuplicateEndpoint
                }),
                "host(s) changed on both devices",
            ),
            (
                count(|c| c.record == RecordKind::Script && c.kind != ConflictKind::DuplicateName),
                "script(s) changed on both devices",
            ),
            (
                count(|c| c.record == RecordKind::Network && c.kind != ConflictKind::DuplicateName),
                "network profile(s) changed on both devices",
            ),
            (layouts, "conflicting saved layout(s)"),
            (
                count(|c| c.kind == ConflictKind::DuplicateEndpoint),
                "host(s) saved separately on both devices",
            ),
            (
                count(|c| c.kind == ConflictKind::DuplicateName),
                "script(s) or network profile(s) saved separately under one name",
            ),
        ] {
            if number > 0 {
                write!(f, "{separator}{number} {what}")?;
                separator = ", ";
            }
        }
        f.write_str(
            ". Nothing was published or applied. Reconcile the edits on the devices and retry.",
        )?;
        // Only copies that are new on both devices can be joined under one ID.
        let separate =
            |c: &Conflict| c.local_change == Change::Added && c.remote_change == Change::Added;
        let endpoints = || {
            self.0
                .iter()
                .filter(|c| c.kind == ConflictKind::DuplicateEndpoint)
        };
        if endpoints().any(separate) {
            f.write_str(" To join a host saved separately, give both copies the same details and remove the private key from this device's copy, then attach it again after syncing. Or delete this device's copy.")?;
        }
        if endpoints().any(|c| !separate(c)) {
            f.write_str(" A host that was deleted and added again, or moved to the destination of another saved host, cannot be joined. To keep this device's copy, delete the other device's copy there and sync both devices. Or delete this device's copy, which also removes its private key, scripts and folders.")?;
        }
        if count(|c| c.kind == ConflictKind::DuplicateName) > 0 {
            f.write_str(" Rename a script or network profile that shares a name, or make both copies identical without a saved login here.")?;
        }
        Ok(())
    }
}

/// Describes changes that wait for a decision on this device. This is a state to report
/// next to the result of a sync, not a failure: every other record is in sync.
pub(super) struct HoldNotice<'a>(pub(super) &'a [HeldChange]);
impl std::fmt::Display for HoldNotice<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        const SHOWN: usize = 3;
        write!(
            f,
            "{} change(s) from another device are on hold because they would remove or replace data saved here:",
            self.0.len()
        )?;
        for (index, held) in self.0.iter().take(SHOWN).enumerate() {
            let name: String = held.label.chars().take(64).collect();
            write!(f, "{} \"{name}\" ", if index > 0 { "," } else { "" })?;
            match &held.remote {
                None => f.write_str("was deleted")?,
                Some(host) => write!(
                    f,
                    "moved to {}@{} port {}",
                    host.username, host.address, host.port
                )?,
            }
            let theirs = &held.remote_data;
            if !theirs.scripts.is_empty() || !theirs.folders.is_empty() {
                write!(
                    f,
                    " with {} scripts, {} folders there",
                    theirs.scripts.len(),
                    theirs.folders.len()
                )?;
            }
            if held.local.is_none() {
                f.write_str(" (deleted here)")?;
                continue;
            }
            write!(
                f,
                " ({}{}{} scripts, {} folders here)",
                if held.edited { "edited, " } else { "" },
                if held.key { "private key, " } else { "" },
                held.scripts,
                held.folders
            )?;
        }
        if self.0.len() > SHOWN {
            write!(f, " and {} more", self.0.len() - SHOWN)?;
        }
        f.write_str(
            ". This device keeps its version and everything else syncs. To settle a change, delete the host on both devices or give both copies the same details.",
        )
    }
}

async fn device_data(store: &Store, local: &Snapshot) -> Result<DeviceData> {
    let mut data = DeviceData {
        host_keys: store.private_key_hosts().await?.into_iter().collect(),
        // Sealed certificates and passphrases too, not only saved sign-ins.
        network_logins: store.vpn_device_profiles().await?,
        ..Default::default()
    };
    for script in local.scripts() {
        *data.host_scripts.entry(script.host_id.clone()).or_default() += 1;
    }
    Ok(data)
}

/// A user approval is tied to the exact three-way merge shown in the preview.
/// No source, credentials or decrypted values are exposed to the frontends.
pub(super) struct Plan {
    local: Snapshot,
    base_bytes: Option<Vec<u8>>,
    remote: Option<Remote>,
    /// The complete merge, which the remote receives.
    merged: Snapshot,
    /// This device's next state. It differs from `merged` only by held changes.
    applied: Snapshot,
    /// The next common ancestor when a hold keeps it apart from the remote file.
    held_base: Option<Snapshot>,
    keep_base: bool,
    held: Vec<HeldChange>,
    device: DeviceData,
    remote_changed: bool,
    pub(super) summary: String,
}

pub(super) async fn prepare(
    store: &Store,
    repo: &str,
    passphrase: Passphrase,
    transport: &impl Transport,
    workspace: bool,
) -> Result<Plan> {
    plan(store, repo, passphrase, transport, workspace, None).await
}

/// Settle one held change and sync everything else in the same step. `KeepMine` publishes
/// this device's host over the remote deletion or move. `AcceptTheirs` applies the remote
/// change, which drops the folders, scripts and key that belong to the old destination.
///
/// `held` is the change the user reviewed. If it differs from the current one, nothing is
/// written and the error is [`rs_termix_sync::Error::StaleDecision`].
pub(super) async fn resolve(
    store: &Store,
    repo: &str,
    passphrase: Passphrase,
    transport: &impl Transport,
    held: &HeldChange,
    decision: Decision,
) -> Result<Committed> {
    let decision = Some((held.clone(), decision));
    let plan = plan(store, repo, passphrase.clone(), transport, true, decision).await?;
    commit(store, repo, passphrase, transport, plan).await
}

async fn plan(
    store: &Store,
    repo: &str,
    passphrase: Passphrase,
    transport: &impl Transport,
    workspace: bool,
    decision: Option<(HeldChange, Decision)>,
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
    let device = device_data(store, &local).await?;
    let device_for_merge = device.clone();
    let (base, outcome) = tokio::task::spawn_blocking(move || {
        let (local, remote, device) = (&local_for_merge, &remote_for_merge, &device_for_merge);
        let outcome = match &decision {
            None => rs_termix_sync::reconcile(&base, local, remote, device),
            Some((held, decision)) => {
                rs_termix_sync::resolve(&base, local, remote, device, held, *decision)
            }
        };
        (base, outcome)
    })
    .await
    .context("Merge worker failed")?;
    let SyncPlan {
        published: merged,
        applied,
        base: next_base,
        held,
        adopted,
    } = match outcome? {
        Reconciled::Ready(plan) => *plan,
        Reconciled::Conflicts(conflicts) => return Err(SyncConflicts(conflicts).into()),
    };
    validate_sync(&merged)?;
    validate_sync(&applied)?;
    // Reuse the stored bytes while a hold leaves the ancestor as it was.
    let held_base = (!held.is_empty()).then_some(next_base);
    let keep_base = held_base.as_ref() == Some(&base);
    let remote_changed = remote_legacy || merged != remote_snapshot;
    let local_counts = counts(&local, &applied);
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
    let folders = path_counts(&local, &applied);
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
            .filter(|n| n.spec.kind.is_vpn())
            .count();
        summary.push_str(&format!(
            " {} scripts, {} tunnels, {} VPN profiles, {} saved layouts.",
            merged.scripts().len(),
            merged.networks().len() - vpn,
            vpn,
            merged.layouts().len()
        ));
        for (side, before, after) in [
            ("Local", &local, &applied),
            ("Remote", &remote_snapshot, &merged),
        ] {
            let script_delta = delta(before.scripts(), after.scripts(), |s| &s.id);
            let network_delta = delta(before.networks(), after.networks(), |n| &n.id);
            let preferences = if before.settings() != after.settings() {
                "changed"
            } else {
                "unchanged"
            };
            summary.push_str(&format!(
                " {side} settings {preferences}. Scripts {script_delta}. Network {network_delta}."
            ));
            if after.has_layout_data() {
                let layouts = after.layouts();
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
    }
    if adopted > 0 {
        summary.push_str(&format!(
            " {adopted} identical record(s) saved on both devices are joined."
        ));
    }
    if !held.is_empty() {
        summary.push_str(&format!(" {}", HoldNotice(&held)));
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
        applied,
        held_base,
        keep_base,
        held,
        device,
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

/// A completed sync. Held changes are part of the result, whether or not others applied.
pub(super) struct Committed {
    /// Counts and hold notice, for people.
    pub(super) summary: String,
    pub(super) held: Vec<HeldChange>,
    /// Whether this device's workspace was changed.
    pub(super) incoming: bool,
    /// The stored encrypted ancestor and the remote file it goes with. They are equal
    /// unless a change is held.
    pub(super) base: Vec<u8>,
    pub(super) remote: Vec<u8>,
}

/// Publish and apply a reviewed plan.
pub(super) async fn commit(
    store: &Store,
    repo: &str,
    passphrase: Passphrase,
    transport: &impl Transport,
    plan: Plan,
) -> Result<Committed> {
    let Plan {
        local,
        base_bytes,
        remote,
        merged,
        applied,
        held_base,
        keep_base,
        held,
        device,
        remote_changed,
        summary,
    } = plan;
    let summary = format!("Applied. {summary}");
    if !remote_changed && remote.is_none() {
        return Ok(Committed {
            summary,
            held,
            incoming: false,
            base: vec![],
            remote: vec![],
        });
    }
    let ciphertext = if remote_changed {
        encrypt(merged, passphrase.clone()).await?
    } else {
        remote
            .as_ref()
            .context("Missing encrypted snapshot")?
            .bytes
            .clone()
    };
    check_ciphertext(&ciphertext)?;
    let next_base = match (held_base, &base_bytes) {
        (Some(_), Some(bytes)) if keep_base => bytes.clone(),
        (Some(snapshot), _) => encrypt(snapshot, passphrase).await?,
        (None, _) => ciphertext.clone(),
    };
    // A review may have been on screen for two minutes. Require both the
    // observed SHA and the exact encrypted bytes even for pull-only changes.
    transport.verify_private(repo).await?;
    if transport.read(repo).await? != remote {
        bail!("GitHub changed after review. Nothing was written. Preview again.")
    }
    let (current, current_base) = store.sync_state(repo).await?;
    if current != local
        || current_base != base_bytes
        || device_data(store, &current).await? != device
    {
        bail!("Local workspace or sync base changed. Nothing was written. Preview again.")
    }
    if remote_changed {
        transport
            .publish(repo, remote.as_ref().map(|r| r.sha.as_str()), &ciphertext)
            .await?;
    }
    let unchanged = applied == local
        || (!applied.has_workspace_data()
            && applied.profiles() == local.profiles()
            && applied.bookmarks() == local.bookmarks());
    if !(unchanged && base_bytes.as_deref() == Some(next_base.as_slice())) {
        // The upload can take a while, and a key attached meanwhile is not part of the
        // snapshot that apply_sync compares.
        let current = device_data(store, &local).await? == device;
        if !current
            || store
                .apply_sync(repo, &local, base_bytes.as_deref(), &applied, &next_base)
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
    }
    Ok(Committed {
        summary,
        held,
        incoming: !unchanged,
        base: next_base,
        remote: ciphertext,
    })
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
        let done = commit(store, repo, passphrase, transport, plan).await?;
        Ok(done.summary)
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
        /// Attach a key to this host while the upload is in flight.
        attach_during_publish: Mutex<Option<(Store, String)>>,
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
            let attach = self.attach_during_publish.lock().unwrap().take();
            if let Some((store, id)) = attach {
                store
                    .save_host(Some(&id), host("Plain"), |_| {
                        Ok(rs_termix_core::KeyChange::Replace(vec![7; 80]))
                    })
                    .await?;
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
    fn empty_workspace() -> Snapshot {
        Snapshot::with_workspace(
            vec![],
            Default::default(),
            vec![],
            vec![],
            Default::default(),
        )
        .unwrap()
    }
    async fn put(remote: &Mock, repo: &str, snapshot: &Snapshot) {
        let previous = remote.remote.lock().unwrap().as_ref().unwrap().sha.clone();
        let bytes = rs_termix_sync::encrypt(snapshot, pass()).unwrap();
        remote.publish(repo, Some(&previous), &bytes).await.unwrap();
    }
    async fn sync(store: &Store, repo: &str, remote: &Mock) -> Committed {
        let plan = prepare(store, repo, pass(), remote, true).await.unwrap();
        commit(store, repo, pass(), remote, plan).await.unwrap()
    }
    fn remote_state(remote: &Mock) -> Snapshot {
        let bytes = remote
            .remote
            .lock()
            .unwrap()
            .as_ref()
            .unwrap()
            .bytes
            .clone();
        rs_termix_sync::decrypt(&bytes, pass()).unwrap()
    }
    #[tokio::test]
    async fn first_sync_with_an_equal_vpn_never_drops_sealed_certificates() {
        let repo = "owner/config";
        let remote = Mock {
            private: true,
            ..Default::default()
        };
        let spec: rs_termix_core::NetworkSpec = serde_json::from_value(serde_json::json!({
            "name": "Office", "kind": "openvpn",
            "openvpn": {
                "remotes": [{"host": "vpn.example.test", "port": 1194, "proto": "udp"}],
                "needs": ["ca", "cert", "key"],
                "password": false,
                "routing": "all",
                "options": {"remote-cert-tls": "server"}
            }
        }))
        .unwrap();
        // The same VPN, saved on both devices before either of them synced.
        let (other, other_path) = store().await;
        let theirs = other
            .save_network_profile(None, spec.clone())
            .await
            .unwrap();
        synchronize(&other, repo, true, pass(), &remote)
            .await
            .unwrap();
        let (store, path) = store().await;
        let sealed = vec![7; 80];
        let ours = store
            .save_vpn(None, spec.clone(), |_| {
                Ok(rs_termix_core::MaterialChange::Replace {
                    kinds: ["ca", "cert", "key"].map(String::from).to_vec(),
                    ciphertext: sealed.clone(),
                })
            })
            .await
            .unwrap();
        let entry = rs_termix_core::VpnPassphrase {
            marker: uuid::Uuid::new_v4().to_string(),
            binding: "0".repeat(64),
        };
        store
            .set_vpn_passphrase(&ours.id, Some(&entry))
            .await
            .unwrap();
        assert_ne!(ours.id, theirs.id);

        // Joining the two would give our profile their ID, to which nothing here is sealed.
        let puts = *remote.puts.lock().unwrap();
        for apply in [false, true] {
            let refused = synchronize(&store, repo, apply, pass(), &remote).await;
            let text = refused.unwrap_err().to_string();
            assert!(text.contains("saved separately under one name"), "{text}");
        }
        assert_eq!(*remote.puts.lock().unwrap(), puts);
        let listed = store.list_network_profiles().await.unwrap().profiles;
        assert_eq!(listed.len(), 1);
        assert_eq!(listed[0].id, ours.id);
        let (_, kept) = store.vpn_material(&ours.id).await.unwrap().unwrap();
        assert_eq!(kept, sealed);
        assert!(store.vpn_passphrase(&ours.id).await.unwrap().is_some());
        assert!(store.retired_vpn_passphrases().await.unwrap().is_empty());

        // Without local data the two are joined, and counted as a VPN.
        store
            .remove_network_profile(&ours.id, &ours.revision)
            .await
            .unwrap();
        store.save_network_profile(None, spec).await.unwrap();
        let done = sync(&store, repo, &remote).await;
        assert!(done.summary.contains("0 tunnels, 1 VPN profiles"));
        let listed = store.list_network_profiles().await.unwrap().profiles;
        assert_eq!(listed.len(), 1);
        assert_eq!(listed[0].id, theirs.id);

        drop((store, other));
        for path in [path, other_path] {
            let _ = tokio::fs::remove_file(path).await;
        }
    }
    #[tokio::test]
    async fn remote_deletion_or_retarget_never_drops_an_attached_key() {
        let repo = "owner/config";
        for retarget in [false, true] {
            let (store, path) = store().await;
            let remote = Mock {
                private: true,
                ..Default::default()
            };
            let keyed = store
                .save_host(None, host("Keyed"), |_| {
                    Ok(rs_termix_core::KeyChange::Replace(vec![7; 80]))
                })
                .await
                .unwrap();
            store.save_bookmark(&keyed, "/srv").await.unwrap();
            store
                .save_script(
                    &keyed,
                    None,
                    rs_termix_core::NewScript {
                        name: "Cleanup".into(),
                        command: "echo local".into(),
                        directory: String::new(),
                    },
                )
                .await
                .unwrap();
            synchronize(&store, repo, true, pass(), &remote)
                .await
                .unwrap();

            // Another device removes or moves the host and adds an unrelated one.
            let shared = remote_state(&remote);
            let mut profiles = shared.profiles().to_vec();
            let mut added = profiles[0].clone();
            added.id = uuid::Uuid::new_v4().to_string();
            added.address = "added.example.test".into();
            if retarget {
                profiles[0].address = "moved.example.test".into();
            } else {
                profiles.clear();
            }
            profiles.push(added.clone());
            let theirs = Snapshot::with_workspace(
                profiles,
                Default::default(),
                vec![],
                vec![],
                shared.settings().unwrap().clone(),
            )
            .unwrap();
            put(&remote, repo, &theirs).await;

            // Preview reports the hold and writes nothing.
            let before = store.sync_state(repo).await.unwrap();
            let puts = *remote.puts.lock().unwrap();
            let preview = synchronize(&store, repo, false, pass(), &remote)
                .await
                .unwrap();
            assert!(preview.contains("1 change(s) from another device are on hold"));
            assert!(preview.contains("private key, 1 scripts, 1 folders here"));
            assert!(!preview.contains("/srv") && !preview.contains("echo local"));
            assert_eq!(store.sync_state(repo).await.unwrap(), before);

            // The unrelated host arrives. The keyed host and its data stay.
            let done = sync(&store, repo, &remote).await;
            assert_eq!(done.held.len(), 1);
            assert!(done.summary.contains("Local 1 added, 0 changed, 0 deleted"));
            assert!(
                done.summary
                    .contains("1 change(s) from another device are on hold")
            );
            assert_eq!(*remote.puts.lock().unwrap(), puts);
            assert_eq!(store.list_hosts().await.unwrap().len(), 2);
            let intact = async || {
                let identity = store.encrypted_identity(&(&keyed).into()).await.unwrap();
                assert_eq!(identity, Some(vec![7; 80]));
                assert_eq!(store.list_bookmarks(&keyed).await.unwrap(), ["/srv"]);
                assert_eq!(store.list_scripts(&keyed).await.unwrap().len(), 1);
            };
            intact().await;

            // With nothing else to do, the same hold is reported and writes nothing.
            let settled = (
                store.sync_state(repo).await.unwrap(),
                store.sync_tick().await.unwrap(),
            );
            for _ in 0..2 {
                let done = sync(&store, repo, &remote).await;
                let held = &done.held;
                assert_eq!((held.len(), held[0].id.as_str()), (1, keyed.id.as_str()));
                assert_eq!(held[0].change == Change::Modified, retarget);
                let theirs = held[0].remote.as_ref().map(|h| h.address.as_str());
                assert_eq!(theirs, retarget.then_some("moved.example.test"));
                assert_eq!(
                    done.summary.contains("moved to user@moved.example.test"),
                    retarget
                );
                assert_ne!(done.base, done.remote);
            }
            assert_eq!(
                settled,
                (
                    store.sync_state(repo).await.unwrap(),
                    store.sync_tick().await.unwrap()
                )
            );
            assert_eq!(*remote.puts.lock().unwrap(), puts);

            // Unrelated local edits still publish, without restoring the held host.
            let mut other = host("Other");
            other.address = "other.example.test".into();
            store.add_host(other).await.unwrap();
            assert_eq!(sync(&store, repo, &remote).await.held.len(), 1);
            let published = remote_state(&remote);
            assert_eq!(
                published.profiles().len(),
                theirs.profiles().len() + 1,
                "only the new host is published"
            );
            assert!(
                theirs
                    .profiles()
                    .iter()
                    .all(|p| published.profiles().contains(p))
            );
            intact().await;

            // Making the same change here accepts it.
            if retarget {
                let mut moved = host("Keyed");
                moved.address = "moved.example.test".into();
                store.update_host(&keyed.id, moved).await.unwrap();
            } else {
                store.delete_host(&keyed.id).await.unwrap();
            }
            synchronize(&store, repo, true, pass(), &remote)
                .await
                .unwrap();
            assert_eq!(store.sync_state(repo).await.unwrap().0, published);
            drop(store);
            let _ = tokio::fs::remove_file(path).await;
        }
    }
    #[tokio::test]
    async fn undone_move_keeps_local_data_and_a_new_remote_script_voids_the_review() {
        for key in [false, true] {
            let (store, path) = store().await;
            let repo = "owner/config";
            let remote = Mock {
                private: true,
                ..Default::default()
            };
            let mine = store
                .save_host(None, host("Mine"), |_| {
                    Ok(if key {
                        rs_termix_core::KeyChange::Replace(vec![7; 80])
                    } else {
                        rs_termix_core::KeyChange::Keep
                    })
                })
                .await
                .unwrap();
            store.save_bookmark(&mine, "/srv").await.unwrap();
            let script = |name: &str| rs_termix_core::NewScript {
                name: name.into(),
                command: "echo local".into(),
                directory: String::new(),
            };
            store.save_script(&mine, None, script("Run")).await.unwrap();
            sync(&store, repo, &remote).await;
            let original = store.sync_state(repo).await.unwrap().0;
            let theirs = uuid::Uuid::new_v4().to_string();
            let with = |address: &str, scripts: &[&str]| {
                let mut profile = original.profiles()[0].clone();
                profile.address = address.into();
                let scripts = scripts
                    .iter()
                    .map(|id| rs_termix_sync::Script {
                        id: (*id).into(),
                        name: "Theirs".into(),
                        command: "echo remote".into(),
                        address: address.into(),
                        ..original.scripts()[0].clone()
                    })
                    .collect();
                Snapshot::with_workspace(
                    vec![profile],
                    Default::default(),
                    scripts,
                    vec![],
                    original.settings().unwrap().clone(),
                )
                .unwrap()
            };

            put(&remote, repo, &with("moved.example.test", &[])).await;
            let held = sync(&store, repo, &remote).await.held.remove(0);
            assert_eq!((held.key, held.scripts, held.folders), (key, 1, 1));

            // The other device saves a script at the new destination after the review.
            put(&remote, repo, &with("moved.example.test", &[&theirs])).await;
            let before = (
                store.sync_state(repo).await.unwrap(),
                *remote.puts.lock().unwrap(),
            );
            let stale = resolve(&store, repo, pass(), &remote, &held, Decision::KeepMine)
                .await
                .err()
                .unwrap();
            assert_eq!(
                stale.downcast_ref::<rs_termix_sync::Error>(),
                Some(&rs_termix_sync::Error::StaleDecision)
            );
            let after = (
                store.sync_state(repo).await.unwrap(),
                *remote.puts.lock().unwrap(),
            );
            assert_eq!(after, before);
            let done = sync(&store, repo, &remote).await;
            assert!(done.summary.contains("with 1 scripts, 0 folders there"));
            assert!(!done.summary.contains("echo remote"));

            // It then moves the host back. Its own scripts and folders are gone.
            put(&remote, repo, &with("example.test", &[])).await;
            assert!(sync(&store, repo, &remote).await.held.is_empty());
            assert_eq!(store.sync_state(repo).await.unwrap().0, original);
            assert_eq!(remote_state(&remote), original);
            assert_eq!(store.has_private_key(&mine.id).await.unwrap(), key);
            drop(store);
            let _ = tokio::fs::remove_file(path).await;
        }
    }
    #[tokio::test]
    async fn recreated_host_conflict_gives_advice_that_works() {
        let (store, path) = store().await;
        let repo = "owner/config";
        let remote = Mock {
            private: true,
            ..Default::default()
        };
        let mine = store.add_host(host("Mine")).await.unwrap();
        store.save_bookmark(&mine, "/srv").await.unwrap();
        sync(&store, repo, &remote).await;
        let mut again = remote_state(&remote).profiles()[0].clone();
        again.id = uuid::Uuid::new_v4().to_string();
        let recreated = Snapshot::with_workspace(
            vec![again],
            Default::default(),
            vec![],
            vec![],
            Default::default(),
        )
        .unwrap();
        put(&remote, repo, &recreated).await;
        let error = synchronize(&store, repo, true, pass(), &remote)
            .await
            .unwrap_err()
            .to_string();
        assert!(error.contains("cannot be joined") && !error.contains("To join a host"));

        // Deleting the other copy there resumes sync and keeps this one.
        put(&remote, repo, &empty_workspace()).await;
        assert_eq!(sync(&store, repo, &remote).await.held.len(), 1);
        assert_eq!(store.list_bookmarks(&mine).await.unwrap(), ["/srv"]);
        // Deleting this device's copy takes the other one.
        put(&remote, repo, &recreated).await;
        store.delete_host(&mine.id).await.unwrap();
        assert!(sync(&store, repo, &remote).await.held.is_empty());
        assert_eq!(store.sync_state(repo).await.unwrap().0, recreated);
        drop(store);
        let _ = tokio::fs::remove_file(path).await;
    }
    #[tokio::test]
    async fn key_attached_during_review_is_not_dropped() {
        let (store, path) = store().await;
        let repo = "owner/config";
        let remote = Mock {
            private: true,
            ..Default::default()
        };
        let target = store.add_host(host("Plain")).await.unwrap();
        synchronize(&store, repo, true, pass(), &remote)
            .await
            .unwrap();
        put(&remote, repo, &empty_workspace()).await;
        let plan = prepare(&store, repo, pass(), &remote, true).await.unwrap();
        assert!(plan.held.is_empty());
        store
            .save_host(Some(&target.id), host("Plain"), |_| {
                Ok(rs_termix_core::KeyChange::Replace(vec![7; 80]))
            })
            .await
            .unwrap();
        assert!(commit(&store, repo, pass(), &remote, plan).await.is_err());
        assert!(store.has_private_key(&target.id).await.unwrap());
        drop(store);
        let _ = tokio::fs::remove_file(path).await;
    }
    #[tokio::test]
    async fn key_attached_during_upload_is_not_dropped() {
        let (store, path) = store().await;
        let repo = "owner/config";
        let remote = Mock {
            private: true,
            ..Default::default()
        };
        let target = store.add_host(host("Plain")).await.unwrap();
        synchronize(&store, repo, true, pass(), &remote)
            .await
            .unwrap();
        put(&remote, repo, &empty_workspace()).await;
        // A local addition makes this sync publish before it applies the deletion.
        let mut other = host("Other");
        other.address = "other.example.test".into();
        store.add_host(other).await.unwrap();
        *remote.attach_during_publish.lock().unwrap() = Some((store.clone(), target.id.clone()));
        let error = synchronize(&store, repo, true, pass(), &remote)
            .await
            .unwrap_err();
        assert!(error.to_string().contains("published but local state"));
        assert!(store.has_private_key(&target.id).await.unwrap());
        // The next sync sees the key and holds the deletion.
        let done = sync(&store, repo, &remote).await;
        assert!(done.held.len() == 1 && done.held[0].key);
        assert!(store.has_private_key(&target.id).await.unwrap());
        assert_eq!(remote_state(&remote).profiles().len(), 1);
        drop(store);
        let _ = tokio::fs::remove_file(path).await;
    }
    #[tokio::test]
    async fn edited_held_host_keeps_syncing_and_settles_either_way() {
        use Decision::{AcceptTheirs, KeepMine};
        tokio::join!(
            edit_and_settle(false, KeepMine),
            edit_and_settle(false, AcceptTheirs),
            edit_and_settle(true, KeepMine),
            edit_and_settle(true, AcceptTheirs),
        );
    }
    async fn edit_and_settle(retarget: bool, decision: Decision) {
        let repo = "owner/config";
        let (store, path) = store().await;
        let remote = Mock {
            private: true,
            ..Default::default()
        };
        let keyed = store
            .save_host(None, host("Keyed"), |_| {
                Ok(rs_termix_core::KeyChange::Replace(vec![7; 80]))
            })
            .await
            .unwrap();
        sync(&store, repo, &remote).await;
        let mut profiles = remote_state(&remote).profiles().to_vec();
        if retarget {
            profiles[0].address = "moved.example.test".into();
            profiles[0].name = "Theirs".into();
        } else {
            profiles.clear();
        }
        let theirs = Snapshot::with_workspace(
            profiles,
            Default::default(),
            vec![],
            vec![],
            Default::default(),
        )
        .unwrap();
        put(&remote, repo, &theirs).await;
        let first = sync(&store, repo, &remote).await.held;

        // The host stays in use here, next to unrelated work.
        let mut pinned = host("Renamed");
        pinned.pinned = true;
        let mine = store.update_host(&keyed.id, pinned).await.unwrap();
        store.save_bookmark(&mine, "/srv").await.unwrap();
        let mut other = host("Other");
        other.address = "other.example.test".into();
        let other = store.add_host(other).await.unwrap();
        let done = sync(&store, repo, &remote).await;
        let held = done.held[0].clone();
        assert!(held.edited && held.key && held.folders == 1);
        let published = remote_state(&remote);
        assert!(published.profiles().iter().any(|p| p.id == other.id));
        assert!(
            theirs
                .profiles()
                .iter()
                .all(|p| published.profiles().contains(p))
        );

        // An answer to what was shown earlier writes nothing.
        let before = store.sync_state(repo).await.unwrap();
        let puts = *remote.puts.lock().unwrap();
        let stale = resolve(&store, repo, pass(), &remote, &first[0], decision)
            .await
            .err()
            .unwrap();
        assert_eq!(
            stale.downcast_ref::<rs_termix_sync::Error>(),
            Some(&rs_termix_sync::Error::StaleDecision)
        );
        assert_eq!(store.sync_state(repo).await.unwrap(), before);
        assert_eq!(*remote.puts.lock().unwrap(), puts);

        let done = resolve(&store, repo, pass(), &remote, &held, decision)
            .await
            .unwrap();
        assert!(done.held.is_empty() && done.base == done.remote);
        let state = store.sync_state(repo).await.unwrap().0;
        assert_eq!(state, remote_state(&remote));
        let keep = decision == Decision::KeepMine;
        assert_eq!(store.has_private_key(&keyed.id).await.unwrap(), keep);
        if keep {
            assert_eq!(state, before.0);
        } else {
            assert_eq!(state, published);
            assert!(state.bookmarks().is_empty());
        }
        assert!(sync(&store, repo, &remote).await.held.is_empty());
        drop(store);
        let _ = tokio::fs::remove_file(path).await;
    }
    #[tokio::test]
    async fn separate_imports_and_widths_join_and_a_sealed_key_is_a_typed_conflict() {
        let (a, path_a) = store().await;
        let (b, path_b) = store().await;
        let repo = "owner/config";
        let remote = Mock {
            private: true,
            ..Default::default()
        };
        let width = |sidebar_width| rs_termix_sync::Settings {
            sidebar_width,
            ..Default::default()
        };
        let first = a.add_host(host("Same")).await.unwrap();
        a.save_settings(&width(300)).await.unwrap();
        synchronize(&a, repo, true, pass(), &remote).await.unwrap();

        let own = b
            .save_host(None, host("Same"), |_| {
                Ok(rs_termix_core::KeyChange::Replace(vec![7; 80]))
            })
            .await
            .unwrap();
        b.save_bookmark(&own, "/b").await.unwrap();
        b.save_settings(&width(400)).await.unwrap();
        let before = b.sync_state(repo).await.unwrap();
        let error = synchronize(&b, repo, true, pass(), &remote)
            .await
            .unwrap_err();
        assert!(!error.to_string().contains("Same"));
        assert!(error.to_string().contains("To join a host"));
        assert!(!error.to_string().contains("cannot be joined"));
        let found = &error.downcast_ref::<SyncConflicts>().unwrap().0;
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].kind, ConflictKind::DuplicateEndpoint);
        assert_eq!(
            (found[0].id.as_str(), found[0].other_id.as_deref()),
            (own.id.as_str(), Some(first.id.as_str()))
        );
        assert_eq!(found[0].label, "Same");
        assert_eq!(b.sync_state(repo).await.unwrap(), before);
        assert!(b.has_private_key(&own.id).await.unwrap());
        assert_eq!(*remote.puts.lock().unwrap(), 1);

        b.save_host(Some(&own.id), host("Same"), |_| {
            Ok(rs_termix_core::KeyChange::Remove)
        })
        .await
        .unwrap();
        let summary = synchronize(&b, repo, true, pass(), &remote).await.unwrap();
        assert!(summary.contains("1 identical record(s)"));
        synchronize(&a, repo, true, pass(), &remote).await.unwrap();
        for store in [&a, &b] {
            let hosts = store.list_hosts().await.unwrap();
            assert_eq!((hosts.len(), &hosts[0].id), (1, &first.id));
            assert_eq!(store.list_bookmarks(&hosts[0]).await.unwrap(), ["/b"]);
            assert_eq!(store.settings().await.unwrap().sidebar_width, 400);
        }
        drop((a, b));
        let _ = tokio::fs::remove_file(path_a).await;
        let _ = tokio::fs::remove_file(path_b).await;
    }
    #[tokio::test]
    async fn folder_edit_holds_a_remote_host_removal_without_publishing() {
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
                // the merge, independently of downgrade protection.
                bytes: rs_termix_sync::encrypt(&empty_workspace(), pass()).unwrap(),
            })),
            ..Default::default()
        };
        let done = sync(&store, repo, &remote).await;
        assert_eq!((done.held.len(), done.held[0].folders), (1, 1));
        assert!(!done.summary.contains("/private"));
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
