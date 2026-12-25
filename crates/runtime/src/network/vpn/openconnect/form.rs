//! What `openconnect --authenticate` asks and reports on stderr.
//!
//! Most of this text was written by the server. It is shown through
//! `prompt::plain` and never logged, so no `Debug` here contains any of it.
use super::helper::valid_pin;
use std::{
    fmt,
    net::{IpAddr, SocketAddr},
};

/// Bytes between two prompts, and bytes of one context.
const LIMIT: usize = 64 * 1024;
const CHOICES: std::ops::RangeInclusive<usize> = 2..=64;
/// Characters of `Reader::unfinished`.
const UNFINISHED: usize = 1024;
const TRUST: &str = "Enter 'yes' to accept, 'no' to abort; anything else to view: ";
/// The client's questions for the key in the profile. It loads the key before
/// its first TLS handshake and keeps it for later connections.
const KEY_PROMPTS: [&str; 3] = [
    "Enter PEM pass phrase:",
    "Enter PKCS#8 pass phrase:",
    "Enter PKCS#12 pass phrase:",
];

pub(super) enum Event {
    Certificate(Certificate),
    /// `label` has no colon. A choice is what the client accepts as the answer.
    /// It prints `?` for what is not ASCII and then refuses that text, so a
    /// list with a `?` is `Unknown`.
    Select {
        label: String,
        choices: Vec<String>,
    },
    /// `label` is trimmed and keeps its `:` or `?`. The client's own question
    /// for a key passphrase comes only before the first TLS handshake. The same
    /// label from a server is `Unknown`.
    Input {
        label: String,
        context: Vec<String>,
    },
    /// From `push`: final. From `idle`: the line may still go on, so it counts
    /// once `idle` says it again 3 s after the last byte.
    Unknown,
}
impl fmt::Debug for Event {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Certificate(_) => "Certificate(..)",
            Self::Select { .. } => "Select { .. }",
            Self::Input { .. } => "Input { .. }",
            Self::Unknown => "Unknown",
        })
    }
}

/// The client could not verify this server by itself.
#[derive(Clone, PartialEq, Eq)]
pub(super) struct Certificate {
    pub server: String,
    /// Only if the client named the address it connected to for this server.
    /// Without it the certificate can be trusted once but not saved.
    pub port: Option<u16>,
    /// The address that belongs to `port`.
    pub address: Option<IpAddr>,
    pub fingerprint: String,
    pub reason: &'static str,
}
impl fmt::Debug for Certificate {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Certificate { .. }")
    }
}

/// Collects stderr. The owner calls `push` for every read and `idle` when
/// nothing came for 300 ms.
#[derive(Default)]
pub(super) struct Reader {
    /// Text after the last newline.
    tail: Vec<u8>,
    /// Complete lines since the last prompt.
    lines: Vec<String>,
    /// Bytes since the last prompt.
    size: usize,
    context: Vec<String>,
    context_size: usize,
    /// The last connection, until its TLS handshake names the server.
    address: Option<SocketAddr>,
    peer: Option<(String, SocketAddr)>,
    /// A TLS handshake has started, so a server may have written what follows.
    /// Never reset: a server could imitate the line that would do it.
    tls: bool,
    /// `tail` was returned as a prompt. The next byte belongs to what follows.
    asked: bool,
    overflow: bool,
}
impl fmt::Debug for Reader {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Reader { .. }")
    }
}
impl Reader {
    /// The certificate question has a fixed text and is returned at once.
    pub(super) fn push(&mut self, bytes: &[u8]) -> Option<Event> {
        if bytes.is_empty() {
            return None;
        }
        if self.asked {
            self.asked = false;
            self.tail.clear();
            self.lines.clear();
            self.size = 0;
        }
        self.size = self.size.saturating_add(bytes.len());
        if self.overflow || self.size > LIMIT {
            self.overflow = true;
            return Some(Event::Unknown);
        }
        let mut parts = bytes.split(|b| *b == b'\n');
        let last = parts.next_back().unwrap_or_default();
        for part in parts {
            self.tail.extend_from_slice(part);
            self.line();
        }
        self.tail.extend_from_slice(last);
        if self.context_size > LIMIT {
            self.overflow = true;
            return Some(Event::Unknown);
        }
        if self.tail != TRUST.as_bytes() {
            return None;
        }
        let Some(certificate) = self.certificate() else {
            return Some(Event::Unknown);
        };
        // No server text can precede the question on this connection.
        self.context.clear();
        self.context_size = 0;
        self.asked = true;
        Some(Event::Certificate(certificate))
    }

    /// Each prompt is returned once, `Unknown` every time.
    pub(super) fn idle(&mut self) -> Option<Event> {
        if self.overflow {
            return Some(Event::Unknown);
        }
        if self.asked {
            return None;
        }
        let exact = std::str::from_utf8(&self.tail).is_ok();
        let text = String::from_utf8_lossy(&self.tail);
        let text = text.trim();
        if text.is_empty() {
            return self.broken_label().map(|_| Event::Unknown);
        }
        let event = if self.tail == TRUST.as_bytes()
            || !text.ends_with([':', '?'])
            || self.tls && KEY_PROMPTS.contains(&text)
            || text.ends_with("]:") && self.since_request().any(opens_list)
        {
            Event::Unknown
        } else {
            match choices(text) {
                Choices::None => Event::Input {
                    label: text.into(),
                    context: self.context.clone(),
                },
                Choices::Some(label, choices)
                    if exact && gateways(&self.context).is_none_or(|n| n == choices.len()) =>
                {
                    Event::Select { label, choices }
                }
                _ => Event::Unknown,
            }
        };
        self.asked = !matches!(event, Event::Unknown);
        Some(event)
    }

    /// Complete lines since the last prompt. For `signal`, never for display.
    pub(super) fn lines(&self) -> &[String] {
        &self.lines
    }

    /// Every line since the last request, without the client's own. A prompt
    /// does not end it: one form can have several fields.
    pub(super) fn context(&self) -> &[String] {
        &self.context
    }

    /// The start of the text that `idle` calls `Unknown`, for the message of
    /// `prompt-unknown`.
    pub(super) fn unfinished(&self) -> String {
        let tail = String::from_utf8_lossy(&self.tail);
        let text = if tail.trim().is_empty() {
            self.broken_label().unwrap_or_default()
        } else {
            &tail
        };
        text.chars().take(UNFINISHED).collect()
    }

    /// Newest first: the lines since the last prompt or request.
    fn since_request(&self) -> impl Iterator<Item = &str> {
        self.lines
            .iter()
            .rev()
            .map(String::as_str)
            .take_while(|line| !request(line))
    }

    /// A server may end its label with a newline. Then the last line looks like
    /// a question, but it may also be a message before a slow answer.
    fn broken_label(&self) -> Option<&str> {
        self.since_request()
            .find(|line| !line.trim().is_empty())
            .filter(|line| line.trim_end().ends_with([':', '?']) && !progress(line))
    }

    fn line(&mut self) {
        let raw = self.tail.strip_suffix(b"\r").unwrap_or(&self.tail);
        let line = String::from_utf8_lossy(raw).into_owned();
        self.tail.clear();
        self.tls |=
            line.starts_with("SSL negotiation with ") || line.starts_with("Connected to HTTPS on ");
        if request(&line) {
            self.context.clear();
            self.context_size = 0;
        } else if !line.trim().is_empty() && !progress(&line) {
            self.context_size += line.len();
            self.context.push(line.clone());
        }
        if let Some(address) = line.strip_prefix("Connected to ") {
            if !address.starts_with("HTTPS on ") {
                self.peer = None;
                self.address = address.parse().ok().filter(|a: &SocketAddr| a.port() > 0);
            }
        } else if let Some(server) = line.strip_prefix("SSL negotiation with ") {
            // Without a new address the client went back to the same server.
            if let Some(address) = self.address.take() {
                self.peer = Some((server.into(), address));
            } else if self.peer.as_ref().is_some_and(|(name, _)| name != server) {
                self.peer = None;
            }
        }
        self.lines.push(line);
    }

    fn certificate(&self) -> Option<Certificate> {
        let mut lines = self.lines.iter().rev();
        let fingerprint = lines.next()?.strip_prefix("    --servercert ")?;
        if !valid_pin(fingerprint) || !lines.next()?.starts_with("To trust this server ") {
            return None;
        }
        let reason = match lines.next()?.strip_prefix("Reason: ")? {
            "certificate does not match hostname" => {
                "The certificate does not match the server name."
            }
            "signer not found" => "The certificate issuer is unknown.",
            _ => "OpenConnect could not verify this certificate.",
        };
        let server = lines
            .next()?
            .strip_prefix("Certificate from VPN server \"")?
            .strip_suffix("\" failed verification.")?;
        let peer = self.peer.as_ref().filter(|(name, _)| name == server);
        rs_termix_core::valid_address(server).then(|| Certificate {
            server: server.into(),
            port: peer.map(|(_, address)| address.port()),
            address: peer.map(|(_, address)| address.ip()),
            fingerprint: fingerprint.into(),
            reason,
        })
    }
}

/// Whether an `Input` with this label asks for the passphrase of the key in the profile.
pub(super) fn for_key(label: &str) -> bool {
    KEY_PROMPTS.contains(&label)
}

enum Choices {
    None,
    Some(String, Vec<String>),
    Unclear,
}

/// Splits `LABEL: [a|b]:` and `LABEL [a|b]:`. The client does not quote, so
/// anything with two readings is `Unclear`.
fn choices(text: &str) -> Choices {
    let Some(body) = text.strip_suffix("]:") else {
        return Choices::None;
    };
    if !body.contains('|') {
        // `Code [6 digits]:` is a field. A list with one entry is not a question,
        // and a bracket without its partner is the end of a list with a newline.
        return if body.contains(": [") || !balanced(text) {
            Choices::Unclear
        } else {
            Choices::None
        };
    }
    let mut readings = body
        .match_indices(" [")
        .filter_map(|(at, open)| Some((body.get(..at)?, body.get(at + open.len()..)?)))
        .filter(|(label, list)| balanced(label) && balanced(list));
    let (Some((label, list)), None) = (readings.next(), readings.next()) else {
        return Choices::Unclear;
    };
    let label = label.trim();
    // `GROUP: [a] [x|b]:` can also be the list of `a] [x` and `b`.
    let (label, start) = match label.strip_suffix(':') {
        Some(label) => (label, ": ["),
        None => (label, " ["),
    };
    let choices: Vec<String> = list.split('|').map(Into::into).collect();
    let clear = |c: &String| {
        !c.is_empty() && c.trim() == c && !c.contains(|c: char| c == '?' || c.is_control())
    };
    if label.is_empty()
        || label.contains(start)
        || label.contains('|')
        || !CHOICES.contains(&choices.len())
        || !choices.iter().all(clear)
    {
        return Choices::Unclear;
    }
    Choices::Some(label.into(), choices)
}

/// Whether a list may start in this line and go on in the next one, because a
/// name in it contains a newline.
fn opens_list(line: &str) -> bool {
    line.match_indices(" [")
        .filter_map(|(at, _)| line.get(at..))
        .any(|rest| rest.contains('|') || !balanced(rest))
}

fn balanced(text: &str) -> bool {
    let mut open = 0usize;
    for c in text.chars() {
        match c {
            '[' => open += 1,
            ']' if open == 0 => return false,
            ']' => open -= 1,
            _ => {}
        }
    }
    open == 0
}

/// How many gateways the GlobalProtect client counted. A name with `|` makes
/// the list after it look longer.
fn gateways(context: &[String]) -> Option<usize> {
    context
        .iter()
        .rev()
        .find_map(|line| line.strip_suffix(" gateway servers available:"))
        .and_then(|count| count.parse().ok())
}

/// The lines that start a new context.
fn request(line: &str) -> bool {
    line.starts_with("POST https://")
        || line.starts_with("GET https://")
        || line == "XML POST enabled"
}

/// The client's own lines. A line it does not surely own stays: hiding what
/// the server said is worse than showing one line too many.
fn progress(line: &str) -> bool {
    /// Start and end around text that differs. A word has no spaces.
    const WORD: [(&str, &str); 4] = [
        ("SSL negotiation with ", ""),
        ("Failed to connect to host ", ""),
        ("Failed to open HTTPS connection to ", ""),
        (
            "Server '",
            "' requested Basic authentication which is disabled by default",
        ),
    ];
    const TEXT: [(&str, &str); 10] = [
        ("Server certificate verify failed: ", ""),
        ("Got HTTP response: HTTP/", ""),
        ("Client certificate expires soon at: ", ""),
        ("Using client certificate '", "'"),
        ("Auth choice \"", "\" not available"),
        (
            "Portal reports GlobalProtect version ",
            "; we will report the same client version.",
        ),
        ("Portal set HIP report interval to ", " minutes)."),
        ("GlobalProtect login returned ", ""),
        ("Failed to decrypt PKCS#", " certificate file"),
        ("SSL connection failure: ", ""),
    ];
    let inner = |(start, end): &(&str, &str)| {
        line.strip_prefix(start)
            .and_then(|rest| rest.strip_suffix(end))
    };
    matches!(
        line,
        "Failed to complete authentication"
            | "Failed to parse server response"
            | "Failed to parse XML server response"
    ) || TEXT.iter().any(|shape| inner(shape).is_some())
        || WORD.iter().filter_map(inner).any(word)
        || inner(&("Unexpected ", " result from server"))
            .is_some_and(|status| status.parse::<u16>().is_ok())
        || line.strip_prefix("Connected to ").is_some_and(endpoint)
        || line
            .strip_prefix("Connected to HTTPS on ")
            .and_then(|rest| rest.split_once(" with ciphersuite "))
            .is_some_and(|(server, _)| word(server))
        || line
            .strip_prefix("Failed to connect to ")
            .and_then(|rest| rest.split_once(": "))
            .is_some_and(|(address, _)| endpoint(address))
}

fn word(text: &str) -> bool {
    !text.is_empty() && !text.contains(char::is_whitespace)
}

/// `HOST:PORT`, also `[fe80::1%eth0]:443`, which `SocketAddr` does not read.
fn endpoint(text: &str) -> bool {
    text.rsplit_once(':')
        .is_some_and(|(host, port)| word(host) && port.parse::<u16>().is_ok())
}

/// What the client reported, apart from its questions.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Signal {
    /// Browser sign-in: `sso-unsupported`. The client may wait for ever, so
    /// the owner ends it.
    Browser,
    /// `certificate-needed`.
    NoCertificate,
    /// The group we passed or answered does not exist.
    GroupGone,
    /// The passphrase did not open the key.
    DecryptFailed,
    /// The server refused the sign-in. Counts only once something was sent: a
    /// banner may use the same words.
    Rejected,
    /// `401 Authentication failed`. With `--authgroup` it can mean `GroupGone`
    /// (9.21), otherwise it is `Rejected`.
    Unauthorized,
}

/// The most specific signal in `Reader::lines` and `Reader::context`. Look
/// after every `push`, with every event and at the end of the output.
/// `Browser` ends the attempt at once; the others matter at the next prompt or
/// when the client exits.
pub(super) fn signal(lines: &[String], context: &[String]) -> Option<Signal> {
    const REFUSED: [&str; 4] = [
        "login failed",
        "authentication failed",
        "access denied",
        "invalid credentials",
    ];
    let line = |test: &dyn Fn(&str) -> bool| lines.iter().any(|line| test(line));
    // The server writes the text after the number, but not the start of the line.
    let unauthorized = |reason: &str| {
        line(&|l| {
            l.strip_prefix("Got HTTP response: HTTP/")
                .and_then(|l| l.split_once(" 401 "))
                .is_some_and(|(_, said)| said.trim_end() == reason)
        })
    };
    // Only at the start of a line: a group may be called SAML-Staff.
    if line(&|l| {
        [
            "Failed to spawn external browser for",
            "SAML REDIRECT authentication is required via",
            "SAML POST authentication is required via",
            "No SSO handler",
        ]
        .iter()
        .any(|start| l.starts_with(start))
    }) {
        Some(Signal::Browser)
    } else if unauthorized("No certificate") {
        Some(Signal::NoCertificate)
    } else if line(&|l| l.starts_with("Auth choice \"") && l.ends_with("\" not available")) {
        Some(Signal::GroupGone)
    } else if line(&|l| l.starts_with("Failed to decrypt ")) {
        Some(Signal::DecryptFailed)
    } else if context.iter().any(|l| {
        let l = l.to_ascii_lowercase();
        REFUSED.iter().any(|words| l.contains(words))
    }) {
        Some(Signal::Rejected)
    } else if unauthorized("Authentication failed") {
        Some(Signal::Unauthorized)
    } else {
        None
    }
}

#[cfg(test)]
mod tests;
