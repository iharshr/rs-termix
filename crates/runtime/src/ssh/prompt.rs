//! Questions for the user. Any front end lists them and sends one answer. The
//! waiting connection owns its question, so dropping it withdraws the question.
use super::{Purpose, SshError, Target};
use serde::{Deserialize, Deserializer, Serialize};
use std::{
    sync::{Arc, Mutex, MutexGuard},
    time::Duration,
};
use tokio::{
    sync::{oneshot, watch},
    time::Instant,
};
use zeroize::Zeroizing;

const PENDING: usize = 32;
const SECRET_BYTES: usize = 1024;
/// More fields than this cannot be answered faithfully.
pub(super) const FIELDS: usize = 16;
const TEXT_CHARS: usize = 512;

#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Prompt {
    /// Random and good for one answer.
    pub id: String,
    pub host_id: Option<String>,
    pub target: String,
    pub purpose: Purpose,
    #[serde(flatten)]
    pub kind: PromptKind,
    /// Computed when listed.
    pub expires_in_ms: u64,
}

#[derive(Clone, Serialize)]
#[serde(
    tag = "kind",
    rename_all = "kebab-case",
    rename_all_fields = "camelCase"
)]
pub(crate) enum PromptKind {
    HostKey {
        algorithm: String,
        fingerprint: String,
        openssh: OpensshRecord,
    },
    Password {
        retry: bool,
        can_remember: bool,
    },
    Passphrase {
        retry: bool,
        can_remember: bool,
    },
    /// All text here was written by the server.
    Interactive {
        title: String,
        instructions: String,
        fields: Vec<Field>,
    },
}
#[derive(Clone, Serialize)]
pub(crate) struct Field {
    pub label: String,
    pub echo: bool,
}
/// What the user's own OpenSSH `known_hosts` says about a new key.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub(crate) enum OpensshRecord {
    None,
    Match,
    Conflict,
}

#[derive(Deserialize)]
#[serde(tag = "type", rename_all = "lowercase", deny_unknown_fields)]
pub(crate) enum Answer {
    Trust,
    Secret {
        value: Secret,
        #[serde(default)]
        remember: bool,
    },
    Fields {
        values: Vec<Secret>,
    },
    Cancel,
}
/// Deliberately without `Debug` and `Serialize`.
pub(crate) struct Secret(pub Zeroizing<String>);
impl<'de> Deserialize<'de> for Secret {
    fn deserialize<D: Deserializer<'de>>(input: D) -> Result<Self, D::Error> {
        String::deserialize(input).map(|value| Self(Zeroizing::new(value)))
    }
}
impl From<&str> for Secret {
    fn from(value: &str) -> Self {
        Self(Zeroizing::new(value.to_owned()))
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum AnswerError {
    /// Answered, withdrawn or expired.
    Unknown,
    WrongKind,
    Invalid,
}

struct Pending {
    prompt: Prompt,
    deadline: Instant,
    reply: oneshot::Sender<Answer>,
}
#[derive(Default)]
struct State {
    pending: Vec<Pending>,
    closed: bool,
}
struct Inner {
    state: Mutex<State>,
    generation: watch::Sender<u64>,
    timeout: Duration,
}
impl Inner {
    fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }
    fn changed(&self) {
        self.generation.send_modify(|n| *n = n.wrapping_add(1));
    }
    fn withdraw(&self, id: &str) {
        let mut state = self.state();
        let before = state.pending.len();
        state.pending.retain(|p| p.prompt.id != id);
        let removed = state.pending.len() != before;
        drop(state);
        if removed {
            self.changed();
        }
    }
}

struct PendingGuard<'a> {
    inner: &'a Inner,
    id: String,
}
impl Drop for PendingGuard<'_> {
    fn drop(&mut self) {
        self.inner.withdraw(&self.id);
    }
}

#[derive(Clone)]
pub(crate) struct Broker {
    inner: Arc<Inner>,
}
impl Broker {
    pub(super) fn new(timeout: Duration) -> Self {
        Self {
            inner: Arc::new(Inner {
                state: Default::default(),
                generation: watch::Sender::new(0),
                timeout,
            }),
        }
    }

    /// Wait for the user. Cancelling is an error, so an answer always fits `kind`.
    pub(crate) async fn ask(
        &self,
        target: &Target,
        purpose: Purpose,
        kind: PromptKind,
    ) -> Result<Answer, SshError> {
        let (reply, answer) = oneshot::channel();
        let id = uuid::Uuid::new_v4().to_string();
        {
            let mut state = self.inner.state();
            if state.closed || state.pending.len() >= PENDING {
                return Err(SshError::Cancelled);
            }
            state.pending.push(Pending {
                prompt: Prompt {
                    id: id.clone(),
                    host_id: target.host_id.clone(),
                    target: target.label(),
                    purpose,
                    kind,
                    expires_in_ms: 0,
                },
                deadline: Instant::now() + self.inner.timeout,
                reply,
            });
        }
        let _guard = PendingGuard {
            inner: &self.inner,
            id,
        };
        self.inner.changed();
        match tokio::time::timeout(self.inner.timeout, answer).await {
            Err(_) => Err(SshError::PromptTimeout),
            Ok(Err(_)) | Ok(Ok(Answer::Cancel)) => Err(SshError::Cancelled),
            Ok(Ok(answer)) => Ok(answer),
        }
    }

    /// Oldest first.
    pub(crate) fn list(&self) -> Vec<Prompt> {
        let now = Instant::now();
        self.inner
            .state()
            .pending
            .iter()
            .map(|p| Prompt {
                expires_in_ms: p
                    .deadline
                    .saturating_duration_since(now)
                    .as_millis()
                    .try_into()
                    .unwrap_or(u64::MAX),
                ..p.prompt.clone()
            })
            .collect()
    }

    /// An answer that does not fit leaves the question open.
    pub(crate) fn answer(&self, id: &str, answer: Answer) -> Result<(), AnswerError> {
        let mut state = self.inner.state();
        let index = state
            .pending
            .iter()
            .position(|p| p.prompt.id == id)
            .ok_or(AnswerError::Unknown)?;
        let valid = |secret: &Secret| secret.0.len() <= SECRET_BYTES && !secret.0.contains('\0');
        let valid = match (&state.pending[index].prompt.kind, &answer) {
            (_, Answer::Cancel) | (PromptKind::HostKey { .. }, Answer::Trust) => true,
            (
                PromptKind::Password { .. } | PromptKind::Passphrase { .. },
                Answer::Secret { value, .. },
            ) => valid(value),
            (PromptKind::Interactive { fields, .. }, Answer::Fields { values }) => {
                values.len() == fields.len() && values.iter().all(valid)
            }
            _ => return Err(AnswerError::WrongKind),
        };
        if !valid {
            return Err(AnswerError::Invalid);
        }
        let pending = state.pending.remove(index);
        drop(state);
        self.inner.changed();
        pending.reply.send(answer).map_err(|_| AnswerError::Unknown)
    }

    /// A number that changes with every new, answered or withdrawn question.
    pub(crate) fn subscribe(&self) -> watch::Receiver<u64> {
        self.inner.generation.subscribe()
    }

    /// Cancel every question and refuse new ones.
    pub(crate) fn close(&self) {
        let mut state = self.inner.state();
        state.closed = true;
        let pending = std::mem::take(&mut state.pending);
        drop(state);
        drop(pending);
        self.inner.changed();
    }
}

/// Server text for display: no control, line or bidirectional characters that
/// could disguise what is being asked.
pub(super) fn plain(text: &str) -> String {
    text.chars()
        .filter_map(|c| match c {
            '\n' | '\r' | '\t' | '\u{2028}' | '\u{2029}' => Some(' '),
            '\u{61c}' | '\u{200b}'..='\u{200f}' | '\u{202a}'..='\u{202e}' => None,
            '\u{2060}'..='\u{2069}' | '\u{feff}' => None,
            c if c.is_control() => None,
            c => Some(c),
        })
        .take(TEXT_CHARS)
        .collect::<String>()
        .trim()
        .to_owned()
}
