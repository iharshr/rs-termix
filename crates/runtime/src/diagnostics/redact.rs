//! Removes credentials from text before it is logged, shown or exported. It
//! prefers hiding a harmless value to keeping a secret one.
const HIDDEN: &str = "[redacted]";
/// Shortest run of key-like characters treated as a secret by itself.
const LONG: usize = 32;

/// Strip private key blocks, authorization values, `password=` style pairs, JSON
/// string values, URL credentials and queries, provider tokens and long encoded
/// strings. Redact before shortening text: a cut
/// can leave a fragment of a secret that no longer looks like one.
pub(crate) fn redact(text: &str) -> String {
    let text = json_values(&pairs(&environment(&pem(text))));
    let text = after_word(&basic(&bearer(&text)));
    encoded(&tokens(&userinfo(&url_credentials(&text))))
}

fn pem(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    // An end marker without a beginning means the start of a key was cut off.
    if let Some(end) = rest.find("-----END ")
        && rest.find("-----BEGIN ").is_none_or(|begin| end < begin)
    {
        out.push_str(HIDDEN);
        let tail = &rest[end + "-----END ".len()..];
        rest = tail.find("-----").map_or("", |end| &tail[end + 5..]);
    }
    while let Some(start) = rest.find("-----BEGIN ") {
        out.push_str(&rest[..start]);
        out.push_str(HIDDEN);
        // Without an end marker everything that follows may be key material.
        rest = rest[start..]
            .find("-----END ")
            .map(|end| &rest[start + end + "-----END ".len()..])
            .and_then(|tail| tail.find("-----").map(|end| &tail[end + 5..]))
            .unwrap_or_default();
    }
    out + rest
}

/// Compose quotes environment values in these errors, under any variable name.
fn environment(text: &str) -> String {
    text.split_inclusive('\n')
        .map(|line| {
            let lower = line.to_ascii_lowercase();
            let cut = ["invalid interpolation format", ".environment."]
                .iter()
                .filter_map(|mark| lower.find(mark).map(|at| at + mark.len()))
                .min();
            match cut {
                Some(at) if !line[at..].trim().is_empty() => {
                    let space = if line[..at].ends_with('.') { "" } else { " " };
                    let end = &line[line.trim_end_matches(['\r', '\n']).len()..];
                    format!("{}{space}{HIDDEN}{end}", &line[..at])
                }
                _ => line.to_owned(),
            }
        })
        .collect()
}

/// Words of a name such as `X-Registry-Auth`, `DB_PASS` or `accessKey`.
fn words(name: &str) -> Vec<String> {
    let mut words = vec![String::new()];
    let mut lower = false;
    for c in name.chars() {
        if !c.is_ascii_alphanumeric() || (lower && c.is_ascii_uppercase()) {
            words.push(String::new());
        }
        lower = c.is_ascii_lowercase();
        if let Some(word) = words.last_mut().filter(|_| c.is_ascii_alphanumeric()) {
            word.push(c.to_ascii_lowercase());
        }
    }
    words.retain(|word| !word.is_empty());
    words
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Name {
    /// Unambiguous, wherever it appears in the name.
    Secret,
    /// A short word that also occurs in ordinary text and Rust paths.
    Short,
    /// `code` can be an authorization code or an exit status.
    Code,
}

fn secret_name(name: &str) -> Option<Name> {
    let words = words(name);
    let name = words.concat();
    let contains = [
        "authorization",
        "password",
        "passwd",
        "passphrase",
        "passcode",
        "passkey",
        "secret",
        "token",
        "apikey",
        "privatekey",
        "accesskey",
        "credential",
        "cookie",
        "signature",
    ];
    if name == "otp" || contains.iter().any(|word| name.contains(word)) {
        Some(Name::Secret)
    } else if ["pass", "pwd", "psk", "auth", "auths", "sshkey"]
        .iter()
        .any(|end| name.ends_with(end))
        || name == "session"
        || words
            .iter()
            .any(|w| ["key", "keys", "pass", "pwd", "psk", "pin", "auth", "sig"].contains(&&**w))
    {
        Some(Name::Short)
    } else if words.last().is_some_and(|word| word == "code") {
        Some(Name::Code)
    } else {
        None
    }
}

/// Hide the value of a named secret: the quoted string, or the rest of the line
/// because an unquoted password can contain any separator.
fn pairs(text: &str) -> String {
    let named = |c: char| c.is_ascii_alphanumeric() || c == '_' || c == '-';
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(start) = rest.find(named) {
        let name_end = rest[start..]
            .find(|c| !named(c))
            .map_or(rest.len(), |n| start + n);
        let name = &rest[start..name_end];
        let after = &rest[name_end..];
        let value = secret_name(name)
            .filter(|kind| *kind == Name::Secret || !after.starts_with("::"))
            .and_then(|kind| {
                let value = value_start(name, after)?;
                // Exit statuses and HTTP status codes stay readable.
                let status = after[value..]
                    .split(|c: char| !c.is_ascii_alphanumeric())
                    .next()
                    .is_some_and(|v| v.len() <= 3 && v.bytes().all(|b| b.is_ascii_digit()));
                (kind != Name::Code || !status).then_some(value)
            });
        let Some(value) = value.map(|n| name_end + n) else {
            out.push_str(&rest[..name_end]);
            rest = &rest[name_end..];
            continue;
        };
        out.push_str(&rest[..value]);
        rest = &rest[value..];
        let quote = rest
            .chars()
            .next()
            .filter(|c| matches!(c, '"' | '\'' | '`'));
        let end = match quote {
            Some(quote) => closing(&rest[1..], quote).map_or(rest.len(), |n| n + 2),
            None => rest.find(['\r', '\n']).unwrap_or(rest.len()),
        };
        if end > 0 {
            out.push_str(HIDDEN);
        }
        rest = &rest[end..];
    }
    out + rest
}
/// Offset of the value after `name`, or None if this is only a word in a sentence.
fn value_start(name: &str, after: &str) -> Option<usize> {
    let blank = |c: char| c == ' ' || c == '\t';
    let separator = after.trim_start_matches(|c| blank(c) || matches!(c, '"' | '\'' | '`' | '\\'));
    let value = if let Some(value) = separator.strip_prefix([':', '=']) {
        // `=>`, `:=` and `==`
        value.trim_start_matches(['=', '>'])
    } else if name.starts_with("--") && after.starts_with(blank) {
        after
    } else {
        return None;
    };
    let inline = value.trim_start_matches(blank);
    // Formatted JSON can put a quoted value on the next line, and a prompt such
    // as `Password:` can be followed by the value.
    let next = value.trim_start();
    let value = if next.starts_with('"') || inline.starts_with(['\r', '\n']) {
        next
    } else {
        inline
    };
    Some(after.len() - value.len())
}
fn closing(text: &str, quote: char) -> Option<usize> {
    let mut escaped = false;
    text.char_indices().find_map(|(at, c)| {
        let end = c == quote && !escaped;
        escaped = c == '\\' && !escaped;
        end.then_some(at)
    })
}

/// Tokens quoted outside a header, for example in a client library's error.
fn bearer(text: &str) -> String {
    const WORD: &str = "bearer ";
    // ASCII lowercasing keeps byte offsets.
    let lower = text.to_ascii_lowercase();
    let mut out = String::with_capacity(text.len());
    let mut at = 0;
    while let Some(found) = lower[at..].find(WORD) {
        let word = at + found + WORD.len();
        let token = word + (text[word..].len() - text[word..].trim_start().len());
        let end = text[token..]
            .find(|c: char| c.is_whitespace() || matches!(c, '"' | '\'' | '`'))
            .map_or(text.len(), |n| token + n);
        out.push_str(&text[at..token]);
        if end > token {
            out.push_str(HIDDEN);
        }
        at = end;
    }
    out + &text[at..]
}

/// Every string or list value of a JSON member: the content is unrecognised.
fn json_values(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(found) = rest.find("\":") {
        let after = &rest[found + 2..];
        let value = rest.len() - after.trim_start().len();
        out.push_str(&rest[..value]);
        rest = &rest[value..];
        let end = if rest.starts_with(HIDDEN) {
            0
        } else if let Some(string) = rest.strip_prefix('"') {
            closing(string, '"').map_or(rest.len(), |n| n + 2)
        } else if rest.starts_with('[') {
            rest.find(['\r', '\n']).unwrap_or(rest.len())
        } else {
            0
        };
        if end > 0 {
            out.push_str(HIDDEN);
        }
        rest = &rest[end..];
    }
    out + rest
}

/// `Basic` credentials quoted outside a header. Ordinary words stay.
fn basic(text: &str) -> String {
    const WORD: &str = "basic ";
    let lower = text.to_ascii_lowercase();
    let mut out = String::with_capacity(text.len());
    let mut at = 0;
    while let Some(found) = lower[at..].find(WORD) {
        let word = at + found + WORD.len();
        let token = word + (text[word..].len() - text[word..].trim_start().len());
        let end = text[token..]
            .find(|c: char| !(c.is_ascii_alphanumeric() || "+/=_-".contains(c)))
            .map_or(text.len(), |n| token + n);
        let value = &text[token..end];
        let encoded = value.len() >= 8
            && value
                .bytes()
                .skip(1)
                .any(|b| b.is_ascii_uppercase() || b.is_ascii_digit() || b"+/=".contains(&b));
        out.push_str(&text[at..token]);
        out.push_str(if encoded { HIDDEN } else { value });
        at = end;
    }
    out + &text[at..]
}

/// A value named without a separator, as in `identity token abc123 expired`.
fn after_word(text: &str) -> String {
    const WORDS: [&str; 6] = [
        "token ",
        "password ",
        "passwd ",
        "passphrase ",
        "passcode ",
        "secret ",
    ];
    let lower = text.to_ascii_lowercase();
    let mut out = String::with_capacity(text.len());
    let mut at = 0;
    // Visiting each space once keeps a long log linear.
    for (space, _) in lower.match_indices(' ') {
        let word = space + 1;
        if word <= at || !WORDS.iter().any(|w| lower[..word].ends_with(w)) {
            continue;
        }
        let token = word + (text[word..].len() - text[word..].trim_start_matches(' ').len());
        let end = text[token..]
            .find(|c: char| c.is_whitespace() || matches!(c, '"' | '\'' | '`' | ',' | ';'))
            .map_or(text.len(), |n| token + n);
        let value = &text[token..end];
        let secret = value.len() >= 5
            && !value.starts_with(['/', '.', '~', '-'])
            && value.bytes().any(|b| b.is_ascii_digit())
            && value.bytes().any(|b| b.is_ascii_alphabetic());
        out.push_str(&text[at..token]);
        out.push_str(if secret { HIDDEN } else { value });
        at = end;
    }
    out + &text[at..]
}

/// URL userinfo and the whole query string.
fn url_credentials(text: &str) -> String {
    let stop = |c: char| c.is_whitespace() || matches!(c, '"' | '\'' | '`');
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(start) = rest.find("://") {
        let start = start + 3;
        out.push_str(&rest[..start]);
        rest = &rest[start..];
        let end = rest
            .find(|c: char| stop(c) || matches!(c, '/' | '?' | '#'))
            .unwrap_or(rest.len());
        if let Some(at) = rest[..end].rfind('@') {
            out.push_str(HIDDEN);
            rest = &rest[at..];
        }
        let end = rest.find(stop).unwrap_or(rest.len());
        let url = &rest[..end];
        if let Some(query) = url
            .find('?')
            .filter(|q| url.find('#').is_none_or(|h| *q < h))
        {
            let query = query + 1;
            let fragment = url[query..].find('#').map_or(end, |n| query + n);
            out.push_str(&url[..query]);
            if fragment > query {
                out.push_str(HIDDEN);
            }
            rest = &rest[fragment..];
        }
    }
    out + rest
}

/// `user:password@host` written without a scheme.
fn userinfo(text: &str) -> String {
    text.split_inclusive(|c: char| c.is_whitespace() || matches!(c, '"' | '\'' | '`'))
        .map(|word| match word.rfind('@') {
            Some(at)
                if !word.contains("://")
                    && word[..at].contains(':')
                    // An image reference pinned by digest is not a login.
                    && !word[at + 1..].starts_with("sha256:") =>
            {
                format!("{HIDDEN}{}", &word[at..])
            }
            _ => word.to_owned(),
        })
        .collect()
}

/// Provider tokens and key ids, recognised by prefix whatever their length.
fn tokens(text: &str) -> String {
    const PREFIXES: [&str; 14] = [
        "ghp_",
        "gho_",
        "ghu_",
        "ghs_",
        "ghr_",
        "github_pat_",
        "glpat-",
        "dckr_pat_",
        "sk-",
        "xoxa-",
        "xoxb-",
        "xoxp-",
        "AKIA",
        "ASIA",
    ];
    let key = |c: char| c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '.');
    let secret = |run: &str| {
        run.match_indices(|c: char| c.is_ascii_alphabetic())
            .filter(|(at, _)| !run[..*at].ends_with(|c: char| c.is_ascii_alphanumeric()))
            .any(|(at, _)| {
                let tail = &run[at..];
                // A JSON web token starts with an encoded `{"`.
                (tail.starts_with("eyJ") && tail.len() >= 8)
                    || PREFIXES.iter().any(|prefix| {
                        // AWS ids are long; the prefixes alone are words.
                        let least = if prefix.starts_with('A') { 8 } else { 2 };
                        tail.strip_prefix(prefix).is_some_and(|v| v.len() >= least)
                    })
            })
    };
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(start) = rest.find(key) {
        out.push_str(&rest[..start]);
        rest = &rest[start..];
        let end = rest.find(|c| !key(c)).unwrap_or(rest.len());
        let run = &rest[..end];
        out.push_str(if secret(run) { HIDDEN } else { run });
        rest = &rest[end..];
    }
    out + rest
}

/// Long base64, base64url and hexadecimal strings, but not ordinary paths.
fn encoded(text: &str) -> String {
    let key = |c: char| c.is_ascii_alphanumeric() || matches!(c, '+' | '/' | '_' | '-');
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(start) = rest.find(key) {
        out.push_str(&rest[..start]);
        rest = &rest[start..];
        let end = rest.find(|c| !key(c)).unwrap_or(rest.len());
        let run = &rest[..end];
        out.push_str(if looks_encoded(run) { HIDDEN } else { run });
        rest = &rest[end..];
    }
    out + rest
}
fn looks_encoded(run: &str) -> bool {
    if run.len() < LONG {
        return false;
    }
    let has = |class: fn(&u8) -> bool| run.as_bytes().iter().any(class);
    let digit = has(u8::is_ascii_digit);
    let upper = has(u8::is_ascii_uppercase);
    let lower = has(u8::is_ascii_lowercase);
    // Slashes are about 64 characters apart in base64 and much closer in paths.
    let segment = run.split('/').map(str::len).max().unwrap_or_default();
    if segment >= LONG {
        digit || (upper && lower)
    } else {
        segment >= 20 && digit && upper && lower
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[track_caller]
    fn check(cases: &[(&str, &str)]) {
        for (input, expected) in cases {
            assert_eq!(redact(input), *expected, "{input}");
        }
    }
    #[test]
    fn hides_private_key_blocks() {
        check(&[
            (
                "a\n-----BEGIN OPENSSH PRIVATE KEY-----\nAAAA\nBBBB\n-----END OPENSSH PRIVATE KEY-----\nb",
                "a\n[redacted]\nb",
            ),
            (
                r"x -----BEGIN RSA PRIVATE KEY-----\nAAAA\n-----END RSA PRIVATE KEY----- y",
                "x [redacted] y",
            ),
            ("cut -----BEGIN PRIVATE KEY-----\nAAAA", "cut [redacted]"),
        ]);
    }
    #[test]
    fn hides_authorization_and_bearer_tokens() {
        check(&[
            (
                "GET /\nAuthorization: Basic dXNlcjpw\nHost: x",
                "GET /\nAuthorization: [redacted]\nHost: x",
            ),
            (
                "sent bearer  abc.def-1 to x",
                "sent bearer  [redacted] to x",
            ),
            ("'Bearer abc' é", "'Bearer [redacted]' é"),
            (
                "http://127.0.0.1:4317/#token=short",
                "http://127.0.0.1:4317/#token=[redacted]",
            ),
        ]);
    }
    #[test]
    fn hides_named_values() {
        check(&[
            ("password=a b,c;d\nnext", "password=[redacted]\nnext"),
            ("DB_PASSWORD = 'a b' ok", "DB_PASSWORD = [redacted] ok"),
            (
                r#"{"api_key":"a\"b","port":22}"#,
                r#"{"api_key":[redacted],"port":22}"#,
            ),
            (
                "{\"privateKey\":\n  \"abc\",\n\"port\":22}",
                "{\"privateKey\":\n  [redacted],\n\"port\":22}",
            ),
            (r#"{\"token\":\"abc\"}"#, r#"{\"token\":[redacted]"#),
            ("run --client-secret abc", "run --client-secret [redacted]"),
            ("Cookie: a=b; c=d", "Cookie: [redacted]"),
            ("password=\"unfinished", "password=[redacted]"),
        ]);
    }
    #[test]
    fn hides_url_credentials_and_encoded_strings() {
        check(&[
            (
                "clone https://user:pw@example.com/a failed",
                "clone https://[redacted]@example.com/a failed",
            ),
            ("key 0123456789abcdef0123456789abcdef.", "key [redacted]."),
            (
                "b3BlbnNzaC1rZXktdjEAAAAABG5vbmUAAAAEbm9uZQ==",
                "[redacted]==",
            ),
            (
                "Zm9vYmFyYmF6cXV4MTIzNDU2/Nzg5MGFiY2RlZmdoaWpr",
                "[redacted]",
            ),
        ]);
    }
    #[test]
    fn keeps_ordinary_diagnostics() {
        for text in [
            "",
            "secret service unavailable: no session bus",
            "wrong password or passphrase",
            "ssh://root@",
            "/home/user/Documents/GitHub/rs-termix2/crates/runtime/src/main.rs:12:5",
            "tokio::runtime::scheduler::current_thread::CoreGuard::block_on",
            "network_requires_authentication_and_separate_launch_permissions",
            "OpenSSH_10.2p1, OpenSSL 3.5.4 30 Sep 2025",
            "données – 日本語",
        ] {
            let expected = text.replace("root@", "[redacted]@");
            assert_eq!(redact(text), expected);
        }
    }
    #[test]
    fn hides_every_reviewed_leak() {
        let glpat = "glpat-abcdefghij0123456789";
        let cases: &[(&str, &str)] = &[
            ("pwd=abc", "abc"),
            ("psk=abc", "abc"),
            ("pin: 1234", "1234"),
            ("auth=abc", "abc"),
            ("code=abc", "abc"),
            ("key=abc", "abc"),
            ("secret: abc", "abc"),
            ("sshKey=abc", "abc"),
            ("accessKeyId=abc", "abc"),
            ("passkey=abc", "abc"),
            ("signature=abc", "abc"),
            ("https://h/?sig=abcdef&code=abc", "abc"),
            ("https://h/x?sig=abc123", "abc123"),
            ("GET https://h/x?t=opaque7#top failed", "opaque7"),
            ("AKIAIOSFODNN7EXAMPLE", "IOSFODNN"),
            ("id ASIAIOSFODNN7EXAMPLE refused", "IOSFODNN"),
            ("ghp_abcdefghijkl123", "abcdefghijkl"),
            ("github_pat_11ABC", "11ABC"),
            (glpat, "abcdefghij"),
            ("got gho_ab12, ghs_cd34", "cd34"),
            ("key sk-proj-ab12 refused", "ab12"),
            ("slack xoxb-12-ab xoxa-34 xoxp-56", "12-ab"),
            ("jwt eyJhbGciOi.x.y bad", "hbGciOi"),
            ("DB_PASS=hunter2", "hunter2"),
            ("MYSQL_PWD=hunter2", "hunter2"),
            ("DBPASS: hunter2", "hunter2"),
            ("X-Registry-Auth: abc123", "abc123"),
            ("Cookie: session=abc123", "abc123"),
            ("Set-Cookie: id=abc123; Path=/", "abc123"),
            ("Proxy-Authorization: Basic dXNlcjpw", "dXNlcjpw"),
            ("error: Basic dXNlcjpodW50ZXIy", "dXNlcjpodW50ZXIy"),
            ("sent Bearer abc", "abc"),
            ("error: identity token abc123 expired", "abc123"),
            ("Password:\nhunter2", "hunter2"),
            ("pull user:hunter2@registry.example/v2", "hunter2"),
            (
                "invalid interpolation format for services.web.environment.DB_PASS: \"hunter2$\"",
                "hunter2",
            ),
            (
                "invalid interpolation format for services.web.environment.URL: \"hunter2$\"",
                "hunter2",
            ),
            ("  \"host\": \"internal\",\n  \"user\": \"bob\"", "internal"),
            ("  \"host\": \"internal\", \"user\": \"bob\"", "bob"),
            ("\"Env\": [\"A=hunter2\"]", "hunter2"),
            ("hunter2\n-----END PRIVATE KEY-----\ny", "hunter2"),
        ];
        for (input, secret) in cases {
            let clean = redact(input);
            assert!(!clean.contains(secret), "{input} -> {clean}");
            assert!(clean.contains(HIDDEN), "{input} -> {clean}");
            assert!(!redact(&clean).contains(secret), "{clean}");
        }
    }
    #[test]
    fn keeps_statuses_words_and_references() {
        for text in [
            "exit code: 127",
            "HTTP status code=404",
            "basic authentication failed",
            "Basic Authentication required",
            "task-runner disk-usage ASIA PACIFIC",
            "rs_termix::auth::login failed",
            "invalid token format",
            "image nginx@sha256:abc",
            "git@github.com:owner/repo.git",
            "GET https://h/x#top",
        ] {
            assert_eq!(redact(text), text);
        }
    }
    #[test]
    fn repeated_redaction_is_stable() {
        let once = redact("password=x\nBearer y\nhttps://u:p@h/\n-----BEGIN KEY-----");
        assert_eq!(redact(&once), once);
    }
}
