use super::{Client, MainWindow, NetworkRow, rows};
use crate::network::{Action, Password, Row};
use rs_termix_core::{Endpoint, NetworkKind, NetworkSpec};

const PROTOCOLS: [&str; 7] = ["anyconnect", "gp", "nc", "pulse", "fortinet", "f5", "array"];
#[derive(Default)]
pub(super) struct State {
    pub items: Vec<Row>,
    edit: Option<(String, String)>,
    pending: Option<Row>,
    hosts: Vec<rs_termix_core::Host>,
    busy: bool,
}
impl Client {
    pub(super) fn network_action(&self, ui: &MainWindow, action: &str, id: &str) {
        if self.network_state.borrow().busy {
            return;
        }
        let selected = self
            .network_state
            .borrow()
            .items
            .iter()
            .find(|r| r.profile.id == id)
            .cloned();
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
            "network-new" | "network-vpn" | "network-edit" => {
                ui.set_network_password("".into());
                ui.set_network_remember(false);
                ui.set_network_confirm("".into());
                self.network_state.borrow_mut().edit = selected
                    .as_ref()
                    .map(|r| (r.profile.id.clone(), r.profile.revision.clone()));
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
                    NetworkKind::Openconnect => 3,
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
                let kind = match ui.get_network_kind() {
                    1 => NetworkKind::Remote,
                    2 => NetworkKind::Dynamic,
                    3 => NetworkKind::Openconnect,
                    _ => NetworkKind::Local,
                };
                let vpn = matches!(kind, NetworkKind::Openconnect);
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
                };
                let edit = self.network_state.borrow().edit.clone();
                let (id, revision) = (edit.as_ref().map(|e| e.0.clone()), edit.map(|e| e.1));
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
                Action::Trust {
                    id: row.profile.id.clone(),
                    revision: row.profile.revision.clone(),
                    challenge: id.to_owned(),
                    remember: action == "network-remember-pin",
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
                let confirmation = ui.get_network_confirm();
                ui.set_network_confirm("".into());
                if confirmation == "forget" {
                    Action::ForgetVpn {
                        id: row.profile.id,
                        revision: row.profile.revision,
                    }
                } else if confirmation == "remove" {
                    Action::Remove {
                        id: row.profile.id,
                        revision: row.profile.revision,
                    }
                } else if confirmation == "start" {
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
        self.network_state.borrow_mut().busy = true;
        let manager = self.network.clone();
        let store = self.store.clone();
        let saved = matches!(action, "network-save" | "network-connect");
        self.task(
            async move { manager.apply(&store, request).await },
            move |this, ui, result| {
                this.network_state.borrow_mut().busy = false;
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
                                    vpn: r.profile.spec.kind == NetworkKind::Openconnect,
                                    saved_password: r.saved_password,
                                    saved_pins: r.saved_pins.into(),
                                })
                                .collect(),
                        ));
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
                            row.profile.spec.kind == NetworkKind::Openconnect
                                && (row.state == "failed"
                                    || row.detail.starts_with("Connected. Could not save"))
                        });
                        ui.set_network_notice(
                            notice.map_or(list.vpn_note.as_str(), |r| &r.detail).into(),
                        );
                        this.network_state.borrow_mut().items = list.rows;
                        if saved {
                            ui.set_network_editing(false);
                        }
                    }
                    Err(e) => ui.set_network_notice(e.to_string().into()),
                }
            },
        );
    }
}
