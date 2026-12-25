//! SSH agent transports. Any failure only means that there is no agent.
use super::SshError;
use russh::{
    AgentAuthError, Signer,
    client::Handle,
    keys::{
        HashAlg, PublicKey,
        agent::{
            AgentIdentity, AgentSessionBinding,
            client::{AgentClient, AgentStream},
        },
    },
};
use std::{path::Path, time::Duration};

/// Connecting, binding and listing. Signing can wait for a touch or a dialog
/// and is limited by the caller.
const LIMIT: Duration = Duration::from_secs(5);
/// Servers count every offer against their limit of attempts.
const OFFERS: usize = 4;

pub(super) type Agent = AgentClient<Box<dyn AgentStream + Send + Unpin>>;

/// Signs with the agent, which may ask for a touch or a confirmation. The limit
/// belongs here: russh gives a request up only if the signer fails.
pub(super) struct Patient<'a> {
    agent: &'a mut Agent,
    limit: Duration,
    /// It did not answer in time. The agent must not be used again.
    pub expired: bool,
}
impl<'a> Patient<'a> {
    pub(super) fn new(agent: &'a mut Agent, limit: Duration) -> Self {
        Self {
            agent,
            limit,
            expired: false,
        }
    }
}
impl Signer for Patient<'_> {
    type Error = AgentAuthError;

    async fn auth_sign(
        &mut self,
        key: &AgentIdentity,
        hash: Option<HashAlg>,
        data: Vec<u8>,
    ) -> Result<Vec<u8>, Self::Error> {
        let signed = self.agent.auth_sign(key, hash, data);
        match tokio::time::timeout(self.limit, signed).await {
            Ok(signed) => signed,
            Err(_) => {
                log::warn!("ssh agent: {}", SshError::Timeout.code());
                self.expired = true;
                Err(russh::keys::Error::AgentFailure.into())
            }
        }
    }
}

#[cfg(unix)]
async fn open(socket: Option<&Path>) -> Option<Agent> {
    let path = match socket {
        Some(path) => path.to_owned(),
        None => std::env::var_os("SSH_AUTH_SOCK")
            .filter(|v| !v.is_empty())?
            .into(),
    };
    Some(AgentClient::connect_uds(path).await.ok()?.dynamic())
}
#[cfg(windows)]
async fn open(socket: Option<&Path>) -> Option<Agent> {
    let pipe = socket.unwrap_or(Path::new(r"\\.\pipe\openssh-ssh-agent"));
    if let Ok(agent) = AgentClient::connect_named_pipe(pipe).await {
        return Some(agent.dynamic());
    }
    if socket.is_some() {
        return None;
    }
    Some(AgentClient::connect_pageant().await.ok()?.dynamic())
}

async fn list(
    socket: Option<&Path>,
    binding: Option<&AgentSessionBinding>,
) -> Option<(Agent, Vec<PublicKey>)> {
    let mut agent = open(socket).await?;
    if let Some(binding) = binding {
        // Lets OpenSSH agents apply destination limits. Others refuse it.
        let _ = agent.bind_session(binding, false).await;
    }
    let keys: Vec<_> = agent
        .request_identities()
        .await
        .ok()?
        .into_iter()
        .filter_map(|identity| match identity {
            AgentIdentity::PublicKey { key, .. } => Some(key),
            AgentIdentity::Certificate { .. } => None,
        })
        .take(OFFERS)
        .collect();
    (!keys.is_empty()).then_some((agent, keys))
}

/// The agent and the plain keys to offer, if there is an agent with keys.
pub(super) async fn keys<H: russh::client::Handler>(
    socket: Option<&Path>,
    session: &Handle<H>,
) -> Option<(Agent, Vec<PublicKey>)> {
    let binding = session.agent_session_binding().cloned();
    match tokio::time::timeout(LIMIT, list(socket, binding.as_ref())).await {
        Ok(found) => found,
        Err(_) => {
            log::warn!("ssh agent: {}", SshError::Timeout.code());
            None
        }
    }
}
