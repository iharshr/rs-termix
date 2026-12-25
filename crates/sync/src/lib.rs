//! Portable configuration snapshots, standard age passphrase encryption, and merging.
//!
//! This crate performs no network, GitHub, filesystem, SSH, or credential-store operations.
//! Callers supply bytes and a **full common ancestor**; they must persist that ancestor
//! only after a successful sync and use remote revision checks to prevent lost updates.
//! An empty ancestor is correct only when the histories really share an empty snapshot.
//!
//! Profiles contain connection metadata, folder, tags, and pin state, never
//! private keys, passwords, tokens, or arbitrary SSH directives. These values are portable
//! data, not shell arguments or ready-to-append SSH configuration. Consumers must
//! authorize hosts and safely encode data for their destination. IDs are caller-assigned,
//! case-sensitive ASCII identifiers; preserve them across edits and renames, never reuse a
//! deleted ID for an unrelated profile. Missing records represent deletions relative to
//! the supplied ancestor. No timestamps or field-level guesses influence a merge. The only
//! side preference is for cosmetic [`Settings`], where the publishing device wins.
//! [`reconcile`] adds what an unattended sync needs: identity matching and deletion holds.
//!
//! JSON and ciphertext sizes, record counts, and fields are bounded. Unknown schema
//! versions, unknown fields, duplicate IDs, and control characters are rejected. Encryption
//! uses age's binary passphrase format and default scrypt settings. Decryption retains
//! age's default work-factor cap; the byte bounds are not a wall-clock or memory quota
//! for scrypt. Run these blocking functions on a worker and rate-limit untrusted imports.
//! Encryption does not hide approximate size or prevent rollback to an older valid file.
//! The caller owns passphrase acquisition, strength policy, storage, and rotation.
//!
//! There is no logging. Debug implementations redact profile contents, and errors contain
//! static descriptions only. Temporary plaintext byte buffers are zeroized on drop, but
//! the returned DTOs, caller buffers, allocator copies, and serialized JSON are not secure
//! memory. Treat them as sensitive and do not log or persist plaintext inadvertently.
//!
//! ```
//! use rs_termix_sync::{Snapshot, merge};
//! let ancestor = Snapshot::new(vec![])?;
//! let result = merge(&ancestor, &ancestor, &ancestor)?;
//! assert!(result.conflicts().is_empty());
//! let merged = result.into_snapshot()?;
//! assert_eq!(Snapshot::from_json(&merged.to_json()?)?, merged);
//! # Ok::<(), rs_termix_sync::Error>(())
//! ```

#![forbid(unsafe_code)]
#![warn(missing_docs)]

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::io::{Read, Write};

use age::secrecy::{ExposeSecret, SecretString};
use serde::{Deserialize, Serialize};
use zeroize::Zeroizing;

/// Portable saved workspace layouts.
pub mod layouts;
pub use layouts::{Layout, LayoutConflict, LayoutTab};
/// OpenVPN profile settings and their validation.
pub mod openvpn;
pub use openvpn::OpenVpnSpec;
mod reconcile;
pub use reconcile::{
    Decision, DeviceData, HeldChange, HostData, Reconciled, SyncPlan, reconcile, resolve,
};

/// Secret type accepted by age; redacted on debug and zeroized on drop.
pub use age::secrecy::SecretString as Passphrase;

/// Current output snapshot schema version; version one remains readable.
pub const SNAPSHOT_VERSION: u32 = 2;
/// Newest snapshot version this crate reads and, when needed, writes.
const MAX_READABLE_VERSION: u32 = 5;
/// Maximum number of profiles in a snapshot.
pub const MAX_PROFILES: usize = 1024;
/// Maximum serialized plaintext JSON size (1 MiB).
pub const MAX_JSON_BYTES: usize = 1024 * 1024;
/// Maximum accepted binary age file size, including framing overhead.
pub const MAX_CIPHERTEXT_BYTES: usize = MAX_JSON_BYTES + 64 * 1024;
/// Maximum stable ID length in bytes.
pub const MAX_ID_BYTES: usize = 128;
/// Maximum display name length in UTF-8 bytes.
pub const MAX_NAME_BYTES: usize = 256;
/// Maximum host length in bytes (IPv6 literals may include colons).
pub const MAX_ADDRESS_BYTES: usize = 253;
/// Maximum SSH username length in UTF-8 bytes.
pub const MAX_USERNAME_BYTES: usize = 256;
/// Maximum folder length in UTF-8 bytes.
pub const MAX_FOLDER_BYTES: usize = 4096;
/// Maximum passphrase length in UTF-8 bytes; empty passphrases are rejected.
pub const MAX_PASSPHRASE_BYTES: usize = 4096;

/// Errors deliberately omit input values and underlying parser/crypto diagnostics.
#[derive(Debug, thiserror::Error, PartialEq, Eq)]
pub enum Error {
    /// A byte, record-count, or field-length bound was exceeded.
    #[error("snapshot resource limit exceeded")]
    LimitExceeded,
    /// JSON is malformed or contains unknown/duplicate schema fields.
    #[error("invalid snapshot JSON")]
    InvalidJson,
    /// The schema version cannot be interpreted by this crate.
    #[error("unsupported snapshot version")]
    UnsupportedVersion,
    /// Two profiles have the same stable ID.
    #[error("duplicate profile ID")]
    DuplicateId,
    /// A field violates the documented DTO constraints; the field name is static.
    #[error("invalid profile field: {0}")]
    InvalidField(&'static str),
    /// A passphrase is empty or too long.
    #[error("invalid passphrase length")]
    InvalidPassphrase,
    /// age could not create or finish an encrypted file.
    #[error("encryption failed")]
    Encryption,
    /// Invalid age data, wrong passphrase, excessive work factor, or authentication failure.
    #[error("decryption failed")]
    Decryption,
    /// A merge has unresolved conflicts and cannot become a snapshot.
    #[error("merge has unresolved conflicts")]
    UnresolvedConflicts,
    /// A decision was made about a held change that no longer looks the same.
    #[error("the held change is different now; review it again")]
    StaleDecision,
}

/// A portable SSH profile; no sibling-crate types or local file access are required.
///
/// All text rejects Unicode control characters. Required scalar text rejects empty/whitespace-only values. Addresses
/// additionally reject whitespace. IDs allow only ASCII letters, digits, `_`, `-`, `.`.
/// Lengths are UTF-8 byte counts bounded by the corresponding `MAX_*` constants.
/// Validation is performed by snapshot constructors and every serialization/merge API.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Profile {
    /// Stable identifier independent of the display name or host.
    pub id: String,
    /// Human-readable display name.
    pub name: String,
    /// Hostname, IP address, or caller-interpreted host alias; no whitespace.
    pub address: String,
    /// SSH port; must be nonzero.
    pub port: u16,
    /// SSH username.
    pub username: String,
    /// Organizational folder; may be empty.
    pub folder: String,
    /// Organizational labels.
    pub tags: Vec<String>,
    /// Whether the profile is pinned.
    pub pinned: bool,
}

impl fmt::Debug for Profile {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Profile { <redacted> }")
    }
}

impl Profile {
    /// Validate a profile without including its values in any errors.
    pub fn validate(&self) -> Result<(), Error> {
        text(&self.id, MAX_ID_BYTES, "id")?;
        if !self
            .id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-' | b'.'))
        {
            return Err(Error::InvalidField("id"));
        }
        text(&self.name, MAX_NAME_BYTES, "name")?;
        text(&self.address, MAX_ADDRESS_BYTES, "address")?;
        if self.address.chars().any(char::is_whitespace) {
            return Err(Error::InvalidField("address"));
        }
        text(&self.username, MAX_USERNAME_BYTES, "username")?;
        if self.port == 0 {
            return Err(Error::InvalidField("port"));
        }
        if self.folder.len() > MAX_FOLDER_BYTES || self.tags.len() > 100 {
            return Err(Error::LimitExceeded);
        }
        if self.folder.chars().any(char::is_control) {
            return Err(Error::InvalidField("folder"));
        }
        for tag in &self.tags {
            if tag.len() > 256 {
                return Err(Error::LimitExceeded);
            }
            if tag.chars().any(char::is_control) {
                return Err(Error::InvalidField("tags"));
            }
        }
        Ok(())
    }
}

fn text(value: &str, max: usize, field: &'static str) -> Result<(), Error> {
    if value.len() > max {
        return Err(Error::LimitExceeded);
    }
    if value.trim().is_empty() || value.chars().any(char::is_control) {
        return Err(Error::InvalidField(field));
    }
    Ok(())
}

/// Validate remote directory bytes without changing spaces or Unicode.
pub fn valid_directory(path: &str) -> bool {
    !path.is_empty() && path.len() <= 4096 && !path.chars().any(char::is_control)
}

/// Portable UI preferences; no arbitrary settings are accepted.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Settings {
    /// Portable rail pinned.
    pub rail_pinned: bool,

    /// Portable sidebar open.
    pub sidebar_open: bool,

    /// Portable split stacked.
    pub split_stacked: bool,

    /// Portable sidebar width.
    pub sidebar_width: u16,
}
impl Default for Settings {
    fn default() -> Self {
        Self {
            rail_pinned: false,
            sidebar_open: true,
            split_stacked: false,
            sidebar_width: 290,
        }
    }
}
impl Settings {
    /// Check portable field constraints.
    pub fn validate(&self) -> Result<(), Error> {
        if !(230..=460).contains(&self.sidebar_width) {
            return Err(Error::InvalidField("sidebar width"));
        }
        Ok(())
    }
}
/// Portable script source, explicitly bound to an SSH destination. No run values.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Script {
    /// Portable id.
    pub id: String,
    /// Portable host id.
    pub host_id: String,
    /// Portable address.
    pub address: String,
    /// Portable port.
    pub port: u16,

    /// Portable username.
    pub username: String,
    /// Portable name.
    pub name: String,
    /// Portable command.
    pub command: String,
    /// Portable directory.
    pub directory: String,
}
impl fmt::Debug for Script {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Script { <redacted> }")
    }
}
/// Portable network definition category.
#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase", deny_unknown_fields)]
pub enum NetworkKind {
    /// Local SSH forwarding.
    Local,
    /// Remote SSH forwarding.
    Remote,
    /// Dynamic SOCKS forwarding.
    Dynamic,
    /// OpenConnect VPN definition.
    Openconnect,
    /// OpenVPN definition.
    Openvpn,
}
impl NetworkKind {
    /// Whether this is a VPN and not SSH forwarding.
    pub fn is_vpn(self) -> bool {
        matches!(self, Self::Openconnect | Self::Openvpn)
    }
}

/// Pinned SSH destination; a profile edit never retargets it.
#[derive(Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Endpoint {
    /// Portable id.
    pub id: String,

    /// Portable address.
    pub address: String,

    /// Portable port.
    pub port: u16,

    /// Portable username.
    pub username: String,
}
/// Connection definition only; excludes credentials, device files and runtime state.
#[derive(Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct NetworkSpec {
    /// Portable name.
    pub name: String,

    /// Portable kind.
    pub kind: NetworkKind,
    #[serde(default)]

    /// Portable host.
    pub host: Option<Endpoint>,
    #[serde(default)]

    /// Portable listen port.
    pub listen_port: u16,
    #[serde(default)]

    /// Portable target.
    pub target: String,
    #[serde(default)]

    /// Portable target port.
    pub target_port: u16,
    #[serde(default)]

    /// Portable gateway.
    pub gateway: String,
    #[serde(default)]

    /// Portable protocol.
    pub protocol: String,
    #[serde(default)]

    /// Portable username.
    pub username: String,

    /// OpenConnect group, realm or gateway choice.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub group: String,

    /// Operating system that OpenConnect reports, one of [`REPORTED_SYSTEMS`].
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub os: String,

    /// OpenConnect client certificate that each device must hold: `cert` and `key`, or `pkcs12`.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub needs: Vec<String>,

    /// Settings of an OpenVPN profile, and only of one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub openvpn: Option<OpenVpnSpec>,
}
#[derive(Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
/// Stable network identity without device execution revisions.
pub struct Network {
    /// Portable id.
    pub id: String,

    /// Portable spec.
    pub spec: NetworkSpec,
}

fn valid_address(address: &str) -> bool {
    if address.parse::<std::net::IpAddr>().is_ok() {
        return true;
    }
    let name = address.strip_suffix('.').unwrap_or(address);
    !name.is_empty()
        && name.len() <= 253
        && name.split('.').all(|label| {
            !label.is_empty()
                && label.len() <= 63
                && !label.starts_with('-')
                && !label.ends_with('-')
                && label
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b == b'-')
        })
}
fn valid_username(user: &str) -> bool {
    !user.is_empty()
        && user.len() <= 128
        && !user.starts_with('-')
        && user
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"_.-".contains(&b))
}
fn valid_gateway(s: &str) -> bool {
    if s.is_empty()
        || s.len() > 2048
        || !s
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b".-_:[]/".contains(&b))
    {
        return false;
    }
    let s = s.strip_prefix("https://").unwrap_or(s);
    let (authority, path) = s.split_once('/').unwrap_or((s, ""));
    if !path.is_empty()
        && path.split('/').any(|p| {
            p.is_empty()
                || p == "."
                || p == ".."
                || !p
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b))
        })
    {
        return false;
    }
    let (host, port) = if let Some(rest) = authority.strip_prefix('[') {
        let Some((ip, suffix)) = rest.split_once(']') else {
            return false;
        };
        if ip.parse::<std::net::Ipv6Addr>().is_err() {
            return false;
        }
        if suffix.is_empty() {
            (ip, None)
        } else if let Some(port) = suffix.strip_prefix(':') {
            (ip, Some(port))
        } else {
            return false;
        }
    } else {
        if authority.matches(':').count() > 1 {
            return false;
        }
        let (h, p) = authority
            .split_once(':')
            .map_or((authority, None), |(h, p)| (h, Some(p)));
        (h, p)
    };
    valid_address(host)
        && port.is_none_or(|p| {
            !p.is_empty()
                && p.bytes().all(|b| b.is_ascii_digit())
                && p.parse::<u16>().is_ok_and(|p| p > 0)
        })
}
/// Systems that `openconnect --os` can report.
pub const REPORTED_SYSTEMS: &[&str] = &[
    "linux",
    "linux-64",
    "win",
    "mac-intel",
    "android",
    "apple-ios",
];
/// Whether a VPN username is acceptable. Empty means that the VPN asks for it. Domain
/// forms and inner spaces are fine: it is always a separate argument, never shell text.
pub fn valid_vpn_username(user: &str) -> bool {
    plain_argument(user, 256)
}
/// Whether an OpenConnect group is acceptable. Empty means none.
pub fn valid_vpn_group(group: &str) -> bool {
    plain_argument(group, 128)
}
fn plain_argument(value: &str, max: usize) -> bool {
    value.len() <= max
        && !value.starts_with('-')
        && value == value.trim()
        && !value.chars().any(char::is_control)
}
/// Whether these are the names for one OpenConnect client certificate, or none.
pub fn valid_openconnect_needs(needs: &[String]) -> bool {
    needs
        .iter()
        .all(|n| ["cert", "key", "pkcs12"].contains(&n.as_str()))
        && openvpn::valid_client_certificate(needs)
}

impl NetworkSpec {
    /// Releases that write snapshot version 4 refuse such a record.
    fn needs_version_five(&self) -> bool {
        self.kind == NetworkKind::Openvpn
            || !self.group.is_empty()
            || !self.os.is_empty()
            || !self.needs.is_empty()
            || self.openvpn.is_some()
            || !self
                .username
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"_.-@+".contains(&b))
    }

    /// Check portable field constraints.
    pub fn validate(&self) -> Result<(), Error> {
        macro_rules! ensure {
            ($cond:expr, $msg:expr $(,)?) => {
                if !$cond {
                    return Err(Error::InvalidField("network"));
                }
            };
        }
        ensure!(
            !self.name.trim().is_empty()
                && self.name == self.name.trim()
                && self.name.len() <= 100
                && !self.name.chars().any(char::is_control),
            "Invalid network profile name"
        );
        ensure!(
            self.openvpn.is_some() == (self.kind == NetworkKind::Openvpn),
            "Mismatched VPN settings"
        );
        ensure!(
            self.kind == NetworkKind::Openconnect
                || (self.group.is_empty() && self.os.is_empty() && self.needs.is_empty()),
            "Not an OpenConnect profile"
        );
        if self.kind.is_vpn() {
            ensure!(
                self.host.is_none()
                    && self.listen_port == 0
                    && self.target.is_empty()
                    && self.target_port == 0,
                "VPN profile contains SSH fields"
            );
            ensure!(
                valid_vpn_username(&self.username),
                "Invalid VPN username hint"
            );
        }
        if let Some(openvpn) = &self.openvpn {
            ensure!(
                self.gateway.is_empty() && self.protocol.is_empty(),
                "OpenVPN profile contains OpenConnect fields"
            );
            openvpn.validate()?;
        } else if self.kind.is_vpn() {
            ensure!(valid_gateway(&self.gateway), "Invalid VPN gateway");
            ensure!(
                ["anyconnect", "gp", "pulse", "nc", "fortinet", "f5", "array"]
                    .contains(&self.protocol.as_str()),
                "Invalid VPN protocol"
            );
            ensure!(valid_vpn_group(&self.group), "Invalid VPN group");
            ensure!(
                self.os.is_empty() || REPORTED_SYSTEMS.contains(&self.os.as_str()),
                "Invalid reported system"
            );
            ensure!(
                valid_openconnect_needs(&self.needs),
                "Invalid client certificate"
            );
        } else {
            let h = self
                .host
                .as_ref()
                .ok_or(Error::InvalidField("network host"))?;
            ensure!(
                !h.id.is_empty()
                    && valid_address(&h.address)
                    && h.port > 0
                    && valid_username(&h.username),
                "Invalid SSH endpoint"
            );
            ensure!(
                self.listen_port > 0
                    && self.gateway.is_empty()
                    && self.protocol.is_empty()
                    && self.username.is_empty(),
                "Invalid SSH forwarding fields"
            );
            if self.kind == NetworkKind::Dynamic {
                ensure!(
                    self.target.is_empty() && self.target_port == 0,
                    "Dynamic forwarding has no target"
                );
            } else {
                ensure!(
                    valid_address(&self.target) && self.target_port > 0,
                    "Invalid forwarding target"
                );
            }
        }
        Ok(())
    }
}

/// A validated snapshot, sorted lexicographically by stable ID.
///
/// Construction is restricted to validated entry points. JSON is a strict object with
/// required `version` and `profiles` fields; version two also requires `bookmarks`.
/// All profile fields are required. Version one represents unknown historical paths.
#[derive(Clone, PartialEq, Eq)]
pub struct Snapshot {
    profiles: Vec<Profile>,
    bookmarks: BTreeMap<String, Vec<String>>,
    legacy: bool,
    scripts: Vec<Script>,
    networks: Vec<Network>,
    settings: Option<Settings>,
    layouts: BTreeMap<String, Layout>,
    layout_data: bool,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct WireSnapshot {
    #[serde(default, deserialize_with = "layouts::read_layouts")]
    layouts: Option<BTreeMap<String, Layout>>,
    #[serde(default)]
    scripts: Option<Vec<Script>>,
    #[serde(default)]
    networks: Option<Vec<Network>>,
    #[serde(default)]
    settings: Option<Settings>,
    version: u32,
    profiles: Vec<Profile>,
    #[serde(default, deserialize_with = "read_bookmarks")]
    bookmarks: Option<BTreeMap<String, Vec<String>>>,
}

// Maps normally accept a repeated JSON key by keeping its final value. A
// replaced path list would look like a deletion, so reject the whole snapshot.
fn read_bookmarks<'de, D: serde::Deserializer<'de>>(
    d: D,
) -> Result<Option<BTreeMap<String, Vec<String>>>, D::Error> {
    struct Paths;
    impl<'de> serde::de::Visitor<'de> for Paths {
        type Value = BTreeMap<String, Vec<String>>;
        fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
            f.write_str("a map of saved folders")
        }
        fn visit_map<A: serde::de::MapAccess<'de>>(
            self,
            mut input: A,
        ) -> Result<Self::Value, A::Error> {
            let mut map = BTreeMap::new();
            while let Some((id, paths)) = input.next_entry()? {
                if map.insert(id, paths).is_some() {
                    return Err(serde::de::Error::custom("duplicate bookmark host"));
                }
            }
            Ok(map)
        }
    }
    d.deserialize_map(Paths).map(Some)
}

#[derive(Serialize)]
struct WireSnapshotRef<'a> {
    #[serde(skip_serializing_if = "Option::is_none")]
    layouts: Option<&'a BTreeMap<String, Layout>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    scripts: Option<&'a [Script]>,
    #[serde(skip_serializing_if = "Option::is_none")]
    networks: Option<&'a [Network]>,
    #[serde(skip_serializing_if = "Option::is_none")]
    settings: Option<&'a Settings>,
    version: u32,
    profiles: &'a [Profile],
    bookmarks: &'a BTreeMap<String, Vec<String>>,
}

impl fmt::Debug for Snapshot {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Snapshot")
            .field("version", &self.version())
            .field("profile_count", &self.profiles.len())
            .finish()
    }
}

impl Snapshot {
    /// Validate, bound, and sort profiles. Duplicate IDs are always rejected.
    pub fn new(profiles: Vec<Profile>) -> Result<Self, Error> {
        Self::with_bookmarks(profiles, BTreeMap::new())
    }

    /// Construct a canonical snapshot with bounded, exact directory paths per profile.
    pub fn with_bookmarks(
        mut profiles: Vec<Profile>,
        mut bookmarks: BTreeMap<String, Vec<String>>,
    ) -> Result<Self, Error> {
        if profiles.len() > MAX_PROFILES {
            return Err(Error::LimitExceeded);
        }
        for profile in &profiles {
            profile.validate()?;
        }
        profiles.sort_by(|a, b| a.id.cmp(&b.id));
        if profiles.windows(2).any(|p| p[0].id == p[1].id) {
            return Err(Error::DuplicateId);
        }
        for (id, paths) in &mut bookmarks {
            if profiles
                .binary_search_by(|profile| profile.id.cmp(id))
                .is_err()
            {
                return Err(Error::InvalidField("bookmark host"));
            }
            if paths.len() > 64 {
                return Err(Error::LimitExceeded);
            }
            for path in paths.iter() {
                if !valid_directory(path) {
                    return Err(Error::InvalidField("bookmark path"));
                }
            }
            paths.sort();
            if paths.windows(2).any(|p| p[0] == p[1]) {
                return Err(Error::InvalidField("duplicate bookmark"));
            }
        }
        bookmarks.retain(|_, paths| !paths.is_empty());
        let result = Self {
            profiles,
            bookmarks,
            legacy: false,
            scripts: Vec::new(),
            networks: Vec::new(),
            settings: None,
            layouts: BTreeMap::new(),
            layout_data: false,
        };
        // Escaped data can exceed the limit even when each field fits.
        let _encoded = Zeroizing::new(result.to_json()?);
        Ok(result)
    }
    /// Construct and validate a complete portable workspace.
    pub fn with_workspace(
        profiles: Vec<Profile>,
        bookmarks: BTreeMap<String, Vec<String>>,
        mut scripts: Vec<Script>,
        mut networks: Vec<Network>,
        settings: Settings,
    ) -> Result<Self, Error> {
        let mut result = Self::with_bookmarks(profiles, bookmarks)?;
        settings.validate()?;
        if scripts.len() > 1024 || networks.len() > 1024 {
            return Err(Error::LimitExceeded);
        }
        scripts.sort_by(|a, b| a.id.cmp(&b.id));
        networks.sort_by(|a, b| a.id.cmp(&b.id));
        if scripts.windows(2).any(|p| p[0].id == p[1].id)
            || networks.windows(2).any(|p| p[0].id == p[1].id)
        {
            return Err(Error::DuplicateId);
        }
        for script in &scripts {
            text(&script.id, MAX_ID_BYTES, "script id")?;
            if !script
                .id
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"_.-".contains(&b))
            {
                return Err(Error::InvalidField("script id"));
            }
            text(&script.name, 100, "script name")?;
            if script.command.trim().is_empty()
                || script.command.len() > 8192
                || script
                    .command
                    .chars()
                    .any(|c| c.is_control() && c != '\n' && c != '\t')
                || (!script.directory.is_empty() && !valid_directory(&script.directory))
            {
                return Err(Error::InvalidField("script"));
            }
            if !result.profiles.iter().any(|p| {
                p.id == script.host_id
                    && p.address == script.address
                    && p.port == script.port
                    && p.username == script.username
            }) {
                return Err(Error::InvalidField("script destination"));
            }
        }
        for network in &networks {
            text(&network.id, MAX_ID_BYTES, "network id")?;
            if !network
                .id
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"_.-".contains(&b))
            {
                return Err(Error::InvalidField("network id"));
            }
            text(&network.spec.name, 100, "network name")?;
            network.spec.validate()?;
        }
        result.scripts = scripts;
        result.networks = networks;
        result.settings = Some(settings);
        let _encoded = Zeroizing::new(result.to_json()?);
        Ok(result)
    }
    /// Attach validated layouts and retain their schema even when the map is empty.
    pub fn with_layouts(mut self, layouts: BTreeMap<String, Layout>) -> Result<Self, Error> {
        layouts::validate(&layouts)?;
        if self.settings.is_none() {
            self.settings = Some(Settings::default());
        }
        self.layouts = layouts;
        self.layout_data = true;
        let _encoded = Zeroizing::new(self.to_json()?);
        Ok(self)
    }
    /// Saved layouts keyed by exact, trimmed name.
    pub fn layouts(&self) -> &BTreeMap<String, Layout> {
        &self.layouts
    }
    /// Whether layouts are known (including an explicitly empty map).
    pub fn has_layout_data(&self) -> bool {
        self.layout_data
    }
    /// Portable script definitions.
    pub fn scripts(&self) -> &[Script] {
        &self.scripts
    }
    /// Portable network definitions.
    pub fn networks(&self) -> &[Network] {
        &self.networks
    }
    /// Portable UI preferences, absent on legacy snapshots.
    pub fn settings(&self) -> Option<&Settings> {
        self.settings.as_ref()
    }
    /// Whether this snapshot includes the v3 workspace categories.
    pub fn has_workspace_data(&self) -> bool {
        self.settings.is_some()
    }
    /// Canonical paths keyed by stable host ID.
    pub fn bookmarks(&self) -> &BTreeMap<String, Vec<String>> {
        &self.bookmarks
    }
    /// Whether this input predates bookmark synchronization.
    pub fn is_legacy(&self) -> bool {
        self.legacy
    }
    /// The schema version that will be written on the next publication. Five only if a
    /// network record needs it, so that older releases can read everything else.
    pub fn version(&self) -> u32 {
        if self.networks.iter().any(|n| n.spec.needs_version_five()) {
            5
        } else if self.has_layout_data() {
            4
        } else if self.has_workspace_data() {
            3
        } else {
            SNAPSHOT_VERSION
        }
    }

    /// Profiles in deterministic stable-ID order.
    pub fn profiles(&self) -> &[Profile] {
        &self.profiles
    }

    /// Parse bounded JSON, reject unsupported/unknown data, and validate every record.
    pub fn from_json(json: &[u8]) -> Result<Self, Error> {
        if json.len() > MAX_JSON_BYTES {
            return Err(Error::LimitExceeded);
        }
        let wire: WireSnapshot = serde_json::from_slice(json).map_err(|_| {
            // Unknown fields are expected in a later version. Say so, rather than calling
            // the snapshot damaged.
            #[derive(Deserialize)]
            struct Probe {
                version: u32,
            }
            match serde_json::from_slice::<Probe>(json) {
                Ok(probe) if probe.version > MAX_READABLE_VERSION => Error::UnsupportedVersion,
                _ => Error::InvalidJson,
            }
        })?;
        if !(1..=MAX_READABLE_VERSION).contains(&wire.version) {
            return Err(Error::UnsupportedVersion);
        }
        if (wire.version == 1 && wire.bookmarks.is_some())
            || (wire.version == 2 && wire.bookmarks.is_none())
        {
            return Err(Error::InvalidJson);
        }
        if wire.version < 3
            && (wire.scripts.is_some() || wire.networks.is_some() || wire.settings.is_some())
        {
            return Err(Error::InvalidJson);
        }
        // Version five has them only if the snapshot knows about layouts.
        if wire.version != 5 && (wire.version == 4) != wire.layouts.is_some() {
            return Err(Error::InvalidJson);
        }
        let mut result = if wire.version >= 3 {
            Self::with_workspace(
                wire.profiles,
                wire.bookmarks.ok_or(Error::InvalidJson)?,
                wire.scripts.ok_or(Error::InvalidJson)?,
                wire.networks.ok_or(Error::InvalidJson)?,
                wire.settings.ok_or(Error::InvalidJson)?,
            )?
        } else {
            Self::with_bookmarks(wire.profiles, wire.bookmarks.unwrap_or_default())?
        };
        if let Some(layouts) = wire.layouts {
            result = result.with_layouts(layouts)?;
        }
        // No release wrote these records under an older version.
        if result.version() > wire.version.max(4) {
            return Err(Error::InvalidJson);
        }
        result.legacy = wire.version == 1;
        Ok(result)
    }

    /// Encode compact JSON in stable record/field order; the caller owns plaintext bytes.
    pub fn to_json(&self) -> Result<Vec<u8>, Error> {
        let wire = WireSnapshotRef {
            layouts: self.layout_data.then_some(&self.layouts),
            version: self.version(),
            scripts: self.has_workspace_data().then_some(&self.scripts),
            networks: self.has_workspace_data().then_some(&self.networks),
            settings: self.settings.as_ref(),
            profiles: &self.profiles,
            bookmarks: &self.bookmarks,
        };
        let mut buffer = BoundedBuffer(Zeroizing::new(Vec::new()));
        serde_json::to_writer(&mut buffer, &wire).map_err(|_| Error::LimitExceeded)?;
        Ok(std::mem::take(&mut *buffer.0))
    }
}

struct BoundedBuffer(Zeroizing<Vec<u8>>);

impl Write for BoundedBuffer {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        if bytes.len() > MAX_JSON_BYTES.saturating_sub(self.0.len()) {
            return Err(std::io::Error::other("snapshot size limit"));
        }
        self.0.extend_from_slice(bytes);
        Ok(bytes.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

fn validate_passphrase(passphrase: &SecretString) -> Result<(), Error> {
    let len = passphrase.expose_secret().len();
    if len == 0 || len > MAX_PASSPHRASE_BYTES {
        return Err(Error::InvalidPassphrase);
    }
    Ok(())
}

/// Encrypt validated snapshot JSON as a binary age passphrase file with fresh randomness.
///
/// Uses the established age library without custom cryptographic primitives. The consumed
/// passphrase and temporary serialized buffer are zeroized when dropped. No I/O is done.
pub fn encrypt(snapshot: &Snapshot, passphrase: Passphrase) -> Result<Vec<u8>, Error> {
    validate_passphrase(&passphrase)?;
    let plaintext = Zeroizing::new(snapshot.to_json()?);
    let encryptor = age::Encryptor::with_user_passphrase(passphrase);
    let mut ciphertext = Vec::new();
    let mut writer = encryptor
        .wrap_output(&mut ciphertext)
        .map_err(|_| Error::Encryption)?;
    writer
        .write_all(&plaintext)
        .map_err(|_| Error::Encryption)?;
    writer.finish().map_err(|_| Error::Encryption)?;
    if ciphertext.len() > MAX_CIPHERTEXT_BYTES {
        return Err(Error::LimitExceeded);
    }
    Ok(ciphertext)
}

/// Authenticate/decrypt a bounded binary age passphrase file, then validate snapshot JSON.
///
/// Reads through EOF before returning a snapshot, so a truncated or altered final chunk
/// never produces a successful result. Armor and recipient-key encryption are not accepted.
/// Wrong passphrases and authentication failures share a value-free error.
pub fn decrypt(ciphertext: &[u8], passphrase: Passphrase) -> Result<Snapshot, Error> {
    validate_passphrase(&passphrase)?;
    if ciphertext.len() > MAX_CIPHERTEXT_BYTES {
        return Err(Error::LimitExceeded);
    }
    let decryptor = age::Decryptor::new(ciphertext).map_err(|_| Error::Decryption)?;
    if !decryptor.is_scrypt() {
        return Err(Error::Decryption);
    }
    let identity = age::scrypt::Identity::new(passphrase);
    let reader = decryptor
        .decrypt(std::iter::once(&identity as &dyn age::Identity))
        .map_err(|_| Error::Decryption)?;
    let mut plaintext = Zeroizing::new(Vec::new());
    reader
        .take(MAX_JSON_BYTES as u64 + 1)
        .read_to_end(&mut plaintext)
        .map_err(|_| Error::Decryption)?;
    if plaintext.len() > MAX_JSON_BYTES {
        return Err(Error::LimitExceeded);
    }
    Snapshot::from_json(&plaintext)
}

/// Why a record cannot be selected automatically.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ConflictKind {
    /// Both sides added different records using the same new ID.
    AddAdd,
    /// Both sides modified the ancestor differently (even if different fields changed).
    ModifyModify,
    /// One side deleted a record that the other modified.
    DeleteModify,
    /// Paths on one device belong to a destination the other device changed or deleted.
    BookmarkDestination,
    /// A saved layout has competing versions; see layout_conflicts().
    Layout,
    /// Two host IDs share one address, port and username.
    DuplicateEndpoint,
    /// Two scripts of one host, or two network profiles, share a name.
    DuplicateName,
}

/// Category of a conflicting record.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RecordKind {
    /// SSH host profile, including its saved folders.
    Host,
    /// Saved script.
    Script,
    /// Tunnel or VPN definition.
    Network,
    /// Saved layout.
    Layout,
}

/// What one side did to a record since the common ancestor.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Change {
    /// Same as the ancestor.
    Unchanged,
    /// Absent from the ancestor.
    Added,
    /// Differs from the ancestor.
    Modified,
    /// Present only in the ancestor.
    Deleted,
}
impl Change {
    fn between<T: PartialEq>(before: Option<&T>, after: Option<&T>) -> Self {
        match (before, after) {
            (None, Some(_)) => Self::Added,
            (Some(_), None) => Self::Deleted,
            (a, b) if a == b => Self::Unchanged,
            _ => Self::Modified,
        }
    }
}

/// One conflicting record, with the changed sides and a label to show the user.
///
/// `ancestor`, `local` and `remote` hold the three host versions, where `None` means
/// absence/deletion. They are always `None` for other record kinds and for duplicates;
/// look those records up by ID in the input snapshots.
///
/// Contents are sensitive; the Debug implementation redacts all record values and IDs.
#[derive(Clone, PartialEq, Eq)]
pub struct Conflict {
    /// Category of the record.
    pub record: RecordKind,
    /// Stable record ID shared by the available versions; the exact name for a layout.
    pub id: String,
    /// The other record's ID when two different IDs collide.
    pub other_id: Option<String>,
    /// Display name, from the local version if there is one. Sensitive, like the versions.
    pub label: String,
    /// What this device did.
    pub local_change: Change,
    /// What the remote snapshot did (to `other_id` for a duplicate).
    pub remote_change: Change,
    /// Classification independent of which side is called local.
    pub kind: ConflictKind,
    /// Version in the full common ancestor (absent for an add/add conflict).
    pub ancestor: Option<Profile>,
    /// Local version (absent for a local deletion).
    pub local: Option<Profile>,
    /// Remote version (absent for a remote deletion).
    pub remote: Option<Profile>,
}

impl Conflict {
    /// Classify a record that both sides changed. Host versions are attached by the caller.
    fn new<T: PartialEq>(
        record: RecordKind,
        id: &str,
        label: fn(&T) -> &str,
        [b, l, r]: [Option<&T>; 3],
    ) -> Self {
        Self {
            record,
            id: id.to_owned(),
            other_id: None,
            label: l.or(r).or(b).map(label).unwrap_or_default().to_owned(),
            local_change: Change::between(b, l),
            remote_change: Change::between(b, r),
            kind: if b.is_none() {
                ConflictKind::AddAdd
            } else if l.is_none() || r.is_none() {
                ConflictKind::DeleteModify
            } else {
                ConflictKind::ModifyModify
            },
            ancestor: None,
            local: None,
            remote: None,
        }
    }
    fn with_versions(
        self,
        ancestor: Option<&Profile>,
        local: Option<&Profile>,
        remote: Option<&Profile>,
    ) -> Self {
        Self {
            ancestor: ancestor.cloned(),
            local: local.cloned(),
            remote: remote.cloned(),
            ..self
        }
    }
}

impl fmt::Debug for Conflict {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Conflict")
            .field("record", &self.record)
            .field("kind", &self.kind)
            .finish_non_exhaustive()
    }
}

/// A deterministic merge report, not a publishable snapshot until all conflicts are absent.
#[derive(Clone, PartialEq, Eq)]
pub struct MergeOutcome {
    accepted: Vec<Profile>,
    conflicts: Vec<Conflict>,
    bookmarks: BTreeMap<String, Vec<String>>,
    workspace: Option<(Vec<Script>, Vec<Network>, Settings)>,
    layouts: Option<BTreeMap<String, Layout>>,
    layout_conflicts: Vec<LayoutConflict>,
}

impl fmt::Debug for MergeOutcome {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("MergeOutcome")
            .field("accepted_count", &self.accepted.len())
            .field("conflict_count", &self.conflicts.len())
            .finish()
    }
}

impl MergeOutcome {
    /// Nonconflicting surviving records in ID order. Deleted records are absent.
    /// This is intentionally not a full snapshot if conflicts exist.
    pub fn accepted(&self) -> &[Profile] {
        &self.accepted
    }

    /// Explicit conflicts: hosts, then scripts, networks and layouts, each in ID order.
    pub fn conflicts(&self) -> &[Conflict] {
        &self.conflicts
    }

    /// Conflicting layouts, keyed separately from profile identities.
    pub fn layout_conflicts(&self) -> &[LayoutConflict] {
        &self.layout_conflicts
    }

    /// Produce a validated snapshot only if there are no unresolved conflicts.
    ///
    /// Independently added records may exceed the combined snapshot bounds; those merges
    /// return `LimitExceeded` here. To resolve conflicts explicitly, combine chosen versions
    /// with `accepted()` and call `Snapshot::new` yourself; no default winner is provided.
    pub fn into_snapshot(self) -> Result<Snapshot, Error> {
        if !self.conflicts.is_empty() {
            return Err(Error::UnresolvedConflicts);
        }
        let snapshot = if let Some((scripts, networks, settings)) = self.workspace {
            Snapshot::with_workspace(self.accepted, self.bookmarks, scripts, networks, settings)
        } else {
            Snapshot::with_bookmarks(self.accepted, self.bookmarks)
        }?;
        if let Some(layouts) = self.layouts {
            snapshot.with_layouts(layouts)
        } else {
            Ok(snapshot)
        }
    }
}

/// Merge three full snapshots at record granularity, including deletions.
///
/// If local equals remote, choose that value (including absence). Otherwise if one side
/// equals the ancestor, choose the other side. All remaining cases are explicit conflicts.
/// No clocks, side preferences, or field-level merges are used for records. Cosmetic settings
/// never conflict: they merge per field and the local value wins a tie, so the last device to
/// publish decides. Input order is irrelevant;
/// the accepted records and conflicts are sorted by stable ID. The report may contain up
/// to twice `MAX_PROFILES` surviving records, bounded by its inputs; final snapshot limits
/// are enforced by `MergeOutcome::into_snapshot`.
pub fn merge(
    ancestor: &Snapshot,
    local: &Snapshot,
    remote: &Snapshot,
) -> Result<MergeOutcome, Error> {
    fn index(snapshot: &Snapshot) -> BTreeMap<&str, &Profile> {
        snapshot
            .profiles
            .iter()
            .map(|p| (p.id.as_str(), p))
            .collect()
    }
    let base = index(ancestor);
    let ours = index(local);
    let theirs = index(remote);
    let ids: BTreeSet<_> = base
        .keys()
        .chain(ours.keys())
        .chain(theirs.keys())
        .copied()
        .collect();
    let mut bookmarks = BTreeMap::new();
    let mut accepted = Vec::new();
    let mut conflicts = Vec::new();
    for id in ids {
        let b = base.get(id).copied();
        let l = ours.get(id).copied();
        let r = theirs.get(id).copied();
        let bp = ancestor
            .bookmarks
            .get(id)
            .map(Vec::as_slice)
            .unwrap_or_default();
        let lp = local
            .bookmarks
            .get(id)
            .map(Vec::as_slice)
            .unwrap_or_default();
        let rp = remote
            .bookmarks
            .get(id)
            .map(Vec::as_slice)
            .unwrap_or_default();
        let incompatible = l.map(endpoint) != r.map(endpoint)
            && ((lp != bp && b.map(endpoint) != r.map(endpoint))
                || (rp != bp && b.map(endpoint) != l.map(endpoint)));
        if incompatible {
            let mut conflict = Conflict::new(RecordKind::Host, id, |p| &p.name, [b, l, r]);
            conflict.kind = ConflictKind::BookmarkDestination;
            for (change, paths) in [
                (&mut conflict.local_change, lp),
                (&mut conflict.remote_change, rp),
            ] {
                if *change == Change::Unchanged && paths != bp {
                    *change = Change::Modified;
                }
            }
            conflicts.push(conflict.with_versions(b, l, r));
            continue;
        }
        let selected = if l == r {
            l
        } else if l == b {
            r
        } else if r == b {
            l
        } else {
            conflicts.push(
                Conflict::new(RecordKind::Host, id, |p| &p.name, [b, l, r]).with_versions(b, l, r),
            );
            continue;
        };
        if let Some(profile) = selected {
            // Paths are scoped to the complete SSH destination. If both sides
            // retargeted the same ID, their new paths have an empty ancestor.
            let target = Some(endpoint(profile));
            let bp = if b.map(endpoint) == target { bp } else { &[] };
            let lp = if l.map(endpoint) == target { lp } else { &[] };
            let rp = if r.map(endpoint) == target { rp } else { &[] };
            let paths: BTreeSet<_> = bp.iter().chain(lp.iter()).chain(rp.iter()).collect();
            let merged_paths = paths
                .into_iter()
                .filter(|p| {
                    let b = bp.contains(p);
                    let l = lp.contains(p);
                    let r = rp.contains(p);
                    if l == r {
                        l
                    } else if l == b {
                        r
                    } else {
                        l
                    }
                })
                .cloned()
                .collect::<Vec<_>>();
            if !merged_paths.is_empty() {
                bookmarks.insert(id.to_owned(), merged_paths);
            }
            accepted.push(profile.clone());
        }
    }
    // The local value wins a tie: publishing it makes this device the last writer.
    fn prefer<T: PartialEq + Copy>(b: T, l: T, r: T) -> T {
        if l == b { r } else { l }
    }
    fn records<T: PartialEq + Clone>(
        kind: RecordKind,
        [b, l, r]: [&[T]; 3],
        id: fn(&T) -> &str,
        label: fn(&T) -> &str,
        conflicts: &mut Vec<Conflict>,
    ) -> Vec<T> {
        let [b, l, r] = [b, l, r].map(|rows| {
            rows.iter()
                .map(|v| (id(v), v))
                .collect::<BTreeMap<&str, &T>>()
        });
        let ids: BTreeSet<_> = b.keys().chain(l.keys()).chain(r.keys()).copied().collect();
        let mut out = Vec::new();
        for id in ids {
            let [b, l, r] = [&b, &l, &r].map(|rows| rows.get(id).copied());
            let selected = if l == r || r == b {
                l
            } else if l == b {
                r
            } else {
                conflicts.push(Conflict::new(kind, id, label, [b, l, r]));
                continue;
            };
            out.extend(selected.cloned());
        }
        out
    }
    let mut workspace = if local.has_workspace_data() || remote.has_workspace_data() {
        let defaults = Settings::default();
        let local = if local.has_workspace_data() {
            local
        } else {
            ancestor
        };
        let remote = if remote.has_workspace_data() {
            remote
        } else {
            ancestor
        };
        let b = ancestor.settings.as_ref().unwrap_or(&defaults);
        let l = local.settings.as_ref().unwrap_or(&defaults);
        let r = remote.settings.as_ref().unwrap_or(&defaults);
        let settings = Settings {
            rail_pinned: prefer(b.rail_pinned, l.rail_pinned, r.rail_pinned),
            sidebar_open: prefer(b.sidebar_open, l.sidebar_open, r.sidebar_open),
            split_stacked: prefer(b.split_stacked, l.split_stacked, r.split_stacked),
            sidebar_width: prefer(b.sidebar_width, l.sidebar_width, r.sidebar_width),
        };
        let scripts = records(
            RecordKind::Script,
            [&ancestor.scripts, &local.scripts, &remote.scripts],
            |v| &v.id,
            |v| &v.name,
            &mut conflicts,
        );
        let networks = records(
            RecordKind::Network,
            [&ancestor.networks, &local.networks, &remote.networks],
            |v| &v.id,
            |v| &v.spec.name,
            &mut conflicts,
        );
        Some((scripts, networks, settings))
    } else {
        None
    };
    if let Some((scripts, _, _)) = &mut workspace {
        scripts.retain(|script| {
            if accepted.iter().any(|p| {
                p.id == script.host_id
                    && p.address == script.address
                    && p.port == script.port
                    && p.username == script.username
            }) {
                return true;
            }
            if !ancestor.scripts.contains(script) {
                let versions = [ancestor, local, remote]
                    .map(|s| s.scripts.iter().find(|other| other.id == script.id));
                conflicts.push(Conflict {
                    kind: ConflictKind::BookmarkDestination,
                    ..Conflict::new(RecordKind::Script, &script.id, |s| &s.name, versions)
                });
            }
            false
        });
    }
    let (layouts, layout_conflicts) = layouts::merge(ancestor, local, remote);
    for c in &layout_conflicts {
        let versions = [&c.ancestor, &c.local, &c.remote].map(Option::as_ref);
        conflicts.push(Conflict {
            kind: ConflictKind::Layout,
            label: c.name.clone(),
            ..Conflict::new(RecordKind::Layout, &c.name, |_| "", versions)
        });
    }
    Ok(MergeOutcome {
        layouts,
        layout_conflicts,
        workspace,
        accepted,
        conflicts,
        bookmarks,
    })
}

fn endpoint(p: &Profile) -> (&str, u16, &str) {
    (&p.address, p.port, &p.username)
}

#[cfg(test)]
mod tests {
    use super::*;

    // Avoid resource contention while the age library calibrates passphrase work.
    static PASSPHRASE_TEST_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

    fn profile(id: &str) -> Profile {
        Profile {
            id: id.into(),
            name: "Test connection".into(),
            address: "example.invalid".into(),
            port: 22,
            username: "tester".into(),
            folder: "test-folder".into(),
            tags: vec!["lab".into()],
            pinned: true,
        }
    }

    fn snapshot(profiles: Vec<Profile>) -> Snapshot {
        Snapshot::new(profiles).unwrap()
    }

    fn passphrase() -> Passphrase {
        "test-only long example passphrase".to_owned().into()
    }

    fn folders(paths: &[&str]) -> Snapshot {
        Snapshot::with_bookmarks(
            vec![profile("a")],
            BTreeMap::from([("a".into(), paths.iter().map(|p| p.to_string()).collect())]),
        )
        .unwrap()
    }
    #[test]
    fn folder_paths_merge_additions_deletions_and_endpoint_conflicts() {
        let base = folders(&["/old", "/keep"]);
        let local = folders(&["/keep", "/local"]);
        let remote = folders(&["/old", "/remote"]);
        let merged = merge(&base, &local, &remote)
            .unwrap()
            .into_snapshot()
            .unwrap();
        assert_eq!(merged, folders(&["/local", "/remote"]));
        let mut changed = profile("a");
        changed.address = "other.invalid".into();
        let endpoint = Snapshot::new(vec![changed]).unwrap();
        assert!(
            merge(&base, &local, &endpoint)
                .unwrap()
                .into_snapshot()
                .is_err()
        );
        assert!(
            merge(&base, &local, &snapshot(vec![]))
                .unwrap()
                .into_snapshot()
                .is_err()
        );
        assert_eq!(
            folders(&["/z", "/a"]).to_json().unwrap(),
            folders(&["/a", "/z"]).to_json().unwrap()
        );
    }
    #[test]
    fn paired_legacy_devices_union_local_paths_after_upgrade() {
        let base = snapshot(vec![profile("a")]);
        let a = folders(&["/device-a"]);
        let b = folders(&["/device-b"]);
        let published = merge(&base, &a, &base).unwrap().into_snapshot().unwrap();
        assert_eq!(
            merge(&base, &b, &published)
                .unwrap()
                .into_snapshot()
                .unwrap(),
            folders(&["/device-a", "/device-b"])
        );
    }

    #[test]
    fn legacy_upgrade_preserves_paths_and_strict_v2_limits() {
        let legacy_json =
            String::from_utf8(snapshot(vec![profile("a")]).to_json().unwrap()).unwrap();
        let legacy_json = legacy_json
            .replace("\"version\":2", "\"version\":1")
            .replace(",\"bookmarks\":{}", "");
        let legacy = Snapshot::from_json(legacy_json.as_bytes()).unwrap();
        assert!(legacy.is_legacy());
        assert_eq!(
            merge(&legacy, &folders(&["/private"]), &legacy)
                .unwrap()
                .into_snapshot()
                .unwrap(),
            folders(&["/private"])
        );
        assert!(Snapshot::from_json(br#"{"version":2,"profiles":[]}"#).is_err());
        assert!(Snapshot::from_json(br#"{"version":1,"profiles":[],"bookmarks":null}"#).is_err());
        let repeated = legacy_json.replace(
            "\"version\":1",
            r#""version":2,"bookmarks":{"a":["/one"],"a":[]}"#,
        );
        assert!(Snapshot::from_json(repeated.as_bytes()).is_err());
        assert_eq!(folders(&[" "]).bookmarks()["a"], [" "]);
        assert!(
            Snapshot::with_bookmarks(
                vec![profile("a")],
                BTreeMap::from([("a".into(), vec!["x".into(); 65])])
            )
            .is_err()
        );
        assert!(
            Snapshot::with_bookmarks(vec![], BTreeMap::from([("a".into(), vec!["x".into()])]))
                .is_err()
        );
        assert!(
            Snapshot::with_bookmarks(
                vec![profile("a")],
                BTreeMap::from([("a".into(), vec!["x\n".into()])])
            )
            .is_err()
        );
    }

    #[test]
    fn canonical_json_roundtrip_and_stable_ids() {
        let a = profile("a");
        let z = profile("z");
        let s = snapshot(vec![z.clone(), a.clone()]);
        assert_eq!(s.profiles()[0].id, "a");
        assert_eq!(s.version(), SNAPSHOT_VERSION);
        assert_eq!(Snapshot::from_json(&s.to_json().unwrap()).unwrap(), s);
        assert_eq!(
            s.to_json().unwrap(),
            snapshot(vec![a, z]).to_json().unwrap()
        );
        let mut renamed = profile("a");
        renamed.name = "Renamed".into();
        assert_eq!(renamed.id, s.profiles()[0].id);
    }

    #[test]
    fn strict_json_schema() {
        assert_eq!(
            Snapshot::from_json(br#"{"version":9,"profiles":[]}"#),
            Err(Error::UnsupportedVersion)
        );
        for json in [
            br#"{"version":1,"profiles":[],"extra":0}"#.as_slice(),
            br#"{"version":1,"version":1,"profiles":[]}"#,
            br#"{"profiles":[]}"#,
            br#"{"version":1,"profiles":[]} trailing"#,
            br#"{"version":1,"profiles":[{"id":"a","name":"A","address":"h","port":22,"username":"u","private_key":"forbidden"}]}"#,
        ] {
            assert_eq!(Snapshot::from_json(json), Err(Error::InvalidJson));
        }
        let minimal = br#"{"version":1,"profiles":[{"id":"a","name":"A","address":"::1","port":22,"username":"u","folder":"","tags":[],"pinned":false}]}"#;
        assert!(
            Snapshot::from_json(minimal).unwrap().profiles()[0]
                .folder
                .is_empty()
        );
        assert_eq!(
            Snapshot::from_json(&vec![b' '; MAX_JSON_BYTES + 1]),
            Err(Error::LimitExceeded)
        );
    }

    #[test]
    fn field_and_record_validation() {
        assert_eq!(
            Snapshot::new(vec![profile("a"), profile("a")]),
            Err(Error::DuplicateId)
        );
        assert_eq!(
            Snapshot::new(vec![profile("a"); MAX_PROFILES + 1]),
            Err(Error::LimitExceeded)
        );
        for id in ["", "with space", "line\nbreak", "nonascii-λ", "slash/id"] {
            assert!(profile(id).validate().is_err());
        }
        let mut p = profile("valid_ID-123.4");
        p.validate().unwrap();
        p.port = 0;
        assert_eq!(p.validate(), Err(Error::InvalidField("port")));
        p.port = 22;
        p.address = "host name".into();
        assert_eq!(p.validate(), Err(Error::InvalidField("address")));
        p.address = "::1".into();
        p.username = "\u{85}".into();
        assert_eq!(p.validate(), Err(Error::InvalidField("username")));
        p.username = "user".into();
        p.folder = "key\nHost injected".into();
        assert_eq!(p.validate(), Err(Error::InvalidField("folder")));
        p.folder.clear();
        p.name = "x".repeat(MAX_NAME_BYTES + 1);
        assert_eq!(p.validate(), Err(Error::LimitExceeded));
    }

    #[test]
    fn serialized_size_is_bounded_even_with_valid_individual_fields() {
        let profiles = (0..MAX_PROFILES)
            .map(|i| {
                let mut p = profile(&format!("id-{i}"));
                p.folder = "x".repeat(MAX_FOLDER_BYTES);
                p
            })
            .collect();
        assert_eq!(Snapshot::new(profiles), Err(Error::LimitExceeded));
    }

    #[test]
    fn independent_changes_identical_changes_and_record_conflicts() {
        let a = profile("a");
        let b = profile("b");
        let base = snapshot(vec![a.clone(), b.clone()]);
        let mut changed_a = a.clone();
        changed_a.name = "Renamed locally".into();
        let mut changed_b = b;
        changed_b.port = 2222;
        let local = snapshot(vec![changed_a.clone(), profile("b")]);
        let remote = snapshot(vec![a.clone(), changed_b.clone()]);
        let outcome = merge(&base, &local, &remote).unwrap();
        assert!(outcome.conflicts().is_empty());
        assert_eq!(
            outcome.into_snapshot().unwrap(),
            snapshot(vec![changed_a.clone(), changed_b])
        );
        assert_eq!(
            merge(&base, &local, &local)
                .unwrap()
                .into_snapshot()
                .unwrap(),
            local
        );

        // Different fields of the same record still require explicit resolution.
        let mut other_a = a;
        other_a.port = 2200;
        let remote = snapshot(vec![other_a.clone(), profile("b")]);
        let outcome = merge(&base, &local, &remote).unwrap();
        assert_eq!(outcome.conflicts().len(), 1);
        let conflict = &outcome.conflicts()[0];
        assert_eq!(conflict.kind, ConflictKind::ModifyModify);
        assert_eq!(conflict.ancestor.as_ref(), Some(&profile("a")));
        assert_eq!(conflict.local.as_ref(), Some(&changed_a));
        assert_eq!(conflict.remote.as_ref(), Some(&other_a));
        assert_eq!(outcome.accepted(), &[profile("b")]);
        assert_eq!(outcome.into_snapshot(), Err(Error::UnresolvedConflicts));
    }

    #[test]
    fn deletions_are_symmetric_and_do_not_resurrect_records() {
        let full = snapshot(vec![profile("a")]);
        let empty = snapshot(vec![]);
        for (local, remote) in [(&empty, &full), (&full, &empty), (&empty, &empty)] {
            assert_eq!(
                merge(&full, local, remote)
                    .unwrap()
                    .into_snapshot()
                    .unwrap(),
                empty
            );
        }
        let mut edited = profile("a");
        edited.port = 2222;
        let changed = snapshot(vec![edited]);
        for (local, remote) in [(&empty, &changed), (&changed, &empty)] {
            let result = merge(&full, local, remote).unwrap();
            assert_eq!(result.conflicts()[0].kind, ConflictKind::DeleteModify);
            assert!(result.conflicts()[0].ancestor.is_some());
            assert_eq!(result.conflicts()[0].local.is_none(), local == &empty);
            assert_eq!(result.into_snapshot(), Err(Error::UnresolvedConflicts));
        }
    }

    #[test]
    fn additions_and_conflicts_are_deterministic() {
        let empty = snapshot(vec![]);
        let a = profile("a");
        let mut differing_a = a.clone();
        differing_a.port = 2222;
        let local = snapshot(vec![profile("z"), a.clone()]);
        let remote = snapshot(vec![differing_a, profile("b")]);
        let result = merge(&empty, &local, &remote).unwrap();
        assert_eq!(result, merge(&empty, &local, &remote).unwrap());
        assert_eq!(result.conflicts()[0].kind, ConflictKind::AddAdd);
        assert!(result.conflicts()[0].ancestor.is_none());
        assert_eq!(
            result
                .accepted()
                .iter()
                .map(|p| p.id.as_str())
                .collect::<Vec<_>>(),
            vec!["b", "z"]
        );
        let same = snapshot(vec![a]);
        assert_eq!(
            merge(&empty, &same, &same)
                .unwrap()
                .into_snapshot()
                .unwrap(),
            same
        );
        assert_eq!(
            merge(&empty, &empty, &local)
                .unwrap()
                .into_snapshot()
                .unwrap(),
            local
        );
    }

    #[test]
    fn merged_union_must_still_fit_snapshot_limits() {
        let base = snapshot(vec![]);
        let local = snapshot(
            (0..MAX_PROFILES)
                .map(|i| profile(&format!("local-{i}")))
                .collect(),
        );
        let remote = snapshot(vec![profile("remote")]);
        let result = merge(&base, &local, &remote).unwrap();
        assert!(result.conflicts().is_empty());
        assert_eq!(result.into_snapshot(), Err(Error::LimitExceeded));
    }

    #[test]
    fn debug_and_errors_redact_values() {
        let p = profile("sensitive-id");
        let s = snapshot(vec![p.clone()]);
        let mut changed = p.clone();
        changed.port = 2222;
        let result = merge(&snapshot(vec![]), &s, &snapshot(vec![changed])).unwrap();
        let debug = format!("{p:?} {s:?} {result:?} {:?}", result.conflicts());
        for sensitive in [&p.id, &p.name, &p.address, &p.username, &p.folder] {
            assert!(!debug.contains(sensitive));
        }
        let error = Snapshot::from_json(br#"private secret malformed input"#).unwrap_err();
        assert!(!format!("{error:?} {error}").contains("secret"));
    }

    #[test]
    fn decrypts_legacy_age_0_11_fixture() {
        let _guard = PASSPHRASE_TEST_LOCK.lock().unwrap();
        // Generated by the official age 0.11.5 library from an empty synthetic
        // snapshot. The fixture passphrase is public test data, never a user key.
        let ciphertext = include_bytes!("../tests/fixtures/age-0.11-passphrase.age");
        assert_eq!(
            decrypt(
                ciphertext,
                "synthetic-legacy-fixture-only".to_owned().into()
            )
            .unwrap(),
            Snapshot::from_json(br#"{"version":1,"profiles":[]}"#).unwrap()
        );
    }

    #[test]
    fn age_roundtrip_wrong_passphrase_and_tampering() {
        let _guard = PASSPHRASE_TEST_LOCK.lock().unwrap();
        let original = Snapshot::with_workspace(
            vec![profile("a")],
            BTreeMap::new(),
            vec![],
            vec![],
            Settings::default(),
        )
        .unwrap();
        let ciphertext = encrypt(&original, passphrase()).unwrap();
        assert!(ciphertext.starts_with(b"age-encryption.org/v1\n"));
        assert_eq!(decrypt(&ciphertext, passphrase()).unwrap(), original);
        assert_eq!(
            decrypt(&ciphertext, "incorrect test passphrase".to_owned().into()),
            Err(Error::Decryption)
        );
        assert_eq!(
            decrypt(&ciphertext[..ciphertext.len() - 1], passphrase()),
            Err(Error::Decryption)
        );
        let mut tampered = ciphertext;
        let last = tampered.len() - 1;
        tampered[last] ^= 1;
        assert_eq!(decrypt(&tampered, passphrase()), Err(Error::Decryption));
    }

    #[test]
    fn invalid_crypto_inputs_fail_early() {
        let empty = snapshot(vec![]);
        assert_eq!(
            encrypt(&empty, String::new().into()),
            Err(Error::InvalidPassphrase)
        );
        assert_eq!(
            decrypt(b"not an age file", passphrase()),
            Err(Error::Decryption)
        );
        assert_eq!(
            decrypt(&vec![0; MAX_CIPHERTEXT_BYTES + 1], passphrase()),
            Err(Error::LimitExceeded)
        );
        assert_eq!(
            encrypt(&empty, "x".repeat(MAX_PASSPHRASE_BYTES + 1).into()),
            Err(Error::InvalidPassphrase)
        );
    }

    #[test]
    fn decrypt_valid_age_with_invalid_snapshot_is_rejected() {
        let _guard = PASSPHRASE_TEST_LOCK.lock().unwrap();
        // Use the upstream age writer to exercise post-decryption validation independently.
        let mut ciphertext = Vec::new();
        let mut writer = age::Encryptor::with_user_passphrase(passphrase())
            .wrap_output(&mut ciphertext)
            .unwrap();
        writer.write_all(br#"{"version":9,"profiles":[]}"#).unwrap();
        writer.finish().unwrap();
        assert_eq!(
            decrypt(&ciphertext, passphrase()),
            Err(Error::UnsupportedVersion)
        );
    }
}

#[cfg(test)]
mod workspace_tests {
    use super::*;
    fn snapshot(scripts: Vec<Script>, settings: Settings) -> Snapshot {
        Snapshot::with_workspace(
            vec![Profile {
                id: "host".into(),
                name: "Synthetic".into(),
                address: "test.invalid".into(),
                port: 22,
                username: "tester".into(),
                folder: String::new(),
                tags: vec![],
                pinned: false,
            }],
            BTreeMap::new(),
            scripts,
            vec![],
            settings,
        )
        .unwrap()
    }
    fn script(id: &str) -> Script {
        Script {
            id: id.into(),
            host_id: "host".into(),
            address: "test.invalid".into(),
            port: 22,
            username: "tester".into(),
            name: id.into(),
            command: "printf synthetic".into(),
            directory: String::new(),
        }
    }
    #[test]
    fn independent_records_settings_and_deletion_conflicts() {
        let base = snapshot(vec![script("a")], Settings::default());
        let l = Settings {
            rail_pinned: true,
            ..Settings::default()
        };
        let r = Settings {
            sidebar_width: 350,
            ..Settings::default()
        };
        let local = snapshot(vec![script("a"), script("b")], l);
        let remote = snapshot(vec![script("a"), script("c")], r);
        let merged = merge(&base, &local, &remote)
            .unwrap()
            .into_snapshot()
            .unwrap();
        assert_eq!(merged.scripts().len(), 3);
        assert!(merged.settings().unwrap().rail_pinned);
        assert_eq!(merged.settings().unwrap().sidebar_width, 350);
        assert_eq!(
            Snapshot::from_json(&merged.to_json().unwrap()).unwrap(),
            merged
        );
        let deleted = snapshot(vec![], Settings::default());
        let mut changed = script("a");
        changed.command = "true".into();
        let edited = snapshot(vec![changed], Settings::default());
        assert!(
            merge(&base, &deleted, &edited)
                .unwrap()
                .into_snapshot()
                .is_err()
        );
        assert!(
            merge(&base, &edited, &deleted)
                .unwrap()
                .into_snapshot()
                .is_err()
        );
    }
    #[test]
    fn cosmetic_settings_never_conflict_and_converge_on_the_last_publisher() {
        let width = |sidebar_width| Settings {
            sidebar_width,
            ..Settings::default()
        };
        // base, local, remote, expected
        for (b, l, r, expected) in [
            (290, 290, 290, 290),
            (290, 300, 290, 300),
            (290, 290, 350, 350),
            (290, 300, 350, 300),
            (290, 350, 350, 350),
        ] {
            let [base, local, remote] = [b, l, r].map(|w| snapshot(vec![], width(w)));
            let published = merge(&base, &local, &remote)
                .unwrap()
                .into_snapshot()
                .unwrap();
            assert_eq!(published.settings().unwrap().sidebar_width, expected);
            // The other device last synced `remote` and has no newer edit.
            let other = merge(&remote, &remote, &published)
                .unwrap()
                .into_snapshot()
                .unwrap();
            assert_eq!(other, published);
        }
    }
    #[test]
    fn conflicts_identify_every_record_and_side() {
        let base = snapshot(vec![script("a"), script("b")], Settings::default());
        let edit = |ids: &[(&str, &str)]| {
            let rows = ids.iter().map(|(id, command)| Script {
                command: (*command).into(),
                name: format!("{id} {command}"),
                ..script(id)
            });
            snapshot(rows.collect(), Settings::default())
        };
        let outcome = merge(&base, &edit(&[("a", "one"), ("b", "two")]), &{
            edit(&[("a", "three")])
        })
        .unwrap();
        let found: Vec<_> = outcome
            .conflicts()
            .iter()
            .map(|c| {
                (
                    c.record,
                    c.id.as_str(),
                    c.label.as_str(),
                    c.kind,
                    c.local_change,
                    c.remote_change,
                )
            })
            .collect();
        assert_eq!(
            found,
            [
                (
                    RecordKind::Script,
                    "a",
                    "a one",
                    ConflictKind::ModifyModify,
                    Change::Modified,
                    Change::Modified
                ),
                (
                    RecordKind::Script,
                    "b",
                    "b two",
                    ConflictKind::DeleteModify,
                    Change::Modified,
                    Change::Deleted
                ),
            ]
        );
        assert!(!format!("{:?}", outcome.conflicts()).contains("a one"));
    }
    #[test]
    fn destination_deletion_conflicts_only_with_independent_script_edits() {
        let base = snapshot(vec![script("a")], Settings::default());
        let deleted =
            Snapshot::with_workspace(vec![], BTreeMap::new(), vec![], vec![], Settings::default())
                .unwrap();
        let result = merge(&base, &base, &deleted)
            .unwrap()
            .into_snapshot()
            .unwrap();
        assert!(result.profiles().is_empty());
        assert!(result.scripts().is_empty());
        let mut changed = script("a");
        changed.command = "printf edited".into();
        let edited = snapshot(vec![changed], Settings::default());
        assert!(
            !merge(&base, &edited, &deleted)
                .unwrap()
                .conflicts()
                .is_empty()
        );
        assert!(
            !merge(&base, &deleted, &edited)
                .unwrap()
                .conflicts()
                .is_empty()
        );
        let mut retargeted = base.profiles().to_vec();
        retargeted[0].address = "other.invalid".into();
        let retargeted = Snapshot::with_workspace(
            retargeted,
            BTreeMap::new(),
            vec![],
            vec![],
            Settings::default(),
        )
        .unwrap();
        assert!(
            merge(&base, &edited, &retargeted)
                .unwrap()
                .into_snapshot()
                .is_err()
        );
    }
    #[test]
    fn legacy_upgrade_and_untrusted_fields() {
        let local = snapshot(vec![script("a")], Settings::default());
        let legacy = Snapshot::with_bookmarks(local.profiles().to_vec(), BTreeMap::new()).unwrap();
        assert_eq!(
            merge(&legacy, &local, &legacy)
                .unwrap()
                .into_snapshot()
                .unwrap(),
            local
        );
        assert_eq!(
            merge(&local, &local, &legacy)
                .unwrap()
                .into_snapshot()
                .unwrap(),
            local
        );
        let json = String::from_utf8(local.to_json().unwrap()).unwrap();
        assert!(
            Snapshot::from_json(
                json.replace("\"sidebarWidth\":290", "\"sidebarWidth\":999")
                    .as_bytes()
            )
            .is_err()
        );
        assert!(
            Snapshot::from_json(
                json.replace("\"command\":", "\"values\":[],\"command\":")
                    .as_bytes()
            )
            .is_err()
        );
        let mut bad = script("a");
        bad.address = "other.invalid".into();
        assert!(
            Snapshot::with_workspace(
                local.profiles().to_vec(),
                BTreeMap::new(),
                vec![bad],
                vec![],
                Settings::default()
            )
            .is_err()
        );
    }

    /// What earlier releases wrote for one VPN and one tunnel, byte for byte.
    const VERSION_THREE: &str = concat!(
        r#"{"scripts":[],"networks":[{"id":"a","spec":{"name":"Work","kind":"openconnect","host":null,"listenPort":0,"target":"","targetPort":0,"gateway":"vpn.invalid/group","protocol":"gp","username":"user@corp.invalid"}},"#,
        r#"{"id":"b","spec":{"name":"Proxy","kind":"dynamic","host":{"id":"host","address":"test.invalid","port":22,"username":"tester"},"listenPort":1080,"target":"","targetPort":0,"gateway":"","protocol":"","username":""}}],"#,
        r#""settings":{"railPinned":false,"sidebarOpen":true,"splitStacked":false,"sidebarWidth":290},"version":3,"#,
        r#""profiles":[{"id":"host","name":"Synthetic","address":"test.invalid","port":22,"username":"tester","folder":"","tags":[],"pinned":false}],"bookmarks":{}}"#
    );
    fn with_networks(s: &Snapshot, networks: Vec<Network>) -> Result<Snapshot, Error> {
        Snapshot::with_workspace(
            s.profiles().to_vec(),
            s.bookmarks().clone(),
            s.scripts().to_vec(),
            networks,
            s.settings().unwrap().clone(),
        )
    }
    fn openvpn(id: &str) -> Network {
        serde_json::from_value(serde_json::json!({"id": id, "spec": {
            "name": format!("OpenVPN {id}"), "kind": "openvpn", "username": "CORP\\user",
            "openvpn": {
                "remotes": [{"host": "vpn.invalid", "port": 1194, "proto": "udp"}],
                "needs": ["ca"], "password": true, "routing": "vpn-only",
                "options": {"remote-cert-tls": "server"}
            }
        }}))
        .unwrap()
    }

    #[test]
    fn version_five_is_written_only_for_records_older_releases_refuse() {
        let old = Snapshot::from_json(VERSION_THREE.as_bytes()).unwrap();
        assert_eq!(old.version(), 3);
        assert_eq!(old.to_json().unwrap(), VERSION_THREE.as_bytes());
        assert_eq!(
            old.clone().with_layouts(BTreeMap::new()).unwrap().version(),
            4
        );

        let changes: [fn(&mut NetworkSpec); 6] = [
            |s| s.group = "Staff".into(),
            |s| s.os = "win".into(),
            |s| s.needs = vec!["cert".into(), "key".into()],
            |s| s.username = "CORP\\user".into(),
            |s| s.username = "first last".into(),
            |s| s.username = "j\u{f6}rg".into(),
        ];
        for change in changes {
            let mut networks = old.networks().to_vec();
            change(&mut networks[0].spec);
            let new = with_networks(&old, networks).unwrap();
            assert_eq!(new.version(), 5);
            // Undoing the change makes the snapshot readable for older releases again.
            assert_eq!(
                with_networks(&new, old.networks().to_vec())
                    .unwrap()
                    .to_json()
                    .unwrap(),
                VERSION_THREE.as_bytes()
            );
        }
        let mut networks = old.networks().to_vec();
        networks.push(openvpn("c"));
        let plain = with_networks(&old, networks).unwrap();
        let layouts = plain.clone().with_layouts(BTreeMap::new()).unwrap();
        assert_ne!(plain, layouts);
        for snapshot in [plain, layouts] {
            assert_eq!(snapshot.version(), 5);
            let json = snapshot.to_json().unwrap();
            let read = Snapshot::from_json(&json).unwrap();
            assert_eq!(read, snapshot);
            assert_eq!(read.to_json().unwrap(), json);
            // The number has to match the content.
            let json = String::from_utf8(json).unwrap();
            for version in ["\"version\":3", "\"version\":4"] {
                let relabelled = json.replace("\"version\":5", version);
                assert_eq!(
                    Snapshot::from_json(relabelled.as_bytes()),
                    Err(Error::InvalidJson)
                );
            }
        }
        // Version five may carry nothing new.
        let relabelled = VERSION_THREE.replace("\"version\":3", "\"version\":5");
        assert_eq!(Snapshot::from_json(relabelled.as_bytes()).unwrap(), old);
        assert_eq!(
            Snapshot::from_json(br#"{"version":5,"profiles":[],"bookmarks":{}}"#),
            Err(Error::InvalidJson)
        );
    }

    #[test]
    fn unknown_later_versions_are_not_called_damaged() {
        for json in [
            r#"{"version":6,"profiles":[],"future":1}"#.to_owned(),
            VERSION_THREE
                .replace("\"version\":3", "\"version\":6")
                .replace("openconnect", "wireguard"),
        ] {
            assert_eq!(
                Snapshot::from_json(json.as_bytes()),
                Err(Error::UnsupportedVersion)
            );
        }
        let unknown = VERSION_THREE.replace("openconnect", "wireguard");
        assert_eq!(
            Snapshot::from_json(unknown.as_bytes()),
            Err(Error::InvalidJson)
        );
    }

    #[test]
    fn vpn_records_are_strict_and_merge_whole() {
        let old = Snapshot::from_json(VERSION_THREE.as_bytes()).unwrap();
        let refused = |index: usize, change: &dyn Fn(&mut NetworkSpec)| {
            let mut networks = old.networks().to_vec();
            networks.push(openvpn("c"));
            with_networks(&old, networks.clone()).unwrap();
            change(&mut networks[index].spec);
            assert!(with_networks(&old, networks).is_err());
        };
        for user in ["-x", " user", "user ", "a\nb", "a\0b", &"x".repeat(257)] {
            for index in [0, 2] {
                refused(index, &|s| s.username = user.into());
            }
        }
        for group in ["-x", " g", "a\tb", &"x".repeat(129)] {
            refused(0, &|s| s.group = group.into());
        }
        refused(0, &|s| s.os = "plan9".into());
        for needs in [
            &["cert"][..],
            &["key", "cert"],
            &["ca"],
            &["cert", "key", "pkcs12"],
        ] {
            refused(0, &|s| {
                s.needs = needs.iter().map(|n| (*n).into()).collect()
            });
        }
        refused(0, &|s| s.openvpn = openvpn("c").spec.openvpn);
        // Tunnels and OpenVPN have none of the OpenConnect fields.
        for index in [1, 2] {
            refused(index, &|s| s.group = "g".into());
            refused(index, &|s| s.os = "win".into());
            refused(index, &|s| s.needs = vec!["pkcs12".into()]);
            refused(index, &|s| s.gateway = "vpn.invalid".into());
            refused(index, &|s| s.protocol = "gp".into());
        }
        refused(1, &|s| s.openvpn = openvpn("c").spec.openvpn);
        refused(2, &|s| s.openvpn = None);
        refused(2, &|s| s.listen_port = 1);
        refused(2, &|s| s.openvpn.as_mut().unwrap().options.clear());

        // A device with a version three ancestor gains the new record.
        let mut networks = old.networks().to_vec();
        networks.push(openvpn("c"));
        let new = with_networks(&old, networks.clone()).unwrap();
        for (local, remote) in [(&old, &new), (&new, &old)] {
            let merged = merge(&old, local, remote).unwrap().into_snapshot().unwrap();
            assert_eq!(merged, new);
        }
        // Two different edits are a conflict, never a mix of both.
        let edit = |change: fn(&mut OpenVpnSpec)| {
            let mut networks = networks.clone();
            change(networks[2].spec.openvpn.as_mut().unwrap());
            with_networks(&old, networks).unwrap()
        };
        let routed = edit(|o| o.routing = openvpn::Routing::All);
        let unchecked = edit(|o| {
            o.options.clear();
            o.unchecked = true;
        });
        let outcome = merge(&new, &routed, &unchecked).unwrap();
        assert_eq!(outcome.conflicts().len(), 1);
        assert_eq!(outcome.conflicts()[0].record, RecordKind::Network);
        assert_eq!(outcome.into_snapshot(), Err(Error::UnresolvedConflicts));
    }
}

impl fmt::Debug for Network {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Network { <redacted> }")
    }
}

impl fmt::Debug for NetworkSpec {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("NetworkSpec { <redacted> }")
    }
}

impl fmt::Debug for Endpoint {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Endpoint { <redacted> }")
    }
}
