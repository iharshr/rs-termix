//! Every value that may reach a Docker command line. Each type can only be
//! built by its check, and no error repeats what was refused.
use super::logline;
use super::{
    backup::{parts as archive_parts, volume_prefix},
    compose::{file_ok, path_ok},
    engine::{valid_container, valid_image},
    valid_reference,
    volume::valid as valid_volume,
};
use anyhow::{Context, Result, bail, ensure};
use serde::Serialize;
use std::net::{Ipv4Addr, Ipv6Addr};

/// With `ssh://` the Docker CLI would start its own ssh.
pub(crate) const SSH_ENDPOINT: &str = "This context uses SSH. Select the saved host instead.";
pub(crate) const BAD_ENDPOINT: &str = "This engine address is not supported.";

const PATH_LIMIT: usize = 4096;

mod sealed {
    pub trait Sealed {
        fn text(&self) -> &str;
    }
}
pub(super) use sealed::Sealed;

/// A value that passed its check. Implemented only here.
pub(crate) trait Checked: Sealed + Send + Sync {}

macro_rules! checked {
    ($($(#[$doc:meta])* $name:ident),+ $(,)?) => {$(
        $(#[$doc])*
        #[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize)]
        #[serde(transparent)]
        pub(crate) struct $name(String);
        impl $name {
            // Not every type that this makes is read as text.
            #[allow(dead_code)]
            pub fn as_str(&self) -> &str {
                &self.0
            }
        }
        impl Sealed for $name {
            fn text(&self) -> &str {
                &self.0
            }
        }
        impl Checked for $name {}
    )+};
}

checked!(
    ContainerId,
    NetworkId,
    /// `sha256:` and 64 hex digits.
    ImageId,
    ImageRef,
    VolumeName,
    /// For a new container or network.
    NewName,
    ProjectName,
    ServiceName,
    ContextName,
    ExecUser,
    Workdir,
    Program,
    /// RFC 3339 in UTC, made only from a time.
    Since,
    Driver,
    Subnet,
    ComposeFile,
    ComposeDir,
    EngineEndpoint,
    /// 32 hex digits that name a job's helper container and its partial file.
    Token,
    /// The first part of an archive name: an image ID or an encoded volume name.
    ArchivePrefix,
    ArchiveName,
);

fn name_ok(name: &str) -> bool {
    name.len() <= 128
        && name
            .as_bytes()
            .first()
            .is_some_and(u8::is_ascii_alphanumeric)
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"_.-".contains(&b))
}

fn digits(text: &str) -> bool {
    !text.is_empty() && text.bytes().all(|b| b.is_ascii_digit())
}

/// A decimal number without a sign, which `str::parse` would accept.
pub(super) fn number<T: std::str::FromStr>(text: &str) -> Option<T> {
    digits(text).then(|| text.parse().ok()).flatten()
}

impl ContainerId {
    pub fn parse(id: &str) -> Result<Self> {
        valid_container(id)?;
        Ok(Self(id.into()))
    }
}
impl NetworkId {
    pub fn parse(id: &str) -> Result<Self> {
        ensure!(
            valid_container(id).is_ok(),
            "Select a network by its full ID"
        );
        Ok(Self(id.into()))
    }
}
impl ImageId {
    pub fn parse(id: &str) -> Result<Self> {
        ensure!(valid_image(id), "Choose an image by its full SHA-256 ID");
        Ok(Self(id.into()))
    }
    /// Podman's `container inspect` prints the ID without `sha256:`.
    pub fn reported(id: &str) -> Result<Self> {
        if id.starts_with("sha256:") {
            Self::parse(id)
        } else {
            Self::parse(&format!("sha256:{id}"))
        }
    }
}
impl ImageRef {
    pub fn parse(image: &str) -> Result<Self> {
        valid_reference(image)?;
        Ok(Self(image.into()))
    }
}
impl VolumeName {
    pub fn parse(name: &str) -> Result<Self> {
        valid_volume(name)?;
        Ok(Self(name.into()))
    }
}
impl NewName {
    pub fn parse(name: &str) -> Result<Self> {
        ensure!(
            name_ok(name),
            "Use a name of up to 128 letters, digits, dots, dashes and underscores that starts with a letter or digit."
        );
        Ok(Self(name.into()))
    }
}
impl ProjectName {
    pub fn parse(name: &str) -> Result<Self> {
        ensure!(
            name_ok(name) && !name.bytes().any(|b| b.is_ascii_uppercase()),
            "Invalid Compose project name"
        );
        Ok(Self(name.into()))
    }
}
impl ServiceName {
    pub fn parse(name: &str) -> Result<Self> {
        ensure!(name_ok(name), "Invalid Compose service name");
        Ok(Self(name.into()))
    }
}
impl ContextName {
    pub fn parse(name: &str) -> Result<Self> {
        ensure!(name_ok(name), "This Docker context name is not supported.");
        Ok(Self(name.into()))
    }
}

impl ExecUser {
    pub fn parse(user: &str) -> Result<Self> {
        let part = |text: &str| {
            let word = text.len() <= 32
                && text
                    .bytes()
                    .next()
                    .is_some_and(|b| b.is_ascii_alphabetic() || b == b'_')
                && text
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b"_.-".contains(&b));
            word || number::<u32>(text).is_some()
        };
        let valid = match user.split_once(':') {
            Some((user, group)) => part(user) && part(group),
            None => part(user),
        };
        ensure!(
            valid,
            "Enter a user name or ID, optionally with :group or :gid."
        );
        Ok(Self(user.into()))
    }
}

fn absolute(path: &str) -> bool {
    path.starts_with('/') && path.len() <= PATH_LIMIT && !path.chars().any(char::is_control)
}

impl Workdir {
    pub fn parse(path: &str) -> Result<Self> {
        ensure!(
            absolute(path),
            "Enter the working directory as an absolute path."
        );
        Ok(Self(path.into()))
    }
}
impl Program {
    pub fn parse(path: &str) -> Result<Self> {
        let bare = !path.is_empty()
            && path.len() <= 255
            && !path.starts_with('-')
            && path
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"_.-".contains(&b));
        ensure!(
            bare || absolute(path),
            "Enter one program name or absolute path, without arguments."
        );
        Ok(Self(path.into()))
    }
}

impl Driver {
    /// `listed` is what `info` reported for this engine.
    pub fn parse(driver: &str, listed: &[String]) -> Result<Self> {
        ensure!(
            driver
                .as_bytes()
                .first()
                .is_some_and(|b| b.is_ascii_lowercase() || b.is_ascii_digit())
                && driver.len() <= 128
                && driver
                    .bytes()
                    .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b"_.-".contains(&b))
                && listed.iter().any(|known| known == driver),
            "Choose a network driver that this engine lists."
        );
        Ok(Self(driver.into()))
    }
}

impl Subnet {
    /// Host bits are cleared, because Docker refuses a subnet that has any.
    pub fn parse(text: &str) -> Result<Self> {
        const BAD: &str = "Enter the subnet in CIDR form, such as 10.20.0.0/24.";
        let (address, prefix) = text.split_once('/').context(BAD)?;
        let prefix: u32 = number(prefix).context(BAD)?;
        let subnet = if let Ok(v4) = address.parse::<Ipv4Addr>() {
            ensure!(prefix <= 32, BAD);
            let mask = u32::MAX.checked_shl(32 - prefix).unwrap_or(0);
            format!("{}/{prefix}", Ipv4Addr::from(u32::from(v4) & mask))
        } else if let Ok(v6) = address.parse::<Ipv6Addr>() {
            ensure!(prefix <= 128, BAD);
            let mask = u128::MAX.checked_shl(128 - prefix).unwrap_or(0);
            format!("{}/{prefix}", Ipv6Addr::from(u128::from(v6) & mask))
        } else {
            bail!(BAD)
        };
        Ok(Self(subnet))
    }
}

impl ComposeFile {
    pub fn parse(file: &str) -> Result<Self> {
        ensure!(file_ok(file), "Select a trusted Compose YAML file");
        Ok(Self(file.into()))
    }
}
impl ComposeDir {
    pub fn parse(dir: &str) -> Result<Self> {
        ensure!(path_ok(dir), "Select the absolute Compose directory");
        Ok(Self(dir.into()))
    }
}

impl EngineEndpoint {
    pub fn parse(endpoint: &str) -> Result<Self> {
        let scheme = endpoint.split_once("://").map(|(scheme, _)| scheme);
        ensure!(
            !scheme.is_some_and(|s| s.eq_ignore_ascii_case("ssh")),
            SSH_ENDPOINT
        );
        ensure!(endpoint_ok(endpoint), BAD_ENDPOINT);
        Ok(Self(endpoint.into()))
    }
}

/// The first paint script applies the same rules before it uses the address,
/// except for the length limits, the exact form of an IPv6 address and
/// invisible characters outside ASCII. Its answer is checked again here.
///
/// ASCII punctuation that a shell gives a meaning is refused in a path. Letters
/// of any language are not: a user's own socket lies below the home folder.
fn endpoint_ok(endpoint: &str) -> bool {
    if endpoint.len() > PATH_LIMIT {
        return false;
    }
    if let Some(path) = endpoint
        .strip_prefix("unix://")
        .or_else(|| endpoint.strip_prefix("npipe://"))
    {
        return path.starts_with('/')
            && path.len() > 1
            && path.chars().all(|c| {
                if c.is_ascii() {
                    c.is_ascii_alphanumeric() || "._:/@%+~=, -".contains(c)
                } else {
                    // The last one stands for bytes that were not UTF-8.
                    !c.is_control() && !logline::bidi(c) && c != '\u{fffd}'
                }
            })
            && !path.split('/').any(|part| part == "..");
    }
    let Some(address) = endpoint.strip_prefix("tcp://") else {
        return false;
    };
    let Some((host, port)) = address.rsplit_once(':') else {
        return false;
    };
    let host_ok = match host.strip_prefix('[').and_then(|h| h.strip_suffix(']')) {
        Some(v6) => v6.parse::<Ipv6Addr>().is_ok(),
        None => {
            host.len() <= 253
                && host.split('.').all(|label| {
                    !label.is_empty()
                        && label.len() <= 63
                        && !label.starts_with('-')
                        && !label.ends_with('-')
                        && label
                            .bytes()
                            .all(|b| b.is_ascii_alphanumeric() || b"_-".contains(&b))
                })
        }
    };
    host_ok && !port.starts_with('0') && number::<u16>(port).is_some()
}

impl Token {
    pub fn parse(token: &str) -> Result<Self> {
        ensure!(
            token.len() == 32
                && token
                    .bytes()
                    .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b)),
            "Invalid job token"
        );
        Ok(Self(token.into()))
    }
}
impl ArchivePrefix {
    pub fn image(id: &ImageId) -> Self {
        Self(id.0.trim_start_matches("sha256:").into())
    }
    pub fn volume(name: &VolumeName) -> Self {
        Self(volume_prefix(&name.0))
    }
}
impl ArchiveName {
    pub fn parse(file: &str) -> Result<Self> {
        archive_parts(file)?;
        Ok(Self(file.into()))
    }
    /// The SHA-256 that the name promises.
    pub(super) fn digest(&self) -> &str {
        archive_parts(&self.0).map_or("", |(_, digest)| digest)
    }
}

/// A point in time: seconds since 1970 and nanoseconds.
pub(crate) type Moment = (i64, u32);

impl Since {
    /// None outside the years 0000 to 9999.
    pub fn at((seconds, nanos): Moment) -> Option<Self> {
        let days = seconds.div_euclid(86_400);
        let time = seconds.rem_euclid(86_400);
        // Civil date from days, in 400-year eras that start on 1 March.
        let shifted = days.checked_add(719_468)?;
        let era = shifted.div_euclid(146_097);
        let of_era = shifted.rem_euclid(146_097);
        let year_of_era = (of_era - of_era / 1460 + of_era / 36_524 - of_era / 146_096) / 365;
        let of_year = of_era - (365 * year_of_era + year_of_era / 4 - year_of_era / 100);
        let index = (5 * of_year + 2) / 153;
        let day = of_year - (153 * index + 2) / 5 + 1;
        let month = if index < 10 { index + 3 } else { index - 9 };
        let year = year_of_era + era * 400 + i64::from(month <= 2);
        if !(0..=9999).contains(&year) || nanos > 999_999_999 {
            return None;
        }
        Some(Self(format!(
            "{year:04}-{month:02}-{day:02}T{:02}:{:02}:{:02}.{nanos:09}Z",
            time / 3600,
            time / 60 % 60,
            time % 60
        )))
    }
}

/// RFC 3339, and the `2026-12-25 07:11:09 +0100 CET` of the listings.
pub(crate) fn moment(text: &str) -> Option<Moment> {
    if !text.is_ascii() || text.len() > 64 {
        return None;
    }
    let bytes = text.as_bytes();
    let field = |from: usize, len: usize| text.get(from..from + len).and_then(number::<i64>);
    let mark = |at: usize, allowed: &[u8]| bytes.get(at).is_some_and(|b| allowed.contains(b));
    if !(mark(4, b"-") && mark(7, b"-") && mark(10, b"T ") && mark(13, b":") && mark(16, b":")) {
        return None;
    }
    let (year, month, day) = (field(0, 4)?, field(5, 2)?, field(8, 2)?);
    let (hour, minute, second) = (field(11, 2)?, field(14, 2)?, field(17, 2)?);
    if !(1..=12).contains(&month)
        || !(1..=31).contains(&day)
        || hour > 23
        || minute > 59
        || second > 60
    {
        return None;
    }
    let mut rest = text.get(19..)?;
    let mut nanos = 0;
    if let Some(fraction) = rest.strip_prefix('.') {
        let end = fraction
            .find(|c: char| !c.is_ascii_digit())
            .unwrap_or(fraction.len());
        let (value, after) = fraction.split_at(end);
        if value.is_empty() || value.len() > 9 {
            return None;
        }
        nanos = format!("{value:0<9}").parse().ok()?;
        rest = after;
    }
    // A zone name such as `CET` follows the offset in listings.
    let zone = rest.split_whitespace().next()?;
    let offset = if zone == "Z" {
        0
    } else {
        let sign = match zone.as_bytes().first()? {
            b'+' => 1,
            b'-' => -1,
            _ => return None,
        };
        let digits = zone.get(1..)?.replace(':', "");
        if digits.len() != 4 {
            return None;
        }
        let hours: i64 = digits.get(..2).and_then(number)?;
        let minutes: i64 = digits.get(2..).and_then(number)?;
        sign * (hours * 3600 + minutes * 60)
    };
    let shifted = if month <= 2 { year - 1 } else { year };
    let era = shifted.div_euclid(400);
    let of_era = shifted.rem_euclid(400);
    let of_year = (153 * ((month + 9) % 12) + 2) / 5 + day - 1;
    let days = era * 146_097 + of_era * 365 + of_era / 4 - of_era / 100 + of_year - 719_468;
    Some((
        days * 86_400 + hour * 3600 + minute * 60 + second - offset,
        nanos,
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    const HOSTILE: [&str; 18] = [
        "",
        "-v",
        "--privileged",
        "a b",
        "a;id",
        "$(id)",
        "`id`",
        "a'b",
        "a\nb",
        "a\tb",
        "a\0b",
        "a\u{1b}[2J",
        "../x",
        "a/../../b",
        "é",
        "a\u{202e}b",
        "a,b",
        "{{.}}",
    ];

    #[test]
    fn no_name_or_id_accepts_hostile_text() {
        let long = "a".repeat(5000);
        for text in HOSTILE.into_iter().chain([long.as_str()]) {
            for refused in [
                ContainerId::parse(text).is_err(),
                NetworkId::parse(text).is_err(),
                ImageId::parse(text).is_err(),
                ImageId::reported(text).is_err(),
                ImageRef::parse(text).is_err(),
                VolumeName::parse(text).is_err(),
                NewName::parse(text).is_err(),
                ProjectName::parse(text).is_err(),
                ServiceName::parse(text).is_err(),
                ContextName::parse(text).is_err(),
                ExecUser::parse(text).is_err(),
                Workdir::parse(text).is_err(),
                Program::parse(text).is_err(),
                Driver::parse(text, &[text.to_owned()]).is_err(),
                Subnet::parse(text).is_err(),
                ComposeFile::parse(text).is_err(),
                ComposeDir::parse(text).is_err(),
                EngineEndpoint::parse(text).is_err(),
                Token::parse(text).is_err(),
                ArchiveName::parse(text).is_err(),
            ] {
                assert!(refused, "{text:?}");
            }
        }
    }

    #[test]
    fn errors_never_repeat_the_input() {
        let secret = "hunter2 hunter2";
        for error in [
            NewName::parse(secret).unwrap_err(),
            ImageRef::parse(secret).unwrap_err(),
            EngineEndpoint::parse(secret).unwrap_err(),
            EngineEndpoint::parse(&format!("ssh://{secret}")).unwrap_err(),
            Subnet::parse(secret).unwrap_err(),
            ExecUser::parse(secret).unwrap_err(),
        ] {
            assert!(!format!("{error:?}").contains("hunter2"));
        }
    }

    #[test]
    fn ids_and_names_have_exact_limits() {
        let hex = "ab".repeat(32);
        ContainerId::parse(&hex).unwrap();
        NetworkId::parse(&hex).unwrap();
        for id in [&hex[1..], &hex.to_uppercase(), &format!("{hex}0")] {
            assert!(ContainerId::parse(id).is_err());
            assert!(NetworkId::parse(id).is_err());
        }
        assert!(ImageId::parse(&hex).is_err());
        let image = ImageId::parse(&format!("sha256:{hex}")).unwrap();
        assert_eq!(ImageId::reported(&hex).unwrap(), image);

        assert!(NewName::parse(&"a".repeat(128)).is_ok());
        assert!(NewName::parse(&"a".repeat(129)).is_err());
        assert!(VolumeName::parse(&"a".repeat(65)).is_err());
        assert!(NewName::parse("Web_1.a-b").is_ok());
        assert!(ProjectName::parse("Shop").is_err());
        assert!(ProjectName::parse("shop-1").is_ok());
        assert!(ServiceName::parse("Web").is_ok());
    }

    #[test]
    fn exec_values() {
        for user in ["root", "0", "1000:1000", "www-data:www-data", "_a.b:0"] {
            ExecUser::parse(user).unwrap();
        }
        for user in ["0:", ":0", "a:b:c", "4294967296", "1a", "+1", "a b:c"] {
            assert!(ExecUser::parse(user).is_err(), "{user}");
        }
        assert!(ExecUser::parse(&"a".repeat(33)).is_err());
        Workdir::parse("/srv/my app").unwrap();
        assert!(Workdir::parse("srv").is_err());
        assert!(Workdir::parse("/a\nb").is_err());
        assert!(Workdir::parse(&format!("/{}", "a".repeat(4096))).is_err());
        for program in ["bash", "/bin/sh", "python3.12", "/opt/my tool"] {
            Program::parse(program).unwrap();
        }
        for program in ["-c", "bin/sh", "sh -c id", "/bin/sh\0"] {
            assert!(Program::parse(program).is_err(), "{program}");
        }
    }

    #[test]
    fn networks_use_listed_drivers_and_printed_subnets() {
        let listed = ["bridge".to_owned(), "--opt".to_owned()];
        assert!(Driver::parse("bridge", &listed).is_ok());
        assert!(Driver::parse("macvlan", &listed).is_err());
        assert!(Driver::parse("--opt", &listed).is_err());
        for (text, printed) in [
            ("10.20.0.0/24", "10.20.0.0/24"),
            ("10.20.0.7/024", "10.20.0.0/24"),
            ("1.2.3.4/0", "0.0.0.0/0"),
            ("10.0.0.1/32", "10.0.0.1/32"),
            ("FD00:0:0:0::1/64", "fd00::/64"),
            ("::1/0", "::/0"),
        ] {
            assert_eq!(Subnet::parse(text).unwrap().as_str(), printed);
        }
        for text in [
            "10.0.0.0",
            "10.0.0.0/33",
            "10.0.0.0/+8",
            "10.0.0.0/-1",
            "010.0.0.0/8",
            "fd00::/129",
            "10.0.0.0/8/8",
            "10.0.0.0/8 --internal",
        ] {
            assert!(Subnet::parse(text).is_err(), "{text}");
        }
    }

    #[test]
    fn compose_paths() {
        ComposeFile::parse("/srv/my shop/compose.yaml").unwrap();
        for file in [
            "compose.yml",
            "/srv/../etc/compose.yml",
            "/srv/a,b.yml",
            "/srv/compose.json",
            "/srv/a\n.yml",
        ] {
            assert!(ComposeFile::parse(file).is_err(), "{file}");
        }
        ComposeDir::parse("/srv/shop").unwrap();
        assert!(ComposeDir::parse("/srv/./shop").is_err());
        assert!(ComposeDir::parse("srv").is_err());
    }

    #[test]
    fn endpoints() {
        for endpoint in [
            "unix:///var/run/docker.sock",
            "unix:///Users/demo/Library/Application Support/x.sock",
            "npipe:////./pipe/docker_engine",
            "tcp://192.0.2.4:2376",
            "tcp://build-1.example:2375",
            "tcp://[2001:db8::1]:2375",
            "tcp://docker_host:2375",
            "unix:///home/j\u{fc}rgen/.docker/run/docker.sock",
        ] {
            EngineEndpoint::parse(endpoint).unwrap();
        }
        for endpoint in ["ssh://demo@example", "SSH://example"] {
            let error = EngineEndpoint::parse(endpoint).unwrap_err();
            assert_eq!(error.to_string(), SSH_ENDPOINT);
        }
        for endpoint in [
            "fd://",
            "http://example:2375",
            "https://example:2375",
            "example:2375",
            "unix://docker.sock",
            "unix://",
            "unix:///",
            "unix:///run/../etc/x",
            "unix:///run/a\nb",
            "unix:///run/$(id)",
            "unix:///run/\u{202e}x",
            "unix:///run/\u{85}x",
            "unix:///run/\u{fffd}",
            "tcp://j\u{fc}rgen:2375",
            "tcp://example:02375",
            "tcp://example",
            "tcp://example:0",
            "tcp://example:65536",
            "tcp://user@example:2375",
            "tcp://example:2375/path",
            "tcp://:2375",
            "tcp://-x:2375",
            "tcp://[::1:2375",
        ] {
            let error = EngineEndpoint::parse(endpoint).unwrap_err();
            assert_eq!(error.to_string(), BAD_ENDPOINT, "{endpoint}");
        }
    }

    #[test]
    fn archive_names_keep_their_digest() {
        let (image, digest) = ("a".repeat(64), "b".repeat(64));
        let token = "c".repeat(32);
        let name = ArchiveName::parse(&format!("{image}.{digest}.{token}.tar")).unwrap();
        assert_eq!(name.digest(), digest);
        assert!(ArchiveName::parse(&format!("x.{digest}.{token}.tar")).is_err());
        assert!(ArchiveName::parse(&format!("{image}.{digest}.{token}.tar/..")).is_err());
        let volume = ArchivePrefix::volume(&VolumeName::parse("db").unwrap());
        assert_eq!(volume.as_str(), "vol-6462");
        ArchiveName::parse(&format!("vol-6462.{digest}.{token}.tar")).unwrap();
    }

    #[test]
    fn times_are_read_and_printed() {
        let expected = Some((1_766_643_069, 0));
        for text in [
            "2025-12-25T06:11:09Z",
            "2025-12-25T07:11:09+01:00",
            "2025-12-25 07:11:09 +0100 CET",
            "2025-12-25 01:11:09 -0500 EST",
        ] {
            assert_eq!(moment(text), expected, "{text}");
        }
        assert_eq!(
            moment("2025-12-25 11:41:09.037994376 +0530 IST"),
            Some((1_766_643_069, 37_994_376))
        );
        for text in [
            "",
            "now",
            "2025-13-01T00:00:00Z",
            "2025-12-25T06:11:09",
            "2025-12-25T06:11:09.Z",
            "2025-12-25T06:11:09+1",
            "+025-12-25T06:11:09Z",
        ] {
            assert_eq!(moment(text), None, "{text}");
        }
        for (time, text) in [
            ((0, 0), "1970-01-01T00:00:00.000000000Z"),
            ((951_782_400, 5), "2000-02-29T00:00:00.000000005Z"),
            ((-1, 0), "1969-12-31T23:59:59.000000000Z"),
        ] {
            let printed = Since::at(time).unwrap();
            assert_eq!(printed.as_str(), text);
            assert_eq!(moment(printed.as_str()), Some(time));
        }
        for day in (-800_000..2_900_000).step_by(97) {
            let time = (day * 86_400 + 3661, 1);
            if let Some(printed) = Since::at(time) {
                assert_eq!(moment(printed.as_str()), Some(time));
            }
        }
        assert_eq!(Since::at((i64::MAX, 0)), None);
    }
}
