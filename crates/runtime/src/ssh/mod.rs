//! The built-in SSH engine: one pool of connections for terminals, files,
//! tunnels and Docker. Independent of any user interface. Only `http` knows
//! about HTTP.
//!
//! Use it in this order: [`Engine::route`] picks the engine for a host,
//! [`Engine::connect`] signs in (and may ask the user through [`Broker`]), and
//! the [`Lease`] opens channels. Obtain the lease before starting any timeout of
//! your own: a question can stay open for two minutes.

mod agent;
mod auth;
mod channel;
mod connect;
mod error;
mod hostkey;
pub(crate) mod http;
mod keys;
mod pool;
mod prompt;
mod retry;
mod sealed;
mod secrets;
mod socket;
#[cfg(test)]
pub(crate) mod testing;
#[cfg(test)]
mod tests;

#[cfg(test)]
pub(crate) use channel::SftpStream;
pub(crate) use channel::{
    Exec, ExecOptions, Exit, ForwardStream, RemoteForward, Shell, ShellControl, ShellRequest,
    StderrMode,
};
pub(crate) use error::{HostKeyInfo, Need, SshError};
pub(crate) use keys::{KeyState, classify, decode};
pub(crate) use pool::Lease;
pub(crate) use prompt::Field;
#[cfg(any(feature = "desktop", test))]
pub(crate) use prompt::OpensshRecord;
#[cfg(any(feature = "desktop", test))]
pub(crate) use prompt::Prompt;
pub(crate) use prompt::{
    Answer, AnswerError, AskError, Broker, PromptKind, Secret, Subject, plain,
};
pub(crate) use retry::Backoff;

/// Whether this passphrase unlocks this PEM key. None: the key is of a kind, or encrypted in
/// a way, that this engine cannot read. Slow: call it from a blocking thread.
pub(crate) fn unlocks(pem: &str, passphrase: &str) -> Option<bool> {
    use russh::keys::Error;
    if classify(pem) != KeyState::Encrypted {
        return None;
    }
    match russh::keys::decode_secret_key(pem.trim_start(), Some(passphrase)) {
        // It names the kind of the key, so it was decrypted.
        Ok(_) | Err(Error::UnknownAlgorithm(_)) => Some(true),
        // The reader has no other sign for a cipher that it lacks.
        Err(error) if error.to_string().contains("support") => None,
        Err(_) => Some(false),
    }
}

use connect::Credentials;
use error::internal;
use rs_termix_core::{Endpoint, Host, NewHost, SshPreferences, Store, StoreError};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    path::{Path, PathBuf},
    sync::{Arc, OnceLock},
    time::Duration,
};
use tokio::time::Instant;
use zeroize::Zeroizing;

/// An exact destination. Connections and secrets are never shared across two.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub(crate) struct Target {
    /// None for Quick Connect.
    pub host_id: Option<String>,
    pub address: String,
    pub port: u16,
    pub username: String,
}
impl Target {
    /// A temporary host has no ID or one that starts with "quick-".
    pub(crate) fn new(host: &Host) -> Result<Self, SshError> {
        Self::saved(&host.into())
    }
    pub(crate) fn saved(host: &Endpoint) -> Result<Self, SshError> {
        if !rs_termix_core::valid_address(&host.address)
            || !rs_termix_core::valid_username(&host.username)
            || host.port == 0
        {
            return Err(SshError::HostInvalid);
        }
        let saved = !host.id.is_empty() && !host.id.starts_with("quick-");
        Ok(Self {
            host_id: saved.then(|| host.id.clone()),
            address: host.address.clone(),
            port: host.port,
            username: host.username.clone(),
        })
    }
    /// For display: user@address:port.
    pub(crate) fn label(&self) -> String {
        if self.address.contains(':') {
            return format!("{}@[{}]:{}", self.username, self.address, self.port);
        }
        format!("{}@{}:{}", self.username, self.address, self.port)
    }
    /// The saved host, unless this is Quick Connect.
    fn endpoint(&self) -> Option<Endpoint> {
        Some(Endpoint {
            id: self.host_id.clone()?,
            address: self.address.clone(),
            port: self.port,
            username: self.username.clone(),
        })
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub(crate) enum EngineChoice {
    Builtin,
    System,
}

/// Whether this caller may ask the user. Automatic reconnects are silent.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Interaction {
    Ask(Purpose),
    Silent,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub(crate) enum Purpose {
    Terminal,
    Files,
    Tunnel,
    Docker,
    Test,
    Vpn,
    /// Show load. Sampling itself never asks.
    Stats,
}

#[derive(Clone, Copy, Default, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub(crate) enum AuthPreference {
    #[default]
    Auto,
    Key,
    Password,
    Agent,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub(crate) enum SecretKind {
    Password,
    Passphrase,
}

fn stored(auth: AuthPreference, engine: EngineChoice) -> SshPreferences {
    SshPreferences {
        auth: match auth {
            AuthPreference::Auto => "auto",
            AuthPreference::Key => "key",
            AuthPreference::Password => "password",
            AuthPreference::Agent => "agent",
        }
        .into(),
        engine: match engine {
            EngineChoice::Builtin => "builtin",
            EngineChoice::System => "system",
        }
        .into(),
    }
}
/// The table admits no other values than these.
fn preferences(value: &SshPreferences) -> (AuthPreference, EngineChoice) {
    let auth = match value.auth.as_str() {
        "key" => AuthPreference::Key,
        "password" => AuthPreference::Password,
        "agent" => AuthPreference::Agent,
        _ => AuthPreference::Auto,
    };
    let engine = match value.engine.as_str() {
        "system" => EngineChoice::System,
        _ => EngineChoice::Builtin,
    };
    (auth, engine)
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct Limits {
    /// For each address. All addresses together get twice as long.
    pub dial: Duration,
    /// From the TCP connection to the end of the key exchange.
    pub handshake: Duration,
    /// For each reply of the server during sign-in.
    pub auth_step: Duration,
    pub prompt: Duration,
    pub keepalive: Duration,
    /// Unanswered keepalives before the connection counts as lost.
    pub keepalive_max: usize,
    /// How long an unused connection stays open.
    pub idle: Duration,
    pub channel_open: Duration,
}
impl Default for Limits {
    fn default() -> Self {
        Self {
            dial: Duration::from_secs(10),
            handshake: Duration::from_secs(15),
            auth_step: Duration::from_secs(30),
            prompt: Duration::from_secs(120),
            keepalive: Duration::from_secs(15),
            keepalive_max: 2,
            idle: Duration::from_secs(60),
            channel_open: Duration::from_secs(15),
        }
    }
}

#[derive(Clone, Default)]
pub(crate) struct Options {
    /// The only key to offer.
    pub identity: Option<PathBuf>,
    /// Trust only this file. Never written, and unknown keys are refused.
    pub known_hosts: Option<PathBuf>,
    /// Overrides every host.
    pub engine: Option<EngineChoice>,
    /// None: no access to `~/.ssh` at all. Tests leave it None.
    pub home: Option<PathBuf>,
    /// Tests leave it false.
    pub agent: bool,
    /// Instead of `SSH_AUTH_SOCK` or the Windows pipe. For tests.
    pub agent_socket: Option<PathBuf>,
    pub limits: Limits,
}

// Set once by the local CLI, never from a saved profile or an HTTP request.
static CONFIGURED: OnceLock<Options> = OnceLock::new();

pub(crate) fn configure(
    identity: Option<PathBuf>,
    known_hosts: Option<PathBuf>,
    engine: Option<EngineChoice>,
) -> anyhow::Result<()> {
    let file = |path: Option<PathBuf>| {
        path.map(|path| {
            let path = std::path::absolute(path)?;
            anyhow::ensure!(path.is_file(), "SSH file does not exist");
            Ok(path)
        })
        .transpose()
    };
    CONFIGURED
        .set(Options {
            identity: file(identity)?,
            known_hosts: file(known_hosts)?,
            engine,
            ..Options::default()
        })
        .map_err(|_| anyhow::anyhow!("SSH is already configured"))
}

/// Whether this process trusts a `--known-hosts` file instead of the store.
fn file_trust() -> bool {
    CONFIGURED.get().is_some_and(|o| o.known_hosts.is_some())
}

/// Credentials entered while editing a host.
#[derive(Default)]
pub(crate) struct AuthChange {
    pub key: Option<Zeroizing<String>>,
    pub remove_key: bool,
    pub passphrase: Option<Zeroizing<String>>,
    pub password: Option<Zeroizing<String>>,
    /// False: hold the password and passphrase in memory for this run only.
    pub remember: bool,
    pub preferences: Option<(AuthPreference, EngineChoice)>,
}
pub(crate) struct SavedHost {
    pub host: Host,
    pub ssh: HostSsh,
    pub notice: Option<&'static str>,
}
/// Everything a front end shows about one host's SSH setup. No secrets.
#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct HostSsh {
    pub has_private_key: bool,
    pub saved_password: bool,
    pub saved_passphrase: bool,
    pub auth: AuthPreference,
    pub ssh_engine: EngineChoice,
    pub keyring_available: bool,
    pub host_keys: Vec<KnownKey>,
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct KnownKey {
    pub algorithm: String,
    pub fingerprint: String,
}
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct TestReport {
    pub elapsed_ms: u64,
    pub method: &'static str,
    /// Someone was using this connection already.
    pub reused: bool,
}

struct Inner {
    store: Store,
    db: PathBuf,
    options: Options,
    prompts: Broker,
    memory: secrets::Memory,
    pool: pool::Pool,
}
impl Inner {
    /// Read again for every connect, so a removed or retargeted profile is
    /// refused even while a connection to it is still open.
    async fn credentials(&self, target: &Target) -> Result<Credentials, SshError> {
        let Some(host) = target.endpoint() else {
            return Ok(Credentials {
                base: String::new(),
                edits: 0,
                markers: vec![],
                attached: false,
                preference: AuthPreference::Auto,
            });
        };
        // First, so that a later edit is at worst noticed twice.
        let edits = self.memory.edits(&host.id);
        let sealed = self.store.encrypted_identity(&host).await.map_err(|e| {
            match e.downcast_ref::<StoreError>() {
                // No such row.
                Some(StoreError::Other { code: None }) => SshError::HostChanged,
                _ => internal(e),
            }
        })?;
        let saved = self.store.ssh_preferences(&host.id).await;
        let saved = saved.map_err(internal)?;
        let mut hash = Sha256::new();
        for field in [
            sealed.as_deref().unwrap_or_default(),
            saved.auth.as_bytes(),
            saved.engine.as_bytes(),
        ] {
            hash.update((field.len() as u64).to_le_bytes());
            hash.update(field);
        }
        Ok(Credentials {
            base: format!("{:x}/{edits}", hash.finalize()),
            edits,
            markers: secrets::markers(&self.store, &host).await?,
            attached: sealed.is_some(),
            preference: preferences(&saved).0,
        })
    }
}

/// Cheap to clone. All clones share connections, questions and memory.
#[derive(Clone)]
pub(crate) struct Engine {
    inner: Arc<Inner>,
}
impl Engine {
    /// With the process options, the real home directory and the agent. Starts
    /// nothing.
    pub(crate) fn new(store: Store, db: &Path) -> Self {
        let options = Options {
            home: std::env::home_dir().filter(|p| p.is_absolute()),
            agent: true,
            ..CONFIGURED.get().cloned().unwrap_or_default()
        };
        Self::with_options(store, db, options)
    }
    pub(crate) fn with_options(store: Store, db: &Path, options: Options) -> Self {
        Self {
            inner: Arc::new(Inner {
                store,
                db: db.to_owned(),
                prompts: Broker::new(options.limits.prompt),
                options,
                memory: Default::default(),
                pool: Default::default(),
            }),
        }
    }
    pub(crate) fn store(&self) -> &Store {
        &self.inner.store
    }
    pub(crate) fn prompts(&self) -> &Broker {
        &self.inner.prompts
    }

    /// What a saved host would sign in with now. It changes with its key, its
    /// preferences and every entered, remembered or forgotten secret, so a
    /// session that is kept is compared with it before it is used again. Fails
    /// once the host is removed or retargeted. Never asks.
    pub(crate) async fn stamp(&self, target: &Target) -> Result<String, SshError> {
        Ok(self.inner.credentials(target).await?.stamp())
    }

    /// There is no automatic fallback: it would hide failures and could step
    /// around a refused host key.
    pub(crate) async fn route(&self, target: &Target) -> Result<EngineChoice, SshError> {
        if let Some(engine) = self.inner.options.engine {
            return Ok(engine);
        }
        let Some(id) = &target.host_id else {
            return Ok(EngineChoice::Builtin);
        };
        let saved = self.inner.store.ssh_preferences(id).await;
        Ok(preferences(&saved.map_err(internal)?).1)
    }

    pub(crate) async fn connect(
        &self,
        target: &Target,
        ask: Interaction,
    ) -> Result<Lease, SshError> {
        self.acquire(target, ask).await.map(|(lease, _)| lease)
    }

    /// Prove the current credentials without running anything remotely.
    pub(crate) async fn test(&self, target: &Target) -> Result<TestReport, SshError> {
        let started = Instant::now();
        self.inner.pool.retire(|c| {
            c.target == *target && c.leases.load(std::sync::atomic::Ordering::Acquire) == 0
        });
        let (lease, reused) = self
            .acquire(target, Interaction::Ask(Purpose::Test))
            .await?;
        Ok(TestReport {
            elapsed_ms: started.elapsed().as_millis().try_into().unwrap_or(u64::MAX),
            method: lease.connection.method,
            reused,
        })
    }

    async fn host(&self, id: &str) -> anyhow::Result<Host> {
        let host = self.inner.store.get_host(id).await?;
        Ok(host.ok_or(SshError::HostChanged)?)
    }

    /// Save a host with its credentials. Nothing is saved if the passphrase does
    /// not open the key.
    pub(crate) async fn save_host(
        &self,
        id: Option<&str>,
        draft: NewHost,
        change: AuthChange,
    ) -> anyhow::Result<SavedHost> {
        let inner = &self.inner;
        let id = id.filter(|id| !id.is_empty());
        for value in [&change.password, &change.passphrase].into_iter().flatten() {
            anyhow::ensure!(
                value.len() <= 1024 && !value.contains('\0'),
                "Passwords can have at most 1024 bytes."
            );
        }
        let password = change.password.filter(|p| !p.is_empty());
        let mut passphrase = change.passphrase.filter(|p| !p.is_empty());
        if let Some(value) = &passphrase {
            let key = match (&change.key, id) {
                (Some(key), _) => Some(key.clone()),
                (None, Some(id)) if !change.remove_key => self.attached(id).await?,
                _ => None,
            };
            let value = value.clone();
            // Unsupported formats stay attachable for system OpenSSH.
            let needed = tokio::task::spawn_blocking(move || match key {
                Some(key) if classify(&key) == KeyState::Encrypted => {
                    decode(&key, Some(&value)).map(|_| true)
                }
                _ => Ok(false),
            })
            .await??;
            if !needed {
                passphrase = None;
            }
        }
        let new_key = change.key.is_some() || change.remove_key;
        let changing = match id {
            Some(id) => Some(inner.memory.change(id).await),
            None => None,
        };
        let host = sealed::attach(&inner.store, id, draft, change.key, change.remove_key).await?;
        let target = Target::new(&host)?;
        if let Some((auth, engine)) = change.preferences {
            let value = stored(auth, engine);
            inner.store.set_ssh_preferences(&host.id, &value).await?;
        }
        // A new destination or a new key starts without the old secrets.
        inner.memory.retain(|t, kind| {
            t.host_id != target.host_id
                || (*t == target && !(new_key && kind == SecretKind::Passphrase))
        });
        let mut notice = None;
        let endpoint = Endpoint::from(&host);
        let mut entered = vec![];
        for (kind, value) in [
            (SecretKind::Password, password),
            (SecretKind::Passphrase, passphrase),
        ] {
            let Some(value) = value else { continue };
            if change.remember
                && secrets::save(&inner.store, &inner.db, &endpoint, kind, &value)
                    .await
                    .is_err()
            {
                log::warn!("ssh keyring write failed for host {}", host.id);
                notice = Some(match kind {
                    SecretKind::Password => {
                        "Saved. Could not save the password in the system keyring."
                    }
                    SecretKind::Passphrase => {
                        "Saved. Could not save the passphrase in the system keyring."
                    }
                });
            }
            entered.push((kind, value));
        }
        let any_entered = !entered.is_empty();
        if any_entered {
            inner.memory.enter(&target, entered);
        }
        drop(changing);
        secrets::reap(&inner.store, &inner.db).await;
        inner.pool.retire(|c| {
            c.target.host_id == target.host_id && (any_entered || new_key || c.target != target)
        });
        Ok(SavedHost {
            ssh: self.status(&host.id).await?,
            host,
            notice,
        })
    }

    /// The attached key of a saved host, if there is one.
    async fn attached(&self, id: &str) -> anyhow::Result<Option<Zeroizing<String>>> {
        let store = &self.inner.store;
        let endpoint = Endpoint::from(&self.host(id).await?);
        if store.encrypted_identity(&endpoint).await?.is_none() {
            return Ok(None);
        }
        Ok(Some(sealed::open(store, &endpoint).await?))
    }

    /// After deleting a host: close its connections, wipe its secrets from
    /// memory and clear what can be cleared from the keyring.
    pub(crate) async fn host_removed(&self, host_id: &str) {
        let inner = &self.inner;
        let own = |target: &Target| target.host_id.as_deref() == Some(host_id);
        let kinds = [SecretKind::Password, SecretKind::Passphrase];
        inner.memory.forget(host_id, &kinds);
        inner
            .pool
            .close(Duration::from_secs(1), |c| own(&c.target))
            .await;
        secrets::reap(&inner.store, &inner.db).await;
    }

    pub(crate) async fn status(&self, host_id: &str) -> anyhow::Result<HostSsh> {
        let store = &self.inner.store;
        let host = self.host(host_id).await?;
        let endpoint = Endpoint::from(&host);
        let (auth, ssh_engine) = preferences(&store.ssh_preferences(host_id).await?);
        let mut saved = [false; 2];
        for (saved, kind) in saved
            .iter_mut()
            .zip([SecretKind::Password, SecretKind::Passphrase])
        {
            *saved = store.ssh_secret(&endpoint, kind.name()).await?.is_some();
        }
        Ok(HostSsh {
            has_private_key: store.has_private_key(host_id).await?,
            saved_password: saved[0],
            saved_passphrase: saved[1],
            auth,
            ssh_engine,
            keyring_available: crate::credentials::available().await,
            host_keys: self.known_keys(&host.address, host.port).await?,
        })
    }

    fn file_trust(&self) -> bool {
        self.inner.options.known_hosts.is_some()
    }

    /// False once the stored keys that a refusal reports were removed or replaced.
    pub(crate) async fn still_refused(&self, error: &SshError) -> bool {
        let SshError::HostKeyChanged { offered, stored } = error else {
            return true;
        };
        if self.file_trust() {
            return true;
        }
        let known = self.known_keys(&offered.address, offered.port).await;
        known.map_or(true, |known| {
            known
                .iter()
                .any(|k| stored.iter().any(|s| s.fingerprint == k.fingerprint))
        })
    }

    async fn known_keys(&self, address: &str, port: u16) -> anyhow::Result<Vec<KnownKey>> {
        let stored = self.inner.store.host_keys(address, port).await?;
        Ok(stored
            .iter()
            .map(|key| {
                let info = hostkey::stored_info(address, port, key);
                KnownKey {
                    algorithm: info.algorithm,
                    fingerprint: info.fingerprint,
                }
            })
            .collect())
    }

    pub(crate) async fn set_preferences(
        &self,
        host_id: &str,
        auth: AuthPreference,
        engine: EngineChoice,
    ) -> anyhow::Result<()> {
        let value = stored(auth, engine);
        self.inner.store.set_ssh_preferences(host_id, &value).await
    }

    /// Remember a password without connecting. Fails without a keyring.
    pub(crate) async fn remember_password(
        &self,
        host_id: &str,
        password: Zeroizing<String>,
    ) -> anyhow::Result<()> {
        let inner = &self.inner;
        let host = self.host(host_id).await?;
        let kind = SecretKind::Password;
        let _changing = inner.memory.change(host_id).await;
        secrets::save(&inner.store, &inner.db, &(&host).into(), kind, &password).await?;
        let entered = vec![(kind, password)];
        inner.memory.enter(&Target::new(&host)?, entered);
        Ok(())
    }

    /// From memory and the keyring.
    pub(crate) async fn forget_secret(
        &self,
        host_id: &str,
        kind: SecretKind,
    ) -> anyhow::Result<()> {
        let inner = &self.inner;
        let host = self.host(host_id).await?;
        let _changing = inner.memory.change(host_id).await;
        inner.memory.forget(host_id, &[kind]);
        secrets::forget(&inner.store, &inner.db, &(&host).into(), kind).await?;
        inner
            .pool
            .retire(|c| c.target.host_id.as_deref() == Some(host_id));
        Ok(())
    }

    /// Only at the user's explicit request. The next connect is a first use, and
    /// every connection that relied on the old key is closed.
    /// Refused with `HostKeyFile` while a `--known-hosts` file decides.
    pub(crate) async fn forget_host_key(&self, address: &str, port: u16) -> anyhow::Result<usize> {
        if self.file_trust() {
            return Err(SshError::HostKeyFile.into());
        }
        let removed = self.inner.store.forget_host_keys(address, port).await?;
        self.inner
            .pool
            .close(Duration::from_secs(1), |c| {
                c.target.port == port && c.target.address.eq_ignore_ascii_case(address)
            })
            .await;
        Ok(removed.try_into()?)
    }

    /// Cancel questions and disconnect everything, within two seconds. The
    /// engine accepts no new connections afterwards.
    pub(crate) async fn shutdown(&self) {
        self.inner.prompts.close();
        self.inner.pool.shutdown(Duration::from_secs(2)).await;
        self.inner.memory.retain(|_, _| false);
    }
}
