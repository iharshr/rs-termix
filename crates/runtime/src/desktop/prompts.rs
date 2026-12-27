//! Questions and warnings of the SSH engine. They look the same whether a
//! terminal, Files, a tunnel or Docker caused them.
use super::notice::Notice as _;
use super::{Client, MainWindow, RadioOption, SshField, rows, sessions::Review};
use crate::ssh::{
    Answer, AnswerError, Engine, HostKeyInfo, OpensshRecord, Prompt, PromptKind, Purpose, Secret,
    SecretKind, SshError, Target, TestReport,
};
use base64::{Engine as _, engine::general_purpose::STANDARD_NO_PAD};
use rs_termix_core::{Host, HostKey};
use sha2::{Digest, Sha256};
use slint::{Model, SharedString};
use std::{
    cell::{Cell, RefCell},
    time::{Duration, Instant},
};

/// A dialog can appear while the user types elsewhere. Keys are not meant for it
/// until there was a pause this long.
const SETTLE: Duration = Duration::from_millis(400);

/// So many choices fit into the dialog.
const SEEN: usize = 8;

/// A refused host key with the keys stored for the same address.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct ChangedKey {
    address: String,
    port: u16,
    offered: (String, String),
    stored: Vec<(String, String)>,
}
impl ChangedKey {
    pub(super) fn from_error(error: &SshError) -> Option<Self> {
        let SshError::HostKeyChanged { offered, stored } = error else {
            return None;
        };
        let key = |info: &HostKeyInfo| (info.algorithm.clone(), info.fingerprint.clone());
        Some(Self {
            address: offered.address.clone(),
            port: offered.port,
            offered: key(offered),
            stored: stored.iter().map(key).collect(),
        })
    }
    /// The shape that the network listing carries.
    pub(super) fn from_json(value: &serde_json::Value) -> Option<Self> {
        let key = |value: &serde_json::Value| {
            Some((
                value["algorithm"].as_str()?.to_owned(),
                value["fingerprint"].as_str()?.to_owned(),
            ))
        };
        Some(Self {
            address: value["address"].as_str()?.to_owned(),
            port: value["port"].as_u64()?.try_into().ok()?,
            offered: key(&value["offered"])?,
            stored: value["stored"]
                .as_array()?
                .iter()
                .map(key)
                .collect::<Option<_>>()?,
        })
    }
    /// The refusals have the same cause, whatever key was offered each time.
    pub(super) fn same_stored(&self, other: &Self) -> bool {
        self.address.eq_ignore_ascii_case(&other.address)
            && self.port == other.port
            && self.stored == other.stored
    }
    fn server(&self) -> String {
        if self.address.contains(':') {
            return format!("[{}]:{}", self.address, self.port);
        }
        format!("{}:{}", self.address, self.port)
    }
}

/// As `ssh-keygen -l` prints it.
fn fingerprint(key: &HostKey) -> Option<String> {
    let blob = key.public_key.split_whitespace().nth(1)?;
    let blob = STANDARD_NO_PAD.decode(blob.trim_end_matches('=')).ok()?;
    Some(format!(
        "SHA256:{}",
        STANDARD_NO_PAD.encode(Sha256::digest(blob))
    ))
}

/// Remove the keys the user was shown. False if others are stored by now.
async fn forget(engine: &Engine, key: &ChangedKey) -> anyhow::Result<bool> {
    let known = engine.store().host_keys(&key.address, key.port).await?;
    let shown = known.len() == key.stored.len()
        && known.iter().all(|k| {
            let print = fingerprint(k);
            key.stored.iter().any(|(_, p)| Some(p) == print.as_ref())
        });
    if known.is_empty() || !shown {
        return Ok(false);
    }
    engine.forget_host_key(&key.address, key.port).await?;
    Ok(true)
}

#[derive(Default)]
pub(super) struct State {
    /// When the dialog appeared, or the last key that was dropped since.
    shown: Cell<Option<Instant>>,
    changed: RefCell<Option<ChangedKey>>,
    /// Refused keys that were reported while another dialog was open.
    waiting: RefCell<Vec<ChangedKey>>,
    /// A connection to a moved host, shown once no other dialog is open.
    pub(super) review: RefCell<Option<Review>>,
    /// Dropping it cancels the running connection test.
    test: RefCell<Option<tokio::sync::oneshot::Sender<()>>>,
}
impl State {
    fn settled(&self) -> bool {
        self.shown.get().is_none_or(|at| at.elapsed() >= SETTLE)
    }
    fn appeared(&self) {
        self.shown.set(Some(Instant::now()));
    }
    /// A key was pressed over a dialog. True if it has to be dropped.
    pub(super) fn typed(&self) -> bool {
        if self.settled() {
            return false;
        }
        self.appeared();
        true
    }
}

struct View {
    kind: &'static str,
    title: String,
    detail: String,
    fingerprint: String,
    conflict: bool,
    retry: bool,
    can_remember: bool,
    fields: Vec<(String, bool)>,
    choices: Vec<String>,
}
fn view(prompt: &Prompt) -> View {
    let mut view = View {
        kind: "",
        title: String::new(),
        detail: String::new(),
        fingerprint: String::new(),
        conflict: false,
        retry: false,
        can_remember: false,
        fields: vec![],
        choices: vec![],
    };
    let vpn = prompt.purpose == Purpose::Vpn;
    match &prompt.kind {
        PromptKind::HostKey {
            algorithm,
            fingerprint,
            openssh,
        } => {
            view.kind = "host-key";
            view.title = "Trust this server?".into();
            view.detail = match openssh {
                OpensshRecord::None => "First connection to this server. Compare the fingerprint with one from the server's administrator before you trust it.",
                OpensshRecord::Match => "First connection from rs-termix. Your OpenSSH known_hosts has this same key.",
                OpensshRecord::Conflict => "WARNING: your OpenSSH known_hosts has a DIFFERENT key for this server. Someone may be intercepting the connection. Do not trust this key until the server's administrator confirms it.",
            }
            .into();
            view.fingerprint = format!("{algorithm}\n{fingerprint}");
            view.conflict = *openssh == OpensshRecord::Conflict;
        }
        PromptKind::Password {
            retry,
            can_remember,
        } => {
            view.kind = "password";
            let kind = if vpn { "VPN" } else { "SSH" };
            view.title = format!("Enter the {kind} password");
            if *retry {
                view.detail = "That password was not accepted. Try again.".into();
            }
            (view.retry, view.can_remember) = (*retry, *can_remember);
            view.fields = vec![("Password".into(), false)];
        }
        PromptKind::Passphrase {
            retry,
            can_remember,
        } => {
            view.kind = "passphrase";
            view.title = "Unlock your private key".into();
            view.detail = if *retry {
                "That passphrase does not unlock the key. Try again."
            } else {
                "The passphrase stays on this device. It is not sent to the server."
            }
            .into();
            (view.retry, view.can_remember) = (*retry, *can_remember);
            view.fields = vec![("Key passphrase".into(), false)];
        }
        PromptKind::Interactive {
            title,
            instructions,
            fields,
        } => {
            view.kind = "interactive";
            view.title = "The server asks:".into();
            view.detail = [title.as_str(), instructions]
                .into_iter()
                .filter(|text| !text.is_empty())
                .collect::<Vec<_>>()
                .join("\n");
            view.fields = fields.iter().map(|f| (f.label.clone(), f.echo)).collect();
        }
        PromptKind::Certificate {
            server,
            port,
            fingerprint,
            reason,
            changed,
            can_remember,
        } => {
            view.kind = "certificate";
            (view.conflict, view.can_remember) = (*changed, *can_remember);
            view.title = if *changed {
                "WARNING: this VPN server's certificate has changed"
            } else {
                "Trust this VPN server?"
            }
            .into();
            let advice = if *changed {
                "Someone may be intercepting the connection. Check the new fingerprint with your administrator before you trust it."
            } else {
                "Compare this fingerprint with your VPN administrator before you trust this server."
            };
            view.detail = format!("{reason} {advice}").trim().to_owned();
            let server = match port {
                Some(port) if server.contains(':') => format!("[{server}]:{port}"),
                Some(port) => format!("{server}:{port}"),
                None => server.clone(),
            };
            view.fingerprint = format!("{server}\n{fingerprint}");
        }
        PromptKind::Choice {
            title,
            choices,
            can_remember,
        } => {
            view.kind = "choice";
            view.title = "The server asks:".into();
            view.detail = title.clone();
            view.can_remember = *can_remember;
            view.choices.clone_from(choices);
        }
    }
    view
}

/// The user closed the question or did not answer it. Nothing was started then.
pub(super) fn declined(error: &SshError) -> bool {
    matches!(error, SshError::Cancelled | SshError::PromptTimeout)
}

fn purpose(purpose: Purpose) -> &'static str {
    match purpose {
        Purpose::Terminal => "Terminal",
        Purpose::Files => "Files",
        Purpose::Tunnel => "Tunnel",
        Purpose::Docker => "Docker",
        Purpose::Test => "Connection test",
        Purpose::Vpn => "VPN",
        Purpose::Stats => "Server load",
    }
}

fn method(method: &str) -> &str {
    match method {
        "none" => "without credentials",
        "key" => "with a private key",
        "password" => "with a password",
        "agent" => "with the SSH agent",
        "keyboard-interactive" => "with the server's questions",
        other => other,
    }
}

fn test_passed(report: &TestReport) -> String {
    let method = method(report.method);
    if report.reused {
        return format!("Connection works. It is already open, signed in {method}.");
    }
    format!(
        "Connection works. Signed in {method} in {} ms.",
        report.elapsed_ms
    )
}

impl Client {
    /// Show each question as it arrives, for as long as the window exists.
    pub(super) fn watch_prompts(&self) {
        if let Some(ui) = self.ui.upgrade() {
            let client = self.clone();
            ui.on_dialog_key(move || {
                let dropped = client.ssh_state.typed();
                if let Some(ui) = client.ui.upgrade()
                    && !ui.get_ssh_prompt_id().is_empty()
                {
                    ui.set_ssh_prompt_notice(
                        if dropped {
                            "Keys typed as this appeared were ignored. Pause, then type."
                        } else {
                            ""
                        }
                        .into(),
                    );
                }
                dropped
            });
        }
        let client = self.clone();
        let mut changed = self.ssh.prompts().subscribe();
        slint::spawn_local(async move {
            loop {
                let Some(ui) = client.ui.upgrade() else {
                    break;
                };
                client.next_dialog(&ui);
                drop(ui);
                if changed.changed().await.is_err() {
                    break;
                }
            }
        })
        .expect("Slint UI thread");
    }

    /// Only one dialog is open at a time, so that none takes the keys or hides
    /// the warning of another. The oldest question comes first, and what was
    /// typed stays until that question is gone.
    pub(super) fn next_dialog(&self, ui: &MainWindow) {
        let prompts = self.ssh.prompts().list();
        self.question_waits(ui, &prompts);
        ui.set_ssh_prompt_count(prompts.len() as i32);
        if !ui.get_ssh_changed_server().is_empty() || !ui.get_connect_review_to().is_empty() {
            return;
        }
        let current = ui.get_ssh_prompt_id();
        let Some(prompt) = prompts.first() else {
            if !current.is_empty() {
                self.clear_prompt(ui);
            }
            let refused = {
                let mut waiting = self.ssh_state.waiting.borrow_mut();
                (!waiting.is_empty()).then(|| waiting.remove(0))
            };
            if let Some(key) = refused {
                self.show_changed_key(ui, key);
            } else if let Some(review) = &*self.ssh_state.review.borrow() {
                ui.set_connect_review_name(review.host.name.as_str().into());
                ui.set_connect_review_from(review.from.as_str().into());
                ui.set_connect_review_to(super::destinations::label(&review.host).into());
                self.ssh_state.appeared();
            } else if !current.is_empty() {
                self.refocus(ui);
            }
            return;
        };
        if current == prompt.id.as_str() {
            return;
        }
        self.clear_prompt(ui);
        let view = view(prompt);
        ui.set_ssh_prompt_kind(view.kind.into());
        ui.set_ssh_prompt_target(
            format!("{}  ·  {}", purpose(prompt.purpose), prompt.target).into(),
        );
        ui.set_ssh_prompt_title(view.title.into());
        ui.set_ssh_prompt_detail(view.detail.into());
        ui.set_ssh_prompt_fingerprint(view.fingerprint.into());
        ui.set_ssh_prompt_conflict(view.conflict);
        ui.set_ssh_prompt_retry(view.retry);
        ui.set_ssh_prompt_can_remember(view.can_remember);
        ui.set_ssh_prompt_fields(rows(
            view.fields
                .into_iter()
                .map(|(label, echo)| SshField {
                    label: label.into(),
                    echo,
                    value: SharedString::new(),
                })
                .collect(),
        ));
        let few = view.choices.len() <= SEEN;
        let (seen, listed) = if few {
            (view.choices, vec![])
        } else {
            (vec![], view.choices)
        };
        let option = |label: String| RadioOption {
            label: label.into(),
            ..Default::default()
        };
        ui.set_ssh_prompt_choices(rows(seen.into_iter().map(option).collect()));
        ui.set_ssh_prompt_options(rows(listed.into_iter().map(Into::into).collect()));
        ui.set_ssh_prompt_choice(0);
        ui.set_ssh_prompt_id(prompt.id.as_str().into());
        self.ssh_state.appeared();
    }

    pub(super) fn dialog_open(&self, ui: &MainWindow) -> bool {
        !ui.get_ssh_prompt_id().is_empty()
            || !ui.get_ssh_changed_server().is_empty()
            || !ui.get_connect_review_to().is_empty()
            || super::term::asking(ui)
            // The questions that lie inside a page.
            || ui.get_pane_asks()
    }

    /// A closed dialog leaves nothing focused. Let the user type on.
    pub(super) fn refocus(&self, ui: &MainWindow) {
        if ui.invoke_page_shown("terminal".into())
            && !ui.get_editor_open()
            && !ui.invoke_dialog_shown()
        {
            ui.invoke_focus_terminal(ui.get_terminal_index());
        }
    }

    fn clear_prompt(&self, ui: &MainWindow) {
        let fields = ui.get_ssh_prompt_fields();
        for (index, mut field) in fields.iter().enumerate() {
            field.value = SharedString::new();
            fields.set_row_data(index, field);
        }
        ui.set_ssh_prompt_fields(rows(vec![]));
        ui.set_ssh_prompt_choices(rows(vec![]));
        ui.set_ssh_prompt_options(rows(vec![]));
        ui.set_ssh_prompt_id("".into());
        ui.set_ssh_prompt_kind("".into());
        ui.set_ssh_prompt_notice("".into());
        ui.set_ssh_prompt_remember(false);
    }

    /// The typed answer, or None with a hint if something is missing.
    fn typed_answer(&self, ui: &MainWindow) -> Option<Answer> {
        let mut values: Vec<Secret> = ui
            .get_ssh_prompt_fields()
            .iter()
            .map(|field| field.value.as_str().into())
            .collect();
        match ui.get_ssh_prompt_kind().as_str() {
            "password" | "passphrase" => {
                let value = values.pop()?;
                if value.0.is_empty() {
                    return None;
                }
                Some(Answer::Secret {
                    value,
                    remember: ui.get_ssh_prompt_can_remember() && ui.get_ssh_prompt_remember(),
                })
            }
            "interactive" => Some(Answer::Fields { values }),
            _ => None,
        }
    }

    pub(super) fn ssh_action(&self, ui: &MainWindow, action: &str, arg: &str) {
        match action {
            "ssh-trust" | "ssh-trust-once" | "ssh-choice" | "ssh-answer" | "ssh-cancel" => {
                // The dialog may have moved on to the next question.
                if arg.is_empty() || ui.get_ssh_prompt_id() != arg {
                    return;
                }
                let answer = match action {
                    "ssh-cancel" => Some(Answer::Cancel),
                    _ if !self.ssh_state.settled() => return,
                    "ssh-trust" => Some(Answer::Trust),
                    "ssh-trust-once" => Some(Answer::TrustOnce),
                    "ssh-choice" => usize::try_from(ui.get_ssh_prompt_choice())
                        .ok()
                        .map(|index| Answer::Choice {
                            index,
                            remember: ui.get_ssh_prompt_can_remember()
                                && ui.get_ssh_prompt_remember(),
                        }),
                    _ => self.typed_answer(ui),
                };
                let Some(answer) = answer else {
                    return;
                };
                match self.ssh.prompts().answer(arg, answer) {
                    Ok(()) => {}
                    Err(AnswerError::Unknown) => {
                        ui.say("The question was already answered or has expired.".into());
                    }
                    Err(AnswerError::WrongKind | AnswerError::Invalid) => {
                        ui.set_ssh_prompt_notice("Use at most 1024 bytes for each answer.".into());
                    }
                }
                self.next_dialog(ui);
            }
            "ssh-forget-key" => {
                ui.set_ssh_changed_confirm(true);
                // A double click must not answer the second step either way.
                self.ssh_state.appeared();
            }
            "ssh-changed-close" => self.close_changed_key(ui),
            "ssh-keep-key" | "ssh-forget-key-confirm" if !self.ssh_state.settled() => {}
            "ssh-keep-key" => self.close_changed_key(ui),
            "ssh-forget-key-confirm" => self.forget_changed_key(ui),
            "ssh-test" => self.test_connection(ui),
            "ssh-forget-password" => self.forget_secret(ui, arg, SecretKind::Password),
            "ssh-forget-passphrase" => self.forget_secret(ui, arg, SecretKind::Passphrase),
            _ => {}
        }
    }

    /// Raise the warning if `error` is a changed host key.
    pub(super) fn ssh_failed(&self, ui: &MainWindow, error: &SshError) {
        if let Some(key) = ChangedKey::from_error(error) {
            self.show_changed_key(ui, key);
        }
    }

    pub(super) fn show_changed_key(&self, ui: &MainWindow, key: ChangedKey) {
        // Do not swap the keys under a decision that is being made.
        if !ui.get_ssh_changed_server().is_empty() {
            return;
        }
        if self.dialog_open(ui) {
            let mut waiting = self.ssh_state.waiting.borrow_mut();
            if !waiting.contains(&key) {
                waiting.push(key);
            }
            return;
        }
        let line = |(algorithm, print): &(String, String)| format!("{algorithm}\n{print}");
        ui.set_ssh_changed_confirm(false);
        ui.set_ssh_changed_offered(line(&key.offered).into());
        ui.set_ssh_changed_stored(
            key.stored
                .iter()
                .map(line)
                .collect::<Vec<_>>()
                .join("\n")
                .into(),
        );
        ui.set_ssh_changed_server(key.server().into());
        *self.ssh_state.changed.borrow_mut() = Some(key);
        self.ssh_state.appeared();
    }

    fn close_changed_key(&self, ui: &MainWindow) {
        self.ssh_state.changed.borrow_mut().take();
        ui.set_ssh_changed_server("".into());
        ui.set_ssh_changed_confirm(false);
        self.next_dialog(ui);
        self.refocus(ui);
    }

    fn forget_changed_key(&self, ui: &MainWindow) {
        // Only the second step of the dialog may do this.
        if !ui.get_ssh_changed_confirm() {
            return;
        }
        let Some(key) = self.ssh_state.changed.borrow_mut().take() else {
            return;
        };
        self.close_changed_key(ui);
        let engine = self.ssh.clone();
        self.task(
            async move { (forget(&engine, &key).await, key) },
            |this, ui, (result, key)| {
                // Either way the keys that the warning lists are not stored now.
                if result.is_ok() {
                    this.key_reviewed(ui, &key);
                    this.network_action(ui, "network-refresh", "");
                    let mut waiting = this.ssh_state.waiting.borrow_mut();
                    waiting.retain(|k| !k.same_stored(&key));
                    drop(waiting);
                    // The same warning may have been opened again meanwhile.
                    let open = this.ssh_state.changed.borrow().clone();
                    if open.is_some_and(|k| k.same_stored(&key)) {
                        this.close_changed_key(ui);
                    }
                }
                match result {
                    Ok(true) => ui.say(
                        "Old host key forgotten. Connect again and check the new fingerprint."
                            .into(),
                    ),
                    Ok(false) => ui.failed(
                        "The stored host key has changed since. Connect again to review it.".into(),
                    ),
                    Err(_) => ui.failed("Could not forget the host key.".into()),
                }
            },
            // No busy state.
            |_, _| {},
        );
    }

    fn forget_secret(&self, ui: &MainWindow, id: &str, kind: SecretKind) {
        if id.is_empty() || ui.get_edit_id() != id {
            return;
        }
        let engine = self.ssh.clone();
        let id = id.to_owned();
        self.task(
            async move {
                let result = engine.forget_secret(&id, kind).await;
                (id, result.is_ok())
            },
            move |_, ui, (id, done)| {
                if !ui.get_editor_open() || ui.get_edit_id() != id.as_str() {
                    return;
                }
                if !done {
                    ui.failed_in_editor(
                        "Could not forget it. Unlock your keyring and retry.".into(),
                    );
                    return;
                }
                let name = match kind {
                    SecretKind::Password => {
                        ui.set_edit_saved_password(false);
                        "password"
                    }
                    SecretKind::Passphrase => {
                        ui.set_edit_saved_passphrase(false);
                        "passphrase"
                    }
                };
                if !ui.get_edit_saved_password() && !ui.get_edit_saved_passphrase() {
                    ui.set_edit_remember(false);
                }
                ui.say_in_editor(format!("Saved {name} forgotten.").into());
            },
            // No busy state.
            |_, _| {},
        );
    }

    /// Stop a running test, together with any question it asks.
    pub(super) fn cancel_test(&self, ui: &MainWindow) {
        self.ssh_state.test.borrow_mut().take();
        ui.set_edit_testing(false);
    }

    fn test_connection(&self, ui: &MainWindow) {
        if ui.get_edit_testing() {
            self.cancel_test(ui);
            ui.say_in_editor("Connection test cancelled.".into());
            return;
        }
        let id = ui.get_edit_id();
        let Some(host) = self.host(&id) else {
            return;
        };
        if self.edited(ui, &host) {
            ui.failed_in_editor("Save your changes first. The test uses the saved host.".into());
            return;
        }
        let (cancel, cancelled) = tokio::sync::oneshot::channel::<()>();
        *self.ssh_state.test.borrow_mut() = Some(cancel);
        ui.set_edit_testing(true);
        ui.say_in_editor("Testing the connection…".into());
        let engine = self.ssh.clone();
        self.task(
            async move {
                let work = async {
                    let target = Target::new(&host)?;
                    if engine.route(&target).await? == crate::ssh::EngineChoice::System {
                        return Ok(None);
                    }
                    engine.test(&target).await.map(Some)
                };
                tokio::select! {
                    biased;
                    _ = cancelled => None,
                    result = work => Some(result),
                }
            },
            move |this, ui, result: Option<Result<_, SshError>>| {
                // A cancelled test no longer owns the status line.
                let Some(result) = result else {
                    return;
                };
                this.cancel_test(ui);
                let text = match &result {
                    Ok(Some(report)) => test_passed(report),
                    Ok(None) => "This host uses system OpenSSH. Open a terminal to test it.".into(),
                    Err(error) => error.message().into(),
                };
                let passed = matches!(&result, Ok(Some(_)));
                ui.set_edit_test_passed(if passed { text.as_str() } else { "" }.into());
                if result.is_err() {
                    ui.failed_in_editor(text.into());
                } else {
                    ui.say_in_editor(text.into());
                }
                if let Err(error) = &result {
                    this.ssh_failed(ui, error);
                }
            },
            |this, ui| {
                // The sender of this test lost its receiver with the task. A newer
                // test still has one, and stays.
                let own = this
                    .ssh_state
                    .test
                    .borrow()
                    .as_ref()
                    .is_some_and(|test| test.is_closed());
                if own {
                    this.cancel_test(ui);
                }
            },
        );
    }

    fn edited(&self, ui: &MainWindow, host: &Host) -> bool {
        ui.get_edit_address().trim() != host.address
            || ui.get_edit_user().trim() != host.username
            || ui.get_edit_port().trim() != host.port.to_string()
            || ui.get_edit_key_new()
            || ui.get_edit_key_remove()
            || !ui.get_edit_password().is_empty()
            || !ui.get_edit_passphrase().is_empty()
            || self
                .edit_ssh
                .get()
                .is_some_and(|loaded| !loaded.unchanged(ui))
    }

    /// Read the hosts again, so that the user reviews the current destination.
    pub(super) fn reload_hosts(&self) {
        let store = self.store.clone();
        self.task(
            async move { store.list_hosts().await },
            |this, ui, result| {
                if let Ok(hosts) = result {
                    *this.hosts.borrow_mut() = hosts;
                    this.show_hosts(ui, &ui.get_search());
                }
            },
            // No busy state.
            |_, _| {},
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_test_says_whether_it_signed_in() {
        let mut report = TestReport {
            elapsed_ms: 12,
            method: "key",
            reused: false,
        };
        assert_eq!(
            test_passed(&report),
            "Connection works. Signed in with a private key in 12 ms."
        );
        report.reused = true;
        assert_eq!(
            test_passed(&report),
            "Connection works. It is already open, signed in with a private key."
        );
    }
}
