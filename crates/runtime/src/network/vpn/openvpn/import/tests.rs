use super::*;
use rs_termix_core::openvpn::{MAX_OPTION_BYTES, OPTIONS};

/// Stands for any secret. Its letters are valid Base64, a valid word and a valid name.
const MARKER: &str = "MarkerSecretZq7";

fn pem(label: &str, body: &str) -> String {
    format!("-----BEGIN {label}-----\n{body}\n-----END {label}-----\n")
}
fn certificate() -> String {
    pem("CERTIFICATE", "MAMCAQE=")
}
fn key() -> String {
    pem("PRIVATE KEY", "MAMCAQI=")
}
fn static_key() -> String {
    let body = "0123456789abcdef0123456789abcdef\n".repeat(16);
    pem("OpenVPN Static key V1", body.trim_end())
}
fn block(name: &str, content: &str) -> String {
    format!("<{name}>\n{content}</{name}>\n")
}
fn ca() -> String {
    block("ca", &certificate())
}
/// A profile that can be saved, without a server check.
fn unchecked(more: &str) -> String {
    format!(
        "client\nremote vpn.invalid 1194 udp\nauth-user-pass\n{}{more}",
        ca()
    )
}
/// The same with a server check. `more` starts at line [`FIRST`].
fn with(more: &str) -> String {
    let text = unchecked(&format!("remote-cert-tls server\n{more}"));
    assert!(more.is_empty() || text.lines().nth(FIRST as usize - 1) == more.lines().next());
    text
}
const FIRST: u32 = 10;

fn file(text: &str) -> ImportFile {
    ImportFile {
        name: "Work.ovpn".into(),
        text: Zeroizing::new(text.into()),
        files: Vec::new(),
        skip_unknown: false,
    }
}
fn attachment(name: &str, data: &[u8]) -> Attachment {
    Attachment {
        name: name.into(),
        data: Zeroizing::new(data.to_vec()),
    }
}
fn on(text: &str, platform: Platform) -> Imported {
    import_on(&file(text), platform).expect("a profile")
}
fn read(text: &str) -> Imported {
    on(text, Platform::Windows)
}
fn good(text: &str) -> Imported {
    let imported = read(text);
    assert_eq!(imported.review.problems, [], "{text}");
    assert_eq!(imported.review.unknown, [], "{text}");
    assert_eq!(imported.review.missing, []);
    imported.spec.validate().unwrap();
    imported
}
fn error(text: &str) -> ImportError {
    import(&file(text)).expect_err("an error")
}
fn line(line: u32, directive: &str, text: &'static str) -> Line {
    Line {
        line,
        directive: directive.into(),
        text,
    }
}
/// The only problem of a profile with these lines.
fn problem(more: &str) -> Line {
    let review = read(&with(more)).review;
    assert_eq!(review.problems.len(), 1, "{more}: {:?}", review.problems);
    review.problems[0].clone()
}
fn option(more: &str, name: &str) -> Option<String> {
    good(&with(more)).spec.options.get(name).cloned()
}

#[test]
fn a_small_profile_is_complete() {
    let imported = good(&with(""));
    assert_eq!(imported.name, "Work");
    assert_eq!(imported.spec.remotes.len(), 1);
    assert_eq!(imported.spec.needs, ["ca"]);
    assert!(imported.spec.password && !imported.spec.unchecked);
    assert_eq!(
        imported.material.get(Material::Ca),
        Some(certificate().as_bytes())
    );
    let review = imported.review;
    assert_eq!(review.servers, ["vpn.invalid:1194 (UDP)"]);
    assert_eq!(review.sign_in, ["Username and password"]);
    assert_eq!(review.routing, ["Let the server decide"]);
    assert_eq!(review.included, [Material::Ca]);
    assert!(review.warnings.is_empty() && review.refused.is_empty() && review.ignored.is_empty());
    // The public entry point is the same function for this system.
    assert_eq!(
        import(&file(&with(""))).ok().unwrap().spec.routing,
        on(&with(""), HERE).spec.routing
    );
}

#[test]
fn names_come_from_the_file_name() {
    for (given, name) in [
        ("Work.ovpn", "Work"),
        ("C:\\Users\\x\\Home Office.OVPN", "Home Office"),
        ("/tmp/a.b.conf", "a.b"),
        ("plain", "plain"),
        (".ovpn", "vpn.invalid"),
        ("", "vpn.invalid"),
        ("a\nb.ovpn", "vpn.invalid"),
    ] {
        let mut f = file(&with(""));
        f.name = given.into();
        assert_eq!(import(&f).ok().unwrap().name, name);
    }
    let mut f = file(&with(""));
    f.name = format!("{}.ovpn", "\u{e4}".repeat(80));
    assert_eq!(import(&f).ok().unwrap().name, "\u{e4}".repeat(50));
}

#[test]
fn implied_directives_are_dropped_silently() {
    for text in [
        "client",
        "tls-client",
        "pull",
        "dev tun",
        "dev tun0",
        "dev-type tun",
        "nobind",
        "persist-key",
        "persist-tun",
        "resolv-retry infinite",
        "auth-nocache",
        "verb 3",
        "mute 20",
        "mute-replay-warnings",
        "topology subnet",
        "auth-retry nointeract",
        "script-security 3",
        "explicit-exit-notify 1",
        "setenv FORWARD_COMPATIBLE 1",
        "setenv CLIENT_CERT 0",
        "setenv opt future-option 1",
        "ignore-unknown-option future-option",
        "mssfix",
    ] {
        let plain = good(&with(""));
        let review = good(&with(text)).review;
        assert_eq!(
            serde_json::to_value(&review).unwrap(),
            serde_json::to_value(&plain.review).unwrap(),
            "{text}"
        );
        assert!(good(&with(text)).spec == plain.spec, "{text}");
    }
}

#[test]
fn ignored_and_refused_directives_are_listed_and_do_not_block() {
    for text in [
        "user nobody",
        "group nogroup",
        "sndbuf 0",
        "rcvbuf 0",
        "fast-io",
        "txqueuelen 1000",
        "status s.log",
        "log l.log",
        "log-append l.log",
        "register-dns",
        "ip-win32 dynamic",
        "route-method exe",
        "route-delay 5",
        "route-metric 1",
        "route-gateway dhcp",
        "inactive 3600",
        "hand-window 60",
        "replay-window 64",
        "push-peer-info",
        "setenv UV_ID x",
        "tun-mtu-extra 32",
        "ping-timer-rem",
        "connect-retry 2",
        "connect-retry-max 3",
        "allow-compression no",
        "dhcp-option WINS 192.0.2.1",
    ] {
        let name = text.split(' ').next().unwrap();
        let review = good(&with(text)).review;
        assert_eq!(review.ignored, [line(FIRST, name, IGNORED)]);
        assert!(can_save(&file(""), &review));
    }
    for (names, text) in [
        (HOOKS, HOOK),
        (PROCESS, REFUSED),
        (
            &[
                "management",
                "management-client",
                "management-query-passwords",
            ][..],
            REFUSED,
        ),
    ] {
        for name in names {
            let imported = good(&with(&format!("{name} /etc/{MARKER}")));
            assert_eq!(imported.review.refused, [line(FIRST, name, text)]);
            assert!(can_save(&file(""), &imported.review));
        }
    }
    assert_eq!(HOOKS.len(), 8);
}

#[test]
fn unsupported_directives_block() {
    for (text, shown) in [
        ("plugin x.so", PROGRAM),
        ("tls-verify x", PROGRAM),
        ("config other", UNSUPPORTED),
        ("engine x", PROGRAM),
        ("providers x", PROGRAM),
        ("pkcs11-id x", PROGRAM),
        ("pkcs11-providers x", PROGRAM),
        ("cryptoapicert x", PROGRAM),
        ("management-external-key", PROGRAM),
        ("management-external-cert x", PROGRAM),
        ("iproute x", PROGRAM),
        ("auth-user-pass-verify x via-env", PROGRAM),
        ("dev tap", TAP),
        ("dev tap0", TAP),
        ("dev-type tap", TAP),
        ("dev x", INVALID),
        ("secret static.key", STATIC_KEY),
        ("mode server", UNSUPPORTED),
        ("server 192.0.2.0 255.255.255.0", UNSUPPORTED),
        ("server-ipv6 2001:db8::/64", UNSUPPORTED),
        ("server-bridge", UNSUPPORTED),
        ("tls-server", UNSUPPORTED),
        ("http-proxy proxy.invalid 80", PROXY),
        ("socks-proxy proxy.invalid", PROXY),
        ("peer-fingerprint AA", UNSUPPORTED),
        ("verify-hash AA", UNSUPPORTED),
        ("pull-filter ignore route", UNSUPPORTED),
        ("cipher none", NO_PROTECTION),
        ("auth none", NO_PROTECTION),
        ("setenv opt plugin x.so", PROGRAM),
        ("--plugin x.so", PROGRAM),
        ("\"plugin\" x.so", PROGRAM),
    ] {
        let found = problem(text);
        assert_eq!((found.line, found.text), (FIRST, shown), "{text}");
        let review = read(&with(text)).review;
        let mut skipping = file("");
        skipping.skip_unknown = true;
        assert!(!can_save(&skipping, &review));
    }
    for (name, text) in [
        ("plugin", PROGRAM),
        ("secret", STATIC_KEY),
        ("pull-filter", UNSUPPORTED),
    ] {
        assert_eq!(
            read(&with(&block(name, "x\n"))).review.problems,
            [line(FIRST, name, text)]
        );
    }
}

#[test]
fn unknown_directives_block_until_skipped() {
    for (text, name) in [
        ("lport 0", "lport"),
        ("setenv PUSH_PEER_INFO", "setenv"),
        ("setenv PATH /x", "setenv"),
        ("setenv", "setenv"),
        ("setenv opt", "setenv"),
        ("Remote x", "(not shown)"),
        ("0123456789abcdef0123456789abcdef", "(not shown)"),
        ("a0123456789abcdef", "(not shown)"),
        ("<extra>\nup x\n</extra>", "extra"),
        ("crl x", "crl"),
    ] {
        let imported = read(&with(text));
        assert_eq!(imported.review.unknown, [line(FIRST, name, UNKNOWN)]);
        assert_eq!(imported.review.problems, []);
        assert!(imported.review.refused.is_empty());
        let mut f = file(&with(text));
        assert!(!can_save(&f, &imported.review));
        f.skip_unknown = true;
        assert!(can_save(&f, &import(&f).ok().unwrap().review));
    }
}

#[test]
fn every_option_of_the_table_is_reachable() {
    let cases: &[(&str, &str, &str)] = &[
        ("auth SHA256", "auth", "SHA256"),
        ("block-outside-dns", "block-outside-dns", "yes"),
        ("cipher AES-256-GCM", "cipher", "AES-256-GCM"),
        ("comp-lzo", "comp-lzo", "yes"),
        ("comp-lzo no", "comp-lzo", "no"),
        ("comp-lzo adaptive", "comp-lzo", "adaptive"),
        ("compress", "compress", "yes"),
        ("compress lz4-v2", "compress", "lz4-v2"),
        ("connect-timeout 1", "connect-timeout", "1"),
        ("server-poll-timeout 120", "connect-timeout", "120"),
        (
            "data-ciphers AES-256-GCM:AES-128-GCM",
            "data-ciphers",
            "AES-256-GCM:AES-128-GCM",
        ),
        ("ncp-ciphers AES-256-GCM", "data-ciphers", "AES-256-GCM"),
        (
            "data-ciphers-fallback AES-256-CBC",
            "data-ciphers-fallback",
            "AES-256-CBC",
        ),
        ("float", "float", "yes"),
        ("fragment 1300", "fragment", "1300"),
        ("key-direction 1", "key-direction", "1"),
        ("mssfix 0", "mssfix", "0"),
        ("mssfix 1450", "mssfix", "1450"),
        ("ping 15", "ping", "15"),
        ("ping-exit 60", "ping-exit", "60"),
        ("ping-restart 0", "ping-restart", "0"),
        ("keepalive 10 60", "ping", "10"),
        ("keepalive 10 60", "ping-restart", "60"),
        (
            "redirect-gateway def1 bypass-dhcp",
            "redirect-gateway",
            "def1 bypass-dhcp",
        ),
        ("remote-cert-tls server", "remote-cert-tls", "server"),
        ("ns-cert-type server", "remote-cert-tls", "server"),
        ("remote-random", "remote-random", "yes"),
        ("remote-random-hostname", "remote-random-hostname", "yes"),
        ("reneg-sec 0", "reneg-sec", "0"),
        ("reneg-sec 86400", "reneg-sec", "86400"),
        ("route-nopull", "route-nopull", "yes"),
        (
            "tls-cipher TLS-ECDHE-RSA-WITH-AES-256-GCM-SHA384",
            "tls-cipher",
            "TLS-ECDHE-RSA-WITH-AES-256-GCM-SHA384",
        ),
        (
            "tls-ciphersuites TLS_AES_256_GCM_SHA384",
            "tls-ciphersuites",
            "TLS_AES_256_GCM_SHA384",
        ),
        (
            "tls-groups X25519:secp384r1",
            "tls-groups",
            "X25519:secp384r1",
        ),
        ("tls-version-max 1.3", "tls-version-max", "1.3"),
        ("tls-version-min 1.2", "tls-version-min", "1.2"),
        ("tls-version-min 1.3 or-highest", "tls-version-min", "1.3"),
        (
            "setenv opt tls-version-min 1.2 or-highest",
            "tls-version-min",
            "1.2",
        ),
        ("tun-mtu 1500", "tun-mtu", "1500"),
        (
            "verify-x509-name CN=vpn",
            "verify-x509-name",
            "subject:CN=vpn",
        ),
        (
            "verify-x509-name 'C=XX, CN=vpn' subject",
            "verify-x509-name",
            "subject:C=XX, CN=vpn",
        ),
        (
            "verify-x509-name \"vpn a\" name",
            "verify-x509-name",
            "name:vpn a",
        ),
        (
            "verify-x509-name vpn- name-prefix",
            "verify-x509-name",
            "name-prefix:vpn-",
        ),
    ];
    for (text, name, value) in cases {
        assert_eq!(option(text, name).as_deref(), Some(*value), "{text}");
    }
    for rule in OPTIONS {
        assert!(
            cases.iter().any(|case| case.1 == rule.name),
            "{}",
            rule.name
        );
    }
}

#[test]
fn invalid_values_of_accepted_directives_block() {
    let long = format!("auth {}", "A".repeat(MAX_OPTION_BYTES + 1));
    for text in [
        "remote",
        "remote -x",
        "remote a_b",
        "remote vpn.invalid 0",
        "remote vpn.invalid 65536",
        "remote vpn.invalid +1",
        "remote vpn.invalid 1 sctp",
        "remote vpn.invalid 1 udp x",
        "port",
        "port 0",
        "port 65536",
        "port x",
        "rport 1 2",
        "proto",
        "proto tcp-server",
        "proto udp x",
        "remote-random 1",
        "float x",
        "remote-random-hostname x",
        "route-nopull x",
        "block-outside-dns x",
        "remote-cert-tls client",
        "remote-cert-tls",
        "ns-cert-type client",
        "ns-cert-type",
        "verify-x509-name",
        "verify-x509-name -x name",
        "verify-x509-name x other",
        "verify-x509-name x name y",
        "cipher",
        "cipher A_B",
        "cipher A B",
        "data-ciphers ?AES-128-GCM",
        "tls-cipher DEFAULT:@SECLEVEL=0",
        "tls-cipher eNULL",
        "tls-ciphersuites TLS_SHA256_SHA256",
        "tls-groups a,b",
        "tls-version-min 1.4",
        "tls-version-min 1.2 x",
        "tls-version-min",
        "tls-version-max 1.4",
        "tls-version-max 1.2 or-highest",
        "key-direction 2",
        "key-direction bidirectional",
        "reneg-sec x",
        "reneg-sec -1",
        "reneg-sec 1 2",
        "reneg-sec 99999999999999",
        "ping 86401",
        "ping-exit x",
        "ping-restart",
        "keepalive 10",
        "keepalive 10 x",
        "keepalive 1 2 3",
        "connect-timeout 0",
        "connect-timeout 121",
        "server-poll-timeout 121",
        "server-poll-timeout",
        "tun-mtu 575",
        "tun-mtu 9001",
        "tun-mtu 0",
        "mssfix 575",
        "mssfix 1400 mtu",
        "fragment 0",
        "fragment",
        "comp-lzo asym",
        "comp-lzo yes no",
        "compress yes",
        "compress migrate",
        "compress zstd",
        "redirect-gateway other",
        "redirect-gateway def1 up",
        "route",
        "route vpn.invalid",
        "route 192.0.2.0 255.0.255.0",
        "route 192.0.2.0 255.255.255.0 net_gateway",
        "route 192.0.2.0 255.255.255.0 vpn_gateway 5",
        "route 192.0.2.0/24",
        "route-ipv6",
        "route-ipv6 ::/129",
        "route-ipv6 ::/+1",
        "route-ipv6 192.0.2.0/24",
        "route-ipv6 2001:db8::/32 2001:db8::1",
        "dhcp-option",
        "dhcp-option DNS",
        "dhcp-option DNS dns.invalid",
        "dhcp-option DNS 192.0.2.1 x",
        "dhcp-option DOMAIN a_b",
        "dhcp-option DOMAIN 192.0.2.1",
        "static-challenge",
        "static-challenge Code",
        "static-challenge Code 2",
        "static-challenge Code 1 other",
        "static-challenge \"\" 1",
        "auth-user-pass a b",
        "auth-user-pass /",
        "auth-user-pass ..",
        "ca",
        "ca a b",
        "ca /tmp/",
        "ca [inline]x\\ y z",
        "tls-auth ta.key 2",
        "tls-auth [inline]",
        "crl-verify dir dir",
        "dev",
        "dev-type x",
        &long,
    ] {
        let name = text.split(' ').next().unwrap();
        let mut review = read(&with(text)).review;
        // The profile's own block is still there for `ca`.
        review.missing.clear();
        assert_eq!(review.problems, [line(FIRST, name, INVALID)], "{text}");
        assert!(!can_save(&file(""), &review));
    }
    assert_eq!(
        problem("tls-version-max 1.1"),
        line(FIRST, "tls-version-max", OLD_TLS)
    );
    assert_eq!(
        problem("tls-version-min 1.3\ntls-version-max 1.2"),
        line(0, "tls-version-max", INVALID)
    );
}

#[test]
fn unprotected_algorithms_block_in_every_position() {
    for name in [
        "cipher",
        "auth",
        "data-ciphers",
        "ncp-ciphers",
        "data-ciphers-fallback",
        "tls-cipher",
        "tls-ciphersuites",
        "tls-groups",
    ] {
        for value in ["none", "NONE", "None", "X:none", "none:X", "X:NONE:Y"] {
            assert_eq!(
                problem(&format!("{name} {value}")),
                line(FIRST, name, NO_PROTECTION)
            );
        }
        for value in ["X::Y", ":X", "X:", "NULL", "X:null"] {
            assert_eq!(
                problem(&format!("{name} {value}")),
                line(FIRST, name, INVALID)
            );
        }
    }
}

#[test]
fn old_tls_versions_are_raised() {
    for value in ["1.0", "1.1", "1.0 or-highest"] {
        let imported = good(&with(&format!(
            "tls-version-min {value}\nsetenv opt tls-version-min {value}"
        )));
        assert_eq!(imported.spec.options["tls-version-min"], "1.2");
        assert_eq!(imported.review.warnings, [OLD_TLS]);
    }
}

#[test]
fn long_renegotiation_times_are_shortened_visibly() {
    let imported = good(&with("reneg-sec 604800"));
    assert_eq!(imported.spec.options["reneg-sec"], "86400");
    assert_eq!(imported.review.ignored, [line(FIRST, "reneg-sec", RENEG)]);
}

#[test]
fn server_check() {
    for check in [
        "remote-cert-tls server",
        "ns-cert-type server",
        "verify-x509-name vpn name",
    ] {
        let mut imported = good(&unchecked(check));
        assert!(imported.review.warnings.is_empty());
        let options = imported.spec.options.clone();
        imported.require_server_certificate(false);
        assert!(!imported.spec.unchecked && imported.spec.options == options);
    }
    let mut imported = good(&unchecked(""));
    assert_eq!(imported.review.warnings, [NO_SERVER_CHECK]);
    assert!(!imported.spec.unchecked && imported.spec.checks_server());
    imported.require_server_certificate(false);
    assert!(imported.spec.unchecked && !imported.spec.checks_server());
    imported.spec.validate().unwrap();
    imported.require_server_certificate(true);
    assert!(!imported.spec.unchecked && imported.spec.checks_server());
    imported.spec.validate().unwrap();
}

#[test]
fn routing_is_preselected_for_each_system() {
    for (platform, plain) in [
        (Platform::Linux, Routing::All),
        (Platform::Windows, Routing::Server),
        (Platform::Macos, Routing::Server),
    ] {
        assert!(on(&with(""), platform).spec.routing == plain);
        for text in ["redirect-gateway", "redirect-gateway def1"] {
            assert!(on(&with(text), platform).spec.routing == Routing::All);
        }
        let dns = on(&with("block-outside-dns"), platform);
        let windows = platform == Platform::Windows;
        assert_eq!(dns.spec.options.contains_key("block-outside-dns"), windows);
        let ignored = [line(FIRST, "block-outside-dns", WINDOWS_ONLY)];
        assert_eq!(dns.review.ignored, ignored[usize::from(windows)..]);
        for text in [
            "tls-groups X25519",
            "tls-ciphersuites TLS_AES_128_GCM_SHA256",
        ] {
            let imported = on(&with(text), platform);
            let name = text.split(' ').next().unwrap();
            assert!(imported.spec.options.contains_key(name));
            let expected = [line(FIRST, name, NOT_ON_LINUX)];
            let from = usize::from(platform != Platform::Linux);
            assert_eq!(imported.review.ignored, expected[from..]);
        }
    }
    let bare = good(&with("redirect-gateway"));
    assert!(!bare.spec.options.contains_key("redirect-gateway"));
    assert_eq!(
        option(
            "redirect-gateway def1 def1\nredirect-gateway ipv6",
            "redirect-gateway"
        )
        .as_deref(),
        Some("def1 ipv6")
    );
}

#[test]
fn networks_and_names() {
    let imported = good(&with(
        "route 192.0.2.77 255.255.255.0 vpn_gateway\nroute 198.51.100.1\nroute 0.0.0.0 0.0.0.0\n\
         route 192.0.2.0 255.255.255.0\nroute-ipv6 2001:db8::1/32\nroute-ipv6 ::/0 vpn_gateway\n\
         route-ipv6 2001:db8::5\ndhcp-option DNS 192.0.2.53\ndhcp-option DNS6 2001:DB8::53\n\
         dhcp-option DOMAIN corp.invalid\ndhcp-option DOMAIN-SEARCH lab.invalid\nroute-nopull",
    ));
    assert_eq!(
        imported.spec.routes,
        [
            "192.0.2.0/24",
            "198.51.100.1/32",
            "0.0.0.0/0",
            "2001:db8::/32",
            "::/0",
            "2001:db8::5/128"
        ]
    );
    assert_eq!(imported.spec.dns, ["192.0.2.53", "2001:db8::53"]);
    assert_eq!(imported.spec.domains, ["corp.invalid", "lab.invalid"]);
    assert_eq!(imported.review.routing.len(), 12);
    for (max, name, entry) in [
        (MAX_ROUTES, "route", "route 192.0.2."),
        (MAX_DNS, "dhcp-option", "dhcp-option DNS 192.0.2."),
        (MAX_DOMAINS, "dhcp-option", "dhcp-option DOMAIN a"),
    ] {
        let lines = |count| -> String { (0..count).map(|i| format!("{entry}{i}\n")).collect() };
        good(&with(&lines(max)));
        assert_eq!(
            problem(&lines(max + 1)),
            line(FIRST + max as u32, name, TOO_MANY)
        );
    }
}

#[test]
fn servers() {
    let servers = |text: &str| {
        good(&format!("{text}\nauth-user-pass\n{}", ca()))
            .review
            .servers
    };
    assert_eq!(servers("remote a.invalid"), ["a.invalid:1194 (UDP)"]);
    // Settings for all servers count wherever they are.
    assert_eq!(
        servers(
            "remote a.invalid\nremote 2001:db8::1 443\nremote b.invalid 1 udp6\nport 5\nproto tcp-client"
        ),
        [
            "a.invalid:5 (TCP)",
            "[2001:db8::1]:443 (TCP)",
            "b.invalid:1 (UDP, IPv6)"
        ]
    );
    assert_eq!(servers("remote a.invalid\nrport 7"), ["a.invalid:7 (UDP)"]);
    for (name, shown) in [
        ("udp", "UDP"),
        ("udp4", "UDP, IPv4"),
        ("udp6", "UDP, IPv6"),
        ("tcp", "TCP"),
        ("tcp4", "TCP, IPv4"),
        ("tcp6", "TCP, IPv6"),
        ("tcp4-client", "TCP, IPv4"),
        ("tcp6-client", "TCP, IPv6"),
    ] {
        assert_eq!(
            servers(&format!("remote a.invalid 1 {name}")),
            [format!("a.invalid:1 ({shown})")]
        );
    }
    // Blocks take what was set before them.
    assert_eq!(
        servers(
            "port 5\n<connection>\nremote a.invalid\n</connection>\nport 6\n\
             <connection>\n # comment\nremote c.invalid 7 udp\n--proto tcp\n</connection>"
        ),
        ["a.invalid:5 (UDP)", "c.invalid:7 (TCP)"]
    );
    let many = |count| -> String { "remote a.invalid\n".repeat(count) };
    good(&with(&many(MAX_REMOTES - 1)));
    assert_eq!(
        problem(&many(MAX_REMOTES)),
        line(FIRST + MAX_REMOTES as u32 - 1, "remote", TOO_MANY)
    );
    for (content, at, name, text) in [
        ("", 0, "connection", CONNECTION),
        ("port 1\n", 0, "connection", CONNECTION),
        (
            "remote a.invalid\nremote b.invalid\n",
            2,
            "remote",
            CONNECTION,
        ),
        ("remote a.invalid\nup x\n", 2, "up", CONNECTION),
        (
            "remote a.invalid\nhttp-proxy x 1\n",
            2,
            "http-proxy",
            CONNECTION,
        ),
        ("<ca>\n</ca>\n", 1, "(not shown)", CONNECTION),
        (
            "<connection>\nremote a.invalid\n",
            1,
            "(not shown)",
            CONNECTION,
        ),
        ("remote a.invalid 0\n", 1, "remote", INVALID),
        ("port x\n", 1, "port", INVALID),
        ("proto x\n", 1, "proto", INVALID),
        ("remote \"a\n", 1, "remote", UNREADABLE),
    ] {
        assert_eq!(
            problem(&block("connection", content)),
            line(FIRST + at, name, text),
            "{content}"
        );
    }
}

/// OpenVPN 2.7.10 with such a file knows only the servers of the blocks.
#[test]
fn plain_remotes_do_not_count_beside_connection_blocks() {
    let head = format!("client\nauth-user-pass\nremote-cert-tls server\n{}", ca());
    let first = head.lines().count() as u32 + 1;
    let connection = block("connection", "remote 192.0.2.2 2222 udp\n");
    let plain = "remote 192.0.2.1 1111 udp\n";
    for (text, lines) in [
        (format!("{plain}{connection}"), vec![first]),
        (format!("{connection}{plain}"), vec![first + 3]),
        (
            format!("{plain}{connection}{plain}user x\n"),
            vec![first, first + 4],
        ),
    ] {
        let mut f = file(&format!("{head}{text}"));
        f.name = String::new();
        let imported = import(&f).ok().unwrap();
        let review = &imported.review;
        assert!(can_save(&f, review), "{text}");
        assert_eq!(review.servers, ["192.0.2.2:2222 (UDP)"], "{text}");
        assert_eq!(imported.spec.remotes.len(), 1);
        assert_eq!(imported.name, "192.0.2.2");
        let mut expected: Vec<_> = lines
            .iter()
            .map(|n| line(*n, "remote", PLAIN_REMOTE))
            .collect();
        if text.contains("user x") {
            expected.push(line(first + 5, "user", IGNORED));
        }
        assert_eq!(review.ignored, expected, "{text}");
    }
    // Only the servers that are used count towards the limit.
    let blocks = |count: usize| connection.repeat(count);
    let many = format!("{}{}", plain.repeat(MAX_REMOTES + 1), blocks(MAX_REMOTES));
    let imported = good(&format!("{head}{many}"));
    assert_eq!(imported.spec.remotes.len(), MAX_REMOTES);
    assert_eq!(
        read(&format!("{head}{}", blocks(MAX_REMOTES + 1)))
            .review
            .problems,
        [line(first + 3 * MAX_REMOTES as u32 + 1, "remote", TOO_MANY)]
    );
}

#[test]
fn parts_that_a_profile_cannot_do_without() {
    let problems = |text: &str| read(text).review.problems;
    assert_eq!(
        problems(&format!("client\nauth-user-pass\n{}", ca())),
        [line(0, "remote", NO_REMOTE)]
    );
    assert_eq!(
        problems("remote a.invalid\nauth-user-pass"),
        [line(0, "ca", NO_CA)]
    );
    assert_eq!(
        problems(&format!("remote a.invalid\n{}", ca())),
        [line(0, "auth-user-pass", NO_SIGN_IN)]
    );
    for name in ["cert", "key"] {
        let content = if name == "key" { key() } else { certificate() };
        assert_eq!(
            problems(&with(&block(name, &content))),
            [line(0, "cert", PAIR)]
        );
    }
    let keys = block("tls-auth", &static_key()) + &block("tls-crypt", &static_key());
    assert_eq!(problems(&with(&keys)), [line(0, "cert", PAIR)]);
    assert_eq!(
        problems(&format!(
            "remote a.invalid\nstatic-challenge Code 1\n{}{}{}",
            ca(),
            block("cert", &certificate()),
            block("key", &key())
        )),
        [line(0, "static-challenge", CHALLENGE)]
    );
}

#[test]
fn every_kind_of_material_inline_and_attached() {
    let v2 = pem("OpenVPN tls-crypt-v2 client key", "MAMCAQI=");
    let crl = pem("X509 CRL", "MAMCAQE=");
    for (kind, name, content, more) in [
        (Material::Ca, "ca", certificate(), String::new()),
        (Material::Cert, "cert", certificate(), block("key", &key())),
        (Material::Key, "key", key(), block("cert", &certificate())),
        (
            Material::Pkcs12,
            "pkcs12",
            "MAMCAQE=\n".into(),
            String::new(),
        ),
        (
            Material::ExtraCerts,
            "extra-certs",
            certificate(),
            String::new(),
        ),
        (Material::Crl, "crl-verify", crl, String::new()),
        (Material::TlsAuth, "tls-auth", static_key(), String::new()),
        (Material::TlsCrypt, "tls-crypt", static_key(), String::new()),
        (Material::TlsCryptV2, "tls-crypt-v2", v2, String::new()),
    ] {
        let inline = good(&with(&(block(name, &content) + &more)));
        assert!(inline.material.contains(kind));
        assert!(inline.spec.needs.contains(&kind.name().to_owned()));
        assert!(inline.review.included.contains(&kind));
        assert_eq!(inline.spec.needs, inline.material.kinds());

        // The same content as a file: first missing, then complete.
        let mut f = file(&with(&format!(
            "{name} \"C:\\\\My VPN\\\\one.pem\"\n{more}"
        )));
        let missing = import(&f).ok().unwrap();
        assert_eq!(
            missing.review.missing,
            [Missing {
                material: kind,
                file_name: "one.pem".into()
            }]
        );
        assert!(!can_save(&f, &missing.review));
        assert_eq!(missing.review.problems, []);
        f.files.push(attachment("unrelated", b"x"));
        f.files
            .push(attachment("/home/x/ONE.pem", content.as_bytes()));
        let complete = import(&f).ok().unwrap();
        assert!(can_save(&f, &complete.review));
        assert!(complete.spec == missing.spec);
        assert_eq!(complete.material.get(kind), inline.material.get(kind));

        // Text that would end the block in OpenVPN never gets through.
        for bad in [
            format!("</{name}x>\nplugin x\n{content}"),
            format!("{content}<ca>\nplugin x\n"),
            format!("{content}{}", content.replace('M', "<")),
        ] {
            let review = read(&with(&(block(name, &bad) + &more))).review;
            assert_eq!(review.problems, [line(FIRST, name, DAMAGED)], "{name}");
        }
    }
    let direction = good(&with(&format!(
        "tls-auth [inline] 1\n{}",
        block("tls-auth", &static_key())
    )));
    assert_eq!(direction.spec.options["key-direction"], "1");
    good(&with(&format!(
        "{}tls-auth [inline] 1\n",
        block("tls-auth", &static_key())
    )));
    assert_eq!(problem(&block("key", &certificate())).text, WRONG_TYPE);
    assert_eq!(problem(&block("cert", "")).text, WRONG_TYPE);
}

#[test]
fn blocks_end_as_in_openvpn() {
    // Closed by the start of a line, whatever follows.
    let text = with("").replace("</ca>", " \t</ca> trailing");
    good(&text);
    assert_eq!(
        problem("<cert>\nplugin x\nremote b.invalid"),
        line(FIRST, "cert", UNCLOSED)
    );
    assert_eq!(problem("<future>\nup x"), line(FIRST, "future", UNCLOSED));
    for text in ["</ca>", "<>", "<ca", "<ca x>", "<ca> x", "</>"] {
        assert_eq!(problem(text), line(FIRST, "(not shown)", UNREADABLE));
    }
    // The first closing tag ends it: what follows is read as directives.
    let nested = with(&block("cert", "<cert>\n</cert>\nplugin x\n"));
    let problems = read(&nested).review.problems;
    assert_eq!(
        problems,
        [
            line(FIRST, "cert", DAMAGED),
            line(FIRST + 3, "plugin", PROGRAM),
            line(FIRST + 4, "(not shown)", UNREADABLE)
        ]
    );
}

#[test]
fn the_last_duplicate_counts() {
    assert_eq!(option("cipher A\ncipher B", "cipher").as_deref(), Some("B"));
    assert_eq!(
        option("ping 1\nkeepalive 2 3", "ping").as_deref(),
        Some("2")
    );
    assert_eq!(option("mssfix 1400\nmssfix", "mssfix"), None);
    let other = pem("CERTIFICATE", "MAMCAQk=");
    let imported = good(&with(&format!("ca missing.crt\n{}", block("ca", &other))));
    assert_eq!(imported.material.get(Material::Ca), Some(other.as_bytes()));
    assert_eq!(read(&with("ca later.crt")).review.missing.len(), 1);
}

/// OpenVPN keeps one timeout for `ping-exit` and `ping-restart`, and one compression
/// setting for `compress` and `comp-lzo`.
#[test]
fn the_last_of_two_directives_for_one_setting_counts() {
    for (text, kept, value, dropped) in [
        (
            "ping-restart 120\nping-exit 60",
            "ping-exit",
            "60",
            "ping-restart",
        ),
        (
            "ping-exit 60\nping-restart 120",
            "ping-restart",
            "120",
            "ping-exit",
        ),
        (
            "ping-exit 60\nkeepalive 10 120",
            "ping-restart",
            "120",
            "ping-exit",
        ),
        (
            "keepalive 10 120\nping-exit 60",
            "ping-exit",
            "60",
            "ping-restart",
        ),
        ("compress lz4\ncomp-lzo no", "comp-lzo", "no", "compress"),
        ("comp-lzo no\ncompress lz4", "compress", "lz4", "comp-lzo"),
        ("comp-lzo\ncompress", "compress", "yes", "comp-lzo"),
    ] {
        let options = good(&with(text)).spec.options;
        assert_eq!(options.get(kept).map(String::as_str), Some(value), "{text}");
        assert_eq!(options.get(dropped), None, "{text}");
    }
}

#[test]
fn words_follow_openvpn() {
    let split = |text: &str| {
        let (words, complete) = words(text);
        complete.then(|| words.iter().map(|w| w.to_string()).collect::<Vec<_>>())
    };
    for (text, expected) in [
        ("", &[][..]),
        ("  \t ", &[]),
        ("# x", &[]),
        ("  ; x", &[]),
        ("a b\tc", &["a", "b", "c"]),
        ("a # b", &["a"]),
        ("a ;b", &["a"]),
        ("a#b c;d", &["a#b", "c;d"]),
        ("a \"b c\" 'd e'", &["a", "b c", "d e"]),
        ("a \"b # c\"", &["a", "b # c"]),
        ("a \"b\"c", &["a", "b", "c"]),
        ("a b\"c", &["a", "b\"c"]),
        ("a \\\"b", &["a", "\"b"]),
        ("a \"b\\\"c\\\\d\"", &["a", "b\"c\\d"]),
        ("a b\\ c", &["a", "b c"]),
        ("a 'b\\c'", &["a", "b\\c"]),
        ("a \"\"", &["a", ""]),
        ("a b\r\n", &["a", "b"]),
        ("a \u{e4}\u{f6}", &["a", "\u{e4}\u{f6}"]),
    ] {
        assert_eq!(split(text).unwrap(), expected, "{text}");
    }
    for text in [
        "a \"b",
        "a 'b",
        "a b\\",
        "a c:\\dir",
        "a \"\\x\"",
        "'",
        "\"",
    ] {
        assert_eq!(split(text), None, "{text}");
    }
    assert_eq!(split(&"a ".repeat(16)).unwrap().len(), 16);
    assert!(split(&format!("{}# more", "a ".repeat(16))).is_some());
    assert!(split(&"a ".repeat(17)).is_none());
    assert_eq!(problem("cipher \"X"), line(FIRST, "cipher", UNREADABLE));
    assert_eq!(problem("\"X"), line(FIRST, "(not shown)", UNREADABLE));
    assert_eq!(
        problem(&format!("route{}", " 1".repeat(16))),
        line(FIRST, "route", UNREADABLE)
    );
}

#[test]
fn line_ends_and_byte_order_mark() {
    let text = with(&(block("cert", &certificate()) + &block("key", &key()) + "cipher X\n"));
    let plain = good(&text);
    for changed in [
        text.replace('\n', "\r\n"),
        format!("\u{feff}{text}"),
        format!("\u{feff}{}", text.replace('\n', "\r\n")),
        text.trim_end().to_owned(),
    ] {
        let imported = good(&changed);
        assert!(imported.spec == plain.spec);
        assert!(*imported.material.to_json() == *plain.material.to_json());
    }
}

#[test]
fn a_sign_in_file_that_was_not_attached_is_named() {
    let named = |f: &ImportFile| import(f).ok().unwrap().review.sign_in_file;
    let mut f = file(&with("auth-user-pass /etc/openvpn/login.txt"));
    assert_eq!(named(&f).as_deref(), Some("login.txt"));
    let review = import(&f).ok().unwrap().review;
    assert!(can_save(&f, &review) && review.missing.is_empty());
    let json = serde_json::to_value(&review).unwrap();
    assert_eq!(json["signInFile"], "login.txt");

    f.files.push(attachment("login.txt", b"user\npass\n"));
    assert_eq!(named(&f), None);
    // Nothing names a file.
    for text in ["auth-user-pass", "remote-cert-tls server"] {
        assert_eq!(named(&file(&with(text))), None, "{text}");
    }
    let inline = with(&block("auth-user-pass", "user\npass\n"));
    assert_eq!(named(&file(&inline)), None);
}

#[test]
fn sign_in_files_and_blocks() {
    let read_block = |content: &str| good(&with(&block("auth-user-pass", content)));
    let imported = read_block("CORP\\user\n pass word \n");
    assert_eq!(imported.username.as_deref(), Some("CORP\\user"));
    assert_eq!(imported.password.unwrap().0, " pass word ");
    assert!(imported.review.warnings.is_empty());
    let imported = read_block("user\r\npass\r\n");
    assert_eq!(imported.password.unwrap().0, "pass");
    let imported = read_block("user\n");
    assert!(imported.username.is_some() && imported.password.is_none());
    // A bare line does not take it away.
    let text = with(&(block("auth-user-pass", "user\npass\n") + "auth-user-pass\n"));
    assert!(good(&text).password.is_some());

    let mut f = file(&with("auth-user-pass /etc/openvpn/login.txt"));
    let imported = import(&f).ok().unwrap();
    assert_eq!(imported.review.warnings, [SIGN_IN_FILE]);
    assert!(can_save(&f, &imported.review) && imported.spec.password);
    f.files
        .push(attachment("login.txt", b"\xef\xbb\xbfuser\npass"));
    let imported = import(&f).ok().unwrap();
    assert_eq!(imported.username.as_deref(), Some("user"));
    assert_eq!(imported.password.unwrap().0, "pass");
    assert!(imported.review.warnings.is_empty());

    for bad in [
        "",
        "\npass\n",
        "-user\npass\n",
        "a\tb\npass\n",
        &format!("u\n{}\n", "p".repeat(1025)),
    ] {
        assert_eq!(
            problem(&block("auth-user-pass", bad)),
            line(FIRST, "auth-user-pass", INVALID)
        );
    }
    f.files[0].data = Zeroizing::new(vec![0xff, b'\n']);
    assert_eq!(import(&f).ok().unwrap().review.problems.len(), 1);

    // The limit of every attachment.
    let mut data = b"user\npass\n".to_vec();
    data.resize(MATERIAL_MAX, b'x');
    f.files[0].data = Zeroizing::new(data.clone());
    assert!(can_save(&f, &import(&f).ok().unwrap().review));
    data.push(b'x');
    f.files[0].data = Zeroizing::new(data);
    let imported = import(&f).ok().unwrap();
    assert_eq!(
        imported.review.problems,
        [line(FIRST, "auth-user-pass", INVALID)]
    );
    assert!(imported.username.is_none() && imported.password.is_none());
}

#[test]
fn static_challenges() {
    for (text, echo, concat) in [
        ("static-challenge \"Enter \\\"code\\\"\" 1", true, false),
        (
            "static-challenge \"Enter \\\"code\\\"\" 0 scrv1",
            false,
            false,
        ),
        (
            "static-challenge \"Enter \\\"code\\\"\" 0 concat",
            false,
            true,
        ),
    ] {
        let imported = good(&with(text));
        let challenge = imported.spec.challenge.unwrap();
        assert_eq!(challenge.text, "Enter \"code\"");
        assert_eq!((challenge.echo, challenge.concat), (echo, concat));
        assert_eq!(
            imported.review.sign_in,
            ["Username and password", "One-time code"]
        );
    }
    let edge = "x".repeat(MAX_OPTION_BYTES);
    good(&with(&format!("static-challenge {edge} 1")));
    assert_eq!(
        problem(&format!("static-challenge {edge}x 1")).text,
        INVALID
    );
}

#[test]
fn limits_at_and_over_the_edge() {
    // Size of the text.
    let base = with("");
    let filled = |size: usize| {
        let mut text = base.clone();
        while text.len() < size {
            let line = (size - text.len()).min(1000);
            text.push_str(&"#".repeat(line - 1));
            text.push('\n');
        }
        text
    };
    assert_eq!(filled(TEXT_MAX).len(), TEXT_MAX);
    good(&filled(TEXT_MAX));
    assert_eq!(error(&filled(TEXT_MAX + 1)), ImportError::TooLarge);
    // Lines.
    let lines = |count: usize| base.clone() + &"\n".repeat(count - base.lines().count());
    good(&lines(LINES_MAX));
    assert_eq!(error(&lines(LINES_MAX + 1)), ImportError::TooManyLines);
    // Length of a line, without its end.
    let long = |size: usize| with(&format!("{}\r\n", "#".repeat(size)));
    good(&long(LINE_MAX));
    assert_eq!(error(&long(LINE_MAX + 1)), ImportError::LineTooLong);
    // Material: one file, and everything together.
    let mut f = file(&with("pkcs12 a.p12\n"));
    let der = |size: usize| {
        let inner = size - 5;
        let mut data = vec![
            0x30,
            0x83,
            (inner >> 16) as u8,
            (inner >> 8) as u8,
            inner as u8,
        ];
        data.resize(size, 1);
        data
    };
    // The certificate of the profile takes five bytes.
    for (size, fits) in [
        (MATERIAL_MAX - 5, true),
        (MATERIAL_MAX - 4, false),
        (MATERIAL_MAX + 1, false),
    ] {
        f.files = vec![attachment("a.p12", &der(size))];
        match import(&f) {
            Ok(imported) => {
                assert!(fits && can_save(&f, &imported.review));
                assert_eq!(
                    imported.material.get(Material::Pkcs12),
                    Some(&der(size)[..])
                );
            }
            Err(e) => assert!(!fits && e == ImportError::MaterialTooLarge),
        }
    }
    // A sign-in block does not hide a NUL, and neither does anything else.
    assert_eq!(error(&with("# \0")), ImportError::NotProfile);
}

#[test]
fn other_files_are_not_profiles() {
    for text in [
        "",
        "\u{feff}",
        "# only a comment",
        "Dear team,\nthe password is hunter2.\n",
        "<html>\n<body>\n<p>Sign in</p>\n</body>\n</html>\n",
        "{\"remote\": \"vpn.invalid\"}",
        "[Interface]\nPrivateKey = x\n[Peer]\nEndpoint = vpn.invalid:1\n",
        &key(),
    ] {
        assert_eq!(error(text), ImportError::NotProfile, "{text}");
    }
    for (error, text) in [
        (
            ImportError::NotProfile,
            "This does not look like an OpenVPN profile.",
        ),
        (ImportError::TooLarge, "The file is larger than 256 KiB."),
        (
            ImportError::MaterialTooLarge,
            "Its certificates and keys are larger than 128 KiB.",
        ),
    ] {
        assert_eq!(error.to_string(), text);
    }
}

/// The texts of contract 4.2, written out.
#[test]
fn texts_are_those_of_the_contract() {
    for (text, contract) in [
        (
            HOOK,
            "Not used. This file asks to run a program on your computer; rs-termix never does that. DNS and routes are set by the system.",
        ),
        (
            REFUSED,
            "Not used. An imported file cannot control files or processes on this computer.",
        ),
        (IGNORED, "Not needed here."),
        (WINDOWS_ONLY, "Only has an effect on Windows."),
        (NOT_ON_LINUX, "Not applied on Linux"),
        (
            PROGRAM,
            "This VPN needs to run an extra program, which is not supported.",
        ),
        (
            TAP,
            "This VPN uses a bridged (TAP) connection. Only routed (TUN) VPNs are supported.",
        ),
        (
            STATIC_KEY,
            "Static-key VPNs are not supported. Ask for a certificate-based profile.",
        ),
        (PROXY, "Connecting through a proxy is not supported yet."),
        (
            UNKNOWN,
            "rs-termix does not know this setting. The VPN may not work without it.",
        ),
        (
            OLD_TLS,
            "This file allows outdated encryption. rs-termix uses TLS 1.2 or newer.",
        ),
        (
            NO_SERVER_CHECK,
            "This file does not check that the server is really a server. Another user of this VPN could impersonate it.",
        ),
        (NO_REMOTE, "The file names no server."),
        (
            NO_CA,
            "The file has no certificate authority, so the server could not be verified.",
        ),
    ] {
        assert_eq!(text, contract);
    }
}

#[test]
fn access_server_profile() {
    let text = format!(
        "# Automatically generated OpenVPN client config file\n# OVPN_ACCESS_SERVER_USERNAME=user\n\
         setenv FORWARD_COMPATIBLE 1\nclient\nserver-poll-timeout 4\nnobind\n\
         remote vpn.invalid 1194 udp\nremote vpn.invalid 443 tcp\ndev tun\ndev-type tun\n{}\
         setenv opt tls-version-min 1.0 or-highest\nreneg-sec 604800\nsndbuf 0\nrcvbuf 0\n\
         auth-user-pass\ncomp-lzo no\nverb 3\nsetenv PUSH_PEER_INFO\n\
         static-challenge \"Enter Authenticator Code\" 1\n\n{}{}{}key-direction 1\n{}\
         ## -----BEGIN RSA SIGNATURE-----\n## x\n",
        "remote-cert-tls server\n",
        ca(),
        block("cert", &certificate()),
        block("key", &key()),
        block(
            "tls-auth",
            &format!(
                "#\n# 2048 bit OpenVPN static key (Server Agent)\n#\n{}",
                static_key()
            )
        ),
    );
    let imported = read(&text);
    let review = imported.review;
    assert_eq!(review.problems, []);
    assert_eq!(review.unknown, [line(19, "setenv", UNKNOWN)]);
    assert_eq!(review.ignored.len(), 3);
    assert_eq!(review.warnings, [OLD_TLS]);
    assert_eq!(
        review.servers,
        ["vpn.invalid:1194 (UDP)", "vpn.invalid:443 (TCP)"]
    );
    assert_eq!(imported.spec.needs, ["ca", "cert", "key", "tls-auth"]);
    assert_eq!(imported.spec.options["key-direction"], "1");
    imported.spec.validate().unwrap();
    let without = read(&text.replace("remote-cert-tls server\n", "")).review;
    assert_eq!(without.warnings, [OLD_TLS, NO_SERVER_CHECK]);
}

#[test]
fn pfsense_profile_with_files() {
    let mut f = file(
        "dev tun\r\npersist-tun\r\npersist-key\r\ndata-ciphers AES-256-GCM:AES-128-GCM:CHACHA20-POLY1305:AES-256-CBC\r\n\
         data-ciphers-fallback AES-256-CBC\r\nauth SHA256\r\ntls-client\r\nclient\r\nresolv-retry infinite\r\n\
         remote 192.0.2.10 1194 udp4\r\nnobind\r\nverify-x509-name \"Office VPN\" name\r\nauth-user-pass\r\n\
         pkcs12 fw-udp4-1194-user.p12\r\ntls-auth fw-udp4-1194-user-tls.key 1\r\nremote-cert-tls server\r\n\
         explicit-exit-notify\r\n",
    );
    let imported = import_on(&f, Platform::Linux).ok().unwrap();
    assert_eq!(imported.review.problems, []);
    let names: Vec<_> = imported
        .review
        .missing
        .iter()
        .map(|m| m.file_name.as_str())
        .collect();
    assert_eq!(
        names,
        ["fw-udp4-1194-user.p12", "fw-udp4-1194-user-tls.key"]
    );
    f.files = vec![
        attachment("fw-udp4-1194-user.p12", &[0x30, 3, 2, 1, 1]),
        attachment("fw-udp4-1194-user-tls.key", static_key().as_bytes()),
    ];
    let imported = import_on(&f, Platform::Linux).ok().unwrap();
    assert!(can_save(&f, &imported.review));
    assert_eq!(imported.spec.needs, ["pkcs12", "tls-auth"]);
    assert_eq!(imported.spec.options["verify-x509-name"], "name:Office VPN");
    assert_eq!(imported.review.servers, ["192.0.2.10:1194 (UDP, IPv4)"]);
    imported.spec.validate().unwrap();
}

#[test]
fn provider_profiles() {
    // As from NordVPN.
    let nord = format!(
        "client\ndev tun\nproto udp\nremote 192.0.2.20 1194\nresolv-retry infinite\nremote-random\nnobind\n\
         tun-mtu 1500\ntun-mtu-extra 32\nmssfix 1450\npersist-key\npersist-tun\nping 15\nping-restart 0\n\
         ping-timer-rem\nreneg-sec 0\ncomp-lzo no\nverify-x509-name CN=xx1.vpn.invalid\n\
         remote-cert-tls server\n\nauth-user-pass\nverb 3\npull\nfast-io\ncipher AES-256-CBC\nauth SHA512\n\
         {}key-direction 1\n{}",
        ca(),
        block("tls-auth", &static_key())
    );
    let review = good(&nord).review;
    assert_eq!(review.ignored.len(), 3);
    assert!(review.warnings.is_empty());
    good(&nord.replace("remote-cert-tls server\n", ""));
    let bare = nord
        .replace("remote-cert-tls server\n", "")
        .replace("verify-x509-name CN=xx1.vpn.invalid\n", "");
    assert_eq!(good(&bare).review.warnings, [NO_SERVER_CHECK]);

    // As from Proton for Linux.
    let proton = format!(
        "# comment\nclient\ndev tun\nproto udp\n\nremote 192.0.2.30 80\nremote 192.0.2.30 1194\nserver-poll-timeout 20\n\n\
         remote-random\nresolv-retry infinite\nnobind\n\ncipher AES-256-GCM\n\nsetenv CLIENT_CERT 0\ntun-mtu 1500\nmssfix 0\n\
         persist-key\npersist-tun\n\nreneg-sec 0\n\nremote-cert-tls server\nauth-user-pass\n\nscript-security 2\n\
         up /etc/openvpn/update-resolv-conf\ndown /etc/openvpn/update-resolv-conf\n\n{}{}",
        ca(),
        block("tls-crypt", &static_key())
    );
    let imported = good(&proton);
    assert_eq!(
        imported.review.refused,
        [line(28, "up", HOOK), line(29, "down", HOOK)]
    );
    assert!(can_save(&file(""), &imported.review));

    // As from PiVPN.
    let encrypted = pem("ENCRYPTED PRIVATE KEY", "MAMCAQI=");
    let imported = good(&format!(
        "client\ndev tun\nproto udp\nremote home.invalid 1194\nresolv-retry infinite\nnobind\n\
         remote-cert-tls server\ntls-version-min 1.2\nverify-x509-name server_ab12 name\n\
         cipher AES-256-CBC\nauth SHA256\nauth-nocache\nverb 3\n{}{}{}{}",
        ca(),
        block(
            "cert",
            &format!(
                "Certificate:\n    Data:\n        Version: 3 (0x2)\n{}",
                certificate()
            )
        ),
        block("key", &encrypted),
        block("tls-crypt", &static_key())
    ));
    assert!(!imported.spec.password);
    assert_eq!(
        imported.review.sign_in,
        ["Client certificate", "Passphrase of the private key"]
    );
}

/// Everything about a result that could be printed or sent.
fn printed(f: &ImportFile) -> String {
    let mut out = format!("{f:?} {:?}", f.files);
    for platform in [Platform::Linux, Platform::Windows, Platform::Macos] {
        match import_on(f, platform) {
            Ok(i) => {
                let review = serde_json::to_string(&i.review).unwrap();
                out += &format!("{i:?} {:?} {review} {:?}", i.review, i.spec);
            }
            Err(e) => out += &format!("{e} {e:?}"),
        }
    }
    out
}

#[test]
fn values_never_appear() {
    let m = MARKER;
    let mut lines = vec![
        m.to_owned(),
        format!("{m} x"),
        format!("future-option {m}"),
        format!("setenv {m} {m}"),
        format!("setenv UV_{m} {m}"),
        format!("setenv opt {m} {m}"),
        format!("\"{m}"),
        format!("cipher \"{m}"),
        format!("<{m}>\n{m}\n</{m}>"),
        format!("<{m}"),
        format!("<{m}>"),
        format!("remote {m}_"),
        format!("remote vpn.invalid {m}"),
        format!("remote vpn.invalid 1 {m}"),
        format!("static-challenge {m} 1"),
        format!("static-challenge {m} {m}"),
        format!("verify-x509-name {m} name"),
        format!("cipher {m}"),
        format!("dhcp-option {m} {m}"),
        format!("dhcp-option DNS {m}"),
        format!("dhcp-option DOMAIN {m}_"),
        format!("auth-user-pass {m} {m}"),
        block("auth-user-pass", &format!("{m}\n{m}\n")),
        block("auth-user-pass", &format!("-{m}\n{m}\n")),
        block("connection", &format!("{m} {m}\n")),
        block("connection", &format!("remote {m}_ {m}\n")),
        block("future", &format!("{m}\n")),
    ];
    for names in [IMPLIED, NOT_NEEDED, HOOKS, PROCESS, PROGRAMS, BLOCKING] {
        lines.extend(names.iter().map(|name| format!("{name} {m}")));
    }
    for name in OPTIONS.iter().map(|rule| rule.name).chain([
        "port",
        "rport",
        "proto",
        "secret",
        "http-proxy",
        "route",
        "route-ipv6",
        "ns-cert-type",
        "keepalive",
        "dev",
        "dev-type",
        "management",
        "crl-verify",
        "ca",
    ]) {
        lines.push(format!("{name} {m} {m}"));
        lines.push(block(name, &format!("{m}\n")));
    }
    for kind in Material::ALL {
        let name = material_directive(kind);
        for content in [
            format!("{m}\n{}", certificate()),
            pem("PRIVATE KEY", m),
            pem("CERTIFICATE", &format!("{m}0")),
            pem(m, m),
        ] {
            lines.push(block(name, &content));
        }
    }
    for text in lines {
        let shown = printed(&file(&with(&text)));
        assert!(!shown.contains(m) && !shown.contains("Marker"), "{text}");
    }
    // Attached content, and names of files that were not asked for.
    let mut f = file(&with("ca ca.crt\nauth-user-pass login.txt"));
    for content in [format!("{m}\n{m}\n"), pem("PRIVATE KEY", m), pem(m, m)] {
        f.files = ["ca.crt", "login.txt", m]
            .map(|name| attachment(name, content.as_bytes()))
            .into();
        assert!(!printed(&f).contains(m));
    }
    assert!(!printed(&file(m)).contains(m));
}

#[test]
fn missing_names_are_only_plain_file_names() {
    for (path, name) in [
        ("/etc/openvpn/client.crt", "client.crt"),
        ("..\\\\keys\\\\client.crt", "client.crt"),
        ("'my key.crt'", "my key.crt"),
    ] {
        let review = read(&with(&format!("cert {path}\n{}", block("key", &key())))).review;
        assert_eq!(review.missing[0].file_name, name);
    }
    for path in ["/etc/", "..", "a\u{202e}b", "a\u{7f}b", &"x".repeat(256)] {
        let text = format!("extra-certs {path}");
        assert_eq!(problem(&text), line(FIRST, "extra-certs", INVALID));
    }
}

#[test]
fn a_review_as_json() {
    let review = read(&with("extra-certs a.crt\nup x")).review;
    let json = serde_json::to_value(&review).unwrap();
    assert_eq!(json["signIn"][0], "Username and password");
    assert_eq!(json["included"][0], "ca");
    assert_eq!(
        json["missing"][0],
        serde_json::json!({"material": "extra-certs", "fileName": "a.crt"})
    );
    assert_eq!(
        json["refused"][0],
        serde_json::json!({"line": 11, "directive": "up", "text": HOOK})
    );
}

/// The worst cases within the limits stay quick.
#[test]
fn hostile_input_is_bounded() {
    let start = std::time::Instant::now();
    for more in [
        "<a>\n</a>\n".repeat(2400),
        format!("{}\n", "a ".repeat(2000)).repeat(60),
        format!("{}\n", "\"".repeat(4090)).repeat(60),
        "route 10.0.0.0 255.0.0.0\n".repeat(4900),
        "setenv opt setenv opt setenv opt setenv opt setenv opt setenv opt setenv opt up\n"
            .repeat(3000),
        "remote a.invalid\n".repeat(4900),
        block("connection", "remote a.invalid\n").repeat(1600),
        block("ca", &certificate().repeat(1600)),
    ] {
        let error = import(&file(&with(&more))).err();
        // More certificates than a bundle takes; everything else is reviewed.
        let expected = more
            .starts_with("<ca>")
            .then_some(ImportError::MaterialTooLarge);
        assert_eq!(error, expected, "{}", &more[..20]);
    }
    assert!(start.elapsed().as_secs() < 20);
}

/// xorshift64*: the same numbers in every run.
struct Random(u64);
impl Random {
    fn next(&mut self) -> usize {
        self.0 ^= self.0 >> 12;
        self.0 ^= self.0 << 25;
        self.0 ^= self.0 >> 27;
        (self.0.wrapping_mul(0x2545_f491_4f6c_dd1d) >> 32) as usize
    }
    fn below(&mut self, end: usize) -> usize {
        self.next() % end.max(1)
    }
}

#[test]
fn random_input_never_panics() {
    let mut random = Random(0x5eed);
    let check = |text: String, files: Vec<Attachment>| {
        let f = ImportFile {
            files,
            ..file(&text)
        };
        for platform in [Platform::Linux, Platform::Windows] {
            // Nothing can be saved that the shared check refuses.
            if let Ok(imported) = import_on(&f, platform)
                && imported.review.problems.is_empty()
            {
                imported.spec.validate().unwrap();
            }
        }
    };
    for _ in 0..3_000 {
        let bytes: Vec<u8> = (0..random.below(400))
            .map(|_| random.next() as u8)
            .collect();
        let text = String::from_utf8_lossy(&bytes).into_owned();
        check(text.clone(), Vec::new());
        // Past the first checks, too.
        check(format!("client\n{}", text.replace('\0', "\n")), Vec::new());
        let half = bytes.len() / 2;
        check(
            "client\nauth-user-pass u\nca c\npkcs12 p\ntls-auth t 1\n".into(),
            vec![
                attachment("u", &bytes[..half]),
                attachment("c", &bytes[half..]),
                attachment("p", &[&[0x30], &bytes[..half]].concat()),
                attachment(&text, &bytes),
            ],
        );
    }
    let profile = with(&format!(
        "{}{}{}static-challenge \"Code \\\" x\" 1\nroute 192.0.2.0 255.255.255.0\n\
         route-ipv6 2001:db8::/32\ndhcp-option DNS 192.0.2.1\nredirect-gateway def1\nkeepalive 10 60\n\
         verify-x509-name 'a b' name\ntls-version-min 1.0\ncipher A:B\nreneg-sec 5\nup x\nfuture y\n",
        block("connection", "remote a.invalid 1 tcp\nport 5\n"),
        block("tls-crypt", &static_key()),
        block("auth-user-pass", "user\npass\n"),
    ));
    let pieces = [
        "\"",
        "'",
        "\\",
        "<",
        ">",
        "</ca>",
        "<ca>",
        "<connection>",
        "\n",
        "\r",
        " ",
        "#",
        ";",
        "-",
        "--",
        ":",
        "/",
        "\0",
        "\u{e4}",
        "\u{202e}",
        "4294967296",
        "none",
        "setenv opt ",
        "[inline]",
    ];
    for _ in 0..6_000 {
        let mut text: Vec<char> = profile.chars().collect();
        for _ in 0..=random.below(6) {
            let at = random.below(text.len());
            let end = (at + random.below(30)).min(text.len());
            match random.below(4) {
                0 => drop(text.drain(at..end)),
                1 => {
                    let copy = text[at..end].to_vec();
                    let to = random.below(text.len());
                    text.splice(to..to, copy);
                }
                2 => text.truncate(text.len() - random.below(40).min(text.len())),
                _ => {
                    let piece = pieces[random.below(pieces.len())];
                    text.splice(at..at, piece.chars());
                }
            }
        }
        check(text.into_iter().collect(), Vec::new());
    }
}

/// Throwaway keys and certificates as OpenSSL writes them. Skipped without the program.
#[test]
fn material_written_by_openssl() {
    use std::{
        io::Write,
        process::{Command, Stdio},
    };
    let openssl = |args: &str, input: &[u8]| -> Option<Vec<u8>> {
        let mut child = Command::new("openssl")
            .args(args.split(' '))
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .ok()?;
        child.stdin.take()?.write_all(input).ok()?;
        let output = child.wait_with_output().ok()?;
        output.status.success().then_some(output.stdout)
    };
    if openssl("version", b"").is_none() {
        eprintln!("skipped: no openssl");
        return;
    }
    let run = |args: &str, input: &[u8]| openssl(args, input).expect("openssl");
    let key = run(
        "genpkey -algorithm EC -pkeyopt ec_paramgen_curve:P-256",
        b"",
    );
    let encrypted = run("pkey -aes256 -passout pass:synthetic", &key);
    let certificate = run(
        "req -x509 -new -key /dev/stdin -subj /CN=synthetic.invalid -days 2 -text",
        &key,
    );
    let both = [key.as_slice(), &certificate].concat();
    let pkcs12 = run("pkcs12 -export -passout pass:synthetic", &both);

    let mut f = file(
        "client\nremote vpn.invalid\nremote-cert-tls server\nca ca.crt\ncert c.crt\nkey c.key\n",
    );
    for (key, prompts) in [(&key, 1), (&encrypted, 2)] {
        f.files = vec![
            attachment("ca.crt", &certificate),
            attachment("c.crt", &certificate),
            attachment("c.key", key),
        ];
        let imported = import(&f).ok().unwrap();
        assert!(can_save(&f, &imported.review), "{:?}", imported.review);
        assert_eq!(imported.review.sign_in.len(), prompts);
    }
    f = file("client\nremote vpn.invalid\nremote-cert-tls server\npkcs12 c.p12\n");
    f.files = vec![attachment("c.p12", &pkcs12)];
    let imported = import(&f).ok().unwrap();
    assert!(can_save(&f, &imported.review), "{:?}", imported.review);
    assert_eq!(imported.material.get(Material::Pkcs12), Some(&pkcs12[..]));
}
