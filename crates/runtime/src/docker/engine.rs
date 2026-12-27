//! No privileged helper. Every command names its engine explicitly.
use super::{
    Op, Reply, Row, Target, backup,
    failure::{self, Failure, Kind, Stderr},
    guard,
    jobs::{Stopped, cancelled},
    logline,
    resolve::{Env, Selected},
    select::DockerEngine,
    values::{Checked, ContainerId, ImageRef},
};
use crate::{
    ssh::{Exec, ExecOptions, Exit, SshError, StderrMode},
    terminal,
};
use anyhow::{Context, Result, bail, ensure};
use std::process::Stdio;
use tokio::{
    io::{AsyncRead, AsyncReadExt, AsyncWrite},
    process::{Child, Command},
    sync::watch,
    time::timeout,
};

const ENGINE: &str = "Docker is unavailable. Check the Docker CLI, engine and permissions.";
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

/// One output line of a job command.
const LINE: usize = 4096;

/// The local CLI with the environment that it may see.
pub(super) fn local_command(env: &Env, program: &std::path::Path, args: &[&str]) -> Invocation {
    let mut cmd = clean_command(program);
    if args.contains(&"compose") {
        cmd.env("COMPOSE_REMOVE_ORPHANS", "0");
    }
    cmd.envs(env.passed());
    // Credential helpers and CLI plugins usually live beside the CLI.
    if let Some(dir) = program.parent() {
        let mut dirs: Vec<_> = env
            .get("PATH")
            .map(|path| std::env::split_paths(path).collect())
            .unwrap_or_else(|| vec!["/usr/bin".into(), "/bin".into()]);
        if !dirs.iter().any(|known| known == dir) {
            dirs.insert(0, dir.to_owned());
            if let Ok(joined) = std::env::join_paths(dirs) {
                cmd.env("PATH", joined);
            }
        }
    }
    cmd.args(args);
    Invocation::Local(cmd)
}

type Input = Box<dyn AsyncWrite + Send + Unpin>;
type Output = Box<dyn AsyncRead + Send + Unpin>;

/// One command that has not started. Both pipes are off until asked for.
pub(super) enum Invocation {
    /// The local Docker CLI, or system OpenSSH.
    Local(Command),
    /// A command for the built-in engine's exec channel.
    Remote {
        script: String,
        stdin: bool,
        stdout: bool,
    },
}

impl Invocation {
    pub(super) fn stdin_piped(&mut self) {
        match self {
            Self::Local(command) => {
                command.stdin(Stdio::piped());
            }
            Self::Remote { stdin, .. } => *stdin = true,
        }
    }

    pub(super) fn stdout_piped(&mut self) {
        match self {
            Self::Local(command) => {
                command.stdout(Stdio::piped());
            }
            Self::Remote { stdout, .. } => *stdout = true,
        }
    }
}

/// A started command. Dropping it kills the process or closes the channel.
pub(super) struct Running {
    pub(super) stdin: Option<Input>,
    pub(super) stdout: Option<Output>,
    stderr: Option<Output>,
    process: Process,
}

enum Process {
    Child(Child),
    Exec(Exec),
}

/// Why a command could not start or finish.
pub(super) enum Broken {
    Io(std::io::Error),
    Ssh(SshError),
}

impl Running {
    /// Whether it succeeded, and its exit code.
    pub(super) async fn wait(&mut self) -> Result<(bool, Option<i32>), Broken> {
        match &mut self.process {
            Process::Child(child) => {
                let status = child.wait().await.map_err(Broken::Io)?;
                Ok((status.success(), status.code()))
            }
            Process::Exec(exec) => Ok(match exec.wait().await.map_err(Broken::Ssh)? {
                Exit::Code(0) => (true, Some(0)),
                // 255 means an SSH failure only for the OpenSSH client. Here it
                // is the remote command's own status.
                Exit::Code(255) => (false, Some(1)),
                Exit::Code(code) => (false, i32::try_from(code).ok()),
                Exit::Signal(_) | Exit::Unknown => (false, None),
            }),
        }
    }
}

fn boxed_input(stream: impl AsyncWrite + Send + Unpin + 'static) -> Input {
    Box::new(stream)
}

fn boxed_output(stream: impl AsyncRead + Send + Unpin + 'static) -> Output {
    Box::new(stream)
}

impl Target {
    pub(super) fn remote(&self) -> bool {
        self.host.is_some()
    }

    /// Run a fixed script, built from quoted or validated parts, on the server.
    pub(super) fn ssh(&self, script: &str) -> Result<Invocation> {
        let host = self.host.as_ref().context("Select a saved SSH host")?;
        if self.lease.is_some() {
            return Ok(Invocation::Remote {
                script: script.into(),
                stdin: false,
                stdout: false,
            });
        }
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
        Ok(Invocation::Local(cmd))
    }

    pub(super) fn selected(&self) -> Result<&Selected> {
        self.engine.as_ref().context("Select a Docker engine")
    }

    /// The engine CLI with its flags, for the script of a job.
    pub(super) fn command(&self) -> Result<guard::Command> {
        let engine = self.selected()?;
        guard::Command::engine(engine.program, &engine.info)
    }

    pub(super) fn remote_command(&self, args: &[&str]) -> Result<String> {
        ensure!(self.remote(), "Select a saved SSH host");
        let engine = self.selected()?;
        // POSIX login shells interpret the single remote argument. Quote even
        // fixed format strings and preserve the literal Docker template text.
        let mut script = String::from(engine.program);
        if args.first() == Some(&"compose") {
            script.insert_str(0, "export COMPOSE_REMOVE_ORPHANS=0; ");
        }
        for arg in engine
            .info
            .flags
            .iter()
            .map(String::as_str)
            .chain(args.iter().copied())
        {
            script.push(' ');
            script.push_str(&guard::quote(arg));
        }
        Ok(script)
    }

    pub(super) fn docker(&self, args: &[&str]) -> Result<Invocation> {
        if self.remote() {
            return self.ssh(&self.remote_command(args)?);
        }
        let engine = self.selected()?;
        let program = engine.path.as_deref().context("Select a Docker engine")?;
        let mut all: Vec<&str> = engine.info.flags.iter().map(String::as_str).collect();
        all.extend_from_slice(args);
        Ok(local_command(&self.env, program, &all))
    }

    fn unavailable(&self) -> &'static str {
        if self.remote() { REMOTE } else { ENGINE }
    }

    pub(super) fn failure(&self, kind: Kind, action: Option<&str>, stderr: &str) -> Failure {
        Failure::new(kind, self.remote(), action, self.unavailable(), stderr)
    }

    /// `action` is None for a plain read, which has no step to name.
    pub(super) fn broken(&self, broken: Broken, action: Option<&str>) -> anyhow::Error {
        match broken {
            Broken::Io(error) => {
                let context = action.unwrap_or_else(|| self.unavailable());
                anyhow::Error::new(error).context(context.to_owned())
            }
            Broken::Ssh(error) => Failure::from_ssh(error, action).into(),
        }
    }

    /// Starts a command. Its stderr is always a pipe.
    async fn start(&self, invocation: &mut Invocation) -> Result<Running, Broken> {
        match invocation {
            Invocation::Local(command) => {
                let mut child = command.stderr(Stdio::piped()).spawn().map_err(Broken::Io)?;
                Ok(Running {
                    stdin: child.stdin.take().map(boxed_input),
                    stdout: child.stdout.take().map(boxed_output),
                    stderr: child.stderr.take().map(boxed_output),
                    process: Process::Child(child),
                })
            }
            Invocation::Remote {
                script,
                stdin,
                stdout,
            } => {
                let lease = self.lease.as_ref();
                let lease = lease.ok_or(Broken::Ssh(SshError::Internal))?;
                let options = ExecOptions {
                    stdin: *stdin,
                    stderr: StderrMode::Pipe,
                };
                let mut exec = lease.exec(script, options).await.map_err(Broken::Ssh)?;
                // Output nobody asked for is dropped here, so it is discarded.
                let output = exec.stdout.take().filter(|_| *stdout);
                Ok(Running {
                    stdin: exec.stdin.take(),
                    stdout: output,
                    stderr: exec.stderr.take(),
                    process: Process::Exec(exec),
                })
            }
        }
    }

    /// Spawns with stderr captured, so a failure can be explained.
    pub(super) async fn spawn(
        &self,
        invocation: &mut Invocation,
        action: &str,
    ) -> Result<(Running, Stderr)> {
        let mut running = self.start(invocation).await.map_err(|broken| {
            let failure = match broken {
                Broken::Ssh(error) => Failure::from_ssh(error, Some(action)),
                Broken::Io(error) => {
                    let kind = match error.kind() {
                        std::io::ErrorKind::NotFound if self.remote() => Kind::SshConnection,
                        std::io::ErrorKind::NotFound => Kind::NotInstalled,
                        _ => Kind::Other,
                    };
                    self.failure(kind, Some(action), "")
                }
            };
            anyhow::Error::new(failure)
        })?;
        let errors = Stderr::drain(running.stderr.take());
        Ok((running, errors))
    }

    /// Waits for the command and turns an unsuccessful exit into a typed
    /// failure.
    pub(super) async fn finish(
        &self,
        mut running: Running,
        errors: Stderr,
        action: &str,
    ) -> Result<()> {
        // The command may be waiting for the end of its input.
        running.stdin = None;
        running.stdout = None;
        let (success, code) = running
            .wait()
            .await
            .map_err(|broken| self.broken(broken, Some(action)))?;
        if success {
            return Ok(());
        }
        let text = errors.text().await;
        let kind = failure::classify(self.remote(), code, &text);
        Err(self
            .explain(self.failure(kind, Some(action), &text))
            .await
            .into())
    }

    pub(super) async fn run(&self, invocation: &mut Invocation, action: &str) -> Result<()> {
        let (running, errors) = self.spawn(invocation, action).await?;
        self.finish(running, errors, action).await
    }

    /// When the account's own engine is unreachable, say which others there
    /// are.
    async fn explain(&self, mut failure: Failure) -> Failure {
        let auto = self
            .engine
            .as_ref()
            .is_some_and(|e| e.choice == DockerEngine::Auto);
        if auto && matches!(failure.kind, Kind::DaemonDown | Kind::PermissionDenied) {
            failure.offer(self.found().await);
        }
        failure
    }

    /// Run a job command that a cancel stops, on the server too. A server
    /// command runs under the job guard of [`guard`]: the channel's input stays
    /// open until it ends, and closing it stops the step. A local one is stopped
    /// by ending the CLI.
    pub(super) async fn run_cancellable(
        &self,
        mut invocation: Invocation,
        action: &str,
        cancel: &watch::Receiver<bool>,
        on_line: &mut (dyn FnMut(&str) + Send),
    ) -> Result<()> {
        if *cancel.borrow() {
            return Err(Stopped::Cancelled.into());
        }
        if self.remote() {
            invocation.stdin_piped();
        }
        invocation.stdout_piped();
        let _guarded = self.job.guarded();
        let (mut running, errors) = self.spawn(&mut invocation, action).await?;
        let input = running.stdin.take();
        let output = running.stdout.take();
        let work = async {
            if let Some(output) = output {
                lines(output, on_line).await;
            }
            running.wait().await
        };
        tokio::pin!(work);
        let (success, code) = tokio::select! {
            biased;
            ended = &mut work => ended.map_err(|broken| self.lost(broken, action))?,
            () = cancelled(cancel.clone()) => {
                // Dropping a local command kills it.
                if !self.remote() {
                    return Err(Stopped::Cancelled.into());
                }
                drop(input);
                return match timeout(self.job.grace, work).await {
                    Ok(Ok(_)) => Err(Stopped::Cancelled.into()),
                    _ => Err(Stopped::Unconfirmed.into()),
                };
            }
        };
        drop(input);
        if success {
            return Ok(());
        }
        let text = errors.text().await;
        let kind = failure::classify(self.remote(), code, &text);
        Err(self
            .explain(self.failure(kind, Some(action), &text))
            .await
            .into())
    }

    /// A lost connection also closes the input, which ends the job there.
    fn lost(&self, broken: Broken, action: &str) -> anyhow::Error {
        let closed = matches!(broken, Broken::Ssh(SshError::Closed));
        let error = self.broken(broken, Some(action));
        match error.downcast::<Failure>() {
            Ok(mut failure) if closed => {
                failure.append("The server stops this job.");
                failure.into()
            }
            Ok(failure) => failure.into(),
            Err(error) => error,
        }
    }

    /// One command of a job: `command` under the guard on a server, `local` on
    /// this device.
    pub(super) async fn step_command(
        &self,
        command: &guard::Command,
        local: &[&str],
        action: &str,
    ) -> Result<()> {
        let invocation = if self.remote() {
            self.ssh(&guard::Body::simple(command).remote())?
        } else {
            self.docker(local)?
        };
        let report = self.job.report.clone();
        self.run_cancellable(invocation, action, &self.job.cancel, &mut |line| {
            report.line(&logline::clean(line).0);
        })
        .await
    }

    /// `VERB NOUN value` as a job.
    pub(super) async fn step<T: Checked>(
        &self,
        noun: &'static str,
        verb: &'static str,
        value: &T,
        text: &str,
        action: &str,
    ) -> Result<()> {
        let command = self.command()?.args(&[noun, verb]).arg(value);
        self.step_command(&command, &[noun, verb, text], action)
            .await
    }

    /// `fixed` words and checked values as one command of a job.
    pub(super) async fn act(
        &self,
        fixed: &[&'static str],
        values: &[&dyn Checked],
        action: &str,
    ) -> Result<()> {
        let mut command = self.command()?.args(fixed);
        let mut local: Vec<&str> = fixed.to_vec();
        for &value in values {
            command = command.arg(value);
            local.push(value.text());
        }
        self.step_command(&command, &local, action).await
    }

    pub(super) async fn pull(&self, image: &str, action: &str) -> Result<()> {
        let value = ImageRef::parse(image)?;
        self.step("image", "pull", &value, image, action).await
    }

    pub(super) async fn read(&self, args: &[&str], logs: bool) -> Result<String> {
        let limit = if logs { LOG_LIMIT } else { INVENTORY_LIMIT };
        self.read_up_to(args, logs, limit).await
    }

    /// A listing or a detail that must be complete: more than `limit` fails.
    pub(super) async fn read_whole(&self, args: &[&str], limit: u64) -> Result<String> {
        self.read_up_to(args, false, limit).await
    }

    async fn read_up_to(&self, args: &[&str], logs: bool, limit: u64) -> Result<String> {
        const FAILED: &str = "Cannot read Docker output";
        let mut command = self.docker(args)?;
        command.stdout_piped();
        let (mut running, errors) = if logs {
            // Log output arrives on both streams and is collected below.
            let running = self.start(&mut command).await;
            let running = running.map_err(|broken| self.broken(broken, None))?;
            (running, None)
        } else {
            let (running, errors) = self.spawn(&mut command, FAILED).await?;
            (running, Some(errors))
        };
        let stdout = running.stdout.take().context(FAILED)?;
        let stderr = running.stderr.take();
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
            // Dropping a remote command closes its channel.
            if let Process::Child(child) = &mut running.process {
                let _ = child.kill().await;
            }
        } else {
            let (success, code) = running
                .wait()
                .await
                .map_err(|broken| self.broken(broken, None))?;
            if !success {
                let text = match errors {
                    Some(errors) => errors.text().await,
                    None => failure::tail(&err, false),
                };
                let classify = if logs {
                    failure::classify_logs
                } else {
                    failure::classify
                };
                let kind = classify(self.remote(), code, &text);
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

    /// The current row of one container.
    pub(super) async fn container(&self, id: &ContainerId) -> Option<super::listing::ContainerRow> {
        let filter = format!("id={}", id.as_str());
        let args = [
            "container",
            "ls",
            "--all",
            "--no-trunc",
            "--filter",
            &filter,
            "--format",
            super::listing::CONTAINERS,
        ];
        let text = self.read(&args, false).await.ok()?;
        super::listing::containers(&text)
            .rows
            .into_iter()
            .find(|row| row.id == *id)
    }

    pub(super) async fn query(&self, op: &Op) -> Result<Reply> {
        let mut response = Reply::default();
        match op {
            Op::Compose => {
                response.rows = super::compose::list(self).await?;
                response.detail = "Compose services · Review only definitions you trust. Updates can interrupt the selected service.".into();
            }
            Op::Containers => return super::containers::list(self).await,
            Op::Images => return super::images::list(self).await,
            Op::Networks => return super::networks::list(self).await,
            Op::Inspect { id, reveal } => {
                let found = super::containers::inspect(self, id, *reveal).await?;
                response.inspect = Some(Box::new(found));
            }
            Op::Reclaimable => response.groups = super::prune::report(self).await?,
            Op::Volumes => {
                response.rows = super::volume::list(self).await?;
                // The older rows are enough if the details cannot be read.
                if let Ok(found) = super::volume::details(self).await {
                    let found = found.shown();
                    (response.total, response.skipped) = (found.total, found.skipped);
                    response.volumes = found.rows;
                }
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
                let engine = &self.selected()?.info.label;
                response.detail = format!("{engine} · {}", counts(&response.rows));
            }
            Op::Backups => {
                (response.rows, response.backups) = backup::list(self).await?;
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
            Op::Rename { id, name } => return super::containers::rename(self, &id, &name).await,
            Op::Networkcreate {
                name,
                driver,
                subnet,
                internal,
            } => {
                let subnet = subnet.as_deref();
                return super::networks::create(self, &name, &driver, subnet, internal).await;
            }
            Op::VolumeBackup { .. } | Op::VolumeRestore { .. } => {
                return super::volume::execute(self, op).await;
            }
            Op::Start { id } => ("container", "start", id),
            Op::Stop { id } => ("container", "stop", id),
            Op::Restart { id } => ("container", "restart", id),
            Op::Pause { id } => ("container", "pause", id),
            Op::Unpause { id } => ("container", "unpause", id),
            Op::Kill { id } => ("container", "kill", id),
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
            Op::Backupdelete { file, remote } => {
                return backup::delete(self, &file, remote).await;
            }
            Op::Stack { verb, project, .. } => {
                return super::project::verb(self, verb, &project).await;
            }
            _ => bail!("No Docker action selected"),
        };
        let action = format!("Docker {verb} failed");
        if verb == "pull" {
            self.pull(&arg, &action).await?;
        } else {
            let id = ContainerId::parse(&arg)?;
            self.step(kind, verb, &id, &arg, &action).await?;
        }
        Ok(if verb == "pull" {
            let result = "Image pulled. Running containers keep their current image.";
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

/// Every line of a command's output, each cut at [`LINE`] bytes.
async fn lines(mut output: Output, on_line: &mut (dyn FnMut(&str) + Send)) {
    let mut chunk = [0u8; 4096];
    let mut line = Vec::new();
    while let Ok(read @ 1..) = output.read(&mut chunk).await {
        for &byte in &chunk[..read] {
            if byte == b'\n' || byte == b'\r' {
                if !line.is_empty() {
                    on_line(&String::from_utf8_lossy(&line));
                    line.clear();
                }
            } else if line.len() < LINE {
                line.push(byte);
            }
        }
    }
    if !line.is_empty() {
        on_line(&String::from_utf8_lossy(&line));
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

/// The two kinds in an inventory, which the pages list separately.
fn counts(rows: &[Row]) -> String {
    let containers = rows.iter().filter(|r| r.kind == "container").count();
    let images = rows.len() - containers;
    let count = |n: usize, what: &str| format!("{n} {what}{}", if n == 1 { "" } else { "s" });
    format!(
        "{} · {}",
        count(containers, "container"),
        count(images, "image")
    )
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
    fn the_status_counts_containers_and_images_apart() {
        let id = "a".repeat(64);
        let image = format!("sha256:{}", "b".repeat(64));
        let rows = inventory(
            &format!("{id}\tweb\talpine\tUp"),
            &format!("{image}\talpine:latest\t8MB"),
        )
        .unwrap();
        assert_eq!(counts(&rows), "1 container · 1 image");
        assert_eq!(counts(&[]), "0 containers · 0 images");
    }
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
    fn ssh_is_noninteractive_and_names_the_engine() {
        let target = Target::test(Some(Endpoint {
            id: "fixture".into(),
            address: "127.0.0.1".into(),
            port: 2022,
            username: "demo".into(),
        }));
        let command = target.docker(&["image", "pull", "demo:stable"]).unwrap();
        let Invocation::Local(cmd) = command else {
            panic!("system OpenSSH is a local process");
        };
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
        assert_eq!(
            script,
            &"docker '--context' 'default' 'image' 'pull' 'demo:stable'"
        );
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn child_failures_are_captured_classified_and_redacted() {
        let target = Target::test(None);
        let fail = |script: &str| {
            let mut command = clean_command("/bin/sh");
            command.args(["-c", script]);
            Invocation::Local(command)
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
