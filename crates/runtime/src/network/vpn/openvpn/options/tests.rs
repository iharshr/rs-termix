use super::*;
use serde_json::json;

const PASSWORD: &str = "synthetic-Password";
const CODE: &str = "synthetic-Code";

fn spec() -> OpenVpnSpec {
    serde_json::from_value(json!({
        "remotes": [{"host": "vpn.invalid", "port": 1194, "proto": "udp"}],
        "needs": ["ca"],
        "password": true,
        "routing": "server",
        "options": {"remote-cert-tls": "server"},
    }))
    .unwrap()
}
fn with(change: impl FnOnce(&mut OpenVpnSpec)) -> OpenVpnSpec {
    let mut spec = spec();
    change(&mut spec);
    spec
}
fn names(list: &[&str]) -> Vec<String> {
    list.iter().map(|s| (*s).to_owned()).collect()
}
fn option(name: &str, value: &str) -> OpenVpnSpec {
    with(|s| {
        s.options.insert(name.into(), value.into());
    })
}

fn pem(label: &str, byte: u8) -> String {
    let body = STANDARD.encode([byte; 48]);
    format!("-----BEGIN {label}-----\n{body}\n-----END {label}-----\n")
}
fn sample(kind: Material) -> String {
    match kind {
        Material::Ca => pem("CERTIFICATE", 1),
        Material::Cert => pem("CERTIFICATE", 2),
        Material::ExtraCerts => pem("CERTIFICATE", 3),
        Material::Crl => pem("X509 CRL", 4),
        Material::Key => pem("PRIVATE KEY", 5),
        Material::Pkcs12 => STANDARD.encode([&[0x30, 46][..], &[6; 46]].concat()) + "\n",
        Material::TlsAuth | Material::TlsCrypt => format!(
            "-----BEGIN OpenVPN Static key V1-----\n{}-----END OpenVPN Static key V1-----\n",
            "0123456789abcdef0123456789abcdef\n".repeat(16)
        ),
        Material::TlsCryptV2 => pem("OpenVPN tls-crypt-v2 client key", 7),
    }
}
fn bundle() -> Bundle {
    let mut bundle = Bundle::new();
    for kind in Material::ALL {
        bundle.insert(kind, sample(kind).as_bytes()).unwrap();
    }
    bundle
}
fn files() -> BTreeMap<Material, PathBuf> {
    Material::ALL
        .into_iter()
        .map(|kind| (kind, format!("/run/x/{}", kind.name()).into()))
        .collect()
}

fn plugin(spec: &OpenVpnSpec) -> Result<PluginOptions, OptionsError> {
    plugin_options(spec, Some("alice"), &files(), &|_| true)
}
/// `vpn.data` without what every profile of these tests has.
fn data(spec: &OpenVpnSpec) -> Vec<(String, String)> {
    let base = plugin(&self::spec()).unwrap().data;
    let mut rows: Vec<_> = plugin(spec)
        .unwrap()
        .data
        .into_iter()
        .filter(|(key, value)| base.get(key) != Some(value))
        .collect();
    rows.sort();
    rows
}
fn rows(list: &[(&str, &str)]) -> Vec<(String, String)> {
    list.iter()
        .map(|(key, value)| ((*key).to_owned(), (*value).to_owned()))
        .collect()
}

/// `parse_line` of OpenVPN's options_parse.c: the words of one line.
fn words(line: &str) -> Vec<String> {
    #[derive(PartialEq)]
    enum State {
        Initial,
        Unquoted,
        Quoted,
        SingleQuoted,
    }
    let mut state = State::Initial;
    let mut backslash = false;
    let mut out = Vec::new();
    let mut word = String::new();
    // OpenVPN also handles the terminating NUL as the end of a word.
    for c in line.chars().chain(['\0']) {
        let space = c == '\0' || matches!(c, ' ' | '\t'..='\r');
        if !backslash && c == '\\' && state != State::SingleQuoted {
            backslash = true;
            continue;
        }
        if backslash {
            assert!(c == '\\' || c == '"' || space, "bad backslash");
        }
        match state {
            State::Initial => {
                if !space {
                    if !backslash && (c == ';' || c == '#') {
                        break;
                    }
                    state = match c {
                        '"' if !backslash => State::Quoted,
                        '\'' if !backslash => State::SingleQuoted,
                        c => {
                            word.push(c);
                            State::Unquoted
                        }
                    };
                }
            }
            State::Unquoted if !backslash && space => {
                out.push(std::mem::take(&mut word));
                state = State::Initial;
            }
            State::Quoted if !backslash && c == '"' => {
                out.push(std::mem::take(&mut word));
                state = State::Initial;
            }
            State::SingleQuoted if c == '\'' => {
                out.push(std::mem::take(&mut word));
                state = State::Initial;
            }
            State::Unquoted | State::Quoted | State::SingleQuoted => word.push(c),
        }
        backslash = false;
    }
    assert!(state == State::Initial && !backslash, "unbalanced quotes");
    out
}
/// A whole configuration as OpenVPN reads it. An inline block is one entry with its text.
fn read(config: &str) -> Vec<Vec<String>> {
    assert!(config.ends_with('\n'));
    let mut out = Vec::new();
    let mut lines = config.split_terminator('\n');
    while let Some(line) = lines.next() {
        assert!(line.len() + 1 < 256, "OpenVPN refuses the line");
        let mut words = words(line);
        let tag = words
            .first()
            .and_then(|word| word.strip_prefix('<')?.strip_suffix('>'))
            .filter(|_| words.len() == 1);
        if let Some(tag) = tag {
            let end = format!("</{tag}>");
            let mut text = String::new();
            loop {
                let line = lines.next().expect("unclosed block");
                if line.trim_start().starts_with(&end) {
                    break;
                }
                text += line;
                text.push('\n');
            }
            words.push(text);
        }
        out.push(words);
    }
    out
}
fn config(spec: &OpenVpnSpec, platform: Platform) -> Vec<Vec<String>> {
    read(&configuration(spec, &bundle(), platform).unwrap())
}
/// The exact configuration of [`spec`], with `extra` where the options are.
fn expected(options: &[&[&str]], after: &[&[&str]]) -> Vec<Vec<String>> {
    let ca = sample(Material::Ca);
    let before: [&[&str]; 5] = [
        &["client"],
        &["dev", "tun"],
        &["nobind"],
        &["remote", "vpn.invalid", "1194", "udp"],
        &["auth-user-pass"],
    ];
    let mut lines: Vec<_> = before.iter().chain(options).chain(after).copied().collect();
    let block = ["<ca>", &ca];
    lines.push(&block);
    lines.iter().map(|line| names(line)).collect()
}

const BOTH: [Platform; 2] = [Platform::Windows, Platform::MacOs];

#[test]
fn the_tokenizer_reads_like_openvpn() {
    assert_eq!(words(r#"a "b \" \\ c" 'd \ "' e\ f # g"#), {
        names(&["a", r#"b " \ c"#, r#"d \ ""#, "e f"])
    });
    assert_eq!(words("  ; a"), names(&[]));
    assert_eq!(
        read("<ca>\nx\n  </ca> y\nplugin z\n"),
        [names(&["<ca>", "x\n"]), names(&["plugin", "z"])]
    );
}

type Row<'a> = (
    &'a str,
    &'a str,
    &'a [(&'a str, &'a str)],
    &'a [&'a [&'a str]],
);

#[test]
fn every_option_is_rendered_for_both() {
    let asym = ("allow-compression", "asym");
    let allow: &[&str] = &["allow-compression", "asym"];
    // Option, value, `vpn.data`, directives. Rows of the same option stay together.
    let cases: &[Row] = &[
        (
            "auth",
            "SHA256",
            &[("auth", "SHA256")],
            &[&["auth", "SHA256"]],
        ),
        ("block-outside-dns", "yes", &[], &[&["block-outside-dns"]]),
        (
            "cipher",
            "AES-256-GCM",
            &[("cipher", "AES-256-GCM")],
            &[&["cipher", "AES-256-GCM"]],
        ),
        (
            "comp-lzo",
            "yes",
            &[asym, ("comp-lzo", "yes")],
            &[allow, &["comp-lzo"]],
        ),
        (
            "comp-lzo",
            "no",
            &[asym, ("comp-lzo", "no-by-default")],
            &[allow, &["comp-lzo", "no"]],
        ),
        (
            "comp-lzo",
            "adaptive",
            &[asym, ("comp-lzo", "adaptive")],
            &[allow, &["comp-lzo", "adaptive"]],
        ),
        (
            "compress",
            "yes",
            &[asym, ("compress", "yes")],
            &[allow, &["compress"]],
        ),
        (
            "compress",
            "lzo",
            &[asym, ("compress", "lzo")],
            &[allow, &["compress", "lzo"]],
        ),
        (
            "compress",
            "lz4",
            &[asym, ("compress", "lz4")],
            &[allow, &["compress", "lz4"]],
        ),
        (
            "compress",
            "lz4-v2",
            &[asym, ("compress", "lz4-v2")],
            &[allow, &["compress", "lz4-v2"]],
        ),
        (
            "compress",
            "stub",
            &[asym, ("compress", "yes")],
            &[allow, &["compress", "stub"]],
        ),
        (
            "compress",
            "stub-v2",
            &[asym, ("compress", "stub-v2")],
            &[allow, &["compress", "stub-v2"]],
        ),
        (
            "connect-timeout",
            "20",
            &[("connect-timeout", "20")],
            &[&["connect-timeout", "20"]],
        ),
        (
            "data-ciphers",
            "AES-256-GCM:CHACHA20-POLY1305",
            &[("data-ciphers", "AES-256-GCM:CHACHA20-POLY1305")],
            &[&["data-ciphers", "AES-256-GCM:CHACHA20-POLY1305"]],
        ),
        (
            "data-ciphers-fallback",
            "AES-256-CBC",
            &[("data-ciphers-fallback", "AES-256-CBC")],
            &[&["data-ciphers-fallback", "AES-256-CBC"]],
        ),
        ("float", "yes", &[("float", "yes")], &[&["float"]]),
        (
            "fragment",
            "1300",
            &[("fragment-size", "1300")],
            &[&["fragment", "1300"]],
        ),
        (
            "key-direction",
            "1",
            &[("ta-dir", "1")],
            &[&["key-direction", "1"]],
        ),
        ("mssfix", "0", &[("mssfix", "0")], &[&["mssfix", "0"]]),
        ("ping", "10", &[("ping", "10")], &[&["ping", "10"]]),
        (
            "ping-exit",
            "60",
            &[("ping-exit", "60")],
            &[&["ping-exit", "60"]],
        ),
        (
            "ping-restart",
            "0",
            &[("ping-restart", "0")],
            &[&["ping-restart", "0"]],
        ),
        // Routing has its own test. This profile lets the server decide.
        ("redirect-gateway", "def1 ipv6", &[], &[]),
        ("remote-cert-tls", "server", &[], &[]),
        (
            "remote-random",
            "yes",
            &[("remote-random", "yes")],
            &[&["remote-random"]],
        ),
        (
            "remote-random-hostname",
            "yes",
            &[("remote-random-hostname", "yes")],
            &[&["remote-random-hostname"]],
        ),
        (
            "reneg-sec",
            "3600",
            &[("reneg-seconds", "3600")],
            &[&["reneg-sec", "3600"]],
        ),
        ("route-nopull", "yes", &[], &[&["route-nopull"]]),
        (
            "tls-cipher",
            "TLS-ECDHE-RSA-WITH-AES-256-GCM-SHA384",
            &[("tls-cipher", "TLS-ECDHE-RSA-WITH-AES-256-GCM-SHA384")],
            &[&["tls-cipher", "TLS-ECDHE-RSA-WITH-AES-256-GCM-SHA384"]],
        ),
        (
            "tls-ciphersuites",
            "TLS_AES_256_GCM_SHA384",
            &[],
            &[&["tls-ciphersuites", "TLS_AES_256_GCM_SHA384"]],
        ),
        (
            "tls-groups",
            "X25519:secp384r1",
            &[],
            &[&["tls-groups", "X25519:secp384r1"]],
        ),
        (
            "tls-version-max",
            "1.3",
            &[("tls-version-max", "1.3")],
            &[&["tls-version-max", "1.3"]],
        ),
        (
            "tls-version-min",
            "1.2",
            &[("tls-version-min", "1.2")],
            &[&["tls-version-min", "1.2"]],
        ),
        (
            "tun-mtu",
            "1400",
            &[("tunnel-mtu", "1400")],
            &[&["tun-mtu", "1400"]],
        ),
        (
            "verify-x509-name",
            "name-prefix:vpn-",
            &[("verify-x509-name", "name-prefix:vpn-")],
            &[&["verify-x509-name", "vpn-", "name-prefix"]],
        ),
    ];
    let mut tested: Vec<_> = cases.iter().map(|case| case.0).collect();
    tested.dedup();
    assert!(OPTIONS.iter().map(|rule| rule.name).eq(tested));

    let check: &[&str] = &["remote-cert-tls", "server"];
    for (name, value, plugin, directives) in cases {
        let spec = option(name, value);
        assert_eq!(data(&spec), rows(plugin), "{name} {value}");
        for platform in BOTH {
            let mut lines = directives.to_vec();
            if *name == "block-outside-dns" && platform == Platform::MacOs {
                lines.clear();
            }
            lines.push(check);
            // `allow-compression` comes first, the others in the order of the table.
            lines.sort_by_key(|line| (line[0] != "allow-compression", line[0].to_owned()));
            assert_eq!(
                config(&spec, platform),
                expected(&lines, &[]),
                "{name} {value}"
            );
        }
    }
}

#[test]
fn the_whole_data_of_a_simple_profile() {
    let mut all: Vec<_> = plugin(&spec()).unwrap().data.into_iter().collect();
    all.sort();
    assert_eq!(
        all,
        rows(&[
            ("ca", "/run/x/ca"),
            ("challenge-response-flags", "2"),
            ("connection-type", "password"),
            ("password-flags", "2"),
            ("remote", "vpn.invalid:1194:udp"),
            ("remote-cert-tls", "server"),
            ("username", "alice"),
        ])
    );
}

#[test]
fn servers_keep_their_protocol_and_order() {
    let list = [
        ("vpn.invalid", 1194, Proto::Udp),
        ("2001:db8::1", 443, Proto::Tcp),
        ("192.0.2.1", 1, Proto::Tcp6),
        ("a.invalid", 2, Proto::Udp4),
        ("b.invalid", 3, Proto::Tcp4),
        ("c.invalid", 65535, Proto::Udp6),
    ];
    let remotes = |keep: &dyn Fn(Proto) -> bool| {
        with(|s| {
            s.remotes = list
                .iter()
                .filter(|(_, _, proto)| keep(*proto))
                .map(|(host, port, proto)| Remote {
                    host: (*host).into(),
                    port: *port,
                    proto: *proto,
                })
                .collect();
        })
    };
    let all = remotes(&|_| true);
    assert_eq!(
        data(&all),
        rows(&[(
            "remote",
            "vpn.invalid:1194:udp, [2001:db8::1]:443:tcp, 192.0.2.1:1:tcp6, \
             a.invalid:2:udp4, b.invalid:3:tcp4, c.invalid:65535:udp6"
        )])
    );
    assert_eq!(
        data(&remotes(&is_tcp)),
        rows(&[
            ("proto-tcp", "yes"),
            (
                "remote",
                "[2001:db8::1]:443:tcp, 192.0.2.1:1:tcp6, b.invalid:3:tcp4"
            ),
        ])
    );
    let lines: Vec<_> = config(&all, Platform::MacOs)
        .into_iter()
        .filter(|line| line[0] == "remote")
        .collect();
    assert_eq!(
        lines,
        [
            names(&["remote", "vpn.invalid", "1194", "udp"]),
            names(&["remote", "2001:db8::1", "443", "tcp-client"]),
            names(&["remote", "192.0.2.1", "1", "tcp6-client"]),
            names(&["remote", "a.invalid", "2", "udp4"]),
            names(&["remote", "b.invalid", "3", "tcp4-client"]),
            names(&["remote", "c.invalid", "65535", "udp6"]),
        ]
    );
}

#[test]
fn sign_in_and_material_reach_both() {
    let get = |needs: &[&str], password| {
        let spec = with(|s| {
            s.needs = names(needs);
            s.password = password;
        });
        let mut data = plugin(&spec).unwrap().data;
        data.retain(|key, _| !["remote", "remote-cert-tls"].contains(&key.as_str()));
        let mut data: Vec<_> = data.into_iter().collect();
        data.sort();
        let config = config(&spec, Platform::Windows);
        assert_eq!(config.contains(&names(&["auth-user-pass"])), password);
        let blocks: Vec<_> = config
            .into_iter()
            .filter(|line| line[0].starts_with('<'))
            .collect();
        (data, blocks)
    };
    let block = |tag: &str, kind| vec![format!("<{tag}>"), sample(kind)];

    let (data, blocks) = get(
        &["ca", "cert", "crl", "extra-certs", "key", "tls-auth"],
        true,
    );
    assert_eq!(
        data,
        rows(&[
            ("ca", "/run/x/ca"),
            ("cert", "/run/x/cert"),
            ("cert-pass-flags", "2"),
            ("challenge-response-flags", "2"),
            ("connection-type", "password-tls"),
            ("crl-verify-file", "/run/x/crl"),
            ("extra-certs", "/run/x/extra-certs"),
            ("key", "/run/x/key"),
            ("password-flags", "2"),
            ("ta", "/run/x/tls-auth"),
            ("username", "alice"),
        ])
    );
    assert_eq!(
        blocks,
        [
            block("ca", Material::Ca),
            block("cert", Material::Cert),
            block("key", Material::Key),
            block("extra-certs", Material::ExtraCerts),
            block("crl-verify", Material::Crl),
            block("tls-auth", Material::TlsAuth),
        ]
    );
    // Without a password there is no username either.
    for (tls, kind) in [
        ("tls-crypt", Material::TlsCrypt),
        ("tls-crypt-v2", Material::TlsCryptV2),
    ] {
        let (data, blocks) = get(&["ca", "pkcs12", tls], false);
        let path = format!("/run/x/{tls}");
        assert_eq!(
            data,
            rows(&[
                ("ca", "/run/x/ca"),
                ("cert", "/run/x/pkcs12"),
                ("cert-pass-flags", "2"),
                ("connection-type", "tls"),
                ("key", "/run/x/pkcs12"),
                (tls, &path),
            ])
        );
        assert_eq!(
            blocks,
            [
                block("ca", Material::Ca),
                block("pkcs12", Material::Pkcs12),
                block(tls, kind),
            ]
        );
    }
    let (data, _) = get(&["pkcs12"], false);
    assert!(data.contains(&("ca".into(), "/run/x/pkcs12".into())));
}

#[test]
fn routing_on_every_platform() {
    for (routing, never_default) in [
        (Routing::All, false),
        (Routing::VpnOnly, true),
        (Routing::Server, false),
    ] {
        let ip = plugin(&with(|s| s.routing = routing)).unwrap().ip;
        for family in [ip.ipv4, ip.ipv6] {
            assert_eq!(family.never_default, never_default);
            assert!(!family.ignore_auto_routes);
        }
    }
    let check: &[&str] = &["remote-cert-tls", "server"];
    let filter: &[&str] = &["pull-filter", "ignore", "redirect-gateway"];
    type Case<'a> = (Routing, Option<&'a str>, &'a [&'a [&'a str]]);
    let cases: &[Case] = &[
        (Routing::All, None, &[&["redirect-gateway", "def1"]]),
        (Routing::All, Some("def1"), &[&["redirect-gateway", "def1"]]),
        (
            Routing::All,
            Some("autolocal def1 bypass-dhcp ipv6 !ipv4"),
            &[&[
                "redirect-gateway",
                "def1",
                "autolocal",
                "bypass-dhcp",
                "ipv6",
                "!ipv4",
            ]],
        ),
        (Routing::VpnOnly, None, &[filter]),
        (Routing::VpnOnly, Some("def1"), &[filter]),
        (Routing::Server, None, &[]),
        (Routing::Server, Some("def1"), &[]),
    ];
    for (routing, flags, lines) in cases {
        let spec = with(|s| {
            s.routing = *routing;
            if let Some(flags) = flags {
                s.options.insert("redirect-gateway".into(), (*flags).into());
            }
        });
        for platform in BOTH {
            assert_eq!(config(&spec, platform), expected(&[check], lines));
        }
    }
}

#[test]
fn routes_name_servers_and_domains() {
    let spec = with(|s| {
        s.routes = names(&["10.0.0.0/8", "0.0.0.0/0", "192.0.2.1/32", "fd00::/8"]);
        s.dns = names(&["192.0.2.53", "2001:db8::53"]);
        s.domains = names(&["corp.invalid", "lab.invalid"]);
        s.options.insert("route-nopull".into(), "yes".into());
    });
    let ip = plugin(&spec).unwrap().ip;
    let family = |routes: &[(&str, u8)], dns: &str| IpFamily {
        never_default: false,
        ignore_auto_routes: true,
        routes: routes
            .iter()
            .map(|(a, p)| (a.parse().unwrap(), *p))
            .collect(),
        dns: vec![dns.parse().unwrap()],
        dns_search: names(&["corp.invalid", "lab.invalid"]),
    };
    let v4 = [("10.0.0.0", 8), ("0.0.0.0", 0), ("192.0.2.1", 32)];
    assert!(ip.ipv4 == family(&v4, "192.0.2.53"));
    assert!(ip.ipv6 == family(&[("fd00::", 8)], "2001:db8::53"));
    for platform in BOTH {
        assert_eq!(
            config(&spec, platform),
            expected(
                &[&["remote-cert-tls", "server"], &["route-nopull"]],
                &[
                    &["route", "10.0.0.0", "255.0.0.0"],
                    &["route", "0.0.0.0", "0.0.0.0"],
                    &["route", "192.0.2.1", "255.255.255.255"],
                    &["route-ipv6", "fd00::/8"],
                    &["dhcp-option", "DNS", "192.0.2.53"],
                    &["dhcp-option", "DNS6", "2001:db8::53"],
                    &["dhcp-option", "DOMAIN-SEARCH", "corp.invalid"],
                    &["dhcp-option", "DOMAIN-SEARCH", "lab.invalid"],
                ]
            )
        );
    }
    let many = with(|s| s.domains = vec!["a.invalid".into(); SEARCH_MAX + 1]);
    assert_eq!(
        configuration(&many, &bundle(), Platform::Windows).unwrap_err(),
        OptionsError::TooLong("dhcp-option DOMAIN")
    );
    assert_eq!(plugin(&many).unwrap().ip.ipv4.dns_search.len(), 11);
}

#[test]
fn text_cannot_add_a_directive() {
    let nasty = [
        r#"" plugin evil.so "#,
        r#"a" # \"#,
        r#"\"#,
        r#"\\" \n plugin x"#,
        "'x' ; plugin x",
        r"line\nplugin x",
        "</ca> <ca> \u{2028}plugin x \u{fc}",
        "<ca>",
        "#x",
    ];
    for text in nasty {
        for (echo, concat) in [(true, false), (false, true)] {
            let spec = with(|s| {
                s.challenge = Some(Challenge {
                    text: text.into(),
                    echo,
                    concat,
                });
                s.options.insert(
                    "verify-x509-name".into(),
                    format!("subject:{text}").trim().into(),
                );
            });
            let mut challenge = vec!["static-challenge", text, if echo { "1" } else { "0" }];
            if concat {
                challenge.push("concat");
            }
            let name = ["verify-x509-name", text.trim(), "subject"];
            for platform in BOTH {
                assert_eq!(
                    config(&spec, platform),
                    expected(&[&challenge, &["remote-cert-tls", "server"], &name], &[])
                );
            }
            // The plugin takes everything after the first colon as it is.
            assert_eq!(
                plugin(&spec).unwrap().data["verify-x509-name"],
                format!("subject:{}", text.trim())
            );
        }
    }
    for text in ["a\nplugin x", "a\rplugin x", "a\0b", "a\u{85}b", "a\tb"] {
        let challenge = with(|s| {
            s.challenge = Some(Challenge {
                text: text.into(),
                echo: true,
                concat: false,
            });
        });
        let name = option("verify-x509-name", &format!("name:{text}"));
        for (spec, field) in [(challenge, "static-challenge"), (name, "verify-x509-name")] {
            let error = OptionsError::Invalid(field);
            assert_eq!(
                configuration(&spec, &bundle(), Platform::Windows).unwrap_err(),
                error
            );
            assert_eq!(plugin(&spec).unwrap_err(), error);
        }
        // Also without the check of the profile.
        let mut lines = Lines(String::new());
        assert_eq!(
            lines.add("remote", &[text]),
            Err(OptionsError::Invalid("remote"))
        );
    }
}

#[test]
fn lines_stay_within_the_limit_of_openvpn() {
    // `cipher ` and the value.
    let config = |len: usize| {
        let spec = option("cipher", &"A".repeat(len));
        configuration(&spec, &bundle(), Platform::Windows)
    };
    read(&config(LINE_MAX - 7).unwrap());
    assert_eq!(
        config(LINE_MAX - 6).unwrap_err(),
        OptionsError::TooLong("cipher")
    );
}

#[test]
fn material_cannot_close_its_block() {
    let all = [
        (&["ca", "cert", "crl", "extra-certs", "key", "tls-auth"][..]),
        &["pkcs12", "tls-crypt"],
        &["ca", "tls-crypt-v2"],
    ];
    for kind in Material::ALL {
        let needs = *all.iter().find(|n| n.contains(&kind.name())).unwrap();
        let spec = with(|s| s.needs = names(needs));
        let clean = config(&spec, Platform::Windows);
        let text = sample(kind);
        let tag = match kind {
            Material::Crl => "crl-verify",
            _ => kind.name(),
        };
        for smuggled in [
            "</ca>\nplugin evil.so\n<ca>\n".into(),
            "</key>\nplugin evil.so\n<key>\n".into(),
            "</tls-crypt>\nplugin evil.so\n<tls-crypt>\n".into(),
            format!("</{tag}>\nplugin evil.so\n<{tag}>\n"),
            "\nplugin evil.so\n".to_owned(),
        ] {
            for at in [0, text.find('\n').unwrap() + 1, text.len()] {
                let mut input = text.clone();
                input.insert_str(at, &smuggled);
                let mut bundle = bundle();
                bundle.remove(kind);
                let added = bundle.insert(kind, input.as_bytes());
                let config = configuration(&spec, &bundle, Platform::Windows);
                if added.is_ok() {
                    // A plain line around the envelope is a comment and is dropped.
                    assert!(!smuggled.contains('<'));
                    assert_eq!(read(&config.unwrap()), clean);
                } else {
                    assert_eq!(config.unwrap_err(), OptionsError::MaterialMissing(kind));
                }
            }
        }
    }
}

#[test]
fn an_old_plugin_loses_only_the_fallback() {
    // As plugin 1.10.2.
    let old = |key: &str| {
        ![
            "data-ciphers-fallback",
            "x-dynamic-challenge",
            "challenge-response-flags",
        ]
        .contains(&key)
    };
    let spec = option("data-ciphers-fallback", "AES-256-CBC");
    let data = plugin_options(&spec, Some("alice"), &files(), &old)
        .unwrap()
        .data;
    assert!(!data.contains_key("data-ciphers-fallback"));
    assert!(!data.contains_key("challenge-response-flags"));

    // Every other key we send is needed.
    let spec = with(|s| {
        s.needs = names(&["ca", "cert", "crl", "extra-certs", "key", "tls-crypt-v2"]);
        s.remotes[0].proto = Proto::Tcp;
        for (name, value) in [
            ("compress", "lz4"),
            ("reneg-sec", "0"),
            ("data-ciphers-fallback", "AES-256-CBC"),
        ] {
            s.options.insert(name.into(), value.into());
        }
    });
    for key in plugin(&spec).unwrap().data.into_keys() {
        let result = plugin_options(&spec, Some("alice"), &files(), &|name| name != key);
        if key == "data-ciphers-fallback" {
            assert!(!result.unwrap().data.contains_key(&key));
        } else {
            match result {
                Err(OptionsError::PluginOutdated(name)) => assert_eq!(name, key),
                _ => panic!("{key} was sent or left out"),
            }
        }
    }
}

#[test]
fn unusable_input_is_refused_without_repeating_it() {
    let refused = |spec: &OpenVpnSpec, user, files: &BTreeMap<_, _>| {
        plugin_options(spec, user, files, &|_| true).unwrap_err()
    };
    let long = "a".repeat(USERNAME_MAX + 1);
    for user in [None, Some(""), Some("a\nb"), Some(long.as_str())] {
        assert_eq!(refused(&spec(), user, &files()), OptionsError::Username);
    }
    let missing = OptionsError::MaterialMissing(Material::Ca);
    assert_eq!(refused(&spec(), Some("a"), &BTreeMap::new()), missing);
    assert_eq!(
        configuration(&spec(), &Bundle::new(), Platform::MacOs).unwrap_err(),
        missing
    );
    for path in ["ca.pem", "", "/a\\b", "/a\nb"] {
        let files = BTreeMap::from([(Material::Ca, path.into())]);
        let error = refused(&spec(), Some("a"), &files);
        assert_eq!(error, OptionsError::FilePath(Material::Ca));
    }
    for (change, field) in [
        (
            (|s| s.remotes[0].host = "x\nplugin y".into()) as fn(&mut OpenVpnSpec),
            "remote",
        ),
        (|s| s.options.clear(), "remote-cert-tls"),
        (|s| s.needs.clear(), "ca"),
        (
            |s| {
                s.options.insert("plugin".into(), "secret.so".into());
            },
            "option",
        ),
    ] {
        let spec = with(change);
        let error = OptionsError::Invalid(field);
        assert_eq!(refused(&spec, Some("a"), &files()), error);
        assert_eq!(
            configuration(&spec, &bundle(), Platform::Windows).unwrap_err(),
            error
        );
        assert_eq!(
            error.to_string(),
            format!("The VPN profile is not valid: {field}.")
        );
    }
}

#[test]
fn static_challenge_passwords() {
    let mut challenge = Challenge {
        text: "Code\u{202e}\nfrom \"your\" app".into(),
        echo: false,
        concat: false,
    };
    assert_eq!(challenge_text(&challenge), "Code from \"your\" app");
    let make = |c: &Challenge, password, code| static_challenge_password(c, password, code);
    assert_eq!(
        *make(&challenge, "p\u{e4}:ss", "123456").unwrap(),
        "SCRV1:cMOkOnNz:MTIzNDU2"
    );
    challenge.concat = true;
    assert_eq!(
        *make(&challenge, "p\u{e4}:ss", "123456").unwrap(),
        "p\u{e4}:ss123456"
    );
    let long = "x".repeat(ANSWER_MAX + 1);
    for bad in ["", "a\nb", "\0", &long] {
        for (password, code) in [(bad, "1"), ("1", bad)] {
            assert_eq!(
                make(&challenge, password, code).unwrap_err(),
                OptionsError::Answer
            );
        }
    }
}

#[test]
fn dynamic_challenges() {
    let parsed =
        DynamicChallenge::parse("CRV1:R,E:Om01u7Fh4:YWxpY2U=:Enter \u{1b}token: \u{202e}PIN\t!")
            .unwrap();
    assert_eq!(parsed.username, "alice");
    assert_eq!(parsed.text, "Enter token: PIN !");
    assert!(parsed.echo && parsed.required);
    assert_eq!(*parsed.password("12:34").unwrap(), "CRV1::Om01u7Fh4::12:34");
    for bad in ["", "1\n2", &"x".repeat(ANSWER_MAX + 1)] {
        assert_eq!(parsed.password(bad).unwrap_err(), OptionsError::Answer);
    }
    let message = DynamicChallenge::parse("CRV1::s:YWxpY2U=:").unwrap();
    assert!(!message.echo && !message.required && message.text.is_empty());
    assert_eq!(*message.password("").unwrap(), "CRV1::s::");

    let long_state = format!("CRV1:R:{}:YQ==:x", "s".repeat(ANSWER_MAX + 1));
    let long = format!("CRV1:R:s:YQ==:{}", "x".repeat(MESSAGE_MAX));
    for bad in [
        "",
        "CRV1",
        "CRV1:R:s:YQ==",
        "CRV2:R:s:YQ==:x",
        "SCRV1:R:s:YQ==:x",
        "CRV1:R::YQ==:x",
        "CRV1:R:s::x",
        "CRV1:R:s\n:YQ==:x",
        "CRV1:R:s:YQ:x",
        "CRV1:R:s:/w==:x",
        "CRV1:R:s:CgA=:x",
        &long_state,
        &long,
    ] {
        assert_eq!(
            DynamicChallenge::parse(bad).unwrap_err(),
            OptionsError::Challenge
        );
    }
}

#[test]
fn challenge_passwords_fit_the_management_interface() {
    let too_long = OptionsError::TooLong("password");
    let mut challenge = Challenge {
        text: "Code".into(),
        echo: false,
        concat: true,
    };
    let make = |c: &Challenge, password: usize, code: usize| {
        static_challenge_password(c, &"p".repeat(password), &"1".repeat(code))
    };
    assert_eq!(make(&challenge, 250, 6).unwrap().len(), 256);
    assert_eq!(make(&challenge, 251, 6).unwrap_err(), too_long);
    assert_eq!(make(&challenge, 250, 7).unwrap_err(), too_long);

    // Base64 grows in steps of four, so the lengths around the limit are 255 and 259.
    challenge.concat = false;
    assert_eq!(make(&challenge, 180, 6).unwrap().len(), 255);
    assert_eq!(make(&challenge, 181, 6).unwrap_err(), too_long);
    assert_eq!(make(&challenge, 180, 7).unwrap_err(), too_long);

    let parse = |flags: &str, state: usize| {
        let state = "s".repeat(state);
        DynamicChallenge::parse(&format!("CRV1:{flags}:{state}:YWxpY2U=:Code"))
    };
    let challenge = parse("R", 242).unwrap();
    assert_eq!(challenge.password("123456").unwrap().len(), 256);
    assert_eq!(challenge.password("1234567").unwrap_err(), too_long);
    // Refused at once if there is no room for a code, or for the reply without one.
    for (flags, state) in [("R", 247), ("", 248)] {
        assert!(parse(flags, state).is_ok());
        assert_eq!(parse(flags, state + 1).unwrap_err(), too_long);
    }
    assert_eq!(too_long.to_string(), "Too long for OpenVPN: password.");
}

#[test]
fn no_secret_or_profile_text_is_printed() {
    let spec = with(|s| {
        s.needs = names(&["ca", "cert", "key"]);
        s.challenge = Some(Challenge {
            text: "Code".into(),
            echo: false,
            concat: false,
        });
    });
    let options = plugin(&spec).unwrap();
    // Flags are the only trace of the three secrets.
    for secret in ["password", "cert-pass", "challenge-response"] {
        assert!(!options.data.contains_key(secret));
        assert_eq!(options.data[&format!("{secret}-flags")], "2");
    }
    let state = "synthetic-State";
    let challenge = format!("CRV1:R:{state}:YWxpY2U=:synthetic-Text");
    let challenge = DynamicChallenge::parse(&challenge).unwrap();
    let mut printed = format!(
        "{options:?} {:?} {:?} {challenge:?}",
        options.ip, options.ip.ipv4
    );
    for error in [
        static_challenge_password(
            spec.challenge.as_ref().unwrap(),
            PASSWORD,
            &format!("{CODE}\n"),
        )
        .unwrap_err(),
        static_challenge_password(
            spec.challenge.as_ref().unwrap(),
            &format!("{PASSWORD}\0"),
            CODE,
        )
        .unwrap_err(),
        challenge.password(&format!("{CODE}\n")).unwrap_err(),
        DynamicChallenge::parse(&format!("CRV1:R:{state}\n:YQ==:x")).unwrap_err(),
        plugin_options(&spec, Some("alice\n"), &files(), &|_| true).unwrap_err(),
    ] {
        printed += &format!("{error} {error:?}");
    }
    for text in ["synthetic", "alice", "/run", "invalid"] {
        assert!(!printed.contains(text), "{text}");
    }
}
