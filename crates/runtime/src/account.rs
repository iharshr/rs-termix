//! A single sync owner per runtime. Desktop and web use the same service.
//! Only explicit approval or a previously remembered opt-in starts the worker.
mod auth;
mod cli;
use crate::credentials;
mod setup;
#[cfg(test)]
mod tests;

use crate::github_sync::{self, Transport};
use anyhow::{Context, Result, bail, ensure};
use auth::{Access, Provider};
use axum::{
    Json,
    body::Bytes,
    extract::State as HttpState,
    http::StatusCode,
    response::{IntoResponse, Response},
};
use rs_termix_core::Store;
use rs_termix_sync::{Change, Decision, HeldChange, Passphrase, Profile, Settings};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    path::Path,
    sync::{Arc, Mutex as StdMutex},
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};
use tokio::sync::Mutex;
use uuid::Uuid;
use zeroize::{Zeroize, ZeroizeOnDrop, Zeroizing};

const REVIEW_SECS: u64 = 120;
const CHECK_SECS: u64 = 4;
const FETCH_SECS: u64 = 90;
const LOGIN_REQUIRED: &str = "Sign in to GitHub first.";
const EXPIRED: &str = "Sync preview expired or changed. Preview again.";
const STALE_HOLD: &str = "That change is different now. Review the held changes again.";
const KEY_ERROR: &str =
    "Could not remember this device. Unlock the OS credential store or continue without Remember.";
fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}

#[derive(Default, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields, default)]
pub struct Request {
    pub action: String,
    pub use_cli: bool,
    pub client_id: String,
    pub token: String,
    pub repo: String,
    pub passphrase: String,
    pub ticket: String,
    /// `review` of the held change that `keep-mine` or `accept-theirs` settles.
    pub hold: String,
    pub remember: bool,
    pub settings: Option<Settings>,
}

/// A change from another device that waits for `keep-mine` or `accept-theirs`.
#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Held {
    /// Identifies exactly this pair of versions, including the contents of their scripts
    /// and folders. It changes when either side changes.
    pub review: String,
    pub label: String,
    /// Deleted on the other device, or moved to a new destination.
    pub deleted: bool,
    /// Also changed or deleted here.
    pub edited: bool,
    pub local: Option<Profile>,
    pub remote: Option<Profile>,
    pub key: bool,
    pub scripts: usize,
    pub folders: usize,
    /// Saved for the host on the other device. `keep-mine` removes them.
    pub remote_scripts: usize,
    pub remote_folders: usize,
}
impl From<&HeldChange> for Held {
    fn from(held: &HeldChange) -> Self {
        let mut view = Self {
            review: held.id.clone(),
            label: held.label.clone(),
            deleted: held.change == Change::Deleted,
            edited: held.edited,
            local: held.local.clone(),
            remote: held.remote.clone(),
            key: held.key,
            scripts: held.scripts,
            folders: held.folders,
            remote_scripts: held.remote_data.scripts.len(),
            remote_folders: held.remote_data.folders.len(),
        };
        // Commands and paths only enter the digest, never the status.
        let (mine, theirs) = (&held.local_data, &held.remote_data);
        let content = Zeroizing::new(
            serde_json::to_vec(&(
                &view,
                (&mine.scripts, &mine.folders),
                (&theirs.scripts, &theirs.folders),
            ))
            .unwrap_or_default(),
        );
        view.review = format!("{:x}", Sha256::digest(&*content));
        view
    }
}

#[derive(Clone, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Status {
    pub configured: bool,
    pub managed: bool,
    pub oauth: bool,
    pub cli_available: bool,
    pub needs_setup: bool,
    pub login: String,
    pub code: String,
    pub repo: String,
    pub detail: String,
    pub automatic: bool,
    pub remembered: bool,
    pub busy: bool,
    pub ticket: String,
    pub generation: u64,
    pub last_sync: u64,
    /// Changes on hold after the last sync. Everything else is in sync.
    pub held: Vec<Held>,
    pub settings: Settings,
}

#[derive(Clone, Serialize, Deserialize, Zeroize, ZeroizeOnDrop)]
#[serde(deny_unknown_fields)]
struct Vault {
    repo: String,
    passphrase: String,
}
impl Vault {
    fn secret(&self) -> Passphrase {
        Passphrase::from(self.passphrase.clone())
    }
    fn validate(&self) -> Result<()> {
        ensure!(
            github_sync::repository(&self.repo)? == self.repo,
            "Invalid config repository"
        );
        ensure!(
            !self.passphrase.trim().is_empty()
                && self.passphrase.chars().count() >= 12
                && self.passphrase.len() <= 4096,
            "Use a sync passphrase of at least 12 characters, up to 4096 bytes."
        );
        Ok(())
    }
}
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Saved {
    access: Access,
    vault: Vault,
}
struct Pending {
    created: Instant,
    ticket: String,
    vault: Vault,
    plan: github_sync::Plan,
}
#[derive(Default)]
struct Session {
    access: Option<Access>,
    vault: Option<Vault>,
    review: Option<Pending>,
    marker: Option<String>,
    epoch: u64,
    last_tick: Option<i64>,
    last_attempt: Option<Instant>,
    failed: bool,
    held: Vec<HeldChange>,
    /// Encrypted base and remote file of the last sync while a hold keeps them apart.
    settled: Option<(Vec<u8>, Vec<u8>)>,
}
struct Inner {
    store: Store,
    db: std::path::PathBuf,
    provider: Provider,
    client_id: String,
    status: StdMutex<Status>,
    session: Mutex<Session>,
}
#[derive(Clone)]
pub struct Manager {
    pub enabled: bool,
    inner: Arc<Inner>,
}
pub(super) async fn handle(HttpState(app): HttpState<crate::App>, body: Bytes) -> Response {
    if !app.account.enabled {
        return crate::error(
            StatusCode::FORBIDDEN,
            "Start with --enable-sync to use Account & Sync.",
        );
    }
    let Ok(req) = serde_json::from_slice::<Request>(&body) else {
        return crate::error(StatusCode::BAD_REQUEST, "Invalid sync request");
    };
    match app.account.request(req).await {
        Ok(status) => Json(status).into_response(),
        Err(e) => crate::error(StatusCode::BAD_REQUEST, e.to_string()),
    }
}
impl Manager {
    pub fn new(store: Store, db: &Path, enabled: bool) -> Self {
        let id = std::env::var("RS_TERMIX_GITHUB_CLIENT_ID")
            .ok()
            .or_else(|| option_env!("RS_TERMIX_GITHUB_CLIENT_ID").map(str::to_owned))
            .unwrap_or_else(|| auth::CLIENT_ID.to_owned());
        Self::start(
            store,
            db,
            enabled,
            Provider::default(),
            id.trim().to_owned(),
        )
    }
    fn start(
        store: Store,
        db: &Path,
        enabled: bool,
        provider: Provider,
        client_id: String,
    ) -> Self {
        let status = Status {
            configured: !client_id.is_empty(),
            managed: client_id == auth::CLIENT_ID,
            cli_available: enabled && client_id == auth::CLIENT_ID && cli::available(),
            busy: enabled,
            ..Default::default()
        };
        let inner = Arc::new(Inner {
            store,
            db: db.to_owned(),
            provider,
            client_id,
            status: StdMutex::new(status),
            session: Mutex::default(),
        });
        if enabled {
            let task = inner.clone();
            tokio::spawn(async move {
                let mut session = task.session.lock().await;
                let result = task.restore(&mut session).await;
                let mut view = task.view();
                view.busy = false;
                if let Err(e) = result {
                    view.detail = e.to_string();
                }
            });
        }
        Self { enabled, inner }
    }
    pub async fn request(&self, req: Request) -> Result<Status> {
        ensure!(self.enabled, "Account & Sync is disabled");
        let inner = &self.inner;
        match req.action.as_str() {
            "status" => {}
            "settings" => {
                inner
                    .store
                    .save_settings(
                        req.settings
                            .as_ref()
                            .context("Missing workspace settings")?,
                    )
                    .await?
            }
            _ => {
                ensure!(
                    !inner.view().busy,
                    "Wait for the saved account to finish loading."
                );
                // A browser disconnect cannot interrupt publication between the
                // conditional write and the local transaction.
                let task = inner.clone();
                tokio::spawn(async move {
                    let mut session = task.session.lock().await;
                    let result = task.perform(&mut session, req).await;
                    if let Err(ref e) = result {
                        task.view().detail = e.to_string();
                    }
                    result
                })
                .await
                .context("Account operation interrupted")??;
            }
        }
        let settings = inner.store.settings().await?;
        let mut out = inner.view().clone();
        out.busy |= inner.session.try_lock().is_err();
        out.settings = settings;
        Ok(out)
    }
}

impl Inner {
    fn view(&self) -> std::sync::MutexGuard<'_, Status> {
        self.status.lock().unwrap_or_else(|e| e.into_inner())
    }
    fn key(&self, id: &str) -> Result<String> {
        let path = self
            .db
            .canonicalize()
            .context("Cannot locate this database for device credentials")?;
        let mut h = Sha256::new();
        h.update(path.as_os_str().as_encoded_bytes());
        h.update(id.as_bytes());
        Ok(format!("{:x}", h.finalize()))
    }
    async fn save_credentials(&self, id: &str, access: &Access, vault: &Vault) -> Result<()> {
        let value = Zeroizing::new(
            serde_json::to_string(&Saved {
                access: access.clone(),
                vault: vault.clone(),
            })
            .context(KEY_ERROR)?,
        );
        credentials::set(&self.key(id)?, &value)
            .await
            .context(KEY_ERROR)
    }
    async fn restore(self: &Arc<Self>, s: &mut Session) -> Result<()> {
        let Some(id) = self.store.remembered_device().await? else {
            return Ok(());
        };
        s.marker = Some(id.clone());
        self.view().remembered = true;
        let secret=credentials::get(&self.key(&id)?).await.context("Saved login unavailable. Unlock the credential store and restart or forget this device.")?;
        let Saved { access, vault } = serde_json::from_str(&secret)
            .context("Cannot read saved device login. Forget this device and sign in again.")?;
        vault.validate()?;
        if access.oauth() {
            ensure!(
                access.user_id > 0
                    && access.repo_id.is_some_and(|id| id > 0)
                    && vault.repo == access.personal_repo()?,
                "This saved OAuth device has no matching sync repository. Forget it and sign in again."
            );
        }
        {
            let mut v = self.view();
            v.login = access.login.clone();
            v.managed = access.managed();
            v.oauth = access.oauth();
            v.repo = vault.repo.clone();
            v.automatic = true;
        }
        s.access = Some(access);
        s.vault = Some(vault);
        self.worker(s);
        self.attempt(s).await
    }
    async fn forget(&self, s: &mut Session, logout: bool) -> Result<()> {
        s.epoch = s.epoch.wrapping_add(1);
        s.vault = None;
        s.review = None;
        s.last_tick = None;
        s.last_attempt = None;
        s.failed = false;
        s.held.clear();
        s.settled = None;
        if logout {
            s.access = None
        }
        {
            let mut v = self.view();
            v.held.clear();
            v.automatic = false;
            v.needs_setup = false;
            v.ticket.clear();
            v.code.clear();
            if logout {
                v.login.clear();
                v.managed = self.client_id == auth::CLIENT_ID;
                v.oauth = false;
                v.repo.clear();
                v.last_sync = 0;
            }
            v.detail = if logout {
                "Signed out on this device."
            } else {
                "Automatic sync paused. Preview to enable again."
            }
            .into();
        }
        if let Some(id) = s.marker.take() {
            if let Err(e) = self.store.set_remembered_device(Some(&id), None).await {
                s.marker = Some(id);
                return Err(e);
            }
            self.view().remembered = false;
            credentials::delete(&self.key(&id)?).await.context(
                "Sync stopped. Remove the remaining rs-termix entry in your OS credential store.",
            )?;
        }
        Ok(())
    }
    async fn github(&self, s: &mut Session) -> Result<github_sync::Github> {
        let access = s.access.as_mut().context(LOGIN_REQUIRED)?;
        if let Some(updated) = self.provider.renew(access).await? {
            *access = updated;
            if let (Some(id), Some(vault)) = (&s.marker, &s.vault) {
                self.save_credentials(id, access, vault).await?;
            }
        }
        self.provider.github(access)
    }
    async fn perform(self: &Arc<Self>, s: &mut Session, req: Request) -> Result<()> {
        match req.action.as_str() {
            "pause" | "logout" => self.forget(s, req.action == "logout").await?,
            "login" | "login-oauth" | "token" => {
                ensure!(
                    s.access.is_none() && s.marker.is_none(),
                    "Sign out or forget the previous device login first."
                );
                let oauth = req.action == "login-oauth";
                ensure!(
                    !oauth
                        || (self.client_id == auth::CLIENT_ID
                            && req.client_id.is_empty()
                            && req.token.is_empty()
                            && !req.use_cli
                            && req.repo.is_empty()),
                    "Use the built-in OAuth sign-in without custom credentials or a target repository."
                );
                s.epoch = s.epoch.wrapping_add(1);
                {
                    let mut v = self.view();
                    v.code.clear();
                    v.oauth = false;
                }
                if req.action != "token" {
                    let id = if oauth {
                        auth::OAUTH_CLIENT_ID
                    } else if self.client_id.is_empty() {
                        req.client_id.trim()
                    } else {
                        &self.client_id
                    };
                    ensure!(
                        oauth || id != auth::OAUTH_CLIENT_ID,
                        "Choose the explicit OAuth option to request repository access."
                    );
                    let device = self.provider.start(id).await?;
                    {
                        let mut v = self.view();
                        v.oauth = oauth;
                        v.code = device.code.clone();
                        v.detail = "Complete authorization on github.com using this code.".into();
                    }
                    self.watch_device(s.epoch, device);
                } else {
                    let auth = self.provider.personal(req.token).await?;
                    self.signed_in(s, auth);
                }
            }
            "setup" | "check-install" => {
                ensure!(
                    s.vault.is_none() && s.review.is_none() && self.view().needs_setup,
                    "No pending repository setup."
                );
                ensure!(
                    !self.view().oauth || (req.action == "setup" && !req.use_cli),
                    "OAuth setup uses only the GitHub API."
                );
                if req.action == "check-install" {
                    self.check_install(s).await?;
                } else {
                    // A GitHub device grant never implies consent to use a
                    // second credential source on the runtime machine.
                    let use_cli = req.use_cli && self.view().cli_available;
                    self.setup_repository(s, use_cli).await?;
                }
            }
            "preview" => {
                ensure!(s.vault.is_none(), "Pause sync before changing the vault.");
                s.review = None;
                self.view().ticket.clear();
                let vault = Vault {
                    repo: github_sync::repository(req.repo.trim())?,
                    passphrase: req.passphrase,
                };
                vault.validate()?;
                let github = self.github(s).await?;
                let plan =
                    github_sync::prepare(&self.store, &vault.repo, vault.secret(), &github, true)
                        .await?;
                let ticket = Uuid::new_v4().simple().to_string();
                {
                    let mut v = self.view();
                    v.repo = vault.repo.clone();
                    v.needs_setup = false;
                    v.ticket = ticket.clone();
                    v.detail = format!(
                        "Preview for {}. {} No changes written. Review expires in two minutes.",
                        vault.repo, plan.summary
                    );
                }
                s.review = Some(Pending {
                    created: Instant::now(),
                    ticket: ticket.clone(),
                    vault,
                    plan,
                });
                let weak = Arc::downgrade(self);
                tokio::spawn(async move {
                    tokio::time::sleep(Duration::from_secs(REVIEW_SECS)).await;
                    let Some(inner) = weak.upgrade() else { return };
                    let mut session = inner.session.lock().await;
                    if session.review.as_ref().is_some_and(|r| r.ticket == ticket) {
                        session.review = None;
                        let mut v = inner.view();
                        v.ticket.clear();
                        v.detail = EXPIRED.into();
                    }
                });
            }
            "enable" => {
                self.view().ticket.clear();
                let Pending {
                    created,
                    ticket,
                    vault,
                    plan,
                } = s.review.take().context(EXPIRED)?;
                ensure!(
                    ticket == req.ticket && created.elapsed() < Duration::from_secs(REVIEW_SECS),
                    EXPIRED
                );
                let github = self.github(s).await?;
                let id = Uuid::new_v4().to_string();
                let tick = self.store.sync_tick().await?;
                if req.remember {
                    self.save_credentials(&id, s.access.as_ref().context(LOGIN_REQUIRED)?, &vault)
                        .await?;
                }
                let result =
                    github_sync::commit(&self.store, &vault.repo, vault.secret(), &github, plan)
                        .await;
                if req.remember {
                    if result.is_err() {
                        let _ = credentials::delete(&self.key(&id)?).await;
                    } else if self
                        .store
                        .set_remembered_device(None, Some(&id))
                        .await
                        .is_err()
                    {
                        let _ = credentials::delete(&self.key(&id)?).await;
                        bail!(
                            "Workspace synced once. Could not save the device marker. Preview again to resume."
                        )
                    } else {
                        s.marker = Some(id);
                    }
                }
                let done = result?;
                s.vault = Some(vault);
                self.committed(s, tick, done);
                self.worker(s);
            }
            "sync" => {
                ensure!(s.vault.is_some(), "Enable sync first.");
                self.attempt(s).await?;
            }
            "keep-mine" | "accept-theirs" => {
                let decision = if req.action == "keep-mine" {
                    Decision::KeepMine
                } else {
                    Decision::AcceptTheirs
                };
                self.settle(s, &req.hold, decision).await?;
            }
            _ => bail!("Unknown account action"),
        }
        Ok(())
    }
    fn signed_in(&self, s: &mut Session, access: Access) {
        let mut v = self.view();
        v.code.clear();
        v.managed = access.managed();
        v.oauth = access.oauth();
        v.login = access.login.clone();
        v.repo = format!("{}/rs-termix-config", v.login);
        v.detail =
            "Signed in. Choose a dedicated private repository and enter your sync passphrase."
                .into();
        s.access = Some(access);
    }
    fn watch_device(self: &Arc<Self>, epoch: u64, mut device: auth::Device) {
        let weak = Arc::downgrade(self);
        tokio::spawn(async move {
            loop {
                let remaining = device.deadline.saturating_duration_since(Instant::now());
                tokio::time::sleep(remaining.min(Duration::from_secs(device.interval))).await;
                let Some(inner) = weak.upgrade() else { return };
                if inner.session.lock().await.epoch != epoch {
                    return;
                }
                let outcome = inner.provider.poll(&mut device).await;
                let mut s = inner.session.lock().await;
                if s.epoch != epoch {
                    return;
                }
                match outcome {
                    Ok(auth::Poll::Waiting) => continue,
                    Ok(auth::Poll::Authorized(access)) => {
                        let managed = access.managed();
                        inner.signed_in(&mut s, access);
                        if managed && let Err(error) = inner.setup_repository(&mut s, false).await {
                            inner.view().detail = error.to_string();
                        }
                    }
                    Err(error) => {
                        let mut v = inner.view();
                        v.code.clear();
                        v.oauth = false;
                        v.detail = error.to_string();
                    }
                }
                return;
            }
        });
    }
    /// Settle one held change exactly as the user saw it in [`Status::held`].
    async fn settle(&self, s: &mut Session, review: &str, decision: Decision) -> Result<()> {
        ensure!(s.vault.is_some(), "Enable sync first.");
        let held = s.held.iter().find(|h| Held::from(*h).review == review);
        let held = held.cloned().context(STALE_HOLD)?;
        let github = self.github(s).await?;
        let vault = s.vault.as_ref().context("Enable sync first.")?;
        let tick = self.store.sync_tick().await?;
        let result = github_sync::resolve(
            &self.store,
            &vault.repo,
            vault.secret(),
            &github,
            &held,
            decision,
        )
        .await;
        match result {
            Ok(done) => {
                self.committed(s, tick, done);
                Ok(())
            }
            Err(e) if e.downcast_ref() == Some(&rs_termix_sync::Error::StaleDecision) => {
                // Refresh the list, so the user can decide about the current versions.
                self.attempt(s).await?;
                bail!(STALE_HOLD)
            }
            Err(e) => Err(e),
        }
    }
    fn committed(&self, s: &mut Session, tick: i64, done: github_sync::Committed) {
        s.settled = (!done.held.is_empty()).then_some((done.base, done.remote));
        s.held = done.held;
        self.succeeded(s, tick, done.incoming);
    }
    fn succeeded(&self, s: &mut Session, tick: i64, incoming: bool) {
        s.last_attempt = Some(Instant::now());
        s.failed = false;
        s.last_tick = Some(tick);
        let mut v = self.view();
        v.last_sync = now();
        v.automatic = true;
        v.remembered = s.marker.is_some();
        if incoming {
            v.generation = v.generation.wrapping_add(1);
            v.detail =
                "Received encrypted workspace changes. Review saved scripts before launching them."
                    .into();
        } else {
            v.detail = "Encrypted workspace is up to date.".into();
        }
        v.held = s.held.iter().map(Held::from).collect();
        if !s.held.is_empty() {
            let notice = github_sync::HoldNotice(&s.held);
            v.detail = format!("{} {notice}", v.detail);
        }
    }

    // While disabled there is no recurring task. With automatic sync enabled the
    // local check is one integer, independent of the size of the workspace.
    fn worker(self: &Arc<Self>, s: &mut Session) {
        s.epoch = s.epoch.wrapping_add(1);
        let epoch = s.epoch;
        let weak = Arc::downgrade(self);
        tokio::spawn(async move {
            loop {
                tokio::time::sleep(Duration::from_secs(CHECK_SECS)).await;
                let Some(inner) = weak.upgrade() else { return };
                let Ok(mut session) = inner.session.try_lock() else {
                    continue;
                };
                if session.epoch != epoch || session.vault.is_none() {
                    return;
                }
                if let Some(id) = session.marker.as_ref() {
                    match inner.store.remembered_device().await {
                        Ok(marker) if marker.as_ref() != Some(id) => {
                            session.marker = None;
                            inner.view().remembered = false;
                            let _ = inner.forget(&mut session, true).await;
                            inner.view().detail =
                                "Saved account changed on this device. Restart to reconnect."
                                    .into();
                            return;
                        }
                        Err(_) => {
                            inner.view().detail = "Cannot read sync preferences. Retrying.".into();
                            continue;
                        }
                        _ => {}
                    }
                }
                if session
                    .last_attempt
                    .is_some_and(|t| t.elapsed() < Duration::from_secs(FETCH_SECS))
                    && (session.failed || inner.store.sync_tick().await.ok() == session.last_tick)
                {
                    continue;
                }
                let _ = inner.attempt(&mut session).await;
            }
        });
    }
    async fn attempt(&self, s: &mut Session) -> Result<()> {
        let result = self.sync(s).await;
        if let Err(e) = &result {
            s.last_attempt = Some(Instant::now());
            s.failed = true;
            self.view().detail = format!("Sync needs attention. {e} Retrying in 90 seconds.");
        }
        result
    }
    async fn sync(&self, s: &mut Session) -> Result<()> {
        let github = self.github(s).await?;
        let vault = s.vault.as_ref().context("Enable automatic sync first.")?;
        let tick = self.store.sync_tick().await?;
        if s.last_tick == Some(tick) && !s.failed {
            // Do not run the age passphrase KDF on every idle poll. A matching
            // base is only trusted after this session has unlocked this vault.
            github.verify_private(&vault.repo).await?;
            let (_, base) = self.store.sync_state(&vault.repo).await?;
            // While a change is held the two files differ, so compare both with the
            // last sync. A key attached or removed since can change what is held.
            let keys = self.store.private_key_hosts().await?;
            let same_holds = s.held.iter().all(|h| h.key == keys.contains(&h.id));
            if let (Some(base), Some(remote)) = (base, github.read(&vault.repo).await?)
                && match &s.settled {
                    Some((b, r)) => same_holds && *b == base && *r == remote.bytes,
                    None => base == remote.bytes,
                }
                && self.store.sync_tick().await? == tick
            {
                self.succeeded(s, tick, false);
                return Ok(());
            }
        }
        let plan =
            github_sync::prepare(&self.store, &vault.repo, vault.secret(), &github, true).await?;
        let done =
            github_sync::commit(&self.store, &vault.repo, vault.secret(), &github, plan).await?;
        self.committed(s, tick, done);
        Ok(())
    }
}
