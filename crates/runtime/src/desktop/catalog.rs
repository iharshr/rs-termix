use super::{Client, Host, HostRow, MainWindow, rows};
use rs_termix_core::NewHost;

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

fn form(ui: &MainWindow, host: Option<&Host>) {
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
                            Ok(None) => {}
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
                return form(ui, None);
            }
            "edit" => {
                if let Some(h) = self.host(arg) {
                    self.edit_private_key.borrow_mut().take();
                    form(ui, Some(&h));
                    let store = self.store.clone();
                    let id = h.id.clone();
                    self.task(
                        async move { store.has_private_key(&id).await.map(|has| (id, has)) },
                        |_, ui, result| {
                            if let Ok((id, has)) = result
                                && ui.get_editor_open()
                                && ui.get_edit_id().as_str() == id
                            {
                                ui.set_edit_key_attached(has);
                            }
                        },
                    );
                }
                return;
            }
            "quick-save" => {
                self.edit_private_key.borrow_mut().take();
                form(ui, None);
                ui.set_edit_name(ui.get_quick_address());
                ui.set_edit_address(ui.get_quick_address());
                ui.set_edit_user(ui.get_quick_user());
                ui.set_edit_port(ui.get_quick_port());
                return;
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
            "save" => {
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
                (ui.get_edit_id().to_string(), Some(next))
            }
            _ => return,
        };
        let store = self.store.clone();
        self.saving.set(true);
        let pin = action == "pin";
        let deleting = change.is_none();
        let key = if action == "save" {
            // Retain the staged key until the edit commits or the user cancels.
            // A failed edit must never silently fall back to the agent on retry.
            self.edit_private_key.borrow().clone()
        } else {
            None
        };
        let remove = action == "save" && ui.get_edit_key_remove();
        self.task(
            async move {
                let selected = match change {
                    Some(host) if pin => store.update_host(&id, host).await?.id,
                    Some(host) => crate::identity::save(&store, &id, host, key, remove).await?.id,
                    None => {
                        anyhow::ensure!(store.delete_host(&id).await?, "Missing host");
                        String::new()
                    }
                };
                Ok::<_, anyhow::Error>((store.list_hosts().await?, selected))
            },
            move |this, ui, result| {
                this.saving.set(false);
                ui.set_delete_open(false);
                match result {
                    Ok((hosts, selected)) => {
                        *this.hosts.borrow_mut() = hosts;
                        if !pin {
                            this.edit_private_key.borrow_mut().take();
                            ui.set_edit_key_new(false);
                            ui.set_edit_key_remove(false);
                            ui.set_editor_open(false);
                            ui.set_sidebar("hosts".into());
                            ui.set_search("".into());
                            ui.set_selected_host(selected.into());
                        }
                        this.show_hosts(ui, &ui.get_search(), 0);
                        let message = if deleting {
                            "Host deleted"
                        } else {
                            "Host saved"
                        };
                        ui.set_status(message.into());
                        ui.set_activity(message.into());
                    }
                    Err(_) => ui.set_status(if deleting {
                        "Could not delete this host."
                    } else if ui.get_edit_key_new() {
                        "Check the private key, OpenSSH installation and duplicate hosts. The key is still staged."
                    } else {
                        "Could not save. Check for an existing host with the same address, user and port."
                    }.into()),
                }
            },
        );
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
                    Ok(None) => ui.set_status("Import cancelled".into()),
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
