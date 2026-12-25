//! OpenVPN through NetworkManager's plugin. It reads keys only from files, so they are in a
//! private folder in memory while the VPN is up. Passwords go only through the secret agent.
use super::{
    super::{BoxFuture, StageSender, TunnelEvent, TunnelInfo, nm},
    options::{PluginOptions, plugin_options},
    *,
};
use crate::network::vpn::{Session, material::PrivateFiles};
use std::{
    collections::{BTreeMap, HashMap},
    path::{Path, PathBuf},
};

const SERVICE: &str = "org.freedesktop.NetworkManager.openvpn";
/// NetworkManager ignores an answer after 120 s.
const ANSWER: Duration = Duration::from_secs(110);
const DYNAMIC: &str = "x-dynamic-challenge";
const DYNAMIC_ECHO: &str = "x-dynamic-challenge-echo";
const RESPONSE: &str = "challenge-response";
const MESSAGE: &str = "x-vpn-message:";

pub(super) async fn connect(attempt: Attempt) -> Result<Box<dyn Tunnel>, VpnError> {
    connect_on(&Desktop, attempt).await
}

/// Key files for one connection. Dropping `keep` deletes them.
struct Files {
    paths: BTreeMap<Material, PathBuf>,
    keep: Box<dyn Send>,
}
/// What this computer provides.
trait System: Sync {
    fn available(&self) -> impl Future<Output = Result<(), VpnError>> + Send;
    fn resolve(&self, remotes: &[Remote]) -> impl Future<Output = Result<(), VpnError>> + Send;
    /// Whether the installed plugin knows this key.
    fn supports(&self, key: &str) -> bool;
    fn files(&self, db: &Path, material: &Bundle) -> Result<Files, VpnError>;
    fn activate(
        &self,
        request: nm::Request,
        secrets: Box<dyn nm::Secrets>,
        ask: Asker,
        stage: &StageSender,
    ) -> impl Future<Output = Result<Box<dyn Tunnel>, VpnError>> + Send;
}
struct Desktop;
impl System for Desktop {
    async fn available(&self) -> Result<(), VpnError> {
        nm::available(SERVICE).await
    }
    async fn resolve(&self, remotes: &[Remote]) -> Result<(), VpnError> {
        resolve(remotes).await
    }
    fn supports(&self, key: &str) -> bool {
        nm::plugin_supports(SERVICE, key)
    }
    fn files(&self, db: &Path, material: &Bundle) -> Result<Files, VpnError> {
        let files = PrivateFiles::create(db, material)?;
        Ok(Files {
            paths: files.paths().clone(),
            keep: Box::new(files),
        })
    }
    async fn activate(
        &self,
        request: nm::Request,
        secrets: Box<dyn nm::Secrets>,
        ask: Asker,
        stage: &StageSender,
    ) -> Result<Box<dyn Tunnel>, VpnError> {
        let tunnel = nm::activate(request, secrets, ask, stage).await?;
        Ok(Box::new(tunnel))
    }
}

async fn connect_on(system: &impl System, attempt: Attempt) -> Result<Box<dyn Tunnel>, VpnError> {
    let ready = Ready::check(&attempt).await?;
    system.available().await?;
    attempt.stage.send_replace(Stage::Resolving);
    if let Some(remotes) = ready.names_to_resolve() {
        system.resolve(remotes).await?;
    }
    let options = |username: Option<&str>, files: &BTreeMap<Material, PathBuf>| {
        plugin_options(&ready.spec, username, files, &|key| system.supports(key))
    };
    // An old plugin shows before the user is asked for anything and before a key is written.
    let nowhere = Material::ALL.map(|kind| (kind, PathBuf::from("/"))).into();
    options(Some("-"), &nowhere)?;

    let sign_in = ready.sign_in(&attempt).await?;
    // Nothing of an abandoned attempt outlives this future: dropping `files` deletes them at
    // once, and `activate` itself keeps the stage until the connection is gone.
    let files = system.files(&attempt.login.db, &ready.material)?;
    let PluginOptions { data, ip } = options(sign_in.username.as_deref(), &files.paths)?;
    let request = nm::Request {
        service: SERVICE,
        data,
        ip,
    };
    let secrets = Box::new(Secrets::new(&ready, sign_in, attempt.ask.clone()));
    drop(ready);
    let tunnel = system
        .activate(request, secrets, attempt.ask.clone(), &attempt.stage)
        .await?;
    Ok(Box::new(WithFiles {
        tunnel,
        files: files.keep,
    }))
}

/// Answers NetworkManager's questions. No `Debug`: it carries secrets.
struct Secrets {
    /// Given away with the first request.
    known: HashMap<String, Zeroizing<String>>,
    ask: Asker,
    code: bool,
    unchecked: bool,
}
impl Secrets {
    fn new(ready: &Ready, sign_in: SignIn, ask: Asker) -> Self {
        let mut known = HashMap::new();
        if let Some(password) = sign_in.password {
            known.insert("password".into(), password);
        }
        let mut passphrase = sign_in.passphrase;
        if passphrase.is_none() && ready.material.contains(Material::Pkcs12) {
            // The plugin insists on one for every PKCS#12 file, and NetworkManager drops an
            // empty one. The client itself tries without a passphrase first.
            passphrase = Some(Zeroizing::new("-".into()));
        }
        if let Some(passphrase) = passphrase {
            known.insert("cert-pass".into(), passphrase);
        }
        Self {
            known,
            ask,
            code: ready.spec.challenge.is_some(),
            unchecked: sign_in.unchecked,
        }
    }
}
impl nm::Secrets for Secrets {
    fn answer<'a>(
        &'a mut self,
        hints: &'a [String],
    ) -> BoxFuture<'a, Result<HashMap<String, Zeroizing<String>>, VpnError>> {
        Box::pin(async move {
            let echo = hints.iter().find_map(|hint| match hint.split_once(':') {
                Some((DYNAMIC, RESPONSE)) => Some(false),
                Some((DYNAMIC_ECHO, RESPONSE)) => Some(true),
                _ => None,
            });
            let Some(echo) = echo else {
                return Ok(std::mem::take(&mut self.known));
            };
            let text = hints.iter().find_map(|hint| hint.strip_prefix(MESSAGE));
            let text = crate::ssh::plain(text.unwrap_or_default());
            // The password of this sign-in cannot be used again without another code.
            self.code = true;
            let code = code(&self.ask, &text, echo, Some(ANSWER)).await?;
            fits(&code)?;
            Ok(HashMap::from([(RESPONSE.into(), code)]))
        })
    }
    fn has_code(&self) -> bool {
        self.code
    }
    fn unchecked_passphrase(&self) -> bool {
        self.unchecked
    }
}

/// The client reads its files again when it reconnects by itself, so they stay until the end.
struct WithFiles {
    // Dropped in this order.
    tunnel: Box<dyn Tunnel>,
    files: Box<dyn Send>,
}
impl Tunnel for WithFiles {
    fn info(&self) -> TunnelInfo {
        self.tunnel.info()
    }
    fn next(&mut self) -> BoxFuture<'_, TunnelEvent> {
        self.tunnel.next()
    }
    fn traffic(&self) -> Option<(u64, u64)> {
        self.tunnel.traffic()
    }
    fn stop(self: Box<Self>, keep_session: bool) -> BoxFuture<'static, Result<(), VpnError>> {
        let Self { tunnel, files } = *self;
        Box::pin(async move {
            let stopped = tunnel.stop(keep_session).await;
            drop(files);
            stopped
        })
    }
    fn session(&self) -> Option<Session> {
        self.tunnel.session()
    }
}

#[cfg(test)]
mod tests;
