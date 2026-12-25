//! Sign-in: every usable source in a fixed order, asking the user last.
use super::{
    AuthPreference, Inner, Interaction, Need, Purpose, SecretKind, SshError, Target, agent,
    connect::{Client, Credentials},
    keys::{self, KeyState},
    prompt::{Answer, FIELDS, Field, PromptKind, plain},
    sealed, secrets,
};
use russh::{
    MethodKind, MethodSet,
    client::{AuthResult, Handle, KeyboardInteractiveAuthResponse as Interactive},
    keys::{HashAlg, PrivateKey, PrivateKeyWithHashAlg, PublicKey},
};
use std::{path::Path, sync::Arc};
use tokio::time::timeout;
use zeroize::Zeroizing;

/// Servers usually hang up after six failures.
const KEY_OFFERS: usize = 5;
const ANSWERS: usize = 3;
const REQUESTS: usize = 10;
const KEY_BYTES: u64 = 65536;

/// The order is the order of attempts.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Source {
    IdentityFile,
    Attached,
    MemoryPassword,
    KeyringPassword,
    Agent,
    DefaultKeys,
    PasswordPrompt,
    Interactive,
}
use Source::*;
const ORDER: [Source; 8] = [
    IdentityFile,
    Attached,
    MemoryPassword,
    KeyringPassword,
    Agent,
    DefaultKeys,
    PasswordPrompt,
    Source::Interactive,
];

pub(super) enum Stop {
    Failed(SshError),
    /// The server hung up. Worth one more connection.
    Lost,
}
impl From<SshError> for Stop {
    fn from(error: SshError) -> Self {
        Self::Failed(error)
    }
}

enum Outcome {
    Accepted,
    /// Accepted, but the server wants another method as well.
    Partial,
    Rejected,
}
/// How one source ended.
enum Step {
    Done(&'static str),
    Partial,
    Next,
}

pub(super) struct SignIn<'a> {
    engine: &'a Inner,
    target: &'a Target,
    ask: Interaction,
    preference: AuthPreference,
    attached: bool,
    used: Vec<Source>,
    succeeded: Vec<Source>,
    methods: Vec<MethodKind>,
    needs: Vec<Need>,
    /// The most useful explanation if everything else fails.
    reason: Option<SshError>,
    /// Decoded once, kept for a redial.
    key: Option<Arc<PrivateKey>>,
    /// Typed while the server hung up.
    typed: Option<(Zeroizing<String>, bool)>,
    password_answers: usize,
    /// A saved password was rejected, so say so when asking.
    stale: bool,
    /// The one from memory, which no longer holds it.
    rejected_password: Option<Zeroizing<String>>,
    stored_answered: bool,
    offers: usize,
    /// `Some(None)`: the server accepts only SHA-1 RSA signatures.
    rsa: Option<Option<HashAlg>>,
    pub rejected: bool,
    /// What worked, for the rest of this sign-in. Shared only once it is over,
    /// because the user can change or forget secrets meanwhile.
    pub accepted: Vec<(SecretKind, Zeroizing<String>)>,
    /// Written to the keyring once signed in.
    pub remember: Vec<(SecretKind, Zeroizing<String>)>,
}

/// A saved password answers only a question for the account password, never one
/// for a code or a new password.
fn asks_for_password(label: &str) -> bool {
    let label = label.to_lowercase();
    let other = ["one-time", "one time", "onetime", "otp", "new", "retype"];
    label.contains("password") && !other.iter().any(|word| label.contains(word))
}

async fn unlock(
    pem: Zeroizing<String>,
    passphrase: Option<Zeroizing<String>>,
) -> Result<PrivateKey, SshError> {
    tokio::task::spawn_blocking(move || keys::decode(&pem, passphrase.as_ref().map(|p| p.as_str())))
        .await
        .map_err(|_| SshError::Internal)?
}

async fn read_key(path: &Path) -> Option<Zeroizing<String>> {
    use tokio::io::AsyncReadExt;
    let file = tokio::fs::File::open(path).await.ok()?;
    if !file.metadata().await.ok()?.is_file() {
        return None;
    }
    let mut bytes = Zeroizing::new(Vec::with_capacity(8192));
    file.take(KEY_BYTES + 1)
        .read_to_end(&mut bytes)
        .await
        .ok()?;
    if bytes.len() as u64 > KEY_BYTES {
        return None;
    }
    Some(Zeroizing::new(std::str::from_utf8(&bytes).ok()?.to_owned()))
}

impl<'a> SignIn<'a> {
    pub(super) fn new(
        engine: &'a Inner,
        target: &'a Target,
        ask: Interaction,
        credentials: &Credentials,
    ) -> Self {
        Self {
            engine,
            target,
            ask,
            preference: credentials.preference,
            attached: credentials.attached,
            used: vec![],
            succeeded: vec![],
            methods: vec![],
            needs: vec![],
            reason: None,
            key: None,
            typed: None,
            password_answers: 0,
            stale: false,
            rejected_password: None,
            stored_answered: false,
            offers: 0,
            rsa: None,
            rejected: false,
            accepted: vec![],
            remember: vec![],
        }
    }

    /// A new connection starts from nothing on the server's side: repeat what
    /// it had accepted, but nothing that it had rejected.
    pub(super) fn redial(&mut self) {
        self.offers = 0;
        self.rsa = None;
        self.needs.clear();
        let succeeded = std::mem::take(&mut self.succeeded);
        if succeeded.contains(&PasswordPrompt) {
            // The accepted answer is found like one from memory now.
            self.used.retain(|s| *s != MemoryPassword);
        }
        self.used
            .retain(|s| *s == PasswordPrompt || !succeeded.contains(s));
    }

    fn allowed(&self, source: Source) -> bool {
        use AuthPreference as P;
        let options = &self.engine.options;
        let preferred = match source {
            IdentityFile | Attached | DefaultKeys => {
                matches!(self.preference, P::Auto | P::Key)
            }
            MemoryPassword | KeyringPassword | PasswordPrompt => {
                matches!(self.preference, P::Auto | P::Password)
            }
            Agent => matches!(self.preference, P::Auto | P::Agent),
            Source::Interactive => self.preference != P::Key,
        };
        // An explicit key is the only key, as with system OpenSSH.
        let explicit = match source {
            Attached => options.identity.is_some(),
            Agent | DefaultKeys => {
                matches!(self.preference, P::Auto | P::Key)
                    && (options.identity.is_some() || self.attached)
            }
            _ => false,
        };
        let present = match source {
            IdentityFile => options.identity.is_some(),
            Attached => self.attached,
            Agent => options.agent,
            DefaultKeys => options.home.is_some(),
            _ => true,
        };
        preferred && !explicit && present
    }

    fn offered(&self, source: Source) -> bool {
        self.methods.contains(&match source {
            IdentityFile | Attached | Agent | DefaultKeys => MethodKind::PublicKey,
            MemoryPassword | KeyringPassword | PasswordPrompt => MethodKind::Password,
            Source::Interactive => MethodKind::KeyboardInteractive,
        })
    }

    pub(super) async fn run(&mut self, session: &mut Handle<Client>) -> Result<&'static str, Stop> {
        // Learn the methods. Some servers need nothing else.
        let user = self.target.username.clone();
        let result = self.reply(session.authenticate_none(user)).await?;
        if let Outcome::Accepted = self.absorb(session, result)? {
            return Ok("none");
        }
        self.rejected = false;
        loop {
            // From the start each time: a method can become available only after
            // another one was accepted.
            let next = ORDER
                .into_iter()
                .find(|s| !self.used.contains(s) && self.allowed(*s) && self.offered(*s));
            let Some(source) = next else {
                break;
            };
            self.used.push(source);
            let step = match source {
                IdentityFile | Attached => self.explicit_key(session, source).await?,
                MemoryPassword | KeyringPassword => self.stored_password(session, source).await?,
                Agent => self.agent(session).await?,
                DefaultKeys => self.default_keys(session).await?,
                PasswordPrompt => self.password_prompt(session).await?,
                Source::Interactive => self.interactive(session).await?,
            };
            match step {
                Step::Done(method) => return Ok(method),
                Step::Partial => self.succeeded.push(source),
                Step::Next => {}
            }
        }
        if let Some(reason) = self.reason.take() {
            return Err(reason.into());
        }
        if !self.needs.is_empty() {
            return Err(SshError::AuthNeeded(std::mem::take(&mut self.needs)).into());
        }
        Err(SshError::AuthFailed.into())
    }

    // Talking to the server

    async fn reply<T>(
        &self,
        request: impl Future<Output = Result<T, russh::Error>>,
    ) -> Result<T, Stop> {
        match timeout(self.engine.options.limits.auth_step, request).await {
            Err(_) => Err(SshError::Timeout.into()),
            Ok(Ok(value)) => Ok(value),
            Ok(Err(russh::Error::SendError | russh::Error::RecvError)) => Err(Stop::Lost),
            Ok(Err(error)) => Err(SshError::from_russh(&error).into()),
        }
    }

    fn failure(
        &mut self,
        session: &Handle<Client>,
        methods: MethodSet,
        partial: bool,
    ) -> Result<Outcome, Stop> {
        // russh reports a lost connection as a failure without methods.
        if methods.is_empty() && !partial && session.is_closed() {
            return Err(Stop::Lost);
        }
        self.methods = methods.to_vec();
        if partial {
            return Ok(Outcome::Partial);
        }
        self.rejected = true;
        Ok(Outcome::Rejected)
    }

    fn absorb(&mut self, session: &Handle<Client>, result: AuthResult) -> Result<Outcome, Stop> {
        match result {
            AuthResult::Success => Ok(Outcome::Accepted),
            AuthResult::Failure {
                remaining_methods,
                partial_success,
            } => self.failure(session, remaining_methods, partial_success),
        }
    }

    // Keys

    async fn rsa_hash(&mut self, session: &Handle<Client>) -> Result<Option<HashAlg>, Stop> {
        if let Some(known) = self.rsa {
            return Ok(known);
        }
        let hash = match self.reply(session.best_supported_rsa_hash()).await? {
            Some(hash) => hash,
            // Not announced. Every maintained server accepts it.
            None => Some(HashAlg::Sha512),
        };
        self.rsa = Some(hash);
        Ok(hash)
    }

    /// The signature hash, or nothing if this key cannot be used securely here.
    async fn hash_for(
        &mut self,
        session: &Handle<Client>,
        key: &PublicKey,
    ) -> Result<Option<Option<HashAlg>>, Stop> {
        if !key.algorithm().is_rsa() {
            return Ok(Some(None));
        }
        let hash = self.rsa_hash(session).await?;
        if hash.is_none() {
            self.reason = Some(SshError::Incompatible);
        }
        Ok(hash.map(Some))
    }

    async fn offer(
        &mut self,
        session: &mut Handle<Client>,
        key: Arc<PrivateKey>,
    ) -> Result<Outcome, Stop> {
        if self.offers >= KEY_OFFERS {
            return Ok(Outcome::Rejected);
        }
        let Some(hash) = self.hash_for(session, key.public_key()).await? else {
            return Ok(Outcome::Rejected);
        };
        self.offers += 1;
        let user = self.target.username.clone();
        let key = PrivateKeyWithHashAlg::new(key, hash);
        let result = self
            .reply(session.authenticate_publickey(user, key))
            .await?;
        self.absorb(session, result)
    }

    async fn explicit_key(
        &mut self,
        session: &mut Handle<Client>,
        source: Source,
    ) -> Result<Step, Stop> {
        let key = match self.key.clone() {
            Some(key) => key,
            None => {
                let pem = match (source, &self.engine.options.identity) {
                    (IdentityFile, Some(path)) => {
                        read_key(path).await.ok_or(SshError::KeyLocked)?
                    }
                    _ => {
                        let host = self.target.endpoint().ok_or(SshError::Internal)?;
                        sealed::open(&self.engine.store, &host).await?
                    }
                };
                match self.unlocked(pem, source == Attached).await {
                    Ok(Some(key)) => self.key.insert(Arc::new(key)).clone(),
                    Ok(None) => return Ok(Step::Next),
                    Err(SshError::KeyUnsupported) => {
                        self.reason = Some(SshError::KeyUnsupported);
                        return Ok(Step::Next);
                    }
                    Err(error) => return Err(error.into()),
                }
            }
        };
        if session.is_closed() {
            // It hung up while the user was typing the passphrase.
            self.used.retain(|s| *s != source);
            return Err(Stop::Lost);
        }
        Ok(match self.offer(session, key).await? {
            Outcome::Accepted => Step::Done("key"),
            Outcome::Partial => Step::Partial,
            Outcome::Rejected => Step::Next,
        })
    }

    /// Nothing if a silent caller would have to ask.
    async fn unlocked(
        &mut self,
        pem: Zeroizing<String>,
        attached: bool,
    ) -> Result<Option<PrivateKey>, SshError> {
        let text = pem.clone();
        let state = tokio::task::spawn_blocking(move || keys::classify(&text))
            .await
            .map_err(|_| SshError::Internal)?;
        if state != KeyState::Encrypted {
            return unlock(pem, None).await.map(Some);
        }
        let (engine, target) = (self.engine, self.target);
        let kind = SecretKind::Passphrase;
        let mut retry = false;
        if let Some(value) = self.known(kind) {
            if let Ok(key) = unlock(pem.clone(), Some(value.clone())).await {
                return Ok(Some(key));
            }
            self.refuse(kind, &value);
            retry = true;
        }
        let host = target.endpoint().filter(|_| attached);
        if let Some(host) = &host
            && let Some(value) = secrets::load(&engine.store, &engine.db, host, kind).await
        {
            if let Ok(key) = unlock(pem.clone(), Some(value.clone())).await {
                self.accept(kind, value);
                return Ok(Some(key));
            }
            retry = true;
        }
        let Interaction::Ask(purpose) = self.ask else {
            self.need(Need::Passphrase);
            return Ok(None);
        };
        let can_remember = host.is_some() && crate::credentials::available().await;
        for _ in 0..ANSWERS {
            let question = PromptKind::Passphrase {
                retry,
                can_remember,
            };
            let (value, remember) = self.secret(purpose, question).await?;
            match unlock(pem.clone(), Some(value.clone())).await {
                Ok(key) => {
                    self.accept(kind, value.clone());
                    if remember && can_remember {
                        self.remember.push((kind, value));
                    }
                    return Ok(Some(key));
                }
                Err(SshError::BadPassphrase) => retry = true,
                Err(error) => return Err(error),
            }
        }
        Err(SshError::BadPassphrase)
    }

    async fn agent(&mut self, session: &mut Handle<Client>) -> Result<Step, Stop> {
        let socket = self.engine.options.agent_socket.clone();
        let Some((mut agent, keys)) = agent::keys(socket.as_deref(), session).await else {
            return Ok(Step::Next);
        };
        for key in keys {
            if self.offers >= KEY_OFFERS || !self.methods.contains(&MethodKind::PublicKey) {
                break;
            }
            let Some(hash) = self.hash_for(session, &key).await? else {
                continue;
            };
            self.offers += 1;
            let user = self.target.username.clone();
            let limits = &self.engine.options.limits;
            let mut signer = agent::Patient::new(&mut agent, limits.prompt);
            // One reply before and one after the signature.
            let signed = timeout(
                limits.prompt + limits.auth_step * 2,
                session.authenticate_publickey_with(user, key, hash, &mut signer),
            )
            .await
            .map_err(|_| SshError::Timeout)?;
            match signed {
                Ok(result) => match self.absorb(session, result)? {
                    Outcome::Accepted => return Ok(Step::Done("agent")),
                    Outcome::Partial => return Ok(Step::Partial),
                    Outcome::Rejected => {}
                },
                Err(_) if session.is_closed() => return Err(Stop::Lost),
                // Nobody answers its question, and a late answer would be taken
                // for the next one.
                Err(_) if signer.expired => break,
                // A refused signature leaves the connection usable.
                Err(_) => {}
            }
        }
        Ok(Step::Next)
    }

    async fn default_keys(&mut self, session: &mut Handle<Client>) -> Result<Step, Stop> {
        let Some(home) = self.engine.options.home.clone() else {
            return Ok(Step::Next);
        };
        let mut encrypted = vec![];
        for name in ["id_ed25519", "id_ecdsa", "id_rsa"] {
            let Some(pem) = read_key(&home.join(".ssh").join(name)).await else {
                continue;
            };
            match keys::classify(&pem) {
                KeyState::Plain => {}
                KeyState::Encrypted => {
                    encrypted.push(pem);
                    continue;
                }
                KeyState::Unsupported => continue,
            }
            let Ok(key) = unlock(pem, None).await else {
                continue;
            };
            match self.offer(session, Arc::new(key)).await? {
                Outcome::Accepted => return Ok(Step::Done("key")),
                Outcome::Partial => return Ok(Step::Partial),
                Outcome::Rejected => {}
            }
        }
        // Do not ask about a key the user never mentioned while a password
        // could still work.
        let other = [MethodKind::Password, MethodKind::KeyboardInteractive];
        if other.iter().any(|m| self.methods.contains(m)) {
            return Ok(Step::Next);
        }
        for pem in encrypted {
            let key = match self.key.take() {
                Some(key) => key,
                None => match self.unlocked(pem, false).await {
                    Ok(Some(key)) => Arc::new(key),
                    Ok(None) => return Ok(Step::Next),
                    Err(SshError::BadPassphrase | SshError::KeyUnsupported) => continue,
                    Err(error) => return Err(error.into()),
                },
            };
            if session.is_closed() {
                self.key = Some(key);
                self.used.retain(|s| *s != DefaultKeys);
                return Err(Stop::Lost);
            }
            match self.offer(session, key).await? {
                Outcome::Accepted => return Ok(Step::Done("key")),
                Outcome::Partial => return Ok(Step::Partial),
                Outcome::Rejected => {}
            }
        }
        Ok(Step::Next)
    }

    // Secrets of this sign-in

    fn accept(&mut self, kind: SecretKind, value: Zeroizing<String>) {
        self.accepted.retain(|(k, _)| *k != kind);
        self.accepted.push((kind, value));
    }
    fn refuse(&mut self, kind: SecretKind, value: &Zeroizing<String>) {
        self.accepted.retain(|(k, v)| (*k, v) != (kind, value));
        self.engine.memory.reject(self.target, kind, value);
    }
    fn known(&self, kind: SecretKind) -> Option<Zeroizing<String>> {
        let own = self.accepted.iter().find(|(k, _)| *k == kind);
        own.map(|(_, value)| value.clone())
            .or_else(|| self.engine.memory.get(self.target, kind))
    }

    // Passwords

    async fn password(
        &mut self,
        session: &mut Handle<Client>,
        value: &str,
    ) -> Result<Outcome, Stop> {
        let user = self.target.username.clone();
        let result = self
            .reply(session.authenticate_password(user, value))
            .await?;
        self.absorb(session, result)
    }

    async fn stored_password(
        &mut self,
        session: &mut Handle<Client>,
        source: Source,
    ) -> Result<Step, Stop> {
        let Some(value) = self.stored(source).await else {
            return Ok(Step::Next);
        };
        if self.rejected_password.as_ref() == Some(&value) {
            return Ok(Step::Next);
        }
        let outcome = self.password(session, &value).await?;
        if let Outcome::Rejected = outcome {
            self.stale = true;
            if source == MemoryPassword {
                self.refuse(SecretKind::Password, &value);
            }
            self.rejected_password = Some(value);
            return Ok(Step::Next);
        }
        self.accept(SecretKind::Password, value);
        Ok(match outcome {
            Outcome::Accepted => Step::Done("password"),
            _ => Step::Partial,
        })
    }

    async fn stored(&self, source: Source) -> Option<Zeroizing<String>> {
        let (engine, kind) = (self.engine, SecretKind::Password);
        if source == MemoryPassword {
            return self.known(kind);
        }
        let host = self.target.endpoint()?;
        secrets::load(&engine.store, &engine.db, &host, kind).await
    }

    async fn password_prompt(&mut self, session: &mut Handle<Client>) -> Result<Step, Stop> {
        let Interaction::Ask(purpose) = self.ask else {
            self.need(Need::Password);
            return Ok(Step::Next);
        };
        let can_remember = self.target.host_id.is_some() && crate::credentials::available().await;
        while self.password_answers < ANSWERS || self.typed.is_some() {
            let (value, remember) = match self.typed.take() {
                Some(typed) => typed,
                None => {
                    let question = PromptKind::Password {
                        retry: self.stale || self.password_answers > 0,
                        can_remember,
                    };
                    let typed = self.secret(purpose, question).await?;
                    self.password_answers += 1;
                    if session.is_closed() {
                        self.typed = Some(typed);
                        self.used.retain(|s| *s != PasswordPrompt);
                        return Err(Stop::Lost);
                    }
                    typed
                }
            };
            let outcome = match self.password(session, &value).await {
                Err(Stop::Lost) if self.password_answers < ANSWERS => {
                    // Rejected or not, the next connection may ask again.
                    self.used.retain(|s| *s != PasswordPrompt);
                    return Err(Stop::Lost);
                }
                outcome => outcome?,
            };
            if let Outcome::Rejected = outcome {
                if !self.offered(PasswordPrompt) {
                    break;
                }
                continue;
            }
            self.accept(SecretKind::Password, value.clone());
            if remember && can_remember {
                self.remember.push((SecretKind::Password, value));
            }
            return Ok(match outcome {
                Outcome::Accepted => Step::Done("password"),
                _ => Step::Partial,
            });
        }
        Ok(Step::Next)
    }

    async fn interactive(&mut self, session: &mut Handle<Client>) -> Result<Step, Stop> {
        let mut requests = 0;
        for _ in 0..ANSWERS {
            // A password typed here is kept for reconnects, like any other.
            let mut candidate = None;
            let mut replayed = false;
            let user = self.target.username.clone();
            let mut response = self
                .reply(session.authenticate_keyboard_interactive_start(user, None))
                .await?;
            loop {
                let (name, instructions, prompts) = match response {
                    Interactive::Success => {
                        self.keep(candidate);
                        return Ok(Step::Done("keyboard-interactive"));
                    }
                    Interactive::Failure {
                        remaining_methods,
                        partial_success,
                    } => match self.failure(session, remaining_methods, partial_success)? {
                        Outcome::Partial => {
                            self.keep(candidate);
                            return Ok(Step::Partial);
                        }
                        _ => {
                            if replayed && let Some(value) = &candidate {
                                self.stale = true;
                                self.refuse(SecretKind::Password, value);
                            }
                            break;
                        }
                    },
                    Interactive::InfoRequest {
                        name,
                        instructions,
                        prompts,
                    } => (name, instructions, prompts),
                };
                requests += 1;
                if requests > REQUESTS || prompts.len() > FIELDS {
                    return Ok(Step::Next);
                }
                let only_password =
                    matches!(&prompts[..], [p] if !p.echo && asks_for_password(&p.prompt));
                let stored = match only_password {
                    true => self.unused_password().await,
                    false => None,
                };
                let answers: Vec<Zeroizing<String>> = if prompts.is_empty() {
                    vec![]
                } else if let Some(value) = stored {
                    candidate = Some(value.clone());
                    replayed = true;
                    vec![value]
                } else {
                    let Interaction::Ask(purpose) = self.ask else {
                        self.need(Need::Interactive);
                        return Ok(Step::Next);
                    };
                    let fields = prompts
                        .iter()
                        .map(|p| Field {
                            label: plain(&p.prompt),
                            echo: p.echo,
                        })
                        .collect();
                    let question = PromptKind::Interactive {
                        title: plain(&name),
                        instructions: plain(&instructions),
                        fields,
                    };
                    let answer = self
                        .engine
                        .prompts
                        .ask(self.target, purpose, question)
                        .await?;
                    let Answer::Fields { values } = answer else {
                        return Err(SshError::Internal.into());
                    };
                    if session.is_closed() {
                        // An answer belongs to its own challenge. Ask again.
                        self.used.retain(|s| *s != Source::Interactive);
                        return Err(Stop::Lost);
                    }
                    let values: Vec<_> = values.into_iter().map(|v| v.0).collect();
                    if only_password {
                        candidate = values.first().cloned();
                        replayed = false;
                    }
                    values
                };
                // russh takes plain strings and does not wipe its copies.
                let answers = answers.iter().map(|v| v.as_str().to_owned()).collect();
                response = self
                    .reply(session.authenticate_keyboard_interactive_respond(answers))
                    .await?;
            }
            if self.ask == Interaction::Silent && candidate.is_none() {
                break;
            }
            if !self.offered(Source::Interactive) {
                break;
            }
        }
        Ok(Step::Next)
    }

    fn keep(&mut self, password: Option<Zeroizing<String>>) {
        if let Some(value) = password {
            self.accept(SecretKind::Password, value);
        }
    }

    /// The saved password, unless the server has already rejected it.
    async fn unused_password(&mut self) -> Option<Zeroizing<String>> {
        if self.stored_answered || self.stale {
            return None;
        }
        self.stored_answered = true;
        match self.stored(MemoryPassword).await {
            Some(value) => Some(value),
            None => self.stored(KeyringPassword).await,
        }
    }

    // Asking

    fn need(&mut self, need: Need) {
        if !self.needs.contains(&need) {
            self.needs.push(need);
        }
    }

    async fn secret(
        &self,
        purpose: Purpose,
        kind: PromptKind,
    ) -> Result<(Zeroizing<String>, bool), SshError> {
        match self.engine.prompts.ask(self.target, purpose, kind).await? {
            Answer::Secret { value, remember } => Ok((value.0, remember)),
            _ => Err(SshError::Internal),
        }
    }
}
