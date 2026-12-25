//! OpenVPN: import, settings and the connection on each platform. What is the same everywhere
//! is here: the checks before a connection, and every question that can be asked before it.
#[cfg(any(windows, target_os = "macos", test))]
pub(super) mod helper;
pub(crate) mod import;
#[cfg(target_os = "linux")]
mod linux;
#[allow(dead_code)] // Linux uses the settings for the plugin, the others the configuration.
pub(super) mod options;

#[cfg(target_os = "linux")]
pub(super) use options::IpOptions;

use super::{
    Asker, Attempt, Bundle, Duration, Need, Password, Stage, Tunnel, VpnBackend, VpnError,
    check_passphrase, timeout,
};
use crate::ssh::{Answer, Field, PromptKind};
use options::OptionsError;
use rs_termix_core::{
    openvpn::{OpenVpnSpec, Remote},
    valid_vpn_username,
    vpn_material::{KeyState, Material},
};
use tokio::time::Instant;
use zeroize::Zeroizing;

/// The client refuses a longer value on its management interface, which both NetworkManager's
/// plugin and our broker use.
const PARAMETER: usize = 256;
const RESOLVE: Duration = Duration::from_secs(10);

pub(super) struct OpenVpn;
impl VpnBackend for OpenVpn {
    async fn connect(&self, attempt: Attempt) -> Result<Box<dyn Tunnel>, VpnError> {
        #[cfg(target_os = "linux")]
        return linux::connect(attempt).await;
        #[cfg(any(windows, target_os = "macos"))]
        return through_broker(attempt).await;
        #[cfg(not(any(windows, target_os = "macos", target_os = "linux")))]
        {
            drop(attempt);
            Err(VpnError::missing())
        }
    }
}

/// The broker renders the configuration itself, from the same checked profile.
#[cfg(any(windows, target_os = "macos"))]
async fn through_broker(attempt: Attempt) -> Result<Box<dyn Tunnel>, VpnError> {
    use super::tunnel::{available, protocol};
    let ready = Ready::check(&attempt).await?;
    available(true)?;
    attempt.stage.send_replace(Stage::Resolving);
    if let Some(remotes) = ready.names_to_resolve() {
        resolve(remotes).await?;
    }
    let SignIn {
        username,
        password,
        passphrase,
        ..
    } = ready.sign_in(&attempt).await?;
    let request = protocol::ToBroker::OpenVpn {
        spec: ready.spec,
        material: ready.material,
        username,
        password,
        passphrase,
    };
    protocol::start(request, attempt.ask.clone(), &attempt.stage).await
}

impl From<OptionsError> for VpnError {
    fn from(error: OptionsError) -> Self {
        match error {
            OptionsError::Invalid(_) => Self::ProfileChanged,
            OptionsError::MaterialMissing(_) => Self::MaterialMissing,
            OptionsError::PluginOutdated(_) => Self::PluginOutdated,
            // Its question cannot be read. The text goes nowhere.
            OptionsError::Challenge => Self::PromptUnknown(String::new()),
            // Never `rejected`: that would accuse a good password.
            OptionsError::FilePath(_)
            | OptionsError::Username
            | OptionsError::TooLong(_)
            | OptionsError::Answer => Self::Internal,
        }
    }
}

/// A profile that passed every check that needs neither the network nor the user.
struct Ready {
    spec: OpenVpnSpec,
    /// Exactly what the profile needs.
    material: Bundle,
}
/// Everything the client may ask for before the server does. No `Debug`: it carries secrets.
struct SignIn {
    username: Option<String>,
    /// With the answer to a static challenge already in it.
    password: Option<Zeroizing<String>>,
    /// Only if there is one.
    passphrase: Option<Zeroizing<String>>,
    /// Only the client can tell whether the passphrase is right.
    #[cfg_attr(not(target_os = "linux"), allow(dead_code))] // Its client names the cause.
    unchecked: bool,
}

impl Ready {
    async fn check(attempt: &Attempt) -> Result<Self, VpnError> {
        let spec = &attempt.profile.spec;
        let spec = spec.openvpn.clone().ok_or(VpnError::Internal)?;
        spec.validate().map_err(|_| VpnError::ProfileChanged)?;
        let mut material = attempt.material.clone().unwrap_or_default();
        for kind in Material::ALL {
            if !spec.needs.iter().any(|name| name == kind.name()) {
                material.remove(kind);
            }
        }
        if material.kinds() != spec.needs {
            return Err(VpnError::MaterialMissing);
        }
        let ready = Self { spec, material };
        if let Some(passphrase) = &attempt.login.passphrase {
            ready.unlocks(passphrase).await?;
        }
        Ok(ready)
    }

    /// The server names that must have an address before the client starts. None with
    /// `remote-random-hostname`: the client looks up random names below them, and they need
    /// not exist themselves.
    fn names_to_resolve(&self) -> Option<&[Remote]> {
        let random = self.spec.options.contains_key("remote-random-hostname");
        (!random).then_some(self.spec.remotes.as_slice())
    }

    /// Whether the passphrase could be checked. A wrong one is an error.
    async fn unlocks(&self, passphrase: &Password) -> Result<bool, VpnError> {
        match check_passphrase(&self.material, passphrase).await {
            Some(false) => Err(VpnError::PassphraseWrong),
            checked => Ok(checked.is_some()),
        }
    }

    /// Asks for what is missing. A silent attempt ends here instead.
    async fn sign_in(&self, attempt: &Attempt) -> Result<SignIn, VpnError> {
        attempt.stage.send_replace(Stage::SigningIn);
        let (login, asker) = (&attempt.login, &attempt.ask);
        let mut out = SignIn {
            username: None,
            password: None,
            passphrase: None,
            unchecked: false,
        };
        if self.spec.password {
            let username = &attempt.profile.spec.username;
            out.username = Some(if username.is_empty() {
                let kind = question("Sign in", "", "Username", true);
                let valid = |name: &str| !name.is_empty() && valid_vpn_username(name);
                ask(asker, Need::Username, kind, valid).await?.to_string()
            } else {
                username.clone()
            });
            let password = match &login.password {
                Some(password) => Zeroizing::new(password.0.clone()),
                None => {
                    let kind = PromptKind::Password {
                        retry: false,
                        can_remember: true,
                    };
                    ask(asker, Need::Password, kind, single_line).await?
                }
            };
            fits(&password)?;
            out.password = Some(match &self.spec.challenge {
                None => password,
                Some(challenge) => {
                    let text = options::challenge_text(challenge);
                    let code = code(asker, &text, challenge.echo, None).await?;
                    options::static_challenge_password(challenge, &password, &code)?
                }
            });
        }
        let state = self.material.key_state();
        if matches!(state, Some(KeyState::Encrypted | KeyState::Unknown)) {
            let passphrase = match &login.passphrase {
                Some(passphrase) => passphrase.clone(),
                None => {
                    let kind = PromptKind::Passphrase {
                        retry: false,
                        can_remember: true,
                    };
                    // A PKCS#12 file may have none.
                    let valid = if state == Some(KeyState::Unknown) {
                        |text: &str| text.is_empty() || single_line(text)
                    } else {
                        single_line
                    };
                    let given = ask(asker, Need::Passphrase, kind, valid).await?;
                    Password(given.to_string())
                }
            };
            out.unchecked = !self.unlocks(&passphrase).await?;
            if !passphrase.0.is_empty() {
                fits(&passphrase.0)?;
                out.passphrase = Some(Zeroizing::new(passphrase.0.clone()));
            }
        }
        Ok(out)
    }
}

/// Fails only if no server has an address, so that one old entry does not matter.
async fn resolve(remotes: &[Remote]) -> Result<(), VpnError> {
    let lookups = remotes.iter().map(|remote| {
        let name = (remote.host.clone(), remote.port);
        Box::pin(async move {
            let mut found = tokio::net::lookup_host(name).await.map_err(drop)?;
            found.next().map(drop).ok_or(())
        })
    });
    match timeout(RESOLVE, futures_util::future::select_ok(lookups)).await {
        Ok(Ok(_)) => Ok(()),
        _ => Err(VpnError::Dns),
    }
}

fn single_line(text: &str) -> bool {
    !text.is_empty() && !text.chars().any(char::is_control)
}
fn fits(text: &str) -> Result<(), VpnError> {
    if single_line(text) && text.len() <= PARAMETER {
        return Ok(());
    }
    Err(VpnError::Internal)
}
fn question(title: &str, instructions: &str, label: &str, echo: bool) -> PromptKind {
    PromptKind::Interactive {
        title: title.into(),
        instructions: instructions.into(),
        fields: vec![Field {
            label: label.into(),
            echo,
        }],
    }
}
/// A one-time code. `text` is already safe to show. An answer that cannot be sent is asked
/// for again, within `limit` if there is one: nothing was refused.
async fn code(
    asker: &Asker,
    text: &str,
    echo: bool,
    limit: Option<Duration>,
) -> Result<Zeroizing<String>, VpnError> {
    let text = if text.is_empty() {
        "Enter your one-time code."
    } else {
        text
    };
    let kind = question("The server asks:", text, "Answer", echo);
    let Some(limit) = limit else {
        return ask(asker, Need::Code, kind, single_line).await;
    };
    let deadline = Instant::now() + limit;
    loop {
        let left = deadline.saturating_duration_since(Instant::now());
        if left.is_zero() {
            return Err(VpnError::PromptTimeout);
        }
        let answer = asker.ask_within(Need::Code, kind.clone(), left).await?;
        let answer = value(answer).ok_or(VpnError::Internal)?;
        if single_line(&answer) {
            return Ok(answer);
        }
    }
}
fn value(answer: Answer) -> Option<Zeroizing<String>> {
    match answer {
        Answer::Secret { value, .. } => Some(value.0),
        Answer::Fields { mut values } if values.len() == 1 => values.pop().map(|v| v.0),
        _ => None,
    }
}
/// Asks again for an answer that cannot be sent, such as an empty one.
async fn ask(
    asker: &Asker,
    need: Need,
    kind: PromptKind,
    valid: fn(&str) -> bool,
) -> Result<Zeroizing<String>, VpnError> {
    loop {
        let answer = asker.ask(need, kind.clone()).await?;
        let answer = value(answer).ok_or(VpnError::Internal)?;
        if valid(&answer) {
            return Ok(answer);
        }
    }
}
