//! What a checked OpenVPN profile becomes: settings for NetworkManager's plugin, or the
//! text of a client configuration. No file, network or process access.
//!
//! The rows come from `rs_termix_core::openvpn::OPTIONS`. How the plugins 1.10.2, 1.12.3
//! and 1.12.5 turn each key into arguments was read from the real programs.
use base64::{Engine, engine::general_purpose::STANDARD};
use rs_termix_core::{
    openvpn::{Challenge, OPTIONS, OpenVpnSpec, OptionValue, Proto, Remote, Routing, parse_route},
    vpn_material::{Bundle, Material},
};
use std::{
    collections::{BTreeMap, HashMap},
    fmt,
    net::{IpAddr, Ipv4Addr, Ipv6Addr},
    path::{Path, PathBuf},
};
use zeroize::Zeroizing;

/// OpenVPN refuses a line of 256 bytes, and counts the line end.
const LINE_MAX: usize = 254;
/// OpenVPN 2.7 accepts this many `dhcp-option DOMAIN-SEARCH` lines.
const SEARCH_MAX: usize = 10;
const USERNAME_MAX: usize = 256;
const ANSWER_MAX: usize = 1024;
/// OpenVPN refuses a longer value on its management interface, repeats it in the error
/// and keeps waiting. Counted after unescaping.
const PARAMETER_MAX: usize = 256;
/// Longest line the broker accepts from the client.
const MESSAGE_MAX: usize = 8 * 1024;
/// Only our own secret agent supplies it; NetworkManager never stores it.
const NOT_SAVED: &str = "2";

/// Why nothing was rendered. Never contains a value.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OptionsError {
    /// The profile is not valid. Names the field.
    Invalid(&'static str),
    /// Needed by the profile, but not supplied.
    MaterialMissing(Material),
    /// The path cannot be passed to the plugin: not absolute, not UTF-8, or with a
    /// backslash or control character.
    FilePath(Material),
    /// The username is missing, too long or has control characters.
    Username,
    /// The installed plugin does not know this key.
    PluginOutdated(&'static str),
    /// OpenVPN has a lower limit than the profile for this directive.
    TooLong(&'static str),
    /// A password or code is empty, too long or has control characters.
    Answer,
    /// The server's question does not have the expected form.
    Challenge,
}
impl fmt::Display for OptionsError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Invalid(field) => write!(f, "The VPN profile is not valid: {field}."),
            Self::MaterialMissing(kind) => {
                write!(f, "The VPN profile needs a file: {}.", kind.name())
            }
            Self::FilePath(kind) => write!(f, "Unusable path for: {}.", kind.name()),
            Self::Username => f.write_str("The username cannot be used."),
            Self::PluginOutdated(key) => write!(f, "The plugin does not support: {key}."),
            Self::TooLong(name) => write!(f, "Too long for OpenVPN: {name}."),
            Self::Answer => f.write_str("The password or code cannot be used."),
            Self::Challenge => f.write_str("The server's question cannot be read."),
        }
    }
}
impl std::error::Error for OptionsError {}

fn validate(spec: &OpenVpnSpec) -> Result<(), OptionsError> {
    spec.validate().map_err(|error| match error {
        rs_termix_sync::Error::InvalidField(field) => OptionsError::Invalid(field),
        _ => OptionsError::Invalid("profile"),
    })
}
fn needs(spec: &OpenVpnSpec, kind: Material) -> bool {
    spec.needs.iter().any(|name| name == kind.name())
}
fn needed(spec: &OpenVpnSpec) -> impl Iterator<Item = Material> {
    Material::ALL.into_iter().filter(|kind| needs(spec, *kind))
}

// NetworkManager

/// One address family of a NetworkManager connection. The method is `auto`.
#[derive(Clone, Default, PartialEq, Eq)]
pub struct IpFamily {
    /// `never-default`
    pub never_default: bool,
    /// `ignore-auto-routes`
    pub ignore_auto_routes: bool,
    /// `route-data`: network and prefix, without a next hop.
    pub routes: Vec<(IpAddr, u8)>,
    /// `dns`
    pub dns: Vec<IpAddr>,
    /// `dns-search`
    pub dns_search: Vec<String>,
}
/// The `ipv4` and `ipv6` settings.
#[derive(Clone, Default, PartialEq, Eq)]
pub struct IpOptions {
    pub ipv4: IpFamily,
    pub ipv6: IpFamily,
}
/// Settings for one connection, without any secret.
#[derive(Clone, PartialEq, Eq)]
pub struct PluginOptions {
    /// `vpn.data`
    pub data: HashMap<String, String>,
    pub ip: IpOptions,
}
macro_rules! redacted {
    ($($name:ident),*) => {$(
        impl fmt::Debug for $name {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str(concat!(stringify!($name), " { <redacted> }"))
            }
        }
    )*};
}
redacted!(IpFamily, IpOptions, PluginOptions, DynamicChallenge);

struct Data<'a> {
    map: HashMap<String, String>,
    supports: &'a dyn Fn(&str) -> bool,
}
impl Data<'_> {
    fn add(&mut self, key: &'static str, value: impl Into<String>) -> Result<(), OptionsError> {
        if !(self.supports)(key) {
            return Err(OptionsError::PluginOutdated(key));
        }
        self.map.insert(key.to_owned(), value.into());
        Ok(())
    }
}

/// Settings for NetworkManager's OpenVPN plugin.
///
/// `files` holds the path of every kind in `spec.needs`; for PKCS#12 that file is binary.
/// `username` is used, and required, only if the profile has a password. `plugin_supports`
/// tells whether the installed plugin knows a key.
///
/// A `challenge-response-flags` key in the result means that the plugin can pass on a
/// dynamic challenge.
pub fn plugin_options(
    spec: &OpenVpnSpec,
    username: Option<&str>,
    files: &BTreeMap<Material, PathBuf>,
    plugin_supports: &dyn Fn(&str) -> bool,
) -> Result<PluginOptions, OptionsError> {
    validate(spec)?;
    let mut data = Data {
        map: HashMap::new(),
        supports: plugin_supports,
    };
    let certificate = needs(spec, Material::Cert) || needs(spec, Material::Pkcs12);
    data.add(
        "connection-type",
        match (spec.password, certificate) {
            (true, true) => "password-tls",
            (true, false) => "password",
            (false, _) => "tls",
        },
    )?;
    let remotes: Vec<_> = spec.remotes.iter().map(plugin_remote).collect();
    data.add("remote", remotes.join(", "))?;
    // Each entry has its own protocol; this key is the default for entries without one.
    if spec.remotes.iter().all(|remote| is_tcp(remote.proto)) {
        data.add("proto-tcp", "yes")?;
    }
    if spec.password {
        let username = username
            .filter(|name| !name.is_empty() && name.len() <= USERNAME_MAX)
            .filter(|name| !name.chars().any(char::is_control))
            .ok_or(OptionsError::Username)?;
        data.add("username", username)?;
        data.add("password-flags", NOT_SAVED)?;
        if plugin_supports("x-dynamic-challenge") {
            data.add("challenge-response-flags", NOT_SAVED)?;
        }
    }
    if certificate {
        data.add("cert-pass-flags", NOT_SAVED)?;
    }
    for kind in needed(spec) {
        let path = files
            .get(&kind)
            .ok_or(OptionsError::MaterialMissing(kind))
            .and_then(|path| plugin_path(path).ok_or(OptionsError::FilePath(kind)))?;
        match kind {
            // The plugin recognises the format and passes `--pkcs12`.
            Material::Pkcs12 => {
                data.add("cert", path)?;
                data.add("key", path)?;
                if !needs(spec, Material::Ca) {
                    data.add("ca", path)?;
                }
            }
            Material::Crl => data.add("crl-verify-file", path)?,
            Material::TlsAuth => data.add("ta", path)?,
            Material::Ca
            | Material::Cert
            | Material::Key
            | Material::ExtraCerts
            | Material::TlsCrypt
            | Material::TlsCryptV2 => data.add(kind.name(), path)?,
        }
    }
    for rule in OPTIONS {
        let (Some(value), Some(key)) = (spec.options.get(rule.name), rule.network_manager) else {
            continue;
        };
        // Only matters for servers older than cipher negotiation.
        if rule.name == "data-ciphers-fallback" && !plugin_supports(key) {
            continue;
        }
        // The plugin drops these two values, and without the same framing as the server
        // the VPN comes up and passes nothing. It has another word for `--comp-lzo no`.
        // For `stub` it has none; a bare `--compress` has the same framing and, with
        // `allow-compression=asym`, never compresses either.
        let value = match (rule.name, value.as_str()) {
            ("compress", "stub") => "yes",
            ("comp-lzo", "no") => "no-by-default",
            (_, value) => value,
        };
        data.add(key, value)?;
    }
    if compresses(spec) {
        data.add("allow-compression", "asym")?;
    }
    Ok(PluginOptions {
        data: data.map,
        ip: ip_options(spec)?,
    })
}

fn compresses(spec: &OpenVpnSpec) -> bool {
    spec.options.contains_key("compress") || spec.options.contains_key("comp-lzo")
}
fn is_tcp(proto: Proto) -> bool {
    matches!(proto, Proto::Tcp | Proto::Tcp4 | Proto::Tcp6)
}
/// The plugin silently skips an IPv6 address without brackets.
fn plugin_remote(remote: &Remote) -> String {
    let proto = match remote.proto {
        Proto::Udp => "udp",
        Proto::Udp4 => "udp4",
        Proto::Udp6 => "udp6",
        Proto::Tcp => "tcp",
        Proto::Tcp4 => "tcp4",
        Proto::Tcp6 => "tcp6",
    };
    let Remote { host, port, .. } = remote;
    if host.parse::<Ipv6Addr>().is_ok() {
        format!("[{host}]:{port}:{proto}")
    } else {
        format!("{host}:{port}:{proto}")
    }
}
/// The plugin reads backslashes in paths as escapes.
fn plugin_path(path: &Path) -> Option<&str> {
    path.to_str().filter(|text| {
        path.is_absolute() && !text.contains('\\') && !text.chars().any(char::is_control)
    })
}

fn ip_options(spec: &OpenVpnSpec) -> Result<IpOptions, OptionsError> {
    let family = IpFamily {
        // `server` cannot be offered here: the plugin does not tell what the server wants.
        never_default: spec.routing == Routing::VpnOnly,
        ignore_auto_routes: spec.options.contains_key("route-nopull"),
        dns_search: spec.domains.clone(),
        ..IpFamily::default()
    };
    let mut ip = IpOptions {
        ipv4: family.clone(),
        ipv6: family,
    };
    for route in &spec.routes {
        let (address, prefix) = parse_route(route).ok_or(OptionsError::Invalid("route"))?;
        match address {
            IpAddr::V4(_) => ip.ipv4.routes.push((address, prefix)),
            IpAddr::V6(_) => ip.ipv6.routes.push((address, prefix)),
        }
    }
    for address in name_servers(spec) {
        match address? {
            address @ IpAddr::V4(_) => ip.ipv4.dns.push(address),
            address @ IpAddr::V6(_) => ip.ipv6.dns.push(address),
        }
    }
    Ok(ip)
}
fn name_servers(spec: &OpenVpnSpec) -> impl Iterator<Item = Result<IpAddr, OptionsError>> {
    let parse = |text: &String| text.parse();
    spec.dns
        .iter()
        .map(move |text| parse(text).map_err(|_| OptionsError::Invalid("dhcp-option DNS")))
}

// Client configuration

/// Where the client runs. Linux goes through NetworkManager.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Platform {
    Windows,
    MacOs,
}

/// The configuration for `openvpn --config stdin`, with certificates and keys inline.
/// Kinds in the bundle that the profile does not need are left out. The management and
/// script arguments are not part of it.
pub fn configuration(
    spec: &OpenVpnSpec,
    material: &Bundle,
    platform: Platform,
) -> Result<Zeroizing<String>, OptionsError> {
    validate(spec)?;
    let mut lines = Lines(String::new());
    lines.add("client", &[])?;
    lines.add("dev", &["tun"])?;
    lines.add("nobind", &[])?;
    for remote in &spec.remotes {
        let proto = match remote.proto {
            Proto::Udp => "udp",
            Proto::Udp4 => "udp4",
            Proto::Udp6 => "udp6",
            Proto::Tcp => "tcp-client",
            Proto::Tcp4 => "tcp4-client",
            Proto::Tcp6 => "tcp6-client",
        };
        lines.add("remote", &[&remote.host, &remote.port.to_string(), proto])?;
    }
    if spec.password {
        lines.add("auth-user-pass", &[])?;
    }
    if let Some(challenge) = &spec.challenge {
        let echo = if challenge.echo { "1" } else { "0" };
        let mut values = vec![challenge.text.as_str(), echo];
        // The other format is the default, and OpenVPN 2.6 does not know this word.
        if challenge.concat {
            values.push("concat");
        }
        lines.add("static-challenge", &values)?;
    }
    if compresses(spec) {
        lines.add("allow-compression", &["asym"])?;
    }
    for rule in OPTIONS {
        let Some(value) = spec.options.get(rule.name) else {
            continue;
        };
        match rule.value {
            // Belongs to the routing below.
            _ if rule.name == "redirect-gateway" => {}
            _ if rule.name == "block-outside-dns" && platform != Platform::Windows => {}
            OptionValue::Flag => lines.add(rule.name, &[])?,
            OptionValue::OneOf(_) if value == "yes" => lines.add(rule.name, &[])?,
            OptionValue::ServerName => {
                let (kind, name) = value
                    .split_once(':')
                    .ok_or(OptionsError::Invalid(rule.name))?;
                lines.add(rule.name, &[name, kind])?;
            }
            OptionValue::Words(_) => {
                let words: Vec<_> = value.split(' ').collect();
                lines.add(rule.name, &words)?;
            }
            OptionValue::OneOf(_) | OptionValue::Algorithms(_) | OptionValue::Number { .. } => {
                lines.add(rule.name, &[value])?;
            }
        }
    }
    match spec.routing {
        Routing::All => {
            let mut flags = vec!["def1"];
            if let Some(given) = spec.options.get("redirect-gateway") {
                flags.extend(given.split(' ').filter(|flag| *flag != "def1"));
            }
            lines.add("redirect-gateway", &flags)?;
        }
        Routing::VpnOnly => lines.add("pull-filter", &["ignore", "redirect-gateway"])?,
        Routing::Server => {}
    }
    for route in &spec.routes {
        match parse_route(route).ok_or(OptionsError::Invalid("route"))? {
            (IpAddr::V4(address), prefix) => {
                let mask = u32::MAX
                    .checked_shl(32 - u32::from(prefix))
                    .map_or(Ipv4Addr::UNSPECIFIED, Ipv4Addr::from);
                lines.add("route", &[&address.to_string(), &mask.to_string()])?;
            }
            (IpAddr::V6(_), _) => lines.add("route-ipv6", &[route])?,
        }
    }
    for address in name_servers(spec) {
        let address = address?;
        let kind = if address.is_ipv4() { "DNS" } else { "DNS6" };
        lines.add("dhcp-option", &[kind, &address.to_string()])?;
    }
    if spec.domains.len() > SEARCH_MAX {
        return Err(OptionsError::TooLong("dhcp-option DOMAIN"));
    }
    for domain in &spec.domains {
        lines.add("dhcp-option", &["DOMAIN-SEARCH", domain])?;
    }

    let blocks = needed(spec)
        .map(|kind| {
            let tag = match kind {
                Material::Crl => "crl-verify",
                _ => kind.name(),
            };
            let text = material
                .inline(kind)
                .ok_or(OptionsError::MaterialMissing(kind))?;
            Ok((tag, text))
        })
        .collect::<Result<Vec<_>, OptionsError>>()?;
    // The full size up front, so that no copy of a key is left behind by growing.
    let size = blocks
        .iter()
        .map(|(tag, text)| 2 * tag.len() + text.len() + "<>\n</>\n".len())
        .sum::<usize>();
    let mut out = Zeroizing::new(String::with_capacity(lines.0.len() + size));
    out.push_str(&lines.0);
    for (tag, text) in &blocks {
        for part in ["<", tag, ">\n", text, "</", tag, ">\n"] {
            out.push_str(part);
        }
    }
    Ok(out)
}

struct Lines(String);
impl Lines {
    /// One directive. Every value goes through here.
    fn add(&mut self, name: &'static str, values: &[&str]) -> Result<(), OptionsError> {
        let start = self.0.len();
        self.0.push_str(name);
        for value in values {
            if value.chars().any(char::is_control) {
                return Err(OptionsError::Invalid(name));
            }
            self.0.push(' ');
            let plain = |b: u8| b.is_ascii_alphanumeric() || b"-_.:/!".contains(&b);
            if !value.is_empty() && value.bytes().all(plain) {
                self.0.push_str(value);
                continue;
            }
            // In double quotes only these two characters are special.
            self.0.push('"');
            for c in value.chars() {
                if matches!(c, '"' | '\\') {
                    self.0.push('\\');
                }
                self.0.push(c);
            }
            self.0.push('"');
        }
        if self.0.len() - start > LINE_MAX {
            return Err(OptionsError::TooLong(name));
        }
        self.0.push('\n');
        Ok(())
    }
}

// Challenges

/// The question of a static challenge, safe to show.
pub fn challenge_text(challenge: &Challenge) -> String {
    crate::ssh::plain(&challenge.text)
}

fn answer(text: &str) -> Result<&str, OptionsError> {
    if text.is_empty() || text.len() > ANSWER_MAX || text.chars().any(char::is_control) {
        return Err(OptionsError::Answer);
    }
    Ok(text)
}
/// A password for the management interface. The full size up front, as for the
/// configuration.
fn join(parts: &[&str]) -> Result<Zeroizing<String>, OptionsError> {
    let size = parts.iter().map(|part| part.len()).sum();
    if size > PARAMETER_MAX {
        return Err(OptionsError::TooLong("password"));
    }
    let mut out = Zeroizing::new(String::with_capacity(size));
    for part in parts {
        out.push_str(part);
    }
    Ok(out)
}

/// The password that carries the answer to a static challenge. `TooLong` if OpenVPN
/// cannot take the two together.
pub fn static_challenge_password(
    challenge: &Challenge,
    password: &str,
    code: &str,
) -> Result<Zeroizing<String>, OptionsError> {
    let (password, code) = (answer(password)?, answer(code)?);
    if challenge.concat {
        return join(&[password, code]);
    }
    let password = Zeroizing::new(STANDARD.encode(password));
    let code = Zeroizing::new(STANDARD.encode(code));
    join(&["SCRV1:", &password, ":", &code])
}

fn reply(state: &str, code: &str) -> Result<Zeroizing<String>, OptionsError> {
    join(&["CRV1::", state, "::", code])
}

/// A question the server asked after it saw the password.
#[derive(Clone)]
pub struct DynamicChallenge {
    /// Sign in again with this name and [`DynamicChallenge::password`].
    pub username: String,
    /// The question, safe to show. Can be empty.
    pub text: String,
    /// Whether the answer may be visible while typing.
    pub echo: bool,
    /// Whether the server wants an answer. If not, `text` is only a message.
    pub required: bool,
    /// Names the server's session.
    state: Zeroizing<String>,
}
impl DynamicChallenge {
    /// Read `CRV1:flags:state:base64(user):text`. The caller removes what the management
    /// interface puts around it.
    pub fn parse(message: &str) -> Result<Self, OptionsError> {
        if message.len() > MESSAGE_MAX {
            return Err(OptionsError::Challenge);
        }
        let mut parts = message.splitn(5, ':');
        let mut next = || parts.next().ok_or(OptionsError::Challenge);
        let (kind, flags, state, user, text) = (next()?, next()?, next()?, next()?, next()?);
        let username = STANDARD
            .decode(user)
            .ok()
            .and_then(|name| String::from_utf8(name).ok())
            .filter(|name| !name.is_empty() && name.len() <= USERNAME_MAX)
            .filter(|name| !name.chars().any(char::is_control))
            .ok_or(OptionsError::Challenge)?;
        if kind != "CRV1"
            || state.is_empty()
            || state.len() > ANSWER_MAX
            || state.chars().any(char::is_control)
        {
            return Err(OptionsError::Challenge);
        }
        let flag = |name| flags.split(',').any(|flag| flag == name);
        let required = flag("R");
        // Do not ask for a code if the reply has no room for even one character.
        reply(state, if required { "0" } else { "" })?;
        Ok(Self {
            username,
            text: crate::ssh::plain(text),
            echo: flag("E"),
            required,
            state: Zeroizing::new(state.to_owned()),
        })
    }
    /// The password for the next sign-in. The code may be empty only if none is required.
    pub fn password(&self, code: &str) -> Result<Zeroizing<String>, OptionsError> {
        if self.required || !code.is_empty() {
            answer(code)?;
        }
        reply(&self.state, code)
    }
}

#[cfg(test)]
mod tests;
