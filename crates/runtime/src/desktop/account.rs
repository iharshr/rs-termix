//! Native account controls call the shared service without opening a listener.
use super::{Client, HeldRow, MainWindow, rows};
use crate::account::{Held, Request, Status};
use rs_termix_sync::Profile;
use slint::Model;

impl Client {
    pub(super) fn account_action(&self, ui: &MainWindow, action: &str, arg: &str) {
        if action == "account-open" {
            ui.invoke_navigate("account".into());
        }
        if matches!(
            action,
            "account-device-link"
                | "account-repo-link"
                | "account-install-link"
                | "account-oauth-link"
        ) {
            if action == "account-device-link" {
                self.copy(ui, ui.get_account_code().to_string());
            }
            let url = match action {
                "account-oauth-link" => "https://github.com/settings/applications",
                "account-install-link" => {
                    "https://github.com/apps/rs-termix-sync/installations/new"
                }
                "account-repo-link" => {
                    "https://github.com/new?name=rs-termix-config&visibility=private&readme=1"
                }
                _ => "https://github.com/login/device",
            };
            self.task(open_github(url), move |_, ui, result| {
                if result.is_err() {
                    ui.set_status(format!("Open {url} in your browser").into());
                }
            });
            return;
        }
        if action == "account-edit" {
            self.account_review_valid.set(false);
            ui.set_account_ticket("".into());
            return;
        }
        if self.account_pending.get() {
            if action == "account-settings" {
                self.account_settings_dirty.set(true);
            }
            return;
        }
        if action == "account-logout" {
            self.account_review_valid.set(false);
            ui.set_account_repo("".into());
            ui.set_account_token("".into());
            ui.set_account_passphrase("".into());
            ui.set_account_ticket("".into());
            ui.set_account_remember(false);
            ui.set_account_choose_oauth(false);
        }
        let mut request = Request {
            action: action.strip_prefix("account-").unwrap_or("status").into(),
            ..Default::default()
        };
        match action {
            "account-open" | "account-poll" => request.action = "status".into(),
            "account-setup" | "account-setup-cli" => {
                request.action = "setup".into();
                request.use_cli = action == "account-setup-cli" && ui.get_account_cli_available();
                ui.set_account_repo("".into());
                ui.set_account_passphrase("".into());
                self.account_review_valid.set(false);
            }
            "account-settings" => {
                request.action = "settings".into();
                request.settings = Some(rs_termix_sync::Settings {
                    rail_pinned: ui.get_rail_pinned(),
                    sidebar_open: ui.get_sidebar_open(),
                    split_stacked: ui.get_split_vertical(),
                    sidebar_width: ui.get_sidebar_width().clamp(230, 460) as u16,
                });
            }
            "account-login" => {
                request.client_id = ui.get_account_client_id().to_string();
            }
            "account-token" => {
                request.token = ui.get_account_token().to_string();
                ui.set_account_token("".into());
            }
            "account-preview" => {
                self.account_review_valid.set(true);
                request.repo = ui.get_account_repo().to_string();
                request.passphrase = ui.get_account_passphrase().to_string();
                ui.set_account_passphrase("".into());
                ui.set_account_ticket("".into());
            }
            "account-enable" => {
                request.ticket = ui.get_account_ticket().to_string();
                request.remember = ui.get_account_remember();
            }
            "account-keep-mine" | "account-accept-theirs" => {
                request.hold = arg.into();
                ui.set_account_hold_confirm("".into());
            }
            _ => {}
        }
        let deciding = !request.hold.is_empty();
        let start_login = matches!(action, "account-login" | "account-login-oauth");
        self.account_pending.set(true);
        ui.set_account_request_busy(true);
        let manager = self.account.clone();
        self.task(
            async move { manager.request(request).await },
            move |this, ui, result| {
                this.account_pending.set(false);
                ui.set_account_request_busy(false);
                match result {
                    Ok(status) => {
                        let open = start_login
                            && !status.code.is_empty()
                            && ui.invoke_page_shown("account".into());
                        this.account_status(ui, status);
                        if open {
                            this.account_action(ui, "account-device-link", "");
                        }
                    }
                    Err(error) => {
                        this.account_review_valid.set(false);
                        ui.set_account_ticket("".into());
                        ui.set_account_detail(error.to_string().into());
                        ui.set_status(format!("Account & sync: {error}").into());
                        if deciding {
                            // A stale decision refreshed the held changes. Show the current ones.
                            this.account_action(ui, "account-poll", "");
                        }
                    }
                }
                if this.account_settings_dirty.replace(false) {
                    this.account_action(ui, "account-settings", "");
                }
            },
        );
    }

    pub(super) fn account_status(&self, ui: &MainWindow, mut status: Status) {
        if !status.held.is_empty() {
            status.detail = without_hold_notice(&status.detail);
        }
        let settings = &status.settings;
        if !self.account_settings_dirty.get()
            && self.account_settings.borrow().as_ref() != Some(settings)
        {
            ui.set_rail_pinned(settings.rail_pinned);
            ui.set_sidebar_open(settings.sidebar_open);
            if !self.layout_orientation.get() {
                ui.set_split_vertical(settings.split_stacked);
            }
            ui.set_sidebar_width(i32::from(settings.sidebar_width));
            *self.account_settings.borrow_mut() = Some(settings.clone());
        }
        let previous = self.account_generation.replace(Some(status.generation));
        if previous.unwrap_or(0) != status.generation {
            self.layouts(ui, "layout-list", "");
            self.task(
                {
                    let store = self.store.clone();
                    async move { store.list_hosts().await }
                },
                |this, ui, hosts| {
                    if let Ok(hosts) = hosts {
                        *this.hosts.borrow_mut() = hosts;
                        this.show_hosts(ui, &ui.get_search(), 0);
                        ui.set_status(
                            "Synced configuration updated. Review saved scripts before launching."
                                .into(),
                        );
                    }
                },
            );
        }
        if ui.get_account_detail().as_str() != status.detail
            && !status.detail.is_empty()
            && (previous.is_some() || status.busy || status.remembered || !status.login.is_empty())
        {
            ui.set_status(format!("Account & sync: {}", status.detail).into());
        }
        ui.set_account_configured(status.configured);
        ui.set_account_managed(status.managed);
        ui.set_account_oauth(status.oauth);
        ui.set_account_cli_available(status.cli_available);
        if status.needs_setup && !status.oauth && !ui.get_account_needs_setup() {
            ui.set_account_checks_left(18);
        }
        ui.set_account_needs_setup(status.needs_setup);
        if !status.needs_setup || status.oauth {
            ui.set_account_checks_left(0);
        }
        if ui.get_account_repo().is_empty() && !status.login.is_empty() {
            ui.set_account_repo(format!("{}/rs-termix-config", status.login).into());
        }
        if !status.repo.is_empty() && (status.automatic || status.busy || status.oauth) {
            ui.set_account_repo(status.repo.into());
        }
        ui.set_account_login(status.login.into());
        ui.set_account_code(status.code.into());
        ui.set_account_detail(status.detail.into());
        ui.set_account_ticket(if self.account_review_valid.get() {
            status.ticket.into()
        } else {
            "".into()
        });
        ui.set_account_automatic(status.automatic);
        let held: Vec<HeldRow> = status.held.iter().map(held_row).collect();
        // Replacing equal rows on every poll would drop the keyboard focus.
        if !ui.get_account_held().iter().eq(held.iter().cloned()) {
            let confirm = ui.get_account_hold_confirm();
            let review = confirm.split_once(':').map_or("", |(_, review)| review);
            if !held.iter().any(|row| row.review == review) {
                ui.set_account_hold_confirm("".into());
            }
            ui.set_account_held(rows(held));
        }
        ui.set_account_remembered(status.remembered);
        ui.set_account_busy(status.busy);
        ui.set_account_last_sync(if status.last_sync == 0 {
            "Never synced".into()
        } else {
            let elapsed = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap_or_default()
                .as_secs()
                .saturating_sub(status.last_sync);
            if elapsed < 60 {
                "Last synced just now".into()
            } else if elapsed < 3600 {
                format!("Last synced {} minutes ago", elapsed / 60).into()
            } else if elapsed < 86400 {
                format!("Last synced {} hours ago", elapsed / 3600).into()
            } else {
                format!("Last synced {} days ago", elapsed / 86400).into()
            }
        });
    }
}

/// The page lists held changes with their choices. The engine's sentence about
/// them repeats the list and describes how to settle one without those choices.
fn without_hold_notice(detail: &str) -> String {
    const START: &str = " change(s) from another device are on hold";
    const END: &str = "or give both copies the same details.";
    let Some(start) = detail.find(START) else {
        return detail.into();
    };
    let before = detail[..start].trim_end_matches(|c: char| c.is_ascii_digit());
    let after = detail[start..]
        .rfind(END)
        .map_or("", |end| &detail[start + end + END.len()..]);
    format!("{}{after}", before.trim_end())
}

fn destination(host: &Profile) -> String {
    format!("{}@{}:{}", host.username, host.address, host.port)
}

fn belongings(key: bool, scripts: usize, folders: usize) -> String {
    let count = |n: usize, one: &str| match n {
        0 => None,
        1 => Some(format!("1 {one}")),
        _ => Some(format!("{n} {one}s")),
    };
    let mut items: Vec<String> = [
        key.then(|| "its private key".into()),
        count(scripts, "saved script"),
        count(folders, "saved folder"),
    ]
    .into_iter()
    .flatten()
    .collect();
    match (items.pop(), items.is_empty()) {
        (None, _) => String::new(),
        (Some(last), true) => last,
        (Some(last), false) => format!("{} and {last}", items.join(", ")),
    }
}

/// What each choice removes is spelled out. A choice that removes or replaces
/// something needs a second click.
fn held_row(held: &Held) -> HeldRow {
    let theirs = match &held.remote {
        None => "Deleted on another device".into(),
        Some(host) => format!("Another device: {}", destination(host)),
    };
    let mine = match &held.local {
        None => "Deleted on this device".into(),
        Some(host) if held.edited => format!("This device: {} (edited)", destination(host)),
        Some(host) => format!("This device: {}", destination(host)),
    };
    let accept_loss = match (&held.local, &held.remote) {
        // The host comes back. Nothing here is lost.
        (None, _) => String::new(),
        (Some(_), None) => match belongings(held.key, held.scripts, held.folders).as_str() {
            "" => "Accept theirs removes this host from this device.".into(),
            items => format!("Accept theirs removes this host from this device, with {items}."),
        },
        (Some(local), Some(remote)) => {
            let moved = destination(local) != destination(remote);
            match belongings(held.key && moved, held.scripts, held.folders).as_str() {
                "" => "Accept theirs replaces this host's details on this device.".into(),
                items => format!(
                    "Accept theirs replaces this host's details and removes {items} from this device."
                ),
            }
        }
    };
    let there = belongings(false, held.remote_scripts, held.remote_folders);
    let keep_loss = match (&held.local, there.as_str()) {
        (None, "") => "Keep mine deletes this host on your other devices.".into(),
        (None, items) => {
            format!("Keep mine deletes this host on your other devices, with {items}.")
        }
        (Some(_), "") => String::new(),
        (Some(_), items) => format!("Keep mine removes {items} added on another device."),
    };
    HeldRow {
        review: held.review.as_str().into(),
        title: held.label.as_str().into(),
        theirs: theirs.into(),
        mine: mine.into(),
        accept_loss: accept_loss.into(),
        keep_loss: keep_loss.into(),
    }
}

// Only the literal GitHub destinations above may be launched.
async fn open_github(url: &'static str) -> anyhow::Result<()> {
    #[cfg(target_os = "linux")]
    let mut command = tokio::process::Command::new("/usr/bin/xdg-open");
    #[cfg(target_os = "macos")]
    let mut command = tokio::process::Command::new("/usr/bin/open");
    #[cfg(target_os = "windows")]
    let mut command = {
        let mut cmd = tokio::process::Command::new("rundll32.exe");
        cmd.arg("url.dll,FileProtocolHandler");
        cmd
    };
    #[cfg(any(target_os = "linux", target_os = "macos", target_os = "windows"))]
    {
        command
            .arg(url)
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .kill_on_drop(true);
        let mut child = command.spawn()?;
        let status =
            tokio::time::timeout(std::time::Duration::from_secs(10), child.wait()).await??;
        anyhow::ensure!(status.success(), "Browser unavailable");
        Ok(())
    }
    #[cfg(not(any(target_os = "linux", target_os = "macos", target_os = "windows")))]
    {
        let _ = url;
        anyhow::bail!("Browser unavailable")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn profile(address: &str) -> Profile {
        Profile {
            id: "a".into(),
            name: "Lab".into(),
            address: address.into(),
            port: 22,
            username: "demo".into(),
            folder: String::new(),
            tags: vec![],
            pinned: false,
        }
    }
    fn held(local: Option<&str>, remote: Option<&str>) -> Held {
        Held {
            review: "r1".into(),
            label: "Lab".into(),
            deleted: remote.is_none(),
            edited: true,
            local: local.map(profile),
            remote: remote.map(profile),
            key: local.is_some(),
            scripts: if local.is_some() { 2 } else { 0 },
            folders: if local.is_some() { 1 } else { 0 },
            remote_scripts: 0,
            remote_folders: 0,
        }
    }

    #[test]
    fn the_hold_notice_is_cut_from_the_engine_text() {
        // The real notice, so that rewording it in the engine fails here.
        let notice = crate::github_sync::HoldNotice(&[]).to_string();
        assert!(notice.contains("give both copies the same details"));
        for (detail, expected) in [
            (format!("Up to date. {notice}"), "Up to date."),
            (
                format!("Reviewed. {notice} Applying upgrades it."),
                "Reviewed. Applying upgrades it.",
            ),
            ("No answer from GitHub.".into(), "No answer from GitHub."),
        ] {
            assert_eq!(without_hold_notice(&detail), expected);
        }
    }

    #[test]
    fn a_held_change_names_what_each_choice_removes() {
        let row = held_row(&held(Some("here.invalid"), None));
        assert_eq!(row.theirs, "Deleted on another device");
        assert_eq!(row.mine, "This device: demo@here.invalid:22 (edited)");
        assert_eq!(
            row.accept_loss,
            "Accept theirs removes this host from this device, with its private key, 2 saved scripts and 1 saved folder."
        );
        assert_eq!(row.keep_loss, "");

        let mut moved = held(Some("here.invalid"), Some("there.invalid"));
        moved.remote_scripts = 1;
        let row = held_row(&moved);
        assert!(row.accept_loss.contains("its private key, 2 saved scripts"));
        assert_eq!(
            row.keep_loss,
            "Keep mine removes 1 saved script added on another device."
        );

        // The key stays with an unchanged destination.
        let row = held_row(&held(Some("same.invalid"), Some("same.invalid")));
        assert!(!row.accept_loss.contains("private key"));

        // A host deleted here only loses something elsewhere.
        let row = held_row(&held(None, Some("there.invalid")));
        assert_eq!(row.accept_loss, "");
        assert_eq!(
            row.keep_loss,
            "Keep mine deletes this host on your other devices."
        );
    }
}
