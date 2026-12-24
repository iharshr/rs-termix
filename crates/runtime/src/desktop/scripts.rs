use super::{Client, Host, MainWindow, rows};
use rs_termix_core::{NewScript, Script, ScriptRun};

#[derive(Default)]
pub(super) struct Scripts {
    host: Option<Host>,
    default_directory: Option<String>,
    items: Vec<Script>,
    selected: Option<Script>,
    review: Option<ScriptRun>,
    busy: bool,
    epoch: u64,
}

impl Client {
    pub(super) fn load_scripts(
        &self,
        ui: &MainWindow,
        host: Host,
        default_directory: Option<String>,
    ) {
        let id = format!("scripts:{}", host.id);
        self.tool_scope(ui, &id, || {
            let previous = self.scripts.borrow().host.clone();
            if let Some(previous) = previous {
                let same = previous.address == host.address
                    && previous.port == host.port && previous.username == host.username;
                // Keep a live draft or review intact. Otherwise refresh the
                // script list and bookmarks, including folders saved in Files.
                if same && (!ui.get_script_mode().is_empty() || self.scripts.borrow().busy) {
                    if default_directory.is_some() {
                        self.scripts.borrow_mut().default_directory = default_directory;
                    }
                    self.workspace_open_tool(ui, "scripts", &previous);
                    return;
                }
                if ui.get_script_mode() == "edit" {
                    self.workspace_open_tool(ui, "scripts", &previous);
                    ui.set_status("This host destination changed. Save or cancel the existing draft before reopening Scripts for the changed profile.".into());
                    return;
                }
            }
            self.load_scripts_inner(ui, host, default_directory)
        });
    }
    fn load_scripts_inner(&self, ui: &MainWindow, host: Host, default_directory: Option<String>) {
        let epoch = {
            let mut state = self.scripts.borrow_mut();
            state.epoch = state.epoch.wrapping_add(1);
            state.host = Some(host.clone());
            state.busy = true;
            state.default_directory = default_directory;
            state.items.clear();
            state.selected = None;
            state.review = None;
            state.epoch
        };
        ui.set_selected_host(host.id.as_str().into());
        ui.set_script_names(rows(vec![]));
        ui.set_script_preview("".into());
        ui.set_script_mode("".into());
        ui.set_script_folders(rows(vec![]));
        ui.set_script_target(
            format!(
                "{} · {}@{}:{}",
                host.name, host.username, host.address, host.port
            )
            .into(),
        );
        self.workspace_open_tool(ui, "scripts", &host);
        let store = self.store.clone();
        self.tool_task(
            async move {
                Ok::<_, anyhow::Error>((
                    store.list_scripts(&host).await?,
                    store.list_bookmarks(&host).await?,
                ))
            },
            move |this, ui, result| {
                if this.scripts.borrow().epoch != epoch {
                    return;
                }
                this.scripts.borrow_mut().busy = false;
                match result {
                    Ok((items, bookmarks)) => {
                        ui.set_script_folders(rows(
                            bookmarks.into_iter().map(Into::into).collect(),
                        ));
                        ui.set_script_names(rows(
                            items.iter().map(|s| s.name.as_str().into()).collect(),
                        ));
                        this.scripts.borrow_mut().items = items;
                        if ui.get_view() == "scripts" && !ui.get_editor_open() {
                            ui.set_status("Choose a script to review, or create one.".into());
                        }
                    }
                    Err(e) => ui.set_status(e.to_string().into()),
                }
            },
        );
    }

    pub(super) fn script_action_inner(&self, ui: &MainWindow, action: &str, arg: &str) {
        if action == "scripts" {
            let existing = self.scripts.borrow().host.clone();
            if let Some(existing) = existing {
                let fresh = self.host(&existing.id).unwrap_or(existing);
                self.load_scripts(ui, fresh, None);
                return;
            }
            if let Some(host) = self.host(arg) {
                self.load_scripts(ui, host, None);
            } else {
                let mut state = self.scripts.borrow_mut();
                let epoch = state.epoch.wrapping_add(1);
                *state = Scripts {
                    epoch,
                    ..Scripts::default()
                };
                drop(state);
                ui.set_script_target("".into());
                ui.set_script_names(rows(vec![]));
                ui.set_script_mode("".into());
                ui.set_script_folders(rows(vec![]));
                ui.set_script_preview("".into());
                ui.invoke_navigate("scripts".into());
                ui.set_status("Select a saved host, then open Scripts.".into());
            }
            return;
        }
        if self.scripts.borrow().busy {
            return;
        }
        match action {
            "script-edit" => {
                ui.set_script_preview("".into());
                self.scripts.borrow_mut().review = None;
                ui.set_script_mode("edit".into());
                ui.set_script_delete(false);
            }
            "script-cancel" => {
                let mut state = self.scripts.borrow_mut();
                state.selected = None;
                state.review = None;
                ui.set_script_mode("".into());
                ui.set_script_preview("".into());
                ui.set_script_delete(false);
            }
            "script-new" | "script-select" => {
                let mut state = self.scripts.borrow_mut();
                if state.host.is_none() {
                    return;
                }
                let selected = if action == "script-select" {
                    arg.parse::<usize>()
                        .ok()
                        .and_then(|i| state.items.get(i))
                        .cloned()
                } else {
                    None
                };
                ui.set_script_name(selected.as_ref().map_or("", |s| s.name.as_str()).into());
                ui.set_script_command(selected.as_ref().map_or("", |s| s.command.as_str()).into());
                ui.set_script_directory(
                    selected
                        .as_ref()
                        .map_or_else(
                            || state.default_directory.as_deref().unwrap_or_default(),
                            |s| s.directory.as_str(),
                        )
                        .into(),
                );
                ui.set_script_parameters(rows(
                    selected
                        .as_ref()
                        .map(|s| {
                            s.parameters
                                .iter()
                                .map(|p| format!("RS_{p}").into())
                                .collect()
                        })
                        .unwrap_or_default(),
                ));
                ui.set_script_parameter_count(
                    selected.as_ref().map_or(0, |s| s.parameters.len() as i32),
                );
                ui.set_script_v0("".into());
                ui.set_script_v1("".into());
                ui.set_script_v2("".into());
                ui.set_script_v3("".into());
                ui.set_script_preview("".into());
                ui.set_script_mode(if selected.is_some() { "review" } else { "edit" }.into());
                ui.set_script_delete(false);
                state.selected = selected;
                state.review = None;
                let review = state.selected.is_some();
                drop(state);
                if review {
                    self.script_action(ui, "script-review", "");
                }
            }
            "script-save" | "script-remove" => {
                let state = self.scripts.borrow();
                let Some(host) = state.host.clone() else {
                    return;
                };
                let epoch = state.epoch;
                let default_directory = state.default_directory.clone();
                let previous = state
                    .selected
                    .as_ref()
                    .map(|s| (s.id.clone(), s.revision.clone()));
                let input = NewScript {
                    name: ui.get_script_name().to_string(),
                    command: ui.get_script_command().to_string(),
                    directory: ui.get_script_directory().to_string(),
                };
                drop(state);
                if action == "script-remove" && !ui.get_script_delete() {
                    ui.set_script_delete(true);
                    return;
                }
                let remove = action == "script-remove";
                let store = self.store.clone();
                self.scripts.borrow_mut().busy = true;
                let reload = host.clone();
                self.tool_task(
                    async move {
                        if remove {
                            let (id, revision) =
                                previous.ok_or_else(|| anyhow::anyhow!("Select a saved script"))?;
                            store.remove_script(&host, &id, &revision).await
                        } else {
                            store
                                .save_script(
                                    &host,
                                    previous.as_ref().map(|(i, r)| (i.as_str(), r.as_str())),
                                    input,
                                )
                                .await
                                .map(|_| ())
                        }
                    },
                    move |this, ui, result| {
                        this.scripts.borrow_mut().busy = false;
                        if this.scripts.borrow().epoch != epoch {
                            return;
                        }
                        match result {
                            Ok(()) => this.load_scripts_inner(ui, reload, default_directory),
                            Err(e) => ui.set_status(e.to_string().into()),
                        }
                    },
                );
            }
            "script-input" => self.script_action(ui, "script-review", ""),
            "script-folder" => {
                ui.set_script_directory(arg.into());
            }
            "script-review" => {
                let mut state = self.scripts.borrow_mut();
                state.review = None;
                ui.set_script_preview("".into());
                let Some(script) = state.selected.as_ref() else {
                    ui.set_status("Save this script before reviewing it.".into());
                    return;
                };
                if script.command != ui.get_script_command().as_str()
                    || script.name != ui.get_script_name().as_str()
                    || script.directory != ui.get_script_directory().as_str()
                {
                    ui.set_status("Save your changes before reviewing.".into());
                    return;
                }
                let mut values = vec![
                    ui.get_script_v0().to_string(),
                    ui.get_script_v1().to_string(),
                    ui.get_script_v2().to_string(),
                    ui.get_script_v3().to_string(),
                ];
                values.truncate(script.parameters.len());
                match script.preview(&values) {
                    Ok(preview) => {
                        ui.set_status("Review the destination and script before running.".into());
                        ui.set_script_preview(preview.as_str().into());
                        state.review = Some(ScriptRun {
                            id: script.id.clone(),
                            revision: script.revision.clone(),
                            values,
                            preview,
                        });
                    }
                    Err(e) => ui.set_status(e.to_string().into()),
                }
            }
            "script-run" => {
                let mut state = self.scripts.borrow_mut();
                if ui.get_script_mode() != "review" || ui.get_script_delete() {
                    return;
                }
                if let (Some(host), Some(run)) = (state.host.clone(), state.review.take()) {
                    ui.set_script_preview("".into());
                    drop(state);
                    self.connect_request(ui, host, false, None, Some(run));
                }
            }
            _ => {}
        }
    }
}

impl Scripts {
    pub(super) fn in_progress(&self) -> bool {
        self.busy
    }
    pub(super) fn restore(&mut self, host: Host) {
        self.host = Some(host);
        self.busy = true;
    }
}

impl Client {
    pub(super) fn restore_scripts_data(
        &self,
        ui: &MainWindow,
        items: Vec<Script>,
        bookmarks: Vec<String>,
    ) {
        ui.set_script_folders(rows(bookmarks.into_iter().map(Into::into).collect()));
        ui.set_script_names(rows(items.iter().map(|s| s.name.as_str().into()).collect()));
        let mut state = self.scripts.borrow_mut();
        state.items = items;
        state.busy = false;
    }
}

impl Scripts {
    pub(super) fn finish_loading(&mut self) {
        self.busy = false;
    }
}
