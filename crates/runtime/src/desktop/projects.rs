//! Native project editor. Source revisions and approval tickets stay in the controller.
use super::{
    Client, MainWindow, PlanRow, ProjectField, ProjectsUi,
    dashboard::{clean, duration},
    rows,
};
use crate::projects::{Field, Reply, Request, ToolError, ToolStatus};
use slint::{ComponentHandle, Model};
use std::{
    rc::Rc,
    time::{Duration, Instant},
};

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
    /// Complete output of the last job. The window shows only its end.
    output: String,
    /// Approved command that has started or is about to.
    running: Option<String>,
    checking_tools: bool,
    busy: bool,
    /// What the last plan binds: project, file and revision.
    planned: Option<(String, String, String)>,
    /// Until when the saved plan can be applied.
    valid_until: Option<Instant>,
    clock: Option<Rc<slint::Timer>>,
}
impl State {
    pub(super) fn start(&mut self, action: &str) {
        self.running = Some(action.into());
    }
    /// The running command if it can change infrastructure.
    pub(super) fn changing(&self) -> Option<&'static str> {
        match self.running.as_deref() {
            Some("apply") => Some("apply"),
            Some("run") => Some("run"),
            _ => None,
        }
    }
}

/// Laying out the engine's full 256 KiB twice a second would stall the window.
const SHOWN_OUTPUT: usize = 48 * 1024;

fn shown_output(output: &str) -> String {
    if output.len() <= SHOWN_OUTPUT {
        return output.into();
    }
    let start = output.ceil_char_boundary(output.len() - SHOWN_OUTPUT);
    let tail = &output[start..];
    let tail = tail.split_once('\n').map_or(tail, |(_, rest)| rest);
    format!("[Earlier output hidden. Copy output includes it.]\n{tail}")
}

/// Whether the engine can ask a tool to stop. Elsewhere it lets an apply run on
/// and kills it at its limit. Matches `SIGNALS` in `projects/process.rs`.
pub(super) const CAN_INTERRUPT: bool = cfg!(any(target_os = "linux", target_os = "macos"));

/// What closing the window does to the running command, and the button that does it.
pub(super) fn closing(action: &str, can_interrupt: bool) -> (&'static str, &'static str) {
    match (action, can_interrupt) {
        ("apply", true) => (
            "Closing asks Terraform to stop. In the background, it finishes the changes in progress and saves its state. The remaining changes are not applied. If it is still running after 10 minutes it is forced to stop, which can lose state.",
            "Stop and close",
        ),
        ("apply", false) => (
            "Terraform cannot be interrupted safely on this system. After the window closes, it keeps applying all remaining changes in the background. If it is still running after 10 minutes it is forced to stop, which can lose state.",
            "Close anyway",
        ),
        _ => (
            "Closing stops the playbook. Tasks that already ran are not undone and the remaining tasks are skipped.",
            "Stop and close",
        ),
    }
}

/// The reply's plan, whose own type is private to the engine.
#[derive(serde::Deserialize)]
struct Summary {
    create: usize,
    update: usize,
    replace: usize,
    delete: usize,
    read: usize,
    outputs: usize,
    resources: Vec<Resource>,
}

#[derive(serde::Deserialize)]
struct Resource {
    address: String,
    action: String,
    count: usize,
    attributes: Vec<String>,
}

fn plan_of(reply: &Reply) -> Option<Summary> {
    let plan = serde_json::to_value(reply.plan.as_ref()?).ok()?;
    serde_json::from_value(plan).ok()
}

/// Only files that can be an inventory: hosts, inventory, *.ini and the YAML
/// files of an inventory folder.
fn inventories(files: &[String], playbook: &str) -> Vec<String> {
    files
        .iter()
        .filter(|path| {
            let lower = path.to_lowercase();
            let mut parts: Vec<&str> = lower.split('/').collect();
            let name = parts.pop().unwrap_or_default();
            let (stem, extension) = name.split_once('.').unwrap_or((name, ""));
            path.as_str() != playbook
                && (matches!(stem, "hosts" | "inventory")
                    && matches!(extension, "" | "ini" | "yml" | "yaml")
                    || name.ends_with(".ini")
                    || parts
                        .iter()
                        .any(|p| matches!(*p, "inventory" | "inventories"))
                        && (name.ends_with(".yml") || name.ends_with(".yaml")))
        })
        .cloned()
        .collect()
}

fn show_inventories(ui: &MainWindow, files: &[String], playbook: &str) {
    let found = inventories(files, playbook);
    if ui.get_project_inventory().is_empty() && found.len() == 1 {
        ui.set_project_inventory(found[0].as_str().into());
    }
    ui.set_project_inventories(rows(found.into_iter().map(Into::into).collect()));
}

fn resource_name(row: &Resource) -> String {
    let address: String = clean(&row.address).chars().take(300).collect();
    if row.count > 1 {
        format!("{address} ×{}", row.count)
    } else {
        address
    }
}

fn counted(plan: &Summary, action: &str) -> usize {
    let found = plan.resources.iter().filter(|r| r.action == action);
    found.map(|r| r.count).sum()
}

fn totals(plan: &Summary) -> String {
    let mut parts = vec![
        format!("{} to add", plan.create),
        format!("{} to change", plan.update),
        format!("{} to destroy", plan.delete),
    ];
    for (count, words) in [
        (plan.replace, "to replace"),
        (plan.read, "to read"),
        (counted(plan, "import"), "to import"),
        (counted(plan, "move"), "to move"),
        (counted(plan, "other"), "to change otherwise"),
    ] {
        if count > 0 {
            parts.push(format!("{count} {words}"));
        }
    }
    if plan.outputs > 0 {
        let s = if plan.outputs == 1 { "" } else { "s" };
        parts.push(format!("{} output{s} change", plan.outputs));
    }
    parts.join(", ")
}

/// Deletions first, then replacements.
fn plan_rows(plan: &Summary) -> Vec<PlanRow> {
    let mut resources: Vec<&Resource> = plan.resources.iter().collect();
    resources.sort_by_key(|r| match r.action.as_str() {
        "delete" => 0,
        "replace" => 1,
        "read" => 3,
        _ => 2,
    });
    resources
        .into_iter()
        .map(|row| {
            let (word, tone) = match row.action.as_str() {
                "create" => ("+ add", 3),
                "update" => ("~ change", 0),
                "replace" => ("± replace", 2),
                "delete" => ("- destroy", 1),
                "read" => ("< read", 0),
                "import" => ("↓ import", 0),
                "move" => ("→ move", 0),
                _ => ("? other", 2),
            };
            PlanRow {
                word: word.into(),
                name: resource_name(row).into(),
                attributes: clean(&row.attributes.join(", ")).into(),
                tone,
            }
        })
        .collect()
}

/// The question before Apply. Every count comes from the plan's resources.
fn apply_sentence(plan: &Summary) -> String {
    let list = |action: &str| {
        let names: Vec<String> = plan
            .resources
            .iter()
            .filter(|r| r.action == action)
            .map(resource_name)
            .collect();
        let more = names.len().saturating_sub(20);
        let mut text = names.into_iter().take(20).collect::<Vec<_>>().join(", ");
        if more > 0 {
            text.push_str(&format!(", and {more} more"));
        }
        text
    };
    let mut parts = vec![
        format!("Adds {}", plan.create),
        format!("changes {}", plan.update),
    ];
    if plan.replace > 0 {
        parts.push(format!("replaces {}: {}", plan.replace, list("replace")));
    }
    let imported = counted(plan, "import");
    if imported > 0 {
        parts.push(format!("imports {imported}"));
    }
    let moved = counted(plan, "move");
    if moved > 0 {
        parts.push(format!("moves {moved}"));
    }
    let other = counted(plan, "other");
    if other > 0 {
        parts.push(format!("changes {other} otherwise: {}", list("other")));
    }
    parts.push(if plan.delete > 0 {
        format!("destroys {}: {}", plan.delete, list("delete"))
    } else {
        "destroys nothing".into()
    });
    let mut text = String::new();
    for part in parts {
        if !text.is_empty() {
            text.push_str(if text.contains(':') { "; " } else { ", " });
        }
        text.push_str(&part);
    }
    text.push('.');
    if plan.outputs > 0 {
        let s = if plan.outputs == 1 { "" } else { "s" };
        text.push_str(&format!(" Changes {} output value{s}.", plan.outputs));
    }
    format!("{text} This changes real infrastructure and cannot be undone automatically.")
}

/// As [`clean`], but the line breaks stay.
fn clean_lines(text: &str) -> String {
    text.split('\n').map(clean).collect::<Vec<_>>().join("\n")
}

/// Select the open file in the list, also after another one could not be opened.
fn show_open_file(ui: &MainWindow) {
    let (files, open) = (ui.get_project_files(), ui.get_project_file());
    let index = files.iter().position(|file| file == open);
    ui.set_project_index(index.map_or(-1, |i| i as i32));
}

/// The engine clones every source that is not an absolute path.
pub(super) fn clones(source: &str) -> bool {
    let source = source.trim();
    !source.is_empty() && !std::path::Path::new(source).is_absolute()
}

fn tool_summary(tools: &[ToolStatus]) -> String {
    tools
        .iter()
        .map(|tool| {
            let name = match tool.name.as_str() {
                "terraform" => "Terraform",
                "ansible-playbook" => "Ansible",
                "git" => "Git",
                other => other,
            };
            format!("{name} {}", if tool.found { "found" } else { "not found" })
        })
        .collect::<Vec<_>>()
        .join("  ·  ")
}

impl Client {
    pub(super) fn install_projects(&self, ui: &MainWindow) {
        let pane = ui.global::<ProjectsUi>();
        pane.on_clones(|source| clones(&source));
        pane.on_action(self.handler(|client, ui, _, name, arg| {
            client.action(ui, &format!("project-{name}"), arg);
        }));
    }
    pub(super) fn project_action(&self, ui: &MainWindow, action: &str, arg: &str) {
        match action {
            "project-stop" => return self.project_stop(ui),
            "project-tools" => return self.project_tools(ui),
            "project-copy-output" => {
                let output = self.project_state.borrow().output.clone();
                return self.copy(ui, output);
            }
            _ => {}
        }
        if action == "project-open" {
            ui.invoke_navigate("projects".into());
            self.project_tools(ui);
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
                if choice.is_none() {
                    client.check_chooser(|ui, text| ui.set_project_detail(text.into()));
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
        if action == "project-trust-cancel" {
            ui.global::<ProjectsUi>().set_trust_ask("".into());
            return;
        }
        if action == "project-trust-confirm" || action == "project-revoke" {
            let request = Request {
                action: "trust".into(),
                project: self.project_state.borrow().project.clone(),
                on: action == "project-trust-confirm",
                ..Default::default()
            };
            return self.project_request(ui, request);
        }
        if action == "project-run" && !ui.get_project_trust() {
            return self.ask_trust(ui, arg);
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
        let planned = state.planned.clone();
        match action {
            "project-open" => request.action = "recent".into(),
            "project-connect" | "project-read" => {
                if dirty {
                    if action == "project-read" {
                        show_open_file(ui);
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
                if request.file.ends_with(".yaml") || request.file.ends_with(".yml") {
                    request.inventory = ui.get_project_inventory().to_string();
                    request.limit = ui.get_project_limit().to_string();
                    request.tags = ui.get_project_tags().to_string();
                }
            }
            "project-apply-review" => {
                if dirty {
                    ui.set_project_detail(
                        "Review and save your draft before running commands.".into(),
                    );
                    return;
                }
                let Some((project, file, revision)) = planned else {
                    return;
                };
                (request.project, request.file, request.revision) = (project, file, revision);
                request.action = "apply".into();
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
    fn ask_trust(&self, ui: &MainWindow, action: &str) {
        let pane = ui.global::<ProjectsUi>();
        let terraform = matches!(action, "preview" | "init" | "validate" | "plan");
        let what = if terraform {
            "Planning runs code from this folder on the computer running rs-termix with your permissions: Terraform providers, modules and data sources."
        } else {
            "This runs code from this folder on the computer running rs-termix with your permissions: playbooks, inventory scripts and plugins."
        };
        let folder = clean(&self.project_state.borrow().connected);
        pane.set_trust_text(
            format!("{what} rs-termix does not sandbox it. Only continue if you know where the project came from.\n\n{folder}")
                .into(),
        );
        pane.set_trust_verb(
            match action {
                "preview" | "plan" => "Trust and plan".to_owned(),
                "check" | "syntax" => "Trust and check".to_owned(),
                "run" => "Trust and run".to_owned(),
                other => format!("Trust and {other}"),
            }
            .into(),
        );
        pane.set_trust_ask(action.into());
    }

    /// Forget the last plan: it can no longer be applied.
    fn drop_plan(&self, ui: &MainWindow) {
        let pane = ui.global::<ProjectsUi>();
        let mut state = self.project_state.borrow_mut();
        state.planned = None;
        state.valid_until = None;
        state.clock = None;
        pane.set_apply_offered(false);
    }

    /// The time left to apply, while the page can be seen.
    fn show_validity(&self, ui: &MainWindow) {
        let Some(until) = self.project_state.borrow().valid_until else {
            return;
        };
        if ui.get_window_hidden() {
            return;
        }
        let pane = ui.global::<ProjectsUi>();
        let left = until.saturating_duration_since(Instant::now()).as_secs();
        let text = match left {
            0 => "This plan expired or was used. Plan again to apply.".to_owned(),
            1..60 => "Valid for less than 1 min".to_owned(),
            _ => format!("Valid for {} min", left / 60),
        };
        pane.set_apply_expired(left == 0);
        pane.set_apply_valid(text.into());
    }

    /// The job in the editor's place: its phase, then what the plan changes.
    fn show_run(&self, ui: &MainWindow, request: &Request, reply: &Reply) {
        let pane = ui.global::<ProjectsUi>();
        let action = if reply.action.is_empty() {
            request.action.as_str()
        } else {
            reply.action.as_str()
        };
        let file = if reply.file.is_empty() {
            request.file.as_str()
        } else {
            reply.file.as_str()
        };
        let name = match action {
            "preview" => "plan",
            "syntax" => "syntax check",
            other => other,
        };
        pane.set_run_title(clean(&format!("{name} {file}")).into());
        pane.set_run_detail(clean(&reply.detail).into());
        let failed = reply.detail.starts_with("Failed.") || reply.detail.starts_with("Cancelled.");
        pane.set_run_failed(failed);
        if reply.running {
            pane.set_phase(clean(&reply.phase).into());
            if !ui.get_window_hidden() {
                pane.set_elapsed(duration(reply.elapsed).into());
            }
            pane.set_planned(false);
            pane.set_apply_offered(false);
            pane.set_output_open(false);
            return;
        }
        let Some(plan) = plan_of(reply).filter(|_| !failed) else {
            pane.set_planned(false);
            pane.set_apply_offered(false);
            return;
        };
        pane.set_planned(true);
        let changes = !plan.resources.is_empty() || plan.outputs > 0;
        pane.set_totals(if changes {
            totals(&plan).into()
        } else {
            "No changes. Your infrastructure matches the configuration.".into()
        });
        pane.set_resources(rows(plan_rows(&plan)));
        let offered = matches!(action, "preview" | "plan") && changes && reply.valid_for > 0;
        pane.set_apply_offered(offered);
        if !offered {
            return;
        }
        let project = if reply.project.is_empty() {
            request.project.clone()
        } else {
            reply.project.clone()
        };
        let revision = if reply.revision.is_empty() {
            request.revision.clone()
        } else {
            reply.revision.clone()
        };
        let timer = Rc::new(slint::Timer::default());
        let client = self.clone();
        timer.start(
            slint::TimerMode::Repeated,
            Duration::from_secs(5),
            move || {
                if let Some(ui) = client.ui.upgrade()
                    && ui.invoke_page_shown("projects".into())
                {
                    client.show_validity(&ui);
                }
            },
        );
        {
            let mut state = self.project_state.borrow_mut();
            state.planned = Some((project, file.to_owned(), revision));
            state.valid_until = Some(Instant::now() + Duration::from_secs(reply.valid_for));
            state.clock = Some(timer);
        }
        self.show_validity(ui);
    }

    fn project_tools(&self, ui: &MainWindow) {
        if std::mem::replace(&mut self.project_state.borrow_mut().checking_tools, true) {
            return;
        }
        ui.set_project_checking_tools(true);
        let service = self.projects.clone();
        self.task(
            async move { service.preflight().await },
            |this, ui, tools| {
                this.project_state.borrow_mut().checking_tools = false;
                ui.set_project_checking_tools(false);
                this.project_show_tools(ui, &tools);
            },
            |this, ui| {
                this.project_state.borrow_mut().checking_tools = false;
                ui.set_project_checking_tools(false);
            },
        );
    }
    pub(super) fn project_show_tools(&self, ui: &MainWindow, tools: &[ToolStatus]) {
        let missing = |name: &str| tools.iter().any(|tool| tool.name == name && !tool.found);
        ui.set_project_no_terraform(missing("terraform"));
        ui.set_project_no_ansible(missing("ansible-playbook"));
        ui.set_project_no_git(missing("git"));
        ui.set_project_tool_status(tool_summary(tools).into());
    }
    fn project_stop(&self, ui: &MainWindow) {
        // The property is set only once the job id is known.
        if ui.get_project_running().is_empty() || ui.get_project_stopping() {
            return;
        }
        ui.set_project_stopping(true);
        let service = self.projects.clone();
        let job = self.project_state.borrow().job.clone();
        self.task(
            async move { service.cancel(&job).await },
            |_, ui, result| {
                // The status poll reports the end of the job.
                if ui.get_project_running().is_empty() {
                    return;
                }
                match result {
                    Ok(reply) if reply.running => ui.set_project_detail(reply.detail.into()),
                    Ok(_) => {}
                    Err(error) => {
                        ui.set_project_stopping(false);
                        ui.set_project_detail(error.to_string().into());
                    }
                }
            },
            |_, ui| ui.set_project_stopping(false),
        );
    }
    fn project_output(&self, ui: &MainWindow, output: String) {
        let mut state = self.project_state.borrow_mut();
        if state.output != output {
            ui.set_project_output(shown_output(&output).into());
            state.output = output;
        }
    }
    fn project_stopped(&self, ui: &MainWindow) {
        self.project_state.borrow_mut().running = None;
        ui.set_project_running("".into());
        ui.set_project_stopping(false);
        // The warning describes a job that has ended.
        ui.set_close_warning("".into());
        // A hidden window may have stayed only for this command.
        self.connections_changed(ui);
    }
    fn project_request(&self, ui: &MainWindow, request: Request) {
        if !request.ticket.is_empty() && request.action != "save" {
            self.project_state.borrow_mut().start(&request.action);
        }
        self.project_state.borrow_mut().busy = true;
        ui.set_project_busy(true);
        let service = self.projects.clone();
        let sent = request.clone();
        let polled = request.action == "status";
        self.task(
            async move { service.request(request).await },
            move |this, ui, result| {
                this.project_state.borrow_mut().busy = false;
                ui.set_project_busy(false);
                match result {
                    Ok(reply) => this.project_reply(ui, sent, reply),
                    Err(error) => {
                        this.project_stopped(ui);
                        if let Some(failed) = error.downcast_ref::<ToolError>() {
                            this.project_output(ui, failed.output.clone());
                            ui.set_project_show_output(!failed.output.is_empty());
                        }
                        this.project_state.borrow_mut().pending = None;
                        ui.global::<ProjectsUi>().set_trust_ask("".into());
                        if ui.get_project_show_output() {
                            let pane = ui.global::<ProjectsUi>();
                            pane.set_run_detail(clean_lines(&error.to_string()).into());
                            pane.set_run_failed(true);
                        }
                        // A file that could not be read is not open.
                        show_open_file(ui);
                        ui.set_project_review("".into());
                        ui.set_project_detail(error.to_string().into());
                    }
                }
            },
            move |this, ui| this.project_lost(ui, polled),
        );
    }
    /// A request ended without an answer.
    pub(super) fn project_lost(&self, ui: &MainWindow, polled: bool) {
        // A lost poll says nothing about the job, which runs on: ask again.
        if polled {
            self.project_poll(ui);
            return;
        }
        self.project_state.borrow_mut().busy = false;
        ui.set_project_busy(false);
        // Nothing polls the job, as after a refused request.
        self.project_stopped(ui);
    }
    /// Ask for the state of the running job in half a second.
    fn project_poll(&self, ui: &MainWindow) {
        self.project_state.borrow_mut().busy = true;
        ui.set_project_busy(true);
        let job = self.project_state.borrow().job.clone();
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
    pub(super) fn project_reply(&self, ui: &MainWindow, mut request: Request, mut reply: Reply) {
        if request.action == "trust" {
            let pane = ui.global::<ProjectsUi>();
            ui.set_project_trust(reply.trusted);
            let pending = pane.get_trust_ask();
            pane.set_trust_ask("".into());
            if reply.trusted && !pending.is_empty() {
                self.project_action(ui, "project-run", &pending);
            }
            return;
        }
        if matches!(request.action.as_str(), "connect" | "read") {
            ui.set_project_trust(reply.trusted);
        }
        if matches!(request.action.as_str(), "connect" | "save") {
            self.drop_plan(ui);
        }
        // A review reply asks; it is not a job.
        if reply.ticket.is_empty()
            && (request.action == "status" && !reply.job.is_empty() || reply.running)
        {
            self.show_run(ui, &request, &reply);
        }
        let started = reply.running && request.action != "status";
        if started {
            ui.set_project_running(request.action.as_str().into());
            ui.set_project_running_name(crate::projects::command(&request.action).into());
            ui.set_project_stopping(false);
        } else if !reply.running {
            self.project_stopped(ui);
        }
        if started || matches!(request.action.as_str(), "status" | "connect" | "read") {
            self.project_output(ui, std::mem::take(&mut reply.output));
        }
        if started {
            ui.set_project_show_output(true);
        } else if matches!(request.action.as_str(), "connect" | "read" | "inspect") {
            // These update the editor, which the output would cover.
            ui.set_project_show_output(false);
        }
        let plan = plan_of(&reply);
        let mut state = self.project_state.borrow_mut();
        let listed: String = if reply.plan.is_some() {
            String::new()
        } else {
            reply
                .changes
                .iter()
                .map(|c| format!("\n{}  {}", c.action, c.name))
                .collect()
        };
        ui.set_project_detail(clean_lines(&format!("{}{listed}", reply.detail)).into());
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
            ui.set_project_inventory("".into());
            ui.set_project_limit("all".into());
            ui.set_project_tags("".into());
            ui.set_project_fields(rows(vec![]));
            ui.set_project_source(reply.source.into());
            ui.set_project_branch("".into());
            show_inventories(ui, &reply.files, "");
            ui.set_project_files(rows(reply.files.into_iter().map(Into::into).collect()));
            ui.set_project_index(-1);
            ui.set_project_review("".into());
        } else if request.action == "read" || request.action == "save" && reply.ticket.is_empty() {
            if request.action == "read" {
                state.job.clear();
                let files: Vec<String> = ui.get_project_files().iter().map(Into::into).collect();
                show_inventories(ui, &files, &request.file);
            }
            state.saved = reply.text.clone();
            state.revision = reply.revision;
            state.pending = None;
            ui.set_project_file(request.file.clone().into());
            show_open_file(ui);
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
            state.fields = std::mem::take(&mut reply.fields);
        }
        if !reply.ticket.is_empty() {
            request.ticket = std::mem::take(&mut reply.ticket);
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
            let pane = ui.global::<ProjectsUi>();
            let folder = clean(&state.connected);
            let file = clean(&request.file);
            let (title, verb) = match request.action.as_str() {
                "apply" => (
                    format!("Apply this plan to {folder}?"),
                    "Apply plan".to_owned(),
                ),
                "run" => (
                    format!("Run the playbook {file}?"),
                    "Run playbook".to_owned(),
                ),
                "check" => (
                    format!("Check the playbook {file}?"),
                    "Run check".to_owned(),
                ),
                "syntax" => (
                    format!("Check the syntax of {file}?"),
                    "Run syntax check".to_owned(),
                ),
                "save" => (String::new(), "Save file".to_owned()),
                other => (format!("Run terraform {other}?"), format!("Run {other}")),
            };
            pane.set_question_title(title.into());
            pane.set_question_verb(verb.into());
            pane.set_question_danger(matches!(request.action.as_str(), "apply" | "run"));
            let mut gone = Vec::new();
            if request.action == "apply"
                && let Some(plan) = plan
            {
                summary = apply_sentence(&plan);
                gone = plan_rows(&plan)
                    .into_iter()
                    .filter(|r| r.tone == 1 || r.word == "± replace")
                    .take(200)
                    .map(|r| {
                        let word = if r.tone == 1 { "destroy" } else { "replace" };
                        format!("{word} {}", r.name).into()
                    })
                    .collect();
            }
            pane.set_question_items(rows(gone));
            ui.set_project_review(clean_lines(&summary).into());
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
            drop(state);
            self.project_poll(ui);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn long_output_keeps_whole_lines_from_the_end() {
        assert_eq!(shown_output("a\nb"), "a\nb");
        let long: String = (0..20_000).map(|i| format!("é line {i}\n")).collect();
        let shown = shown_output(&long);
        assert!(shown.len() < SHOWN_OUTPUT + 100);
        assert!(shown.starts_with("[Earlier output hidden"));
        assert!(shown.lines().nth(1).unwrap().starts_with("é line "));
        assert!(shown.ends_with("é line 19999\n"));
    }

    #[test]
    fn closing_during_an_apply_is_described_for_each_system() {
        let (text, button) = closing("apply", true);
        assert!(text.contains("asks Terraform to stop") && text.contains("10 minutes"));
        assert_eq!(button, "Stop and close");
        let (text, button) = closing("apply", false);
        assert!(text.contains("cannot be interrupted") && text.contains("all remaining"));
        assert!(text.contains("10 minutes") && !text.contains("asks Terraform"));
        assert_eq!(button, "Close anyway");
        assert!(closing("run", true).0.contains("playbook"));
    }

    #[test]
    fn only_repositories_need_git() {
        let root = std::env::temp_dir();
        assert!(!clones("") && !clones(root.to_str().unwrap()));
        assert!(clones("owner/repo") && clones("https://github.com/owner/repo"));
    }

    #[test]
    fn only_infrastructure_changes_hold_the_window_open() {
        let mut state = State::default();
        assert_eq!(state.changing(), None);
        for (action, expected) in [
            ("plan", None),
            ("check", None),
            ("apply", Some("apply")),
            ("run", Some("run")),
        ] {
            state.running = Some(action.into());
            assert_eq!(state.changing(), expected);
        }
    }
}
