//! The forms of the Network page: add and edit a VPN, import an .ovpn file, and tunnels.
use super::{Action, How, Password, Want, Work, replaces, strings, text};
use crate::{
    desktop::{Client, MainWindow, NeededFile, NetworkUi, RadioOption, rows},
    network::{Certificates, DataFile, Import, PROTOCOLS, ProfileFile, SaveVpn, VpnError},
};
use rs_termix_core::{
    Endpoint, NetworkKind, NetworkProfile, NetworkSpec, OpenVpnSpec, REPORTED_SYSTEMS,
    openvpn::Routing, valid_address, valid_gateway, valid_vpn_group, valid_vpn_username,
};
use slint::ComponentHandle;
use std::path::{Path, PathBuf};
use zeroize::Zeroizing;

/// The name of the job that saves a form.
pub(super) const SAVE: &str = "network-form";
pub(super) const NO_KEYRING: &str = if cfg!(target_os = "linux") {
    "Install libsecret-tools to remember passwords."
} else {
    "The system keyring is not available."
};
/// The short name of a protocol.
pub(super) fn protocol(name: &str) -> &'static str {
    let found = PROTOCOLS.iter().find(|known| known.id == name);
    found.map_or("OpenConnect", |known| known.name)
}
const OPENVPN: &str = "OpenVPN — import a file";
/// In the order of the choice. NetworkManager cannot tell what the server wants.
const ROUTINGS: [(Routing, &str); 3] = [
    (Routing::All, "Send all traffic through this VPN"),
    (Routing::VpnOnly, "Only the VPN's own networks"),
    (Routing::Server, "Let the server decide"),
];
const FILE_MAX: u64 = 256 * 1024;
const FILES_MAX: usize = 16;
const KEEP_PASSWORD: &str = "A password is saved on this device. Leave this empty to keep it.";
const KEEP_PASSPHRASE: &str = "A passphrase is saved on this device. Leave this empty to keep it.";
const PROTECTED: &str = "Only if the private key is protected.";

const NO_SERVER: &str = "Enter the server address your provider gave you.";
const BAD_SERVER: &str = "This is not a valid server address.";
const NO_TYPE: &str =
    "Choose the VPN type. It is usually the name of the app your provider tells you to install.";
const BAD_USERNAME: &str = "This username contains characters that are not allowed.";
const BAD_PASSWORD: &str = "Passwords can have up to 1024 bytes on one line.";
const BAD_CERTIFICATE: &str = "This is not a PEM or PKCS#12 certificate file.";
const NO_KEY: &str = "This file has no private key. Add the key file too.";
const NAME_TAKEN: &str = "Another profile already uses this name.";
const TOO_MANY: &str = "You can save up to 64 tunnels and VPNs.";
const ACTIVE: &str = "Disconnect this VPN before changing it.";

type Part = (String, Zeroizing<Vec<u8>>);
/// An .ovpn file and what was added to it. No `Debug`: it can hold keys.
#[derive(Clone)]
pub(super) struct File {
    name: String,
    text: Zeroizing<String>,
    files: Vec<Part>,
    skip_unknown: bool,
}
fn data(parts: &[Part]) -> Vec<DataFile> {
    let part = |(name, data): &Part| DataFile {
        name: name.clone(),
        data: data.clone(),
    };
    parts.iter().map(part).collect()
}
impl File {
    pub(super) fn import(&self) -> Import {
        Import {
            file: ProfileFile {
                name: self.name.clone(),
                text: self.text.clone(),
            },
            files: data(&self.files),
            skip_unknown: self.skip_unknown,
        }
    }
    /// A later file with the same name replaces the earlier one.
    fn add(&mut self, part: Part) {
        self.files.retain(|(name, _)| *name != part.0);
        if self.files.len() < FILES_MAX {
            self.files.push(part);
        }
    }
}

#[derive(Default)]
pub(super) struct Form {
    /// Counts the opened forms, so that a finished save closes only its own.
    number: u64,
    edit: Option<NetworkProfile>,
    file: Option<File>,
    /// What the file says, with the routing it starts with.
    openvpn: Option<OpenVpnSpec>,
    /// Certificates that were dropped before their .ovpn file.
    loose: Vec<Part>,
    certificate: Option<Part>,
    key: Option<Part>,
    remove_certificate: bool,
    /// The VPN form that is being saved.
    sent: Option<Sent>,
}
/// Needed after the save. No `Debug`: it carries what the user typed.
#[derive(Clone)]
struct Sent {
    id: Option<String>,
    name: String,
    /// The profiles before it.
    before: Vec<String>,
    password: Option<Password>,
    passphrase: Option<Password>,
    remember: bool,
    reconnect: bool,
    launch: bool,
    options: (bool, bool),
}

/// What a file is for.
#[derive(Clone)]
pub(super) enum Target {
    /// An .ovpn file with its certificates, in any order.
    Profile,
    /// A file that the profile refers to by this name.
    Needed(String),
    Certificate,
    Key,
    /// The missing certificates of a saved profile.
    Row(String),
}

/// What a PEM or PKCS#12 file has.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct Found {
    certificate: bool,
    key: bool,
    /// It needs a passphrase, or may need one.
    locked: bool,
}
fn look(data: &[u8]) -> Found {
    // A PKCS#12 file is a sequence that starts with version 3.
    let header = match data {
        [0x30, 0x81, ..] => 3,
        [0x30, 0x82, ..] => 4,
        [0x30, 0x83, ..] => 5,
        [0x30, ..] => 2,
        _ => 0,
    };
    if header > 0 {
        let is = data
            .get(header..)
            .is_some_and(|d| d.starts_with(&[2, 1, 3]));
        return Found {
            certificate: is,
            key: is,
            locked: is,
        };
    }
    let Ok(text) = std::str::from_utf8(data) else {
        return Found::default();
    };
    let key = text.contains("PRIVATE KEY-----");
    Found {
        certificate: text.contains("-----BEGIN CERTIFICATE-----"),
        key,
        locked: key
            && (text.contains("-----BEGIN ENCRYPTED PRIVATE KEY-----")
                || text.contains("Proc-Type: 4,ENCRYPTED")),
    }
}

/// Only an ordinary file of a sensible size.
async fn read(path: PathBuf) -> Result<Part, String> {
    use tokio::io::AsyncReadExt;
    let name = path.file_name().unwrap_or(path.as_os_str());
    let name = crate::ssh::plain(&name.to_string_lossy());
    let unreadable = |_| format!("Could not read {name}.");
    let meta = tokio::fs::metadata(&path).await.map_err(unreadable)?;
    if !meta.is_file() {
        return Err(format!("{name} is not a file."));
    }
    let mut data = Zeroizing::new(Vec::with_capacity(meta.len().min(FILE_MAX) as usize + 1));
    let file = tokio::fs::File::open(&path).await.map_err(unreadable)?;
    let mut file = file.take(FILE_MAX + 1);
    file.read_to_end(&mut data).await.map_err(unreadable)?;
    if data.len() as u64 > FILE_MAX {
        return Err(format!("{name} is larger than 256 KiB."));
    }
    Ok((name, data))
}
pub(in crate::desktop) fn is_profile(path: &Path) -> bool {
    let extension = path.extension().and_then(|e| e.to_str());
    extension.is_some_and(|e| e.eq_ignore_ascii_case("ovpn") || e.eq_ignore_ascii_case("conf"))
}
/// The profile among some files, and the rest.
fn split(parts: Vec<Part>) -> Result<(Option<File>, Vec<Part>), String> {
    let (mut profiles, rest): (Vec<_>, Vec<_>) = parts
        .into_iter()
        .partition(|(name, _)| is_profile(Path::new(name)));
    if profiles.len() > 1 {
        return Err("Add one .ovpn file at a time.".into());
    }
    let Some((name, data)) = profiles.pop() else {
        return Ok((None, rest));
    };
    let text = std::str::from_utf8(&data)
        .map_err(|_| "This does not look like an OpenVPN profile.".to_owned())?;
    let file = File {
        name,
        text: Zeroizing::new(text.to_owned()),
        files: vec![],
        skip_unknown: false,
    };
    Ok((Some(file), rest))
}

fn typed(value: slint::SharedString) -> Option<Password> {
    (!value.is_empty()).then(|| Password(value.to_string()))
}
fn valid_secret(value: &str) -> bool {
    value.len() <= 1024 && !value.contains(['\n', '\r', '\0'])
}
fn port(text: &str) -> Option<u16> {
    text.trim().parse().ok().filter(|port| *port > 0)
}

fn routing_index(routing: Routing) -> i32 {
    match routing {
        Routing::VpnOnly => 1,
        // Not offered on Linux, where it behaves like the first one.
        Routing::Server if !cfg!(target_os = "linux") => 2,
        _ => 0,
    }
}
fn networks(spec: &OpenVpnSpec) -> Vec<String> {
    let list = |label: &'static str, values: &[String]| {
        values
            .iter()
            .map(|v| format!("{label}: {v}"))
            .collect::<Vec<_>>()
    };
    [
        list("Network", &spec.routes),
        list("DNS server", &spec.dns),
        list("Search domain", &spec.domains),
    ]
    .concat()
}
fn servers(spec: &OpenVpnSpec) -> String {
    let server = |r: &rs_termix_core::openvpn::Remote| {
        if r.host.contains(':') {
            format!("[{}]:{}", r.host, r.port)
        } else {
            format!("{}:{}", r.host, r.port)
        }
    };
    spec.remotes
        .iter()
        .map(server)
        .collect::<Vec<_>>()
        .join(", ")
}

impl Client {
    pub(super) fn install_forms(&self, ui: &MainWindow) {
        let page = ui.global::<NetworkUi>();
        let choices = &ROUTINGS[..if cfg!(target_os = "linux") { 2 } else { 3 }];
        let option = |(_, label): &(Routing, &str)| RadioOption {
            label: (*label).into(),
            ..Default::default()
        };
        page.set_routings(rows(choices.iter().map(option).collect()));
        let systems = std::iter::once("The real one".to_owned());
        let names = REPORTED_SYSTEMS.iter().map(|name| match *name {
            "linux" => "Linux".to_owned(),
            "linux-64" => "Linux, 64 bit".to_owned(),
            "win" => "Windows".to_owned(),
            "mac-intel" => "macOS".to_owned(),
            "android" => "Android".to_owned(),
            "apple-ios" => "iOS".to_owned(),
            other => other.to_owned(),
        });
        page.set_systems(strings(systems.chain(names)));
    }

    /// Empty every field, and show `view`.
    fn open_form(&self, ui: &MainWindow, view: &str, edit: Option<NetworkProfile>) {
        let page = ui.global::<NetworkUi>();
        page.set_editing(edit.is_some());
        {
            let mut state = self.network_state.borrow_mut();
            let form = &mut state.form;
            let loose = std::mem::take(&mut form.loose);
            *form = Form {
                number: form.number + 1,
                edit,
                loose,
                sent: form.sent.take(),
                ..Default::default()
            };
        }
        self.clear_errors(ui);
        self.notice(ui, "", false);
        for set in [
            NetworkUi::set_name,
            NetworkUi::set_server,
            NetworkUi::set_username,
            NetworkUi::set_password,
            NetworkUi::set_password_hint,
            NetworkUi::set_passphrase,
            NetworkUi::set_certificate,
            NetworkUi::set_key_file,
            NetworkUi::set_group,
            NetworkUi::set_servers,
            NetworkUi::set_signs_in,
            NetworkUi::set_form_setup,
            NetworkUi::set_launch_hint,
            NetworkUi::set_target,
        ] {
            set(&page, "".into());
        }
        for set in [
            NetworkUi::set_problems,
            NetworkUi::set_warnings,
            NetworkUi::set_unknown,
            NetworkUi::set_refused,
            NetworkUi::set_ignored,
            NetworkUi::set_networks,
        ] {
            set(&page, strings([]));
        }
        for set in [
            NetworkUi::set_busy,
            NetworkUi::set_ask_passphrase,
            NetworkUi::set_ask_key,
            NetworkUi::set_has_certificate,
            NetworkUi::set_remember,
            NetworkUi::set_advanced,
            NetworkUi::set_launch,
            NetworkUi::set_asks_check,
            NetworkUi::set_skip_unknown,
            NetworkUi::set_show_ignored,
            NetworkUi::set_needed_now,
        ] {
            set(&page, false);
        }
        page.set_passphrase_hint(PROTECTED.into());
        page.set_certificate_hint("One PEM or PKCS#12 file.".into());
        page.set_needed(rows(vec![]));
        page.set_ask_password(true);
        page.set_check(true);
        page.set_reconnect(true);
        page.set_type(-1);
        page.set_system(0);
        page.set_routing(0);
        page.set_view(view.into());
        page.set_form(page.get_form() + 1);
    }
    fn close_form(&self, ui: &MainWindow) {
        // Empties the fields as well, with the secrets in them.
        self.open_form(ui, "", None);
        let mut state = self.network_state.borrow_mut();
        state.form.loose.clear();
        drop(state);
        let page = ui.global::<NetworkUi>();
        page.set_ask_row("".into());
        page.set_back(page.get_back() + 1);
    }
    fn clear_errors(&self, ui: &MainWindow) {
        let page = ui.global::<NetworkUi>();
        for set in [
            NetworkUi::set_name_error,
            NetworkUi::set_server_error,
            NetworkUi::set_type_error,
            NetworkUi::set_username_error,
            NetworkUi::set_password_error,
            NetworkUi::set_passphrase_error,
            NetworkUi::set_certificate_error,
            NetworkUi::set_key_error,
            NetworkUi::set_group_error,
            NetworkUi::set_host_error,
            NetworkUi::set_port_error,
            NetworkUi::set_target_error,
            NetworkUi::set_target_port_error,
        ] {
            set(&page, "".into());
        }
    }

    fn vpn_form(&self, ui: &MainWindow, profile: Option<NetworkProfile>) {
        let id = profile.as_ref().map_or("", |p| &p.id).to_owned();
        let spec = profile.as_ref().map(|p| p.spec.clone());
        let openvpn = spec.as_ref().and_then(|s| s.openvpn.clone());
        let view = if openvpn.is_some() { "openvpn" } else { "vpn" };
        self.open_form(ui, view, profile);
        let page = ui.global::<NetworkUi>();
        let state = self.network_state.borrow();
        let kind = spec.as_ref().map_or(NetworkKind::Openconnect, |s| s.kind);
        page.set_form_setup(state.setup(kind).unwrap_or_default().into());
        let mut types: Vec<_> = PROTOCOLS
            .iter()
            .map(|known| format!("{} ({})", known.name, known.app))
            .collect();
        if spec.is_none() {
            types.push(OPENVPN.into());
        }
        page.set_types(strings(types));
        let row = state.row(&id).cloned();
        drop(state);
        if let Some(other) = self.launches(&id) {
            page.set_launch_hint(replaces(other).into());
        }
        let Some(spec) = spec else {
            return;
        };
        page.set_name(spec.name.into());
        page.set_server(spec.gateway.into());
        page.set_username(spec.username.into());
        page.set_group(spec.group.into());
        let index = PROTOCOLS.iter().position(|known| known.id == spec.protocol);
        page.set_type(index.map_or(-1, |i| i as i32));
        let index = REPORTED_SYSTEMS.iter().position(|name| *name == spec.os);
        page.set_system(index.map_or(0, |i| i as i32 + 1));
        let mut needs = spec.needs;
        if let Some(openvpn) = openvpn {
            page.set_servers(servers(&openvpn).into());
            page.set_routing(routing_index(openvpn.routing));
            page.set_networks(strings(networks(&openvpn)));
            page.set_ask_password(openvpn.password);
            if openvpn.unchecked {
                let warning = "This VPN does not check that the server is really a server. Another user of this VPN could impersonate it.";
                page.set_warnings(strings([warning.to_owned()]));
            }
            needs = openvpn.needs;
        } else if !needs.is_empty() {
            page.set_certificate_hint("A certificate is stored on this device.".into());
            page.set_has_certificate(true);
        }
        page.set_ask_passphrase(needs.iter().any(|kind| kind == "key" || kind == "pkcs12"));
        if let Some(row) = row {
            if !row.missing.is_empty() {
                let hint = "This VPN needs a certificate that is not on this device.";
                page.set_certificate_hint(hint.into());
            }
            if row.saved_password {
                page.set_password_hint(KEEP_PASSWORD.into());
            }
            if row.saved_passphrase {
                page.set_passphrase_hint(KEEP_PASSPHRASE.into());
            }
            page.set_remember(row.saved_password || row.saved_passphrase);
            if let Some(options) = row.options {
                page.set_reconnect(options.reconnect);
                page.set_launch(options.on_launch);
            }
        }
    }

    fn tunnel_form(&self, ui: &MainWindow, profile: Option<NetworkProfile>) {
        let spec = profile.as_ref().map(|p| p.spec.clone());
        self.open_form(ui, "tunnel", profile);
        let hosts = self.hosts.borrow().clone();
        let page = ui.global::<NetworkUi>();
        let label = |h: &rs_termix_core::Host| {
            format!("{} · {}@{}:{}", h.name, h.username, h.address, h.port)
        };
        page.set_hosts(strings(hosts.iter().map(label)));
        let saved = spec.as_ref().and_then(|s| s.host.as_ref());
        let index = match saved {
            Some(host) => hosts.iter().position(|h| Endpoint::from(h) == *host),
            None => (hosts.len() == 1).then_some(0),
        };
        page.set_host(index.map_or(-1, |i| i as i32));
        self.network_state.borrow_mut().hosts = hosts;
        page.set_kind(0);
        page.set_port("8080".into());
        page.set_target_port("80".into());
        let Some(spec) = spec else {
            return;
        };
        page.set_name(spec.name.into());
        page.set_kind(match spec.kind {
            NetworkKind::Remote => 1,
            NetworkKind::Dynamic => 2,
            _ => 0,
        });
        page.set_port(spec.listen_port.to_string().into());
        page.set_target(spec.target.into());
        if spec.target_port > 0 {
            page.set_target_port(spec.target_port.to_string().into());
        }
    }

    pub(super) fn form_action(&self, ui: &MainWindow, action: &str, arg: &str) {
        let page = ui.global::<NetworkUi>();
        match action {
            "network-vpn-new" => self.vpn_form(ui, None),
            "network-new" => self.tunnel_form(ui, None),
            "network-edit" | "network-vpn-edit" => {
                let row = self.network_state.borrow().row(arg).cloned();
                let Some(row) = row else {
                    return;
                };
                if row.running {
                    self.notice(ui, ACTIVE, true);
                } else if row.profile.spec.kind.is_vpn() {
                    self.vpn_form(ui, Some(row.profile));
                } else {
                    self.tunnel_form(ui, Some(row.profile));
                }
            }
            "network-cancel" => self.close_form(ui),
            "network-vpn-type" => {
                page.set_type_error("".into());
                if arg == PROTOCOLS.len().to_string() {
                    page.set_type(-1);
                    self.choose(ui, Target::Profile);
                }
            }
            "network-vpn-import" => self.choose(ui, Target::Profile),
            "network-vpn-import-path" => self.open_files(ui, Target::Profile, vec![arg.into()]),
            "network-vpn-files" => {
                let target = match arg {
                    "certificate" => Target::Certificate,
                    "key" => Target::Key,
                    _ => match arg.strip_prefix("file:") {
                        Some(name) => Target::Needed(name.into()),
                        None => Target::Row(arg.into()),
                    },
                };
                self.choose(ui, target);
            }
            "network-vpn-files-remove" => {
                {
                    let form = &mut self.network_state.borrow_mut().form;
                    (form.certificate, form.key) = (None, None);
                    form.remove_certificate = form.edit.is_some();
                }
                page.set_certificate("".into());
                if page.get_has_certificate() {
                    let hint = "The certificate is removed when you save.";
                    page.set_certificate_hint(hint.into());
                }
                self.show_certificate(ui);
            }
            "network-vpn-save" => self.save_vpn_form(ui, false),
            "network-vpn-save-connect" => self.save_vpn_form(ui, true),
            "network-save" => self.save_tunnel(ui),
            _ => {}
        }
    }

    fn choose(&self, ui: &MainWindow, target: Target) {
        let several = matches!(target, Target::Profile | Target::Row(_));
        let title = match &target {
            Target::Profile => "Import .ovpn",
            Target::Row(_) => "Choose the .ovpn file of this VPN and its certificate files",
            Target::Needed(name) => &format!("Choose {name}"),
            Target::Certificate => "Choose the client certificate",
            Target::Key => "Choose the private key file",
        };
        let dialog = rfd::AsyncFileDialog::new().set_title(title);
        let _ = ui;
        self.task(
            async move {
                let files = if several {
                    dialog.pick_files().await.unwrap_or_default()
                } else {
                    dialog.pick_file().await.into_iter().collect()
                };
                files
                    .iter()
                    .map(|f| f.path().to_owned())
                    .collect::<Vec<_>>()
            },
            |this, ui, paths| {
                if paths.is_empty() {
                    this.check_chooser(|ui, text| {
                        let page = ui.global::<NetworkUi>();
                        page.set_notice_bad(true);
                        page.set_notice(text.into());
                    });
                } else {
                    this.open_files(ui, target, paths);
                }
            },
            // No busy state.
            |_, _| {},
        );
    }

    /// A file that was dropped on the page.
    pub(in crate::desktop) fn network_dropped(&self, ui: &MainWindow, path: PathBuf) {
        self.open_files(ui, Target::Profile, vec![path]);
    }

    pub(super) fn open_files(&self, ui: &MainWindow, target: Target, mut paths: Vec<PathBuf>) {
        let _ = ui;
        paths.truncate(FILES_MAX);
        self.task(
            async move {
                let mut parts = vec![];
                for path in paths {
                    parts.push(read(path).await?);
                }
                Ok::<_, String>(parts)
            },
            |this, ui, parts| {
                let result = parts.and_then(|parts| this.opened(ui, target, parts));
                if let Err(text) = result {
                    this.notice(ui, &text, true);
                }
            },
            // No busy state.
            |_, _| {},
        );
    }

    fn opened(&self, ui: &MainWindow, target: Target, mut parts: Vec<Part>) -> Result<(), String> {
        let page = ui.global::<NetworkUi>();
        match target {
            Target::Profile => {
                let (file, rest) = split(parts)?;
                let mut state = self.network_state.borrow_mut();
                state.form.loose.extend(rest);
                state.form.loose.truncate(FILES_MAX);
                if let Some(mut file) = file {
                    for part in std::mem::take(&mut state.form.loose) {
                        file.add(part);
                    }
                    drop(state);
                    self.preview(ui, file, true);
                } else if let Some(mut file) = state.form.file.clone() {
                    for part in std::mem::take(&mut state.form.loose) {
                        file.add(part);
                    }
                    drop(state);
                    self.preview(ui, file, false);
                } else {
                    drop(state);
                    self.notice(ui, "Now add the .ovpn file that belongs to it.", false);
                }
            }
            Target::Needed(name) => {
                let file = self.network_state.borrow().form.file.clone();
                if let (Some(mut file), Some((_, data))) = (file, parts.pop()) {
                    file.add((name, data));
                    self.preview(ui, file, false);
                }
            }
            Target::Certificate => {
                let Some(part) = parts.pop() else {
                    return Ok(());
                };
                if !look(&part.1).certificate {
                    page.set_certificate_error(BAD_CERTIFICATE.into());
                    return Ok(());
                }
                page.set_certificate_error("".into());
                page.set_certificate(part.0.as_str().into());
                let mut state = self.network_state.borrow_mut();
                state.form.certificate = Some(part);
                state.form.key = None;
                state.form.remove_certificate = false;
                drop(state);
                self.show_certificate(ui);
            }
            Target::Key => {
                let Some(part) = parts.pop() else {
                    return Ok(());
                };
                if !look(&part.1).key {
                    page.set_key_error(NO_KEY.into());
                    return Ok(());
                }
                self.network_state.borrow_mut().form.key = Some(part);
                self.show_certificate(ui);
            }
            Target::Row(id) => {
                let (file, rest) = split(parts)?;
                let mut file = file.ok_or("Choose the .ovpn file of this VPN.")?;
                rest.into_iter().for_each(|part| file.add(part));
                self.notice(ui, "", false);
                let want = Want::new(&id, How::Files(file));
                self.enqueue("files", id, Work::Want(want));
            }
        }
        Ok(())
    }

    /// Which fields the chosen certificate needs.
    fn show_certificate(&self, ui: &MainWindow) {
        let page = ui.global::<NetworkUi>();
        let state = self.network_state.borrow();
        let found = |part: &Option<Part>| part.as_ref().map_or_else(Found::default, |p| look(&p.1));
        let (certificate, key) = (found(&state.form.certificate), found(&state.form.key));
        let alone = certificate.certificate && !certificate.key;
        page.set_ask_key(alone);
        page.set_key_error(if alone && !key.key { NO_KEY } else { "" }.into());
        let name = state.form.key.as_ref().map_or("", |(name, _)| name);
        page.set_key_file(name.into());
        page.set_ask_passphrase(certificate.locked || key.locked);
        page.set_passphrase("".into());
        page.set_passphrase_hint(PROTECTED.into());
    }

    /// Read `file` and show its review. Nothing is stored.
    fn preview(&self, ui: &MainWindow, file: File, new: bool) {
        let number = {
            let state = self.network_state.borrow();
            state.form.number
        };
        let _ = ui;
        let import = file.import();
        self.task(
            async move {
                let read = tokio::task::spawn_blocking(move || import.preview()).await;
                read.map_err(anyhow::Error::from).and_then(|r| r)
            },
            move |this, ui, result| {
                if this.network_state.borrow().form.number != number {
                    return;
                }
                let read = match result {
                    Ok(read) => read,
                    Err(error) => return this.notice(ui, &error.to_string(), true),
                };
                let page = ui.global::<NetworkUi>();
                if new {
                    this.open_form(ui, "import", None);
                    page.set_name(read.name.as_str().into());
                    page.set_username(read.username.as_deref().unwrap_or_default().into());
                    page.set_routing(routing_index(read.openvpn.routing));
                    let state = this.network_state.borrow();
                    let setup = state.setup(NetworkKind::Openvpn).unwrap_or_default();
                    page.set_form_setup(setup.into());
                } else {
                    this.notice(ui, "", false);
                    // The file with the sign-in was added later.
                    if let Some(name) = read
                        .username
                        .as_deref()
                        .filter(|_| page.get_username().is_empty())
                    {
                        page.set_username(name.into());
                    }
                }
                let review = &read.review;
                page.set_servers(review.servers.join(", ").into());
                page.set_signs_in(review.sign_in.join(", ").into());
                page.set_ask_password(read.openvpn.password);
                let locked = review.sign_in.contains(&"Passphrase of the private key");
                page.set_ask_passphrase(locked || read.openvpn.needs.iter().any(|n| n == "pkcs12"));
                page.set_password_hint(
                    if read.has_password {
                        "The file contains a password. Leave this empty to use it."
                    } else {
                        ""
                    }
                    .into(),
                );
                let mut needed: Vec<_> = review
                    .missing
                    .iter()
                    .map(|missing| NeededFile {
                        key: format!("file:{}", missing.file_name).into(),
                        label: format!(
                            "{}: {}",
                            text::material(missing.material),
                            missing.file_name
                        )
                        .into(),
                        optional: false,
                    })
                    .collect();
                page.set_needed_now(!needed.is_empty());
                needed.extend(review.sign_in_file.iter().map(|name| NeededFile {
                    key: format!("file:{name}").into(),
                    label: format!("Username and password: {name}").into(),
                    optional: true,
                }));
                page.set_needed(rows(needed));
                page.set_warnings(strings(review.warnings.iter().map(|w| w.to_string())));
                // The importer ticks the box itself, so the check is only then an option
                // that the file did not bring.
                page.set_asks_check(
                    review
                        .warnings
                        .iter()
                        .any(|w| w.contains("really a server")),
                );
                macro_rules! lines {
                    ($list:expr) => {
                        strings($list.iter().map(|line| match line.line {
                            0 => line.text.to_owned(),
                            n => format!("Line {n}, {}: {}", line.directive, line.text),
                        }))
                    };
                }
                page.set_problems(lines!(review.problems));
                page.set_unknown(lines!(review.unknown));
                page.set_refused(lines!(review.refused));
                page.set_ignored(lines!(review.ignored));
                page.set_networks(strings(networks(&read.openvpn)));
                let mut state = this.network_state.borrow_mut();
                state.form.openvpn = Some(read.openvpn);
                state.form.file = Some(file);
            },
            // No busy state.
            |_, _| {},
        );
    }

    /// Every error beside its field. True if there is none.
    fn check_vpn_form(&self, ui: &MainWindow, imported: bool) -> bool {
        self.clear_errors(ui);
        let page = ui.global::<NetworkUi>();
        let mut fine = true;
        let mut error = |set: fn(&_, _), text: &str| {
            set(&page, text.into());
            fine = false;
        };
        let openvpn = imported || page.get_view() == "openvpn";
        if !openvpn {
            let server = page.get_server();
            if server.trim().is_empty() {
                error(NetworkUi::set_server_error, NO_SERVER);
            } else if !valid_gateway(server.trim()) {
                error(NetworkUi::set_server_error, BAD_SERVER);
            }
            if usize::try_from(page.get_type()).map_or(true, |i| i >= PROTOCOLS.len()) {
                error(NetworkUi::set_type_error, NO_TYPE);
            }
            if !valid_vpn_group(page.get_group().trim()) {
                error(
                    NetworkUi::set_group_error,
                    "This group contains characters that are not allowed.",
                );
                page.set_advanced(true);
            }
        }
        if !valid_vpn_username(page.get_username().trim()) {
            error(NetworkUi::set_username_error, BAD_USERNAME);
        }
        if !valid_secret(&page.get_password()) {
            error(NetworkUi::set_password_error, BAD_PASSWORD);
        }
        if !valid_secret(&page.get_passphrase()) {
            error(NetworkUi::set_passphrase_error, BAD_PASSWORD);
        }
        let state = self.network_state.borrow();
        let form = &state.form;
        if page.get_ask_key() && form.key.is_none() {
            error(NetworkUi::set_key_error, NO_KEY);
        }
        let name = page.get_name();
        let own = form.edit.as_ref().map(|p| p.id.as_str());
        let taken = |r: &super::Row| {
            r.profile.spec.name == name.trim() && Some(r.profile.id.as_str()) != own
        };
        if state.items.iter().any(taken) {
            error(NetworkUi::set_name_error, NAME_TAKEN);
            page.set_advanced(true);
        }
        fine
    }

    fn save_vpn_form(&self, ui: &MainWindow, connect: bool) {
        let page = ui.global::<NetworkUi>();
        let view = page.get_view();
        let imported = view == "import";
        if page.get_busy() || !matches!(view.as_str(), "vpn" | "import" | "openvpn") {
            return;
        }
        if imported && !page.get_blocked().is_empty() || !self.check_vpn_form(ui, imported) {
            return;
        }
        let trimmed = |text: slint::SharedString| text.trim().to_owned();
        let mut state = self.network_state.borrow_mut();
        let edit = state.form.edit.clone();
        let mut spec = match &edit {
            Some(profile) => profile.spec.clone(),
            None => empty(if imported {
                NetworkKind::Openvpn
            } else {
                NetworkKind::Openconnect
            }),
        };
        spec.name = trimmed(page.get_name());
        spec.username = trimmed(page.get_username());
        let mut openvpn = if imported {
            state.form.openvpn.clone()
        } else {
            spec.openvpn.take()
        };
        if let Some(openvpn) = &mut openvpn {
            let index = page.get_routing();
            // An unchanged choice keeps "Let the server decide", which reads like the first.
            if index != routing_index(openvpn.routing) {
                openvpn.routing = ROUTINGS[index.clamp(0, 2) as usize].0;
            }
            if imported {
                openvpn.unchecked = page.get_asks_check() && !page.get_check();
            }
        } else {
            spec.gateway = trimmed(page.get_server());
            spec.protocol = PROTOCOLS[page.get_type() as usize].id.into();
            spec.group = trimmed(page.get_group());
            let system = usize::try_from(page.get_system() - 1).ok();
            let system = system.and_then(|i| REPORTED_SYSTEMS.get(i));
            spec.os = system.map_or(String::new(), |name| name.to_string());
        }
        spec.openvpn = openvpn;
        if let Some(file) = &mut state.form.file {
            file.skip_unknown = page.get_skip_unknown();
        }
        let parts: Vec<_> = [&state.form.certificate, &state.form.key]
            .into_iter()
            .flatten()
            .cloned()
            .collect();
        let certificate = (!parts.is_empty()).then(|| Certificates {
            files: data(&parts),
        });
        let options = edit.as_ref().and_then(|p| state.row(&p.id)?.options);
        let sent = Sent {
            id: edit.as_ref().map(|p| p.id.clone()),
            name: spec.name.clone(),
            before: state.items.iter().map(|r| r.profile.id.clone()).collect(),
            password: typed(page.get_password()),
            passphrase: typed(page.get_passphrase()),
            remember: page.get_remember() && page.get_no_keyring().is_empty(),
            reconnect: page.get_reconnect(),
            launch: page.get_launch(),
            options: options.map_or((true, false), |o| (o.reconnect, o.on_launch)),
        };
        // A box that stayed ticked has nothing to remember without a new secret.
        let secret = sent.password.is_some() || sent.passphrase.is_some();
        let (id, revision) = edit.map(|p| (p.id, p.revision)).unzip();
        let save = SaveVpn {
            id,
            revision,
            spec,
            import: state
                .form
                .file
                .as_ref()
                .filter(|_| imported)
                .map(File::import),
            certificate,
            remove_certificate: state.form.remove_certificate,
            password: sent.password.clone(),
            passphrase: sent.passphrase.clone(),
            remember: sent.remember && (secret || connect || imported),
            connect,
            replace: false,
        };
        if connect {
            self.background
                .clicked(sent.id.as_deref().unwrap_or_default());
        }
        state.form.sent = Some(sent);
        let number = state.form.number.to_string();
        drop(state);
        self.notice(ui, "", false);
        page.set_busy(true);
        self.enqueue(SAVE, number, Work::action(Action::SaveVpn(Box::new(save))));
    }

    fn save_tunnel(&self, ui: &MainWindow) {
        let page = ui.global::<NetworkUi>();
        if page.get_busy() || page.get_view() != "tunnel" {
            return;
        }
        self.clear_errors(ui);
        let mut spec = empty(match page.get_kind() {
            1 => NetworkKind::Remote,
            2 => NetworkKind::Dynamic,
            _ => NetworkKind::Local,
        });
        let state = self.network_state.borrow();
        let host = usize::try_from(page.get_host()).ok();
        spec.host = host.and_then(|i| state.hosts.get(i)).map(Endpoint::from);
        spec.name = page.get_name().trim().to_owned();
        let edit = state.form.edit.clone();
        let own = edit.as_ref().map(|p| p.id.as_str());
        let taken =
            |r: &super::Row| r.profile.spec.name == spec.name && Some(r.profile.id.as_str()) != own;
        let taken = state.items.iter().any(taken);
        let (no_hosts, number) = (state.hosts.is_empty(), state.form.number.to_string());
        drop(state);
        const PORT: &str = "Use a port from 1 to 65535.";
        let mut fine = true;
        let mut error = |set: fn(&_, _), text: &str| {
            set(&page, text.into());
            fine = false;
        };
        if spec.name.is_empty() {
            error(NetworkUi::set_name_error, "Enter a name.");
        } else if taken {
            error(NetworkUi::set_name_error, NAME_TAKEN);
        }
        if spec.host.is_none() {
            let text = if no_hosts {
                "Save an SSH host first."
            } else {
                "Choose a saved SSH host."
            };
            error(NetworkUi::set_host_error, text);
        }
        match port(&page.get_port()) {
            Some(port) => spec.listen_port = port,
            None => error(NetworkUi::set_port_error, PORT),
        }
        if spec.kind != NetworkKind::Dynamic {
            spec.target = page.get_target().trim().to_owned();
            if !valid_address(&spec.target) {
                error(
                    NetworkUi::set_target_error,
                    "Enter the host name or IP address of the target.",
                );
            }
            match port(&page.get_target_port()) {
                Some(port) => spec.target_port = port,
                None => error(NetworkUi::set_target_port_error, PORT),
            }
        }
        if !fine {
            return;
        }
        self.network_state.borrow_mut().form.sent = None;
        self.notice(ui, "", false);
        page.set_busy(true);
        let (id, revision) = edit.map(|p| (p.id, p.revision)).unzip();
        self.enqueue(
            SAVE,
            number,
            Work::action(Action::Save {
                id,
                revision,
                spec: Box::new(spec),
            }),
        );
    }

    /// The name on the form that was just saved, while its profile is not listed yet.
    pub(super) fn form_name(&self) -> Option<String> {
        let state = self.network_state.borrow();
        let name = state.form.sent.as_ref().map(|sent| sent.name.clone());
        name.map(|name| {
            if name.is_empty() {
                "this VPN".into()
            } else {
                name
            }
        })
    }

    /// The form `number` is stored, as `saved` if it could not connect. Close it and return
    /// what has to be repeated to connect.
    pub(super) fn form_saved(&self, ui: &MainWindow, number: &str, saved: Option<&str>) -> Want {
        let sent = {
            let mut state = self.network_state.borrow_mut();
            // Kept for its name if a question follows.
            let sent = state.form.sent.take();
            if saved.is_some() {
                state.form.sent = sent.clone().map(|sent| Sent {
                    password: None,
                    passphrase: None,
                    ..sent
                });
            }
            sent
        };
        let open = self.network_state.borrow().form.number.to_string() == number;
        if open {
            self.close_form(ui);
        }
        let Some(sent) = sent else {
            return Want::connect("");
        };
        let id = saved.map(str::to_owned).or(sent.id).or_else(|| {
            let state = self.network_state.borrow();
            let mut ids = state.items.iter().map(|r| &r.profile.id);
            ids.find(|id| !sent.before.contains(id)).cloned()
        });
        let id = id.unwrap_or_default();
        if saved.is_some() {
            self.enqueue("network-refresh", String::new(), Work::action(Action::List));
        }
        if !id.is_empty() && (sent.reconnect, sent.launch) != sent.options {
            let options = Action::VpnOptions {
                id: id.clone(),
                reconnect: sent.reconnect,
                on_launch: sent.launch,
            };
            self.enqueue("options", id.clone(), Work::action(options));
        }
        let how = How::Connect {
            password: sent.password,
            passphrase: sent.passphrase,
            remember: sent.remember,
        };
        Want::new(&id, how)
    }

    /// The task of a save ended without an answer. The form can be used again.
    pub(super) fn form_lost(&self, ui: &MainWindow, number: &str) {
        if self.network_state.borrow().form.number.to_string() == number {
            ui.global::<NetworkUi>().set_busy(false);
        }
    }

    /// Every typed value stays.
    pub(super) fn form_refused(&self, ui: &MainWindow, number: &str, text: &str) {
        let page = ui.global::<NetworkUi>();
        let state = self.network_state.borrow();
        let open = state.form.number.to_string() == number;
        drop(state);
        if !open {
            self.notice(ui, text, true);
            return;
        }
        page.set_busy(false);
        let wrong = VpnError::PassphraseWrong.message();
        let field: Option<(fn(&_, _), &str)> = match text {
            "A network profile already uses that name" => {
                page.set_advanced(true);
                Some((NetworkUi::set_name_error, NAME_TAKEN))
            }
            "Invalid VPN gateway" => Some((NetworkUi::set_server_error, BAD_SERVER)),
            "Invalid VPN username" => Some((NetworkUi::set_username_error, BAD_USERNAME)),
            "Add a PEM file or a PKCS#12 file." => {
                Some((NetworkUi::set_certificate_error, BAD_CERTIFICATE))
            }
            "Add the certificate together with its private key." => {
                Some((NetworkUi::set_key_error, NO_KEY))
            }
            text if text == wrong => Some((NetworkUi::set_passphrase_error, text)),
            _ => None,
        };
        if let Some((set, text)) = field {
            set(&page, text.into());
            return;
        }
        let text = match text {
            "At most 64 network profiles are supported" => TOO_MANY,
            "Stop the connection before changing or restarting it" => ACTIVE,
            other => other,
        };
        self.notice(ui, text, true);
    }
}

fn empty(kind: NetworkKind) -> NetworkSpec {
    NetworkSpec {
        name: String::new(),
        kind,
        host: None,
        listen_port: 0,
        target: String::new(),
        target_port: 0,
        gateway: String::new(),
        protocol: String::new(),
        username: String::new(),
        group: String::new(),
        os: String::new(),
        needs: vec![],
        openvpn: None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_certificate_file_is_recognised() {
        let certificate = "-----BEGIN CERTIFICATE-----\nAAAA\n-----END CERTIFICATE-----\n";
        let key = "-----BEGIN PRIVATE KEY-----\nAAAA\n-----END PRIVATE KEY-----\n";
        let locked = key.replace("BEGIN PRIVATE", "BEGIN ENCRYPTED PRIVATE");
        let old = "-----BEGIN RSA PRIVATE KEY-----\nProc-Type: 4,ENCRYPTED\n";
        let found = |certificate, key, locked| Found {
            certificate,
            key,
            locked,
        };
        for (data, expected) in [
            (certificate.to_owned(), found(true, false, false)),
            (format!("{certificate}{key}"), found(true, true, false)),
            (locked, found(false, true, true)),
            (old.to_owned(), found(false, true, true)),
            ("hello".into(), found(false, false, false)),
        ] {
            assert_eq!(look(data.as_bytes()), expected, "{data}");
        }
        assert_eq!(
            look(&[0x30, 0x82, 1, 2, 2, 1, 3, 0]),
            found(true, true, true)
        );
        // A certificate in its binary form starts with another sequence.
        assert_eq!(look(&[0x30, 0x82, 1, 2, 0x30, 1, 3, 0]), Found::default());
        assert_eq!(look(&[0xff, 0]), Found::default());
    }

    #[test]
    fn the_profile_is_found_among_its_files() {
        let part = |name: &str| (name.to_owned(), Zeroizing::new(b"client\n".to_vec()));
        let (file, rest) = split(vec![part("ca.crt"), part("Office.OVPN")])
            .ok()
            .unwrap();
        assert_eq!(file.unwrap().name, "Office.OVPN");
        assert_eq!(rest.len(), 1);
        assert!(split(vec![part("ca.crt")]).ok().unwrap().0.is_none());
        assert!(split(vec![part("a.ovpn"), part("b.conf")]).is_err());
        let binary = ("a.ovpn".to_owned(), Zeroizing::new(vec![0xff, 0xfe]));
        assert!(split(vec![binary]).is_err());
    }

    #[tokio::test]
    async fn only_small_ordinary_files_are_read() {
        let dir = tempfile::tempdir().unwrap();
        assert!(read(dir.path().into()).await.is_err());
        assert!(read(dir.path().join("missing")).await.is_err());
        let file = dir.path().join("a.ovpn");
        for (size, fits) in [(FILE_MAX, true), (FILE_MAX + 1, false)] {
            std::fs::write(&file, vec![b'a'; size as usize]).unwrap();
            assert_eq!(read(file.clone()).await.is_ok(), fits);
        }
    }
}
