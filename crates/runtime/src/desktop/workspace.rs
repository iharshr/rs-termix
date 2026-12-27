//! Tab order and the visible group are independent of SSH and per-host tool state.
use super::notice::Notice as _;
use super::{Client, Host, MainWindow, PaneInfo, WorkspaceTab, rows};
use rs_termix_core::{Endpoint, Layout, LayoutTab};
use slint::{ComponentHandle, Model};

#[derive(Clone)]
struct Tab {
    id: String,
    page: String,
    title: String,
    endpoint: Option<Endpoint>,
}

impl Tab {
    fn simple(page: &str) -> Option<Self> {
        let title = match page {
            "dashboard" => "Dashboard",
            "destinations" => "Files",
            "scripts" => "Scripts",
            "account" => "Account",
            "mcp" => "MCP",
            "network" => "Network",
            "docker" => "Docker",
            "projects" => "Projects",
            _ => return None,
        };
        Some(Self {
            id: page.into(),
            page: page.into(),
            title: title.into(),
            endpoint: None,
        })
    }

    fn tool(page: &str, host: &Host) -> Self {
        Self {
            id: format!("{page}:{}", host.id),
            page: page.into(),
            title: host.name.clone(),
            endpoint: Some(host.into()),
        }
    }

    fn terminal(id: &str, host: &Host) -> Self {
        Self {
            id: id.into(),
            page: "terminal".into(),
            title: host.name.clone(),
            endpoint: (!host.id.is_empty()).then(|| host.into()),
        }
    }

    fn saved(&self) -> Option<LayoutTab> {
        Some(match self.page.as_str() {
            "dashboard" => LayoutTab::Dashboard,
            "files" => LayoutTab::Files(self.endpoint.clone()?),
            "scripts" => LayoutTab::Scripts(self.endpoint.clone()?),
            "terminal" => LayoutTab::Terminal(self.endpoint.clone()?),
            "account" => LayoutTab::Account,
            "mcp" => LayoutTab::Mcp,
            "network" => LayoutTab::Network,
            "docker" => LayoutTab::Docker,
            "projects" => LayoutTab::Projects,
            _ => return None,
        })
    }
}

#[derive(Default)]
pub(super) struct Workspace {
    tabs: Vec<Tab>,
    selected: Vec<String>,
    /// The tab that was chosen last: its pane is the one in use.
    current: String,
}

impl Workspace {
    fn select(&mut self, id: &str, split: bool) -> bool {
        if !self.tabs.iter().any(|t| t.id == id) {
            return false;
        }
        if !split {
            self.selected = vec![id.into()];
        } else if self.selected.iter().any(|s| s == id) {
            if self.selected.len() > 1 {
                self.selected.retain(|s| s != id);
            }
        } else if self.selected.len() < 4 {
            self.selected.push(id.into());
        } else {
            return false;
        }
        self.current = id.into();
        true
    }

    fn open(&mut self, tab: Tab) {
        let id = tab.id.clone();
        if let Some(previous) = self.tabs.iter_mut().find(|t| t.id == id) {
            *previous = tab;
        } else {
            self.tabs.push(tab);
        }
        if !self.selected.contains(&id) {
            self.selected = vec![id.clone()];
        }
        self.current = id;
    }

    /// The tab beside `id` in the strip, for a split with a tab that is alone.
    fn neighbor(&self, id: &str) -> Option<String> {
        let index = self.tabs.iter().position(|t| t.id == id)?;
        let other = self.tabs.get(index + 1).or_else(|| {
            let previous = index.checked_sub(1)?;
            self.tabs.get(previous)
        })?;
        Some(other.id.clone())
    }

    /// The tabs that "Close others" or "Close to the right" mean.
    fn others(&self, id: &str, only_right: bool) -> Vec<String> {
        let Some(index) = self.tabs.iter().position(|t| t.id == id) else {
            return vec![];
        };
        let from = if only_right { index + 1 } else { 1 };
        self.tabs
            .iter()
            .skip(from.max(1))
            .filter(|t| t.id != id)
            .map(|t| t.id.clone())
            .collect()
    }

    // Drag indices exclude the pinned Dashboard. Keep live panes in place.
    fn reorder(&mut self, from: usize, to: usize) {
        if from != to
            && from < self.tabs.len().saturating_sub(1)
            && to < self.tabs.len().saturating_sub(1)
        {
            let tab = self.tabs.remove(from + 1);
            self.tabs.insert(to + 1, tab);
        }
    }

    fn forget(&mut self, id: &str) {
        let Some(index) = self.tabs.iter().position(|t| t.id == id) else {
            return;
        };
        if index == 0 {
            return;
        }
        self.tabs.remove(index);
        self.selected.retain(|t| t != id);
        if self.selected.is_empty() {
            self.selected
                .push(self.tabs[index.min(self.tabs.len() - 1)].id.clone());
        }
    }

    fn snapshot(&self) -> (Vec<LayoutTab>, Vec<usize>) {
        let mut ids = vec![];
        let tabs = self
            .tabs
            .iter()
            .filter_map(|tab| {
                let saved = tab.saved()?;
                ids.push(&tab.id);
                Some(saved)
            })
            .collect();
        let mut visible: Vec<_> = self
            .selected
            .iter()
            .filter_map(|id| ids.iter().position(|i| *i == id))
            .collect();
        if visible.is_empty() {
            visible.push(0);
        }
        (tabs, visible)
    }
}

impl Client {
    pub(super) fn workspace_toggle_split(&self, ui: &MainWindow) {
        let target = {
            let state = self.workspace.borrow();
            if state.selected.len() > 1 {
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
            .skip(1)
            .map(|tab| {
                let (marker, state) = self.tab_marker(&tab.id);
                WorkspaceTab {
                    id: tab.id.as_str().into(),
                    title: tab.title.as_str().into(),
                    marker,
                    state: state.into(),
                    terminal: tab.page == "terminal",
                }
            })
            .collect();
        let previous = ui.get_workspace_tabs();
        let same = previous.row_count() == tabs.len()
            && previous.iter().zip(&tabs).all(|(a, b)| a.id == b.id);
        if !same {
            ui.set_workspace_tabs(rows(tabs));
            return;
        }
        // Rows that are kept keep their focus and a drag that is under way.
        for (index, tab) in tabs.into_iter().enumerate() {
            if previous.row_data(index).as_ref() != Some(&tab) {
                previous.set_row_data(index, tab);
            }
        }
    }

    /// What one tab says about itself: the dot and the words.
    fn tab_marker(&self, id: &str) -> (i32, &'static str) {
        if let Some(marker) = self.session_marker(id) {
            return marker;
        }
        if self.tool_busy(id) {
            (3, "Working")
        } else {
            (0, "")
        }
    }

    fn workspace_apply(&self, ui: &MainWindow) {
        {
            let state = self.workspace.borrow();
            let panes: Vec<PaneInfo> = state
                .selected
                .iter()
                .filter_map(|id| {
                    let tab = state.tabs.iter().find(|t| &t.id == id)?;
                    let title = match tab.page.as_str() {
                        "files" => format!("Files · {}", tab.title),
                        "scripts" if tab.endpoint.is_some() => format!("Scripts · {}", tab.title),
                        _ => tab.title.clone(),
                    };
                    Some(PaneInfo {
                        id: id.as_str().into(),
                        page: tab.page.as_str().into(),
                        title: title.into(),
                        ..Default::default()
                    })
                })
                .collect();
            if let Some(first) = panes.first() {
                ui.set_view(first.page.clone());
            }
            let focused = panes
                .iter()
                .position(|pane| pane.page == "terminal")
                .unwrap_or(0);
            ui.set_terminal_index(focused as i32);
            let current = panes
                .iter()
                .position(|pane| pane.id == state.current.as_str())
                .unwrap_or(0);
            ui.set_focused_pane(current as i32);
            self.show_panes(ui, panes);
        }
        self.sync_script_question(ui);
        self.sync_file_question(ui);
        self.refresh_terminal_selection(ui);
        self.network_visible(ui);
        ui.window().request_redraw();
    }

    /// Close these tabs. Those with a running session are asked about first, all at once.
    fn request_close(&self, ui: &MainWindow, ids: Vec<String>) {
        let mut waiting = vec![];
        let mut names = vec![];
        for id in ids {
            match self.live_session(&id) {
                Some(name) => {
                    waiting.push(id);
                    names.push(name.into());
                }
                None => self.workspace_action(ui, "workspace-close", &id),
            }
        }
        *self.closing_tabs.borrow_mut() = waiting;
        ui.set_close_tab_names(rows(names));
    }

    fn tab_action(&self, ui: &MainWindow, action: &str, arg: &str) {
        match action {
            "tab-close" => self.request_close(ui, vec![arg.to_owned()]),
            "tab-close-others" | "tab-close-right" => {
                let ids = self
                    .workspace
                    .borrow()
                    .others(arg, action == "tab-close-right");
                self.request_close(ui, ids);
            }
            "tab-close-confirm" => {
                let ids = std::mem::take(&mut *self.closing_tabs.borrow_mut());
                ui.set_close_tab_names(rows(vec![]));
                for id in ids {
                    self.workspace_action(ui, "workspace-close", &id);
                }
            }
            "tab-close-cancel" => {
                self.closing_tabs.borrow_mut().clear();
                ui.set_close_tab_names(rows(vec![]));
            }
            "tab-duplicate" => self.duplicate_terminal(ui, arg),
            "tab-split-right" | "tab-split-down" => self.split_beside(ui, arg, action),
            _ => {}
        }
    }

    fn split_beside(&self, ui: &MainWindow, id: &str, action: &str) {
        {
            let mut state = self.workspace.borrow_mut();
            let other = if !state.selected.iter().any(|s| s == id) {
                Some(id.to_owned())
            } else if state.selected.len() == 1 {
                state.neighbor(id)
            } else {
                None
            };
            if let Some(other) = other
                && !state.select(&other, true)
            {
                ui.say("Four panes maximum. Shift-click a selected tab to remove it.".into());
                return;
            }
        }
        self.layout_orientation.set(true);
        ui.set_split_vertical(action == "tab-split-down");
        self.workspace_apply(ui);
        // The keys go where the accent is, not to a terminal that was made again.
        self.enter_pane(ui);
    }

    pub(super) fn workspace_open_tool(&self, ui: &MainWindow, page: &str, host: &Host) {
        self.host_used(host);
        self.workspace.borrow_mut().open(Tab::tool(page, host));
        self.workspace_apply(ui);
    }

    pub(super) fn workspace_open_session(&self, ui: &MainWindow, id: &str, second: bool) {
        {
            let mut state = self.workspace.borrow_mut();
            if !state.tabs.iter().any(|t| t.id == id)
                && let Some(tab) = self.sessions.borrow().iter().find(|t| t.id == id)
            {
                state.tabs.push(Tab::terminal(id, &tab.host));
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

    pub(super) fn replace_session_tab(&self, ui: &MainWindow, old: &str, id: &str, host: &Host) {
        {
            let mut state = self.workspace.borrow_mut();
            if let Some(tab) = state.tabs.iter_mut().find(|t| t.id == old) {
                *tab = Tab::terminal(id, host);
            }
            for selected in &mut state.selected {
                if selected == old {
                    *selected = id.into();
                }
            }
        }
        self.workspace_apply(ui);
    }

    pub(super) fn workspace_forget(&self, ui: &MainWindow, id: &str) {
        self.workspace.borrow_mut().forget(id);
        self.workspace_apply(ui);
    }

    pub(super) fn workspace_action(&self, ui: &MainWindow, action: &str, arg: &str) {
        if action.starts_with("tab-") {
            self.tab_action(ui, action, arg);
            return;
        }
        if action == "workspace-close" {
            let page = self
                .workspace
                .borrow()
                .tabs
                .iter()
                .find(|t| t.id == arg)
                .map(|t| t.page.clone());
            match page.as_deref() {
                None | Some("dashboard") => (),
                Some("terminal") => self.session_action(ui, "close-session", arg),
                Some("files" | "scripts") if !self.close_tool(ui, arg) => (),
                _ => self.workspace_forget(ui, arg),
            }
            return;
        }
        if action == "open-page" && arg == "ai" {
            ui.set_ai_open(true);
            return;
        }
        {
            let mut state = self.workspace.borrow_mut();
            if action == "open-page" {
                let Some(tab) = Tab::simple(arg) else {
                    return;
                };
                state.open(tab);
            } else if !state.select(arg, action == "workspace-split") {
                ui.say("Four panes maximum. Shift-click a selected tab to remove it.".into());
                return;
            }
        }
        self.workspace_apply(ui);
        let state = self.workspace.borrow();
        if let Some(i) = state.selected.iter().position(|id| id == arg)
            && state
                .tabs
                .iter()
                .any(|t| t.id == arg && t.page == "terminal")
        {
            ui.invoke_focus_terminal(i as i32);
        }
    }

    pub(super) fn install_workspace(&self, ui: &MainWindow) {
        let controller = self.clone();
        ui.on_tab_move(move |from, to| {
            if let Some(window) = controller.ui.upgrade() {
                controller
                    .workspace
                    .borrow_mut()
                    .reorder(from as usize, to as usize);
                controller.workspace_refresh(&window);
            }
        });
    }

    pub(super) fn layout_snapshot(&self, ui: &MainWindow) -> Layout {
        let (mut tabs, mut visible) = self.workspace.borrow().snapshot();
        tabs.truncate(100);
        visible.retain(|index| *index < tabs.len());
        if visible.is_empty() {
            visible.push(0);
        }
        Layout {
            tabs,
            visible,
            stacked: ui.get_split_vertical(),
            split: ui.get_split_ratio(),
            cross: ui.get_cross_ratio(),
            assistant: ui.get_ai_open(),
        }
    }

    pub(super) fn startup_preference(&self, ui: &MainWindow, enabled: bool) {
        if ui.get_startup_busy() {
            return;
        }
        ui.set_startup_busy(true);
        let previous = ui.get_restore_startup();
        ui.set_restore_startup(enabled);
        let store = self.store.clone();
        let layout = enabled.then(|| self.layout_snapshot(ui));
        let (finished, pending) = tokio::sync::watch::channel(false);
        *self.startup_write.borrow_mut() = Some(pending);
        self.task(
            async move {
                let result = store.save_desktop_startup(enabled, layout.as_ref()).await;
                let _ = finished.send(true);
                result
            },
            move |_, ui, result| {
                ui.set_startup_busy(false);
                if result.is_ok() {
                    ui.set_startup_notice("".into());
                } else {
                    startup_unsaved(ui, previous);
                }
            },
            move |_, ui| {
                ui.set_startup_busy(false);
                startup_unsaved(ui, previous);
            },
        );
    }

    pub(super) fn layouts(&self, ui: &MainWindow, action: &str, name: &str) {
        if ui.get_layout_busy() {
            return;
        }
        let store = self.store.clone();
        let name = name.trim().to_string();
        if action != "layout-list"
            && (name.is_empty() || name.len() > 96 || name.chars().any(char::is_control))
        {
            ui.set_layout_notice("Enter a name up to 96 bytes.".into());
            return;
        }
        ui.set_layout_busy(true);
        ui.set_layout_notice("".into());
        if action == "layout-load" {
            self.task(
                async move {
                    let layout = store.load_layout(&name).await?;
                    Ok::<_, anyhow::Error>((layout, store.list_hosts().await?))
                },
                |this, ui, result| {
                    ui.set_layout_busy(false);
                    match result {
                        Ok((layout, hosts)) => {
                            ui.set_layout_open(false);
                            *this.hosts.borrow_mut() = hosts;
                            this.show_hosts(ui, &ui.get_search());
                            this.restore_layout(ui, layout);
                        }
                        Err(_) => ui.set_layout_notice("Could not load the layout.".into()),
                    }
                },
                |_, ui| ui.set_layout_busy(false),
            );
            return;
        }
        let saving = action == "layout-save";
        let deleting = action == "layout-delete";
        let layout = saving.then(|| self.layout_snapshot(ui));
        self.task(
            async move {
                if let Some(layout) = layout {
                    store.save_layout(&name, &layout).await?;
                } else if deleting {
                    store.delete_layout(&name).await?;
                }
                store.layout_names().await
            },
            move |_, ui, result| {
                ui.set_layout_busy(false);
                match result {
                    Ok(names) => {
                        ui.set_layout_names(rows(names.into_iter().map(Into::into).collect()));
                        if saving || deleting {
                            ui.set_layout_name("".into());
                            ui.set_layout_notice(
                                if saving {
                                    "Layout saved."
                                } else {
                                    "Layout deleted."
                                }
                                .into(),
                            );
                        }
                    }
                    Err(_) => ui.set_layout_notice(
                        "Could not update layouts. You can keep up to 32.".into(),
                    ),
                }
            },
            |_, ui| ui.set_layout_busy(false),
        );
    }

    // Merge without closing live sessions or discarding drafts. A new terminal
    // is a parked tab until its user explicitly chooses Connect.
    pub(super) fn restore_layout(&self, ui: &MainWindow, layout: Layout) {
        let mut remaining = self.workspace.borrow().tabs.clone();
        let mut tabs = vec![];
        let mut ids = vec![];
        let mut skipped = 0;
        for entry in layout.tabs {
            let restored = (|| {
                let host = match &entry {
                    LayoutTab::Files(ep) | LayoutTab::Scripts(ep) | LayoutTab::Terminal(ep) => {
                        Some(self.host(&ep.id).filter(|h| Endpoint::from(h) == *ep)?)
                    }
                    _ => None,
                };
                if let Some(index) = remaining
                    .iter()
                    .position(|t| t.saved().as_ref() == Some(&entry))
                {
                    return Some(remaining.remove(index));
                }
                let tab = match entry {
                    LayoutTab::Import => return None,
                    LayoutTab::Dashboard => Tab::simple("dashboard")?,
                    LayoutTab::Account => Tab::simple("account")?,
                    LayoutTab::Network => Tab::simple("network")?,
                    LayoutTab::Mcp => Tab::simple("mcp")?,
                    LayoutTab::Docker => Tab::simple("docker")?,
                    LayoutTab::Projects => Tab::simple("projects")?,
                    LayoutTab::Terminal(_) => {
                        let host = host?;
                        let id = self.park_terminal(&host)?;
                        Tab::terminal(&id, &host)
                    }
                    LayoutTab::Files(_) | LayoutTab::Scripts(_) => {
                        let page = if matches!(entry, LayoutTab::Files(_)) {
                            "files"
                        } else {
                            "scripts"
                        };
                        let host = host?;
                        let tab = Tab::tool(page, &host);
                        if remaining.iter().chain(&tabs).any(|t| t.id == tab.id) {
                            return None;
                        }
                        self.restore_tool(ui, page, &host);
                        tab
                    }
                };
                Some(tab)
            })();
            if let Some(tab) = restored
                && !tabs.iter().any(|t| t.id == tab.id)
            {
                ids.push(Some(tab.id.clone()));
                tabs.push(tab);
            } else {
                skipped += 1;
                ids.push(None);
            }
        }
        let mut selected: Vec<_> = layout
            .visible
            .iter()
            .filter_map(|&i| ids.get(i).cloned().flatten())
            .collect();
        if selected.is_empty() {
            selected.push("dashboard".into());
        }
        tabs.extend(remaining);
        // Visible entries were mapped before desktop's fixed Dashboard order.
        if let Some(index) = tabs.iter().position(|tab| tab.id == "dashboard") {
            let dashboard = tabs.remove(index);
            tabs.insert(0, dashboard);
        }
        let current = selected.first().cloned().unwrap_or_default();
        *self.workspace.borrow_mut() = Workspace {
            tabs,
            selected,
            current,
        };
        self.layout_orientation.set(true);
        ui.set_split_vertical(layout.stacked);
        ui.set_split_ratio(layout.split);
        ui.set_cross_ratio(layout.cross);
        ui.set_ai_open(layout.assistant);
        self.workspace_apply(ui);
        ui.say(if skipped > 0 {
            format!("Layout restored. Skipped {skipped} missing, changed or unavailable tabs.")
                .into()
        } else {
            "Layout restored.".into()
        });
    }
}

/// The switch goes back to what is stored.
pub(super) fn startup_unsaved(ui: &MainWindow, previous: bool) {
    ui.set_restore_startup(previous);
    ui.set_startup_notice("Could not save startup preference. Try again.".into());
}

#[cfg(test)]
mod tests {
    use super::*;
    fn workspace() -> Workspace {
        let mut state = Workspace::default();
        for page in ["dashboard", "mcp", "network", "account", "projects"] {
            state.open(Tab::simple(page).unwrap());
        }
        state.select("dashboard", false);
        state
    }
    #[test]
    fn selecting_four_reorder_and_close_keep_the_right_ids() {
        let mut state = workspace();
        for id in ["account", "mcp", "network"] {
            assert!(state.select(id, true));
        }
        assert!(!state.select("projects", true));
        state.reorder(2, 0);
        assert_eq!(state.tabs[1].id, "account");
        assert_eq!(state.selected, ["dashboard", "account", "mcp", "network"]);
        assert_eq!(state.snapshot().1, [0, 1, 2, 3]);
        state.forget("mcp");
        state.select("account", true);
        assert_eq!(state.selected, ["dashboard", "network"]);
        state.select("network", false);
        state.forget("network");
        assert_eq!(state.selected, ["projects"]);
    }
    #[test]
    fn snapshots_keep_host_scopes_and_skip_quick_connect() {
        let mut state = workspace();
        let mut host = Host {
            id: "a".into(),
            address: "host.invalid".into(),
            username: "demo".into(),
            name: "Lab".into(),
            port: 22,
            pinned: false,
            tags: vec![],
            folder: "".into(),
        };
        state.open(Tab::tool("files", &host));
        host.id = "b".into();
        state.open(Tab::tool("files", &host));
        state.select("files:a", true);
        host.id.clear();
        state.tabs.push(Tab::terminal("quick", &host));
        let (tabs, selected) = state.snapshot();
        assert_eq!(tabs.len(), 7);
        assert_eq!(selected, [6, 5]);
        assert_eq!(state.tabs[0].id, "dashboard");
    }
}
