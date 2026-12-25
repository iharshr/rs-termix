//! No privileged helper. Only the selected machine's default engine is eligible.
use super::{
    Op, Reply, Row, Target, backup, discovery,
    failure::{self, Failure, Kind, Stderr},
};
use crate::terminal;
use anyhow::{Context, Result, bail, ensure};
use std::{path::PathBuf, process::Stdio, time::Duration};
use tokio::{
    io::AsyncReadExt,
    process::{Child, Command},
    time::timeout,
};

const ENGINE: &str = "Docker is unavailable. Check the Docker CLI, default engine and permissions.";
const REMOTE: &str =
    "SSH or Docker failed. Check host trust, key access and Docker permissions on the server.";
const INVENTORY_LIMIT: u64 = 1024 * 1024;
const LOG_LIMIT: u64 = 32 * 1024;
const MAX_ROWS: usize = 1000;

fn clean_command(program: impl AsRef<std::ffi::OsStr>) -> Command {
    let mut cmd = Command::new(program);
    cmd.kill_on_drop(true)
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .stdout(Stdio::null())
        .env_clear()
        .env("LC_ALL", "C");
    #[cfg(windows)]
    cmd.creation_flags(0x08000000);
    cmd
}

impl Target {
    pub(super) fn remote(&self) -> bool {
        self.host.is_some()
    }

    pub(super) fn ssh(&self, script: &str) -> Result<Command> {
        let host = self.host.as_ref().context("Select a saved SSH host")?;
        let mut cmd = clean_command(terminal::ssh_binary());
        for key in ["SSH_AUTH_SOCK", "SystemRoot", "WINDIR"] {
            if let Some(value) = std::env::var_os(key) {
                cmd.env(key, value);
            }
        }
        #[cfg(unix)]
        cmd.env("PATH", "/usr/bin:/bin");
        #[cfg(windows)]
        cmd.env("PATH", r"C:\Windows\System32");
        cmd.args(crate::identity::flags(self.identity.as_ref()))
            .args([
                "-F",
                "none",
                "-T",
                "-oBatchMode=yes",
                "-oStrictHostKeyChecking=yes",
                "-oUpdateHostKeys=no",
                "-oForwardAgent=no",
                "-oPermitLocalCommand=no",
                "-oClearAllForwardings=yes",
                "-oEscapeChar=none",
                "-oConnectTimeout=12",
                "-oServerAliveInterval=15",
                "-oServerAliveCountMax=3",
                "-p",
                &host.port.to_string(),
                "-l",
                &host.username,
                "--",
                &host.address,
                script,
            ]);
        Ok(cmd)
    }

    pub(super) fn remote_command(&self, args: &[&str]) -> Result<String> {
        ensure!(self.remote(), "Select a saved SSH host");
        // POSIX login shells interpret the single remote argument. Quote even
        // fixed format strings and preserve the literal Docker template text.
        let mut script = String::from(
            "unset DOCKER_HOST DOCKER_CONTEXT DOCKER_TLS_VERIFY DOCKER_CERT_PATH; docker --context default",
        );
        if args.first() == Some(&"compose") {
            script.insert_str(0, "export COMPOSE_REMOVE_ORPHANS=0; ");
        }
        for arg in args {
            script.push_str(" '");
            script.push_str(&arg.replace('\'', "'\\''"));
            script.push('\'');
        }
        Ok(script)
    }

    pub(super) fn docker(&self, args: &[&str]) -> Result<Command> {
        if self.remote() {
            return self.ssh(&self.remote_command(args)?);
        }
        let path = std::env::var_os("PATH");
        let var_path = |key| std::env::var_os(key).map(PathBuf::from);
        let program = discovery::find_docker(
            path.as_deref(),
            var_path(if cfg!(windows) { "USERPROFILE" } else { "HOME" }).as_deref(),
            var_path("ProgramFiles").as_deref(),
            cfg!(windows),
            discovery::executable,
        )
        .ok_or_else(|| self.failure(Kind::NotInstalled, None, ""))?;
        let mut cmd = clean_command(&program);
        if args.first() == Some(&"compose") {
            cmd.env("COMPOSE_REMOVE_ORPHANS", "0");
        }
        // Allow credential helpers, never inherit provider keys, alternate
        // Docker endpoints, or the SSH agent of the application process.
        for key in [
            "PATH",
            "HOME",
            "USER",
            "SystemRoot",
            "WINDIR",
            "USERPROFILE",
            "APPDATA",
            "LOCALAPPDATA",
            "TEMP",
            "TMP",
            "XDG_RUNTIME_DIR",
            "DBUS_SESSION_BUS_ADDRESS",
        ] {
            if let Some(value) = std::env::var_os(key) {
                cmd.env(key, value);
            }
        }
        // Credential helpers and CLI plugins usually live beside the CLI.
        if let Some(dir) = program.parent() {
            let mut dirs: Vec<_> = path
                .as_deref()
                .map(|path| std::env::split_paths(path).collect())
                .unwrap_or_else(|| vec!["/usr/bin".into(), "/bin".into()]);
            if !dirs.iter().any(|known| known == dir) {
                dirs.insert(0, dir.to_owned());
                if let Ok(joined) = std::env::join_paths(dirs) {
                    cmd.env("PATH", joined);
                }
            }
        }
        cmd.args(["--context", "default"]).args(args);
        Ok(cmd)
    }

    fn unavailable(&self) -> &'static str {
        if self.remote() { REMOTE } else { ENGINE }
    }

    fn failure(&self, kind: Kind, action: Option<&str>, stderr: &str) -> Failure {
        Failure::new(kind, self.remote(), action, self.unavailable(), stderr)
    }

    /// Spawns with stderr captured, so a failure can be explained.
    pub(super) fn spawn(&self, command: &mut Command, action: &str) -> Result<(Child, Stderr)> {
        let mut child = command.stderr(Stdio::piped()).spawn().map_err(|error| {
            let kind = match error.kind() {
                std::io::ErrorKind::NotFound if self.remote() => Kind::SshConnection,
                std::io::ErrorKind::NotFound => Kind::NotInstalled,
                _ => Kind::Other,
            };
            self.failure(kind, Some(action), "")
        })?;
        let errors = Stderr::drain(child.stderr.take());
        Ok((child, errors))
    }

    /// Waits for the child and turns an unsuccessful exit into a typed failure.
    pub(super) async fn finish(
        &self,
        mut child: Child,
        errors: Stderr,
        action: &str,
    ) -> Result<()> {
        let status = child.wait().await.context(action.to_owned())?;
        if status.success() {
            return Ok(());
        }
        let text = errors.text().await;
        let kind = failure::classify(self.remote(), status.code(), &text);
        Err(self
            .explain(self.failure(kind, Some(action), &text))
            .await
            .into())
    }

    pub(super) async fn run(&self, command: &mut Command, action: &str) -> Result<()> {
        let (child, errors) = self.spawn(command, action)?;
        self.finish(child, errors, action).await
    }

    /// The app stays on the default context. When that engine is unreachable,
    /// say whether another one is present.
    async fn explain(&self, mut failure: Failure) -> Failure {
        if matches!(failure.kind, Kind::DaemonDown | Kind::PermissionDenied) {
            let hint = timeout(Duration::from_secs(8), self.other_engines()).await;
            if let Ok(Some(hint)) = hint {
                failure.append(&hint);
            }
        }
        failure
    }

    async fn other_engines(&self) -> Option<String> {
        let args = ["context", "ls", "--format", "{{.Name}}"];
        let mut command = if self.remote() {
            let contexts = self.remote_command(&args).ok()?;
            self.ssh(&format!("{contexts}; {}", discovery::REMOTE_SOCKETS))
                .ok()?
        } else {
            self.docker(&args).ok()?
        };
        let mut child = command.stdout(Stdio::piped()).spawn().ok()?;
        let mut out = Vec::new();
        child
            .stdout
            .take()?
            .take(4096)
            .read_to_end(&mut out)
            .await
            .ok()?;
        let sockets = if self.remote() {
            Vec::new()
        } else {
            let var_path = |key| std::env::var_os(key).map(PathBuf::from);
            discovery::local_sockets(
                var_path("HOME").as_deref(),
                var_path("XDG_RUNTIME_DIR").as_deref(),
            )
        };
        discovery::other_engines(&String::from_utf8_lossy(&out), sockets)
    }

    pub(super) async fn read(&self, args: &[&str], logs: bool) -> Result<String> {
        const FAILED: &str = "Cannot read Docker output";
        let mut command = self.docker(args)?;
        command.stdout(Stdio::piped());
        let (mut child, errors) = if logs {
            // Log output arrives on both streams and is collected below.
            command.stderr(Stdio::piped());
            let child = command.spawn().context(self.unavailable())?;
            (child, None)
        } else {
            let (child, errors) = self.spawn(&mut command, FAILED)?;
            (child, Some(errors))
        };
        let limit = if logs { LOG_LIMIT } else { INVENTORY_LIMIT };
        let stdout = child.stdout.take().unwrap();
        let stderr = child.stderr.take();
        let mut out = Vec::new();
        let mut err = Vec::new();
        let read = async {
            stdout.take(limit + 1).read_to_end(&mut out).await?;
            Ok::<_, std::io::Error>(())
        };
        let read_err = async {
            if let Some(stderr) = stderr {
                stderr.take(LOG_LIMIT + 1).read_to_end(&mut err).await?;
            }
            Ok::<_, std::io::Error>(())
        };
        tokio::try_join!(read, read_err).context(self.unavailable())?;
        let truncated = out.len() > limit as usize || err.len() > LOG_LIMIT as usize;
        if truncated {
            ensure!(logs, "Docker inventory exceeds the display limit");
            let _ = child.kill().await;
        } else {
            let status = child.wait().await.context(self.unavailable())?;
            if !status.success() {
                let text = match errors {
                    Some(errors) => errors.text().await,
                    None => failure::tail(&err, false),
                };
                let classify = if logs {
                    failure::classify_logs
                } else {
                    failure::classify
                };
                let kind = classify(self.remote(), status.code(), &text);
                // Never quote container output in an error.
                let quoted = if logs { "" } else { &text };
                return Err(self.explain(self.failure(kind, None, quoted)).await.into());
            }
        }
        if !err.is_empty() {
            out.push(b'\n');
            out.extend(err);
        }
        let mut text = String::from_utf8_lossy(&out).into_owned();
        text.retain(|c| !c.is_control() || c == '\n' || c == '\t');
        if truncated {
            text.push_str("\n[Output truncated]");
        }
        Ok(text)
    }

    pub(super) async fn query(&self, op: &Op) -> Result<Reply> {
        let mut response = Reply::default();
        match op {
            Op::Compose => {
                response.rows = super::compose::list(self).await?;
                response.detail = "Compose services · Review only definitions you trust. Updates can interrupt the selected service.".into();
            }
            Op::Volumes => {
                response.rows = super::volume::list(self).await?;
                response.detail = "Stop writers before backing up. Use a database-aware dump for a live database.".into();
            }
            Op::List => {
                let containers = self
                    .read(
                        &[
                            "container",
                            "ls",
                            "--all",
                            "--no-trunc",
                            "--format",
                            "{{.ID}}\t{{.Names}}\t{{.Image}}\t{{.Status}}",
                        ],
                        false,
                    )
                    .await?;
                let images = self
                    .read(
                        &[
                            "image",
                            "ls",
                            "--no-trunc",
                            "--format",
                            "{{.ID}}\t{{.Repository}}:{{.Tag}}\t{{.Size}}",
                        ],
                        false,
                    )
                    .await?;
                response.rows = inventory(&containers, &images)?;
                response.detail =
                    format!("Default Docker engine · {} entries", response.rows.len());
            }
            Op::Backups => {
                response.rows = backup::list(self).await?;
                response.detail = "Image archives load images. Volume archives restore to a new volume. Neither starts your services.".into();
            }
            Op::Logs { id } => {
                valid_container(id)?;
                response.detail = self
                    .read(&["container", "logs", "--tail", "100", id], true)
                    .await?;
                if response.detail.is_empty() {
                    response.detail = "No recent log output.".into();
                }
            }
            Op::Diagnose { id } => {
                valid_container(id)?;
                let status = self.read(&["container","inspect","--format",
                    "{{.State.Status}}\t{{.State.ExitCode}}\t{{.RestartCount}}\t{{.State.OOMKilled}}\t{{if .State.Health}}{{.State.Health.Status}}{{else}}none{{end}}",id],false).await?;
                response.detail = diagnosis(&status)?;
            }
            _ => bail!("Unknown inspection"),
        }
        Ok(response)
    }

    async fn check_tag(&self, image: &str, expected: &str) -> Result<()> {
        let current = self
            .read(&["image", "inspect", "--format", "{{.Id}}", image], false)
            .await?;
        ensure!(
            current.trim_end() == expected,
            "The local tag changed. Pull skipped. Refresh before retrying."
        );
        Ok(())
    }

    pub(super) async fn execute(&self, op: Op) -> Result<String> {
        let mut saved = None;
        let (kind, verb, arg) = match op {
            Op::VolumeBackup { .. } | Op::VolumeRestore { .. } => {
                return super::volume::execute(self, op).await;
            }
            Op::Start { id } => ("container", "start", id),
            Op::Stop { id } => ("container", "stop", id),
            Op::Restart { id } => ("container", "restart", id),
            Op::Pull { image } => ("image", "pull", image),
            Op::Update {
                id,
                image,
                local,
                remote,
            } => {
                self.check_tag(&image, &id).await?;
                saved = Some(backup::save(self, &id, local, remote).await?);
                self.check_tag(&image, &id).await?;
                ("image", "pull", image)
            }
            Op::Backup { id, local, remote } => {
                return backup::save(self, &id, local, remote).await;
            }
            Op::Restore { file, remote } => return backup::load(self, &file, remote).await,
            _ => bail!("No Docker action selected"),
        };
        self.run(
            &mut self.docker(&[kind, verb, &arg])?,
            &format!("Docker {verb} failed"),
        )
        .await?;
        Ok(if verb == "pull" {
            let result = "Image pulled. Running containers are unchanged.";
            if let Some(archive) = saved {
                format!("{archive}\n{result}")
            } else {
                result.into()
            }
        } else {
            format!("Docker {verb} finished. Refresh to see the current status.")
        })
    }
}

fn hex(id: &str) -> bool {
    id.len() == 64
        && id
            .bytes()
            .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
}

pub(super) fn valid_container(id: &str) -> Result<()> {
    ensure!(hex(id), "Select a container by its full ID");
    Ok(())
}

pub(super) fn valid_image(id: &str) -> bool {
    id.strip_prefix("sha256:").is_some_and(hex)
}

fn inventory(containers: &str, images: &str) -> Result<Vec<Row>> {
    let mut rows = Vec::new();
    let mut seen = std::collections::HashMap::<&str, usize>::new();
    for line in containers.lines() {
        let fields: Vec<_> = line.split('\t').collect();
        let [id, name, image, status] = fields.as_slice() else {
            bail!("Unexpected Docker container listing")
        };
        valid_container(id)?;
        ensure!(
            rows.len() < MAX_ROWS && line.len() <= 4096,
            "Docker inventory exceeds the display limit"
        );
        rows.push(Row {
            kind: "container".into(),
            id: id.to_string(),
            name: name.to_string(),
            image: image.to_string(),
            status: status.to_string(),
            ..Row::default()
        });
    }
    for line in images.lines() {
        let fields: Vec<_> = line.split('\t').collect();
        let [id, name, status] = fields.as_slice() else {
            bail!("Unexpected Docker image listing")
        };
        ensure!(
            valid_image(id) && line.len() <= 4096,
            "Unexpected Docker image identifier"
        );
        if let Some(&index) = seen.get(id) {
            let label = &mut rows[index].name;
            if label.len() < 512 {
                label.push_str(", ");
                label.push_str(name);
            }
            continue;
        }
        ensure!(
            rows.len() < MAX_ROWS,
            "Docker inventory exceeds the display limit"
        );
        seen.insert(id, rows.len());
        rows.push(Row {
            kind: "image".into(),
            id: id.to_string(),
            name: name.to_string(),
            image: id.to_string(),
            status: status.to_string(),
            ..Row::default()
        });
    }
    Ok(rows)
}

// Only a small allowlist of structured state crosses into the editable AI
// composer. Arbitrary daemon output, logs, names and environment stay local.
fn diagnosis(text: &str) -> Result<String> {
    let fields: Vec<_> = text.trim_end_matches(['\r', '\n']).split('\t').collect();
    let invalid = "Unexpected Docker state. No data was shared.";
    let [state, exit, restarts, oom, health] = fields.as_slice() else {
        bail!(invalid)
    };
    ensure!(
        matches!(
            *state,
            "created" | "restarting" | "running" | "removing" | "paused" | "exited" | "dead"
        ) && matches!(*health, "none" | "starting" | "healthy" | "unhealthy")
            && matches!(*oom, "true" | "false"),
        invalid
    );
    let exit = exit.parse::<i32>().context(invalid)?;
    let restarts = restarts.parse::<u64>().context(invalid)?;
    Ok(format!(
        "Explain this Docker container snapshot. State {state}, exit code {exit}, restarts {restarts}, out-of-memory kill {oom}, health {health}. Identify what is known, likely causes and safe checks. No logs or environment variables were supplied."
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use rs_termix_core::Endpoint;

    #[test]
    fn docker_ai_only_accepts_allowlisted_state_and_counts() {
        let text = diagnosis("exited\t137\t3\ttrue\tunhealthy\n").unwrap();
        assert_eq!(
            text,
            diagnosis("exited\t137\t3\ttrue\tunhealthy\r\n").unwrap()
        );
        assert!(text.contains("exit code 137") && text.contains("restarts 3"));
        for line in [
            "exited\t137\t3\ttrue\tsecret",
            "running\t0\tread a secret\tfalse\tnone",
            "running\t0\t1\ttrue\thealthy\nextra",
            "running\t0\t1\ttrue\thealthy\tHOME",
        ] {
            assert!(diagnosis(line).is_err());
        }
    }

    #[test]
    fn inventory_groups_duplicate_tags_and_rejects_command_names() {
        let id = "d".repeat(64);
        let images = format!("sha256:{id}\tdemo:stable\t3MB\nsha256:{id}\tdemo:v1\t3MB\n");
        let rows = inventory(&format!("{id}\tweb\tdemo:stable\tUp 3 hours\n"), &images).unwrap();
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[1].name, "demo:stable, demo:v1");
        assert!(inventory("--help\tweb\tdemo:stable\tUp", "").is_err());
        assert!(inventory("", "bad\tdemo:latest\t3MB").is_err());
    }

    #[test]
    fn ssh_is_noninteractive_and_cannot_inherit_a_remote_docker_context() {
        let target = Target {
            identity: None,
            host: Some(Endpoint {
                id: "fixture".into(),
                address: "127.0.0.1".into(),
                port: 2022,
                username: "demo".into(),
            }),
            dir: Default::default(),
        };
        let cmd = target.docker(&["image", "pull", "demo:stable"]).unwrap();
        let args = cmd
            .as_std()
            .get_args()
            .map(|s| s.to_str().unwrap())
            .collect::<Vec<_>>();
        for option in [
            "-T",
            "-oStrictHostKeyChecking=yes",
            "-oBatchMode=yes",
            "-oForwardAgent=no",
            "-oClearAllForwardings=yes",
        ] {
            assert!(args.contains(&option));
        }
        let script = args.last().unwrap();
        assert!(script.starts_with("unset DOCKER_HOST DOCKER_CONTEXT "));
        assert!(script.ends_with("docker --context default 'image' 'pull' 'demo:stable'"));
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn child_failures_are_captured_classified_and_redacted() {
        let target = Target {
            identity: None,
            host: None,
            dir: Default::default(),
        };
        let fail = |script: &str| {
            let mut command = clean_command("/bin/sh");
            command.args(["-c", script]);
            command
        };
        let error = target
            .run(
                &mut fail("echo 'Error: No such image: demo' >&2; exit 1"),
                "Docker pull failed",
            )
            .await
            .unwrap_err();
        assert_eq!(error.downcast_ref::<Failure>().unwrap().kind, Kind::NoImage);
        // Far more than a pipe buffer must neither block nor grow the message.
        let error = target
            .run(
                &mut fail(
                    "i=0; while [ $i -lt 5000 ]; do echo 'synthetic noise line' >&2; i=$((i+1)); done; echo 'password=hunter2' >&2; exit 1",
                ),
                "Docker pull failed",
            )
            .await
            .unwrap_err()
            .to_string();
        assert!(error.starts_with("Docker pull failed. Docker reported: "));
        assert!(error.contains("[redacted]") && !error.contains("hunter2"));
        assert!(error.len() < 320, "{error}");
    }
}
