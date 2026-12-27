//! Bounded, redacted copy of tool output for the local user. It lives only in
//! memory: never persist it, log it or hand it to the assistant routes.
//! `diagnostics::redact` does the general work. This adds what tool output needs:
//! values that span lines, known values, short provider tokens and command flags.
use std::collections::VecDeque;

use crate::streams::{End, Feed, Reader};

const HEAD: usize = 64 * 1024;
const TAIL: usize = 192 * 1024;
pub(super) const MAX_LINE: usize = 32 * 1024;
const MASK: &str = "[redacted]";
/// What a stream keeps for a page that attaches or lags.
const FEED: usize = 2 * 1024 * 1024;
/// The most that is kept of what was printed since `mark`.
const MARKED: usize = 64 * 1024;

/// Keeps the first and last whole lines of a run, and hands every line on to
/// the streams that follow it.
pub(super) struct Log {
    head: Vec<u8>,
    tail: VecDeque<u8>,
    past_head: bool,
    omitted: bool,
    redactor: Redactor,
    /// Lines are redacted before they get here, and are never changed later.
    feed: Feed<String>,
    since_mark: String,
}

impl Log {
    /// Values known to be secret are masked wherever the tool echoes them.
    pub fn new(secrets: impl IntoIterator<Item = String>) -> Self {
        let mut secrets: Vec<String> = secrets
            .into_iter()
            .flat_map(|s| {
                s.lines()
                    .map(|line| line.trim().to_owned())
                    .collect::<Vec<_>>()
            })
            .filter(|s| s.len() >= 6)
            .collect();
        secrets.sort_by_key(|s| std::cmp::Reverse(s.len()));
        Self {
            head: Vec::new(),
            tail: VecDeque::new(),
            past_head: false,
            omitted: false,
            redactor: Redactor {
                secrets,
                hiding: Hiding::Nothing,
            },
            feed: Feed::new(FEED),
            since_mark: String::new(),
        }
    }

    /// Whole redacted lines with their numbers, from `from` or all that is kept.
    pub fn subscribe(&self, from: Option<u64>) -> Reader<String> {
        self.feed.read(from)
    }

    /// No more lines follow.
    pub fn close(&self) {
        self.feed.close(End::new("done", "The job ended."));
    }

    /// Start to collect what one step of a job prints.
    pub fn mark(&mut self) {
        self.since_mark.clear();
    }

    /// The end of what was printed since `mark`.
    pub fn since_mark(&self) -> String {
        self.since_mark.clone()
    }

    /// One line without its terminator. An overlong line is cut at whitespace so
    /// that no token is split into an unrecognizable half.
    pub fn line(&mut self, mut line: &[u8]) {
        if line.len() > MAX_LINE {
            let end = line[..MAX_LINE]
                .iter()
                .rposition(u8::is_ascii_whitespace)
                .unwrap_or(0);
            line = &line[..end];
            self.omitted = true;
        }
        // Redact before anything is dropped, so that a secret spanning lines is
        // recognized even when its first line does not survive.
        for line in plain(line).split('\n') {
            if let Some(line) = self.redactor.line(line) {
                self.store(&line);
            }
        }
    }

    fn store(&mut self, line: &str) {
        self.feed.push(line.to_owned(), line.len() + 1);
        self.since_mark.push_str(line);
        self.since_mark.push('\n');
        if self.since_mark.len() > MARKED {
            let mut cut = self.since_mark.len() - MARKED;
            while !self.since_mark.is_char_boundary(cut) {
                cut += 1;
            }
            self.since_mark.drain(..cut);
        }
        let line = line.as_bytes();
        if !self.past_head && self.head.len() + line.len() < HEAD {
            self.head.extend_from_slice(line);
            self.head.push(b'\n');
            return;
        }
        self.past_head = true;
        self.tail.extend(line);
        self.tail.push_back(b'\n');
        while self.tail.len() > TAIL {
            let end = self.tail.iter().position(|b| *b == b'\n');
            self.tail.drain(..end.map_or(self.tail.len(), |i| i + 1));
            self.omitted = true;
        }
    }

    pub fn render(&self) -> String {
        let tail: Vec<u8> = self.tail.iter().copied().collect();
        format!(
            "{}{}{}",
            String::from_utf8_lossy(&self.head),
            if self.omitted {
                "[... some output omitted ...]\n"
            } else {
                ""
            },
            String::from_utf8_lossy(&tail)
        )
    }
}

/// Drop ANSI escape sequences and other terminal control characters.
fn plain(bytes: &[u8]) -> String {
    let text = String::from_utf8_lossy(bytes);
    let mut out = String::with_capacity(text.len());
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '\u{1b}' => match chars.next() {
                Some('[') => {
                    for c in chars.by_ref() {
                        if ('@'..='~').contains(&c) {
                            break;
                        }
                    }
                }
                Some(']') => {
                    while let Some(c) = chars.next() {
                        if c == '\u{7}' || c == '\u{1b}' && chars.next() == Some('\\') {
                            break;
                        }
                    }
                }
                _ => {}
            },
            // Progress output rewrites its line; a final one belongs to CRLF.
            '\r' if chars.peek().is_some() => out.push('\n'),
            '\n' | '\t' => out.push(c),
            c if c.is_control() => {}
            c => out.push(c),
        }
    }
    out
}

#[derive(Default)]
enum Hiding {
    #[default]
    Nothing,
    KeyBlock,
    /// Until the line that holds this terminator.
    Heredoc(String),
    /// A value that starts below its name, which was indented this far.
    Below {
        indent: usize,
        first: bool,
    },
}

#[derive(Default)]
struct Redactor {
    secrets: Vec<String>,
    hiding: Hiding,
}

impl Redactor {
    /// The line to keep, or None if it only continues a hidden value.
    fn line(&mut self, line: &str) -> Option<String> {
        match std::mem::take(&mut self.hiding) {
            Hiding::Nothing => {}
            Hiding::KeyBlock => {
                if !line.contains("-----END ") {
                    self.hiding = Hiding::KeyBlock;
                }
                return None;
            }
            Hiding::Heredoc(tag) => {
                if ends_heredoc(line, &tag) {
                    return Some(crate::diagnostics::redact(line));
                }
                self.hiding = Hiding::Heredoc(tag);
                return None;
            }
            Hiding::Below { indent, first } => {
                let deeper = indentation(line) > indent;
                if line.trim().is_empty() {
                    self.hiding = Hiding::Below { indent, first };
                    return Some(String::new());
                }
                if deeper || first && !is_entry(line) {
                    if line.contains("-----BEGIN ") && !line.contains("-----END ") {
                        self.hiding = Hiding::KeyBlock;
                    } else if deeper {
                        self.hiding = Hiding::Below {
                            indent,
                            first: false,
                        };
                    }
                    return first.then(|| MASK.to_owned());
                }
            }
        }
        if line.contains("-----BEGIN ") || line.contains("-----END ") {
            if !line.contains("-----END ") {
                self.hiding = Hiding::KeyBlock;
            }
            return Some("[redacted key block]".into());
        }
        let mut line = line.to_owned();
        for secret in &self.secrets {
            line = line.replace(secret, MASK);
        }
        if let Some(value) = named_value(&line) {
            let text = line[value..].trim();
            if let Some(tag) = heredoc(text) {
                self.hiding = Hiding::Heredoc(tag);
            } else if text.is_empty() || text.ends_with(['[', '{', '(', '\\']) || block_scalar(text)
            {
                self.hiding = Hiding::Below {
                    indent: indentation(&line),
                    first: true,
                };
            }
            if !text.is_empty() {
                line = format!("{} {MASK}", line[..value].trim_end());
            }
        }
        Some(crate::diagnostics::redact(&tokens(&userinfo(&line))))
    }
}

/// Column of the content, ignoring diff markers and Terraform's error frame.
fn indentation(line: &str) -> usize {
    line.chars()
        .take_while(|c| c.is_whitespace() || "│|+-~".contains(*c))
        .count()
}

/// A line that starts its own `name:` or `name =` entry.
fn is_entry(line: &str) -> bool {
    let name = line.trim_start_matches(|c: char| c.is_whitespace() || "│|+-~\"'".contains(c));
    let end = name
        .find(|c: char| !(c.is_ascii_alphanumeric() || "_-.".contains(c)))
        .unwrap_or(name.len());
    let rest = name[end..].trim_start_matches(['"', '\'']);
    end > 0
        && (rest.trim_end() == ":" || rest.starts_with(": ") || rest.trim_start().starts_with('='))
}

/// The terminator of a heredoc opened in this value, as in `<<-EOT`.
fn heredoc(value: &str) -> Option<String> {
    let (_, tag) = value.split_once("<<")?;
    let tag: String = tag
        .strip_prefix(['-', '~'])
        .unwrap_or(tag)
        .chars()
        .take_while(|c| c.is_ascii_alphanumeric() || *c == '_')
        .collect();
    (!tag.is_empty()).then_some(tag)
}

/// Terraform can follow the terminator with ` -> null` or a comment.
fn ends_heredoc(line: &str, tag: &str) -> bool {
    line.trim_start_matches(|c: char| c.is_whitespace() || "│|+-~".contains(c))
        .strip_prefix(tag)
        .is_some_and(|rest| {
            let rest = rest.trim();
            rest.is_empty() || rest.starts_with(['#', ')', ',']) || rest.starts_with("->")
        })
}

/// YAML `|`, `>-`, `|2` and the like.
fn block_scalar(value: &str) -> bool {
    value.starts_with(['|', '>'])
        && value[1..]
            .chars()
            .all(|c| c.is_ascii_digit() || matches!(c, '+' | '-'))
}

fn secret_name(name: &str) -> bool {
    const NAMES: &[&str] = &[
        "password",
        "passwd",
        "passphrase",
        "passcode",
        "secret",
        "token",
        "apikey",
        "accesskey",
        "privatekey",
        "authorization",
        "credential",
        "cookie",
    ];
    let name = name.to_ascii_lowercase();
    let joined = name.replace(['_', '-'], "");
    NAMES.iter().any(|n| joined.contains(n))
        || name
            .rsplit(['_', '-'])
            .next()
            .is_some_and(|last| matches!(last, "pass" | "pwd"))
}

/// Offset just after the separator of `password = `, `"token": ` or
/// `--password `. The rest of the line, possibly empty, is the value.
fn named_value(line: &str) -> Option<usize> {
    let name = |before: &str| {
        let start = before
            .rfind(|c: char| !(c.is_ascii_alphanumeric() || "_-".contains(c)))
            .map_or(0, |n| {
                n + before[n..].chars().next().map_or(1, char::len_utf8)
            });
        before[start..].to_owned()
    };
    let quotes = |c: char| "\"']\\".contains(c);
    let flag = |before: &str| {
        let name = name(before.trim_end_matches(quotes));
        name.starts_with('-') && secret_name(&name)
    };
    line.char_indices()
        .find_map(|(i, c)| {
            let (before, after) = (&line[..i], &line[i + c.len_utf8()..]);
            let found = match c {
                '=' | ':' => {
                    let before = before.trim_end_matches(|c: char| c.is_whitespace() || quotes(c));
                    !after.starts_with("//") && secret_name(&name(before))
                }
                ' ' | '\t' | ',' => flag(before),
                _ => false,
            };
            found.then_some(i + c.len_utf8())
        })
        .or_else(|| flag(line).then_some(line.len()))
}

/// `diagnostics::redact` ends the credentials of a URL at the first slash. An
/// unescaped password can contain one: `http://user:pa/ss@host`.
fn userinfo(line: &str) -> String {
    let mut out = String::new();
    let mut rest = line;
    while let Some(start) = rest.find("://") {
        let (before, after) = rest.split_at(start + 3);
        out.push_str(before);
        rest = after;
        let end = after
            .find(|c: char| c.is_whitespace() || "\"'".contains(c))
            .unwrap_or(after.len());
        let authority = &after[..after[..end].find(['/', '?', '#']).unwrap_or(end)];
        let host = authority.rsplit('@').next().unwrap_or_default();
        let ends_at_host = authority.contains('@')
            && host.split_once(':').is_none_or(|(_, port)| {
                host.starts_with('[') || port.bytes().all(|b| b.is_ascii_digit())
            });
        if !ends_at_host
            && host.contains(':')
            && let Some(at) = after[..end].rfind('@')
        {
            out.push_str(MASK);
            rest = &after[at..];
        }
    }
    out.push_str(rest);
    out
}

fn is_token(word: &str) -> bool {
    const PREFIXES: &[&str] = &[
        "ghp_",
        "gho_",
        "ghu_",
        "ghs_",
        "ghr_",
        "github_pat_",
        "glpat-",
        "xoxa-",
        "xoxb-",
        "xoxp-",
        "sk-",
        "hvs.",
        "hvb.",
        "dop_v1_",
        "ya29.",
        "AIza",
    ];
    word.len() >= 16 && PREFIXES.iter().any(|p| word.starts_with(p))
        || word.len() == 20
            && (word.starts_with("AKIA") || word.starts_with("ASIA"))
            && word
                .bytes()
                .all(|b| b.is_ascii_uppercase() || b.is_ascii_digit())
        || word.len() >= 30 && word.starts_with("eyJ") && word.matches('.').count() == 2
}

/// Mask provider tokens, which can be too short to look encoded, and whatever
/// follows `Basic`.
fn tokens(line: &str) -> String {
    let inside = |c: char| c.is_ascii_alphanumeric() || "_-.+/=".contains(c);
    let mut out = String::new();
    let mut rest = line;
    let mut scheme = false;
    while !rest.is_empty() {
        let start = rest.find(inside).unwrap_or(rest.len());
        out.push_str(&rest[..start]);
        rest = &rest[start..];
        let end = rest.find(|c| !inside(c)).unwrap_or(rest.len());
        let (word, after) = rest.split_at(end);
        if is_token(word) || scheme && word.len() >= 8 {
            out.push_str(MASK);
        } else {
            out.push_str(word);
        }
        scheme = word == "Basic";
        rest = after;
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn render(text: &str, secrets: &[&str]) -> String {
        let mut log = Log::new(secrets.iter().map(|s| s.to_string()));
        for line in text.split('\n') {
            log.line(line.as_bytes());
        }
        log.render()
    }

    #[test]
    fn masks_tokens_pairs_urls_keys_and_known_values() {
        let text = "\
key AKIAABCDEFGHIJKLMNOP used
ghp_abcdefghijklmnopqrstuvwxyz012345
      + password = \"hunter2hunter2\"
  \"client_secret\": \"s3cr3tvalue\",
db_pass=letmein99
Authorization: Basic eC1hY2Nlc3M6dG9rZW4=
sent Bearer abcdef1234567890
proxy http://user:pw0rd@proxy.invalid:3128/path
echoed zz-environment-value
-----BEGIN RSA PRIVATE KEY-----
MIIEowIBAAKCAQEAsynthetic
-----END RSA PRIVATE KEY-----
Error: main.tf:3 unsupported argument";
        let out = render(text, &["zz-environment-value"]);
        for leak in [
            "AKIAABCD",
            "ghp_",
            "hunter2",
            "s3cr3t",
            "letmein",
            "eC1hY2",
            "abcdef1234",
            "pw0rd",
            "zz-environment",
            "MIIEow",
        ] {
            assert!(!out.contains(leak), "{leak} leaked: {out}");
        }
        assert!(out.contains("proxy.invalid:3128/path"));
        assert!(out.contains("Error: main.tf:3 unsupported argument"));
    }

    #[test]
    fn strips_ansi_and_control_characters() {
        let out = render(
            "\u{1b}[31;1mError\u{1b}[0m \u{1b}]0;title\u{7}x\u{8}\r",
            &[],
        );
        assert_eq!(out, "Error x\n");
    }

    #[test]
    fn keeps_head_and_tail_within_bounds() {
        let mut log = Log::new([]);
        log.line(b"first line");
        for i in 0..20000 {
            log.line(format!("line {i} {}", "x".repeat(40)).as_bytes());
        }
        log.line(b"last line");
        log.line(&[b'y'; MAX_LINE + 10]);
        let out = log.render();
        assert!(out.len() < HEAD + TAIL + 100);
        assert!(out.starts_with("first line\n"));
        assert!(out.contains("last line") && out.contains("output omitted"));
        assert!(!out.contains("line 10000 "));
    }

    #[test]
    fn masks_values_that_span_lines() {
        for (text, kept) in [
            (
                "  + password = <<-EOT\n        hunter2\n        user = hunter2\n    EOT\n  + name = \"db\"",
                "name = \"db\"",
            ),
            (
                "  - secret = base64encode(<<EOT\nhunter2\nEOT -> null\nregion = \"eu\"",
                "region = \"eu\"",
            ),
            ("password:\n  hunter2\nuser: bob", "user: bob"),
            ("password:\nhunter2\nuser: bob", "user: bob"),
            ("password:\n\n  hunter2\nuser: bob", "user: bob"),
            ("password:\nuser: bob", "user: bob"),
            (
                "- db_pass: |-\n    one hunter2\n    hunter2\n  user: bob",
                "  user: bob",
            ),
            ("│   token =\n│     hunter2\n│ on main.tf", "│ on main.tf"),
            (
                "tokens = [\n  \"hunter2\",\n  \"hunter2\",\n]\nnext",
                "]\nnext",
            ),
            (
                "private_key:\n-----BEGIN PRIVATE KEY-----\nhunter2\n-----END PRIVATE KEY-----\nnext",
                "next",
            ),
        ] {
            let out = render(text, &[]);
            assert!(!out.contains("hunter2"), "{text}\n=>\n{out}");
            assert!(out.contains(kept), "{text}\n=>\n{out}");
        }
    }

    #[test]
    fn masks_flags_and_unescaped_url_credentials() {
        for text in [
            "run --password hunter2",
            "run --vault-pass hunter2 -v",
            "run -token hunter2",
            r#"["run", "--password", "hunter2"]"#,
            "- --password\n- hunter2",
            "run --secret \\\n  hunter2",
            "aws_access_key_id = hunter2",
            "login_pwd=hunter2",
        ] {
            let out = render(text, &[]);
            assert!(!out.contains("hunter2"), "{text}\n=>\n{out}");
        }
        for (text, expected) in [
            ("http://bob:pa/ss@host/x", "http://[redacted]@host/x\n"),
            ("http://b@b:pa/ss@host/x", "http://[redacted]@host/x\n"),
            ("http://bob:p?a#s@host:80/", "http://[redacted]@host:80/\n"),
            (
                "http://bob:pass@[::1]:80/x@y",
                "http://[redacted]@[::1]:80/x@y\n",
            ),
            ("https://host/module@v1.2", "https://host/module@v1.2\n"),
        ] {
            assert_eq!(render(text, &[]), expected);
        }
    }

    #[test]
    fn keeps_ordinary_diagnostics() {
        for text in [
            "Error: main.tf:3 unsupported argument",
            "resource \"random_password\" \"db\" {",
            "aws_secretsmanager_secret.db: Creating...",
            "Terraform v1.9.8",
            "web : ok=2 changed=1 unreachable=0 failed=0",
            "Plan: 1 to add, 0 to change, 0 to destroy.",
        ] {
            assert_eq!(render(text, &[]), format!("{text}\n"));
        }
    }

    #[test]
    fn secrets_split_by_truncation_stay_hidden() {
        for (start, end) in [
            ("password = <<EOT", "EOT"),
            ("-----BEGIN PRIVATE KEY-----", "-----END PRIVATE KEY-----"),
        ] {
            let mut log = Log::new([]);
            for _ in 0..HEAD / 1000 {
                log.line(&[b' '; 1000]);
            }
            log.line(start.as_bytes());
            for _ in 0..TAIL / 10 {
                log.line(b"body hunter2 body");
            }
            assert!(!log.render().contains("hunter2"));
            log.line(end.as_bytes());
            log.line(b"after");
            assert!(log.render().ends_with("after\n"));
        }
    }
}
