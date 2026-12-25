//! Prompt-only adapters for native, already authenticated official CLIs.
use std::{
    ffi::OsString,
    io::Read,
    path::{Path, PathBuf},
    process::Stdio,
    time::Duration,
};
use tokio::io::{AsyncReadExt, AsyncWriteExt};

const INPUT_LIMIT: usize = 16_000;
const OUTPUT_LIMIT: usize = 1024 * 1024;
const DEADLINE: Duration = Duration::from_secs(120);
type RunnerResult<T> = std::result::Result<T, &'static str>;

#[derive(Debug, PartialEq)]
pub(crate) enum Found {
    Usable(PathBuf),
    /// The program exists, but other users can write to it or a folder above it.
    Exposed,
    Missing,
}

fn resolve(provider: &str) -> Option<PathBuf> {
    match lookup(provider) {
        Found::Usable(path) => Some(path),
        _ => None,
    }
}

pub(crate) fn lookup(provider: &str) -> Found {
    if !matches!(provider, "codex" | "claude") {
        return Found::Missing;
    }
    let name = if cfg!(windows) {
        format!("{provider}.exe")
    } else {
        provider.to_owned()
    };
    // Desktop launchers often omit the directory used by both native installers.
    let local = std::env::var_os(if cfg!(windows) { "USERPROFILE" } else { "HOME" })
        .map(|home| PathBuf::from(home).join(".local").join("bin"));
    let path = std::env::var_os("PATH").unwrap_or_default();
    search(&name, std::env::split_paths(&path).chain(local))
}

fn search(name: &str, folders: impl Iterator<Item = PathBuf>) -> Found {
    let mut found = Found::Missing;
    for path in folders
        .filter(|p| p.is_absolute())
        .filter_map(|p| std::fs::canonicalize(p.join(name)).ok())
        .filter(|p| native_binary(p))
    {
        if private(&path) {
            return Found::Usable(path);
        }
        found = Found::Exposed;
    }
    found
}

fn native_binary(path: &Path) -> bool {
    let Ok(meta) = std::fs::metadata(path) else {
        return false;
    };
    if !meta.is_file() {
        return false;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        if meta.permissions().mode() & 0o111 == 0 {
            return false;
        }
    }
    let mut magic = [0; 4];
    if std::fs::File::open(path)
        .and_then(|mut f| f.read_exact(&mut magic))
        .is_err()
    {
        return false;
    }
    // Never run shell, npm, PowerShell or batch wrappers through an interpreter.
    magic == *b"\x7fELF"
        || magic.starts_with(b"MZ")
        || matches!(
            magic,
            [0xfe, 0xed, 0xfa, 0xce]
                | [0xce, 0xfa, 0xed, 0xfe]
                | [0xfe, 0xed, 0xfa, 0xcf]
                | [0xcf, 0xfa, 0xed, 0xfe]
                | [0xca, 0xfe, 0xba, 0xbe]
                | [0xbe, 0xba, 0xfe, 0xca]
        )
}

/// Rejects executables or containing directories writable by other users.
fn private(path: &Path) -> bool {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        path.ancestors().all(|entry| {
            std::fs::metadata(entry).is_ok_and(|m| m.permissions().mode() & 0o022 == 0)
        })
    }
    #[cfg(not(unix))]
    {
        let _ = path;
        true
    }
}

struct Scratch(PathBuf);
impl Scratch {
    fn new() -> RunnerResult<Self> {
        let path = std::env::temp_dir().join(format!("rs-termix-ai-{}", uuid::Uuid::new_v4()));
        #[cfg_attr(not(unix), allow(unused_mut))]
        let mut builder = std::fs::DirBuilder::new();
        #[cfg(unix)]
        {
            use std::os::unix::fs::DirBuilderExt;
            builder.mode(0o700);
        }
        builder
            .create(&path)
            .map_err(|_| "Could not prepare AI runner")?;
        Ok(Self(path))
    }
}
impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn arguments(provider: &str) -> Vec<&'static str> {
    if provider == "claude" {
        vec![
            "-p",
            "--restricted",
            "--safe-mode",
            "--no-chrome",
            "--tools",
            "",
            "--strict-mcp-config",
            "--mcp-config",
            "{\"mcpServers\":{}}",
            "--disable-slash-commands",
            "--no-session-persistence",
            "--permission-mode",
            "dontAsk",
            "--settings",
            "{\"disableAllHooks\":true}",
            "--output-format",
            "json",
        ]
    } else {
        let mut args = vec![
            "exec",
            "--ignore-user-config",
            "--ephemeral",
            "--skip-git-repo-check",
            "--sandbox",
            "read-only",
            "--color",
            "never",
            "-c",
            "web_search=\"disabled\"",
            "-c",
            "mcp_servers={}",
            "-c",
            "project_doc_max_bytes=0",
        ];
        for feature in [
            "shell_tool",
            "unified_exec",
            "view_image",
            "apps",
            "plugins",
            "hooks",
            "goals",
            "multi_agent",
            "multi_agent_v2",
            "browser_use",
            "computer_use",
            "code_mode",
            "code_mode_host",
            "skill_search",
            "remote_plugin",
            "sleep_tool",
        ] {
            args.extend(["--disable", feature]);
        }
        args.push("-");
        args
    }
}

fn environment() -> Vec<(OsString, OsString)> {
    [
        "HOME",
        "CODEX_HOME",
        "CLAUDE_CONFIG_DIR",
        "PATH",
        "USERPROFILE",
        "APPDATA",
        "LOCALAPPDATA",
        "SystemRoot",
        "WINDIR",
        "TEMP",
        "TMP",
        "TMPDIR",
        "LANG",
        "LC_ALL",
    ]
    .into_iter()
    .filter_map(|key| std::env::var_os(key).map(|value| (key.into(), value)))
    .collect()
}

pub(crate) async fn ask(provider: &str, prompt: &str) -> RunnerResult<String> {
    if !matches!(provider, "claude" | "codex") {
        return Err("Unknown AI runner");
    }
    if prompt.trim().is_empty() || prompt.contains('\0') || prompt.len() > INPUT_LIMIT {
        return Err("Invalid AI prompt length");
    }
    let executable =
        resolve(provider).ok_or("Install the official native AI CLI and sign in first")?;
    execute(&executable, provider, prompt, DEADLINE).await
}

async fn execute(
    executable: &Path,
    provider: &str,
    prompt: &str,
    deadline: Duration,
) -> RunnerResult<String> {
    let scratch = Scratch::new()?;
    let mut command = tokio::process::Command::new(executable);
    command
        .args(arguments(provider))
        .current_dir(&scratch.0)
        .env_clear()
        .envs(environment())
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .kill_on_drop(true);
    #[cfg(windows)]
    command.creation_flags(0x08000000);
    let mut child = command.spawn().map_err(|_| "Could not start AI runner")?;
    let mut stdin = child.stdin.take().ok_or("Could not start AI runner")?;
    let stdout = child.stdout.take().ok_or("Could not start AI runner")?;
    // Keep the waiter alive independently of the browser connection. kill_on_drop
    // alone can leave a terminated child unreaped until another process starts.
    let (_lifetime, cancelled) = tokio::sync::oneshot::channel::<()>();
    let waiter = tokio::spawn(async move {
        let _working_directory = scratch;
        tokio::select! {
            result = child.wait() => result,
            _ = cancelled => {
                let _ = child.start_kill();
                child.wait().await
            }
        }
    });
    let operation = async {
        let write = async {
            stdin
                .write_all(prompt.as_bytes())
                .await
                .map_err(|_| "AI runner input failed")?;
            stdin
                .shutdown()
                .await
                .map_err(|_| "AI runner input failed")?;
            drop(stdin);
            Ok(())
        };
        let read = async {
            let mut output = Vec::new();
            stdout
                .take((OUTPUT_LIMIT + 1) as u64)
                .read_to_end(&mut output)
                .await
                .map_err(|_| "AI runner output failed")?;
            if output.len() > OUTPUT_LIMIT {
                return Err("AI runner response is too large");
            }
            Ok(output)
        };
        let (_, output) = tokio::try_join!(write, read)?;
        let status = waiter
            .await
            .map_err(|_| "AI runner interrupted")?
            .map_err(|_| "AI runner failed")?;
        if !status.success() {
            return Err("AI runner failed. Check your CLI login, plan limits and version");
        }
        decode(provider, output)
    };
    match tokio::time::timeout(deadline, operation).await {
        Ok(result) => result,
        Err(_) => Err("AI runner timed out"),
    }
}

fn decode(provider: &str, output: Vec<u8>) -> RunnerResult<String> {
    let text = String::from_utf8(output).map_err(|_| "Invalid AI runner response")?;
    let text = if provider == "claude" {
        let value: serde_json::Value =
            serde_json::from_str(&text).map_err(|_| "Invalid AI runner response")?;
        if value.get("is_error").and_then(|v| v.as_bool()) != Some(false) {
            return Err("AI runner failed. Check your CLI login, plan limits and version");
        }
        value
            .get("result")
            .and_then(|v| v.as_str())
            .ok_or("Invalid AI runner response")?
            .to_owned()
    } else {
        text
    };
    let text = text.trim();
    if text.is_empty() {
        return Err("AI runner returned an empty response");
    }
    Ok(text.to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[cfg(unix)]
    #[test]
    fn a_program_in_a_shared_folder_is_reported_not_missing() {
        use std::os::unix::fs::PermissionsExt;
        let dir = Scratch::new().unwrap();
        let mode = |path: &Path, mode| {
            std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode)).unwrap()
        };
        let look = || search("codex", std::iter::once(dir.0.clone()));
        assert_eq!(look(), Found::Missing);
        let program = dir.0.join("codex");
        std::fs::write(&program, b"\x7fELF").unwrap();
        mode(&program, 0o600);
        assert_eq!(look(), Found::Missing);
        mode(&program, 0o700);
        mode(&dir.0, 0o777);
        assert_eq!(look(), Found::Exposed);
    }
    #[test]
    fn rejects_unknown_and_wrappers() {
        assert_eq!(lookup("unknown"), Found::Missing);
        let scratch = Scratch::new().unwrap();
        let path = scratch.0.join("codex");
        std::fs::write(&path, b"#!/bin/sh\necho secret").unwrap();
        assert!(!native_binary(&path));
    }
    #[test]
    fn arguments_disable_tools() {
        let codex = arguments("codex");
        for flag in [
            "shell_tool",
            "unified_exec",
            "plugins",
            "hooks",
            "apps",
            "goals",
            "view_image",
        ] {
            assert!(codex.windows(2).any(|pair| pair == ["--disable", flag]));
        }
        assert!(
            arguments("claude")
                .windows(2)
                .any(|pair| pair == ["--tools", ""])
        );
    }
    #[test]
    fn errors_hide_provider_details() {
        assert_eq!(
            decode("claude", br#"{"is_error":true,"result":"secret"}"#.to_vec()),
            Err("AI runner failed. Check your CLI login, plan limits and version")
        );
        assert!(decode("codex", vec![255]).is_err());
        assert!(decode("codex", b"  ".to_vec()).is_err());
        assert_eq!(
            decode(
                "claude",
                br#"{"is_error":false,"result":" hello "}"#.to_vec()
            ),
            Ok("hello".into())
        );
    }
    #[tokio::test]
    async fn invalid_prompts_do_not_spawn() {
        assert_eq!(ask("unknown", "hello").await, Err("Unknown AI runner"));
        assert_eq!(ask("codex", "").await, Err("Invalid AI prompt length"));
        assert_eq!(
            ask("claude", &"x".repeat(INPUT_LIMIT + 1)).await,
            Err("Invalid AI prompt length")
        );
    }
    #[cfg(unix)]
    fn fake(body: &str) -> (Scratch, PathBuf) {
        use std::os::unix::fs::PermissionsExt;
        let scratch = Scratch::new().unwrap();
        let path = scratch.0.join("fake");
        std::fs::write(&path, format!("#!/bin/sh\n{body}\n")).unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o700)).unwrap();
        (scratch, path)
    }
    #[cfg(unix)]
    #[tokio::test]
    async fn fake_output_errors_limits_and_timeout() {
        let (_dir, path) = fake("cat >/dev/null; printf 'answer'");
        assert_eq!(
            execute(&path, "codex", "prompt", Duration::from_secs(3)).await,
            Ok("answer".into())
        );
        let (_dir, path) = fake("cat >/dev/null; echo secret >&2; exit 1");
        assert_eq!(
            execute(&path, "codex", "prompt", Duration::from_secs(3)).await,
            Err("AI runner failed. Check your CLI login, plan limits and version")
        );
        let (_dir, path) = fake("cat >/dev/null; head -c 1048577 /dev/zero");
        assert_eq!(
            execute(&path, "codex", "prompt", Duration::from_secs(3)).await,
            Err("AI runner response is too large")
        );
        let (_dir, path) = fake("cat >/dev/null; exec sleep 20");
        assert_eq!(
            execute(&path, "codex", "prompt", Duration::from_millis(40)).await,
            Err("AI runner timed out")
        );
    }
    #[test]
    fn environment_has_only_explicit_login_allowlist() {
        for (name, _) in environment() {
            let name = name.to_string_lossy();
            assert!(
                !name.contains("KEY") && !name.contains("TOKEN") && !name.starts_with("RS_TERMIX")
            );
        }
    }
    #[cfg(unix)]
    #[tokio::test]
    async fn cancellation_removes_scratch_directory() {
        let marker = Scratch::new().unwrap();
        let marker_path = marker.0.join("cwd");
        let body = format!(
            "cat >/dev/null; pwd > '{}'; exec sleep 20",
            marker_path.display()
        );
        let (_fake_dir, path) = fake(&body);
        let task = tokio::spawn(async move {
            execute(&path, "codex", "prompt", Duration::from_secs(30)).await
        });
        tokio::time::timeout(Duration::from_secs(3), async {
            while !std::fs::metadata(&marker_path).is_ok_and(|m| m.len() > 0) {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .unwrap();
        let cwd = std::fs::read_to_string(&marker_path).unwrap();
        assert!(!cwd.trim().is_empty());
        task.abort();
        assert!(task.await.unwrap_err().is_cancelled());
        tokio::time::timeout(Duration::from_secs(3), async {
            while Path::new(cwd.trim()).exists() {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .unwrap();
    }
}
