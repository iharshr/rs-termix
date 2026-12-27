//! What is done to a whole Compose project. Stop, start, restart and down need
//! only its name; pull and up need its files. A project stays known after down,
//! in the device's own list.
use super::{
    RemoveKind, Reply, Target, backup, containers,
    failure::{Failure, Kind},
    guard,
    jobs::{Ended, Stopped},
    listing::{self, ComposeContainer},
    networks,
    prune::Cleanup,
    ssh_error,
    stack::{self, Definition, StackRow},
    values::{Checked, ComposeDir, ComposeFile, ContainerId, NetworkId, ProjectName, ServiceName},
    volume,
};
use anyhow::{Context, Result, bail, ensure};
use rs_termix_core::{ComposeProject, Store};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{collections::BTreeSet, time::Duration};
use tokio::{io::AsyncReadExt, time::timeout};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum StackVerb {
    Start,
    Stop,
    Restart,
    Pull,
    Up,
    Down,
}

impl StackVerb {
    pub(super) fn word(self) -> &'static str {
        match self {
            Self::Start => "start",
            Self::Stop => "stop",
            Self::Restart => "restart",
            Self::Pull => "pull",
            Self::Up => "up",
            Self::Down => "down",
        }
    }
}

pub(super) const CHANGED: &str = "The project changed. Review it again.";
const UNKNOWN_FILES: &str =
    "The Compose files of this project are not known. Use Open Compose file first.";
/// The look before a Down.
const LOOK: Duration = Duration::from_secs(60);
const UNREADABLE: &str =
    "Cannot resolve the Compose definition. Check the files, their .env and Docker Compose.";
const FILE_LIMIT: u64 = 1024 * 1024;
const MAX_FILES: usize = 32;

/// A project with everything that `pull` and `up` pass to Compose.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub(super) struct Files {
    pub(super) project: ProjectName,
    pub(super) directory: ComposeDir,
    pub(super) files: Vec<ComposeFile>,
}

impl Files {
    fn words(&self) -> Vec<&str> {
        let mut words = vec![
            "compose",
            "-p",
            self.project.as_str(),
            "--project-directory",
            self.directory.as_str(),
        ];
        for file in &self.files {
            words.extend(["-f", file.as_str()]);
        }
        words
    }
}

/// The containers with Compose labels, of one project or of all.
async fn members(target: &Target, project: Option<&ProjectName>) -> Result<Vec<ComposeContainer>> {
    let label = match project {
        Some(name) => format!("label=com.docker.compose.project={}", name.as_str()),
        None => "label=com.docker.compose.project".into(),
    };
    let args = [
        "container",
        "ls",
        "--all",
        "--no-trunc",
        "--filter",
        &label,
        "--format",
        listing::COMPOSE,
    ];
    let text = target.read_whole(&args, listing::LISTING_LIMIT).await?;
    let mut rows = listing::compose(&text).rows;
    if let Some(name) = project {
        rows.retain(|row| row.project == *name);
    }
    Ok(rows)
}

/// A POSIX script on the server, whatever the login shell is.
async fn script(target: &Target, text: &str, limit: u64) -> Result<String> {
    let wrapped = format!("exec /bin/sh -c {}", guard::quote(text));
    let output = backup::remote_output(target, &wrapped, limit).await?;
    Ok(String::from_utf8_lossy(&output).into_owned())
}

/// Which of the files are there.
async fn present(target: &Target, files: &[ComposeFile]) -> Result<Vec<bool>> {
    if !target.remote() {
        let mut found = Vec::new();
        for file in files {
            let data = tokio::fs::metadata(file.as_str()).await;
            found.push(data.is_ok_and(|m| m.is_file()));
        }
        return Ok(found);
    }
    let mut found = Vec::new();
    for chunk in files.chunks(64) {
        let names: Vec<_> = chunk.iter().map(|f| guard::quote(f.as_str())).collect();
        let text = format!(
            "for f in {}; do if test -f \"$f\"; then echo y; else echo n; fi; done",
            names.join(" ")
        );
        let output = script(target, &text, 4096).await?;
        found.extend(output.lines().take(chunk.len()).map(|line| line == "y"));
    }
    ensure!(found.len() == files.len(), "Cannot check the Compose files");
    Ok(found)
}

/// SHA-256 of each file. Fails if one is missing or too large.
async fn hashes(target: &Target, files: &[ComposeFile]) -> Result<Vec<String>> {
    let missing = |file: &ComposeFile| {
        format!(
            "The Compose file {} is missing or cannot be read.",
            file.as_str()
        )
    };
    let mut sums = Vec::new();
    for file in files {
        if target.remote() {
            let path = guard::quote(file.as_str());
            let text = format!("test -f {path} && sha256sum < {path}");
            let output = match script(target, &text, 128).await {
                Ok(output) => output,
                Err(error) if ssh_error(&error).is_some() => return Err(error),
                Err(_) => bail!(missing(file)),
            };
            let sum = output.split_whitespace().next().unwrap_or_default();
            super::engine::valid_container(sum)
                .ok()
                .context(missing(file))?;
            sums.push(sum.to_owned());
        } else {
            let opened = tokio::fs::File::open(file.as_str()).await;
            let opened = opened.ok().context(missing(file))?;
            ensure!(
                opened.metadata().await.is_ok_and(|m| m.is_file()),
                missing(file)
            );
            let mut bytes = Vec::new();
            let read = opened.take(FILE_LIMIT + 1).read_to_end(&mut bytes).await;
            read.ok().context(missing(file))?;
            ensure!(
                bytes.len() as u64 <= FILE_LIMIT,
                "A Compose file is larger than 1 MiB."
            );
            sums.push(format!("{:x}", Sha256::digest(&bytes)));
        }
    }
    Ok(sums)
}

fn parent(file: &ComposeFile) -> Option<ComposeDir> {
    let text = file.as_str();
    let at = text.rfind(['/', '\\'])?;
    ComposeDir::parse(&text[..at.max(1)]).ok()
}

/// What the device remembers, checked again. Unreadable parts leave the files
/// unknown.
fn remembered(entry: &ComposeProject) -> (Option<ComposeDir>, Vec<ComposeFile>) {
    let files: Option<Vec<_>> = entry
        .files
        .iter()
        .map(|file| ComposeFile::parse(file).ok())
        .collect();
    (
        ComposeDir::parse(&entry.directory).ok(),
        files.unwrap_or_default(),
    )
}

async fn stored(target: &Target, store: &Store) -> Result<Vec<ComposeProject>> {
    let endpoint = &target.selected()?.info.endpoint;
    store
        .compose_projects(target.host.as_ref(), endpoint)
        .await
        .context("Cannot read the saved Compose projects")
}

/// Every project: those with containers, then those only remembered.
async fn projects(target: &Target, store: &Store) -> Result<Vec<StackRow>> {
    let containers = members(target, None).await?;
    let mut rows = stack::group(&containers, |_| true);
    for entry in stored(target, store).await? {
        let Ok(name) = ProjectName::parse(&entry.project) else {
            continue;
        };
        let (directory, files) = remembered(&entry);
        match rows.iter_mut().find(|row| row.project == name) {
            Some(row) => {
                row.saved = true;
                if row.files.is_empty() {
                    (row.directory, row.files) = (directory, files);
                }
            }
            None => rows.push(StackRow {
                project: name,
                directory,
                files,
                running: 0,
                total: 0,
                services: Vec::new(),
                saved: true,
                up: false,
            }),
        }
    }
    Ok(rows)
}

/// The projects for the page, with what each can do.
pub(super) async fn list(target: &Target, store: &Store) -> Result<Vec<StackRow>> {
    let mut rows = projects(target, store).await?;
    let mut files: Vec<ComposeFile> = Vec::new();
    for row in &rows {
        files.extend(row.files.iter().cloned());
        for service in &row.services {
            files.extend(service.file.iter().cloned());
        }
    }
    files.sort();
    files.dedup();
    let found = present(target, &files).await?;
    let there: BTreeSet<_> = files
        .into_iter()
        .zip(found)
        .filter_map(|(file, found)| found.then_some(file))
        .collect();
    // Grouped again, so that a missing file is each service's reason.
    let containers = members(target, None).await?;
    let grouped = stack::group(&containers, |file| there.contains(file));
    for row in &mut rows {
        if let Some(known) = grouped.iter().find(|g| g.project == row.project) {
            row.services.clone_from(&known.services);
        }
        row.up = !row.files.is_empty() && row.files.iter().all(|file| there.contains(file));
    }
    Ok(rows)
}

/// The files of one project: what its containers agree on, else what was
/// remembered.
async fn files(target: &Target, store: &Store, project: &ProjectName) -> Result<Files> {
    let rows = projects(target, store).await?;
    let row = rows.into_iter().find(|row| row.project == *project);
    let row = row.context("No such Compose project on this engine. Refresh the list.")?;
    ensure!(
        !row.files.is_empty() && row.files.len() <= MAX_FILES,
        UNKNOWN_FILES
    );
    let directory = row.directory.or_else(|| parent(&row.files[0]));
    Ok(Files {
        project: row.project,
        directory: directory.context(UNKNOWN_FILES)?,
        files: row.files,
    })
}

pub(super) async fn pull_files(target: &Target, store: &Store, project: &str) -> Result<Files> {
    let files = files(target, store, &ProjectName::parse(project)?).await?;
    hashes(target, &files.files).await?;
    // The pull reads the same files, and its errors are shown. A definition or
    // `.env` that does not parse ends here, with none of Compose's words.
    let check = resolved(target, files.words(), &["config", "--quiet"]);
    timeout(Duration::from_secs(45), check)
        .await
        .context("Reading the Compose file timed out")??;
    Ok(files)
}

/// Save it, so that the project is still there after its containers are gone.
pub(super) async fn remember(
    store: &Store,
    host: Option<&rs_termix_core::Endpoint>,
    endpoint: &str,
    project: &ProjectName,
    directory: Option<&ComposeDir>,
    files: &[ComposeFile],
) -> Result<()> {
    let known = directory.is_some() && files.len() <= MAX_FILES;
    let entry = ComposeProject {
        endpoint: endpoint.into(),
        project: project.as_str().into(),
        directory: directory
            .filter(|_| known)
            .map(|d| d.as_str().into())
            .unwrap_or_default(),
        files: files
            .iter()
            .filter(|_| known)
            .map(|f| f.as_str().into())
            .collect(),
        used_at: 0,
    };
    store
        .save_compose_project(host, &entry)
        .await
        .context("Cannot save the Compose project")
}

/// The definition as Compose resolves it. Its own words can quote `.env`, so
/// none of them leaves this function.
async fn resolved(target: &Target, mut args: Vec<&str>, extra: &[&str]) -> Result<String> {
    args.extend_from_slice(extra);
    let limit = stack::CONFIG_LIMIT as u64;
    target.read_whole(&args, limit).await.map_err(|error| {
        let keep = ssh_error(&error).is_some()
            || error
                .downcast_ref::<Failure>()
                .is_some_and(|f| f.kind == Kind::NoCompose);
        match keep {
            true => error,
            false => anyhow::anyhow!(UNREADABLE),
        }
    })
}

/// Add a project that has no containers, from one Compose file on the target.
pub(super) async fn open(target: &Target, store: &Store, path: &str) -> Result<Reply> {
    let file = ComposeFile::parse(path)?;
    hashes(target, std::slice::from_ref(&file)).await?;
    let directory = parent(&file).context("Select the absolute path of a Compose file")?;
    let args = vec!["compose", "-f", file.as_str()];
    let config = resolved(target, args, &["config", "--format", "json"]).await?;
    let name = stack::definition(config.as_bytes())?.project;
    remember(
        store,
        target.host.as_ref(),
        &target.selected()?.info.endpoint,
        &name,
        Some(&directory),
        std::slice::from_ref(&file),
    )
    .await?;
    Ok(Reply {
        detail: format!("Added {}.", name.as_str()),
        project: Some(name.as_str().into()),
        stacks: list(target, store).await?,
        ..Reply::default()
    })
}

pub(super) async fn forget(target: &Target, store: &Store, project: &str) -> Result<Reply> {
    let name = ProjectName::parse(project)?;
    let endpoint = &target.selected()?.info.endpoint;
    store
        .forget_compose_project(target.host.as_ref(), endpoint, name.as_str())
        .await
        .context("Cannot forget the Compose project")?;
    Ok(Reply {
        detail: format!("Forgot {}.", name.as_str()),
        stacks: list(target, store).await?,
        ..Reply::default()
    })
}

/// One `compose` command of a job that a cancel stops. It runs from `/`, so that
/// no Compose file lying in the current folder is read.
async fn step(target: &Target, words: &[&str], values: &[Value<'_>], action: &str) -> Result<()> {
    let invocation = if target.remote() {
        let mut command = target.command()?;
        for value in values {
            command = match value {
                Value::Fixed(word) => command.arg(*word),
                Value::Checked(value) => command.arg(*value),
            };
        }
        let body = guard::Body::default()
            .export("COMPOSE_REMOVE_ORPHANS", "0")
            .fixed("unset COMPOSE_FILE COMPOSE_PROJECT_NAME; cd /")
            .step(&command);
        target.ssh(&body.remote())?
    } else {
        let mut invocation = target.docker(words)?;
        if let super::engine::Invocation::Local(command) = &mut invocation {
            command.current_dir("/");
        }
        invocation
    };
    let report = target.job.report.clone();
    target
        .run_cancellable(invocation, action, &target.job.cancel, &mut |line| {
            report.line(&super::logline::clean(line).0);
        })
        .await
}

/// A word of a command for the server's script.
enum Value<'a> {
    Fixed(&'static str),
    Checked(&'a dyn Checked),
}

/// Start, stop or restart.
pub(super) async fn verb(target: &Target, verb: StackVerb, project: &str) -> Result<String> {
    let name = ProjectName::parse(project)?;
    let word = verb.word();
    let values = [
        Value::Fixed("compose"),
        Value::Fixed("-p"),
        Value::Checked(&name),
        Value::Fixed(word),
    ];
    let words = ["compose", "-p", name.as_str(), word];
    step(
        target,
        &words,
        &values,
        &format!("Docker Compose {word} failed"),
    )
    .await?;
    Ok(format!("Project {project}: {word} finished."))
}

pub(super) async fn pull(target: &Target, files: &Files) -> Result<String> {
    let mut values = vec![
        Value::Fixed("compose"),
        Value::Fixed("-p"),
        Value::Checked(&files.project),
        Value::Fixed("--project-directory"),
        Value::Checked(&files.directory),
    ];
    for file in &files.files {
        values.extend([Value::Fixed("-f"), Value::Checked(file)]);
    }
    values.push(Value::Fixed("pull"));
    let mut words = files.words();
    words.push("pull");
    step(target, &words, &values, "Docker Compose pull failed").await?;
    Ok("Images pulled. Running containers keep their current image.".into())
}

/// The containers of a project after a change to it.
pub(super) async fn rows(target: &Target, project: &str) -> Vec<listing::ContainerRow> {
    let found = timeout(Duration::from_secs(10), containers::all(target)).await;
    let rows = found.ok().and_then(Result::ok).map(|found| found.rows);
    rows.into_iter()
        .flatten()
        .filter(|row| row.project.as_ref().is_some_and(|p| p.as_str() == project))
        .collect()
}

/// What an Up was reviewed against: the files, what Compose makes of them and
/// its own hash of each service.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub(super) struct Up {
    pub(super) files: Files,
    hashes: Vec<String>,
    config: Vec<(ServiceName, String)>,
    definition: Definition,
}

impl Up {
    async fn of(target: &Target, files: Files) -> Result<Self> {
        let sums = hashes(target, &files.files).await?;
        let config = resolved(target, files.words(), &["config", "--format", "json"]).await?;
        let definition = stack::definition(config.as_bytes())?;
        let text = resolved(target, files.words(), &["config", "--hash", "*"]).await?;
        let mut config = text
            .lines()
            .map(|line| {
                let (name, hash) = line.trim().split_once(' ').context(UNREADABLE)?;
                super::engine::valid_container(hash)
                    .ok()
                    .context(UNREADABLE)?;
                Ok((
                    ServiceName::parse(name).ok().context(UNREADABLE)?,
                    hash.into(),
                ))
            })
            .collect::<Result<Vec<_>>>()?;
        config.sort();
        ensure!(!config.is_empty(), UNREADABLE);
        Ok(Self {
            files,
            hashes: sums,
            config,
            definition,
        })
    }

    pub(super) async fn review(target: &Target, store: &Store, project: &str) -> Result<Self> {
        let files = files(target, store, &ProjectName::parse(project)?).await?;
        Self::of(target, files).await
    }

    pub(super) fn lines(&self) -> (Vec<String>, Vec<String>) {
        let files = &self.files;
        let mut lines = vec![
            format!(
                "Bring up project {}. Missing images are pulled, nothing is built, and containers whose definition changed are recreated. It cannot be cancelled.",
                files.project.as_str()
            ),
            format!("Directory {}", files.directory.as_str()),
        ];
        for (file, hash) in files.files.iter().zip(&self.hashes) {
            lines.push(format!("File {} · SHA-256 {hash}", file.as_str()));
        }
        let mut warnings = Vec::new();
        for service in &self.definition.services {
            let name = service.name.as_str();
            let image = service.image.as_ref().map_or("no image", |i| i.as_str());
            let built = if service.build {
                " · has a build section, the existing image is used"
            } else {
                ""
            };
            lines.push(format!("Service {name}: {image}{built}"));
            for mount in &service.mounts {
                let mode = if mount.read_only { " (read-only)" } else { "" };
                lines.push(format!(
                    "  {} {} → {}{mode}",
                    mount.kind, mount.source, mount.target
                ));
            }
            for port in &service.ports {
                lines.push(format!(
                    "  port {}:{} → {}/{}",
                    port.address.as_deref().unwrap_or("any address"),
                    port.port.as_deref().unwrap_or("any port"),
                    port.target,
                    port.protocol
                ));
            }
            for warning in service.warnings() {
                warnings.push(format!("{name}: {warning}"));
            }
        }
        lines.extend(warnings.iter().cloned());
        (lines, warnings)
    }

    /// Check everything again, then replace. Compose is not stopped halfway.
    pub(super) async fn run(self, target: &Target) -> Ended {
        let project = self.files.project.as_str().to_owned();
        target
            .job
            .report
            .phase("Checking the reviewed definition again…");
        let cancelled = Ended::stopped("Cancelled before anything changed.".into());
        let check = super::jobs::drive(&target.job, Err(None), Err(None), async {
            Self::of(target, self.files.clone()).await.map_err(Some)
        })
        .await;
        match check {
            Ok(now) if now == self => {}
            Ok(_) => return Ended::stopped(CHANGED.into()),
            Err(Some(error)) => return Ended::failed(format!("Failed. {error}"), &error),
            Err(None) => return cancelled,
        }
        if target.job.cancelled() {
            return cancelled;
        }
        target
            .job
            .report
            .phase("Bringing the project up. This cannot be cancelled.");
        let mut args = self.files.words();
        args.extend(["up", "-d", "--no-build"]);
        let run = async {
            let mut command = target.docker(&args)?;
            target.run(&mut command, "Docker Compose up failed").await
        };
        let mut ended = match timeout(Duration::from_secs(7200), run).await {
            Ok(Ok(())) => Ended::done(format!("Completed. Project {project} is up.")),
            Ok(Err(error)) => Ended::failed(
                format!("Failed. {error} Check the containers of the project."),
                &error,
            ),
            Err(_) => Ended::stopped("Timed out. Check the containers of the project.".into()),
        };
        ended.rows = rows(target, &project).await;
        ended
    }
}

/// The objects that a Down takes away, and the volumes of the project.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize)]
struct Seen {
    containers: BTreeSet<ContainerId>,
    networks: BTreeSet<NetworkId>,
    volumes: BTreeSet<(String, Option<String>)>,
}

#[derive(Clone, Debug, Serialize)]
pub(super) struct Down {
    project: ProjectName,
    seen: Seen,
    /// The reviewed volumes, when they are removed too.
    volumes: Option<Cleanup>,
    #[serde(skip)]
    pub(super) directory: Option<ComposeDir>,
    #[serde(skip)]
    pub(super) files: Vec<ComposeFile>,
    #[serde(skip)]
    pub(super) lines: Vec<String>,
    #[serde(skip)]
    pub(super) warnings: Vec<String>,
}

impl Down {
    pub(super) fn project(&self) -> &ProjectName {
        &self.project
    }

    /// What is there now, with names for the review.
    async fn look(target: &Target, project: &ProjectName) -> Result<(Seen, Vec<String>, usize)> {
        let found = containers::all(target).await?;
        ensure!(
            found.skipped == 0,
            "Some containers cannot be read, so the project cannot be reviewed."
        );
        let label = format!("label=com.docker.compose.project={}", project.as_str());
        let networks = networks::all(target, Some(&label)).await?;
        let volumes = [
            "volume",
            "ls",
            "--filter",
            &label,
            "--format",
            listing::VOLUMES,
        ];
        let volumes = volume::named(target, &volumes).await?;
        ensure!(
            networks.skipped == 0 && volumes.skipped == 0,
            "Some objects of the project cannot be read, so it cannot be reviewed."
        );
        let (mut seen, mut names, mut running) = (Seen::default(), Vec::new(), 0);
        for row in found.rows {
            if row.project.as_ref() != Some(project) {
                continue;
            }
            if row.state == listing::State::Running {
                running += 1;
            }
            names.push(format!("Remove container {}", row.name));
            seen.containers.insert(row.id);
        }
        for row in networks.rows {
            names.push(format!("Remove network {}", row.name));
            seen.networks.insert(row.id);
        }
        for row in volumes.rows {
            seen.volumes
                .insert((row.name.as_str().to_owned(), row.created));
        }
        Ok((seen, names, running))
    }

    pub(super) async fn review(
        target: &Target,
        store: &Store,
        project: &str,
        remove: bool,
    ) -> Result<Self> {
        let project = ProjectName::parse(project)?;
        let (seen, names, running) = Self::look(target, &project).await?;
        ensure!(
            !seen.containers.is_empty() || !seen.networks.is_empty(),
            "This project has no containers or networks to take down."
        );
        let known = projects(target, store).await?;
        let known = known.into_iter().find(|row| row.project == project);
        let (directory, files) = known.map_or((None, Vec::new()), |row| {
            let directory = row.directory.or_else(|| row.files.first().and_then(parent));
            (directory, row.files)
        });
        let mut lines = vec![format!("Take down project {}.", project.as_str())];
        lines.extend(names);
        let mut warnings = Vec::new();
        if running > 0 {
            warnings.push(format!(
                "{running} containers are running and will be stopped."
            ));
        }
        if files.is_empty() {
            warnings.push("You need its Compose file to start it again.".into());
        }
        let mut volumes = None;
        if remove {
            let dated: Vec<_> = seen
                .volumes
                .iter()
                .filter(|(_, created)| created.is_some())
                .map(|(name, _)| name.clone())
                .collect();
            if dated.len() < seen.volumes.len() {
                warnings.push("Volumes that cannot be identified are kept.".into());
            }
            if !dated.is_empty() {
                let plan =
                    Cleanup::remove(target, RemoveKind::Volume, &dated, false, false).await?;
                lines.extend(plan.lines.iter().cloned());
                warnings.extend(plan.warnings.iter().cloned());
                volumes = Some(plan);
            }
        } else if !seen.volumes.is_empty() {
            lines.push("Volumes are kept.".into());
        }
        lines.extend(warnings.iter().cloned());
        Ok(Self {
            project,
            seen,
            volumes,
            directory,
            files,
            lines,
            warnings,
        })
    }

    pub(super) async fn run(self, target: &Target) -> Ended {
        let name = self.project.as_str().to_owned();
        let cancelled = Ended::stopped("Cancelled before anything changed.".into());
        let look = super::jobs::drive(&target.job, Err(None), Err(None), async {
            match timeout(LOOK, Self::look(target, &self.project)).await {
                Ok(found) => found.map_err(Some),
                Err(_) => Err(Some(anyhow::anyhow!(
                    "Docker timed out. Nothing was changed."
                ))),
            }
        })
        .await;
        match look {
            Ok((now, ..)) if now == self.seen => {}
            Ok(_) => return Ended::stopped(CHANGED.into()),
            Err(Some(error)) => return Ended::failed(format!("Failed. {error}"), &error),
            Err(None) => return cancelled,
        }
        if target.job.cancelled() {
            return cancelled;
        }
        let values = [
            Value::Fixed("compose"),
            Value::Fixed("-p"),
            Value::Checked(&self.project),
            Value::Fixed("down"),
        ];
        let words = ["compose", "-p", name.as_str(), "down"];
        if let Err(error) = step(target, &words, &values, "Docker Compose down failed").await {
            let mut ended = match error.downcast_ref::<Stopped>() {
                Some(stopped) => {
                    Ended::stopped(format!("{stopped} Check the containers of the project."))
                }
                None => Ended::failed(format!("Failed. {error}"), &error),
            };
            ended.rows = rows(target, &name).await;
            return ended;
        }
        let done = format!("Completed. Project {name} is down.");
        let Some(volumes) = self.volumes else {
            return Ended::done(done);
        };
        let mut ended = volumes.run(target).await;
        ended.detail = format!("{done}\n{}", ended.detail);
        ended
    }
}
