//! Each visible tool row owns inputs and async operations for one saved host.
use super::{Client, MainWindow, ToolPanel, manager::Manager, scripts::Scripts};
use slint::{Model, ModelRc, VecModel};
use std::{collections::HashMap, rc::Rc};
#[derive(Default)]
pub(super) struct Tools {
    active: String,
    states: HashMap<String, (Manager, Scripts)>,
}
impl ToolPanel {
    fn read(ui: &MainWindow, id: &str) -> Self {
        Self {
            feedback: ui.get_status(),
            id: id.into(),
            page: id.split(':').next().unwrap_or_default().into(),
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
            file_target: ui.get_file_target(),
            conflict_message: ui.get_conflict_message(),
            files: ui.get_files(),
            bookmarks: ui.get_bookmarks(),
            bookmarks_open: ui.get_bookmarks_open(),
            file_protocol: ui.get_file_protocol(),
            remote_path: ui.get_remote_path(),
            ftp_password: ui.get_ftp_password(),
            local_path: ui.get_local_path(),
            new_folder: ui.get_new_folder(),
            overwrite_open: ui.get_overwrite_open(),
            upload_paused: ui.get_upload_paused(),
            upload_locked: ui.get_upload_locked(),
            keep_both_allowed: ui.get_keep_both_allowed(),
            file_busy: ui.get_file_busy(),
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
        ui.set_file_target(self.file_target.clone());
        ui.set_conflict_message(self.conflict_message.clone());
        ui.set_files(self.files.clone());
        ui.set_bookmarks(self.bookmarks.clone());
        ui.set_bookmarks_open(self.bookmarks_open);
        ui.set_file_protocol(self.file_protocol.clone());
        ui.set_remote_path(self.remote_path.clone());
        ui.set_ftp_password(self.ftp_password.clone());
        ui.set_local_path(self.local_path.clone());
        ui.set_new_folder(self.new_folder.clone());
        ui.set_overwrite_open(self.overwrite_open);
        ui.set_upload_paused(self.upload_paused);
        ui.set_upload_locked(self.upload_locked);
        ui.set_keep_both_allowed(self.keep_both_allowed);
        ui.set_file_busy(self.file_busy);
    }
}
impl Client {
    pub(super) fn tool_scope(&self, ui: &MainWindow, id: &str, run: impl FnOnce()) {
        let previous = self.tools.borrow().active.clone();
        if previous == id {
            run();
            return;
        }
        let scratch = ToolPanel::read(ui, &previous);
        let row = ui.get_tool_panels().iter().find(|r| r.id == id);
        let row = row.unwrap_or_else(|| ToolPanel {
            id: id.into(),
            page: id.split(':').next().unwrap_or_default().into(),
            file_protocol: "SFTP".into(),
            remote_path: ".".into(),
            ..ToolPanel::default()
        });
        {
            let mut tools = self.tools.borrow_mut();
            let next = tools.states.remove(id).unwrap_or_default();
            let old = (
                std::mem::replace(&mut *self.manager.borrow_mut(), next.0),
                std::mem::replace(&mut *self.scripts.borrow_mut(), next.1),
            );
            tools.states.insert(previous.clone(), old);
            tools.active = id.to_owned();
        }
        row.write(ui);
        ui.set_status(row.feedback.clone());
        run();
        let row = ToolPanel::read(ui, id);
        let panels = ui.get_tool_panels();
        if let Some(model) = panels.as_any().downcast_ref::<VecModel<ToolPanel>>() {
            if let Some(index) = model.iter().position(|r| r.id == id) {
                model.set_row_data(index, row);
            } else {
                model.push(row);
            }
        } else {
            ui.set_tool_panels(ModelRc::from(Rc::new(VecModel::from(vec![row]))));
        }
        {
            let mut tools = self.tools.borrow_mut();
            let old = tools.states.remove(&previous).unwrap_or_default();
            let current = (
                std::mem::replace(&mut *self.manager.borrow_mut(), old.0),
                std::mem::replace(&mut *self.scripts.borrow_mut(), old.1),
            );
            tools.states.insert(id.to_owned(), current);
            tools.active = previous;
        }
        scratch.write(ui);
    }
    pub(super) fn tool_action(&self, ui: &MainWindow, id: &str, action: &str, arg: &str) {
        self.tool_scope(ui, id, || {
            if action.starts_with("script") {
                self.script_action_inner(ui, action, arg);
            } else {
                self.file_action_inner(ui, action, arg);
            }
        });
    }
    pub(super) fn file_action(&self, ui: &MainWindow, action: &str, arg: &str) {
        let current = self.tools.borrow().active.clone();
        let id = if action == "files" {
            format!(
                "files:{}",
                if arg.is_empty() {
                    ui.get_selected_host().to_string()
                } else {
                    arg.to_owned()
                }
            )
        } else if current.starts_with("files:") {
            current
        } else {
            format!("files:{}", ui.get_selected_host())
        };
        if action == "files" && id != "files:" {
            let mut tools = self.tools.borrow_mut();
            if tools
                .states
                .get("files:")
                .is_some_and(|(m, _)| m.in_progress())
            {
                ui.set_status(
                    "Wait for the dropped selection to finish staging, then choose the host."
                        .into(),
                );
                return;
            }
            if let Some((mut draft, scripts)) = tools.states.remove("files:") {
                let target = &mut tools.states.entry(id.clone()).or_default().0;
                if target.in_progress() || target.adopt_selection(&mut draft).is_err() {
                    tools.states.insert("files:".into(), (draft, scripts));
                    ui.set_status("Finish the current transfer or clear conflicting staged names before adding dropped files.".into());
                    return;
                }
                let summary = target.selection();
                let mut panels: Vec<_> = ui.get_tool_panels().iter().collect();
                if let Some(row) = panels.iter_mut().find(|r| r.id == id) {
                    row.local_path = summary.into();
                } else {
                    panels.push(ToolPanel {
                        id: id.as_str().into(),
                        page: "files".into(),
                        file_protocol: "SFTP".into(),
                        remote_path: ".".into(),
                        local_path: summary.into(),
                        ..ToolPanel::default()
                    });
                }
                panels.retain(|r| r.id != "files:");
                ui.set_tool_panels(ModelRc::from(Rc::new(VecModel::from(panels))));
            }
        }
        self.tool_action(ui, &id, action, arg);
    }
    pub(super) fn script_action(&self, ui: &MainWindow, action: &str, arg: &str) {
        let current = self.tools.borrow().active.clone();
        let id = if action == "scripts" {
            format!(
                "scripts:{}",
                if arg.is_empty() {
                    ui.get_selected_host().to_string()
                } else {
                    arg.to_owned()
                }
            )
        } else if current.starts_with("scripts:") {
            current
        } else {
            format!("scripts:{}", ui.get_selected_host())
        };
        let id = if id == "scripts:" {
            "scripts".to_owned()
        } else {
            id
        };
        self.tool_action(ui, &id, action, arg);
    }
    pub(super) fn tool_task<T: Send + 'static>(
        &self,
        work: impl Future<Output = T> + Send + 'static,
        done: impl FnOnce(&Self, &MainWindow, T) + 'static,
    ) {
        let id = self.tools.borrow().active.clone();
        self.task(work, move |client, ui, result| {
            if !client.tools.borrow().states.contains_key(&id) {
                return;
            }
            client.tool_scope(ui, &id, || done(client, ui, result))
        });
    }
    /// Like `check_chooser`, for the tool that asked.
    pub(super) fn check_file_chooser(&self) {
        self.tool_task(super::chooser_missing(), |_, ui, missing| {
            if missing {
                ui.set_status(super::NO_CHOOSER.into());
            }
        });
    }
    pub(super) fn close_tool(&self, ui: &MainWindow, id: &str) -> bool {
        let blocked = self
            .tools
            .borrow()
            .states
            .get(id)
            .is_some_and(|(m, s)| m.in_progress() || s.in_progress());
        if blocked {
            ui.set_status("Finish the current tool operation before closing this tab.".into());
            return false;
        }
        self.tools.borrow_mut().states.remove(id);
        ui.set_tool_panels(ModelRc::from(Rc::new(VecModel::from(
            ui.get_tool_panels()
                .iter()
                .filter(|r| r.id != id)
                .collect::<Vec<_>>(),
        ))));
        true
    }
    pub(super) fn restore_tool(&self, ui: &MainWindow, page: &str, host: &rs_termix_core::Host) {
        let id = format!("{page}:{}", host.id);
        self.tool_scope(ui, &id, || {
            if page == "files" {
                self.manager.borrow_mut().restore(host.clone());
                ui.set_file_target(
                    format!("{}@{}:{}", host.username, host.address, host.port).into(),
                );
                let store = self.store.clone();
                let saved = host.clone();
                self.tool_task(
                    async move { store.list_bookmarks(&saved).await },
                    |_, ui, result| match result {
                        Ok(bookmarks) => ui.set_bookmarks(super::rows(
                            bookmarks.into_iter().map(Into::into).collect(),
                        )),
                        Err(_) => {
                            ui.set_status("Could not load saved folders for this host.".into())
                        }
                    },
                );
            } else {
                self.scripts.borrow_mut().restore(host.clone());
                let store = self.store.clone();
                let host_for_load = host.clone();
                self.tool_task(
                    async move {
                        Ok::<_, anyhow::Error>((
                            store.list_scripts(&host_for_load).await?,
                            store.list_bookmarks(&host_for_load).await?,
                        ))
                    },
                    |client, ui, result| match result {
                        Ok((items, bookmarks)) => client.restore_scripts_data(ui, items, bookmarks),
                        Err(_) => {
                            client.scripts.borrow_mut().finish_loading();
                            ui.set_status("Could not load saved scripts for this host.".into())
                        }
                    },
                );
                ui.set_script_target(
                    format!(
                        "{} · {}@{}:{}",
                        host.name, host.username, host.address, host.port
                    )
                    .into(),
                );
            }
        });
    }
}
