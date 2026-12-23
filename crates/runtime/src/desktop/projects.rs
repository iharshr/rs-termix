//! Native project editor. Source revisions and approval tickets stay in the controller.
use super::{Client, MainWindow, ProjectField, rows};
use crate::projects::{Field, Reply, Request};
use slint::Model;

#[derive(Default)]
pub(super) struct State {
    project: String,
    connected: String,
    picked_file: Option<String>,
    revision: String,
    saved: String,
    fields: Vec<Field>,
    pending: Option<Request>,
    job: String,
    busy: bool,
}
impl Client {
    pub(super) fn project_action(&self, ui: &MainWindow, action: &str, arg: &str) {
        if action == "project-open" {
            ui.invoke_navigate("projects".into());
            // Preserve the last result and any open review when returning from chat.
            if self.project_state.borrow().busy || !self.project_state.borrow().project.is_empty() {
                return;
            }
        } else if self.project_state.borrow().busy {
            return;
        }
        if action == "project-discard" {
            self.project_state.borrow_mut().busy = true;
            ui.set_project_busy(true);
            let client = self.clone();
            slint::spawn_local(async move {
                let answer = rfd::AsyncMessageDialog::new()
                    .set_title("Discard project draft?")
                    .set_description("Restore the last saved source and clear the pending review?")
                    .set_buttons(rfd::MessageButtons::OkCancel)
                    .show()
                    .await;
                client.project_state.borrow_mut().busy = false;
                if let Some(ui) = client.ui.upgrade() {
                    ui.set_project_busy(false);
                    if answer == rfd::MessageDialogResult::Ok {
                        let mut state = client.project_state.borrow_mut();
                        state.pending = None;
                        ui.set_project_text(state.saved.clone().into());
                        ui.set_project_review("".into());
                        drop(state);
                        client.project_action(&ui, "project-inspect", "");
                    }
                }
            })
            .expect("Slint UI thread");
            return;
        }
        if matches!(action, "project-folder" | "project-picker") {
            self.project_state.borrow_mut().busy = true;
            ui.set_project_busy(true);
            let client = self.clone();
            let folder = action == "project-folder";
            slint::spawn_local(async move {
                let picker = rfd::AsyncFileDialog::new();
                let choice = if folder {
                    picker.pick_folder().await
                } else {
                    picker
                        .add_filter("Infrastructure", &["tf", "tfvars", "yml", "yaml", "ini"])
                        .pick_file()
                        .await
                };
                client.project_state.borrow_mut().busy = false;
                if let Some(ui) = client.ui.upgrade() {
                    ui.set_project_busy(false);
                }
                if let (Some(choice), Some(ui)) = (choice, client.ui.upgrade()) {
                    client.project_state.borrow_mut().picked_file = if folder {
                        None
                    } else {
                        choice
                            .path()
                            .file_name()
                            .map(|s| s.to_string_lossy().into_owned())
                    };
                    let path = if folder {
                        choice.path()
                    } else {
                        choice.path().parent().unwrap_or(choice.path())
                    };
                    client.project_state.borrow_mut().pending = None;
                    ui.set_project_review("".into());
                    ui.set_project_source(path.to_string_lossy().into_owned().into());
                    ui.set_project_branch("".into());
                    // Picking a path does not open or execute it.
                }
            })
            .expect("Slint UI thread");
            return;
        }
        if action == "project-cancel" {
            self.project_state.borrow_mut().pending = None;
            ui.set_project_review("".into());
            return;
        }
        if action == "project-field" {
            let Some((index, value)) = arg.split_once('\n') else {
                return;
            };
            let Some(field) = index
                .parse::<usize>()
                .ok()
                .and_then(|i| self.project_state.borrow().fields.get(i).cloned())
            else {
                return;
            };
            if field.kind == "block" {
                return;
            }
            let current = ui.get_project_text().to_string();
            let mut lines: Vec<String> = current.split_inclusive('\n').map(str::to_owned).collect();
            let Some(line) = field.line.checked_sub(1).and_then(|i| lines.get_mut(i)) else {
                return;
            };
            let original = format!("{}{}{}", field.prefix, field.value, field.suffix);
            if line.trim_end_matches(['\r', '\n']) != original {
                ui.set_project_detail(
                    "Source changed: refresh the form before editing this field.".into(),
                );
                return;
            }
            let ending = if line.ends_with("\r\n") {
                "\r\n"
            } else if line.ends_with('\n') {
                "\n"
            } else {
                ""
            };
            *line = format!("{}{}{}{}", field.prefix, value, field.suffix, ending);
            ui.set_project_text(lines.concat().into());
            if let Ok(index) = index.parse::<usize>() {
                if let Some(current) = self.project_state.borrow_mut().fields.get_mut(index) {
                    current.value = value.to_owned();
                }
                ui.get_project_fields().set_row_data(
                    index,
                    ProjectField {
                        label: field.label.into(),
                        value: value.into(),
                        block: false,
                    },
                );
            }
            self.project_state.borrow_mut().pending = None;
            ui.set_project_review("".into());
            return;
        }
        let state = self.project_state.borrow();
        let dirty = ui.get_project_text().as_str() != state.saved;
        let mut request = Request {
            project: state.project.clone(),
            file: ui.get_project_file().to_string(),
            revision: state.revision.clone(),
            ..Default::default()
        };
        match action {
            "project-open" => request.action = "recent".into(),
            "project-connect" | "project-read" => {
                if dirty {
                    if action == "project-read" {
                        let files = ui.get_project_files();
                        let current = ui.get_project_file();
                        let index = (0..files.row_count())
                            .find(|i| files.row_data(*i).is_some_and(|f| f == current));
                        ui.set_project_index(index.map_or(-1, |i| i as i32));
                    }
                    ui.set_project_detail(
                        "Save this draft before opening another file or project.".into(),
                    );
                    return;
                }
                if action == "project-connect" {
                    request.action = "connect".into();
                    request.source = ui.get_project_source().to_string();
                    request.branch = ui.get_project_branch().to_string();
                } else {
                    request.action = "read".into();
                    request.file = arg.into();
                }
            }
            "project-inspect" | "project-save" => {
                request.action = if action == "project-save" {
                    "save"
                } else {
                    "inspect"
                }
                .into();
                request.text = ui.get_project_text().to_string();
            }
            "project-run" => {
                if dirty {
                    ui.set_project_detail(
                        "Review and save your draft before running commands.".into(),
                    );
                    return;
                }
                request.action = arg.into();
                request.trusted = ui.get_project_trust();
                if request.file.ends_with(".yaml") || request.file.ends_with(".yml") {
                    request.inventory = ui.get_project_inventory().to_string();
                    request.limit = ui.get_project_limit().to_string();
                    request.tags = ui.get_project_tags().to_string();
                }
            }
            "project-ai" => {
                request.action = "ai".into();
                request.job = state.job.clone();
            }
            "project-approve" => {
                let Some(pending) = state.pending.clone() else {
                    return;
                };
                if pending.text != ui.get_project_text().as_str() && pending.action == "save"
                    || pending.action != "save"
                        && (dirty
                            || pending.trusted != ui.get_project_trust()
                            || ((pending.file.ends_with(".yaml")
                                || pending.file.ends_with(".yml"))
                                && (pending.inventory != ui.get_project_inventory().as_str()
                                    || pending.limit != ui.get_project_limit().as_str()
                                    || pending.tags != ui.get_project_tags().as_str())))
                {
                    ui.set_project_detail("Options changed. Request a fresh review.".into());
                    return;
                }
                request = pending;
            }
            _ => return,
        }
        drop(state);
        self.project_request(ui, request);
    }
    fn project_request(&self, ui: &MainWindow, request: Request) {
        self.project_state.borrow_mut().busy = true;
        ui.set_project_busy(true);
        let service = self.projects.clone();
        let sent = request.clone();
        self.task(
            async move { service.request(request).await },
            move |this, ui, result| {
                this.project_state.borrow_mut().busy = false;
                ui.set_project_busy(false);
                match result {
                    Ok(reply) => this.project_reply(ui, sent, reply),
                    Err(error) => {
                        this.project_state.borrow_mut().pending = None;
                        ui.set_project_review("".into());
                        ui.set_project_detail(error.to_string().into());
                    }
                }
            },
        );
    }
    fn project_reply(&self, ui: &MainWindow, mut request: Request, reply: Reply) {
        let mut state = self.project_state.borrow_mut();
        ui.set_project_detail(
            format!(
                "{}{}",
                reply.detail,
                reply
                    .changes
                    .iter()
                    .map(|c| format!("\n{}  {}", c.action, c.name))
                    .collect::<String>()
            )
            .into(),
        );
        if request.action == "recent" {
            ui.set_project_recent(rows(reply.recent.into_iter().map(Into::into).collect()));
        }
        if request.action == "connect" {
            state.project = reply.project;
            state.connected = reply.source.clone();
            state.saved.clear();
            state.revision.clear();
            state.fields.clear();
            state.pending = None;
            state.job.clear();
            ui.set_project_text("".into());
            ui.set_project_before("".into());
            ui.set_project_file("".into());
            ui.set_project_trust(false);
            ui.set_project_inventory("".into());
            ui.set_project_limit("all".into());
            ui.set_project_tags("".into());
            ui.set_project_fields(rows(vec![]));
            ui.set_project_source(reply.source.into());
            ui.set_project_branch("".into());
            ui.set_project_inventories(rows(
                reply
                    .files
                    .iter()
                    .filter(|f| f.ends_with(".ini") || f.ends_with(".yaml") || f.ends_with(".yml"))
                    .cloned()
                    .map(Into::into)
                    .collect(),
            ));
            ui.set_project_files(rows(reply.files.into_iter().map(Into::into).collect()));
            ui.set_project_index(-1);
            ui.set_project_review("".into());
        } else if request.action == "read" || request.action == "save" && reply.ticket.is_empty() {
            if request.action == "read" {
                state.job.clear();
                let files = ui.get_project_files();
                let selected = (0..files.row_count()).find(|i| {
                    files
                        .row_data(*i)
                        .is_some_and(|f| f.as_str() == request.file)
                });
                ui.set_project_index(selected.map_or(-1, |i| i as i32));
                ui.set_project_inventories(rows(
                    (0..files.row_count())
                        .filter_map(|i| files.row_data(i))
                        .filter(|f| {
                            f.as_str() != request.file
                                && (f.ends_with(".ini")
                                    || f.ends_with(".yaml")
                                    || f.ends_with(".yml"))
                        })
                        .collect(),
                ));
            }
            state.saved = reply.text.clone();
            state.revision = reply.revision;
            state.pending = None;
            ui.set_project_file(request.file.clone().into());
            ui.set_project_text(reply.text.clone().into());
            ui.set_project_before(reply.text.into());
            ui.set_project_review("".into());
        }
        if matches!(request.action.as_str(), "read" | "inspect" | "save") {
            ui.set_project_fields(rows(
                reply
                    .fields
                    .iter()
                    .map(|f| ProjectField {
                        label: f.label.clone().into(),
                        value: f.value.clone().into(),
                        block: f.kind == "block",
                    })
                    .collect(),
            ));
            state.fields = reply.fields;
        }
        if !reply.ticket.is_empty() {
            request.ticket = reply.ticket;
            state.pending = Some(request.clone());
            ui.set_project_review_action(request.action.clone().into());
            let risk = match request.action.as_str() {
                "apply" => {
                    "APPLY CHANGES: resource deletion and replacement may destroy data. Review every action below."
                }
                "run" => {
                    "RUN PLAYBOOK: tasks may change or delete remote resources on the inventory targets below."
                }
                "init" => {
                    "INITIALIZE: Terraform may download and execute provider plugins in this directory."
                }
                "save" => {
                    "WRITE FILE: approve replacing the saved source with the draft shown below."
                }
                _ => {
                    "LOCAL COMMAND: trusted project configuration and installed tools execute on this device."
                }
            };
            let mut summary = format!(
                "{}\n\nAction: {}\nProject: {}\nFile: {}\n",
                risk, request.action, state.connected, request.file
            );
            if !request.inventory.is_empty() {
                summary.push_str(&format!(
                    "Inventory: {}\nLimit: {}\nTags: {}\n",
                    request.inventory, request.limit, request.tags
                ));
            }
            summary.push_str(&format!("\n{}\n", reply.detail));
            if !reply.changes.is_empty() {
                summary.push_str("\nREVIEWED ACTIONS (including destructive changes)\n");
                let mut counts = std::collections::BTreeMap::new();
                for change in &reply.changes {
                    if change.action.parse::<u64>().is_err() {
                        *counts.entry(change.action.as_str()).or_insert(0usize) += 1;
                    }
                }
                for (action, count) in counts {
                    summary.push_str(&format!("{action}: {count}\n"));
                }
                for change in &reply.changes {
                    if change.action.parse::<u64>().is_ok() {
                        summary.push_str(&format!(
                            "\n{}: {}",
                            change.name.to_uppercase(),
                            change.action
                        ));
                    } else {
                        summary.push_str(&format!(
                            "\n{}  {}",
                            change.action.to_uppercase(),
                            change.name
                        ));
                    }
                }
            }
            ui.set_project_review(summary.into());
        } else if !reply.job.is_empty() || request.action == "status" {
            if !reply.job.is_empty() {
                state.job = reply.job;
            }
            state.pending = None;
            ui.set_project_review("".into());
        }
        if request.action == "ai" {
            let existing = ui.get_ai_prompt();
            ui.set_ai_prompt(
                if existing.is_empty() {
                    reply.prompt
                } else {
                    format!("{existing}\n\n{}", reply.prompt)
                }
                .into(),
            );
            ui.invoke_navigate("ai".into());
        }
        if request.action == "connect"
            && let Some(file) = state.picked_file.take()
        {
            drop(state);
            self.project_action(ui, "project-read", &file);
            return;
        }
        if reply.running {
            state.busy = true;
            ui.set_project_busy(true);
            let job = state.job.clone();
            let client = self.clone();
            slint::Timer::single_shot(std::time::Duration::from_millis(500), move || {
                if let Some(ui) = client.ui.upgrade() {
                    client.project_request(
                        &ui,
                        Request {
                            action: "status".into(),
                            job,
                            ..Default::default()
                        },
                    );
                }
            });
        }
    }
}
