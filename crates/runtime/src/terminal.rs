use crate::identity::Identity;
use axum::extract::ws::{Message, WebSocket};
use futures_util::{SinkExt, StreamExt};
use portable_pty::{CommandBuilder, PtySize, native_pty_system};
use rs_termix_core::{Host, PreparedScript};
use serde::Deserialize;
use std::io::{Read, Write};
use std::{path::PathBuf, sync::OnceLock};
use tokio::sync::mpsc;

// Set once by the local CLI, never from a saved profile or an HTTP request.
static SSH_FLAGS: OnceLock<Vec<String>> = OnceLock::new();

fn ssh_path(path: PathBuf) -> anyhow::Result<String> {
    let path = std::path::absolute(path)?;
    anyhow::ensure!(path.is_file(), "SSH file does not exist");
    let value = path
        .to_str()
        .ok_or_else(|| anyhow::anyhow!("Invalid SSH path"))?;
    #[cfg(windows)]
    let value = value.replace('\\', "/");
    anyhow::ensure!(
        !value.contains(['"', '%', '$', '\\']) && !value.chars().any(char::is_control),
        "Unsupported characters in SSH file path"
    );
    Ok(value.to_string())
}

pub(super) fn configure(identity: Option<PathBuf>, known: Option<PathBuf>) -> anyhow::Result<()> {
    let mut args = Vec::new();
    if let Some(path) = identity {
        args.extend([
            "-i".into(),
            ssh_path(path)?,
            "-oIdentitiesOnly=yes".into(),
            "-oIdentityAgent=none".into(),
        ]);
    }
    if let Some(path) = known {
        args.extend([
            format!("-oUserKnownHostsFile=\"{}\"", ssh_path(path)?),
            "-oGlobalKnownHostsFile=none".into(),
            "-oStrictHostKeyChecking=yes".into(),
            "-oUpdateHostKeys=no".into(),
        ]);
    }
    SSH_FLAGS
        .set(args)
        .map_err(|_| anyhow::anyhow!("SSH is already configured"))
}

pub(super) fn flags() -> &'static [String] {
    SSH_FLAGS.get().map(Vec::as_slice).unwrap_or_default()
}

#[cfg(unix)]
pub(super) fn ssh_binary() -> &'static str {
    "/usr/bin/ssh"
}
#[cfg(windows)]
pub(super) fn ssh_binary() -> &'static str {
    r"C:\Windows\System32\OpenSSH\ssh.exe"
}

/// OpenSSH joins its remote arguments and passes them through the account's
/// login shell. Keep the path out of that shell's syntax entirely. POSIX printf
/// decodes the UTF-8 bytes once inside /bin/sh. Never type into an auth prompt.
fn directory_command(directory: &str) -> anyhow::Result<String> {
    use std::fmt::Write as _;
    anyhow::ensure!(
        rs_termix_core::valid_directory(directory),
        "Invalid remote directory"
    );
    // A relative name such as "-P" must remain a path even for a shell
    // without "cd --". Physical resolution follows SFTP symlink/.. semantics.
    let prefix = if directory.starts_with('/') { "" } else { "./" };
    let mut encoded = String::with_capacity(5 * (prefix.len() + directory.len()));
    for byte in prefix.bytes().chain(directory.bytes()) {
        write!(encoded, "\\0{byte:03o}")?;
    }
    Ok(format!(
        r#"exec /bin/sh -c 'dir=$(printf "%b" "$1") && [ -n "$dir" ] && CDPATH= cd -P "$dir" && exec "${{SHELL:-/bin/sh}}" -i' rs-termix '{encoded}'"#
    ))
}

fn ssh_command(
    host: &Host,
    directory: Option<&str>,
    identity: Option<&Identity>,
) -> anyhow::Result<CommandBuilder> {
    ssh_with_remote_command(
        host,
        directory.map(directory_command).transpose()?,
        identity,
    )
}

// Send the reviewed source as a single, quoted argument to the remote shell.
// Never write it to a PTY where a host-key or password prompt could consume it.
// A separate outer shell reports status even when the script uses "exit".
fn script_command(body: &str) -> String {
    let quoted = body.replace('\'', "'\\''");
    format!(
        r#"exec /bin/sh -c '/bin/sh -c "$1" rs-termix; status=$?; printf "\n[rs-termix] Exit status %s\n" "$status"; exit "$status"' rs-termix '{quoted}'"#
    )
}

fn ssh_with_remote_command(
    host: &Host,
    remote: Option<String>,
    identity: Option<&Identity>,
) -> anyhow::Result<CommandBuilder> {
    anyhow::ensure!(
        rs_termix_core::valid_address(&host.address)
            && rs_termix_core::valid_username(&host.username)
            && host.port > 0,
        "Invalid profile"
    );
    // Fixed system location avoids PATH hijacking. An empty environment prevents
    // service credentials, tokens, and loader overrides reaching the subprocess.
    let mut cmd = CommandBuilder::new(ssh_binary());
    cmd.env_clear();
    cmd.env("TERM", "xterm-256color");
    // Only the local agent is available for authentication. Forwarding stays off.
    if let Some(socket) = std::env::var_os("SSH_AUTH_SOCK") {
        cmd.env("SSH_AUTH_SOCK", socket);
    }
    #[cfg(unix)]
    cmd.env("PATH", "/usr/bin:/bin");
    #[cfg(windows)]
    {
        cmd.env("SystemRoot", r"C:\Windows");
        cmd.env("WINDIR", r"C:\Windows");
        cmd.env("PATH", r"C:\Windows\System32");
    }
    cmd.args(crate::identity::flags(identity));
    if remote.is_some() {
        // OpenSSH normally disables PTYs when given a remote command.
        cmd.arg("-t");
    }
    cmd.args([
        "-F",
        "none",
        "-o",
        "StrictHostKeyChecking=ask",
        "-o",
        "ForwardAgent=no",
        "-o",
        "ClearAllForwardings=yes",
        "-o",
        "PermitLocalCommand=no",
        "-o",
        "EscapeChar=none",
        "-l",
        &host.username,
        "-p",
        &host.port.to_string(),
        "--",
        &host.address,
    ]);
    if let Some(remote) = remote {
        cmd.arg(remote);
    }
    Ok(cmd)
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Resize {
    cols: u16,
    rows: u16,
}
enum Input {
    Bytes(Vec<u8>),
    Resize(Resize),
}

/// One PTY owner per tab. Closing a window, a socket or a pending tab reaps ssh.
pub(super) struct Session {
    input: mpsc::Sender<Input>,
    child: Box<dyn portable_pty::Child + Send + Sync>,
    _identity: Option<Identity>,
}
impl Drop for Session {
    fn drop(&mut self) {
        stop_child(&mut *self.child);
    }
}
#[cfg(feature = "desktop")]
impl Session {
    pub(super) fn write(&self, bytes: Vec<u8>) -> bool {
        bytes.len() <= 65536 && self.input.try_send(Input::Bytes(bytes)).is_ok()
    }
    pub(super) fn resize(&self, cols: u16, rows: u16) -> bool {
        self.input
            .try_send(Input::Resize(Resize { cols, rows }))
            .is_ok()
    }
}

pub(super) fn open(
    host: &Host,
    directory: Option<&str>,
    identity: Option<Identity>,
) -> anyhow::Result<(Session, mpsc::Receiver<Vec<u8>>)> {
    start(ssh_command(host, directory, identity.as_ref())?, identity)
}

pub(super) fn open_script(
    host: &Host,
    script: &PreparedScript,
    identity: Option<Identity>,
) -> anyhow::Result<(Session, mpsc::Receiver<Vec<u8>>)> {
    let command = script_command(script.command_for(host)?);
    start(
        ssh_with_remote_command(host, Some(command), identity.as_ref())?,
        identity,
    )
}

fn start(
    command: CommandBuilder,
    identity: Option<Identity>,
) -> anyhow::Result<(Session, mpsc::Receiver<Vec<u8>>)> {
    let pair = native_pty_system().openpty(PtySize {
        rows: 24,
        cols: 80,
        pixel_width: 0,
        pixel_height: 0,
    })?;
    let mut reader = pair.master.try_clone_reader()?;
    let mut writer = pair.master.take_writer()?;
    let child = pair.slave.spawn_command(command)?;
    drop(pair.slave);
    let master = pair.master;
    let (output_tx, output_rx) = mpsc::channel::<Vec<u8>>(16);
    tokio::task::spawn_blocking(move || {
        let mut buf = [0; 8192];
        loop {
            match reader.read(&mut buf) {
                Ok(0) | Err(_) => break,
                Ok(n) => {
                    if output_tx.blocking_send(buf[..n].to_vec()).is_err() {
                        break;
                    }
                }
            }
        }
    });
    let (input_tx, mut input_rx) = mpsc::channel::<Input>(16);
    tokio::task::spawn_blocking(move || {
        while let Some(input) = input_rx.blocking_recv() {
            let result = match input {
                Input::Bytes(bytes) => writer.write_all(&bytes).and_then(|_| writer.flush()),
                Input::Resize(size) => master
                    .resize(PtySize {
                        rows: size.rows,
                        cols: size.cols,
                        pixel_width: 0,
                        pixel_height: 0,
                    })
                    .map_err(std::io::Error::other),
            };
            if result.is_err() {
                break;
            }
        }
    });
    Ok((
        Session {
            input: input_tx,
            child,
            _identity: identity,
        },
        output_rx,
    ))
}

pub async fn run(
    mut socket: WebSocket,
    host: Host,
    directory: Option<String>,
    script: Option<PreparedScript>,
    identity: Option<Identity>,
) {
    let Ok(Ok((session, mut output_rx))) = tokio::task::spawn_blocking(move || match script {
        Some(script) => open_script(&host, &script, identity),
        None => open(&host, directory.as_deref(), identity),
    })
    .await
    else {
        let _ = socket
            .send(Message::Binary(
                b"\r\nUnable to start SSH terminal.\r\n".to_vec().into(),
            ))
            .await;
        let _ = socket.close().await;
        return;
    };
    let input_tx = &session.input;
    let (mut sink, mut stream) = socket.split();
    loop {
        tokio::select! {
            output = output_rx.recv() => match output {
                Some(bytes) => if !matches!(tokio::time::timeout(std::time::Duration::from_secs(5), sink.send(Message::Binary(bytes.into()))).await, Ok(Ok(()))) { break; },
                None => break,
            },
            input = stream.next() => match input {
                Some(Ok(Message::Binary(bytes))) if bytes.len() <= 65536 => {
                    if input_tx.try_send(Input::Bytes(bytes.to_vec())).is_err() { break; }
                },
                Some(Ok(Message::Text(text))) if text.len() <= 128 => {
                    let Ok(size) = serde_json::from_str::<Resize>(&text) else { break; };
                    if size.cols == 0 || size.rows == 0 || size.cols > 1000 || size.rows > 1000 { break; }
                    if input_tx.try_send(Input::Resize(size)).is_err() { break; }
                },
                Some(Ok(Message::Ping(bytes))) => { if !matches!(tokio::time::timeout(std::time::Duration::from_secs(5), sink.send(Message::Pong(bytes))).await, Ok(Ok(()))) { break; } },
                Some(Ok(Message::Pong(_))) => {},
                _ => break,
            }
        }
    }
    drop(output_rx);
    let _ = tokio::task::spawn_blocking(move || drop(session)).await;
    let _ = tokio::time::timeout(std::time::Duration::from_secs(1), sink.close()).await;
}

fn stop_child(child: &mut dyn portable_pty::Child) {
    let _ = child.kill();
    let _ = child.wait();
}

#[cfg(test)]
mod tests {
    use super::*;
    #[cfg(unix)]
    #[tokio::test]
    async fn script_runs_exact_body_in_its_directory_and_reports_status() {
        use rs_termix_core::{NewHost, NewScript, ScriptRun, Store};
        let root = std::env::temp_dir().join(format!("termix-script-{}", uuid::Uuid::new_v4()));
        let folder = "-雪's $folder";
        std::fs::create_dir_all(root.join(folder)).unwrap();
        let store = Store::open(&root.join("test.sqlite")).await.unwrap();
        let host = store
            .add_host(NewHost {
                name: "Demo".into(),
                address: "example.invalid".into(),
                username: "user".into(),
                port: 22,
                folder: String::new(),
                tags: vec![],
                pinned: false,
            })
            .await
            .unwrap();
        let script = store
            .save_script(
                &host,
                None,
                NewScript {
                    name: "Directory".into(),
                    directory: folder.into(),
                    command: "pwd -P\nprintf '%s' \"$RS_label\"\nexit 7".into(),
                },
            )
            .await
            .unwrap();
        let value = "one's $HOME; $(echo changed) * \\ \"";
        let values = vec![value.to_owned()];
        let preview = script.preview(&values).unwrap();
        let run = ScriptRun {
            id: script.id,
            revision: script.revision,
            values,
            preview,
        };
        let script = store.prepare_script(&host, &run).await.unwrap();
        let remote = script_command(script.command_for(&host).unwrap());
        let argv = ssh_with_remote_command(&host, Some(remote.clone()), None).unwrap();
        assert!(argv.get_argv().iter().any(|arg| arg == "-t"));
        assert_eq!(argv.get_argv().last().unwrap().to_string_lossy(), remote);
        let run = || {
            std::process::Command::new("/bin/sh")
                .env_clear()
                .current_dir(&root)
                .arg("-c")
                .arg(&remote)
                .output()
                .unwrap()
        };
        let output = run();
        assert_eq!(output.status.code(), Some(7));
        assert_eq!(
            String::from_utf8(output.stdout).unwrap(),
            format!(
                "{}\n{value}\n[rs-termix] Exit status 7\n",
                root.join(folder).canonicalize().unwrap().display()
            )
        );
        std::fs::remove_dir(root.join(folder)).unwrap();
        let missing = run();
        assert_eq!(missing.status.code(), Some(1));
        assert_eq!(missing.stdout, b"\n[rs-termix] Exit status 1\n");
        drop(store);
        std::fs::remove_dir_all(root).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn starting_directory_preserves_literal_bytes_or_refuses_to_open() {
        use std::process::{Command, Stdio};
        let root = std::env::temp_dir().join(format!("termix-cd-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir(&root).unwrap();
        let run = |path: &str| {
            // Exercise the fixed command with a clean, local POSIX shell. No
            // OpenSSH configuration, user shell profile or real host is used.
            let mut shell = Command::new("/bin/sh")
                .env_clear()
                .env("SHELL", "/bin/sh")
                .env("CDPATH", "/")
                .current_dir(&root)
                .arg("-c")
                .arg(directory_command(path).unwrap())
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .stderr(Stdio::null())
                .spawn()
                .unwrap();
            let _ = shell.stdin.take().unwrap().write_all(b"pwd -P\nexit\n");
            shell.wait_with_output().unwrap()
        };
        for leaf in ["  a'b$HOME; (雪) \"*\"  ", "-P", "-", r#"a\b $(echo hi)"#] {
            let folder = root.join(leaf);
            std::fs::create_dir(&folder).unwrap();
            for path in [leaf, folder.to_str().unwrap()] {
                let output = run(path);
                assert!(output.status.success());
                assert_eq!(
                    String::from_utf8(output.stdout).unwrap(),
                    format!("{}\n", folder.canonicalize().unwrap().display())
                );
            }
        }
        let missing = run("missing");
        assert!(!missing.status.success());
        assert!(missing.stdout.is_empty());
        std::fs::remove_dir_all(root).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn local_child_is_killed_and_reaped() {
        let pair = native_pty_system()
            .openpty(PtySize {
                rows: 24,
                cols: 80,
                pixel_width: 0,
                pixel_height: 0,
            })
            .unwrap();
        let mut cmd = CommandBuilder::new("/bin/sleep");
        cmd.arg("30");
        let mut child = pair.slave.spawn_command(cmd).unwrap();
        stop_child(&mut *child);
        assert!(child.try_wait().unwrap().is_some());
    }
    #[test]
    fn fixed_binary_and_empty_environment() {
        let h = Host {
            id: "test".into(),
            name: "test".into(),
            address: "example.invalid".into(),
            port: 22,
            username: "root".into(),
            folder: String::new(),
            tags: vec![],
            pinned: false,
        };
        let cmd = ssh_command(&h, None, None).unwrap();
        assert_eq!(
            cmd.get_env("TERM"),
            Some(std::ffi::OsStr::new("xterm-256color"))
        );
        assert!(cmd.get_env("OPENAI_API_KEY").is_none());
        assert!(cmd.get_env("LD_PRELOAD").is_none());
        assert_eq!(cmd.get_argv()[0], ssh_binary());
        assert_eq!(cmd.get_argv().last().unwrap(), "example.invalid");
        assert!(!cmd.get_argv().iter().any(|arg| arg == "-t"));
        let in_folder = ssh_command(&h, Some("a folder"), None).unwrap();
        let args = in_folder.get_argv();
        assert!(args.iter().any(|arg| arg == "-t"));
        assert_eq!(args[args.len() - 2], "example.invalid");
        assert_eq!(
            args.last().unwrap().to_string_lossy(),
            directory_command("a folder").unwrap()
        );
        assert!(ssh_command(&h, Some("/bad\npath"), None).is_err());
        let mut invalid = h;
        invalid.address = "user@host".into();
        assert!(ssh_command(&invalid, None, None).is_err());
    }
}
