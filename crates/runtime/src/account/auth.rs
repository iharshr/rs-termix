//! Separate GitHub App and OAuth device grants. Neither requires a client secret.
use super::now;
use crate::github_sync::{Github, OAuthRepo, bounded_json};
use anyhow::{Context, Result, bail, ensure};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::time::{Duration, Instant};
use zeroize::{Zeroize, ZeroizeOnDrop, Zeroizing};

// GitHub App 6362445, owned by iharshr. Device grants need only this public ID.
pub(super) const CLIENT_ID: &str = "Iv23liHDgV8FEvpQLlWn";
// Public client ID for rs-termix Automatic Sync (OAuth App 4141748).
pub(super) const OAUTH_CLIENT_ID: &str = "Ov23ctX7mffWeszSeDvZ";
pub(super) const REPO_NAME: &str = "rs-termix-config";

#[derive(Clone, Serialize, Deserialize, Zeroize, ZeroizeOnDrop)]
#[serde(deny_unknown_fields)]
pub(super) struct Access {
    pub login: String,
    pub(super) user_id: u64,
    client_id: String,
    token: String,
    refresh: String,
    expires: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) repo_id: Option<u64>,
}

#[derive(Clone, Default)]
pub(super) struct Provider {
    // Only the test binary can override the two fixed HTTPS origins.
    #[cfg(test)]
    pub origin: Option<String>,
    #[cfg(test)]
    pub test_branch: Option<String>,
}

pub(super) struct Device {
    pub code: String,
    pub deadline: Instant,
    pub interval: u64,
    client_id: String,
    device_code: Zeroizing<String>,
}
pub(super) enum Poll {
    Waiting,
    Authorized(Access),
}

fn token_ok(s: &str) -> bool {
    (1..=4096).contains(&s.len()) && s.bytes().all(|b| b.is_ascii_graphic())
}
fn client() -> Result<reqwest::Client> {
    reqwest::Client::builder()
        .user_agent(concat!("rs-termix/", env!("CARGO_PKG_VERSION")))
        .timeout(Duration::from_secs(30))
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .context("Cannot initialize GitHub client")
}
impl Provider {
    pub fn github(&self, access: &Access) -> Result<Github> {
        ensure!(token_ok(&access.token), "Missing GitHub credentials");
        Ok(Github {
            client: client()?,
            token: Zeroizing::new(access.token.clone()),
            oauth: if access.oauth() && access.user_id != 0 {
                Some(OAuthRepo {
                    name: access.personal_repo()?,
                    owner_id: access.user_id,
                    id: access.repo_id,
                })
            } else {
                None
            },
            #[cfg(test)]
            origin: self.origin.clone(),
            #[cfg(test)]
            test_branch: self.test_branch.clone(),
        })
    }
    async fn form(&self, path: &str, fields: &[(&str, &str)]) -> Result<Value> {
        let origin = "https://github.com";
        #[cfg(test)]
        let origin = self.origin.as_deref().unwrap_or(origin);
        let res = client()?
            .post(format!("{origin}/login/{path}"))
            .header("accept", "application/json")
            .form(fields)
            .send()
            .await
            .context("Could not contact GitHub sign-in")?;
        ensure!(
            res.status().is_success(),
            "GitHub declined sign-in. Check device flow and client ID."
        );
        bounded_json(res).await
    }
    pub async fn start(&self, id: &str) -> Result<Device> {
        ensure!(
            (5..=128).contains(&id.len())
                && id
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b)),
            "Provide a GitHub App client ID with device flow enabled or use a fine-grained token."
        );
        let mut fields = vec![("client_id", id)];
        if id == OAUTH_CLIENT_ID {
            fields.push(("scope", "repo"));
        }
        let info = self.form("device/code", &fields).await?;
        let code = info["user_code"].as_str().unwrap_or("");
        let device = info["device_code"].as_str().unwrap_or("");
        let ttl = info["expires_in"].as_u64().unwrap_or(0);
        let interval = info["interval"].as_u64().unwrap_or(5);
        ensure!(
            info["verification_uri"] == "https://github.com/login/device"
                && (1..=1800).contains(&ttl)
                && (1..=ttl).contains(&interval)
                && (4..=32).contains(&code.len())
                && code.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
                && token_ok(device),
            "GitHub did not start device sign-in. Check the client ID and enable device flow."
        );
        Ok(Device {
            code: code.into(),
            device_code: Zeroizing::new(device.into()),
            client_id: id.into(),
            deadline: Instant::now() + Duration::from_secs(ttl),
            interval,
        })
    }
    pub async fn poll(&self, device: &mut Device) -> Result<Poll> {
        ensure!(
            Instant::now() < device.deadline,
            "GitHub code expired. Sign in again."
        );
        let result = self
            .form(
                "oauth/access_token",
                &[
                    ("client_id", &device.client_id),
                    ("device_code", &device.device_code),
                    ("grant_type", "urn:ietf:params:oauth:grant-type:device_code"),
                ],
            )
            .await?;
        match result["error"].as_str() {
            Some("authorization_pending") => Ok(Poll::Waiting),
            Some("slow_down") => {
                device.interval = device
                    .interval
                    .saturating_add(5)
                    .max(result["interval"].as_u64().unwrap_or(0));
                Ok(Poll::Waiting)
            }
            Some("access_denied") => bail!("GitHub sign-in was declined."),
            Some("expired_token") => bail!("GitHub code expired. Sign in again."),
            Some(_) => bail!("GitHub sign-in failed. Check device access."),
            None => {
                let access = Access::from_oauth(&device.client_id, &result)?;
                Ok(Poll::Authorized(self.identify(access).await?))
            }
        }
    }
    pub async fn personal(&self, token: String) -> Result<Access> {
        self.identify(Access {
            login: String::new(),
            user_id: 0,
            client_id: String::new(),
            token,
            refresh: String::new(),
            expires: 0,
            repo_id: None,
        })
        .await
    }
    async fn identify(&self, mut access: Access) -> Result<Access> {
        let res = self
            .github(&access)?
            .request(reqwest::Method::GET, "user")
            .send()
            .await
            .context("Could not verify GitHub account")?;
        ensure!(
            res.status().is_success(),
            "GitHub rejected the login. Sign in again."
        );
        let user = bounded_json(res).await?;
        let name = user["login"].as_str().unwrap_or("");
        let id = user["id"].as_u64().unwrap_or(0);
        ensure!(
            id > 0
                && !name.is_empty()
                && name.len() <= 100
                && name
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b"-_".contains(&b)),
            "GitHub account could not be verified"
        );
        access.login = name.to_owned();
        access.user_id = id;
        Ok(access)
    }
    pub async fn renew(&self, old: &Access) -> Result<Option<Access>> {
        if old.expires == 0 || old.expires > now().saturating_add(120) {
            return Ok(None);
        }
        ensure!(
            !old.client_id.is_empty() && token_ok(&old.refresh),
            "GitHub login expired. Sign in again."
        );
        let result = self
            .form(
                "oauth/access_token",
                &[
                    ("client_id", &old.client_id),
                    ("grant_type", "refresh_token"),
                    ("refresh_token", &old.refresh),
                ],
            )
            .await?;
        let mut access = self
            .identify(Access::from_oauth(&old.client_id, &result)?)
            .await?;
        ensure!(
            access.user_id == old.user_id,
            "GitHub account changed. Sign in again."
        );
        access.repo_id = old.repo_id;
        Ok(Some(access))
    }
}
impl Access {
    pub(super) fn managed(&self) -> bool {
        self.client_id == CLIENT_ID || self.oauth()
    }
    pub(super) fn oauth(&self) -> bool {
        self.client_id == OAUTH_CLIENT_ID
    }
    pub(super) fn personal_repo(&self) -> Result<String> {
        crate::github_sync::repository(&format!("{}/{REPO_NAME}", self.login))
    }
    pub(super) fn verify_owner(&self, repo: &str, data: &Value) -> Result<u64> {
        Github::check_owner(repo, data, self.user_id)
    }

    fn from_oauth(client: &str, result: &Value) -> Result<Self> {
        if client == OAUTH_CLIENT_ID {
            ensure!(
                result["scope"].as_str().is_some_and(|s| s.trim() == "repo"),
                "GitHub did not grant the requested OAuth repo scope. Retry sign-in or choose restricted access."
            );
        }
        let token = result["access_token"].as_str().unwrap_or("");
        let refresh = result["refresh_token"].as_str().unwrap_or("");
        ensure!(
            token_ok(token) && (refresh.is_empty() || token_ok(refresh)),
            "GitHub authorization expired or was refused. Sign in again."
        );
        Ok(Self {
            client_id: client.into(),
            repo_id: None,
            token: token.into(),
            refresh: refresh.into(),
            login: String::new(),
            user_id: 0,
            expires: result["expires_in"]
                .as_u64()
                .map_or(0, |s| now().saturating_add(s)),
        })
    }
}
