//! Reads an `.ovpn` file. [`import`] is a pure function: it opens no file, not even one
//! that the profile names, and starts nothing. What it accepts goes through the one table
//! and the one check in `rs_termix_sync::openvpn`; certificates and keys go through
//! `vpn_material`. A review shows directive names and line numbers but no value that was
//! not accepted, because an unknown line can hold a secret.
use crate::network::vpn::Password;
use rs_termix_core::{
    openvpn::{
        Challenge, MAX_DNS, MAX_DOMAINS, MAX_REMOTES, MAX_ROUTES, OpenVpnSpec, Proto, Remote,
        Routing, option_rule, valid_option,
    },
    valid_vpn_username,
    vpn_material::{Bundle, KeyState, MATERIAL_MAX, Material, MaterialError},
};
use rs_termix_sync::Error;
use serde::Serialize;
use std::{
    collections::BTreeMap,
    fmt, iter,
    net::{IpAddr, Ipv4Addr, Ipv6Addr},
};
use zeroize::Zeroizing;

const TEXT_MAX: usize = 256 * 1024;
const LINES_MAX: usize = 5_000;
const LINE_MAX: usize = 4 * 1024;
/// With the directive itself.
const WORDS_MAX: usize = 16;
const NAME_MAX: usize = 100;
/// The longest renegotiation time a profile can hold.
const RENEG_MAX: u32 = 86_400;

const HOOK: &str = "Not used. This file asks to run a program on your computer; rs-termix never does that. DNS and routes are set by the system.";
const REFUSED: &str =
    "Not used. An imported file cannot control files or processes on this computer.";
const IGNORED: &str = "Not needed here.";
const WINDOWS_ONLY: &str = "Only has an effect on Windows.";
const NOT_ON_LINUX: &str = "Not applied on Linux";
const RENEG: &str = "rs-termix renews the keys at least once a day.";
const PROGRAM: &str = "This VPN needs to run an extra program, which is not supported.";
const TAP: &str = "This VPN uses a bridged (TAP) connection. Only routed (TUN) VPNs are supported.";
const STATIC_KEY: &str = "Static-key VPNs are not supported. Ask for a certificate-based profile.";
const PROXY: &str = "Connecting through a proxy is not supported yet.";
const UNKNOWN: &str = "rs-termix does not know this setting. The VPN may not work without it.";
const OLD_TLS: &str = "This file allows outdated encryption. rs-termix uses TLS 1.2 or newer.";
/// The warning that goes with the box "Require a server certificate".
pub(crate) const NO_SERVER_CHECK: &str = "This file does not check that the server is really a server. Another user of this VPN could impersonate it.";
const NO_REMOTE: &str = "The file names no server.";
const NO_CA: &str = "The file has no certificate authority, so the server could not be verified.";
// Cases without a text of their own elsewhere.
const UNSUPPORTED: &str =
    "This setting is not supported, and the VPN would not work or would be less secure without it.";
const NO_PROTECTION: &str =
    "This file turns off encryption or its integrity check, which is not supported.";
const INVALID: &str = "This setting has a value that rs-termix does not accept.";
const UNREADABLE: &str = "This line cannot be read.";
const UNCLOSED: &str = "This block has no end.";
const CONNECTION: &str = "A <connection> block needs one remote, and may add only proto and port.";
const TOO_MANY: &str = "The file has too many entries of this kind.";
const DAMAGED: &str = "This certificate or key is incomplete or damaged.";
const WRONG_TYPE: &str = "This is not the expected type of certificate or key.";
const PAIR: &str = "The certificates and keys in this file do not belong together.";
const NO_SIGN_IN: &str = "The file has neither a client certificate nor a password sign-in.";
const CHALLENGE: &str = "A one-time code is supported only together with a password.";
const SIGN_IN_FILE: &str = "This file keeps its username and password in another file. Enter them yourself, or add the file that its auth-user-pass line names.";
const PLAIN_REMOTE: &str = "Not used. The servers in this file's <connection> blocks replace it.";

const IMPLIED: &[&str] = &[
    "client",
    "tls-client",
    "pull",
    "nobind",
    "persist-key",
    "persist-tun",
    "resolv-retry",
    "auth-nocache",
    "verb",
    "mute",
    "mute-replay-warnings",
    "topology",
    "auth-retry",
    "script-security",
    "explicit-exit-notify",
    "ignore-unknown-option",
];
const NOT_NEEDED: &[&str] = &[
    "user",
    "group",
    "sndbuf",
    "rcvbuf",
    "fast-io",
    "txqueuelen",
    "status",
    "log",
    "log-append",
    "register-dns",
    "ip-win32",
    "route-method",
    "route-delay",
    "route-metric",
    "route-gateway",
    "inactive",
    "hand-window",
    "replay-window",
    "push-peer-info",
    "tun-mtu-extra",
    "ping-timer-rem",
    "connect-retry",
    "connect-retry-max",
    "allow-compression",
];
const HOOKS: &[&str] = &[
    "up",
    "down",
    "route-up",
    "route-pre-down",
    "ipchange",
    "up-restart",
    "down-pre",
    "dns-updown",
];
const PROCESS: &[&str] = &["writepid", "cd", "chroot", "daemon", "tmp-dir", "askpass"];
const PROGRAMS: &[&str] = &[
    "plugin",
    "tls-verify",
    "engine",
    "providers",
    "cryptoapicert",
    "iproute",
    "auth-user-pass-verify",
];
const BLOCKING: &[&str] = &[
    "config",
    "mode",
    "tls-server",
    "peer-fingerprint",
    "verify-hash",
    "pull-filter",
];
/// A file needs one of these to count as a profile at all.
const SIGNS: &[&str] = &[
    "remote",
    "client",
    "tls-client",
    "dev",
    "dev-type",
    "proto",
    "server",
    "secret",
    "connection",
];

#[derive(Clone, Copy, PartialEq, Eq)]
enum Platform {
    Linux,
    Windows,
    Macos,
}
const HERE: Platform = if cfg!(windows) {
    Platform::Windows
} else if cfg!(target_os = "macos") {
    Platform::Macos
} else {
    Platform::Linux
};

/// A profile and the files it refers to, as the user chose them.
pub(crate) struct ImportFile {
    pub name: String,
    pub text: Zeroizing<String>,
    pub files: Vec<Attachment>,
    /// The user ticked "Save without these settings".
    pub skip_unknown: bool,
}
/// A certificate, key or sign-in file. Only the last part of its name counts.
pub(crate) struct Attachment {
    pub name: String,
    pub data: Zeroizing<Vec<u8>>,
}

/// What a profile contains. While the review lists problems, `spec` may be incomplete.
pub(crate) struct Imported {
    pub name: String,
    pub spec: OpenVpnSpec,
    pub material: Bundle,
    pub username: Option<String>,
    pub password: Option<Password>,
    pub review: Review,
}

macro_rules! redacted {
    ($($name:ident),*) => {$(
        impl fmt::Debug for $name {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str(concat!(stringify!($name), " { .. }"))
            }
        }
    )*};
}
redacted!(ImportFile, Attachment, Imported);

/// What the user sees before saving. Servers, networks and names here were accepted.
#[derive(Clone, Debug, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Review {
    pub servers: Vec<String>,
    pub sign_in: Vec<&'static str>,
    pub routing: Vec<String>,
    pub included: Vec<Material>,
    pub missing: Vec<Missing>,
    pub warnings: Vec<&'static str>,
    pub refused: Vec<Line>,
    pub ignored: Vec<Line>,
    pub unknown: Vec<Line>,
    pub problems: Vec<Line>,
    /// The base name of a sign-in file that the profile names and that was not attached.
    pub sign_in_file: Option<String>,
}
/// A line of the file, or the file as a whole if `line` is 0.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Line {
    pub line: u32,
    pub directive: String,
    pub text: &'static str,
}
/// A file that the profile refers to. `file_name` has no folder.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Missing {
    pub material: Material,
    pub file_name: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ImportError {
    NotProfile,
    TooLarge,
    TooManyLines,
    LineTooLong,
    MaterialTooLarge,
}
impl fmt::Display for ImportError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::NotProfile => "This does not look like an OpenVPN profile.",
            Self::TooLarge => "The file is larger than 256 KiB.",
            Self::TooManyLines => "The file has more than 5,000 lines.",
            Self::LineTooLong => "The file has a line that is longer than 4 KiB.",
            Self::MaterialTooLarge => "Its certificates and keys are larger than 128 KiB.",
        })
    }
}
impl std::error::Error for ImportError {}

/// Read a profile. Nothing is stored, opened or started.
pub(crate) fn import(file: &ImportFile) -> Result<Imported, ImportError> {
    import_on(file, HERE)
}

/// Whether what [`import`] made of `file` can be saved.
pub(crate) fn can_save(file: &ImportFile, review: &Review) -> bool {
    review.missing.is_empty()
        && review.problems.is_empty()
        && (review.unknown.is_empty() || file.skip_unknown)
}

impl Imported {
    /// The box "Require a server certificate". It starts ticked, and has no effect on a
    /// file that brings its own check.
    pub(crate) fn require_server_certificate(&mut self, required: bool) {
        if !self.review.warnings.contains(&NO_SERVER_CHECK) {
            return;
        }
        if required {
            self.spec
                .options
                .insert("remote-cert-tls".into(), "server".into());
        } else {
            self.spec.options.remove("remote-cert-tls");
        }
        self.spec.unchecked = !required;
    }
}

fn import_on(file: &ImportFile, platform: Platform) -> Result<Imported, ImportError> {
    if file.text.len() > TEXT_MAX {
        return Err(ImportError::TooLarge);
    }
    if file.text.contains('\0') {
        return Err(ImportError::NotProfile);
    }
    let text = file.text.strip_prefix('\u{feff}').unwrap_or(&file.text);
    if text.split_inclusive('\n').count() > LINES_MAX {
        return Err(ImportError::TooManyLines);
    }
    let long = |line: &str| line.trim_end_matches(['\r', '\n']).len() > LINE_MAX;
    if text.split_inclusive('\n').any(long) {
        return Err(ImportError::LineTooLong);
    }
    let mut reader = Reader {
        files: &file.files,
        platform,
        profile: false,
        spec: empty_spec(),
        port: None,
        proto: None,
        servers: Vec::new(),
        connections: Vec::new(),
        sources: BTreeMap::new(),
        sign_in: None,
        review: Review::default(),
    };
    reader.read(text);
    if !reader.profile {
        return Err(ImportError::NotProfile);
    }
    reader.finish(&file.name)
}

/// The lines of a text, counted from 1.
struct Lines<'a> {
    text: &'a str,
    at: usize,
    number: u32,
}
impl<'a> Lines<'a> {
    fn new(text: &'a str, before: u32) -> Self {
        Self {
            text,
            at: 0,
            number: before,
        }
    }
    fn next(&mut self) -> Option<&'a str> {
        let line = self.text.get(self.at..)?.split_inclusive('\n').next()?;
        self.at += line.len();
        self.number += 1;
        Some(line)
    }
    /// The text up to a closing tag. As in OpenVPN the first one ends the block, whatever
    /// is before it or behind it in its line.
    fn block(&mut self, name: &str) -> Option<&'a str> {
        let (start, close) = (self.at, format!("</{name}>"));
        loop {
            let end = self.at;
            if self.next()?.trim_start_matches(space).starts_with(&close) {
                return self.text.get(start..end);
            }
        }
    }
}

fn space(c: char) -> bool {
    matches!(c, ' ' | '\t' | '\n' | '\r' | '\x0b' | '\x0c' | '\0')
}

/// The words of a line by OpenVPN's rules: `"` with backslashes, `'` without, and `#` or
/// `;` only where a word could begin. `false` if OpenVPN would refuse the line too, or
/// if it has too many words; the words before that are still returned.
fn words(line: &str) -> (Vec<Zeroizing<String>>, bool) {
    #[derive(Clone, Copy, PartialEq)]
    enum State {
        Between,
        Plain,
        Double,
        Single,
    }
    let mut words = Vec::new();
    // Large enough up front, so that growing leaves no copy behind.
    let new = || Zeroizing::new(String::with_capacity(line.len()));
    let mut word = new();
    let mut state = State::Between;
    let mut backslash = false;
    // The end of the line counts as a space.
    for c in line
        .trim_end_matches(['\r', '\n'])
        .chars()
        .chain(iter::once('\0'))
    {
        if c == '\\' && !backslash && state != State::Single {
            backslash = true;
            continue;
        }
        let escaped = std::mem::take(&mut backslash);
        let done = match state {
            State::Between => {
                if space(c) {
                    // A backslash before a space means nothing here.
                    continue;
                }
                if matches!(c, '#' | ';') {
                    return (words, true);
                }
                if words.len() == WORDS_MAX {
                    return (words, false);
                }
                state = match c {
                    '"' if !escaped => State::Double,
                    '\'' if !escaped => State::Single,
                    _ => State::Plain,
                };
                if state != State::Plain {
                    continue;
                }
                false
            }
            State::Plain => !escaped && space(c),
            State::Double => !escaped && c == '"',
            State::Single => c == '\'',
        };
        if done {
            words.push(std::mem::replace(&mut word, new()));
            state = State::Between;
        } else if c == '\0' || (escaped && !(matches!(c, '\\' | '"') || space(c))) {
            return (words, false);
        } else {
            word.push(c);
        }
    }
    (words, state == State::Between)
}

/// The name of a directive for the review. A line that is not one, such as a piece of a
/// key outside its block, is not repeated.
fn shown(name: &str) -> String {
    let plausible = (1..=40).contains(&name.len())
        && name.starts_with(|c: char| c.is_ascii_lowercase())
        && name
            .bytes()
            .all(|b| matches!(b, b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_'))
        && name.bytes().filter(u8::is_ascii_digit).count() <= 4;
    if plausible { name } else { "(not shown)" }.into()
}

/// The last part of a path from any system, if it can be shown.
fn base_name(path: &str) -> Option<&str> {
    let name = path.rsplit(['/', '\\']).next()?.trim();
    let hidden = |c: char| {
        c.is_control()
            || matches!(c, '\u{200b}'..='\u{200f}' | '\u{2028}'..='\u{202e}' | '\u{2060}'..='\u{206f}' | '\u{feff}')
    };
    (!name.is_empty() && name.len() <= 255 && name != "." && name != ".." && !name.contains(hidden))
        .then_some(name)
}

fn profile_name(file: &str, servers: &[Remote]) -> String {
    let name = base_name(file).unwrap_or_default();
    let stem = [".ovpn", ".conf"]
        .iter()
        .find_map(|end| {
            let (stem, last) = name.split_at_checked(name.len().checked_sub(end.len())?)?;
            last.eq_ignore_ascii_case(end).then_some(stem)
        })
        .unwrap_or(name)
        .trim();
    let name = match (stem, servers.first()) {
        ("", Some(server)) => &server.host,
        ("", None) => "OpenVPN",
        (stem, _) => stem,
    };
    let mut end = name.len().min(NAME_MAX);
    while !name.is_char_boundary(end) {
        end -= 1;
    }
    name.get(..end).unwrap_or_default().trim().into()
}

fn empty_spec() -> OpenVpnSpec {
    OpenVpnSpec {
        remotes: Vec::new(),
        needs: Vec::new(),
        password: false,
        routing: Routing::Server,
        unchecked: false,
        challenge: None,
        routes: Vec::new(),
        dns: Vec::new(),
        domains: Vec::new(),
        options: BTreeMap::new(),
    }
}

/// Whether one value passes the check that every profile must pass.
fn fits(change: impl FnOnce(&mut OpenVpnSpec)) -> bool {
    let mut spec = OpenVpnSpec {
        remotes: vec![Remote {
            host: "localhost".into(),
            port: 1,
            proto: Proto::Udp,
        }],
        needs: vec![Material::Ca.name().into()],
        password: true,
        unchecked: true,
        ..empty_spec()
    };
    change(&mut spec);
    spec.validate().is_ok()
}

fn protocol(name: &str) -> Option<Proto> {
    Some(match name {
        "udp" => Proto::Udp,
        "udp4" => Proto::Udp4,
        "udp6" => Proto::Udp6,
        "tcp" | "tcp-client" => Proto::Tcp,
        "tcp4" | "tcp4-client" => Proto::Tcp4,
        "tcp6" | "tcp6-client" => Proto::Tcp6,
        _ => return None,
    })
}
fn protocol_name(proto: Proto) -> &'static str {
    match proto {
        Proto::Udp => "UDP",
        Proto::Udp4 => "UDP, IPv4",
        Proto::Udp6 => "UDP, IPv6",
        Proto::Tcp => "TCP",
        Proto::Tcp4 => "TCP, IPv4",
        Proto::Tcp6 => "TCP, IPv6",
    }
}
fn port(text: &str) -> Option<u16> {
    if !text.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    text.parse().ok().filter(|port| *port > 0)
}

/// `route NETWORK [NETMASK [vpn_gateway]]`, without the bits outside the mask.
fn route4(args: &[&str]) -> Option<String> {
    let (network, mask) = match args {
        [network] => (network, "255.255.255.255"),
        [network, mask] | [network, mask, "vpn_gateway"] => (network, *mask),
        _ => return None,
    };
    let network = u32::from(network.parse::<Ipv4Addr>().ok()?);
    let mask = u32::from(mask.parse::<Ipv4Addr>().ok()?);
    if mask.leading_ones() != mask.count_ones() {
        return None;
    }
    let network = Ipv4Addr::from(network & mask);
    Some(format!("{network}/{}", mask.count_ones()))
}
/// `route-ipv6 NETWORK[/BITS] [vpn_gateway]`.
fn route6(args: &[&str]) -> Option<String> {
    let ([network] | [network, "vpn_gateway"]) = args else {
        return None;
    };
    let (network, bits) = network.split_once('/').unwrap_or((network, "128"));
    if !bits.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let bits: u32 = bits.parse().ok().filter(|bits| *bits <= 128)?;
    let mask = u128::MAX.checked_shl(128 - bits).unwrap_or(0);
    let network = Ipv6Addr::from(u128::from(network.parse::<Ipv6Addr>().ok()?) & mask);
    Some(format!("{network}/{bits}"))
}

/// Where the content of a certificate, key or sign-in comes from.
enum Source<'a> {
    Inline(&'a str),
    /// The last part of a file's name.
    File(String),
    /// `[inline]`: a block that has not come yet.
    Later,
}

struct Server {
    host: String,
    port: Option<u16>,
    proto: Option<Proto>,
}

fn server(args: &[&str]) -> Option<Server> {
    let (host, number, proto) = match args {
        [host] => (host, None, None),
        [host, number] => (host, Some(port(number)?), None),
        [host, number, proto] => (host, Some(port(number)?), Some(protocol(proto)?)),
        _ => return None,
    };
    fits(|spec| {
        if let Some(remote) = spec.remotes.first_mut() {
            remote.host = (*host).into();
        }
    })
    .then(|| Server {
        host: (*host).into(),
        port: number,
        proto,
    })
}

/// The material that a directive or a block brings.
fn material(name: &str) -> Option<Material> {
    match name {
        "crl-verify" => Some(Material::Crl),
        "crl" => None,
        name => Material::from_name(name),
    }
}
fn material_directive(kind: Material) -> &'static str {
    match kind {
        Material::Crl => "crl-verify",
        kind => kind.name(),
    }
}

struct Reader<'a> {
    files: &'a [Attachment],
    platform: Platform,
    /// Something in the file belongs to an OpenVPN profile.
    profile: bool,
    spec: OpenVpnSpec,
    port: Option<u16>,
    proto: Option<Proto>,
    /// Plain `remote` lines. They count only in a file without `<connection>` blocks.
    servers: Vec<(u32, Server)>,
    connections: Vec<(u32, Server)>,
    sources: BTreeMap<Material, (u32, Source<'a>)>,
    sign_in: Option<(u32, Source<'a>)>,
    review: Review,
}

impl<'a> Reader<'a> {
    fn read(&mut self, text: &'a str) {
        let mut lines = Lines::new(text, 0);
        while let Some(line) = lines.next() {
            let number = lines.number;
            let (words, complete) = words(line);
            let words: Vec<&str> = words.iter().map(|word| word.as_str()).collect();
            let Some((first, args)) = words.split_first() else {
                if !complete {
                    self.problem(number, "", UNREADABLE);
                }
                continue;
            };
            let name = first.strip_prefix("--").filter(|n| !n.is_empty());
            let name = name.unwrap_or(first);
            if !complete {
                self.sign(name);
                self.problem(number, name, UNREADABLE);
                continue;
            }
            let tag = name.strip_prefix('<');
            let Some(tag) = tag else {
                self.sign(name);
                if !self.directive(number, name, args) {
                    let line = entry(number, name, UNKNOWN);
                    self.review.unknown.push(line);
                }
                continue;
            };
            let tag = tag
                .strip_suffix('>')
                .filter(|tag| args.is_empty() && !tag.is_empty() && !tag.starts_with('/'));
            let Some(tag) = tag else {
                self.problem(number, name, UNREADABLE);
                continue;
            };
            self.sign(tag);
            let Some(content) = lines.block(tag) else {
                // Everything up to the end of the file belongs to the block.
                self.problem(number, tag, UNCLOSED);
                return;
            };
            self.block(number, tag, content);
        }
    }

    fn sign(&mut self, name: &str) {
        self.profile |= SIGNS.contains(&name) || material(name).is_some();
    }
    fn problem(&mut self, line: u32, name: &str, text: &'static str) {
        self.review.problems.push(entry(line, name, text));
    }
    fn warn(&mut self, text: &'static str) {
        if !self.review.warnings.contains(&text) {
            self.review.warnings.push(text);
        }
    }

    fn block(&mut self, line: u32, name: &str, content: &'a str) {
        if let Some(kind) = material(name) {
            self.sources.insert(kind, (line, Source::Inline(content)));
        } else if name == "auth-user-pass" {
            self.spec.password = true;
            self.sign_in = Some((line, Source::Inline(content)));
        } else if name == "connection" {
            self.connection(line, content);
        } else if !self.not_used(line, name) {
            self.review.unknown.push(entry(line, name, UNKNOWN));
        }
    }

    /// Settings made before the block apply inside it, as in OpenVPN.
    fn connection(&mut self, line: u32, content: &str) {
        let mut server_line = line;
        let mut found = None;
        let (mut number, mut proto) = (self.port, self.proto);
        let mut lines = Lines::new(content, line);
        while let Some(text) = lines.next() {
            let (words, complete) = words(text);
            let words: Vec<&str> = words.iter().map(|word| word.as_str()).collect();
            let Some((name, args)) = words.split_first() else {
                if !complete {
                    self.problem(lines.number, "", UNREADABLE);
                }
                continue;
            };
            let name = name.strip_prefix("--").unwrap_or(name);
            let accepted = complete
                && match (name, args) {
                    ("remote", args) => server(args).is_some_and(|server| {
                        number = server.port.or(number);
                        proto = server.proto.or(proto);
                        server_line = lines.number;
                        found.replace(server.host).is_none()
                    }),
                    ("port", [value]) => port(value).is_some_and(|port| {
                        number = Some(port);
                        true
                    }),
                    ("proto", [value]) => protocol(value).is_some_and(|value| {
                        proto = Some(value);
                        true
                    }),
                    _ => false,
                };
            if !accepted {
                let text = match name {
                    _ if !complete => UNREADABLE,
                    "port" | "proto" => INVALID,
                    "remote" if found.is_none() => INVALID,
                    _ => CONNECTION,
                };
                self.problem(lines.number, name, text);
                // One message is enough for a block that cannot be used.
                return;
            }
        }
        match found {
            Some(host) => {
                let server = Server {
                    host,
                    port: number.or(Some(1194)),
                    proto: proto.or(Some(Proto::Udp)),
                };
                self.connections.push((server_line, server));
            }
            None => self.problem(line, "connection", CONNECTION),
        }
    }

    /// The servers that OpenVPN would use: with `<connection>` blocks only theirs.
    fn remotes(&mut self) -> Vec<Remote> {
        let mut servers = std::mem::take(&mut self.servers);
        if !self.connections.is_empty() {
            let plain = std::mem::replace(&mut servers, std::mem::take(&mut self.connections));
            let plain = plain.iter().map(|(n, _)| entry(*n, "remote", PLAIN_REMOTE));
            self.review.ignored.extend(plain);
            self.review.ignored.sort_by_key(|ignored| ignored.line);
        }
        for (line, _) in servers.iter().skip(MAX_REMOTES) {
            self.problem(*line, "remote", TOO_MANY);
        }
        servers
            .into_iter()
            .take(MAX_REMOTES)
            .map(|(_, server)| Remote {
                host: server.host,
                port: server.port.or(self.port).unwrap_or(1194),
                proto: server.proto.or(self.proto).unwrap_or(Proto::Udp),
            })
            .collect()
    }

    /// Directives that are the same with any value. `false` for all others.
    fn not_used(&mut self, line: u32, name: &str) -> bool {
        let blocking = if PROGRAMS.contains(&name)
            || name.starts_with("pkcs11-")
            || name.starts_with("management-external-")
        {
            Some(PROGRAM)
        } else if BLOCKING.contains(&name)
            || matches!(name, "server" | "server-ipv6" | "server-bridge")
        {
            Some(UNSUPPORTED)
        } else {
            match name {
                "secret" => Some(STATIC_KEY),
                "http-proxy" | "socks-proxy" => Some(PROXY),
                _ => None,
            }
        };
        if let Some(text) = blocking {
            self.problem(line, name, text);
        } else if HOOKS.contains(&name) {
            self.review.refused.push(entry(line, name, HOOK));
        } else if PROCESS.contains(&name) || name == "management" || name.starts_with("management-")
        {
            self.review.refused.push(entry(line, name, REFUSED));
        } else if NOT_NEEDED.contains(&name) {
            self.review.ignored.push(entry(line, name, IGNORED));
        } else {
            return IMPLIED.contains(&name);
        }
        true
    }

    /// `false` if the directive is unknown.
    fn directive(&mut self, line: u32, name: &str, args: &[&str]) -> bool {
        if let Some(kind) = material(name) {
            self.file(line, name, kind, args);
            return true;
        }
        let accepted = match (name, args) {
            ("remote", args) => match server(args) {
                Some(server) => {
                    self.servers.push((line, server));
                    true
                }
                None => false,
            },
            ("port" | "rport", [value]) => port(value).map(|port| self.port = Some(port)).is_some(),
            ("proto", [value]) => protocol(value)
                .map(|proto| self.proto = Some(proto))
                .is_some(),
            ("port" | "rport" | "proto", _) => false,

            ("remote-random" | "remote-random-hostname" | "float" | "route-nopull", args) => {
                args.is_empty() && self.option(name, "yes")
            }
            ("block-outside-dns", args) => {
                if self.platform == Platform::Windows {
                    args.is_empty() && self.option(name, "yes")
                } else {
                    let line = entry(line, name, WINDOWS_ONLY);
                    self.review.ignored.push(line);
                    true
                }
            }
            ("ns-cert-type", [value]) => self.option("remote-cert-tls", value),
            ("verify-x509-name", [server]) => self.option(name, &format!("subject:{server}")),
            ("verify-x509-name", [server, kind @ ("name" | "name-prefix" | "subject")]) => {
                self.option(name, &format!("{kind}:{server}"))
            }

            (
                "cipher"
                | "auth"
                | "data-ciphers"
                | "ncp-ciphers"
                | "data-ciphers-fallback"
                | "tls-cipher"
                | "tls-ciphersuites"
                | "tls-groups",
                [value],
            ) => {
                if value
                    .split(':')
                    .any(|name| name.eq_ignore_ascii_case("none"))
                {
                    self.problem(line, name, NO_PROTECTION);
                    return true;
                }
                let stored = match name {
                    "ncp-ciphers" => "data-ciphers",
                    name => name,
                };
                let accepted = self.option(stored, value);
                if accepted
                    && self.platform == Platform::Linux
                    && matches!(name, "tls-ciphersuites" | "tls-groups")
                {
                    let line = entry(line, name, NOT_ON_LINUX);
                    self.review.ignored.push(line);
                }
                accepted
            }
            ("tls-version-min", ["1.0" | "1.1"] | ["1.0" | "1.1", "or-highest"]) => {
                self.warn(OLD_TLS);
                self.option(name, "1.2")
            }
            ("tls-version-max", ["1.0" | "1.1"]) => {
                self.problem(line, name, OLD_TLS);
                return true;
            }
            ("tls-version-min", [value] | [value, "or-highest"]) => self.option(name, value),

            ("reneg-sec", [value]) => {
                let more = value.bytes().all(|b| b.is_ascii_digit())
                    && value.parse::<u32>().is_ok_and(|n| n > RENEG_MAX);
                if more {
                    self.review.ignored.push(entry(line, name, RENEG));
                    self.option(name, &RENEG_MAX.to_string())
                } else {
                    self.option(name, value)
                }
            }
            (
                "tls-version-max" | "remote-cert-tls" | "key-direction" | "ping" | "ping-exit"
                | "ping-restart" | "connect-timeout" | "tun-mtu" | "fragment",
                [value],
            ) => self.option(name, value),
            ("mssfix", []) => {
                // The client's own default.
                self.spec.options.remove(name);
                true
            }
            ("mssfix", [value]) => self.option(name, value),
            ("server-poll-timeout", [value]) => self.option("connect-timeout", value),
            ("keepalive", [ping, restart]) => {
                valid_option("ping", ping)
                    && valid_option("ping-restart", restart)
                    && self.option("ping", ping)
                    && self.option("ping-restart", restart)
            }
            ("comp-lzo" | "compress", []) => self.option(name, "yes"),
            ("comp-lzo", [value]) => self.option(name, value),
            // `yes` is how the table spells the directive without a value.
            ("compress", [value]) => *value != "yes" && self.option(name, value),

            ("redirect-gateway", flags) => self.redirect(flags),
            ("route" | "route-ipv6", args) => {
                let route = if name == "route" {
                    route4(args)
                } else {
                    route6(args)
                };
                let Some(route) = route.filter(|r| fits(|spec| spec.routes = vec![r.clone()]))
                else {
                    self.problem(line, name, INVALID);
                    return true;
                };
                if !add(&mut self.spec.routes, route, MAX_ROUTES) {
                    self.problem(line, name, TOO_MANY);
                }
                true
            }
            ("dhcp-option", args) => return self.dhcp(line, args),

            ("auth-user-pass", []) => {
                self.spec.password = true;
                true
            }
            ("auth-user-pass", ["[inline]"]) => {
                self.spec.password = true;
                self.sign_in.get_or_insert((line, Source::Later));
                true
            }
            ("auth-user-pass", [path]) => {
                self.spec.password = true;
                match base_name(path) {
                    Some(name) => {
                        self.sign_in = Some((line, Source::File(name.into())));
                        true
                    }
                    None => false,
                }
            }
            ("static-challenge", args) => self.challenge(args),

            ("dev", [device]) if device.starts_with("tun") => true,
            ("dev-type", ["tun"]) => true,
            ("dev", [device]) if device.starts_with("tap") => {
                self.problem(line, name, TAP);
                return true;
            }
            ("dev-type", ["tap"]) => {
                self.problem(line, name, TAP);
                return true;
            }
            ("setenv", ["FORWARD_COMPATIBLE" | "CLIENT_CERT", ..]) => true,
            ("setenv", ["opt", name, args @ ..]) => {
                // An option that the client may skip if it does not know it.
                self.directive(line, name, args);
                true
            }
            ("setenv", [variable, ..]) if variable.starts_with("UV_") => {
                self.review.ignored.push(entry(line, name, IGNORED));
                true
            }
            // An accepted directive with the wrong number of values.
            (
                "ns-cert-type"
                | "ncp-ciphers"
                | "server-poll-timeout"
                | "keepalive"
                | "auth-user-pass"
                | "dev"
                | "dev-type",
                _,
            ) => false,
            _ if option_rule(name).is_some() => false,
            _ => return self.not_used(line, name),
        };
        if !accepted {
            self.problem(line, name, INVALID);
        }
        true
    }

    /// Store a value that the shared table accepts. As in OpenVPN the last one counts,
    /// also between two directives that write the same setting.
    fn option(&mut self, name: &str, value: &str) -> bool {
        let valid = valid_option(name, value);
        if valid {
            let replaced = match name {
                "ping-exit" => Some("ping-restart"),
                "ping-restart" => Some("ping-exit"),
                "compress" => Some("comp-lzo"),
                "comp-lzo" => Some("compress"),
                _ => None,
            };
            if let Some(replaced) = replaced {
                self.spec.options.remove(replaced);
            }
            self.spec.options.insert(name.into(), value.into());
        }
        valid
    }

    /// Several lines add up. Without flags the choice of routing says everything.
    fn redirect(&mut self, flags: &[&str]) -> bool {
        const NAME: &str = "redirect-gateway";
        let known = self.spec.options.get(NAME).cloned().unwrap_or_default();
        let mut all: Vec<&str> = known.split(' ').filter(|flag| !flag.is_empty()).collect();
        for flag in flags {
            if !all.contains(flag) {
                all.push(flag);
            }
        }
        self.spec.routing = Routing::All;
        all.is_empty() || self.option(NAME, &all.join(" "))
    }

    fn dhcp(&mut self, line: u32, args: &[&str]) -> bool {
        const NAME: &str = "dhcp-option";
        let added = match args {
            ["DNS" | "DNS6", address] => address
                .parse::<IpAddr>()
                .ok()
                .map(|address| add(&mut self.spec.dns, address.to_string(), MAX_DNS)),
            ["DOMAIN" | "DOMAIN-SEARCH", domain] => {
                fits(|spec| spec.domains = vec![(*domain).into()])
                    .then(|| add(&mut self.spec.domains, (*domain).into(), MAX_DOMAINS))
            }
            [] | ["DNS" | "DNS6" | "DOMAIN" | "DOMAIN-SEARCH", ..] => None,
            _ => {
                self.review.ignored.push(entry(line, NAME, IGNORED));
                return true;
            }
        };
        match added {
            Some(true) => {}
            Some(false) => self.problem(line, NAME, TOO_MANY),
            None => self.problem(line, NAME, INVALID),
        }
        true
    }

    fn challenge(&mut self, args: &[&str]) -> bool {
        let (text, echo, concat) = match args {
            [text, echo] | [text, echo, "scrv1"] => (text, echo, false),
            [text, echo, "concat"] => (text, echo, true),
            _ => return false,
        };
        let challenge = Challenge {
            text: (*text).into(),
            echo: *echo == "1",
            concat,
        };
        let valid =
            matches!(*echo, "0" | "1") && fits(|spec| spec.challenge = Some(challenge.clone()));
        if valid {
            self.spec.challenge = Some(challenge);
        }
        valid
    }

    /// A certificate or key in another file. Its path is never opened.
    fn file(&mut self, line: u32, name: &str, kind: Material, args: &[&str]) {
        let path = match args {
            [path] => Some(path),
            [path, direction] if kind == Material::TlsAuth => {
                self.option("key-direction", direction).then_some(path)
            }
            _ => None,
        };
        match path {
            Some(&"[inline]") => {
                self.sources.entry(kind).or_insert((line, Source::Later));
            }
            Some(path) => match base_name(path) {
                Some(file) => {
                    self.sources.insert(kind, (line, Source::File(file.into())));
                }
                None => self.problem(line, name, INVALID),
            },
            None => self.problem(line, name, INVALID),
        }
    }

    /// The file that a profile refers to, if the user added it.
    fn attached(&self, name: &str) -> Option<&'a [u8]> {
        let files = self.files;
        let find = |same: fn(&str, &str) -> bool| {
            files
                .iter()
                .find(|file| base_name(&file.name).is_some_and(|given| same(given, name)))
        };
        find(|a, b| a == b)
            .or_else(|| find(|a, b| a.eq_ignore_ascii_case(b)))
            .map(|file| file.data.as_slice())
    }

    fn finish(mut self, file_name: &str) -> Result<Imported, ImportError> {
        let material = self.material()?;
        let (username, password) = self.credentials();
        self.spec.remotes = self.remotes();
        if self.platform == Platform::Linux {
            self.spec.routing = Routing::All;
        }
        if !self.spec.checks_server() {
            // The box in the review starts ticked.
            self.warn(NO_SERVER_CHECK);
            self.option("remote-cert-tls", "server");
        }
        let reported = |review: &Review, names: &[&str]| {
            let names = |line: &Line| names.contains(&line.directive.as_str());
            review.problems.iter().any(names)
        };
        if self.spec.remotes.is_empty() && !reported(&self.review, &["remote", "connection"]) {
            self.problem(0, "remote", NO_REMOTE);
        }
        let has = |name: &str| self.spec.needs.iter().any(|need| need == name);
        if !has("ca") && !has("pkcs12") && !reported(&self.review, &["ca", "pkcs12"]) {
            self.problem(0, "ca", NO_CA);
        }
        // Without a problem so far, the same check as everywhere else has the last word.
        if self.review.problems.is_empty()
            && let Err(error) = self.spec.validate()
        {
            let (name, text) = match error {
                Error::InvalidField("certificates") => ("cert", PAIR),
                Error::InvalidField("auth-user-pass") => ("auth-user-pass", NO_SIGN_IN),
                Error::InvalidField("static-challenge") => ("static-challenge", CHALLENGE),
                Error::InvalidField(name) => (name, INVALID),
                _ => ("", INVALID),
            };
            self.problem(0, name, text);
        }
        self.review.problems.sort_by_key(|problem| problem.line);
        self.describe(&material);
        Ok(Imported {
            name: profile_name(file_name, &self.spec.remotes),
            spec: self.spec,
            material,
            username,
            password,
            review: self.review,
        })
    }

    /// Collect the certificates and keys, and what is still needed.
    fn material(&mut self) -> Result<Bundle, ImportError> {
        let mut bundle = Bundle::new();
        for (kind, (line, source)) in std::mem::take(&mut self.sources) {
            self.spec.needs.push(kind.name().into());
            let name = material_directive(kind);
            let data = match source {
                Source::Inline(text) => text.as_bytes(),
                Source::Later => {
                    self.problem(line, name, INVALID);
                    continue;
                }
                Source::File(file_name) => match self.attached(&file_name) {
                    Some(data) if data.len() > MATERIAL_MAX => {
                        return Err(ImportError::MaterialTooLarge);
                    }
                    Some(data) => data,
                    None => {
                        self.review.missing.push(Missing {
                            material: kind,
                            file_name,
                        });
                        continue;
                    }
                },
            };
            match bundle.insert(kind, data) {
                Ok(()) => {}
                Err(MaterialError::TooLarge) => return Err(ImportError::MaterialTooLarge),
                Err(MaterialError::Missing | MaterialError::WrongType) => {
                    self.problem(line, name, WRONG_TYPE);
                }
                Err(_) => self.problem(line, name, DAMAGED),
            }
        }
        self.spec.needs.sort();
        Ok(bundle)
    }

    /// The first two lines are the username and the password, which may be left out.
    fn credentials(&mut self) -> (Option<String>, Option<Password>) {
        const NAME: &str = "auth-user-pass";
        let Some((line, source)) = self.sign_in.take() else {
            return (None, None);
        };
        let data = match &source {
            Source::Inline(text) => Some(text.as_bytes()),
            Source::File(name) => self.attached(name),
            Source::Later => None,
        };
        let Some(data) = data else {
            if let Source::File(name) = &source {
                self.review.sign_in_file = Some(name.to_string());
            }
            // The user can type them instead.
            self.warn(SIGN_IN_FILE);
            return (None, None);
        };
        // An attachment has the same limit as a certificate or key.
        let text = (data.len() <= MATERIAL_MAX).then(|| std::str::from_utf8(data));
        let Some(Ok(text)) = text else {
            self.problem(line, NAME, INVALID);
            return (None, None);
        };
        let mut lines = text
            .strip_prefix('\u{feff}')
            .unwrap_or(text)
            .split('\n')
            .map(|line| line.trim_end_matches('\r'));
        let username = lines.next().unwrap_or_default().trim();
        let password = lines
            .next()
            .filter(|password| !password.is_empty())
            .map(|password| Password(password.into()));
        if username.is_empty()
            || !valid_vpn_username(username)
            || password.as_ref().is_some_and(|p| p.validate().is_err())
        {
            self.problem(line, NAME, INVALID);
            return (None, None);
        }
        (Some(username.into()), password)
    }

    /// Fill the parts of the review that repeat accepted settings.
    fn describe(&mut self, material: &Bundle) {
        let (spec, review) = (&self.spec, &mut self.review);
        review.servers = spec
            .remotes
            .iter()
            .map(|remote| {
                let (host, port) = (&remote.host, remote.port);
                let proto = protocol_name(remote.proto);
                if host.contains(':') {
                    format!("[{host}]:{port} ({proto})")
                } else {
                    format!("{host}:{port} ({proto})")
                }
            })
            .collect();
        if spec.password {
            review.sign_in.push("Username and password");
        }
        if spec.challenge.is_some() {
            review.sign_in.push("One-time code");
        }
        if spec.needs.iter().any(|n| n == "cert" || n == "pkcs12") {
            review.sign_in.push("Client certificate");
        }
        if material.key_state() == Some(KeyState::Encrypted) {
            review.sign_in.push("Passphrase of the private key");
        }
        review.routing.push(
            match spec.routing {
                Routing::All => "Send all traffic through this VPN",
                Routing::VpnOnly => "Only the VPN's own networks",
                Routing::Server => "Let the server decide",
            }
            .into(),
        );
        if spec.options.contains_key("route-nopull") {
            review
                .routing
                .push("Networks sent by the server are not used".into());
        }
        let list = |label: &str, values: &[String]| -> Vec<String> {
            values.iter().map(|v| format!("{label}: {v}")).collect()
        };
        review.routing.extend(list("Network", &spec.routes));
        review.routing.extend(list("DNS server", &spec.dns));
        review.routing.extend(list("Search domain", &spec.domains));
        review.included = Material::ALL
            .into_iter()
            .filter(|kind| material.contains(*kind))
            .collect();
    }
}

fn entry(line: u32, name: &str, text: &'static str) -> Line {
    Line {
        line,
        directive: shown(name),
        text,
    }
}

/// Add a value once. `false` if the list is full.
fn add(list: &mut Vec<String>, value: String, max: usize) -> bool {
    if list.contains(&value) {
        return true;
    }
    if list.len() == max {
        return false;
    }
    list.push(value);
    true
}

#[cfg(test)]
mod tests;
