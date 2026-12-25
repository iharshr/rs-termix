use super::{Client, MainWindow, NetworkRow, prompts::ChangedKey, rows};
use crate::network::{Action, Password, Row};
use rs_termix_core::{Endpoint, NetworkKind, NetworkProfile, NetworkSpec};
use std::collections::VecDeque;

const PROTOCOLS: [&str; 7] = ["anyconnect", "gp", "nc", "pulse", "fortinet", "f5", "array"];
#[derive(Default)]
pub(super) struct State {
    pub items: Vec<Row>,
    edit: Option<NetworkProfile>,
    pending: Option<Row>,
    hosts: Vec<rs_termix_core::Host>,
    /// Counts the opened forms, so that a finished save closes only its own.
    form: u64,
    /// The name and key of the request that is on its way.
    running: Option<(String, String)>,
    /// Clicked meanwhile. The page lists again every two seconds, and that must not
    /// swallow a click.
    queue: VecDeque<Job>,
    /// Why a request was refused, while the ones after it still run.
    refused: Option<String>,
}
/// What the user approved, exactly as it was shown at the click.
struct Job {
    name: String,
    /// The profile, or the form for a save.
    key: String,
    action: Action,
}
impl State {
    fn busy(&self) -> bool {
        self.running.is_some()
    }
    /// The last request for this key is the same one, such as a double click.
    fn repeated(&self, name: &str, key: &str) -> bool {
        self.queue
            .iter()
            .rev()
            .map(|job| (&job.name, &job.key))
            .chain(self.running.iter().map(|(name, key)| (name, key)))
            .find(|(_, k)| *k == key)
            .is_some_and(|(n, _)| n == name)
    }
}
const FORM: &str = "network-form";
/// The state in words. Closing a question is not a failure.
fn label(row: &Row) -> &str {
    match (row.state.as_str(), row.code) {
        ("needs-login", _) => "needs sign-in",
        ("failed", Some("cancelled")) => "cancelled",
        (state, _) => state,
    }
}
fn size(bytes: u64) -> String {
    let mut value = bytes as f64;
    let mut unit = "B";
    for next in ["KiB", "MiB", "GiB", "TiB"] {
        // Not "1024.0 KiB".
        if value < 1023.95 {
            break;
        }
        value /= 1024.0;
        unit = next;
    }
    if unit == "B" {
        return format!("{bytes} B");
    }
    format!("{value:.1} {unit}")
}
fn traffic(row: &Row) -> String {
    row.traffic.as_ref().map_or(String::new(), |t| {
        format!(
            "{} open  ·  ↑ {}  ↓ {}",
            t.connections,
            size(t.sent),
            size(t.received)
        )
    })
}
fn changed_key(rows: &[Row], id: &str) -> Option<ChangedKey> {
    let row = rows.iter().find(|r| r.profile.id == id)?;
    ChangedKey::from_json(row.host_key.as_ref()?)
}
impl Client {
    #[cfg(test)]
    pub(super) fn network_busy(&self) -> bool {
        self.network_state.borrow().busy()
    }

    /// Raise the warning once, when a tunnel is first refused. Its row offers it
    /// again.
    fn warn_new_changed_key(&self, ui: &MainWindow, old: &[Row]) {
        let key = {
            let state = self.network_state.borrow();
            state.items.iter().find_map(|row| {
                let key = changed_key(&state.items, &row.profile.id)?;
                (changed_key(old, &row.profile.id).as_ref() != Some(&key)).then_some(key)
            })
        };
        if let Some(key) = key {
            self.show_changed_key(ui, key);
        }
    }
    pub(super) fn network_action(&self, ui: &MainWindow, action: &str, id: &str) {
        if action == "network-host-key" {
            let key = changed_key(&self.network_state.borrow().items, id);
            if let Some(key) = key {
                self.show_changed_key(ui, key);
            }
            return;
        }
        // The next listing is due soon anyway.
        if action == "network-refresh" && self.network_state.borrow().busy() {
            return;
        }
        let selected = self
            .network_state
            .borrow()
            .items
            .iter()
            .find(|r| r.profile.id == id)
            .cloned();
        let mut name = action;
        let mut key = selected
            .as_ref()
            .map_or(String::new(), |r| r.profile.id.clone());
        let request = match action {
            "network-open" => {
                ui.invoke_navigate("network".into());
                ui.set_network_confirm("".into());
                self.network_state.borrow_mut().pending = None;
                let hosts = self.hosts.borrow().clone();
                ui.set_network_hosts(rows(
                    hosts
                        .iter()
                        .map(|h| {
                            format!("{} · {}@{}:{}", h.name, h.username, h.address, h.port).into()
                        })
                        .collect(),
                ));
                self.network_state.borrow_mut().hosts = hosts;
                Action::List
            }
            "network-refresh" => Action::List,
            // This form has no OpenVPN fields. scaffold: removed by desktop-ui
            "network-edit"
                if selected
                    .as_ref()
                    .is_some_and(|r| r.profile.spec.kind == NetworkKind::Openvpn) =>
            {
                ui.set_network_notice("This version cannot edit OpenVPN profiles yet.".into());
                return;
            }
            "network-new" | "network-vpn" | "network-edit" => {
                ui.set_network_password("".into());
                ui.set_network_remember(false);
                ui.set_network_confirm("".into());
                {
                    let mut state = self.network_state.borrow_mut();
                    state.form += 1;
                    state.edit = selected.as_ref().map(|r| r.profile.clone());
                }
                let spec = selected.map(|r| r.profile.spec);
                ui.set_network_name(spec.as_ref().map_or("", |s| s.name.as_str()).into());
                let default_kind =
                    if action == "network-vpn" || self.network_state.borrow().hosts.is_empty() {
                        3
                    } else {
                        0
                    };
                ui.set_network_kind(spec.as_ref().map_or(default_kind, |s| match s.kind {
                    NetworkKind::Local => 0,
                    NetworkKind::Remote => 1,
                    NetworkKind::Dynamic => 2,
                    NetworkKind::Openconnect | NetworkKind::Openvpn => 3,
                }));
                ui.set_network_port(
                    spec.as_ref()
                        .filter(|s| s.listen_port > 0)
                        .map_or("8080".to_owned(), |s| s.listen_port.to_string())
                        .into(),
                );
                ui.set_network_target(spec.as_ref().map_or("", |s| s.target.as_str()).into());
                ui.set_network_target_port(
                    spec.as_ref()
                        .filter(|s| s.target_port > 0)
                        .map_or("80".to_owned(), |s| s.target_port.to_string())
                        .into(),
                );
                ui.set_network_gateway(spec.as_ref().map_or("", |s| s.gateway.as_str()).into());
                ui.set_network_user(spec.as_ref().map_or("", |s| s.username.as_str()).into());
                ui.set_network_protocol(
                    spec.as_ref()
                        .and_then(|s| PROTOCOLS.iter().position(|p| *p == s.protocol))
                        .unwrap_or(1) as i32,
                );
                let state = self.network_state.borrow();
                ui.set_network_host_index(spec.as_ref().and_then(|s| s.host.as_ref()).map_or(
                    0,
                    |e| {
                        state
                            .hosts
                            .iter()
                            .position(|h| Endpoint::from(h) == *e)
                            .map_or(-1, |i| i as i32)
                    },
                ));
                ui.set_network_editing(true);
                return;
            }
            "network-save" | "network-connect" => {
                // Save and Save & connect send the same form, once.
                name = FORM;
                key = self.network_state.borrow().form.to_string();
                if self.network_state.borrow().repeated(name, &key) {
                    return;
                }
                let kind = match ui.get_network_kind() {
                    1 => NetworkKind::Remote,
                    2 => NetworkKind::Dynamic,
                    3 => NetworkKind::Openconnect,
                    _ => NetworkKind::Local,
                };
                let vpn = kind.is_vpn();
                let edit = self.network_state.borrow().edit.clone();
                // Not in this form, so an edit must not lose them.
                let kept = edit.as_ref().map(|p| &p.spec).filter(|s| s.kind == kind);
                let host = if vpn {
                    None
                } else {
                    self.network_state
                        .borrow()
                        .hosts
                        .get(ui.get_network_host_index() as usize)
                        .map(Endpoint::from)
                };
                if !vpn && host.is_none() {
                    ui.set_network_notice(
                        "Save an SSH host first, or choose OpenConnect VPN.".into(),
                    );
                    return;
                }
                let port = if vpn {
                    0
                } else {
                    match ui.get_network_port().parse::<u16>() {
                        Ok(p) if p > 0 => p,
                        _ => {
                            ui.set_network_notice("Enter a listen port from 1 to 65535.".into());
                            return;
                        }
                    }
                };
                let target_needed = matches!(kind, NetworkKind::Local | NetworkKind::Remote);
                let target_port = if target_needed {
                    match ui.get_network_target_port().parse::<u16>() {
                        Ok(p) if p > 0 => p,
                        _ => {
                            ui.set_network_notice("Enter a target port from 1 to 65535.".into());
                            return;
                        }
                    }
                } else {
                    0
                };
                let spec = NetworkSpec {
                    name: ui.get_network_name().to_string(),
                    kind,
                    host,
                    listen_port: port,
                    target: if target_needed {
                        ui.get_network_target().to_string()
                    } else {
                        String::new()
                    },
                    target_port,
                    gateway: if vpn {
                        ui.get_network_gateway().trim().to_owned()
                    } else {
                        String::new()
                    },
                    protocol: if vpn {
                        PROTOCOLS
                            .get(ui.get_network_protocol() as usize)
                            .unwrap_or(&"anyconnect")
                            .to_string()
                    } else {
                        String::new()
                    },
                    username: if vpn {
                        ui.get_network_user().trim().to_owned()
                    } else {
                        String::new()
                    },
                    group: kept.map_or(String::new(), |s| s.group.clone()),
                    os: kept.map_or(String::new(), |s| s.os.clone()),
                    needs: kept.map_or(vec![], |s| s.needs.clone()),
                    openvpn: None,
                };
                let (id, revision) = edit.map(|p| (p.id, p.revision)).unzip();
                let password = Password(ui.get_network_password().to_string());
                ui.set_network_password("".into());
                if action == "network-connect" {
                    Action::ConnectVpn {
                        id,
                        revision,
                        spec,
                        password,
                        remember: ui.get_network_remember(),
                    }
                } else {
                    Action::Save { id, revision, spec }
                }
            }
            "network-reconnect" => {
                let Some(row) = selected else {
                    return;
                };
                ui.set_network_password("".into());
                ui.set_network_editing(false);
                ui.set_network_confirm("".into());
                Action::ConnectSavedVpn {
                    id: row.profile.id,
                    revision: row.profile.revision,
                }
            }
            "network-trust" | "network-remember-pin" => {
                let state = self.network_state.borrow();
                let Some(row) = state
                    .items
                    .iter()
                    .find(|r| r.certificate.as_ref().is_some_and(|c| c.token == id))
                else {
                    return;
                };
                key = row.profile.id.clone();
                Action::Trust {
                    id: row.profile.id.clone(),
                    revision: row.profile.revision.clone(),
                    challenge: id.to_owned(),
                    remember: action == "network-remember-pin",
                }
            }
            // The same reviewed tunnel, as long as its profile did not change.
            "network-sign-in" => {
                let Some(row) = selected.filter(|r| r.state == "needs-login" && r.can_start) else {
                    return;
                };
                ui.set_network_confirm("".into());
                self.network_state.borrow_mut().pending = None;
                Action::Start {
                    id: row.profile.id,
                    revision: row.profile.revision,
                    review: row.review,
                }
            }
            "network-start" | "network-remove" | "network-forget" => {
                let Some(row) = selected else {
                    return;
                };
                ui.set_network_password("".into());
                ui.set_network_editing(false);
                ui.set_network_review(
                    if action == "network-forget" {
                        format!(
                            "Forget the password and trusted certificates for “{}” on this device? Your VPN profile will stay saved.",
                            row.profile.spec.name
                        )
                    } else if action == "network-remove" && (row.saved_password || row.saved_pins > 0) {
                        format!(
                            "Remove “{}” and forget its saved login on this device?",
                            row.profile.spec.name
                        )
                    } else if action == "network-remove" {
                        format!(
                            "Remove profile “{}”? This cannot be undone.",
                            row.profile.spec.name
                        )
                    } else {
                        row.review.clone()
                    }
                    .into(),
                );
                ui.set_network_confirm(
                    if action == "network-forget" {
                        "forget"
                    } else if action == "network-remove" {
                        "remove"
                    } else {
                        "start"
                    }
                    .into(),
                );
                self.network_state.borrow_mut().pending = Some(row);
                return;
            }
            "network-confirm" => {
                let Some(row) = self.network_state.borrow_mut().pending.take() else {
                    return;
                };
                key = row.profile.id.clone();
                let confirmation = ui.get_network_confirm();
                ui.set_network_confirm("".into());
                if confirmation == "forget" {
                    name = "network-forget";
                    Action::ForgetVpn {
                        id: row.profile.id,
                        revision: row.profile.revision,
                    }
                } else if confirmation == "remove" {
                    name = "network-remove";
                    Action::Remove {
                        id: row.profile.id,
                        revision: row.profile.revision,
                    }
                } else if confirmation == "start" {
                    name = "network-start";
                    Action::Start {
                        id: row.profile.id,
                        revision: row.profile.revision,
                        review: row.review,
                    }
                } else {
                    return;
                }
            }
            "network-stop" => {
                let Some(row) = selected else {
                    return;
                };
                Action::Stop {
                    id: row.profile.id,
                    revision: row.profile.revision,
                }
            }
            _ => return,
        };
        {
            let mut state = self.network_state.borrow_mut();
            if state.repeated(name, &key) {
                return;
            }
            state.queue.push_back(Job {
                name: name.into(),
                key,
                action: request,
            });
        }
        self.network_next();
    }

    /// Send the oldest request, unless one is on its way.
    fn network_next(&self) {
        let (request, form) = {
            let mut state = self.network_state.borrow_mut();
            if state.busy() {
                return;
            }
            let Some(job) = state.queue.pop_front() else {
                return;
            };
            let form = (job.name == FORM).then(|| job.key.clone());
            state.running = Some((job.name, job.key));
            (job.action, form)
        };
        let manager = self.network.clone();
        let store = self.store.clone();
        self.task(
            async move { manager.apply(&store, request).await },
            move |this, ui, result| {
                let (last, refused) = {
                    let mut state = this.network_state.borrow_mut();
                    state.running = None;
                    let last = state.queue.is_empty();
                    (last, last.then(|| state.refused.take()).flatten())
                };
                match result {
                    Ok(list) => {
                        ui.set_network_rows(rows(
                            list.rows
                                .iter()
                                .map(|r| NetworkRow {
                                    id: r.profile.id.as_str().into(),
                                    name: r.profile.spec.name.as_str().into(),
                                    state: r.state.as_str().into(),
                                    detail: r.detail.as_str().into(),
                                    active: r.running,
                                    can_start: r.can_start,
                                    vpn: r.profile.spec.kind.is_vpn(),
                                    saved_password: r.saved_password,
                                    saved_pins: r.saved_pins.into(),
                                    key_changed: r.host_key.is_some(),
                                    label: label(r).into(),
                                    traffic: traffic(r).into(),
                                })
                                .collect(),
                        ));
                        ui.set_network_unreadable(list.unreadable.try_into().unwrap_or(i32::MAX));
                        ui.set_network_active(list.rows.iter().any(|row| row.running));
                        ui.set_network_password_available(list.vpn_password_available);
                        ui.set_network_keyring(list.keyring_available);
                        ui.set_network_os_login(list.vpn_os_login);
                        ui.set_network_keyring_label(list.keyring_label.into());
                        let pending = list
                            .rows
                            .iter()
                            .find_map(|r| r.certificate.as_ref().map(|c| (&r.profile.id, c)));
                        ui.set_network_challenge(
                            pending.map_or("", |(_, c)| c.token.as_str()).into(),
                        );
                        if let Some((id, certificate)) = pending {
                            ui.set_network_challenge_id(id.as_str().into());
                            ui.set_network_server(
                                certificate
                                    .port
                                    .map_or_else(
                                        || certificate.server.clone(),
                                        |port| format!("{}:{port}", certificate.server),
                                    )
                                    .into(),
                            );
                            ui.set_network_can_pin(
                                list.keyring_available && certificate.port.is_some(),
                            );
                            ui.set_network_changed_pin(certificate.changed);
                            ui.set_network_cert_reason(certificate.reason.into());
                            ui.set_network_pin(certificate.fingerprint.as_str().into());
                        }
                        let notice = list.rows.iter().find(|row| {
                            row.profile.spec.kind.is_vpn()
                                && (row.state == "failed"
                                    || row.detail.starts_with("Connected. Could not save"))
                        });
                        ui.set_network_notice(
                            refused
                                .as_deref()
                                .unwrap_or(notice.map_or(list.vpn_note.as_str(), |r| &r.detail))
                                .into(),
                        );
                        let old = std::mem::replace(
                            &mut this.network_state.borrow_mut().items,
                            list.rows,
                        );
                        this.warn_new_changed_key(ui, &old);
                        let open = this.network_state.borrow().form.to_string();
                        if form.is_some_and(|form| form == open) {
                            ui.set_network_editing(false);
                        }
                    }
                    Err(e) => {
                        let text = e.to_string();
                        ui.set_network_notice(text.as_str().into());
                        this.network_state.borrow_mut().refused = (!last).then_some(text);
                    }
                }
                this.network_next();
            },
        );
    }
}

#[cfg(test)]
mod tests {
    use super::size;

    #[test]
    fn sizes_are_short() {
        for (bytes, text) in [
            (0, "0 B"),
            (1023, "1023 B"),
            (1024, "1.0 KiB"),
            (1536, "1.5 KiB"),
            (1024 * 1024 - 1, "1.0 MiB"),
            (5 << 30, "5.0 GiB"),
            (u64::MAX, "16777216.0 TiB"),
        ] {
            assert_eq!(size(bytes), text);
        }
    }
}
