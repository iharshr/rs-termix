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
        if self.saving.get() {
            return;
        }
        let (id, change) = match action {
            "import" => return self.import_profiles(ui),
            "new-host" => return form(ui, None),
            "edit" => {
                if let Some(h) = self.host(arg) {
                    form(ui, Some(&h));
                }
                return;
            }
            "quick-save" => {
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
                    name: ui.get_edit_name().trim().into(),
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
                        "Enter a name, valid hostname or IP, port (1–65535) and username.".into(),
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
        self.task(
            async move {
                let selected = match change {
                    Some(host) if id.is_empty() => store.add_host(host).await?.id,
                    Some(host) => store.update_host(&id, host).await?.id,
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
                    Err(_) => ui.set_status(
                        "Could not save. Check for a duplicate username, address and port.".into(),
                    ),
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
                let preview = store.import_termix(&bytes, false).await?;
                let confirmation = rfd::AsyncMessageDialog::new()
                    .set_title("Import Termix profiles")
                    .set_description(format!(
                        "Import {} new hosts? {} entries skipped. Credentials are excluded.",
                        preview.hosts.len(),
                        preview.skipped
                    ))
                    .set_buttons(rfd::MessageButtons::OkCancel)
                    .show()
                    .await;
                if confirmation != rfd::MessageDialogResult::Ok {
                    return Ok(None);
                }
                let report = store.import_termix(&bytes, true).await?;
                Ok(Some((
                    store.list_hosts().await?,
                    report.hosts.len(),
                    report.skipped,
                )))
            },
            |this, ui, result| {
                this.saving.set(false);
                match result {
                    Ok(Some((hosts, count, skipped))) => {
                        *this.hosts.borrow_mut() = hosts;
                        ui.set_search("".into());
                        ui.set_sidebar("hosts".into());
                        this.show_hosts(ui, "", 0);
                        let message = format!("Imported {count} hosts, skipped {skipped}").into();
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
