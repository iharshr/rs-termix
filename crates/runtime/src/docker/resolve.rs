//! Asks a target which engine it uses (the kit in [`super::select`] holds the
//! rules), and which other engines it has.
use super::{
    Target, discovery,
    failure::{self, Failure, Kind},
    listing::LISTING_LIMIT,
    select::{self, DockerEngine, EngineInfo, Flavor, Origin, Resolved},
    values::{ContextName, EngineEndpoint},
};
use anyhow::{Context, Result};
use serde::Serialize;
use std::{collections::HashMap, ffi::OsString, path::PathBuf, time::Duration};
use tokio::{io::AsyncReadExt, time::timeout};

/// Variables that the local CLI receives. Provider keys, alternate engines and
/// the SSH agent of this process are never passed on.
const PASSED: [&str; 24] = [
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
    "XDG_CONFIG_HOME",
    "DBUS_SESSION_BUS_ADDRESS",
    "DOCKER_CONFIG",
    "DOCKER_CERT_PATH",
    "DOCKER_TLS_VERIFY",
    "DOCKER_TLS",
    "CONTAINER_HOST",
    "CONTAINERS_CONF",
    "ProgramData",
    "ProgramFiles",
    "ProgramW6432",
    "PATHEXT",
    "ComSpec",
];
/// Read to choose the engine, never passed on.
const READ: [&str; 3] = ["DOCKER_HOST", "DOCKER_CONTEXT", "CONTAINER_CONNECTION"];
const WAIT: Duration = Duration::from_secs(30);
const FAILED: &str = "Cannot reach the Docker engine";

/// The environment of this device, as far as Docker is concerned.
#[derive(Clone, Default)]
pub(super) struct Env {
    vars: HashMap<&'static str, OsString>,
    /// Also search the usual install folders, not only `PATH`.
    well_known: bool,
}

impl Env {
    pub(super) fn process() -> Self {
        Self {
            vars: PASSED
                .into_iter()
                .chain(READ)
                .filter_map(|key| Some((key, std::env::var_os(key)?)))
                .collect(),
            well_known: true,
        }
    }

    /// Only what a test names, so no real engine CLI can be found.
    #[cfg(all(test, unix))]
    pub(super) fn only(vars: &[(&'static str, &str)]) -> Self {
        Self {
            vars: vars.iter().map(|(k, v)| (*k, (*v).into())).collect(),
            well_known: false,
        }
    }

    pub(super) fn get(&self, key: &str) -> Option<&OsString> {
        self.vars.get(key)
    }

    fn text(&self, key: &str) -> Option<&str> {
        self.get(key)?.to_str()
    }

    pub(super) fn passed(&self) -> impl Iterator<Item = (&'static str, &OsString)> {
        PASSED
            .into_iter()
            .filter_map(|key| Some((key, self.vars.get(key)?)))
    }

    pub(super) fn path(&self, key: &str) -> Option<PathBuf> {
        self.get(key).map(PathBuf::from)
    }

    fn find(&self, name: &str) -> Option<PathBuf> {
        let home = if cfg!(windows) { "USERPROFILE" } else { "HOME" };
        let (home, program_files) = if self.well_known {
            (self.path(home), self.path("ProgramFiles"))
        } else {
            (None, None)
        };
        discovery::find(
            name,
            self.get("PATH").map(OsString::as_os_str),
            home.as_deref(),
            program_files.as_deref(),
            cfg!(windows),
            self.well_known,
            discovery::executable,
        )
    }
}

/// The engine that commands on a target are run against.
#[derive(Clone, Debug)]
pub(super) struct Selected {
    pub(super) info: EngineInfo,
    /// `docker` or `podman`.
    pub(super) program: &'static str,
    /// Of the local CLI. None on a server.
    pub(super) path: Option<PathBuf>,
    /// `tcp://` without TLS.
    pub(super) unencrypted: bool,
    /// What was asked for.
    pub(super) choice: DockerEngine,
}

/// An engine that can be chosen.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub(crate) struct Found {
    pub(super) choice: DockerEngine,
    pub(super) label: String,
}

impl Target {
    /// Resolve `choice` to an explicit engine. Sets [`Target::engine`].
    pub(super) async fn resolve(&mut self, choice: &DockerEngine) -> Result<()> {
        let selected = timeout(WAIT, async {
            if self.remote() {
                self.resolve_remote(choice).await
            } else {
                self.resolve_local(choice).await
            }
        })
        .await
        .map_err(|_| self.failure(Kind::Timeout, None, ""))?;
        match selected {
            Ok(selected) => {
                self.engine = Some(selected);
                Ok(())
            }
            Err(error) => Err(self.offer(choice, error).await),
        }
    }

    /// When the account's own engine is down, say which others there are.
    async fn offer(&self, choice: &DockerEngine, error: anyhow::Error) -> anyhow::Error {
        match error.downcast::<Failure>() {
            Ok(mut failure) => {
                if *choice == DockerEngine::Auto
                    && matches!(failure.kind, Kind::DaemonDown | Kind::PermissionDenied)
                {
                    failure.offer(self.found().await);
                }
                failure.into()
            }
            Err(error) => error,
        }
    }

    /// The output of a command of the engine CLI that has no engine flag yet.
    async fn ask(&self, mut invocation: super::engine::Invocation) -> Result<String> {
        invocation.stdout_piped();
        let (mut running, errors) = self.spawn(&mut invocation, FAILED).await?;
        let mut out = Vec::new();
        if let Some(stdout) = running.stdout.take() {
            stdout
                .take(LISTING_LIMIT)
                .read_to_end(&mut out)
                .await
                .context(FAILED)?;
        }
        let (success, code) = running
            .wait()
            .await
            .map_err(|broken| self.broken(broken, None))?;
        if success {
            return Ok(String::from_utf8_lossy(&out).into_owned());
        }
        if self.remote()
            && let Some(refused) = select::refusal(code)
        {
            return Err(super::Refused::engine(refused).into());
        }
        let text = errors.text().await;
        let kind = failure::classify(self.remote(), code, &text);
        Err(self.failure(kind, Some(FAILED), &text).into())
    }

    fn local(&self, program: &std::path::Path, args: &[&str]) -> super::engine::Invocation {
        super::engine::local_command(&self.env, program, args)
    }

    async fn resolve_local(&self, choice: &DockerEngine) -> Result<Selected> {
        let env = &self.env;
        let docker_host = env.text("DOCKER_HOST");
        // Refuses `ssh://` before any command runs.
        let origin = choice
            .origin(docker_host, env.text("DOCKER_CONTEXT"))
            .map_err(super::Refused::from_engine)?;
        let program = env
            .find("docker")
            .or_else(|| env.find("podman"))
            .ok_or_else(|| self.failure(Kind::NotInstalled, None, ""))?;
        let version = self.ask(self.local(&program, &["--version"])).await?;
        if version.starts_with("podman") {
            return self.resolve_podman(choice, program).await;
        }
        let engine = match origin {
            Origin::Address(endpoint) => Resolved::address(
                endpoint,
                env.text("DOCKER_TLS_VERIFY"),
                env.text("DOCKER_TLS"),
            ),
            Origin::Context(name) => {
                let mut args = vec!["context", "inspect", "--format", select::CONTEXT];
                args.extend(name.as_ref().map(ContextName::as_str));
                let text = self.ask(self.local(&program, &args)).await?;
                select::context(&text, docker_host).map_err(super::Refused::from_engine)?
            }
        };
        let flag = match &engine.context {
            Some(name) => ["--context", name.as_str()],
            None => ["--host", engine.endpoint.as_str()],
        };
        let text = self
            .ask(self.local(
                &program,
                &[flag[0], flag[1], "version", "--format", select::VERSION],
            ))
            .await?;
        let info = EngineInfo::docker(&engine, &text)?;
        Ok(Selected {
            unencrypted: info.unencrypted(engine.tls),
            info,
            program: "docker",
            path: Some(program),
            choice: choice.clone(),
        })
    }

    async fn resolve_podman(&self, choice: &DockerEngine, program: PathBuf) -> Result<Selected> {
        if *choice != DockerEngine::Auto {
            return Err(super::Refused::engine("Podman uses its own configuration.").into());
        }
        let env = &self.env;
        let host = env.text("CONTAINER_HOST");
        let address = select::podman_host(host, env.text("CONTAINER_CONNECTION"))
            .map_err(super::Refused::from_engine)?;
        if address.is_none() {
            let help = self.ask(self.local(&program, &["--help"])).await?;
            if !select::podman_local(&help) {
                let args = [
                    "system",
                    "connection",
                    "list",
                    "--format",
                    select::PODMAN_CONNECTION,
                ];
                let list = self.ask(self.local(&program, &args)).await?;
                return Err(super::Refused::engine(select::podman_refusal(&list)).into());
            }
        }
        let args = ["info", "--format", select::PODMAN];
        let text = self.ask(self.local(&program, &args)).await?;
        let info = EngineInfo::podman(&text, host)?;
        Ok(Selected {
            unencrypted: info.unencrypted(false),
            info,
            program: "podman",
            path: Some(program),
            choice: choice.clone(),
        })
    }

    async fn resolve_remote(&self, choice: &DockerEngine) -> Result<Selected> {
        let script = select::first_paint(choice).map_err(super::Refused::from_engine)?;
        let text = self.ask(self.ssh(&script)?).await?;
        let paint = select::parse_first_paint(&text)?;
        Ok(Selected {
            info: paint.info,
            program: paint.program,
            path: None,
            unencrypted: paint.unencrypted,
            choice: choice.clone(),
        })
    }

    /// The contexts and sockets that can be chosen. Empty when they cannot be
    /// listed.
    pub(super) async fn found(&self) -> Vec<Found> {
        timeout(Duration::from_secs(8), self.list_engines())
            .await
            .unwrap_or_default()
    }

    async fn list_engines(&self) -> Vec<Found> {
        const NAMES: [&str; 4] = ["context", "ls", "--format", "{{json .Name}}"];
        let (listing, mut sockets) = if self.remote() {
            let script = format!(
                "docker context ls --format '{{{{json .Name}}}}' 2>/dev/null; {}",
                discovery::REMOTE_SOCKETS
            );
            let Ok(invocation) = self.ssh(&script) else {
                return Vec::new();
            };
            (self.ask(invocation).await.unwrap_or_default(), Vec::new())
        } else {
            let listing = match self.env.find("docker") {
                Some(program) => self
                    .ask(self.local(&program, &NAMES))
                    .await
                    .unwrap_or_default(),
                None => String::new(),
            };
            let sockets = discovery::local_sockets(
                self.env.path("HOME").as_deref(),
                self.env.path("XDG_RUNTIME_DIR").as_deref(),
            );
            (listing, sockets)
        };
        let mut found: Vec<Found> = Vec::new();
        for line in listing.lines().take(64) {
            if let Some((path, label)) = discovery::remote_socket(line) {
                sockets.push((path, label));
            } else if let Ok(name) = serde_json::from_str::<String>(line.trim())
                && ContextName::parse(&name).is_ok()
            {
                found.push(Found {
                    label: format!("Docker context {name}"),
                    choice: DockerEngine::Context { name },
                });
            }
        }
        for (path, label) in sockets {
            if EngineEndpoint::parse(&format!("unix://{path}")).is_ok() {
                found.push(Found {
                    choice: DockerEngine::Socket { path },
                    label: label.into(),
                });
            }
        }
        found
    }

    /// Whether the engine can run `compose` and `buildx`.
    pub(super) async fn capabilities(&mut self) {
        let has = async |target: &Target, plugin| {
            timeout(
                Duration::from_secs(8),
                target.read(&[plugin, "version"], false),
            )
            .await
            .is_ok_and(|reply| reply.is_ok())
        };
        let compose = has(self, "compose").await;
        let docker = self
            .engine
            .as_ref()
            .is_some_and(|e| e.info.flavor == Flavor::Docker);
        let buildx = docker && has(self, "buildx").await;
        if let Some(engine) = &mut self.engine {
            engine.info.compose = Some(compose);
            engine.info.buildx = Some(buildx);
        }
    }
}
