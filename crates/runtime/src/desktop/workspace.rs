//! Ordered native tabs. Selecting a tab changes pane ownership only; it never opens SSH.
use super::{Client, MainWindow, WorkspaceTab, rows};
use slint::{ComponentHandle, Model};

#[derive(Clone)]
struct Tab {
    id: String,
    page: String,
    title: String,
}
#[derive(Default)]
pub(super) struct Workspace {
    tabs: Vec<Tab>,
    selected: Vec<String>,
}

impl Workspace {
    fn select(&mut self, id: &str, split: bool) {
        if !self.tabs.iter().any(|t| t.id == id) {
            return;
        }
        if !split {
            self.selected = vec![id.into()];
        } else if self.selected.iter().any(|s| s == id) {
            if self.selected.len() == 2 {
                self.selected.retain(|s| s != id);
            }
        } else if self.selected.len() < 2 {
            self.selected.push(id.into());
        } else {
            self.selected[1] = id.into();
        }
    }

    fn forget(&mut self, id: &str) {
        let index = self.tabs.iter().position(|t| t.id == id).unwrap_or(0);
        self.tabs.retain(|t| t.id != id);
        self.selected.retain(|t| t != id);
        if self.selected.is_empty() {
            let next = self
                .tabs
                .get(index.min(self.tabs.len().saturating_sub(1)))
                .map(|t| t.id.clone())
                .unwrap_or_else(|| "dashboard".into());
            self.selected.push(next);
        }
    }
}

impl Client {
    pub(super) fn workspace_toggle_split(&self, ui: &MainWindow) {
        let target = {
            let state = self.workspace.borrow();
            if state.selected.len() == 2 {
                state
                    .selected
                    .first()
                    .cloned()
                    .map(|id| ("workspace-select", id))
            } else {
                state
                    .tabs
                    .iter()
                    .rev()
                    .find(|t| {
                        t.id != "dashboard"
                            && !state.selected.contains(&t.id)
                            && (ui.get_view() != "terminal" || t.page == "terminal")
                    })
                    .map(|t| ("workspace-split", t.id.clone()))
            }
        };
        if let Some((action, id)) = target {
            self.workspace_action(ui, action, &id);
        } else {
            self.duplicate_active_terminal(ui);
        }
    }

    pub(super) fn workspace_refresh(&self, ui: &MainWindow) {
        let mut workspace = self.workspace.borrow_mut();
        for row in ui.get_sessions().iter() {
            if let Some(tab) = workspace.tabs.iter_mut().find(|t| t.id == row.id.as_str()) {
                tab.title = row.title.to_string();
            }
        }
        let tabs: Vec<WorkspaceTab> = workspace
            .tabs
            .iter()
            .filter(|t| t.id != "dashboard")
            .map(|tab| WorkspaceTab {
                id: tab.id.as_str().into(),
                title: tab.title.as_str().into(),
            })
            .collect();
        // Keep the tab widgets (and keyboard/pointer focus) mounted on selection.
        let previous = ui.get_workspace_tabs();
        if previous.row_count() != tabs.len()
            || previous
                .iter()
                .zip(&tabs)
                .any(|(a, b)| a.id != b.id || a.title != b.title)
        {
            ui.set_workspace_tabs(rows(tabs));
        }
    }

    fn workspace_apply(&self, ui: &MainWindow) {
        {
            let state = self.workspace.borrow();
            let first = state
                .selected
                .first()
                .and_then(|id| state.tabs.iter().find(|t| &t.id == id));
            let second = state
                .selected
                .get(1)
                .and_then(|id| state.tabs.iter().find(|t| &t.id == id));
            let page = first.map_or("dashboard", |t| t.page.as_str());
            if ui.get_view() != page && !ui.get_editor_open() {
                ui.set_status("".into());
            }
            ui.set_view(page.into());
            ui.set_workspace_active(first.map_or("dashboard", |t| t.id.as_str()).into());
            ui.set_secondary_view(second.map_or("", |t| t.page.as_str()).into());
            ui.set_workspace_secondary(second.map_or("", |t| t.id.as_str()).into());
            ui.set_split(second.is_some());
            ui.set_active_session(
                first
                    .filter(|t| t.page == "terminal")
                    .map_or("", |t| t.id.as_str())
                    .into(),
            );
            ui.set_secondary_session(
                second
                    .filter(|t| t.page == "terminal")
                    .map_or("", |t| t.id.as_str())
                    .into(),
            );
        }
        self.refresh_terminal_selection(ui);
        self.workspace_refresh(ui);
        ui.window().request_redraw();
    }

    pub(super) fn workspace_open_session(&self, ui: &MainWindow, id: &str, second: bool) {
        {
            let mut state = self.workspace.borrow_mut();
            if !state.tabs.iter().any(|t| t.id == id) {
                state.tabs.push(Tab {
                    id: id.into(),
                    page: "terminal".into(),
                    title: "SSH".into(),
                });
            }
        }
        self.workspace_action(
            ui,
            if second {
                "workspace-split"
            } else {
                "workspace-select"
            },
            id,
        );
    }

    pub(super) fn workspace_forget(&self, ui: &MainWindow, id: &str) {
        {
            let mut state = self.workspace.borrow_mut();
            state.forget(id);
        }
        self.workspace_apply(ui);
    }

    pub(super) fn workspace_action(&self, ui: &MainWindow, action: &str, arg: &str) {
        if action == "workspace-close" {
            let terminal = self
                .workspace
                .borrow()
                .tabs
                .iter()
                .any(|t| t.id == arg && t.page == "terminal");
            if terminal {
                self.session_action(ui, "close-session", arg);
            } else if arg != "dashboard" {
                self.workspace_forget(ui, arg);
            }
            return;
        }
        let mut state = self.workspace.borrow_mut();
        if action == "open-page" {
            let id = if arg == "destinations" { "files" } else { arg };
            let title = match id {
                "dashboard" => "Dashboard",
                "files" => "Files",
                "scripts" => "Scripts",
                "ai" => "AI",
                "account" => "Account",
                "mcp" => "MCP",
                "network" => "Network",
                "docker" => "Docker",
                "projects" => "Projects",
                _ => return,
            };
            if let Some(tab) = state.tabs.iter_mut().find(|t| t.id == id) {
                tab.page = arg.into();
            } else {
                state.tabs.push(Tab {
                    id: id.into(),
                    page: arg.into(),
                    title: title.into(),
                });
            }
            // A tool already shown in a split stays alongside its companion.
            if !state.selected.iter().any(|s| s == id) {
                state.selected = vec![id.into()];
            }
        } else {
            state.select(arg, action == "workspace-split");
        }

        drop(state);
        self.workspace_apply(ui);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn workspace() -> Workspace {
        Workspace {
            tabs: ["dashboard", "ssh-a", "files", "scripts", "ssh-b"]
                .into_iter()
                .map(|id| Tab {
                    id: id.into(),
                    page: if id.starts_with("ssh-") {
                        "terminal"
                    } else {
                        id
                    }
                    .into(),
                    title: id.into(),
                })
                .collect(),
            selected: vec!["ssh-a".into()],
        }
    }
    #[test]
    fn selected_pair_tracks_real_terminal_and_tool_ids_without_reordering() {
        let mut state = workspace();
        state.select("files", true);
        assert_eq!(state.selected, ["ssh-a", "files"]);
        state.select("scripts", true);
        assert_eq!(state.selected, ["ssh-a", "scripts"]);
        state.select("ssh-b", false);
        assert_eq!(state.selected, ["ssh-b"]);
        assert_eq!(
            state.tabs.iter().map(|t| t.id.as_str()).collect::<Vec<_>>(),
            ["dashboard", "ssh-a", "files", "scripts", "ssh-b"]
        );
    }
    #[test]
    fn tool_pairs_toggle_and_close_without_losing_the_remaining_pane() {
        let mut state = workspace();
        state.select("files", false);
        state.select("scripts", true);
        assert_eq!(state.selected, ["files", "scripts"]);
        state.forget("files");
        assert_eq!(state.selected, ["scripts"]);
        state.select("ssh-b", true);
        state.select("scripts", true);
        assert_eq!(state.selected, ["ssh-b"]);
        state.forget("ssh-b");
        assert_eq!(state.selected, ["scripts"]);
        state.select("unknown", true);
        assert_eq!(state.selected, ["scripts"]);
    }
}
