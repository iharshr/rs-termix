use super::notice::Notice as _;
use super::{
    Client, ConnectionRow, EditorUi, Host, HostsUi, ImportRow, MainWindow, TreeRow, destinations,
    rows, term,
};
use crate::ssh::{AuthChange, AuthPreference, Engine, EngineChoice, HostSsh, SecretKind, SshError};
use rs_termix_core::NewHost;
use slint::{ComponentHandle, Model};
use std::{
    cell::RefCell,
    collections::{BTreeMap, BTreeSet, HashMap},
    path::{Path, PathBuf},
};
use zeroize::Zeroizing;

const WIDTH: i32 = 290;
// Levels of folders that are shown apart; deeper ones share the last.
const DEPTH: usize = 12;

fn draft(host: &Host) -> NewHost {
    NewHost {
        name: host.name.clone(),
        address: host.address.clone(),
        port: host.port,
        username: host.username.clone(),
        folder: host.folder.clone(),
        tags: host.tags.clone(),
        pinned: host.pinned,
    }
}

// Positions of the authentication choices in the editor.
const KEY: i32 = 0;
const PASSWORD: i32 = 1;
const ASK: i32 = 2;

/// The stored preferences and the choices that stand for them in the editor.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct SshChoice {
    auth: AuthPreference,
    engine: EngineChoice,
    index: i32,
}
impl SshChoice {
    const NEW: Self = Self {
        auth: AuthPreference::Auto,
        engine: EngineChoice::Builtin,
        index: ASK,
    };
    fn of(ssh: &HostSsh) -> Self {
        Self {
            auth: ssh.auth,
            engine: ssh.ssh_engine,
            index: match ssh.auth {
                AuthPreference::Key => KEY,
                AuthPreference::Password => PASSWORD,
                AuthPreference::Auto if ssh.has_private_key => KEY,
                AuthPreference::Auto if ssh.saved_password => PASSWORD,
                AuthPreference::Auto | AuthPreference::Agent => ASK,
            },
        }
    }
    /// The stored preference stays unless the user picked another choice.
    fn auth(self, index: i32, key: bool) -> AuthPreference {
        match index {
            _ if index == self.index => self.auth,
            // Servers can ask for a password or a code after the key, which the
            // preference for keys alone would refuse.
            KEY if key => AuthPreference::Auto,
            KEY => AuthPreference::Key,
            PASSWORD => AuthPreference::Password,
            _ => AuthPreference::Auto,
        }
    }
    pub(super) fn unchanged(self, ui: &MainWindow) -> bool {
        self.index == ui.get_edit_auth() && self.engine == engine_choice(ui)
    }
}
fn engine_choice(ui: &MainWindow) -> EngineChoice {
    match ui.get_edit_engine() {
        1 => EngineChoice::System,
        _ => EngineChoice::Builtin,
    }
}

/// True if all of them are gone.
async fn forget_all(engine: &Engine, id: &str, kinds: &[SecretKind]) -> bool {
    let mut done = true;
    for kind in kinds {
        done &= engine.forget_secret(id, *kind).await.is_ok();
    }
    done
}

/// What `identity.rs` says about a key that it does not take.
const REFUSED_KEY: &str = "Choose a valid OpenSSH or PEM private key up to 64 KiB.";

fn clear_secrets(ui: &MainWindow) {
    ui.set_edit_password("".into());
    ui.set_edit_passphrase("".into());
}

fn form(ui: &MainWindow, host: Option<&Host>) {
    next_session(ui);
    let editor = ui.global::<EditorUi>();
    editor.set_discard_open(false);
    editor.set_organize_open(host.is_some_and(|h| {
        h.name != h.address || !h.folder.is_empty() || !h.tags.is_empty() || h.pinned
    }));
    clear_secrets(ui);
    ui.set_edit_remember(false);
    ui.set_edit_saved_password(false);
    ui.set_edit_saved_passphrase(false);
    ui.set_edit_auth(ASK);
    ui.set_edit_engine(0);
    ui.set_edit_loading(host.is_some());
    ui.set_edit_id(host.map_or("", |h| h.id.as_str()).into());
    ui.set_edit_name(host.map_or("", |h| h.name.as_str()).into());
    ui.set_edit_address(host.map_or("", |h| h.address.as_str()).into());
    ui.set_edit_port(host.map_or(22, |h| h.port).to_string().into());
    ui.set_edit_user(host.map_or("", |h| h.username.as_str()).into());
    ui.set_edit_folder(host.map_or("", |h| h.folder.as_str()).into());
    ui.set_edit_tags(host.map(|h| h.tags.join(", ")).unwrap_or_default().into());
    ui.set_edit_pinned(host.is_some_and(|h| h.pinned));
    ui.set_edit_key_attached(false);
    ui.set_edit_key_new(false);
    ui.set_edit_key_remove(false);
    clear_error(ui);
    ui.set_delete_open(false);
    ui.set_editor_open(true);
    remember_form(ui);
}

/// What the form holds that is compared with how it was opened. Secrets and staged keys
/// are not in it: their presence alone is a change.
fn form_state(ui: &MainWindow) -> Vec<slint::SharedString> {
    let forgets =
        (ui.get_edit_saved_password() || ui.get_edit_saved_passphrase()) && !ui.get_edit_remember();
    // First, because the stored settings replace it when they arrive.
    let choice = format!("{} {} {forgets}", ui.get_edit_auth(), ui.get_edit_engine());
    vec![
        choice.into(),
        if ui.get_edit_pinned() { "pinned" } else { "" }.into(),
        ui.get_edit_name(),
        ui.get_edit_address(),
        ui.get_edit_port(),
        ui.get_edit_user(),
        ui.get_edit_folder(),
        ui.get_edit_tags(),
    ]
}

fn remember_form(ui: &MainWindow) {
    ui.global::<EditorUi>().set_pristine(rows(form_state(ui)));
}

/// True if closing the editor would lose something.
fn changed(ui: &MainWindow) -> bool {
    ui.get_editor_open()
        && (!ui.get_edit_password().is_empty()
            || !ui.get_edit_passphrase().is_empty()
            || ui.get_edit_key_new()
            || ui.get_edit_key_remove()
            || !ui
                .global::<EditorUi>()
                .get_pristine()
                .iter()
                .eq(form_state(ui)))
}

/// As the editor shows the field. A passphrase that went out of sight with its key
/// is neither checked nor used.
fn passphrase_shown(ui: &MainWindow) -> bool {
    ui.get_edit_key_new()
        || ui.get_edit_saved_passphrase()
        || (ui.get_edit_key_attached() && !ui.get_edit_key_remove())
}

fn editor_name(ui: &MainWindow) -> String {
    let name = [ui.get_edit_name(), ui.get_edit_address()];
    let name = name.iter().map(|n| n.trim()).find(|n| !n.is_empty());
    name.unwrap_or("the new host").to_owned()
}

/// Ends the replies that are still on their way, and returns the new number.
fn next_session(ui: &MainWindow) -> i32 {
    let editor = ui.global::<EditorUi>();
    editor.set_session(editor.get_session().wrapping_add(1));
    editor.set_key_reading(false);
    editor.get_session()
}

fn clear_error(ui: &MainWindow) {
    ui.set_status("".into());
    ui.global::<EditorUi>().set_error("".into());
    ui.global::<EditorUi>().set_error_field("".into());
}

/// Says what is wrong under one field and moves there.
fn field_error(ui: &MainWindow, field: &str, message: &str) {
    let editor = ui.global::<EditorUi>();
    editor.set_field_message(message.into());
    editor.set_error_field(field.into());
    editor.set_error_ticket(editor.get_error_ticket().wrapping_add(1));
    ui.failed_in_editor(message.into());
}

/// The kind of a private key, for the editor. Nothing else of it is returned.
fn key_type(key: &str) -> String {
    use base64::Engine as _;
    if key.starts_with("PuTTY-User-Key-File") {
        return "PuTTY key".into();
    }
    let header = key.trim_start().lines().next().unwrap_or("").trim_end();
    let kind = header
        .strip_prefix("-----BEGIN ")
        .and_then(|h| h.strip_suffix("-----"));
    let pem = match kind {
        Some("RSA PRIVATE KEY") => "RSA key (PEM)",
        Some("EC PRIVATE KEY") => "ECDSA key (PEM)",
        Some("DSA PRIVATE KEY") => "DSA key (PEM)",
        Some("PRIVATE KEY") => "PKCS #8 key",
        Some("ENCRYPTED PRIVATE KEY") => return "PKCS #8 key with a passphrase".into(),
        Some("OPENSSH PRIVATE KEY") => {
            let body: Zeroizing<String> = Zeroizing::new(
                key.lines()
                    .filter(|line| !line.starts_with("-----"))
                    .map(str::trim)
                    .collect(),
            );
            let bytes = base64::engine::general_purpose::STANDARD
                .decode(body.as_bytes())
                .map(Zeroizing::new);
            return bytes
                .ok()
                .and_then(|bytes| openssh_type(&bytes))
                .unwrap_or_else(|| "OpenSSH key".into());
        }
        _ => return "Unrecognized key format".into(),
    };
    if key.contains("Proc-Type: 4,ENCRYPTED") {
        format!("{pem} with a passphrase")
    } else {
        pem.into()
    }
}

/// The cipher and the public part of an OpenSSH key are readable without a passphrase.
fn openssh_type(bytes: &[u8]) -> Option<String> {
    fn number(rest: &mut &[u8]) -> Option<usize> {
        let (head, tail) = rest.split_first_chunk::<4>()?;
        *rest = tail;
        usize::try_from(u32::from_be_bytes(*head)).ok()
    }
    fn text<'a>(rest: &mut &'a [u8]) -> Option<&'a [u8]> {
        let length = number(rest)?;
        let (head, tail) = rest.split_at_checked(length)?;
        *rest = tail;
        Some(head)
    }
    let mut rest = bytes.strip_prefix(b"openssh-key-v1\0")?;
    let cipher = text(&mut rest)?;
    // The key derivation and its options, then the number of keys and the public key's length.
    text(&mut rest)?;
    text(&mut rest)?;
    number(&mut rest)?;
    number(&mut rest)?;
    let algorithm = match text(&mut rest)? {
        b"ssh-ed25519" => "Ed25519 ",
        b"ssh-rsa" => "RSA ",
        b"ssh-dss" => "DSA ",
        name if name.starts_with(b"ecdsa-") => "ECDSA ",
        _ => "",
    };
    let locked = if cipher == b"none" {
        ""
    } else {
        " with a passphrase"
    };
    Some(format!("OpenSSH {algorithm}key{locked}"))
}

/// The export that is being looked at. It can hold private keys.
#[derive(Default)]
struct Import {
    bytes: Option<Zeroizing<Vec<u8>>>,
    /// A reply for an earlier choice is dropped.
    choice: u64,
}

thread_local! {
    static IMPORT: RefCell<Import> = RefCell::default();
}

/// Forgets the export and its preview, and returns the number of the next choice.
fn drop_import(ui: &MainWindow) -> u64 {
    let hosts = ui.global::<HostsUi>();
    hosts.set_import_ready(false);
    hosts.set_import_busy(false);
    hosts.set_import_allowed(false);
    hosts.set_import_error("".into());
    hosts.set_import_warnings("".into());
    hosts.set_import_rows(rows(Vec::<ImportRow>::new()));
    IMPORT.with_borrow_mut(|import| {
        import.bytes = None;
        import.choice += 1;
        import.choice
    })
}

fn current_import(choice: u64) -> bool {
    IMPORT.with_borrow(|import| import.choice == choice)
}

fn count(n: usize) -> String {
    format!("{n} {}", if n == 1 { "profile" } else { "profiles" })
}

const IMPORT_FAILED: &str = "Could not import. Choose a supported Termix JSON export up to 16 MiB.";

/// What a search looks at, lower case.
fn searchable(host: &Host) -> String {
    [&host.name, &host.address, &host.username, &host.folder]
        .into_iter()
        .chain(host.tags.iter())
        .map(|field| field.to_lowercase())
        .collect::<Vec<_>>()
        .join("\n")
}

/// How the hosts panel was left on this device. The search is not kept.
#[derive(Default, serde::Serialize, serde::Deserialize)]
#[serde(default)]
struct Prefs {
    open: BTreeSet<String>,
    /// 0 A to Z, 1 Z to A, 2 pinned first.
    sort: u8,
    pinned_only: bool,
    tag: String,
}

/// One saved host, made once so that typing only filters.
struct Entry {
    tree: TreeRow,
    text: String,
    name: String,
    /// The folder of each level: "a", "a/b".
    path: Vec<String>,
    tags: Vec<String>,
}

struct Panel {
    db: PathBuf,
    prefs: Prefs,
    /// In the order of the tree.
    entries: Vec<Entry>,
    /// Hosts in each folder.
    counts: HashMap<String, i32>,
}

thread_local! {
    // Only the UI thread has a panel.
    static PANEL: RefCell<Option<Panel>> = const { RefCell::new(None) };
}

fn levels(folder: &str) -> Vec<String> {
    let mut parts: Vec<String> = folder
        .split('/')
        .filter(|p| !p.is_empty())
        .map(str::to_owned)
        .collect();
    if parts.len() > DEPTH {
        let rest = parts.split_off(DEPTH - 1).join(" › ");
        parts.push(rest);
    }
    (1..=parts.len()).map(|n| parts[..n].join("/")).collect()
}

/// `user@host`, with the port if it is not the usual one.
fn destination(host: &Host) -> String {
    let label = destinations::label(host);
    match label.strip_suffix(":22") {
        Some(short) => short.to_owned(),
        None => label,
    }
}

fn entry(host: &Host) -> Entry {
    let tags = host.tags.join(", ");
    Entry {
        tree: TreeRow {
            key: host.id.as_str().into(),
            name: host.name.as_str().into(),
            address: destination(host).into(),
            tags: tags.as_str().into(),
            pinned: host.pinned,
            ..Default::default()
        },
        text: searchable(host),
        name: host.name.to_lowercase(),
        path: levels(&host.folder),
        tags: host.tags.clone(),
    }
}

impl Panel {
    fn load(db: &Path) -> Self {
        let prefs = std::fs::read(prefs_file(db))
            .ok()
            .filter(|bytes| bytes.len() <= 1 << 20)
            .and_then(|bytes| serde_json::from_slice(&bytes).ok())
            .unwrap_or_default();
        Self {
            db: db.to_owned(),
            prefs,
            entries: vec![],
            counts: HashMap::new(),
        }
    }

    fn save(&self) {
        let file = prefs_file(&self.db);
        let Ok(bytes) = serde_json::to_vec(&self.prefs) else {
            return;
        };
        tokio::task::spawn_blocking(move || {
            if destinations::replace(&file, &bytes).is_err() {
                log::warn!("could not save the choices of the hosts panel");
            }
        });
    }

    fn index(&mut self, hosts: &[Host]) {
        self.entries = hosts.iter().map(entry).collect();
        self.counts.clear();
        for entry in &self.entries {
            for folder in &entry.path {
                *self.counts.entry(folder.clone()).or_default() += 1;
            }
        }
        self.sort();
    }

    fn sort(&mut self) {
        let sort = self.prefs.sort;
        self.entries.sort_by(|a, b| match sort {
            1 => b.name.cmp(&a.name),
            2 => b
                .tree
                .pinned
                .cmp(&a.tree.pinned)
                .then_with(|| a.name.cmp(&b.name)),
            _ => a.name.cmp(&b.name),
        });
    }

    fn tags(&self) -> Vec<String> {
        let tags: BTreeSet<&String> = self.entries.iter().flat_map(|e| &e.tags).collect();
        tags.into_iter().cloned().collect()
    }

    /// Folders before hosts, and of a closed folder only itself. A search shows
    /// what it found, also in closed folders.
    fn tree(&self, query: &str, states: &HashMap<String, i32>) -> Vec<TreeRow> {
        #[derive(Default)]
        struct Node<'a> {
            folders: BTreeSet<(String, &'a str)>,
            hosts: Vec<&'a Entry>,
        }
        let tags = self.tags();
        // A remembered tag that no host has any more filters nothing.
        let tag = tags.iter().find(|t| **t == self.prefs.tag);
        let mut nodes: BTreeMap<&str, Node> = BTreeMap::new();
        nodes.insert("", Node::default());
        for entry in &self.entries {
            if (self.prefs.pinned_only && !entry.tree.pinned)
                || tag.is_some_and(|tag| !entry.tags.contains(tag))
                || !entry.text.contains(query)
            {
                continue;
            }
            let mut parent = "";
            for path in &entry.path {
                if !nodes.contains_key(path.as_str()) {
                    nodes.insert(path, Node::default());
                    if let Some(node) = nodes.get_mut(parent) {
                        node.folders.insert((path.to_lowercase(), path));
                    }
                }
                parent = path;
            }
            if let Some(node) = nodes.get_mut(parent) {
                node.hosts.push(entry);
            }
        }
        fn add(
            panel: &Panel,
            nodes: &BTreeMap<&str, Node>,
            path: &str,
            depth: i32,
            query: &str,
            states: &HashMap<String, i32>,
            out: &mut Vec<TreeRow>,
        ) {
            let Some(node) = nodes.get(path) else {
                return;
            };
            for (_, folder) in &node.folders {
                let open = !query.is_empty() || panel.prefs.open.contains(*folder);
                out.push(TreeRow {
                    folder: true,
                    key: (*folder).into(),
                    name: folder.rsplit('/').next().unwrap_or(folder).into(),
                    depth,
                    count: panel.counts.get(*folder).copied().unwrap_or(0),
                    open,
                    ..Default::default()
                });
                if open {
                    add(panel, nodes, folder, depth + 1, query, states, out);
                }
            }
            for entry in &node.hosts {
                let mut row = entry.tree.clone();
                row.depth = depth;
                if !states.is_empty() {
                    row.state = states.get(row.key.as_str()).copied().unwrap_or(0);
                }
                out.push(row);
            }
        }
        let mut out = Vec::with_capacity(self.entries.len());
        add(self, &nodes, "", 0, query, states, &mut out);
        out
    }
}

fn prefs_file(db: &Path) -> PathBuf {
    let mut file = db.as_os_str().to_owned();
    file.push(".hosts-panel.json");
    file.into()
}

/// The state that stands for a terminal's words, and which of two wins.
fn session_state(status: &str) -> (i32, u8) {
    match status {
        "SSH" => (1, 4),
        "Connecting…" | "Reconnecting…" => (2, 3),
        "Disconnected" => (4, 1),
        "Ready to connect" => (0, 0),
        _ => (3, 2),
    }
}

/// What the one Quick Connect field names: "host", "user@host",
/// "user@host:port" or "user@[IPv6]:port".
#[derive(Debug, PartialEq, Eq)]
struct Destination {
    address: String,
    username: Option<String>,
    /// Zero if it is not a port.
    port: Option<u16>,
}

fn parse_destination(text: &str) -> Destination {
    let value = text.trim();
    let (username, rest) = match value.rfind('@') {
        Some(at) => ((at > 0).then(|| value[..at].to_owned()), &value[at + 1..]),
        None => (None, value),
    };
    let (address, port) = match rest.strip_prefix('[').and_then(|r| r.split_once(']')) {
        Some((address, "")) => (address, None),
        Some((address, tail)) => (address, Some(tail.strip_prefix(':').unwrap_or(""))),
        // More than one colon without brackets is an IPv6 address.
        None => match rest.split_once(':') {
            Some((address, port)) if !port.contains(':') => (address, Some(port)),
            _ => (rest, None),
        },
    };
    Destination {
        address: address.to_owned(),
        username,
        port: port.map(|p| {
            if p.bytes().all(|b| b.is_ascii_digit()) {
                p.parse().unwrap_or(0)
            } else {
                0
            }
        }),
    }
}

/// The destination of the Quick Connect fields: address, user and port.
fn quick(ui: &MainWindow) -> (String, String, String) {
    let named = parse_destination(&ui.get_quick_address());
    (
        named.address,
        named
            .username
            .unwrap_or_else(|| ui.get_quick_user().trim().to_owned()),
        named
            .port
            .map_or_else(|| ui.get_quick_port().trim().to_owned(), |p| p.to_string()),
    )
}

fn shell_quote(text: &str) -> String {
    format!("'{}'", text.replace('\'', "'\\''"))
}

impl Client {
    pub(super) fn install_hosts(&self, ui: &MainWindow) {
        let hosts = ui.global::<HostsUi>();
        hosts
            .on_action(self.handler(|client, ui, _, name, arg| client.hosts_action(ui, name, arg)));
        let weak = ui.as_weak();
        hosts.on_find(move |text| {
            let Some(ui) = weak.upgrade() else {
                return -1;
            };
            let hosts = ui.global::<HostsUi>();
            let (tree, text) = (hosts.get_tree(), text.to_lowercase());
            let (count, from) = (tree.row_count(), hosts.get_active().max(0) as usize);
            // A first letter moves on; more letters may stay.
            let from = from + usize::from(text.chars().count() == 1);
            (0..count)
                .map(|step| (from + step) % count)
                .find(|i| {
                    tree.row_data(*i)
                        .is_some_and(|row| row.name.to_lowercase().starts_with(&text))
                })
                .map_or(-1, |i| i as i32)
        });
    }
    pub(super) fn install_editor(&self, ui: &MainWindow) {
        ui.global::<EditorUi>()
            .on_action(self.handler(|client, ui, _, name, arg| match name {
                "editor-discard" => client.discard_editor(ui),
                "editor-keep" => {
                    let editor = ui.global::<EditorUi>();
                    editor.set_discard_open(false);
                    editor.set_then_action("".into());
                }
                _ => client.action(ui, name, arg),
            }));
    }

    /// Asks before unsaved changes go. `then` is what the user wanted to do instead.
    fn ask_discard(&self, ui: &MainWindow, then: &str, arg: &str) {
        let editor = ui.global::<EditorUi>();
        editor.set_discard_name(editor_name(ui).into());
        editor.set_then_action(then.into());
        editor.set_then_arg(arg.into());
        editor.set_discard_open(true);
    }

    fn discard_editor(&self, ui: &MainWindow) {
        let editor = ui.global::<EditorUi>();
        if !editor.get_discard_open() {
            return;
        }
        let (then, arg) = (editor.get_then_action(), editor.get_then_arg());
        editor.set_then_action("".into());
        self.close_editor(ui);
        if !then.is_empty() {
            self.catalog_action(ui, &then, &arg);
        }
    }

    fn close_editor(&self, ui: &MainWindow) {
        self.edit_private_key.borrow_mut().take();
        self.cancel_test(ui);
        next_session(ui);
        clear_secrets(ui);
        ui.set_edit_key_new(false);
        ui.set_edit_key_remove(false);
        ui.set_editor_open(false);
        ui.set_delete_open(false);
        ui.global::<EditorUi>().set_discard_open(false);
        clear_error(ui);
    }

    /// For the question before the window closes.
    pub(super) fn unsaved_editor(&self, ui: &MainWindow) -> Option<String> {
        let editor = changed(ui).then(|| {
            format!(
                "Changes to {} are not saved. Quitting discards them.",
                editor_name(ui)
            )
        });
        let said: Vec<_> = editor
            .into_iter()
            .chain(super::scripts::unsaved_drafts(ui))
            .collect();
        (!said.is_empty()).then(|| said.join(" "))
    }

    /// A key that was read, from the clipboard or a file.
    fn stage_key(&self, ui: &MainWindow, text: Zeroizing<String>) {
        ui.global::<EditorUi>().set_key_type(key_type(&text).into());
        *self.edit_private_key.borrow_mut() = Some(text);
        ui.set_edit_key_new(true);
        ui.set_edit_key_remove(false);
        clear_error(ui);
    }

    /// The reply comes later, and only the editor that asked takes it.
    fn paste_key(&self, ui: &MainWindow) {
        let session = next_session(ui);
        ui.global::<EditorUi>().set_key_reading(true);
        let display = term::clipboard::display(ui.window());
        let reply = term::clipboard::get(display, term::clipboard::Target::Clipboard);
        self.task(
            async move { reply.await.ok().flatten().map(Zeroizing::new) },
            move |this, ui, text| {
                let editor = ui.global::<EditorUi>();
                if !ui.get_editor_open() || editor.get_session() != session {
                    return;
                }
                editor.set_key_reading(false);
                match text {
                    Some(text) if !text.trim().is_empty() && text.len() <= 65536 => {
                        this.stage_key(ui, text);
                    }
                    _ => field_error(ui, "key", "Could not paste a key. Use text up to 64 KiB."),
                }
            },
            move |_, ui| {
                ui.global::<EditorUi>().set_key_reading(false);
            },
        );
    }

    fn open_import(&self, ui: &MainWindow) {
        drop_import(ui);
        ui.set_sidebar("import".into());
        ui.set_sidebar_open(true);
    }

    fn choose_import(&self, ui: &MainWindow) {
        if ui.global::<HostsUi>().get_import_busy() || self.saving.get() {
            return;
        }
        let choice = drop_import(ui);
        ui.global::<HostsUi>().set_import_busy(true);
        self.task(
            async {
                let file = rfd::AsyncFileDialog::new()
                    .set_title("Choose Termix JSON export")
                    .add_filter("Termix JSON", &["json"])
                    .pick_file()
                    .await;
                file.map(|file| file.path().to_owned())
            },
            move |this, ui, path| {
                if !current_import(choice) {
                    return;
                }
                match path {
                    Some(path) => this.read_import(ui, path),
                    None => {
                        ui.global::<HostsUi>().set_import_busy(false);
                        this.check_chooser(|ui, text| {
                            ui.global::<HostsUi>().set_import_error(text.into());
                        });
                    }
                }
            },
            |_, ui| {
                drop_import(ui);
            },
        );
    }

    /// Reads an export and shows what importing it would do. Nothing is written.
    pub(super) fn read_import(&self, ui: &MainWindow, path: PathBuf) {
        let choice = drop_import(ui);
        let hosts = ui.global::<HostsUi>();
        hosts.set_import_busy(true);
        let include_keys = hosts.get_import_keys();
        let store = self.store.clone();
        self.task(
            async move {
                let bytes = Zeroizing::new(crate::import_bytes(path).await?);
                let report =
                    crate::identity::import_termix(&store, &bytes, false, include_keys).await?;
                Ok::<_, anyhow::Error>((bytes, report))
            },
            move |_, ui, result| {
                if !current_import(choice) {
                    return;
                }
                let hosts = ui.global::<HostsUi>();
                hosts.set_import_busy(false);
                let Ok((bytes, report)) = result else {
                    hosts.set_import_error(IMPORT_FAILED.into());
                    ui.set_status(IMPORT_FAILED.into());
                    return;
                };
                IMPORT.with_borrow_mut(|import| import.bytes = Some(bytes));
                let found = report.hosts.len();
                let summary = format!("{} ready · {} skipped", count(found), report.skipped);
                hosts.set_import_summary(summary.into());
                let keys = if include_keys {
                    format!(
                        "{} keys for new hosts · {} missing keys for existing hosts · {} unavailable · {} already attached",
                        report.keys_new,
                        report.keys_matching,
                        report.keys_unavailable,
                        report.keys_existing
                    )
                } else {
                    String::new()
                };
                hosts.set_import_key_summary(keys.into());
                hosts.set_import_warnings(report.warnings.join("\n").into());
                let attach = found == 0 && report.keys_matching > 0;
                let verb = if attach {
                    "Attach missing SSH keys".into()
                } else {
                    format!("Import {}", count(found))
                };
                hosts.set_import_verb(verb.into());
                hosts.set_import_allowed(found > 0 || attach);
                let list = report.hosts.iter().map(|h| {
                    let address = if h.address.contains(':') {
                        format!("[{}]", h.address)
                    } else {
                        h.address.clone()
                    };
                    ImportRow {
                        name: h.name.as_str().into(),
                        detail: format!("{}@{address}:{}", h.username, h.port).into(),
                    }
                });
                hosts.set_import_rows(rows(list.collect::<Vec<_>>()));
                hosts.set_import_ready(true);
            },
            |_, ui| {
                drop_import(ui);
            },
        );
    }

    fn apply_import(&self, ui: &MainWindow) {
        let hosts = ui.global::<HostsUi>();
        if !hosts.get_import_ready() || !hosts.get_import_allowed() || self.saving.get() {
            return;
        }
        let Some(bytes) = IMPORT.with_borrow_mut(|import| import.bytes.take()) else {
            return;
        };
        let include_keys = hosts.get_import_keys();
        let store = self.store.clone();
        self.saving.set(true);
        hosts.set_import_busy(true);
        self.task(
            async move {
                let report =
                    crate::identity::import_termix(&store, &bytes, true, include_keys).await?;
                Ok::<_, anyhow::Error>((store.list_hosts().await?, report))
            },
            move |this, ui, result| {
                this.saving.set(false);
                drop_import(ui);
                match result {
                    Ok((hosts, report)) => {
                        *this.hosts.borrow_mut() = hosts;
                        ui.set_search("".into());
                        if ui.get_sidebar() == "import" {
                            ui.set_sidebar("hosts".into());
                        }
                        this.show_hosts(ui, "");
                        let message = if include_keys {
                            format!(
                                "Imported {} · Attached {} SSH keys · {} unavailable",
                                count(report.hosts.len()),
                                report.keys_new + report.keys_matching,
                                report.keys_unavailable
                            )
                        } else {
                            format!("Imported {}.", count(report.hosts.len()))
                        };
                        ui.say(message.into());
                        ui.set_activity(ui.get_status());
                    }
                    Err(_) if ui.get_sidebar() == "import" => {
                        ui.global::<HostsUi>()
                            .set_import_error(IMPORT_FAILED.into());
                        ui.set_status(IMPORT_FAILED.into());
                    }
                    Err(_) => ui.failed(IMPORT_FAILED.into()),
                }
            },
            |this, ui| {
                this.saving.set(false);
                drop_import(ui);
            },
        );
    }
    pub(super) fn host(&self, id: &str) -> Option<Host> {
        self.hosts.borrow().iter().find(|h| h.id == id).cloned()
    }

    fn panel<T>(&self, run: impl FnOnce(&mut Panel) -> T) -> T {
        PANEL.with_borrow_mut(|slot| {
            if slot.as_ref().is_none_or(|panel| panel.db != self.db) {
                let mut panel = Panel::load(&self.db);
                panel.index(&self.hosts.borrow());
                *slot = Some(panel);
            }
            run(slot.get_or_insert_with(|| Panel::load(&self.db)))
        })
    }

    /// The hosts changed: index them again and show them.
    pub(super) fn show_hosts(&self, ui: &MainWindow, query: &str) {
        self.panel(|panel| panel.index(&self.hosts.borrow()));
        self.render_hosts(ui, query);
        self.show_dashboard_hosts(ui);
    }

    fn render_hosts(&self, ui: &MainWindow, query: &str) {
        let query = query.trim().to_lowercase();
        let states = self.session_states(ui);
        let hosts = ui.global::<HostsUi>();
        // The row in use stays in use, if it is still there.
        let at = hosts.get_active().max(0) as usize;
        let used = hosts.get_tree().row_data(at);
        let (found, tree, tags, tag, pinned, total, sort, pinned_only) = self.panel(|panel| {
            let tags = panel.tags();
            let tag = tags
                .iter()
                .position(|t| *t == panel.prefs.tag)
                .map_or(0, |i| i + 1);
            (
                panel.entries.iter().any(|e| e.text.contains(&query)),
                panel.tree(&query, &states),
                tags,
                tag,
                panel.entries.iter().filter(|e| e.tree.pinned).count(),
                panel.entries.len(),
                panel.prefs.sort,
                panel.prefs.pinned_only,
            )
        });
        let active = used
            .and_then(|used| {
                tree.iter()
                    .position(|row| row.folder == used.folder && row.key == used.key)
            })
            .unwrap_or_else(|| at.min(tree.len().saturating_sub(1)));
        ui.set_host_count(total as i32);
        ui.set_pinned_count(pinned as i32);
        hosts.set_sort(sort.into());
        hosts.set_pinned_only(pinned_only);
        let all = std::iter::once("All tags".into()).chain(tags.iter().map(|t| t.into()));
        let all: Vec<slint::SharedString> = all.collect();
        // A new model would close the list of the filter.
        if !hosts.get_tags().iter().eq(all.iter().cloned()) {
            hosts.set_tags(rows(all));
        }
        hosts.set_tag(tag as i32);
        hosts.set_tree(rows(tree));
        hosts.set_active(active as i32);
        if !found && !query.is_empty() {
            ui.set_status("No matching hosts".into());
        } else if ui.get_status() == "No matching hosts" {
            ui.set_status("Ready".into());
        }
    }

    /// The dot of each host that has a terminal.
    fn session_states(&self, ui: &MainWindow) -> HashMap<String, i32> {
        let words = ui.get_sessions();
        let words: HashMap<_, _> = words.iter().map(|row| (row.id, row.state)).collect();
        let mut states: HashMap<String, (i32, u8)> = HashMap::new();
        for tab in self.sessions.borrow().iter() {
            if tab.host.id.is_empty() {
                continue;
            }
            let Some(status) = words.get(tab.id.as_str()) else {
                continue;
            };
            let next = session_state(status);
            let best = states.entry(tab.host.id.clone()).or_default();
            if next.1 > best.1 {
                *best = next;
            }
        }
        states.into_iter().map(|(id, s)| (id, s.0)).collect()
    }

    /// The dots of the tree and the list of connections.
    fn show_sessions(&self, ui: &MainWindow) {
        let states = self.session_states(ui);
        let hosts = ui.global::<HostsUi>();
        let tree = hosts.get_tree();
        for (index, mut row) in tree.iter().enumerate() {
            let state = states.get(row.key.as_str()).copied().unwrap_or(0);
            if !row.folder && row.state != state {
                row.state = state;
                tree.set_row_data(index, row);
            }
        }
        let words = ui.get_sessions();
        let connections: Vec<_> = words
            .iter()
            .filter_map(|session| {
                let host = self
                    .sessions
                    .borrow()
                    .iter()
                    .find(|t| t.id == session.id.as_str())
                    .map(|t| t.host.clone())?;
                let quick = if host.id.is_empty() {
                    " · Quick connect"
                } else {
                    ""
                };
                Some(ConnectionRow {
                    name: host.name.as_str().into(),
                    detail: format!("{} · {}{quick}", destination(&host), session.state).into(),
                    state: session_state(&session.state).0,
                    live: self.live_session(&session.id).is_some(),
                    id: session.id,
                })
            })
            .collect();
        hosts.set_connections(rows(connections));
        self.show_dashboard_hosts(ui);
    }

    fn set_folder(&self, path: Option<&str>, open: Option<bool>) {
        self.panel(|panel| {
            match (path, open) {
                (Some(path), open) => {
                    let open = open.unwrap_or_else(|| !panel.prefs.open.contains(path));
                    if open {
                        panel.prefs.open.insert(path.to_owned());
                    } else {
                        panel.prefs.open.remove(path);
                    }
                }
                (None, Some(true)) => panel.prefs.open = panel.counts.keys().cloned().collect(),
                (None, _) => panel.prefs.open.clear(),
            }
            panel.save();
        });
    }

    /// The names of the panel. The others are the window's own.
    fn hosts_action(&self, ui: &MainWindow, action: &str, arg: &str) {
        let hosts = ui.global::<HostsUi>();
        let show = || self.render_hosts(ui, &ui.get_search());
        match action {
            "search" => self.render_hosts(ui, arg),
            "folder" | "folder-open" | "folder-close" => {
                // A search has every folder open.
                if ui.get_search().trim().is_empty() {
                    let open = (action != "folder").then_some(action == "folder-open");
                    self.set_folder(Some(arg), open);
                    show();
                }
            }
            "expand-all" | "collapse-all" => {
                self.set_folder(None, Some(action == "expand-all"));
                show();
            }
            "sort" => {
                self.panel(|panel| {
                    panel.prefs.sort = (panel.prefs.sort + 1) % 3;
                    panel.sort();
                    panel.save();
                });
                show();
            }
            "filters" | "clear-filters" => {
                let clear = action == "clear-filters";
                let pinned_only = !clear && hosts.get_pinned_only();
                let tag = hosts.get_tags().row_data(hosts.get_tag().max(0) as usize);
                let tag = tag.filter(|_| !clear && hosts.get_tag() > 0);
                self.panel(|panel| {
                    panel.prefs.pinned_only = pinned_only;
                    panel.prefs.tag = tag.map(Into::into).unwrap_or_default();
                    panel.save();
                });
                show();
            }
            "sessions" => self.show_sessions(ui),
            "show-connections" => {
                let shown = ui.get_sidebar() == "connections";
                ui.set_sidebar(if shown { "hosts" } else { "connections" }.into());
                if !shown {
                    self.catalog_action(ui, "connections-shown", "");
                }
            }
            "connections-shown" => {
                self.show_sessions(ui);
                // Tunnels and the VPN are only known once they are listed.
                self.action(ui, "network-refresh", "");
            }
            "show-session" => self.action(ui, "select-session", arg),
            "import-choose" => self.choose_import(ui),
            "import-apply" => self.apply_import(ui),
            // An import that is being written ends by itself.
            "import-drop" if !self.saving.get() => {
                drop_import(ui);
            }
            "import-drop" => {}
            "import-close" => ui.set_sidebar("hosts".into()),
            "copy-ssh" => {
                if let Some(host) = self.host(arg) {
                    let command = format!(
                        "ssh -l {} -p {} -- {}",
                        shell_quote(&host.username),
                        host.port,
                        shell_quote(&host.address)
                    );
                    self.put(ui, command, "SSH command copied.");
                }
            }
            "ask-delete" => {
                if let Some(host) = self.host(arg)
                    && !self.saving.get()
                    && !ui.get_editor_open()
                {
                    ui.set_edit_id(host.id.as_str().into());
                    ui.global::<EditorUi>()
                        .set_delete_name(host.name.as_str().into());
                    ui.set_delete_open(true);
                }
            }
            "resize" => {
                if let Ok(delta) = arg.parse::<i32>() {
                    ui.set_sidebar_width((ui.get_sidebar_width() + delta).clamp(230, 460));
                }
            }
            "reset-width" => {
                ui.set_sidebar_width(WIDTH);
                self.action(ui, "account-settings", "");
            }
            "quick-parse" => {
                let named = parse_destination(&ui.get_quick_address());
                hosts.set_quick_named_user(named.username.unwrap_or_default().into());
                let port = named.port.map(|p| p.to_string()).unwrap_or_default();
                hosts.set_quick_named_port(port.into());
            }
            "quick-connect" => {
                let (address, username, port) = quick(ui);
                let port = port.parse::<u16>().unwrap_or(0);
                if port == 0
                    || !rs_termix_core::valid_address(&address)
                    || !rs_termix_core::valid_username(&username)
                {
                    ui.failed("Check hostname, username and port.".into());
                    return;
                }
                let host = Host {
                    id: String::new(),
                    name: address.clone(),
                    address,
                    username,
                    port,
                    folder: String::new(),
                    tags: vec![],
                    pinned: false,
                };
                self.connect(ui, host, false, None);
            }
            _ => self.action(ui, action, arg),
        }
    }

    pub(super) fn catalog_action(&self, ui: &MainWindow, action: &str, arg: &str) {
        if action == "search" {
            return self.render_hosts(ui, arg);
        }
        if action == "editor-cancel" {
            // A running save may still fail, so what it holds stays until it answers.
            // Then the editor closes by itself, or says what was wrong.
            let editor = ui.global::<EditorUi>();
            if editor.get_save_pending() {
                return editor.set_cancel_asked(true);
            }
            if changed(ui) {
                return self.ask_discard(ui, "", "");
            }
            return self.close_editor(ui);
        }
        if self.saving.get() {
            return;
        }
        // Opening another host would drop what this one holds.
        let replaces = matches!(action, "new-host" | "edit" | "quick-save");
        if replaces && changed(ui) {
            if action != "edit" || ui.get_edit_id() != arg {
                self.ask_discard(ui, action, arg);
            }
            return;
        }
        // A key that is still being read is not saved by halves.
        if matches!(action, "save" | "save-connect") && ui.global::<EditorUi>().get_key_reading() {
            return;
        }
        let (id, change) = match action {
            "import" => return self.open_import(ui),
            "key-remove" | "key-keep" => {
                next_session(ui);
                self.edit_private_key.borrow_mut().take();
                ui.set_edit_key_new(false);
                ui.set_edit_key_remove(action == "key-remove" && ui.get_edit_key_attached());
                clear_error(ui);
                return;
            }
            "key-paste" => return self.paste_key(ui),
            "key-file" => {
                let session = next_session(ui);
                self.saving.set(true);
                self.task(
                    async move {
                        use std::io::Read;
                        let Some(file) = rfd::AsyncFileDialog::new()
                            .set_title("Choose SSH private key")
                            .pick_file()
                            .await
                        else {
                            return Ok::<_, anyhow::Error>(None);
                        };
                        let path = file.path().to_owned();
                        tokio::task::spawn_blocking(move || {
                            let mut text = zeroize::Zeroizing::new(String::new());
                            std::fs::File::open(path)?
                                .take(65537)
                                .read_to_string(&mut text)?;
                            anyhow::ensure!(
                                !text.trim().is_empty() && text.len() <= 65536,
                                "Invalid size"
                            );
                            Ok(Some(text))
                        })
                        .await?
                    },
                    move |this, ui, result| {
                        this.saving.set(false);
                        if !ui.get_editor_open() || ui.global::<EditorUi>().get_session() != session
                        {
                            return;
                        }
                        match result {
                            Ok(Some(text)) => this.stage_key(ui, text),
                            Ok(None) => {
                                this.check_chooser(|ui, text| ui.say_in_editor(text.into()))
                            }
                            Err(_) => field_error(
                                ui,
                                "key",
                                "Could not read key. Choose a UTF-8 file up to 64 KiB.",
                            ),
                        }
                    },
                    |this, _| this.saving.set(false),
                );
                return;
            }
            "new-host" => {
                self.edit_private_key.borrow_mut().take();
                self.edit_ssh.set(Some(SshChoice::NEW));
                form(ui, None);
                return self.check_keyring();
            }
            "edit" => {
                if let Some(h) = self.host(arg) {
                    self.edit_private_key.borrow_mut().take();
                    self.edit_ssh.set(None);
                    form(ui, Some(&h));
                    let engine = self.ssh.clone();
                    let id = h.id.clone();
                    let edited = h.id.clone();
                    self.task(
                        async move { (engine.status(&id).await, id) },
                        |this, ui, (result, id)| {
                            if ui.get_editor_open() && ui.get_edit_id().as_str() == id {
                                this.show_ssh(ui, result.ok());
                            }
                        },
                        // As when the settings cannot be read: the choices stay disabled.
                        move |this, ui| {
                            if ui.get_editor_open() && ui.get_edit_id().as_str() == edited {
                                this.show_ssh(ui, None);
                            }
                        },
                    );
                }
                return;
            }
            "quick-save" => {
                self.edit_private_key.borrow_mut().take();
                self.edit_ssh.set(Some(SshChoice::NEW));
                form(ui, None);
                let (address, username, port) = quick(ui);
                ui.set_edit_name(address.as_str().into());
                ui.set_edit_address(address.into());
                ui.set_edit_user(username.into());
                ui.set_edit_port(port.into());
                // These can be made again from Quick Connect, so they are no change.
                remember_form(ui);
                return self.check_keyring();
            }
            "pin" => {
                let Some(h) = self.host(arg) else {
                    return;
                };
                let mut next = draft(&h);
                next.pinned = !h.pinned;
                (arg.to_owned(), Some(next))
            }
            "delete" => {
                // The saved name, not what the form holds by now.
                let name = self.host(&ui.get_edit_id()).map(|h| h.name);
                ui.global::<EditorUi>()
                    .set_delete_name(name.unwrap_or_default().into());
                ui.set_delete_open(true);
                return;
            }
            "confirm-delete"
                if ui.get_delete_open() && arg == ui.get_edit_id().as_str() && !arg.is_empty() =>
            {
                (arg.to_owned(), None)
            }
            "save" | "save-connect" => {
                let next = NewHost {
                    name: if ui.get_edit_name().trim().is_empty() {
                        ui.get_edit_address().trim().into()
                    } else {
                        ui.get_edit_name().trim().into()
                    },
                    address: ui.get_edit_address().trim().into(),
                    username: ui.get_edit_user().trim().into(),
                    port: ui.get_edit_port().trim().parse().unwrap_or(0),
                    folder: ui.get_edit_folder().trim().into(),
                    tags: ui
                        .get_edit_tags()
                        .split(',')
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .map(str::to_owned)
                        .collect(),
                    pinned: ui.get_edit_pinned(),
                };
                let wrong = if !rs_termix_core::valid_address(&next.address) {
                    Some(("address", "Enter a valid hostname or IP address."))
                } else if !rs_termix_core::valid_username(&next.username) {
                    Some(("user", "Enter a valid username."))
                } else if next.port == 0 {
                    Some(("port", "Enter a port from 1 to 65535."))
                } else if ui.get_edit_auth() == PASSWORD && ui.get_edit_password().len() > 1024 {
                    Some(("password", "Passwords can have at most 1024 bytes."))
                } else if ui.get_edit_auth() == KEY
                    && passphrase_shown(ui)
                    && ui.get_edit_passphrase().len() > 1024
                {
                    Some(("passphrase", "Passphrases can have at most 1024 bytes."))
                } else {
                    None
                };
                if let Some((field, message)) = wrong {
                    field_error(ui, field, message);
                    return;
                }
                (ui.get_edit_id().to_string(), Some(next))
            }
            _ => return,
        };
        let store = self.store.clone();
        let engine = self.ssh.clone();
        self.saving.set(true);
        let pin = action == "pin";
        let connect = action == "save-connect";
        let deleting = change.is_none();
        // Retain staged credentials until the edit commits or the user cancels.
        // A failed edit must never silently fall back to the agent on retry.
        let auth = if pin || deleting {
            AuthChange::default()
        } else {
            self.auth_change(ui)
        };
        let forget = if pin || deleting {
            vec![]
        } else {
            self.unwanted_secrets(ui)
        };
        let removed = deleting.then(|| id.clone());
        self.cancel_test(ui);
        ui.global::<EditorUi>().set_save_pending(!pin && !deleting);
        ui.global::<EditorUi>().set_cancel_asked(false);
        self.task(
            async move {
                let mut notice = None;
                let mut accepted = None;
                let selected = match change {
                    Some(host) if pin => store.update_host(&id, host).await?.id,
                    Some(host) => {
                        // Forgetting also clears the memory, where a value that
                        // was typed now has to stay.
                        let typed = auth.password.is_some() || auth.passphrase.is_some();
                        let mut done = !typed || forget_all(&engine, &id, &forget).await;
                        let saved = engine.save_host(Some(&id), host, auth).await?;
                        if !typed {
                            done = forget_all(&engine, &saved.host.id, &forget).await;
                        }
                        notice = if done {
                            saved.notice
                        } else {
                            Some("Saved. Could not forget the saved password or passphrase. Reopen the host and try again.")
                        };
                        let id = saved.host.id.clone();
                        accepted = Some(saved.host);
                        id
                    }
                    None => {
                        anyhow::ensure!(store.delete_host(&id).await?, "Missing host");
                        engine.host_removed(&id).await;
                        String::new()
                    }
                };
                Ok::<_, anyhow::Error>((store.list_hosts().await?, selected, notice, accepted))
            },
            move |this, ui, result| {
                this.saving.set(false);
                let cancelled = ui.global::<EditorUi>().get_cancel_asked();
                ui.global::<EditorUi>().set_save_pending(false);
                ui.global::<EditorUi>().set_cancel_asked(false);
                ui.set_delete_open(false);
                match result {
                    Ok((hosts, selected, notice, accepted)) => {
                        *this.hosts.borrow_mut() = hosts;
                        // The user has just seen this destination in the editor.
                        if let Some(host) = accepted {
                            this.destinations.accept(&host);
                        }
                        if let Some(id) = removed {
                            this.destinations.remove(&id);
                        }
                        // Cancel while it was being saved withdraws the connect.
                        let connect = connect && !cancelled;
                        if !pin {
                            this.edit_private_key.borrow_mut().take();
                            clear_secrets(ui);
                            ui.set_edit_key_new(false);
                            ui.set_edit_key_remove(false);
                            ui.set_editor_open(false);
                            ui.global::<EditorUi>().set_discard_open(false);
                            next_session(ui);
                            ui.set_sidebar("hosts".into());
                            ui.set_search("".into());
                            ui.set_selected_host(selected.as_str().into());
                        }
                        this.show_hosts(ui, &ui.get_search());
                        let message = if deleting {
                            "Host deleted"
                        } else {
                            "Host saved"
                        };
                        ui.say(message.into());
                        ui.set_activity(message.into());
                        if connect {
                            this.session_action(ui, "connect", &selected);
                        }
                        if let Some(notice) = notice {
                            ui.say(notice.into());
                        }
                    }
                    Err(error) => {
                        let cause = error.downcast_ref::<SshError>();
                        // What a key or its passphrase is refused for goes under it.
                        let field = match cause {
                            Some(SshError::BadPassphrase) => Some("passphrase"),
                            Some(SshError::KeyUnsupported | SshError::KeyLocked) => Some("key"),
                            // `identity.rs` gives this one as text only.
                            None if error.to_string() == REFUSED_KEY => Some("key"),
                            _ => None,
                        };
                        let message = if let Some(cause) = cause {
                            cause.message()
                        } else if field.is_some() {
                            REFUSED_KEY
                        } else if deleting {
                            "Could not delete this host."
                        } else if ui.get_edit_key_new() {
                            "Could not save. Look for a duplicate host. The key is still staged."
                        } else {
                            "Could not save. Check for an existing host with the same address, user and port."
                        };
                        match field {
                            Some(field) if ui.get_editor_open() && ui.get_edit_auth() == KEY => {
                                field_error(ui, field, message);
                            }
                            _ => ui.failed_in_editor(message.into()),
                        }
                    }
                }
                // A hidden window may have waited for this editor to be saved.
                this.connections_changed(ui);
            },
            |this, ui| {
                this.saving.set(false);
                ui.global::<EditorUi>().set_save_pending(false);
                ui.global::<EditorUi>().set_cancel_asked(false);
            },
        );
    }

    /// What the editor shows about a saved host's sign-in. None: unreadable.
    /// "Remember on this device" needs somewhere to keep it.
    pub(super) fn check_keyring(&self) {
        self.task(
            crate::credentials::available(),
            |_, ui, available| {
                ui.set_keyring_available(available);
            },
            // No busy state.
            |_, _| {},
        );
    }

    fn show_ssh(&self, ui: &MainWindow, ssh: Option<HostSsh>) {
        let Some(ssh) = ssh else {
            // The choices stay disabled and are left alone when saving.
            ui.failed_in_editor(
                "Could not read this host's SSH settings. Reopen the editor.".into(),
            );
            return;
        };
        let choice = SshChoice::of(&ssh);
        self.edit_ssh.set(Some(choice));
        ui.set_edit_auth(choice.index);
        ui.set_edit_engine((ssh.ssh_engine == EngineChoice::System).into());
        ui.set_keyring_available(ssh.keyring_available);
        ui.set_edit_key_attached(ssh.has_private_key);
        ui.set_edit_saved_password(ssh.saved_password);
        ui.set_edit_saved_passphrase(ssh.saved_passphrase);
        // Keep the user's earlier choice when a remembered secret is replaced.
        ui.set_edit_remember(ssh.saved_password || ssh.saved_passphrase);
        ui.set_edit_loading(false);
        // These came from the device, not from the user. What was typed meanwhile stays
        // a change.
        let editor = ui.global::<EditorUi>();
        let mut pristine: Vec<_> = editor.get_pristine().iter().collect();
        if let (Some(first), Some(now)) = (pristine.first_mut(), form_state(ui).into_iter().next())
        {
            *first = now;
        }
        editor.set_pristine(rows(pristine));
    }

    /// Saved secrets that the user's choices no longer allow. Nothing if the
    /// choices could not be read.
    fn unwanted_secrets(&self, ui: &MainWindow) -> Vec<SecretKind> {
        let Some(loaded) = self.edit_ssh.get() else {
            return vec![];
        };
        if ui.get_edit_id().is_empty() {
            return vec![];
        }
        let index = ui.get_edit_auth();
        if index == ASK {
            // Also one that is only in memory until the app quits.
            return if loaded.index == ASK {
                vec![]
            } else {
                vec![SecretKind::Password, SecretKind::Passphrase]
            };
        }
        // "Remember on this device" was ticked for a saved secret.
        let unticked = ui.get_keyring_available() && !ui.get_edit_remember();
        match index {
            KEY if unticked && ui.get_edit_saved_passphrase() => vec![SecretKind::Passphrase],
            PASSWORD if unticked && ui.get_edit_saved_password() => vec![SecretKind::Password],
            _ => vec![],
        }
    }

    /// Only the credentials that belong to the visible choice take effect.
    fn auth_change(&self, ui: &MainWindow) -> AuthChange {
        let typed = |value: slint::SharedString| {
            (!value.is_empty()).then(|| Zeroizing::new(value.to_string()))
        };
        let index = ui.get_edit_auth();
        let mut change = AuthChange {
            remember: ui.get_keyring_available() && ui.get_edit_remember(),
            ..AuthChange::default()
        };
        if index == KEY {
            change.key = self.edit_private_key.borrow().clone();
            change.remove_key = ui.get_edit_key_remove();
            change.passphrase = typed(ui.get_edit_passphrase()).filter(|_| passphrase_shown(ui));
        } else if index == PASSWORD {
            change.password = typed(ui.get_edit_password());
        }
        let key = change.key.is_some() || (ui.get_edit_key_attached() && !change.remove_key);
        change.preferences = self
            .edit_ssh
            .get()
            .map(|stored| (stored.auth(index, key), engine_choice(ui)));
        change
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn authentication_choices_keep_stored_preferences() {
        use AuthPreference::*;
        let ssh = |auth, has_private_key, saved_password| HostSsh {
            has_private_key,
            saved_password,
            saved_passphrase: false,
            auth,
            ssh_engine: EngineChoice::Builtin,
            keyring_available: true,
            host_keys: vec![],
        };
        for (auth, key, password, index) in [
            (Auto, true, true, KEY),
            (Auto, false, true, PASSWORD),
            (Auto, false, false, ASK),
            (Key, false, false, KEY),
            (Password, true, false, PASSWORD),
            (Agent, true, false, ASK),
        ] {
            let choice = SshChoice::of(&ssh(auth, key, password));
            assert_eq!(choice.index, index, "{auth:?}");
            // Saving without touching the choice changes nothing.
            assert_eq!(choice.auth(index, key), auth);
        }
        let new = SshChoice::NEW;
        assert_eq!(new.auth(KEY, true), Auto);
        assert_eq!(new.auth(KEY, false), Key);
        assert_eq!(new.auth(PASSWORD, false), Password);
        assert_eq!(new.auth(ASK, false), Auto);
        let stored = SshChoice::of(&ssh(Password, false, true));
        assert_eq!(stored.auth(ASK, false), Auto);
    }

    #[test]
    fn search_includes_folder_and_tags() {
        let h = Host {
            id: "1".into(),
            name: "Build".into(),
            address: "example.invalid".into(),
            username: "dev".into(),
            port: 22,
            folder: "Lab/Prod".into(),
            tags: vec!["CI".into()],
            pinned: false,
        };
        let text = searchable(&h);
        assert!(text.contains("lab/prod"));
        assert!(text.contains("ci"));
        assert!(!text.contains("missing"));
    }

    #[test]
    fn one_field_names_user_host_and_port() {
        let named = |text: &str| {
            let d = parse_destination(text);
            (d.username, d.address, d.port)
        };
        let some = |s: &str| Some(s.to_owned());
        assert_eq!(named("host"), (None, "host".into(), None));
        assert_eq!(named("a@b@host"), (some("a@b"), "host".into(), None));
        assert_eq!(named("u@host:2200"), (some("u"), "host".into(), Some(2200)));
        assert_eq!(named("u@[::1]:22"), (some("u"), "::1".into(), Some(22)));
        assert_eq!(named("fe80::1"), (None, "fe80::1".into(), None));
        for bad in ["host:x", "host:0", "host:70000", "host:"] {
            assert_eq!(named(bad).2, Some(0), "{bad}");
        }
    }
}
