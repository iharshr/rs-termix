//! The command palette: open tabs, hosts, network profiles and actions, with the
//! same content and order as on the web.
use super::{Client, MainWindow, PaletteRow, PaletteUi, keys, rows};
use rs_termix_core::Host;
use slint::{ComponentHandle, Model};

const PER_SECTION: usize = 8;

#[derive(Default)]
pub(super) struct State {
    /// What each row runs; a header has nothing.
    targets: Vec<Option<Target>>,
    /// Made once for a list, not for every key.
    hosts: Vec<Entry>,
    /// The saved hosts that were used in this run, the latest last.
    pub(super) used: Vec<String>,
}

#[derive(Clone)]
enum Target {
    Quick {
        user: String,
        address: String,
        port: u16,
    },
    Tab(String),
    Host(String),
    Network,
    Run(Run),
}

#[derive(Clone, Copy)]
enum Run {
    Projects,
    AddHost,
    QuickConnect,
    Import,
    Docker,
    Assistant,
    Network,
    Account,
    SearchHosts,
    Help,
    SidePanel,
    NextArea,
    Message,
    CloseTab,
    SplitRight,
    SplitDown,
    /// A command of the terminal in use, by the name its menu uses.
    Terminal(&'static str),
}

/// One row of the "Actions" section.
struct Command {
    title: String,
    detail: &'static str,
    keys: String,
    run: Run,
}

impl Command {
    fn new(title: &str, action: Option<keys::Action>, run: Run) -> Self {
        Self {
            title: title.into(),
            detail: "",
            keys: action.map_or_else(String::new, |a| keys::label(a, keys::MAC)),
            run,
        }
    }
}

/// One item with its lowercase texts.
struct Entry {
    name: String,
    more: String,
    unpinned: bool,
    recent: usize,
}

impl Entry {
    fn new(name: &str, more: &[&str]) -> Self {
        Self {
            name: name.to_lowercase(),
            more: more.join("\n").to_lowercase(),
            unpinned: true,
            recent: 0,
        }
    }
}

/// 0 prefix, 1 start of a word, 2 anywhere.
fn rank(text: &str, term: &str) -> Option<u8> {
    let mut found = text.match_indices(term).map(|(at, _)| at).peekable();
    let first = *found.peek()?;
    if first == 0 {
        return Some(0);
    }
    let word = found.any(|at| {
        text[..at]
            .chars()
            .next_back()
            .is_none_or(|c| !c.is_alphanumeric())
    });
    Some(if word { 1 } else { 2 })
}

/// The entries with every word of the query: prefix, then start of a word, then
/// substring, the name before the rest; then pinned, then recent, then as given.
fn search(entries: &[Entry], query: &str, limit: usize) -> Vec<usize> {
    let query = query.to_lowercase();
    let terms: Vec<_> = query.split_whitespace().collect();
    let mut found: Vec<(u8, bool, std::cmp::Reverse<usize>, usize)> = entries
        .iter()
        .enumerate()
        .filter_map(|(index, entry)| {
            let mut score = 0;
            for term in &terms {
                let best =
                    rank(&entry.name, term).or_else(|| rank(&entry.more, term).map(|r| r + 3))?;
                score = score.max(best);
            }
            let recent = std::cmp::Reverse(entry.recent);
            Some((score, entry.unpinned, recent, index))
        })
        .collect();
    found.sort_unstable();
    found.into_iter().take(limit).map(|f| f.3).collect()
}

/// "user@host[:port]", also with an IPv6 address in brackets.
fn destination(text: &str) -> Option<(String, String, u16)> {
    let (user, host) = text.split_once('@')?;
    let (address, port) = if let Some(rest) = host.strip_prefix('[') {
        let (address, rest) = rest.split_once(']')?;
        match rest {
            "" => (address, None),
            _ => (address, Some(rest.strip_prefix(':')?)),
        }
    } else {
        match host.split_once(':') {
            Some((address, port)) => (address, Some(port)),
            None => (host, None),
        }
    };
    let port = match port {
        Some(digits) => digits.parse().ok().filter(|p| *p > 0)?,
        None => 22,
    };
    (rs_termix_core::valid_username(user) && rs_termix_core::valid_address(address))
        .then(|| (user.to_owned(), address.to_owned(), port))
}

fn row(title: &str, detail: &str, keys: String, menu: bool) -> PaletteRow {
    PaletteRow {
        header: "".into(),
        title: title.into(),
        detail: detail.into(),
        keys: keys.into(),
        menu,
    }
}

impl Client {
    pub(super) fn install_palette(&self, ui: &MainWindow) {
        let client = self.clone();
        ui.global::<PaletteUi>().on_action(move |_, name, arg| {
            if let Some(ui) = client.ui.upgrade() {
                client.palette_action(&ui, &name, &arg);
            }
        });
    }

    /// Remember that a saved host was used, for "Recent hosts".
    pub(super) fn host_used(&self, host: &Host) {
        if host.id.is_empty() {
            return;
        }
        let used = &mut self.palette.borrow_mut().used;
        used.retain(|id| *id != host.id);
        used.push(host.id.clone());
    }

    pub(super) fn open_palette(&self, ui: &MainWindow) {
        {
            let mut state = self.palette.borrow_mut();
            let used = state.used.clone();
            state.hosts = self
                .hosts
                .borrow()
                .iter()
                .map(|h| {
                    let at = format!("{}@{}", h.username, h.address);
                    let mut more = vec![at.as_str(), h.folder.as_str()];
                    more.extend(h.tags.iter().map(String::as_str));
                    let mut entry = Entry::new(&h.name, &more);
                    entry.unpinned = !h.pinned;
                    entry.recent = used.iter().position(|id| *id == h.id).map_or(0, |i| i + 1);
                    entry
                })
                .collect();
        }
        let page = ui.global::<super::NetworkUi>();
        if !page.get_loaded() {
            self.network_action(ui, "network-refresh", "");
        }
        self.palette_query(ui, "");
        ui.set_palette_open(true);
    }

    pub(super) fn close_palette(&self, ui: &MainWindow) {
        ui.set_palette_open(false);
        self.enter_pane(ui);
    }

    fn palette_query(&self, ui: &MainWindow, query: &str) {
        let palette = ui.global::<PaletteUi>();
        palette.set_query(query.into());
        let query = query.trim();
        let mut lines: Vec<PaletteRow> = vec![];
        let mut targets: Vec<Option<Target>> = vec![];
        let mut section = |name: &str, found: Vec<(PaletteRow, Target)>| {
            if found.is_empty() {
                return;
            }
            lines.push(PaletteRow {
                header: name.into(),
                ..Default::default()
            });
            targets.push(None);
            for (line, target) in found {
                lines.push(line);
                targets.push(Some(target));
            }
        };

        if let Some((user, address, port)) = destination(query) {
            let title = format!("Connect to {}", query);
            let target = Target::Quick {
                user,
                address,
                port,
            };
            section(
                "Quick Connect",
                vec![(row(&title, "", String::new(), false), target)],
            );
        }
        if !query.is_empty() {
            let mut tabs = vec![("dashboard".to_owned(), "Dashboard".to_owned())];
            tabs.extend(
                ui.get_workspace_tabs()
                    .iter()
                    .map(|t| (t.id.to_string(), t.title.to_string())),
            );
            let entries: Vec<_> = tabs.iter().map(|t| Entry::new(&t.1, &[])).collect();
            let found = search(&entries, query, PER_SECTION)
                .into_iter()
                .map(|i| {
                    let (id, title) = &tabs[i];
                    let kind = id.split_once(':').map_or("", |(kind, _)| kind);
                    let detail = match kind {
                        "files" => "Files",
                        "scripts" => "Scripts",
                        _ => "",
                    };
                    (
                        row(title, detail, String::new(), false),
                        Target::Tab(id.clone()),
                    )
                })
                .collect();
            section("Open tabs", found);
        }
        {
            let state = self.palette.borrow();
            let hosts = self.hosts.borrow();
            let found = search(&state.hosts, query, PER_SECTION)
                .into_iter()
                .filter_map(|i| hosts.get(i))
                .map(|h| {
                    let detail = format!("{}@{}", h.username, h.address);
                    (
                        row(&h.name, &detail, String::new(), true),
                        Target::Host(h.id.clone()),
                    )
                })
                .collect();
            let name = if query.is_empty() {
                "Recent hosts"
            } else {
                "Hosts"
            };
            section(name, found);
        }
        if !query.is_empty() {
            let state = self.network_state.borrow();
            let profiles: Vec<_> = state
                .items
                .iter()
                .map(|r| {
                    let kind = if r.profile.spec.kind.is_vpn() {
                        "VPN"
                    } else {
                        "SSH tunnel"
                    };
                    (r.profile.spec.name.clone(), kind)
                })
                .collect();
            let entries: Vec<_> = profiles
                .iter()
                .map(|(name, kind)| Entry::new(name, &[kind]))
                .collect();
            let found = search(&entries, query, PER_SECTION)
                .into_iter()
                .map(|i| {
                    let (name, kind) = &profiles[i];
                    (row(name, kind, String::new(), false), Target::Network)
                })
                .collect();
            section("Network profiles", found);
        }
        let actions = self.palette_actions(ui);
        let entries: Vec<_> = actions.iter().map(|a| Entry::new(&a.title, &[])).collect();
        let found = search(&entries, query, PER_SECTION)
            .into_iter()
            .map(|i| {
                let a = &actions[i];
                let line = row(&a.title, a.detail, a.keys.clone(), false);
                (line, Target::Run(a.run))
            })
            .collect();
        section("Actions", found);

        let count = targets.iter().flatten().count();
        palette.set_found(
            match count {
                1 => "1 result".into(),
                n => format!("{n} results"),
            }
            .into(),
        );
        let first = targets.iter().position(Option::is_some);
        self.palette.borrow_mut().targets = targets;
        palette.set_rows(rows(lines));
        self.palette_select(ui, first.map_or(-1, |i| i as i32));
    }

    fn palette_actions(&self, ui: &MainWindow) -> Vec<Command> {
        use keys::Action as Key;
        let panel = if ui.get_sidebar_open() {
            "Hide side panel"
        } else {
            "Show side panel"
        };
        let mut list = vec![
            ("Projects · Terraform & Ansible", None, Run::Projects),
            ("Add host", None, Run::AddHost),
            ("Quick Connect", None, Run::QuickConnect),
            ("Import from Termix", None, Run::Import),
            ("Docker · Containers, images & backups", None, Run::Docker),
            ("Ask assistant", None, Run::Assistant),
            ("Network · SSH tunnels & VPN", None, Run::Network),
            ("GitHub account & sync", None, Run::Account),
            ("Search hosts", Some(Key::Search), Run::SearchHosts),
            ("Keyboard shortcuts", Some(Key::Help), Run::Help),
            (panel, Some(Key::SidePanel), Run::SidePanel),
            ("Next area", Some(Key::NextArea), Run::NextArea),
            ("Go to message", Some(Key::Message), Run::Message),
        ];
        let focused = ui.get_focused_pane().max(0) as usize;
        if ui
            .get_panes()
            .row_data(focused)
            .is_some_and(|p| p.id != "dashboard")
        {
            list.push(("Close tab", Some(Key::CloseTab), Run::CloseTab));
        }
        if ui.get_workspace_tabs().row_count() > 0 {
            list.push(("Split right", Some(Key::SplitRight), Run::SplitRight));
            list.push(("Split down", Some(Key::SplitDown), Run::SplitDown));
        }
        let mut list: Vec<Command> = list
            .into_iter()
            .map(|(title, action, run)| Command::new(title, action, run))
            .collect();
        list.extend(self.terminal_commands(ui));
        list
    }

    /// The commands and preferences of the terminal menu, with its wording, and
    /// the text size keys. None without a terminal in use.
    fn terminal_commands(&self, ui: &MainWindow) -> Vec<Command> {
        use keys::Action as Key;
        let pane = ui.get_focused_pane();
        let row = ui.get_panes().row_data(pane.max(0) as usize);
        if row.is_none_or(|p| p.page != "terminal") {
            return Vec::new();
        }
        let mut list: Vec<Command> = self
            .menu(ui, pane, false)
            .into_iter()
            .filter(|entry| !entry.disabled)
            .filter_map(|entry| {
                // The other entries of the menu are about the host.
                let name = match entry.label.as_str() {
                    "Copy" => "copy-terminal",
                    "Paste" => "paste-terminal",
                    "Select all" => "terminal-select-all",
                    "Find…" => "terminal-find",
                    "Open link" => "terminal-link-open",
                    "Copy link" => "terminal-link-copy",
                    "Clear scrollback" => "terminal-clear",
                    "Reset terminal" => "terminal-reset",
                    "Copy on select" => "terminal-copy-on-select",
                    "Option as Meta" => "terminal-option-meta",
                    label if label.starts_with("Scrollback:") => "terminal-scrollback",
                    _ => return None,
                };
                let detail = match (entry.checkable, entry.checked) {
                    (false, _) => "",
                    (true, true) => "On",
                    (true, false) => "Off",
                };
                Some(Command {
                    title: entry.label.into(),
                    detail,
                    keys: entry.keys.into(),
                    run: Run::Terminal(name),
                })
            })
            .collect();
        for (title, action, name) in [
            ("Larger terminal text", Key::Larger, "terminal-larger"),
            ("Smaller terminal text", Key::Smaller, "terminal-smaller"),
            (
                "Usual terminal text size",
                Key::ResetSize,
                "terminal-size-reset",
            ),
        ] {
            list.push(Command::new(title, Some(action), Run::Terminal(name)));
        }
        list
    }

    fn palette_select(&self, ui: &MainWindow, index: i32) {
        let palette = ui.global::<PaletteUi>();
        let target = self
            .palette
            .borrow()
            .targets
            .get(index.max(0) as usize)
            .cloned()
            .flatten();
        let menu: Vec<slint::SharedString> = match target {
            Some(Target::Host(_)) => ["Files", "Scripts", "Docker", "Edit"]
                .map(Into::into)
                .to_vec(),
            _ => vec![],
        };
        palette.set_menu(rows(menu));
        palette.set_current(index);
    }

    fn palette_action(&self, ui: &MainWindow, name: &str, arg: &str) {
        let palette = ui.global::<PaletteUi>();
        match name {
            "query" => self.palette_query(ui, arg),
            "close" => self.close_palette(ui),
            "move" => {
                let step: i32 = arg.parse().unwrap_or(1);
                let next = {
                    let state = self.palette.borrow();
                    let count = state.targets.len() as i32;
                    let from = palette.get_current();
                    (1..=count)
                        .map(|n| (from + step * n).rem_euclid(count))
                        .find(|&i| state.targets[i as usize].is_some())
                };
                if let Some(next) = next {
                    self.palette_select(ui, next);
                }
            }
            "choose" => self.palette_choose(ui, palette.get_current(), arg == "other"),
            "pick" => self.palette_choose(ui, arg.parse().unwrap_or(-1), false),
            "menu" => {
                let target = self.palette_target(palette.get_current());
                let Some(Target::Host(id)) = target else {
                    return;
                };
                ui.set_palette_open(false);
                match arg {
                    "0" => self.action(ui, "files", &id),
                    "1" => self.action(ui, "scripts", &id),
                    "2" => self.docker_on(ui, &id),
                    _ => return self.action(ui, "edit", &id),
                }
                self.enter_pane(ui);
            }
            _ => {}
        }
    }

    fn palette_target(&self, index: i32) -> Option<Target> {
        let state = self.palette.borrow();
        state.targets.get(usize::try_from(index).ok()?)?.clone()
    }

    fn docker_on(&self, ui: &MainWindow, id: &str) {
        self.action(ui, "docker-open", "");
        let index = self.hosts.borrow().iter().position(|h| h.id == id);
        if let Some(index) = index {
            ui.set_docker_host_index(index as i32 + 1);
            self.action(ui, "docker-target", "");
        }
    }

    fn palette_choose(&self, ui: &MainWindow, index: i32, other: bool) {
        let Some(target) = self.palette_target(index) else {
            return;
        };
        ui.set_palette_open(false);
        match target {
            Target::Quick {
                user,
                address,
                port,
            } => {
                ui.set_quick_user(user.into());
                ui.set_quick_address(address.into());
                ui.set_quick_port(port.to_string().into());
                self.action(ui, "quick-connect", "");
            }
            Target::Tab(id) => {
                self.workspace_action(ui, "workspace-select", &id);
                self.enter_pane(ui);
            }
            Target::Host(id) if other => {
                self.action(ui, "files", &id);
                self.enter_pane(ui);
            }
            Target::Host(id) => self.action(ui, "connect", &id),
            Target::Network => {
                self.action(ui, "network-open", "");
                self.enter_pane(ui);
            }
            Target::Run(run) => self.palette_run(ui, run),
        }
    }

    fn palette_run(&self, ui: &MainWindow, run: Run) {
        match run {
            Run::Projects => self.action(ui, "project-open", ""),
            Run::Docker => self.action(ui, "docker-open", ""),
            Run::Network => self.action(ui, "network-open", ""),
            Run::Account => self.action(ui, "account-open", ""),
            Run::Import => self.action(ui, "import", ""),
            Run::AddHost => return self.action(ui, "new-host", ""),
            Run::QuickConnect => return ui.invoke_show_quick(),
            Run::Assistant => return ui.set_ai_open(true),
            Run::SearchHosts => return ui.invoke_search_hosts(),
            Run::Help => return ui.set_help_open(true),
            Run::SidePanel => {
                ui.set_sidebar_open(!ui.get_sidebar_open());
                self.action(ui, "account-settings", "");
            }
            Run::NextArea => return self.step_area(ui, 3, false),
            // These open something that takes the focus, so they are asked once
            // the pane has taken it back from the closed palette.
            Run::Terminal(
                name @ ("terminal-find" | "terminal-link-open" | "terminal-scrollback"),
            ) => {
                self.enter_pane(ui);
                let pane = ui.get_focused_pane().to_string();
                let (client, window) = (self.clone(), ui.as_weak());
                return slint::Timer::single_shot(Default::default(), move || {
                    if let Some(ui) = window.upgrade() {
                        client.terminal_action(&ui, name, &pane);
                    }
                });
            }
            Run::Terminal(name) => {
                let pane = ui.get_focused_pane().to_string();
                if !self.terminal_action(ui, name, &pane) {
                    self.session_action(ui, name, &pane);
                }
            }
            // Asked once the closed palette has let the pane take the focus back,
            // or the pane would take it from the message.
            Run::Message => {
                let ui = ui.as_weak();
                return slint::Timer::single_shot(Default::default(), move || {
                    if let Some(ui) = ui.upgrade() {
                        ui.invoke_focus_message();
                    }
                });
            }
            Run::CloseTab => {
                let focused = ui.get_focused_pane().max(0) as usize;
                if let Some(pane) = ui.get_panes().row_data(focused) {
                    self.workspace_action(ui, "tab-close", &pane.id);
                }
            }
            Run::SplitRight | Run::SplitDown => {
                let focused = ui.get_focused_pane().max(0) as usize;
                if let Some(pane) = ui.get_panes().row_data(focused) {
                    let action = if matches!(run, Run::SplitRight) {
                        "tab-split-right"
                    } else {
                        "tab-split-down"
                    };
                    self.workspace_action(ui, action, &pane.id);
                }
            }
        }
        self.enter_pane(ui);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_prefix_beats_a_word_and_a_word_beats_the_middle() {
        let mut entries: Vec<_> = ["xweb", "my web", "web-2", "web-1", "other"]
            .iter()
            .map(|name| Entry::new(name, &["demo@host.invalid"]))
            .collect();
        entries[3].recent = 1;
        assert_eq!(search(&entries, "web", 8), [3, 2, 1, 0]);
        entries[2].unpinned = false;
        assert_eq!(search(&entries, "web", 2), [2, 3]);
        // Every word has to be there, in the name or in the rest.
        assert_eq!(search(&entries, "demo web-1", 8), [3]);
        // 10,000 hosts, well within a frame in a release build.
        let many: Vec<_> = (0..10_000)
            .map(|i| Entry::new(&format!("host-{i}"), &["demo@host.invalid"]))
            .collect();
        assert_eq!(search(&many, "host-999", 8).len(), 8);
    }

    #[test]
    fn only_a_destination_is_offered_as_quick_connect() {
        let is = |text: &str| destination(text).map(|(u, a, p)| format!("{u} {a} {p}"));
        assert_eq!(is("demo@web-1"), Some("demo web-1 22".into()));
        assert_eq!(is("demo@web-1:2200"), Some("demo web-1 2200".into()));
        assert_eq!(is("demo@[::1]:2200"), Some("demo ::1 2200".into()));
        for text in [
            "web-1",
            "demo@",
            "@web-1",
            "demo@web-1:0",
            "demo@web-1:x",
            "a b@web-1",
        ] {
            assert_eq!(is(text), None, "{text}");
        }
    }
}
