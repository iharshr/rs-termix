//! Typed, user-facing Docker failures. Child stderr is bounded, classified into
//! fixed messages and only ever quoted as a short, redacted excerpt.
use crate::{diagnostics::redact, ssh::SshError};
use std::{
    fmt,
    sync::{Arc, Mutex},
    time::Duration,
};
use tokio::{
    io::{AsyncRead, AsyncReadExt},
    task::JoinHandle,
    time::timeout,
};

pub(super) const STDERR_LIMIT: usize = 4 * 1024;
const EXCERPT_LIMIT: usize = 240;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Kind {
    NotInstalled,
    DaemonDown,
    PermissionDenied,
    SshHostKey,
    SshAuth,
    SshConnection,
    NoContainer,
    NoImage,
    NoVolume,
    Timeout,
    NoCompose,
    InUse,
    /// The name is taken.
    Conflict,
    Other,
}

impl Kind {
    pub(super) fn code(self) -> &'static str {
        match self {
            Self::NotInstalled => "not-installed",
            Self::DaemonDown => "daemon-down",
            Self::PermissionDenied => "permission-denied",
            Self::SshHostKey => "ssh-host-key",
            Self::SshAuth => "ssh-auth",
            Self::SshConnection => "ssh-connection",
            Self::NoContainer => "no-container",
            Self::NoImage => "no-image",
            Self::NoVolume => "no-volume",
            Self::Timeout => "timeout",
            Self::NoCompose => "no-compose",
            Self::InUse => "in-use",
            Self::Conflict => "conflict",
            Self::Other => "docker",
        }
    }
}

#[derive(Debug)]
pub(super) struct Failure {
    pub(super) kind: Kind,
    /// Set when the built-in engine failed, for its code and host key details.
    pub(super) ssh: Option<SshError>,
    /// Other engines to offer, when the account's own one does not answer.
    pub(super) engines: Vec<super::resolve::Found>,
    message: String,
}

impl fmt::Display for Failure {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.message)
    }
}
impl std::error::Error for Failure {}

impl Failure {
    /// `action` names the step that failed. `fallback` is used for an
    /// unclassified failure that left nothing safe to quote.
    pub(super) fn new(
        kind: Kind,
        remote: bool,
        action: Option<&str>,
        fallback: &str,
        stderr: &str,
    ) -> Self {
        let place = if remote {
            "the SSH server"
        } else {
            "this machine"
        };
        let detail = match kind {
            Kind::NotInstalled if remote => "Docker was not found on the SSH server. Install it, or put docker on the PATH for noninteractive SSH commands.".into(),
            Kind::NotInstalled => "Docker is not installed, or the docker command was not found on this machine. Install Docker or add it to PATH.".into(),
            Kind::DaemonDown => format!("The Docker daemon on {place} is not running or its socket is unreachable. Start Docker and try again."),
            Kind::PermissionDenied if stderr.to_ascii_lowercase().contains("pipe") => format!("Permission denied on the Docker engine pipe on {place}. Add the account to the docker-users group, which grants administrator-level control, and sign in again."),
            Kind::PermissionDenied => format!("Permission denied on the Docker socket on {place}. Add the account to the docker group, which grants root-level control, and sign in again. Rootless Docker avoids that grant."),
            Kind::SshHostKey => "SSH host key verification failed. Confirm the server key independently and update known_hosts.".into(),
            Kind::SshAuth => "SSH authentication failed. Check the username and the private key or agent. Password prompts are not supported here.".into(),
            Kind::SshConnection => "SSH connection failed. Check the address, port, network and that the SSH client is installed.".into(),
            Kind::NoContainer => "No such container on this engine. Refresh the list.".into(),
            Kind::NoImage => "No such image on this engine. Refresh the list.".into(),
            Kind::NoVolume => "No such volume on this engine. Refresh the list.".into(),
            Kind::Timeout => "Docker timed out. Check that the engine and network are responding.".into(),
            Kind::NoCompose => format!("Docker Compose is not available on {place}. Install the Compose plugin."),
            Kind::InUse => "It is still in use. Remove what uses it first.".into(),
            Kind::Conflict => "That name is already taken.".into(),
            Kind::Other => {
                let excerpt = excerpt(stderr);
                match (excerpt.is_empty(), action) {
                    (false, Some(_)) => format!("Docker reported: {excerpt}"),
                    (false, None) => format!("Docker command failed: {excerpt}"),
                    (true, Some(_)) => String::new(),
                    (true, None) => fallback.into(),
                }
            }
        };
        let mut message = match action {
            Some(action) => format!("{}. {detail}", action.trim_end_matches('.')),
            None => detail,
        };
        message.truncate(message.trim_end().len());
        if !message.ends_with('.') {
            message.push('.');
        }
        Self {
            kind,
            ssh: None,
            engines: Vec::new(),
            message,
        }
    }

    /// A failure of the built-in engine. Its fixed message holds nothing that a
    /// server sent.
    pub(super) fn from_ssh(error: SshError, action: Option<&str>) -> Self {
        use SshError as E;
        let kind = match &error {
            E::HostKeyUnknown(_) | E::HostKeyChanged { .. } => Kind::SshHostKey,
            E::AuthFailed
            | E::BadPassphrase
            | E::KeyUnsupported
            | E::KeyLocked
            | E::AuthNeeded(_)
            | E::Cancelled
            | E::PromptTimeout => Kind::SshAuth,
            _ => Kind::SshConnection,
        };
        let message = match action {
            Some(action) => format!("{}. {}", action.trim_end_matches('.'), error.message()),
            None => error.message().into(),
        };
        Self {
            kind,
            ssh: Some(error),
            engines: Vec::new(),
            message,
        }
    }

    /// Name the step around a failure and keep its type and code. Any other
    /// error becomes text behind the step.
    pub(super) fn in_step(error: anyhow::Error, step: &str) -> anyhow::Error {
        match error.downcast::<Self>() {
            Ok(mut failure) => {
                failure.message = format!("{step} {}", failure.message);
                failure.into()
            }
            Err(error) => anyhow::anyhow!("{step} {error}"),
        }
    }

    pub(super) fn append(&mut self, hint: &str) {
        self.message.push(' ');
        self.message.push_str(hint);
    }

    pub(super) fn offer(&mut self, engines: Vec<super::resolve::Found>) {
        if let Some(first) = engines.first() {
            self.message
                .push_str(&format!(" Another engine was found: {}.", first.label));
        }
        self.engines = engines;
    }
}

pub(super) fn classify(remote: bool, code: Option<i32>, stderr: &str) -> Kind {
    let text = stderr.to_ascii_lowercase();
    let has = |needle: &str| text.contains(needle);
    // OpenSSH reserves 255 for its own failures.
    if remote && code == Some(255) {
        return if has("host key verification failed")
            || has("remote host identification has changed")
        {
            Kind::SshHostKey
        } else if has("permission denied (") || has("too many authentication failures") {
            Kind::SshAuth
        } else {
            Kind::SshConnection
        };
    }
    let missing = [
        "docker: command not found", // bash
        "docker: not found",         // dash
        "command not found: docker", // zsh
        "unknown command: docker",   // fish
        "unknown command 'docker'",
    ];
    // Docker's own "unknown command: docker buildx" reports a missing plugin,
    // so these wordings count only with the shell's exit status.
    if remote && code == Some(127) && missing.iter().any(|wording| has(wording)) {
        Kind::NotInstalled
    } else if (has("permission denied")
        && (has("docker daemon socket") || has("docker.sock") || has("docker api")))
        || (has("access is denied") && (has("docker_engine") || has("pipe")))
    {
        Kind::PermissionDenied
    } else if has("cannot connect to the docker daemon")
        || has("failed to connect to the docker api")
        || has("is the docker daemon running")
        || has("error during connect")
    {
        Kind::DaemonDown
    } else if has("is not a docker command") && has("compose") {
        Kind::NoCompose
    } else if has("volume is in use")
        || has("is being used by")
        || has("is using its referenced image")
        || has("has active endpoints")
        || has("image is in use")
        || has("cannot remove running container")
        || has("cannot remove a running container")
        || has("as it is running")
    {
        Kind::InUse
    } else if has("is already in use by") || (has("network") && has("already exists")) {
        Kind::Conflict
    } else if has("no such container") {
        Kind::NoContainer
    } else if has("no such image") {
        Kind::NoImage
    } else if has("no such volume") {
        Kind::NoVolume
    } else if has("i/o timeout") || has("context deadline exceeded") || has("handshake timeout") {
        Kind::Timeout
    } else {
        Kind::Other
    }
}

/// `docker logs` repeats the container's own stderr, so only the final line can
/// be the CLI's, and only in the wording of the CLI, the shell or SSH.
pub(super) fn classify_logs(remote: bool, code: Option<i32>, stderr: &str) -> Kind {
    const CLI: [&str; 7] = [
        "error response from daemon",
        "error: ",
        "error during connect",
        "cannot connect to the docker daemon",
        "failed to connect to the docker api",
        "permission denied while trying to connect",
        "request returned ",
    ];
    let last = stderr
        .lines()
        .rev()
        .map(str::trim)
        .find(|line| !line.is_empty())
        .unwrap_or_default();
    let lower = last.to_ascii_lowercase();
    // 255 is SSH's own failure and 127 the remote shell's.
    let own = (remote && matches!(code, Some(127 | 255)))
        || CLI.iter().any(|start| lower.starts_with(start));
    classify(remote, code, if own { last } else { "" })
}

/// One redacted line without control characters or JSON.
fn lines(text: &str) -> Vec<String> {
    // Redact the whole text first: a key block or a prompt and its value span
    // several lines.
    let mut depth = 0usize;
    redact(text)
        .lines()
        .filter_map(|line| {
            let clean: String = line
                .chars()
                .map(|c| if c.is_control() { ' ' } else { c })
                .collect();
            let inside = depth > 0;
            let brace = clean.find(['{', '}']);
            depth = (depth + clean.matches('{').count()).saturating_sub(clean.matches('}').count());
            let kept = match brace {
                _ if inside => "",
                Some(at) => &clean[..at],
                None => &clean,
            };
            let mut words: Vec<_> = kept.split_whitespace().collect();
            if brace.is_some() && !inside {
                words.push("[redacted]");
            }
            (!words.is_empty()).then(|| words.join(" "))
        })
        .collect()
}

/// Up to three final lines within the limit. The last line is normally the
/// error, so length is taken from the front.
fn excerpt(text: &str) -> String {
    let lines = lines(text);
    let Some((last, earlier)) = lines.split_last() else {
        return String::new();
    };
    let length = last.chars().count();
    if length > EXCERPT_LIMIT {
        let kept = last.chars().skip(length - (EXCERPT_LIMIT - 3));
        return format!("...{}", kept.collect::<String>());
    }
    let mut joined = last.clone();
    for line in earlier.iter().rev().take(2) {
        if line.chars().count() + 1 + joined.chars().count() > EXCERPT_LIMIT {
            break;
        }
        joined = format!("{line} {joined}");
    }
    joined
}

/// The last bytes as text. A cut leading line is dropped because it can hold
/// the value of a credential whose name was cut off.
pub(super) fn tail(bytes: &[u8], cut: bool) -> String {
    let start = bytes.len().saturating_sub(STDERR_LIMIT);
    let mut kept = &bytes[start..];
    if cut || start > 0 {
        kept = kept
            .iter()
            .position(|&b| b == b'\n')
            .map_or(&[][..], |end| &kept[end + 1..]);
    }
    String::from_utf8_lossy(kept).into_owned()
}

/// Drains a child's stderr in the background so it can never block the child.
pub(super) struct Stderr {
    kept: Arc<Mutex<(Vec<u8>, bool)>>,
    task: Option<JoinHandle<()>>,
}

impl Stderr {
    pub(super) fn drain(reader: Option<impl AsyncRead + Unpin + Send + 'static>) -> Self {
        let kept = Arc::new(Mutex::new((Vec::new(), false)));
        let task = reader.map(|mut reader| {
            let kept = kept.clone();
            tokio::spawn(async move {
                let mut chunk = [0u8; 1024];
                while let Ok(read @ 1..) = reader.read(&mut chunk).await {
                    let mut kept = kept.lock().unwrap();
                    kept.0.extend_from_slice(&chunk[..read]);
                    let excess = kept.0.len().saturating_sub(STDERR_LIMIT);
                    if excess > 0 {
                        kept.0.drain(..excess);
                        kept.1 = true;
                    }
                }
            })
        });
        Self { kept, task }
    }

    /// Call after the child exits. A helper process can keep the pipe open, so
    /// the wait is short.
    pub(super) async fn text(mut self) -> String {
        if let Some(task) = self.task.as_mut() {
            let _ = timeout(Duration::from_secs(1), task).await;
        }
        let kept = self.kept.lock().unwrap();
        tail(&kept.0, kept.1)
    }
}

impl Drop for Stderr {
    fn drop(&mut self) {
        if let Some(task) = &self.task {
            task.abort();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn classifies_docker_and_ssh_failures() {
        use Kind::*;
        for (remote, code, text, kind) in [
            (
                false,
                Some(1),
                "Cannot connect to the Docker daemon at unix:///var/run/docker.sock. Is the docker daemon running?",
                DaemonDown,
            ),
            (
                false,
                Some(1),
                "failed to connect to the docker API at unix:///var/run/docker.sock: no such file",
                DaemonDown,
            ),
            (
                false,
                Some(1),
                "permission denied while trying to connect to the Docker daemon socket at unix:///var/run/docker.sock",
                PermissionDenied,
            ),
            (true, Some(127), "sh: 1: docker: not found", NotInstalled),
            (
                true,
                Some(127),
                "bash: line 1: docker: command not found",
                NotInstalled,
            ),
            (true, Some(255), "Host key verification failed.", SshHostKey),
            (
                true,
                Some(255),
                "demo@host: Permission denied (publickey,password).",
                SshAuth,
            ),
            (
                true,
                Some(255),
                "ssh: connect to host h port 22: Connection refused",
                SshConnection,
            ),
            (
                true,
                Some(1),
                "Cannot connect to the Docker daemon",
                DaemonDown,
            ),
            (
                false,
                Some(1),
                "Error response from daemon: No such container: abc",
                NoContainer,
            ),
            (false, Some(1), "Error: No such image: demo:stable", NoImage),
            (
                false,
                Some(1),
                "Error response from daemon: get data: no such volume",
                NoVolume,
            ),
            (false, Some(1), "net/http: TLS handshake timeout", Timeout),
            (
                true,
                Some(1),
                "docker: unknown command: docker buildx\n\nRun 'docker --help' for more information",
                Other,
            ),
            (false, Some(255), "something else", Other),
            (false, None, "", Other),
            (
                true,
                Some(127),
                "zsh:1: command not found: docker",
                NotInstalled,
            ),
            (
                true,
                Some(127),
                "fish: Unknown command: docker",
                NotInstalled,
            ),
            (
                false,
                Some(1),
                "error during connect: open //./pipe/docker_engine: Access is denied.",
                PermissionDenied,
            ),
        ] {
            assert_eq!(classify(remote, code, text), kind, "{text}");
        }
    }

    #[test]
    fn log_failures_ignore_container_output() {
        use Kind::*;
        for (remote, code, text, kind) in [
            (
                false,
                1,
                "Cannot connect to the Docker daemon\nbye\n",
                Other,
            ),
            (false, 1, "no such image\n", Other),
            (
                false,
                1,
                "permission denied: docker.sock\napp exited\n",
                Other,
            ),
            (
                false,
                1,
                "app line\nError response from daemon: No such container: a\n",
                NoContainer,
            ),
            (true, 255, "no such image\nConnection reset", SshConnection),
            (true, 255, "Host key verification failed.\n", SshHostKey),
            (true, 127, "sh: 1: docker: not found\n", NotInstalled),
        ] {
            assert_eq!(classify_logs(remote, Some(code), text), kind, "{text}");
        }
    }

    #[test]
    fn pipe_permission_message_names_the_windows_group() {
        let text = "open //./pipe/docker_engine: Access is denied.";
        let failure = Failure::new(Kind::PermissionDenied, false, None, "", text);
        assert!(failure.to_string().contains("docker-users"));
    }

    #[test]
    fn redaction_removes_credentials_keys_and_json() {
        let opaque = "a1B2".repeat(12);
        for (input, secret) in [
            ("login failed: password=hunter2 rejected", "hunter2"),
            ("Authorization: Bearer abc.def", "abc.def"),
            ("error: identity token abc123 expired", "abc123"),
            (
                "pull https://user:hunter2@registry.example/v2 failed",
                "hunter2",
            ),
            ("key dckr_pat_short refused", "dckr_pat_short"),
            (&format!("bad value {opaque} here"), &opaque),
            (
                r#"config {"auths":{"r":{"auth":"aHVudGVyMg=="}}}"#,
                "aHVudGVy",
            ),
            (
                "x\n-----BEGIN OPENSSH PRIVATE KEY-----\nAAAAsecret\n-----END OPENSSH PRIVATE KEY-----\ny",
                "AAAAsecret",
            ),
            ("AAAAsecret\n-----END PRIVATE KEY-----\ny", "AAAAsecret"),
            ("-----BEGIN PRIVATE KEY-----\nAAAAsecret", "AAAAsecret"),
        ] {
            let clean = excerpt(input);
            assert!(!clean.contains(secret), "{clean}");
            assert!(clean.contains("[redacted]"), "{clean}");
        }
    }

    #[test]
    fn excerpts_are_one_bounded_line() {
        assert_eq!(
            excerpt("first\n\nsecond\u{1b}\nthird\r\nfourth\n"),
            "second third fourth"
        );
        assert_eq!(excerpt(&"word ".repeat(500)).len(), EXCERPT_LIMIT);
        assert_eq!(
            excerpt("open /srv/apps/compose.yaml: no such file"),
            "open /srv/apps/compose.yaml: no such file"
        );
        let warning = "warning ".repeat(19);
        assert_eq!(
            excerpt(&format!("{warning}\n{warning}\nthe real error")),
            format!("{} the real error", warning.trim_end())
        );
        let long = format!("{}the end", "word ".repeat(100));
        let kept = excerpt(&long);
        assert!(
            kept.starts_with("...") && kept.ends_with("the end"),
            "{kept}"
        );
        assert_eq!(
            excerpt("got {\n  host internal\n}\nfailed"),
            "got [redacted] failed"
        );
    }

    #[test]
    fn messages_name_the_step_and_quote_only_unclassified_output() {
        let other = Failure::new(Kind::Other, false, Some("Docker pull failed"), "", "boom");
        assert_eq!(
            other.to_string(),
            "Docker pull failed. Docker reported: boom."
        );
        let silent = Failure::new(Kind::Other, false, Some("Docker pull failed."), "x", "");
        assert_eq!(silent.to_string(), "Docker pull failed.");
        let read = Failure::new(Kind::Other, false, None, "Fallback.", "");
        assert_eq!(read.to_string(), "Fallback.");
        let known = Failure::new(Kind::NoImage, false, None, "", "raw daemon words");
        assert!(!known.to_string().contains("raw daemon"));
    }

    #[tokio::test]
    async fn stderr_keeps_only_complete_recent_lines() {
        let mut data = b"password=".to_vec();
        data.extend(vec![b'x'; 1024 * 1024]);
        data.extend_from_slice(b"\nlast line\n");
        let text = Stderr::drain(Some(std::io::Cursor::new(data))).text().await;
        assert_eq!(text, "last line\n");
    }
}
