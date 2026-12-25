use super::*;
use std::{collections::BTreeSet, fs, path::PathBuf};

const PIN: &str = "pin-sha256:AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA=";
const IDLE: &str = "{idle}";

fn folder() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("testdata/openconnect")
}

fn load(name: &str) -> String {
    let text = fs::read_to_string(folder().join(format!("{name}.txt"))).unwrap();
    match text.strip_prefix("# written-from-notes\n") {
        Some(rest) => rest.into(),
        None => text,
    }
}

fn describe(event: &Event) -> String {
    match event {
        Event::Certificate(c) => format!("certificate {} {:?} {}", c.server, c.port, c.reason),
        Event::Select { label, choices } => format!("select {label} = {choices:?}"),
        Event::Input { label, context } => format!("input {label} {context:?}"),
        Event::Unknown => "unknown".into(),
    }
}

/// Events, each with the signal at that moment, and the signal at the end.
/// `cut` gives the pieces in which one stretch of output arrives.
fn replay(text: &str, mut cut: impl FnMut(&str) -> Vec<Vec<u8>>) -> Vec<String> {
    let mut reader = Reader::default();
    let mut seen = Vec::new();
    let mut note = |reader: &Reader, event: Option<Event>| {
        if let Some(event) = event {
            let mut text = describe(&event);
            if let Some(signal) = signal(reader.lines(), reader.context()) {
                text += &format!(" <{signal:?}>");
            }
            seen.push(text);
        }
    };
    let mut parts = text.split(IDLE).peekable();
    while let Some(part) = parts.next() {
        for piece in cut(part) {
            let event = reader.push(&piece);
            note(&reader, event);
        }
        if parts.peek().is_some() {
            let event = reader.idle();
            note(&reader, event);
            assert!(!matches!(
                reader.idle(),
                Some(Event::Input { .. } | Event::Select { .. } | Event::Certificate(_))
            ));
        }
    }
    if let Some(signal) = signal(reader.lines(), reader.context()) {
        seen.push(format!("end <{signal:?}>"));
    }
    seen
}

fn whole(text: &str) -> Vec<String> {
    replay(text, |part| vec![part.into()])
}

const PASSWORD: &str = r#"input Password: ["Please enter your password."]"#;
const FAILED: &str =
    r#"input Password: ["Login failed.", "Please enter your password."] <Rejected>"#;
const CODE: &str = r#"input Password: ["Please enter your OTP password."]"#;
const GROUPS: &str = r#"select Group = ["Staff network", "admins"]"#;
const CHALLENGE: &str = r#"input Challenge: ["XML 2FA challenge from 'gateway'  throw in an illegal unquoted ampersand"]"#;
const KEY_THEN_PORTAL: [&str; 2] = [
    "input Enter PEM pass phrase: []",
    r#"input Password: ["Please login to this fake GP VPN portal"]"#,
];
const GATEWAYS: &str = r#"select GATEWAY = ["foo", "bar", "baz"]"#;

fn expected() -> Vec<(&'static str, Vec<&'static str>)> {
    vec![
        ("9.21/password", vec![]),
        ("9.21/wrong-password", vec![FAILED, "end <Rejected>"]),
        (
            "9.21/wrong-password-typed",
            vec![PASSWORD, FAILED, "end <Rejected>"],
        ),
        (
            "9.21/no-username",
            vec![
                r#"input Username: ["Please enter your username."]"#,
                PASSWORD,
            ],
        ),
        ("9.21/one-time-code", vec![CODE]),
        ("9.21/one-time-code-wrong", vec![CODE, "end <Unauthorized>"]),
        ("9.01/one-time-code-wrong", vec![CODE, "end <Unauthorized>"]),
        ("9.21/group-select", vec![GROUPS, PASSWORD]),
        ("9.21/group-saved", vec![]),
        ("9.21/group-unknown", vec!["end <Unauthorized>"]),
        (
            "9.12/group-unknown",
            vec![
                r#"select Group = ["Staff network", "admins"] <GroupGone>"#,
                "end <GroupGone>",
            ],
        ),
        (
            "9.01/group-unknown",
            vec![
                r#"select Group = ["Staff network", "admins"] <GroupGone>"#,
                "end <GroupGone>",
            ],
        ),
        ("9.21/no-certificate", vec!["end <NoCertificate>"]),
        ("9.01/no-certificate", vec!["end <NoCertificate>"]),
        ("9.21/no-certificate-password", vec!["end <NoCertificate>"]),
        ("9.01/no-certificate-password", vec!["end <NoCertificate>"]),
        (
            "9.21/pem-passphrase",
            vec![
                "input Enter PEM pass phrase: []",
                "input Enter PEM pass phrase: [] <DecryptFailed>",
            ],
        ),
        (
            "9.21/pkcs12-passphrase",
            vec![
                "input Enter PKCS#12 pass phrase: []",
                "input Enter PKCS#12 pass phrase: [] <DecryptFailed>",
            ],
        ),
        (
            "9.21/banner",
            vec![
                r#"input Username: ["Authorised users only", "Please enter your username."]"#,
                PASSWORD,
            ],
        ),
        (
            "9.21/certificate-issuer",
            vec![
                "certificate vpn-server Some(4431) The certificate issuer is unknown.",
                PASSWORD,
            ],
        ),
        (
            "9.21/certificate-refused",
            vec!["certificate vpn-server Some(4431) The certificate issuer is unknown."],
        ),
        (
            "9.21/certificate-name",
            vec![
                "certificate 198.18.3.10 Some(4431) The certificate does not match the server name.",
                PASSWORD,
            ],
        ),
        ("9.21/browser", vec!["end <Browser>"]),
        ("9.21/gp-saml-redirect", vec!["end <Browser>"]),
        ("9.01/gp-saml-redirect", vec!["end <Browser>"]),
        ("notes/gp-saml-post", vec!["end <Browser>"]),
        ("notes/no-sso-handler", vec!["end <Browser>"]),
        ("9.21/gp-one-gateway", vec![]),
        ("9.21/gp-gateways", vec![GATEWAYS]),
        ("9.12/gp-gateways", vec![GATEWAYS]),
        ("9.01/gp-gateways", vec![GATEWAYS]),
        ("9.12/gp-one-gateway", vec![]),
        ("9.01/gp-one-gateway", vec![]),
        ("9.21/gp-pipe-in-gateway", vec!["unknown"]),
        ("9.12/gp-pipe-in-gateway", vec!["unknown"]),
        ("9.01/gp-pipe-in-gateway", vec!["unknown"]),
        ("9.12/gp-saml-redirect", vec!["end <Browser>"]),
        ("9.21/gp-challenge", vec![CHALLENGE]),
        ("9.12/gp-challenge", vec![CHALLENGE]),
        // This version cannot read the challenge and gives up.
        ("9.01/gp-challenge", vec![]),
        ("9.21/gp-key-passphrase", KEY_THEN_PORTAL.into()),
        ("9.12/gp-key-passphrase", KEY_THEN_PORTAL.into()),
        ("9.01/gp-key-passphrase", KEY_THEN_PORTAL.into()),
        (
            // Nothing was typed yet: the client tried the password from stdin.
            "9.21/nc-key-passphrase-stdin",
            vec![
                "input Enter PKCS#12 pass phrase: [] <DecryptFailed>",
                r#"input password: ["frmLogin"]"#,
                r#"input token_code: ["frmTotpToken"]"#,
            ],
        ),
        ("9.21/form-list-newline", vec!["unknown"]),
        ("9.21/form-list-pretty", vec!["unknown"]),
        ("9.21/form-list-newline-brackets", vec!["unknown"]),
        // The recording went on with an answer that the client refused. The owner
        // ends the client at the first of these.
        ("9.21/form-list-non-ascii", vec!["unknown", "unknown"]),
        ("9.21/form-list-two-brackets", vec!["unknown", "unknown"]),
        (
            "9.21/form-key-label",
            vec![r#"input Username: ["Hello"]"#, "unknown"],
        ),
        ("9.21/form-label-newline", vec!["unknown"]),
        (
            "9.21/fortinet-code",
            vec![r#"input Code: ["Please enter your tokeninfo code (1 remaining)"]"#],
        ),
        (
            "9.21/fortinet-code-html",
            vec![r#"input credential: ["Please enter your HTML 2FA code (1 remaining)"]"#],
        ),
        (
            "9.21/f5-domains",
            vec![r#"select domain = ["foo", "bar", "baz"]"#],
        ),
        (
            "9.21/nc-realms",
            vec![r#"select realm = ["foo", "bar", "baz"]"#],
        ),
        (
            "9.21/nc-token",
            vec![r#"input token_code: ["frmTotpToken"]"#],
        ),
    ]
}

#[test]
fn transcripts_give_the_same_events_whole_and_split_at_every_byte() {
    for (name, events) in expected() {
        let text = load(name);
        assert_eq!(whole(&text), events, "{name}");
        let bytes = |part: &str| part.bytes().map(|b| vec![b]).collect();
        assert_eq!(replay(&text, bytes), events, "{name} byte by byte");
        for at in 1..text.replace(IDLE, "").len() {
            let mut start = 0;
            let split = |part: &str| {
                let here = at.saturating_sub(start).min(part.len());
                start += part.len();
                let (one, two) = part.as_bytes().split_at(here);
                vec![one.to_vec(), two.to_vec()]
            };
            assert_eq!(replay(&text, split), events, "{name} split at {at}");
        }
    }
}

#[test]
fn every_transcript_is_tested() {
    let mut files = BTreeSet::new();
    for version in fs::read_dir(folder()).unwrap() {
        let version = version.unwrap();
        for file in fs::read_dir(version.path()).unwrap() {
            let file = file.unwrap().file_name().into_string().unwrap();
            let version = version.file_name().into_string().unwrap();
            files.insert(format!("{version}/{}", file.strip_suffix(".txt").unwrap()));
        }
    }
    let tested = expected()
        .into_iter()
        .map(|(name, _)| name.into())
        .collect();
    assert_eq!(files, tested);
}

fn ask(text: &str) -> Option<Event> {
    let mut reader = Reader::default();
    assert!(reader.push(text.as_bytes()).is_none());
    reader.idle()
}

fn asked(text: &str) -> String {
    ask(text).map_or("nothing".into(), |event| describe(&event))
}

#[test]
fn only_a_list_with_one_reading_is_a_choice() {
    for (text, event) in [
        ("Group: [a|b]:", r#"select Group = ["a", "b"]"#),
        ("Group: [a|b]: ", r#"select Group = ["a", "b"]"#),
        ("realm [a|b]:", r#"select realm = ["a", "b"]"#),
        ("Group: [HR [EU]|b]:", r#"select Group = ["HR [EU]", "b"]"#),
        ("Group [EU]: [a|b]:", r#"select Group [EU] = ["a", "b"]"#),
        ("Group [EU] [a|b]:", "unknown"),
        ("Code [6 digits]:", "input Code [6 digits]: []"),
        ("Yes or no?", "input Yes or no? []"),
        ("Group: [one]:", "unknown"),
        ("Group: [a||b]:", "unknown"),
        ("Group: [|b]:", "unknown"),
        ("Group: [Staff | HR|admins]:", "unknown"),
        ("Staff|HR: [a|b]:", "unknown"),
        ("Group: [a [|b]:", "unknown"),
        ("Group: [a] [x|b]:", "unknown"),
        ("Group: [B?ro|b]:", "unknown"),
        ("Gr?n: [a|b]:", r#"select Gr?n = ["a", "b"]"#),
        ("mins]:", "unknown"),
        ("]:", "unknown"),
        ("a] [b]:", "unknown"),
        ("Group: [a\u{1b}[1m|b]:", "unknown"),
        ("[a|b]:", "unknown"),
        ("a|b]:", "unknown"),
        ("Please wait", "unknown"),
        ("", "nothing"),
        (" ", "nothing"),
        ("Done.\n", "nothing"),
        ("Group: [a|b\nx [y]:", "unknown"),
        ("Group: [a\nx [c|d]:", "unknown"),
        ("Group: [a]|b\nx [y]:", "unknown"),
        (
            "Welcome [guest]\nGroup: [a|b]:",
            r#"select Group = ["a", "b"]"#,
        ),
    ] {
        assert_eq!(asked(text), event, "{text:?}");
    }
    let list = |n: usize| format!("Group: [{}]:", vec!["x"; n].join("|"));
    assert!(matches!(ask(&list(2)), Some(Event::Select { .. })));
    assert!(matches!(ask(&list(64)), Some(Event::Select { .. })));
    assert!(matches!(ask(&list(65)), Some(Event::Unknown)));
    let mut reader = Reader::default();
    assert!(reader.push(b"Group: [a\xff|b]:").is_none());
    assert!(matches!(reader.idle(), Some(Event::Unknown)));
}

#[test]
fn a_group_or_banner_that_names_saml_is_not_a_browser_sign_in() {
    let saml = load("9.21/group-select").replace("Staff network", "SAML-Staff");
    assert_eq!(
        whole(&saml),
        [r#"select Group = ["SAML-Staff", "admins"]"#, PASSWORD]
    );
    for line in [
        "Our SAML REDIRECT authentication is required via the portal",
        "Group: [SAML POST authentication is required via|b]:b",
        " No SSO handler",
        "Note: Failed to spawn external browser for",
    ] {
        assert_eq!(whole(&format!("{line}\n")), [""; 0], "{line}");
    }
    // Not a complete line yet.
    assert_eq!(whole("No SSO handler"), [""; 0]);
}

#[test]
fn signals_need_the_clients_own_line_or_the_current_context() {
    let of = |text: &str| {
        let mut reader = Reader::default();
        assert!(reader.push(text.as_bytes()).is_none());
        signal(reader.lines(), reader.context())
    };
    for text in [
        "Access denied.\n",
        "LOGIN FAILED for this user\r\n",
        "Authentication failed\n",
        "Error: Invalid credentials\n",
    ] {
        assert_eq!(of(text), Some(Signal::Rejected), "{text:?}");
        let sent = format!("{text}POST https://vpn.invalid/auth\nEnter the code\n");
        assert_eq!(of(&sent), None, "{text:?}");
    }
    assert_eq!(
        of("Got HTTP response: HTTP/1.0 401 Authentication failed\r\n"),
        Some(Signal::Unauthorized)
    );
    for text in [
        "Got HTTP response: HTTP/1.1 401 UNAUTHORIZED\n",
        "Got HTTP response: HTTP/1.1 403 No certificate\n",
        "HTTP/1.1 401 No certificate\n",
        "The Auth choice \"x\" not available\n",
        "We Failed to decrypt it\n",
    ] {
        assert_eq!(of(text), None, "{text:?}");
    }
}

#[test]
fn the_fields_of_one_form_share_their_context() {
    let form = "POST https://vpn.invalid/\nSign in here\nUsername:{idle}Password:{idle}\nPOST https://vpn.invalid/\nCode:{idle}";
    assert_eq!(
        whole(form),
        [
            r#"input Username: ["Sign in here"]"#,
            r#"input Password: ["Sign in here"]"#,
            "input Code: []"
        ]
    );
}

#[test]
fn an_unfinished_line_can_go_on() {
    let mut reader = Reader::default();
    assert!(reader.push(b"Pass").is_none());
    assert!(matches!(reader.idle(), Some(Event::Unknown)));
    assert!(matches!(reader.idle(), Some(Event::Unknown)));
    assert_eq!(reader.unfinished(), "Pass");
    assert!(reader.push(b"word:").is_none());
    assert!(matches!(reader.idle(), Some(Event::Input { label, .. }) if label == "Password:"));
    assert!(reader.idle().is_none());
    assert!(reader.push(b"").is_none());
    assert!(reader.idle().is_none());
}

#[test]
fn at_most_64_kib_between_prompts() {
    let mut reader = Reader::default();
    // Every prompt starts a new count.
    for _ in 0..3 {
        assert!(reader.push(b"POST https://vpn.invalid/\n").is_none());
        assert!(reader.push(&vec![b'x'; LIMIT - 27]).is_none());
        assert!(reader.push(b":").is_none());
        assert_eq!(reader.size, LIMIT);
        assert!(matches!(reader.idle(), Some(Event::Input { .. })));
    }
    let mut reader = Reader::default();
    assert!(reader.push(&vec![b'\n'; LIMIT]).is_none());
    assert!(matches!(reader.push(b"x"), Some(Event::Unknown)));
    assert!(matches!(reader.idle(), Some(Event::Unknown)));
    assert!(matches!(reader.push(b"Password:"), Some(Event::Unknown)));
    // Many fields cannot collect an endless context either.
    let mut reader = Reader::default();
    let message = [vec![b'x'; LIMIT / 2], b"\nField:".to_vec()].concat();
    assert!(reader.push(&message).is_none());
    assert!(reader.idle().is_some());
    assert!(reader.push(&message).is_none());
    assert!(reader.idle().is_some());
    assert!(matches!(reader.push(&message), Some(Event::Unknown)));
}

fn question(before: &str) -> String {
    format!(
        "{before}Certificate from VPN server \"portal.invalid\" failed verification.\nReason: signer not found\nTo trust this server in future, perhaps add this to your command line:\n    --servercert {PIN}\n{TRUST}"
    )
}

fn certificate(text: &str) -> Option<Certificate> {
    match Reader::default().push(text.as_bytes()) {
        Some(Event::Certificate(certificate)) => Some(certificate),
        Some(Event::Unknown) => None,
        _ => panic!("the question was not recognised"),
    }
}

#[test]
fn the_port_belongs_to_the_server_of_the_question() {
    let port = |before: &str| certificate(&question(before)).unwrap().port;
    let tls = "SSL negotiation with portal.invalid\n";
    for (address, expected) in [
        ("192.0.2.12:4443", Some(4443)),
        ("[2001:db8::12]:443", Some(443)),
        ("portal.invalid:443", None),
        ("192.0.2.1:0", None),
        ("192.0.2.1:99999", None),
        ("192.0.2.1", None),
    ] {
        assert_eq!(port(&format!("Connected to {address}\n{tls}")), expected);
    }
    let first = "Connected to 192.0.2.1:8443\nSSL negotiation with portal.invalid\n";
    assert_eq!(port(&format!("{first}{tls}")), Some(8443));
    assert_eq!(
        port("Connected to 192.0.2.1:443\nSSL negotiation with other.invalid\n"),
        None
    );
    assert_eq!(
        port(&format!("{first}SSL negotiation with other.invalid\n{tls}")),
        None
    );
    assert_eq!(port(&format!("{first}Connected to proxy\n{tls}")), None);
    assert_eq!(port(""), None);
}

#[test]
fn a_damaged_certificate_question_offers_no_trust() {
    let whole = question("");
    let value = certificate(&whole).unwrap();
    assert_eq!(value.fingerprint, PIN);
    assert_eq!(value.reason, "The certificate issuer is unknown.");
    for text in [
        TRUST.into(),
        whole.replace(PIN, "sha1:ab"),
        whole.replace("portal.invalid", "invalid server"),
        whole.replace("Reason: ", ""),
        whole.replace("To trust", "Trust"),
    ] {
        assert!(certificate(&text).is_none());
        let mut reader = Reader::default();
        reader.push(text.as_bytes());
        assert!(matches!(reader.idle(), Some(Event::Unknown)));
    }
}

#[test]
fn the_certificate_question_is_no_context_of_a_later_prompt() {
    let text = question("GET https://portal.invalid/\n") + "{idle}Welcome\nPassword:{idle}";
    assert_eq!(whole(&text)[1], r#"input Password: ["Welcome"]"#);
}

#[test]
fn debug_output_has_no_text() {
    let mut reader = Reader::default();
    reader.push(b"hidden-context\nhidden-label:");
    let mut shown = format!("{reader:?}");
    shown += &format!("{:?}", reader.idle());
    shown += &format!("{:?}", ask("hidden-label: [hidden-a|hidden-b]:"));
    shown += &format!("{:?}", Reader::default().push(question("").as_bytes()));
    shown += &format!("{:?}", certificate(&question("")));
    for text in ["hidden", "portal", "sha256"] {
        assert!(!shown.contains(text));
    }
}

#[test]
fn random_output_never_panics() {
    const PIECES: [&[u8]; 16] = [
        b"\n",
        b"\r",
        b":",
        b"?",
        b"|",
        b" [",
        b"]:",
        b"]",
        b"\xff",
        b"\xe2\x82",
        "\u{20ac}".as_bytes(),
        TRUST.as_bytes(),
        b"    --servercert ",
        b"Connected to ",
        b"SSL negotiation with ",
        b" gateway servers available:",
    ];
    let mut state = 0x9e37_79b9_7f4a_7c15u64;
    let mut next = || {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        state
    };
    for _ in 0..2000 {
        let mut reader = Reader::default();
        for _ in 0..next() % 60 {
            let n = next();
            let piece = PIECES.get((n % 24) as usize).map(|p| p.to_vec());
            reader.push(&piece.unwrap_or_else(|| next().to_le_bytes().to_vec()));
            if n >> 60 < 3 {
                reader.idle();
            }
            signal(reader.lines(), reader.context());
            assert!(reader.size <= LIMIT);
            reader.unfinished();
        }
    }
}

#[test]
fn a_key_passphrase_is_asked_for_only_before_the_first_handshake() {
    let connected = "POST https://vpn.invalid/\nConnected to 192.0.2.1:443\n";
    let tls = "SSL negotiation with vpn.invalid\n";
    for label in KEY_PROMPTS {
        assert_eq!(
            asked(&format!("{connected}{label}")),
            format!("input {label} []")
        );
        // The last text imitates a new connection.
        for before in [String::new(), "Hello\n".into(), connected.into()] {
            let text = format!("{connected}{tls}{before}{label}");
            assert_eq!(asked(&text), "unknown", "{text:?}");
        }
    }
    let other = format!("{connected}{tls}Enter code:");
    assert_eq!(asked(&other), "input Enter code: []");
}

#[test]
fn only_the_clients_own_lines_are_hidden() {
    for said in [
        "Connected to Example Corp. Enter the code from your token.",
        "Connected to Example Corp: 443",
        "Connected to HTTPS on our server. Enter the code.",
        "Failed to connect to your phone. Enter a backup code.",
        "Failed to connect to your phone: enter a backup code.",
        "Failed to complete authentication? Call the help desk.",
        "Unexpected sign-in result from server",
        "Using client certificate 'x' is not allowed",
    ] {
        let text = format!("POST https://vpn.invalid/\n{said}\nCode:");
        assert_eq!(asked(&text), format!("input Code: [{said:?}]"));
    }
    for own in [
        "Connected to 192.0.2.1:443",
        "Connected to [fe80::1%eth0]:443",
        "Connected to HTTPS on vpn.invalid with ciphersuite TLSv1.3-TLS_AES_256_GCM_SHA384",
        "Failed to connect to 192.0.2.1:443: Connection refused",
        "Failed to connect to host vpn.invalid",
        "Failed to open HTTPS connection to vpn.invalid",
        "Unexpected 401 result from server",
    ] {
        assert_eq!(asked(&format!("{own}\nCode:")), "input Code: []", "{own}");
    }
}

#[test]
fn a_label_that_ends_with_a_newline_is_unknown() {
    for text in ["Hello\nPassword:\n", "Really? \r\n\n "] {
        assert_eq!(asked(text), "unknown", "{text:?}");
    }
    for text in [
        "Password:\nPOST https://vpn.invalid/\n",
        "GET https://vpn.invalid/?\n",
        "Got HTTP response: HTTP/1.1 401 Who?\n",
        "Password:\nHello\n",
    ] {
        assert_eq!(asked(text), "nothing", "{text:?}");
    }
    // It may have been a message. What follows is read as usual.
    let mut reader = Reader::default();
    assert!(reader.push(b"Your code:\n").is_none());
    assert!(matches!(reader.idle(), Some(Event::Unknown)));
    assert_eq!(reader.unfinished(), "Your code:");
    assert!(reader.push(b"Code:").is_none());
    assert!(matches!(reader.idle(), Some(Event::Input { .. })));
    // The newline after a typed password is not a question.
    assert!(reader.push(b"\n").is_none());
    assert!(reader.idle().is_none());
}

#[test]
fn a_browser_marker_after_an_answer_is_seen() {
    let mut reader = Reader::default();
    assert!(reader.push(b"Username:").is_none());
    assert!(reader.idle().is_some());
    for byte in b"Failed to spawn external browser for https://vpn.invalid/\n" {
        assert!(reader.push(&[*byte]).is_none());
    }
    assert_eq!(
        signal(reader.lines(), reader.context()),
        Some(Signal::Browser)
    );
}
