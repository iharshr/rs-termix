//! The portable part of an OpenVPN profile and the only rules for it.
//!
//! The same [`OpenVpnSpec::validate`] runs at import, on save, in a sync, before every
//! connection and in the privileged broker. Certificates, keys and passwords are never
//! here: `needs` only names what the device must hold. Values reach other programs as
//! separate arguments, so none may look like an option: algorithm names and the expected
//! server name cannot start with `-`. Free text ([`Challenge::text`], the server name) can
//! contain quotes and backslashes and must be escaped wherever a configuration is rendered.
use crate::{Error, valid_address};
use serde::{Deserialize, Serialize};
use std::{collections::BTreeMap, fmt, net::IpAddr};

/// Most servers in one profile.
pub const MAX_REMOTES: usize = 32;
/// Most routes in one profile.
pub const MAX_ROUTES: usize = 64;
/// Most name servers in one profile.
pub const MAX_DNS: usize = 4;
/// Most search domains in one profile.
pub const MAX_DOMAINS: usize = 16;
/// Longest text value of an option, and of a challenge, in bytes.
pub const MAX_OPTION_BYTES: usize = 256;

/// Every kind of certificate or key a profile can need, in sorted order.
pub const MATERIAL_KINDS: &[&str] = &[
    "ca",
    "cert",
    "crl",
    "extra-certs",
    "key",
    "pkcs12",
    "tls-auth",
    "tls-crypt",
    "tls-crypt-v2",
];

/// Transport of one server entry.
#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq, PartialOrd, Ord)]
#[serde(rename_all = "lowercase")]
pub enum Proto {
    /// UDP over either address family.
    Udp,
    /// UDP over IPv4.
    Udp4,
    /// UDP over IPv6.
    Udp6,
    /// TCP over either address family.
    Tcp,
    /// TCP over IPv4.
    Tcp4,
    /// TCP over IPv6.
    Tcp6,
}

/// One server entry.
#[derive(Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Remote {
    /// Name or address, without brackets.
    pub host: String,
    /// Port, never zero.
    pub port: u16,
    /// Transport.
    pub proto: Proto,
}

/// Which traffic the VPN carries.
#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "kebab-case")]
pub enum Routing {
    /// All traffic.
    All,
    /// Only the VPN's own networks.
    VpnOnly,
    /// Whatever the server sends.
    Server,
}

/// A static challenge: one more answer asked together with the password.
#[derive(Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Challenge {
    /// The question from the profile. Shown to the user, never interpreted.
    pub text: String,
    /// Whether the answer may be visible while typing.
    pub echo: bool,
    /// Append the answer to the password instead of the `SCRV1` format.
    pub concat: bool,
}

/// An OpenVPN profile without its name, username and secrets.
#[derive(Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct OpenVpnSpec {
    /// 1 to [`MAX_REMOTES`] servers, in the order of the file.
    pub remotes: Vec<Remote>,
    /// Sorted names from [`MATERIAL_KINDS`].
    pub needs: Vec<String>,
    /// The server asks for a username and password.
    pub password: bool,
    /// Which traffic uses the VPN.
    pub routing: Routing,
    /// The user accepted that nothing proves the peer is a server. Always the opposite of
    /// [`OpenVpnSpec::checks_server`].
    #[serde(default, skip_serializing_if = "is_false")]
    pub unchecked: bool,
    /// Static challenge. Needs `password`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub challenge: Option<Challenge>,
    /// Networks as `ADDRESS/PREFIX`, without host bits; see [`parse_route`].
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub routes: Vec<String>,
    /// Name server addresses.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub dns: Vec<String>,
    /// Search domains.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub domains: Vec<String>,
    /// Values for names in [`OPTIONS`]; see [`valid_option`].
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub options: BTreeMap<String, String>,
}
fn is_false(value: &bool) -> bool {
    !value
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
redacted!(Remote, Challenge, OpenVpnSpec);

/// What an option accepts.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OptionValue {
    /// No argument. Stored as `yes`.
    Flag,
    /// One of these words. `yes` stands for the directive without an argument.
    OneOf(&'static [&'static str]),
    /// Different words from this list, separated by single spaces.
    Words(&'static [&'static str]),
    /// Names of ASCII letters, digits, `-` and these characters, separated by `:`.
    Algorithms(&'static str),
    /// A decimal number without leading zeros. `zero` allows 0 outside the range.
    Number {
        /// Smallest value.
        min: u32,
        /// Largest value.
        max: u32,
        /// Whether 0 (off) is allowed too.
        zero: bool,
    },
    /// `TYPE:NAME` with the type `name`, `name-prefix` or `subject`.
    ServerName,
}

/// One accepted option.
#[derive(Clone, Copy, Debug)]
pub struct OptionRule {
    /// The directive, and the key in [`OpenVpnSpec::options`].
    pub name: &'static str,
    /// What it accepts.
    pub value: OptionValue,
    /// The key in NetworkManager's `vpn.data`. `None` if the plugin has no such key.
    pub network_manager: Option<&'static str>,
}

const SECONDS: OptionValue = OptionValue::Number {
    min: 0,
    max: 86400,
    zero: true,
};
const PACKET: OptionValue = OptionValue::Number {
    min: 576,
    max: 9000,
    zero: false,
};
const TLS: OptionValue = OptionValue::OneOf(&["1.2", "1.3"]);

/// Every accepted option, sorted by name. Aliases are stored under these names: for
/// example `keepalive` as `ping` and `ping-restart`, `ncp-ciphers` as `data-ciphers`.
pub const OPTIONS: &[OptionRule] = &{
    const fn rule(
        name: &'static str,
        value: OptionValue,
        network_manager: Option<&'static str>,
    ) -> OptionRule {
        OptionRule {
            name,
            value,
            network_manager,
        }
    }
    use OptionValue::{Algorithms, Flag, Number, OneOf, ServerName, Words};
    [
        rule("auth", Algorithms(""), Some("auth")),
        rule("block-outside-dns", Flag, None),
        rule("cipher", Algorithms(""), Some("cipher")),
        rule(
            "comp-lzo",
            OneOf(&["yes", "no", "adaptive"]),
            Some("comp-lzo"),
        ),
        rule(
            "compress",
            OneOf(&["yes", "lzo", "lz4", "lz4-v2", "stub", "stub-v2"]),
            Some("compress"),
        ),
        rule(
            "connect-timeout",
            Number {
                min: 1,
                max: 120,
                zero: false,
            },
            Some("connect-timeout"),
        ),
        rule("data-ciphers", Algorithms(""), Some("data-ciphers")),
        rule(
            "data-ciphers-fallback",
            Algorithms(""),
            Some("data-ciphers-fallback"),
        ),
        rule("float", Flag, Some("float")),
        rule("fragment", PACKET, Some("fragment-size")),
        rule("key-direction", OneOf(&["0", "1"]), Some("ta-dir")),
        rule(
            "mssfix",
            Number {
                min: 576,
                max: 9000,
                zero: true,
            },
            Some("mssfix"),
        ),
        rule("ping", SECONDS, Some("ping")),
        rule("ping-exit", SECONDS, Some("ping-exit")),
        rule("ping-restart", SECONDS, Some("ping-restart")),
        // Used only while `routing` is `all`.
        rule(
            "redirect-gateway",
            Words(&[
                "local",
                "autolocal",
                "def1",
                "bypass-dhcp",
                "bypass-dns",
                "block-local",
                "ipv6",
                "!ipv4",
            ]),
            None,
        ),
        rule(
            "remote-cert-tls",
            OneOf(&["server"]),
            Some("remote-cert-tls"),
        ),
        rule("remote-random", Flag, Some("remote-random")),
        rule(
            "remote-random-hostname",
            Flag,
            Some("remote-random-hostname"),
        ),
        rule("reneg-sec", SECONDS, Some("reneg-seconds")),
        // NetworkManager has a connection property for it, not a `vpn.data` key.
        rule("route-nopull", Flag, None),
        rule("tls-cipher", Algorithms(""), Some("tls-cipher")),
        rule("tls-ciphersuites", Algorithms("_"), None),
        rule("tls-groups", Algorithms("_"), None),
        rule("tls-version-max", TLS, Some("tls-version-max")),
        rule("tls-version-min", TLS, Some("tls-version-min")),
        rule("tun-mtu", PACKET, Some("tunnel-mtu")),
        rule("verify-x509-name", ServerName, Some("verify-x509-name")),
    ]
};

/// The rule for an option name.
pub fn option_rule(name: &str) -> Option<&'static OptionRule> {
    OPTIONS.iter().find(|rule| rule.name == name)
}

/// Whether an algorithm, a TLS suite or an OpenSSL group of suites is by its name one
/// without encryption or without a check of the server.
fn without_protection(name: &str) -> bool {
    const PARTS: [&str; 9] = [
        "none",
        "NULL",
        "eNULL",
        "aNULL",
        "ADH",
        "AECDH",
        "anon",
        "COMPLEMENTOFALL",
        "COMPLEMENTOFDEFAULT",
    ];
    // TLS 1.3 suites that only protect integrity.
    const SUITES: [&str; 2] = ["TLS_SHA256_SHA256", "TLS_SHA384_SHA384"];
    let is = |given: &str, known: &[&str]| known.iter().any(|k| k.eq_ignore_ascii_case(given));
    is(name, &SUITES) || name.split(['-', '_']).any(|part| is(part, &PARTS))
}

/// Whether `value` is acceptable for the option `name`. Unknown names never are.
pub fn valid_option(name: &str, value: &str) -> bool {
    let Some(rule) = option_rule(name) else {
        return false;
    };
    if value.is_empty() || value.len() > MAX_OPTION_BYTES || value.chars().any(char::is_control) {
        return false;
    }
    match rule.value {
        OptionValue::Flag => value == "yes",
        OptionValue::OneOf(words) => words.contains(&value),
        OptionValue::Words(words) => {
            let given: Vec<_> = value.split(' ').collect();
            given
                .iter()
                .enumerate()
                .all(|(i, word)| words.contains(word) && !given[..i].contains(word))
        }
        OptionValue::Algorithms(extra) => value.split(':').all(|name| {
            !name.is_empty()
                && !name.starts_with('-')
                && !without_protection(name)
                && name.bytes().all(|b| {
                    b.is_ascii_alphanumeric() || b == b'-' || extra.as_bytes().contains(&b)
                })
        }),
        OptionValue::Number { min, max, zero } => {
            value.bytes().all(|b| b.is_ascii_digit())
                && (value == "0" || !value.starts_with('0'))
                && value
                    .parse::<u32>()
                    .is_ok_and(|n| (min..=max).contains(&n) || (zero && n == 0))
        }
        OptionValue::ServerName => value.split_once(':').is_some_and(|(kind, name)| {
            ["name", "name-prefix", "subject"].contains(&kind)
                && !name.is_empty()
                && !name.starts_with('-')
                && name == name.trim()
        }),
    }
}

/// Split `ADDRESS/PREFIX`. Refuses bits outside the prefix, so that what the user reviews
/// is what is routed.
pub fn parse_route(route: &str) -> Option<(IpAddr, u8)> {
    let (address, prefix) = route.split_once('/')?;
    if prefix.is_empty()
        || prefix.len() > 3
        || !prefix.bytes().all(|b| b.is_ascii_digit())
        || (prefix.len() > 1 && prefix.starts_with('0'))
    {
        return None;
    }
    let prefix: u8 = prefix.parse().ok()?;
    let address: IpAddr = address.parse().ok()?;
    let host_bits = match address {
        IpAddr::V4(a) if prefix <= 32 => {
            u32::from(a).checked_shl(u32::from(prefix)).unwrap_or(0) != 0
        }
        IpAddr::V6(a) if prefix <= 128 => {
            u128::from(a).checked_shl(u32::from(prefix)).unwrap_or(0) != 0
        }
        _ => return None,
    };
    (!host_bits).then_some((address, prefix))
}

/// A certificate and its key belong together, and a PKCS#12 file replaces both. Accepts a
/// sorted list without repeats, or none of the three.
pub fn valid_client_certificate<S: AsRef<str>>(needs: &[S]) -> bool {
    let has = |kind: &str| needs.iter().any(|n| n.as_ref() == kind);
    needs.windows(2).all(|n| n[0].as_ref() < n[1].as_ref())
        && has("cert") == has("key")
        && !(has("cert") && has("pkcs12"))
}

impl OpenVpnSpec {
    /// Whether the client verifies that the peer is a server and not another user.
    pub fn checks_server(&self) -> bool {
        self.options.contains_key("remote-cert-tls")
            || self.options.contains_key("verify-x509-name")
    }

    /// Check every field. The error names the field or option, never its value.
    pub fn validate(&self) -> Result<(), Error> {
        let check = |ok: bool, field| {
            if ok {
                Ok(())
            } else {
                Err(Error::InvalidField(field))
            }
        };
        check(
            (1..=MAX_REMOTES).contains(&self.remotes.len())
                && self
                    .remotes
                    .iter()
                    .all(|r| valid_address(&r.host) && r.port > 0),
            "remote",
        )?;
        let needs = |kind: &str| self.needs.iter().any(|n| n == kind);
        check(
            self.needs
                .iter()
                .all(|n| MATERIAL_KINDS.contains(&n.as_str()))
                && valid_client_certificate(&self.needs)
                && ["tls-auth", "tls-crypt", "tls-crypt-v2"]
                    .into_iter()
                    .filter(|kind| needs(kind))
                    .count()
                    <= 1,
            "certificates",
        )?;
        // Without one of these nothing could be verified.
        check(needs("ca") || needs("pkcs12"), "ca")?;
        check(
            self.password || needs("cert") || needs("pkcs12"),
            "auth-user-pass",
        )?;
        if let Some(challenge) = &self.challenge {
            check(
                self.password
                    && !challenge.text.trim().is_empty()
                    && challenge.text.len() <= MAX_OPTION_BYTES
                    && !challenge.text.chars().any(char::is_control),
                "static-challenge",
            )?;
        }
        check(
            self.routes.len() <= MAX_ROUTES && self.routes.iter().all(|r| parse_route(r).is_some()),
            "route",
        )?;
        check(
            self.dns.len() <= MAX_DNS && self.dns.iter().all(|d| d.parse::<IpAddr>().is_ok()),
            "dhcp-option DNS",
        )?;
        check(
            self.domains.len() <= MAX_DOMAINS
                && self
                    .domains
                    .iter()
                    .all(|d| valid_address(d) && d.parse::<IpAddr>().is_err()),
            "dhcp-option DOMAIN",
        )?;
        for (name, value) in &self.options {
            let rule = option_rule(name).ok_or(Error::InvalidField("option"))?;
            check(valid_option(name, value), rule.name)?;
        }
        if let (Some(min), Some(max)) = (
            self.options.get("tls-version-min"),
            self.options.get("tls-version-max"),
        ) {
            check(min <= max, "tls-version-max")?;
        }
        check(self.unchecked != self.checks_server(), "remote-cert-tls")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn spec() -> OpenVpnSpec {
        serde_json::from_value(serde_json::json!({
            "remotes": [{"host": "vpn.invalid", "port": 1194, "proto": "udp"}],
            "needs": ["ca", "cert", "key", "tls-crypt"],
            "password": true,
            "routing": "all",
            "options": {"remote-cert-tls": "server"},
        }))
        .unwrap()
    }
    fn refused(change: impl FnOnce(&mut OpenVpnSpec)) -> &'static str {
        let mut s = spec();
        change(&mut s);
        match s.validate() {
            Err(Error::InvalidField(field)) => field,
            other => panic!("accepted or wrong error: {other:?}"),
        }
    }
    fn accepted(change: impl FnOnce(&mut OpenVpnSpec)) {
        let mut s = spec();
        change(&mut s);
        s.validate().unwrap();
    }
    fn names(list: &[&str]) -> Vec<String> {
        list.iter().map(|s| (*s).to_owned()).collect()
    }

    #[test]
    fn tables_are_sorted_and_unique() {
        assert!(MATERIAL_KINDS.windows(2).all(|p| p[0] < p[1]));
        assert!(OPTIONS.windows(2).all(|p| p[0].name < p[1].name));
    }

    #[test]
    fn every_option_accepts_and_refuses() {
        let cases: &[(&str, &[&str], &[&str])] = &[
            ("auth", &["SHA256", "RSA-SHA512"], &["none", "SHA 256"]),
            ("block-outside-dns", &["yes"], &["no"]),
            ("cipher", &["AES-256-GCM"], &["NONE", "null", "AES_256"]),
            ("comp-lzo", &["yes", "no", "adaptive"], &["asym", "1"]),
            ("compress", &["yes", "lz4-v2", "stub"], &["migrate", "zstd"]),
            ("connect-timeout", &["1", "120"], &["0", "121"]),
            (
                "data-ciphers",
                &["AES-256-GCM:CHACHA20-POLY1305"],
                &[
                    "none",
                    "NONE",
                    "AES-256-GCM:none",
                    "None:AES-256-GCM",
                    "AES-256-GCM::AES-128-GCM",
                    ":AES-256-GCM",
                    "AES-256-GCM:",
                    "--up",
                    "AES-256-GCM:--up",
                    "-1",
                ],
            ),
            ("data-ciphers-fallback", &["AES-256-CBC"], &["none", "-x"]),
            ("float", &["yes"], &["true"]),
            ("fragment", &["576", "9000"], &["0", "575", "9001"]),
            ("key-direction", &["0", "1"], &["2", "bidirectional"]),
            ("mssfix", &["0", "576", "1400"], &["1", "9001", "0576"]),
            ("ping", &["0", "86400"], &["86401", "+1", "-1", "1.5"]),
            ("ping-exit", &["10"], &["ten"]),
            ("ping-restart", &["120"], &["99999999999999999999"]),
            (
                "redirect-gateway",
                &["def1", "def1 bypass-dhcp ipv6 !ipv4"],
                &["def1 def1", "def1  ipv6", "def1 up", " def1"],
            ),
            ("remote-cert-tls", &["server"], &["client"]),
            ("remote-random", &["yes"], &["yes yes"]),
            ("remote-random-hostname", &["yes"], &["0"]),
            ("reneg-sec", &["0", "3600"], &["1 2"]),
            ("route-nopull", &["yes"], &["YES"]),
            (
                "tls-cipher",
                &[
                    "TLS-ECDHE-RSA-WITH-AES-256-GCM-SHA384",
                    "ECDHE-RSA-AES256-GCM-SHA384:DHE-RSA-AES256-GCM-SHA384",
                    "HIGH",
                    "DEFAULT",
                ],
                &[
                    "DEFAULT:@SECLEVEL=0",
                    "!eNULL",
                    "A:none",
                    "eNULL",
                    "aNULL",
                    "enull",
                    "NULL-SHA256",
                    "ECDHE-RSA-NULL-SHA",
                    "TLS-RSA-WITH-NULL-SHA256",
                    "ADH-AES256-GCM-SHA384",
                    "AECDH-AES256-SHA",
                    "TLS-DH-anon-WITH-AES-256-GCM-SHA384",
                    "ALL:COMPLEMENTOFALL",
                    "DEFAULT:COMPLEMENTOFDEFAULT",
                    "ECDHE-RSA-AES256-GCM-SHA384:aNULL",
                ],
            ),
            (
                "tls-ciphersuites",
                &["TLS_AES_256_GCM_SHA384:TLS_CHACHA20_POLY1305_SHA256"],
                &[
                    "TLS_AES_256_GCM_SHA384 x",
                    "TLS_SHA256_SHA256",
                    "TLS_SHA384_SHA384",
                    "TLS_AES_256_GCM_SHA384:tls_sha256_sha256",
                    "TLS_RSA_WITH_NULL_SHA256",
                ],
            ),
            ("tls-groups", &["X25519:secp384r1"], &["X25519,secp384r1"]),
            ("tls-version-max", &["1.2", "1.3"], &["1.1", "1.4"]),
            (
                "tls-version-min",
                &["1.2", "1.3"],
                &["1.0", "1.2 or-highest"],
            ),
            ("tun-mtu", &["576", "1500"], &["0", "65535"]),
            (
                "verify-x509-name",
                &[
                    "name:vpn.invalid",
                    "name-prefix:Server-",
                    "subject:C=XX, O=Synthetic \"Lab\", CN=vpn",
                ],
                &[
                    "vpn.invalid",
                    "name:",
                    "name:--up",
                    "name: x",
                    "up:x",
                    "name:a\nplugin x",
                ],
            ),
        ];
        assert!(OPTIONS.iter().map(|o| o.name).eq(cases.iter().map(|c| c.0)));
        for (name, good, bad) in cases {
            for value in *good {
                assert!(valid_option(name, value), "{name} {value}");
            }
            let long = "A".repeat(MAX_OPTION_BYTES + 1);
            for value in bad
                .iter()
                .copied()
                .chain(["", "\0", "yes\n", "--up", &long])
            {
                assert!(!valid_option(name, value), "{name} {value:?}");
                assert_eq!(
                    refused(|s| {
                        s.options.insert((*name).into(), value.into());
                    }),
                    *name
                );
            }
        }
        for name in ["", "up", "plugin", "Cipher", "cipher ", "config"] {
            assert!(!valid_option(name, "yes"));
            assert_eq!(
                refused(|s| {
                    s.options.insert(name.into(), "yes".into());
                }),
                "option"
            );
        }
    }

    #[test]
    fn servers_and_networks_are_bounded_and_strict() {
        let remote = |host: &str, port| Remote {
            host: host.into(),
            port,
            proto: Proto::Tcp6,
        };
        accepted(|s| s.remotes = vec![remote("2001:db8::1", 443); MAX_REMOTES]);
        for remotes in [
            vec![],
            vec![remote("vpn.invalid", 1); MAX_REMOTES + 1],
            vec![remote("vpn.invalid", 0)],
            vec![remote("", 1)],
            vec![remote("-vpn", 1)],
            vec![remote("[::1]", 1)],
            vec![remote("a.invalid:1:udp, b.invalid", 1)],
            vec![remote("vpn.invalid\nup x", 1)],
        ] {
            assert_eq!(refused(|s| s.remotes = remotes), "remote");
        }
        for route in [
            "10.0.0.0/8",
            "0.0.0.0/0",
            "192.0.2.1/32",
            "::/0",
            "fd00::/8",
            "::1/128",
        ] {
            accepted(|s| s.routes = vec![route.into(); MAX_ROUTES]);
        }
        for route in [
            "",
            "10.0.0.0",
            "10.0.0.1/8",
            "10.0.0.0/33",
            "10.0.0.0/08",
            "10.0.0.0/+8",
            "fd00::1/8",
            "::/129",
            "::/256",
            "10.0.0.0/8 vpn",
            "/8",
            "10.0.0.0/",
            "x/8",
        ] {
            assert_eq!(refused(|s| s.routes = names(&[route])), "route", "{route}");
        }
        assert_eq!(
            refused(|s| s.routes = vec!["::/0".into(); MAX_ROUTES + 1]),
            "route"
        );
        accepted(|s| s.dns = names(&["192.0.2.53", "2001:db8::53"]));
        assert_eq!(
            refused(|s| s.dns = names(&["dns.invalid"])),
            "dhcp-option DNS"
        );
        assert_eq!(
            refused(|s| s.dns = vec!["::1".into(); MAX_DNS + 1]),
            "dhcp-option DNS"
        );
        accepted(|s| s.domains = names(&["corp.invalid"]));
        for domains in [
            names(&["192.0.2.1"]),
            names(&["~."]),
            names(&["a b"]),
            vec!["a".into(); MAX_DOMAINS + 1],
        ] {
            assert_eq!(refused(|s| s.domains = domains), "dhcp-option DOMAIN");
        }
    }

    #[test]
    fn material_sign_in_and_server_check_fit_together() {
        for needs in [
            &["ca", "cert", "key"][..],
            &["pkcs12"],
            &["ca", "pkcs12"],
            &["ca"],
        ] {
            accepted(|s| s.needs = names(needs));
        }
        for needs in [
            &["ca", "cert"][..],
            &["ca", "key"],
            &["key", "cert", "ca"],
            &["ca", "ca"],
            &["ca", "cert", "key", "pkcs12"],
            &["ca", "tls-auth", "tls-crypt"],
            &["ca", "plugin"],
        ] {
            assert_eq!(refused(|s| s.needs = names(needs)), "certificates");
        }
        assert_eq!(refused(|s| s.needs = names(&["cert", "key"])), "ca");
        assert_eq!(
            refused(|s| {
                s.needs = names(&["ca"]);
                s.password = false;
            }),
            "auth-user-pass"
        );
        let challenge = |text: &str| {
            Some(Challenge {
                text: text.into(),
                echo: true,
                concat: false,
            })
        };
        accepted(|s| s.challenge = challenge("Code from \"your\" app?"));
        for text in ["", " ", "a\nup x", &"x".repeat(257)] {
            assert_eq!(
                refused(|s| s.challenge = challenge(text)),
                "static-challenge"
            );
        }
        assert_eq!(
            refused(|s| {
                s.challenge = challenge("Code");
                s.password = false;
            }),
            "static-challenge"
        );
        // Removing the check without saying so is refused, and so is the opposite.
        assert_eq!(refused(|s| s.options.clear()), "remote-cert-tls");
        assert_eq!(refused(|s| s.unchecked = true), "remote-cert-tls");
        accepted(|s| {
            s.options.clear();
            s.unchecked = true;
        });
        assert_eq!(
            refused(|s| {
                s.options.insert("tls-version-min".into(), "1.3".into());
                s.options.insert("tls-version-max".into(), "1.2".into());
            }),
            "tls-version-max"
        );
    }

    #[test]
    fn json_is_compact_strict_and_redacted_in_debug() {
        let json = serde_json::to_string(&spec()).unwrap();
        for absent in ["unchecked", "challenge", "routes", "dns", "domains"] {
            assert!(!json.contains(absent));
        }
        assert!(serde_json::from_str::<OpenVpnSpec>(&json).unwrap() == spec());
        let extra = json.replacen('{', "{\"up\":\"x\",", 1);
        assert!(serde_json::from_str::<OpenVpnSpec>(&extra).is_err());
        for (from, to) in [("\"udp\"", "\"sctp\""), ("\"all\"", "\"none\"")] {
            assert!(serde_json::from_str::<OpenVpnSpec>(&json.replace(from, to)).is_err());
        }
        assert!(!format!("{:?}", spec()).contains("invalid"));
    }
}
