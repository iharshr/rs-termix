use super::notice::Notice as _;
use super::{Client, Host, MainWindow, ScriptPanel, ScriptsUi, rows, tools::Panel};
use rs_termix_core::{NewScript, Script, ScriptRun};
use slint::{ComponentHandle, Model, ModelRc, SharedString};

impl Panel for ScriptPanel {
    fn read(ui: &MainWindow, id: &str) -> Self {
        Self {
            feedback: ui.get_status(),
            id: id.into(),
            script_names: ui.get_script_names(),
            script_folders: ui.get_script_folders(),
            script_target: ui.get_script_target(),
            script_name: ui.get_script_name(),
            script_command: ui.get_script_command(),
            script_directory: ui.get_script_directory(),
            script_parameters: ui.get_script_parameters(),
            script_parameter_count: ui.get_script_parameter_count(),
            script_v0: ui.get_script_v0(),
            script_v1: ui.get_script_v1(),
            script_v2: ui.get_script_v2(),
            script_v3: ui.get_script_v3(),
            script_preview: ui.get_script_preview(),
            script_mode: ui.get_script_mode(),
            script_delete: ui.get_script_delete(),
            script_pristine: ui.global::<ScriptsUi>().get_pristine(),
            script_discard: ui.global::<ScriptsUi>().get_discard(),
            script_error: ui.global::<ScriptsUi>().get_error(),
            script_delete_error: ui.global::<ScriptsUi>().get_delete_error(),
            script_busy: ui.global::<ScriptsUi>().get_busy(),
        }
    }
    fn new(id: &str) -> Self {
        Self {
            id: id.into(),
            ..Self::default()
        }
    }
    fn write(&self, ui: &MainWindow) {
        ui.set_script_names(self.script_names.clone());
        ui.set_script_folders(self.script_folders.clone());
        ui.set_script_target(self.script_target.clone());
        ui.set_script_name(self.script_name.clone());
        ui.set_script_command(self.script_command.clone());
        ui.set_script_directory(self.script_directory.clone());
        ui.set_script_parameters(self.script_parameters.clone());
        ui.set_script_parameter_count(self.script_parameter_count);
        ui.set_script_v0(self.script_v0.clone());
        ui.set_script_v1(self.script_v1.clone());
        ui.set_script_v2(self.script_v2.clone());
        ui.set_script_v3(self.script_v3.clone());
        ui.set_script_preview(self.script_preview.clone());
        ui.set_script_mode(self.script_mode.clone());
        ui.set_script_delete(self.script_delete);
        let page = ui.global::<ScriptsUi>();
        page.set_pristine(self.script_pristine.clone());
        page.set_discard(self.script_discard.clone());
        page.set_error(self.script_error.clone());
        page.set_delete_error(self.script_delete_error.clone());
        page.set_busy(self.script_busy);
    }
    fn id(&self) -> &str {
        &self.id
    }
    fn feedback(&self) -> SharedString {
        self.feedback.clone()
    }
    fn all(ui: &MainWindow) -> ModelRc<Self> {
        ui.get_script_panels()
    }
    fn set_all(ui: &MainWindow, rows: ModelRc<Self>) {
        ui.set_script_panels(rows);
    }
}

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
    pub(super) fn install_scripts(&self, ui: &MainWindow) {
        ui.global::<ScriptsUi>().on_action(self.handler(
            |client, ui, panel, name, arg| match name {
                "script-asks" => client.sync_script_question(ui),
                "script-discard" => client.discard_draft(ui, panel),
                _ => client.tool_action(ui, panel, name, arg),
            },
        ));
    }
    /// The draft goes, and what waited for that happens. Closing the tab is done
    /// here, outside the tab's own scope.
    fn discard_draft(&self, ui: &MainWindow, panel: &str) {
        let close = ui
            .get_script_panels()
            .iter()
            .any(|row| row.id == panel && row.script_discard == "close");
        self.tool_action(ui, panel, "script-discard", "");
        if close {
            self.workspace_action(ui, "workspace-close", panel);
            // The closed pane took the focus with it.
            self.enter_pane(ui);
        }
    }
    /// Whether a Scripts tab on the screen has a question open in its pane.
    pub(super) fn sync_script_question(&self, ui: &MainWindow) {
        let asks = ui.get_script_panels().iter().any(|row| {
            (row.script_delete || !row.script_discard.is_empty()) && ui.invoke_tab_shown(row.id)
        });
        ui.set_script_asks(asks);
    }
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
                    ui.failed("This host destination changed. Save or cancel the existing draft before reopening Scripts for the changed profile.".into());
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
        ui.set_script_delete(false);
        ui.set_script_folders(rows(vec![]));
        clear_draft(ui);
        clear_errors(ui);
        ui.global::<ScriptsUi>().set_busy(true);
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
                ui.global::<ScriptsUi>().set_busy(false);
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
                    Err(e) => fail(ui, e.to_string()),
                }
            },
            move |this, ui| {
                if this.scripts.borrow().epoch == epoch {
                    this.scripts.borrow_mut().busy = false;
                    ui.global::<ScriptsUi>().set_busy(false);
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
                ui.set_script_delete(false);
                clear_draft(ui);
                clear_errors(ui);
                ui.global::<ScriptsUi>().set_busy(false);
                ui.invoke_navigate("scripts".into());
                ui.note("Select a saved host, then open Scripts.".into());
            }
            return;
        }
        if self.scripts.borrow().busy {
            return;
        }
        if action != "script-remove" {
            ui.global::<ScriptsUi>().set_error("".into());
        }
        // A changed draft is not dropped without a question.
        if matches!(action, "script-new" | "script-select" | "script-cancel")
            && changed(
                &ui.get_script_mode(),
                &ui.global::<ScriptsUi>().get_pristine(),
                [
                    ui.get_script_name(),
                    ui.get_script_command(),
                    ui.get_script_directory(),
                ],
            )
        {
            ui.global::<ScriptsUi>()
                .set_discard(format!("{action} {arg}").into());
            return;
        }
        match action {
            "script-discard" => {
                let then = ui.global::<ScriptsUi>().get_discard();
                clear_draft(ui);
                ui.set_script_mode("".into());
                if let Some((action, arg)) = then.split_once(' ') {
                    self.script_action_inner(ui, action, arg);
                }
            }
            "script-reload" => {
                let (host, directory) = {
                    let state = self.scripts.borrow();
                    (state.host.clone(), state.default_directory.clone())
                };
                if let Some(host) = host {
                    let host = self.host(&host.id).unwrap_or(host);
                    self.load_scripts_inner(ui, host, directory);
                }
            }
            "script-edit" => {
                ui.set_script_preview("".into());
                self.scripts.borrow_mut().review = None;
                remember_draft(ui);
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
                        .map(|s| s.parameters.iter().map(|p| p.as_str().into()).collect())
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
                remember_draft(ui);
                state.selected = selected;
                state.review = None;
                // Inputs are filled in first; a script without any is shown at once.
                let review = state
                    .selected
                    .as_ref()
                    .is_some_and(|s| s.parameters.is_empty());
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
                    ui.global::<ScriptsUi>().set_delete_error("".into());
                    ui.set_script_delete(true);
                    return;
                }
                let remove = action == "script-remove";
                ui.global::<ScriptsUi>().set_delete_error("".into());
                ui.global::<ScriptsUi>().set_busy(true);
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
                        ui.global::<ScriptsUi>().set_busy(false);
                        match result {
                            Ok(()) => this.load_scripts_inner(ui, reload, default_directory),
                            // The question stays open and says why.
                            Err(e) if remove => ui
                                .global::<ScriptsUi>()
                                .set_delete_error(e.to_string().into()),
                            Err(e) => fail(ui, e.to_string()),
                        }
                    },
                    |this, ui| {
                        this.scripts.borrow_mut().busy = false;
                        ui.global::<ScriptsUi>().set_busy(false);
                    },
                );
            }
            // A changed input makes the review out of date.
            "script-input" => {
                self.scripts.borrow_mut().review = None;
                ui.set_script_preview("".into());
            }
            "script-folder" => {
                ui.set_script_directory(arg.into());
            }
            "script-review" => {
                let mut state = self.scripts.borrow_mut();
                state.review = None;
                ui.set_script_preview("".into());
                let Some(script) = state.selected.as_ref() else {
                    fail(ui, "Save this script before reviewing it.".into());
                    return;
                };
                if script.command != ui.get_script_command().as_str()
                    || script.name != ui.get_script_name().as_str()
                    || script.directory != ui.get_script_directory().as_str()
                {
                    fail(ui, "Save your changes before reviewing.".into());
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
                    Err(e) => fail(ui, e.to_string()),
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

/// The fields as an edit starts from them.
fn remember_draft(ui: &MainWindow) {
    ui.global::<ScriptsUi>().set_pristine(rows(vec![
        ui.get_script_name(),
        ui.get_script_command(),
        ui.get_script_directory(),
    ]));
}

fn clear_draft(ui: &MainWindow) {
    let page = ui.global::<ScriptsUi>();
    page.set_pristine(rows(vec![]));
    page.set_discard("".into());
}

/// Whether an edit holds something that is not saved.
fn changed(mode: &str, pristine: &ModelRc<SharedString>, fields: [SharedString; 3]) -> bool {
    mode == "edit" && !pristine.iter().eq(fields)
}

pub(super) fn draft_changed(row: &ScriptPanel) -> bool {
    changed(
        &row.script_mode,
        &row.script_pristine,
        [
            row.script_name.clone(),
            row.script_command.clone(),
            row.script_directory.clone(),
        ],
    )
}

/// For the question before the window closes, one sentence for each draft.
pub(super) fn unsaved_drafts(ui: &MainWindow) -> impl Iterator<Item = String> {
    ui.get_script_panels()
        .iter()
        .filter(draft_changed)
        .map(|row| match row.script_pristine.row_data(0) {
            Some(name) if !name.is_empty() => {
                format!("Changes to {name} are not saved. Quitting discards them.")
            }
            _ => "The new script is not saved. Quitting discards it.".into(),
        })
        .collect::<Vec<_>>()
        .into_iter()
}

/// The page shows why it failed, in itself.
fn fail(ui: &MainWindow, text: String) {
    ui.global::<ScriptsUi>().set_error(text.into());
}

fn clear_errors(ui: &MainWindow) {
    let page = ui.global::<ScriptsUi>();
    page.set_error("".into());
    page.set_delete_error("".into());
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
