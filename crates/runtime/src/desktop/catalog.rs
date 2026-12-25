use super::{Client, Host, HostRow, MainWindow, rows};
use crate::ssh::{AuthChange, AuthPreference, Engine, EngineChoice, HostSsh, SecretKind, SshError};
use rs_termix_core::NewHost;
use zeroize::Zeroizing;

const PER_PAGE: usize = 32;

fn draft(host: &Host) -> NewHost {
    NewHost {
        name: host.name.clone(),
        address: host.address.clone(),
        port: host.port,
        username: host.username.clone(),
        folder: host.folder.clone(),
        tags: host.tags.clone(),
        pinned: host.pinned,
    }
}

// Positions of the authentication choices in the editor.
const KEY: i32 = 0;
const PASSWORD: i32 = 1;
const ASK: i32 = 2;

/// The stored preferences and the choices that stand for them in the editor.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct SshChoice {
    auth: AuthPreference,
    engine: EngineChoice,
    index: i32,
}
impl SshChoice {
    const NEW: Self = Self {
        auth: AuthPreference::Auto,
        engine: EngineChoice::Builtin,
        index: ASK,
    };
    fn of(ssh: &HostSsh) -> Self {
        Self {
            auth: ssh.auth,
            engine: ssh.ssh_engine,
            index: match ssh.auth {
                AuthPreference::Key => KEY,
                AuthPreference::Password => PASSWORD,
                AuthPreference::Auto if ssh.has_private_key => KEY,
                AuthPreference::Auto if ssh.saved_password => PASSWORD,
                AuthPreference::Auto | AuthPreference::Agent => ASK,
            },
        }
    }
    /// The stored preference stays unless the user picked another choice.
    fn auth(self, index: i32, key: bool) -> AuthPreference {
        match index {
            _ if index == self.index => self.auth,
            // Servers can ask for a password or a code after the key, which the
            // preference for keys alone would refuse.
            KEY if key => AuthPreference::Auto,
            KEY => AuthPreference::Key,
            PASSWORD => AuthPreference::Password,
            _ => AuthPreference::Auto,
        }
    }
    pub(super) fn unchanged(self, ui: &MainWindow) -> bool {
        self.index == ui.get_edit_auth() && self.engine == engine_choice(ui)
    }
}
fn engine_choice(ui: &MainWindow) -> EngineChoice {
    match ui.get_edit_engine() {
        1 => EngineChoice::System,
        _ => EngineChoice::Builtin,
    }
}

/// True if all of them are gone.
async fn forget_all(engine: &Engine, id: &str, kinds: &[SecretKind]) -> bool {
    let mut done = true;
    for kind in kinds {
        done &= engine.forget_secret(id, *kind).await.is_ok();
    }
    done
}

fn clear_secrets(ui: &MainWindow) {
    ui.set_edit_password("".into());
    ui.set_edit_passphrase("".into());
}

fn form(ui: &MainWindow, host: Option<&Host>) {
    clear_secrets(ui);
    ui.set_edit_remember(false);
    ui.set_edit_saved_password(false);
    ui.set_edit_saved_passphrase(false);
    ui.set_edit_auth(ASK);
    ui.set_edit_engine(0);
    ui.set_edit_loading(host.is_some());
    ui.set_edit_id(host.map_or("", |h| h.id.as_str()).into());
    ui.set_edit_name(host.map_or("", |h| h.name.as_str()).into());
    ui.set_edit_address(host.map_or("", |h| h.address.as_str()).into());
    ui.set_edit_port(host.map_or(22, |h| h.port).to_string().into());
    ui.set_edit_user(host.map_or("", |h| h.username.as_str()).into());
    ui.set_edit_folder(host.map_or("", |h| h.folder.as_str()).into());
    ui.set_edit_tags(host.map(|h| h.tags.join(", ")).unwrap_or_default().into());
    ui.set_edit_pinned(host.is_some_and(|h| h.pinned));
    ui.set_edit_key_attached(false);
    ui.set_edit_key_new(false);
    ui.set_edit_key_remove(false);
    ui.set_status("".into());
    ui.set_delete_open(false);
    ui.set_editor_open(true);
}

fn matches(host: &Host, query: &str) -> bool {
    query.is_empty()
        || [&host.name, &host.address, &host.username, &host.folder]
            .into_iter()
            .chain(host.tags.iter())
            .any(|field| field.to_lowercase().contains(query))
}

impl Client {
    pub(super) fn host(&self, id: &str) -> Option<Host> {
        self.hosts.borrow().iter().find(|h| h.id == id).cloned()
    }
    pub(super) fn show_hosts(&self, ui: &MainWindow, query: &str, page: i32) {
        let query = query.trim().to_lowercase();
        let hosts = self.hosts.borrow();
        let mut visible: Vec<_> = hosts.iter().filter(|h| matches(h, &query)).collect();
        visible.sort_by(|a, b| {
            b.pinned
                .cmp(&a.pinned)
                .then_with(|| a.folder.cmp(&b.folder))
        });
        let mut last_group = None;
        let pages = visible.len().div_ceil(PER_PAGE).max(1);
        let page = (page.max(0) as usize).min(pages - 1);
        let items = visible
            .iter()
            .skip(page * PER_PAGE)
            .take(PER_PAGE)
            .map(|h| HostRow {
                group: {
                    let group = (h.pinned, h.folder.as_str());
                    if last_group == Some(group) {
                        Default::default()
                    } else {
                        last_group = Some(group);
                        h.folder.as_str().into()
                    }
                },
                id: h.id.as_str().into(),
                name: h.name.as_str().into(),
                address: h.address.as_str().into(),
                username: h.username.as_str().into(),
                port: h.port.to_string().into(),
                folder: h.folder.as_str().into(),
                tags: h.tags.join(", ").into(),
                pinned: h.pinned,
            })
            .collect();
        ui.set_host_count(hosts.len() as i32);
        ui.set_pinned_count(hosts.iter().filter(|h| h.pinned).count() as i32);
        ui.set_host_page(page as i32);
        ui.set_host_pages(pages as i32);
        ui.set_hosts(rows(items));
        if visible.is_empty() && !query.is_empty() {
            ui.set_status("No matching hosts".into());
        } else if ui.get_status() == "No matching hosts" {
            ui.set_status("Ready".into());
        }
    }
    pub(super) fn catalog_action(&self, ui: &MainWindow, action: &str, arg: &str) {
        match action {
            "search" => return self.show_hosts(ui, arg, 0),
            "hosts-prev" => return self.show_hosts(ui, &ui.get_search(), ui.get_host_page() - 1),
            "hosts-next" => return self.show_hosts(ui, &ui.get_search(), ui.get_host_page() + 1),
            _ => {}
        }
        if action == "editor-cancel" {
            self.edit_private_key.borrow_mut().take();
            self.cancel_test(ui);
            clear_secrets(ui);
            ui.set_edit_key_new(false);
            ui.set_edit_key_remove(false);
            ui.set_editor_open(false);
            ui.set_delete_open(false);
            ui.set_status("".into());
            return;
        }
        if self.saving.get() {
            return;
        }
        let (id, change) = match action {
            "import" => return self.import_profiles(ui),
            "key-remove" | "key-keep" => {
                self.edit_private_key.borrow_mut().take();
                ui.set_edit_key_new(false);
                ui.set_edit_key_remove(action == "key-remove");
                ui.set_status("".into());
                return;
            }
            "key-paste" => {
                let mut slot = self.clipboard.borrow_mut();
                if slot.is_none() {
                    *slot = arboard::Clipboard::new().ok();
                }
                match slot
                    .as_mut()
                    .and_then(|c| c.get_text().ok())
                    .map(zeroize::Zeroizing::new)
                {
                    Some(text) if !text.trim().is_empty() && text.len() <= 65536 => {
                        *self.edit_private_key.borrow_mut() = Some(text);
                        ui.set_edit_key_new(true);
                        ui.set_edit_key_remove(false);
                        ui.set_status("".into());
                    }
                    _ => ui.set_status("Could not paste a key. Use text up to 64 KiB.".into()),
                }
                return;
            }
            "key-file" => {
                let id = ui.get_edit_id();
                self.saving.set(true);
                self.task(
                    async move {
                        use std::io::Read;
                        let Some(file) = rfd::AsyncFileDialog::new()
                            .set_title("Choose SSH private key")
                            .pick_file()
                            .await
                        else {
                            return Ok::<_, anyhow::Error>(None);
                        };
                        let path = file.path().to_owned();
                        tokio::task::spawn_blocking(move || {
                            let mut text = zeroize::Zeroizing::new(String::new());
                            std::fs::File::open(path)?
                                .take(65537)
                                .read_to_string(&mut text)?;
                            anyhow::ensure!(
                                !text.trim().is_empty() && text.len() <= 65536,
                                "Invalid size"
                            );
                            Ok(Some(text))
                        })
                        .await?
                    },
                    move |this, ui, result| {
                        this.saving.set(false);
                        if !ui.get_editor_open() || ui.get_edit_id() != id {
                            return;
                        }
                        match result {
                            Ok(Some(text)) => {
                                *this.edit_private_key.borrow_mut() = Some(text);
                                ui.set_edit_key_new(true);
                                ui.set_edit_key_remove(false);
                                ui.set_status("".into());
                            }
                            Ok(None) => this.check_chooser(|ui, text| ui.set_status(text.into())),
                            Err(_) => ui.set_status(
                                "Could not read key. Choose a UTF-8 file up to 64 KiB.".into(),
                            ),
                        }
                    },
                );
                return;
            }
            "new-host" => {
                self.edit_private_key.borrow_mut().take();
                self.edit_ssh.set(Some(SshChoice::NEW));
                form(ui, None);
                return self.check_keyring();
            }
            "edit" => {
                if let Some(h) = self.host(arg) {
                    self.edit_private_key.borrow_mut().take();
                    self.edit_ssh.set(None);
                    form(ui, Some(&h));
                    let engine = self.ssh.clone();
                    let id = h.id.clone();
                    self.task(
                        async move { (engine.status(&id).await, id) },
                        |this, ui, (result, id)| {
                            if ui.get_editor_open() && ui.get_edit_id().as_str() == id {
                                this.show_ssh(ui, result.ok());
                            }
                        },
                    );
                }
                return;
            }
            "quick-save" => {
                self.edit_private_key.borrow_mut().take();
                self.edit_ssh.set(Some(SshChoice::NEW));
                form(ui, None);
                ui.set_edit_name(ui.get_quick_address());
                ui.set_edit_address(ui.get_quick_address());
                ui.set_edit_user(ui.get_quick_user());
                ui.set_edit_port(ui.get_quick_port());
                return self.check_keyring();
            }
            "pin" => {
                let Some(h) = self.host(arg) else {
                    return;
                };
                let mut next = draft(&h);
                next.pinned = !h.pinned;
                (arg.to_owned(), Some(next))
            }
            "delete" => {
                ui.set_delete_open(true);
                return;
            }
            "confirm-delete"
                if ui.get_delete_open() && arg == ui.get_edit_id().as_str() && !arg.is_empty() =>
            {
                (arg.to_owned(), None)
            }
            "save" | "save-connect" => {
                let next = NewHost {
                    name: if ui.get_edit_name().trim().is_empty() {
                        ui.get_edit_address().trim().into()
                    } else {
                        ui.get_edit_name().trim().into()
                    },
                    address: ui.get_edit_address().trim().into(),
                    username: ui.get_edit_user().trim().into(),
                    port: ui.get_edit_port().trim().parse().unwrap_or(0),
                    folder: ui.get_edit_folder().trim().into(),
                    tags: ui
                        .get_edit_tags()
                        .split(',')
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .map(str::to_owned)
                        .collect(),
                    pinned: ui.get_edit_pinned(),
                };
                if next.name.is_empty()
                    || !rs_termix_core::valid_address(&next.address)
                    || !rs_termix_core::valid_username(&next.username)
                    || next.port == 0
                {
                    ui.set_status(
                        "Enter a valid hostname or IP, port (1–65535) and username.".into(),
                    );
                    return;
                }
                if ui.get_edit_password().len() > 1024 || ui.get_edit_passphrase().len() > 1024 {
                    ui.set_status("Passwords can have at most 1024 bytes.".into());
                    return;
                }
                (ui.get_edit_id().to_string(), Some(next))
            }
            _ => return,
        };
        let store = self.store.clone();
        let engine = self.ssh.clone();
        self.saving.set(true);
        let pin = action == "pin";
        let connect = action == "save-connect";
        let deleting = change.is_none();
        // Retain staged credentials until the edit commits or the user cancels.
        // A failed edit must never silently fall back to the agent on retry.
        let auth = if pin || deleting {
            AuthChange::default()
        } else {
            self.auth_change(ui)
        };
        let forget = if pin || deleting {
            vec![]
        } else {
            self.unwanted_secrets(ui)
        };
        let removed = deleting.then(|| id.clone());
        self.cancel_test(ui);
        self.task(
            async move {
                let mut notice = None;
                let mut accepted = None;
                let selected = match change {
                    Some(host) if pin => store.update_host(&id, host).await?.id,
                    Some(host) => {
                        // Forgetting also clears the memory, where a value that
                        // was typed now has to stay.
                        let typed = auth.password.is_some() || auth.passphrase.is_some();
                        let mut done = !typed || forget_all(&engine, &id, &forget).await;
                        let saved = engine.save_host(Some(&id), host, auth).await?;
                        if !typed {
                            done = forget_all(&engine, &saved.host.id, &forget).await;
                        }
                        notice = if done {
                            saved.notice
                        } else {
                            Some("Saved. Could not forget the saved password or passphrase. Reopen the host and try again.")
                        };
                        let id = saved.host.id.clone();
                        accepted = Some(saved.host);
                        id
                    }
                    None => {
                        anyhow::ensure!(store.delete_host(&id).await?, "Missing host");
                        engine.host_removed(&id).await;
                        String::new()
                    }
                };
                Ok::<_, anyhow::Error>((store.list_hosts().await?, selected, notice, accepted))
            },
            move |this, ui, result| {
                this.saving.set(false);
                ui.set_delete_open(false);
                match result {
                    Ok((hosts, selected, notice, accepted)) => {
                        *this.hosts.borrow_mut() = hosts;
                        // The user has just seen this destination in the editor.
                        if let Some(host) = accepted {
                            this.destinations.accept(&host);
                        }
                        if let Some(id) = removed {
                            this.destinations.remove(&id);
                        }
                        // Closing the editor meanwhile withdraws the connect.
                        let connect = connect && ui.get_editor_open();
                        if !pin {
                            this.edit_private_key.borrow_mut().take();
                            clear_secrets(ui);
                            ui.set_edit_key_new(false);
                            ui.set_edit_key_remove(false);
                            ui.set_editor_open(false);
                            ui.set_sidebar("hosts".into());
                            ui.set_search("".into());
                            ui.set_selected_host(selected.as_str().into());
                        }
                        this.show_hosts(ui, &ui.get_search(), 0);
                        let message = if deleting {
                            "Host deleted"
                        } else {
                            "Host saved"
                        };
                        ui.set_status(message.into());
                        ui.set_activity(message.into());
                        if connect {
                            this.session_action(ui, "connect", &selected);
                        }
                        if let Some(notice) = notice {
                            ui.set_status(notice.into());
                        }
                    }
                    Err(error) => ui.set_status(
                        if let Some(error) = error.downcast_ref::<SshError>() {
                            error.message()
                        } else if deleting {
                            "Could not delete this host."
                        } else if ui.get_edit_key_new() {
                            "Check the private key and look for a duplicate host. The key is still staged."
                        } else {
                            "Could not save. Check for an existing host with the same address, user and port."
                        }
                        .into(),
                    ),
                }
            },
        );
    }

    /// What the editor shows about a saved host's sign-in. None: unreadable.
    /// "Remember on this device" needs somewhere to keep it.
    pub(super) fn check_keyring(&self) {
        self.task(crate::credentials::available(), |_, ui, available| {
            ui.set_keyring_available(available);
        });
    }

    fn show_ssh(&self, ui: &MainWindow, ssh: Option<HostSsh>) {
        let Some(ssh) = ssh else {
            // The choices stay disabled and are left alone when saving.
            ui.set_status("Could not read this host's SSH settings. Reopen the editor.".into());
            return;
        };
        let choice = SshChoice::of(&ssh);
        self.edit_ssh.set(Some(choice));
        ui.set_edit_auth(choice.index);
        ui.set_edit_engine((ssh.ssh_engine == EngineChoice::System).into());
        ui.set_keyring_available(ssh.keyring_available);
        ui.set_edit_key_attached(ssh.has_private_key);
        ui.set_edit_saved_password(ssh.saved_password);
        ui.set_edit_saved_passphrase(ssh.saved_passphrase);
        // Keep the user's earlier choice when a remembered secret is replaced.
        ui.set_edit_remember(ssh.saved_password || ssh.saved_passphrase);
        ui.set_edit_loading(false);
    }

    /// Saved secrets that the user's choices no longer allow. Nothing if the
    /// choices could not be read.
    fn unwanted_secrets(&self, ui: &MainWindow) -> Vec<SecretKind> {
        let Some(loaded) = self.edit_ssh.get() else {
            return vec![];
        };
        if ui.get_edit_id().is_empty() {
            return vec![];
        }
        let index = ui.get_edit_auth();
        if index == ASK {
            // Also one that is only in memory until the app quits.
            return if loaded.index == ASK {
                vec![]
            } else {
                vec![SecretKind::Password, SecretKind::Passphrase]
            };
        }
        // "Remember on this device" was ticked for a saved secret.
        let unticked = ui.get_keyring_available() && !ui.get_edit_remember();
        match index {
            KEY if unticked && ui.get_edit_saved_passphrase() => vec![SecretKind::Passphrase],
            PASSWORD if unticked && ui.get_edit_saved_password() => vec![SecretKind::Password],
            _ => vec![],
        }
    }

    /// Only the credentials that belong to the visible choice take effect.
    fn auth_change(&self, ui: &MainWindow) -> AuthChange {
        let typed = |value: slint::SharedString| {
            (!value.is_empty()).then(|| Zeroizing::new(value.to_string()))
        };
        let index = ui.get_edit_auth();
        let mut change = AuthChange {
            remember: ui.get_keyring_available() && ui.get_edit_remember(),
            ..AuthChange::default()
        };
        if index == KEY {
            change.key = self.edit_private_key.borrow().clone();
            change.remove_key = ui.get_edit_key_remove();
            change.passphrase = typed(ui.get_edit_passphrase());
        } else if index == PASSWORD {
            change.password = typed(ui.get_edit_password());
        }
        let key = change.key.is_some() || (ui.get_edit_key_attached() && !change.remove_key);
        change.preferences = self
            .edit_ssh
            .get()
            .map(|stored| (stored.auth(index, key), engine_choice(ui)));
        change
    }
    fn import_profiles(&self, ui: &MainWindow) {
        self.saving.set(true);
        let store = self.store.clone();
        ui.set_status("Select a Termix export".into());
        self.task(
            async move {
                let Some(file) = rfd::AsyncFileDialog::new()
                    .add_filter("Termix JSON", &["json"])
                    .pick_file()
                    .await
                else {
                    return Ok::<_, anyhow::Error>(None);
                };
                let bytes = crate::import_bytes(file.path().to_owned()).await?;
                let include_keys = rfd::AsyncMessageDialog::new()
                    .set_title("Import private SSH keys?")
                    .set_description("Include available private keys from this export on this device? This can also repair identical profiles missing a key. Existing keys are kept. Passwords are excluded.")
                    .set_buttons(rfd::MessageButtons::YesNo).show().await == rfd::MessageDialogResult::Yes;
                let preview = crate::identity::import_termix(&store, &bytes, false, include_keys).await?;
                let confirmation = rfd::AsyncMessageDialog::new()
                    .set_title("Import Termix profiles")
                    .set_description(format!(
                        "Import {} new hosts and attach the selected keys? {} profile entries skipped.\n\nKeys for new hosts  {}\nKeys for matching hosts  {}\nAlready attached  {}\nUnavailable or invalid  {}\n\nYou can also attach a key in Edit Host.",
                        preview.hosts.len(), preview.skipped, preview.keys_new, preview.keys_matching, preview.keys_existing, preview.keys_unavailable
                    ))
                    .set_buttons(rfd::MessageButtons::OkCancel)
                    .show()
                    .await;
                if confirmation != rfd::MessageDialogResult::Ok {
                    return Ok(None);
                }
                let report = crate::identity::import_termix(&store, &bytes, true, include_keys).await?;
                Ok(Some((
                    store.list_hosts().await?,
                    report.hosts.len(),
                    report.skipped,
                    report.keys_new + report.keys_matching,
                    report.keys_unavailable,
                )))
            },
            |this, ui, result| {
                this.saving.set(false);
                match result {
                    Ok(Some((hosts, count, skipped, attached, unavailable))) => {
                        *this.hosts.borrow_mut() = hosts;
                        ui.set_search("".into());
                        ui.set_sidebar("hosts".into());
                        this.show_hosts(ui, "", 0);
                        let message = format!("Imported {count} hosts · {skipped} skipped · {attached} SSH keys attached · {unavailable} unavailable").into();
                        ui.set_status(message);
                        ui.set_activity(ui.get_status());
                    }
                    Ok(None) => {
                        ui.set_status("Import cancelled".into());
                        this.check_chooser(|ui, text| ui.set_status(text.into()));
                    }
                    Err(_) => ui.set_status(
                        "Could not import. Choose a supported Termix JSON export up to 16 MiB."
                            .into(),
                    ),
                }
            },
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn authentication_choices_keep_stored_preferences() {
        use AuthPreference::*;
        let ssh = |auth, has_private_key, saved_password| HostSsh {
            has_private_key,
            saved_password,
            saved_passphrase: false,
            auth,
            ssh_engine: EngineChoice::Builtin,
            keyring_available: true,
            host_keys: vec![],
        };
        for (auth, key, password, index) in [
            (Auto, true, true, KEY),
            (Auto, false, true, PASSWORD),
            (Auto, false, false, ASK),
            (Key, false, false, KEY),
            (Password, true, false, PASSWORD),
            (Agent, true, false, ASK),
        ] {
            let choice = SshChoice::of(&ssh(auth, key, password));
            assert_eq!(choice.index, index, "{auth:?}");
            // Saving without touching the choice changes nothing.
            assert_eq!(choice.auth(index, key), auth);
        }
        let new = SshChoice::NEW;
        assert_eq!(new.auth(KEY, true), Auto);
        assert_eq!(new.auth(KEY, false), Key);
        assert_eq!(new.auth(PASSWORD, false), Password);
        assert_eq!(new.auth(ASK, false), Auto);
        let stored = SshChoice::of(&ssh(Password, false, true));
        assert_eq!(stored.auth(ASK, false), Auto);
    }

    #[test]
    fn search_includes_folder_and_tags() {
        let h = Host {
            id: "1".into(),
            name: "Build".into(),
            address: "example.invalid".into(),
            username: "dev".into(),
            port: 22,
            folder: "Lab/Prod".into(),
            tags: vec!["CI".into()],
            pinned: false,
        };
        assert!(matches(&h, "lab/prod"));
        assert!(matches(&h, "ci"));
        assert!(!matches(&h, "missing"));
    }
}
