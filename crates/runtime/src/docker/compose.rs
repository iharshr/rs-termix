//! Single-service Compose replacement. The original file stays untouched.
//! A small, generated override pins the reviewed digest. The recovery tag and
//! container labels survive a UI restart without recording environment values.
use super::{
    Op, Row, Target, backup, engine,
    failure::Failure,
    jobs::{self, Ended, Report, Stopped},
    ssh_error,
    stack::{HealthCheck, MIN_WAIT},
    valid_reference,
};
use crate::ssh::SshError;
use anyhow::{Context, Result, bail, ensure};
use sha2::{Digest, Sha256};
use std::time::Duration;
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    time::{sleep, timeout},
};

const FIELDS: &str = concat!(
    "{{.ID}}\t{{.Image}}\t{{.State.Status}}\t{{if .State.Health}}{{.State.Health.Status}}{{else}}none{{end}}\t{{.RestartCount}}\t",
    "{{index .Config.Labels \"com.docker.compose.project\"}}\t{{index .Config.Labels \"com.docker.compose.service\"}}\t",
    "{{index .Config.Labels \"com.docker.compose.oneoff\"}}\t{{json .Config.Image}}\t",
    "{{json (index .Config.Labels \"com.docker.compose.project.config_files\")}}\t",
    "{{index .Config.Labels \"com.docker.compose.config-hash\"}}\t",
    "{{index .Config.Labels \"io.rs-termix.track\"}}\t{{index .Config.Labels \"io.rs-termix.previous\"}}\t{{index .Config.Labels \"io.rs-termix.base-hash\"}}"
);
/// What the whole `up` may take beyond the wait for health.
const SLACK: Duration = Duration::from_secs(90);
const CHANGED: &str = "Compose service, file or settings changed. Refresh and review again.";
const HEALTH: &str = "Service failed its health check or did not stay running.";
const BUSY: &str = "Finishing service verification and any required rollback. Cancellation is disabled during replacement.";

#[derive(Debug, PartialEq, Eq)]
struct Service {
    id: String,
    image: String,
    state: String,
    health: String,
    restarts: u64,
    project: String,
    name: String,
    track: String,
    file: String,
    hash: String,
    previous: String,
}

fn name_ok(name: &str) -> bool {
    name.len() <= 128
        && name
            .as_bytes()
            .first()
            .is_some_and(u8::is_ascii_alphanumeric)
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"_.-".contains(&b))
}

pub(super) fn file_ok(file: &str) -> bool {
    path_ok(file) && (file.ends_with(".yaml") || file.ends_with(".yml"))
}

/// [`file_ok`] without the extension rule, for a project's directory.
pub(super) fn path_ok(file: &str) -> bool {
    (file.starts_with('/')
        || (cfg!(windows) && std::path::Path::new(file).is_absolute() && !file.starts_with('\\')))
        && file.len() <= 2048
        && !file.contains(',')
        && !file.chars().any(char::is_control)
        && !file.split(['/', '\\']).any(|p| p == ".." || p == ".")
}

fn parse(line: &str) -> Option<Service> {
    let fields = line.split('\t').collect::<Vec<_>>();
    let [
        id,
        image,
        state,
        health,
        restarts,
        project,
        service,
        oneoff,
        reference,
        files,
        hash,
        track,
        previous,
        base,
    ] = fields.as_slice()
    else {
        return None;
    };
    if engine::valid_container(id).is_err()
        || !engine::valid_image(image)
        || !name_ok(project)
        || !name_ok(service)
        || !oneoff.eq_ignore_ascii_case("false")
        || engine::valid_container(hash).is_err()
        || !matches!(
            *state,
            "created" | "restarting" | "running" | "removing" | "paused" | "exited" | "dead"
        )
        || !matches!(*health, "starting" | "healthy" | "unhealthy" | "none")
    {
        return None;
    }
    let files: String = serde_json::from_str(files).ok()?;
    let reference: String = serde_json::from_str(reference).ok()?;
    let (file, track, hash) = if track.is_empty() {
        (files.as_str(), reference.as_str(), *hash)
    } else {
        engine::valid_container(base).ok()?;
        // Compose adds the generated stdin override to the config_files label.
        (files.strip_suffix(",-").unwrap_or(&files), *track, *base)
    };
    if !file_ok(file) || (!previous.is_empty() && !engine::valid_image(previous)) {
        return None;
    }
    valid_reference(track).ok()?;
    Some(Service {
        id: id.to_string(),
        image: image.to_string(),
        state: state.to_string(),
        health: health.to_string(),
        restarts: restarts.parse().ok()?,
        project: project.to_string(),
        name: service.to_string(),
        track: track.into(),
        file: file.into(),
        hash: hash.into(),
        previous: previous.to_string(),
    })
}

async fn inventory(t: &Target) -> Result<Vec<Service>> {
    let data = t
        .read(
            &[
                "container",
                "ls",
                "--all",
                "--quiet",
                "--no-trunc",
                "--filter",
                "label=com.docker.compose.service",
            ],
            false,
        )
        .await?;
    let ids = data.lines().collect::<Vec<_>>();
    ensure!(
        ids.len() <= 1000,
        "Compose inventory exceeds the display limit"
    );
    for id in &ids {
        engine::valid_container(id)?;
    }
    let mut services = Vec::new();
    for chunk in ids.chunks(64) {
        let mut args = vec!["container", "inspect", "--format", FIELDS];
        args.extend_from_slice(chunk);
        let raw = t.read(&args, false).await?;
        let lines = raw.lines().collect::<Vec<_>>();
        ensure!(
            lines.len() == chunk.len(),
            "Compose service listing changed. Refresh to retry."
        );
        for (line, id) in lines.into_iter().zip(chunk) {
            if let Some(service) = parse(line) {
                ensure!(service.id == *id, CHANGED);
                services.push(service);
            }
        }
    }
    Ok(services)
}

pub(super) async fn list(t: &Target) -> Result<Vec<Row>> {
    Ok(inventory(t)
        .await?
        .into_iter()
        .map(|s| Row {
            kind: "service".into(),
            id: s.id,
            name: format!("{} / {}", s.project, s.name),
            image: s.track,
            status: format!(
                "{} · {} · {}",
                s.state,
                if s.health == "none" {
                    "no health check"
                } else {
                    &s.health
                },
                &s.image[7..19]
            ),
            file: s.file,
            recovery: !s.previous.is_empty(),
        })
        .collect())
}

fn recovery(id: &str) -> String {
    format!("rs-termix-recovery:{}", &id[7..])
}
fn pinned(track: &str, digest: &str) -> Result<String> {
    valid_reference(track)?;
    ensure!(
        !track.contains('@') && engine::valid_image(digest),
        "A tracked tag and a valid registry digest are required"
    );
    let name = match track.rsplit_once(':') {
        Some((name, tag)) if !tag.contains('/') => {
            ensure!(!tag.is_empty(), "Empty image tag");
            name
        }
        _ => track,
    };
    Ok(format!("{name}@{digest}"))
}

async fn registry(t: &Target, track: &str) -> Result<String> {
    ensure!(
        !track.contains('@'),
        "Digest-pinned services cannot follow a tag"
    );
    let result=t.read(&["buildx","imagetools","inspect",track],false).await
        .map_err(|e| Failure::in_step(e, "Cannot resolve the tag. Check Docker Buildx, registry access and credentials on the selected engine."))?;
    let digest = result
        .lines()
        .find_map(|line| line.strip_prefix("Digest:"))
        .context("Registry digest unavailable")?
        .trim();
    pinned(track, digest)
}

/// From the health check of the running container. The least wait if it has
/// none or it cannot be read.
async fn health_wait(t: &Target, id: &str) -> Duration {
    let format = "{{json .Config.Healthcheck}}";
    let args = ["container", "inspect", "--format", format, id];
    let value = t.read(&args, false).await.ok();
    let value = value.and_then(|text| serde_json::from_str(text.trim()).ok());
    value
        .and_then(|value| HealthCheck::parse(&value))
        .map_or(MIN_WAIT, |check| check.wait())
}

async fn image_id(t: &Target, reference: &str) -> Result<String> {
    let value = t
        .read(
            &["image", "inspect", "--format", "{{.Id}}", reference],
            false,
        )
        .await?;
    let id = value.trim();
    ensure!(engine::valid_image(id), "Unexpected image ID");
    Ok(id.into())
}

async fn revision(t: &Target, s: &Service) -> Result<String> {
    let raw = if t.remote() {
        let path = s.file.replace('\'', "'\\''");
        let command = format!("test -f '{path}' && sha256sum < '{path}'");
        let output = backup::remote_output(t, &command, 128).await?;
        let sum = std::str::from_utf8(&output)?
            .split_whitespace()
            .next()
            .context(CHANGED)?;
        engine::valid_container(sum)?;
        sum.to_owned()
    } else {
        let f = tokio::fs::File::open(&s.file)
            .await
            .context("Cannot open the selected Compose file")?;
        ensure!(
            f.metadata().await?.is_file(),
            "Select a regular Compose file"
        );
        let mut bytes = Vec::new();
        f.take(1024 * 1024 + 1).read_to_end(&mut bytes).await?;
        ensure!(bytes.len() <= 1024 * 1024, "Compose file exceeds 1 MiB");
        format!("{:x}", Sha256::digest(&bytes))
    };
    let hash=t.read(&["compose","-p",&s.project,"-f",&s.file,"config","--hash",&s.name],false).await
        .map_err(|e| Failure::in_step(e, "Cannot resolve the trusted service definition. Check Docker Compose, file access and project environment."))?;
    let mut fields = hash.split_whitespace();
    ensure!(
        fields.next() == Some(&s.name) && fields.next() == Some(&s.hash) && fields.next().is_none(),
        CHANGED
    );
    Ok(raw)
}

pub(super) struct Plan {
    service: Service,
    revision: String,
    destination: String,
    backup: Option<(bool, bool)>,
    /// How long Docker may take to call the new container healthy.
    wait: Duration,
}

impl Plan {
    pub(super) async fn new(t: &Target, op: &Op) -> Result<Self> {
        let (id, file, backup) = match op {
            Op::Deploy {
                id,
                file,
                local,
                remote,
            } => {
                ensure!(*local || *remote, "Select an image backup destination");
                ensure!(
                    !remote || t.remote(),
                    "Server backup requires an SSH server"
                );
                (id, file, Some((*local, *remote)))
            }
            Op::Rollback { id, file } => (id, file, None),
            _ => bail!("Select a Compose service"),
        };
        engine::valid_container(id)?;
        ensure!(file_ok(file), "Select a trusted single Compose YAML file");
        let mut all = inventory(t).await?;
        let pos = all
            .iter()
            .position(|s| s.id == *id && s.file == *file)
            .context(CHANGED)?;
        let service = all.swap_remove(pos);
        ensure!(
            !all.iter()
                .any(|s| s.name == service.name && s.project == service.project),
            "Replicated services require a separate rollout plan"
        );
        let revision = revision(t, &service).await?;
        let destination = if backup.is_some() {
            ensure!(
                service.state == "running" && matches!(service.health.as_str(), "healthy" | "none"),
                "Start with a running, stable service or use rollback"
            );
            registry(t, &service.track).await?
        } else {
            ensure!(
                engine::valid_image(&service.previous),
                "No previous image recorded"
            );
            let tag = recovery(&service.previous);
            ensure!(
                image_id(t, &tag).await.map_err(|e| {
                    Failure::in_step(e, "The saved recovery tag is missing. Check image backups.")
                })? == service.previous,
                CHANGED
            );
            tag
        };
        let wait = health_wait(t, &service.id).await;
        Ok(Self {
            service,
            revision,
            destination,
            backup,
            wait,
        })
    }

    pub(super) fn review(&self, t: &Target) -> String {
        let s = &self.service;
        let host = t.host.as_ref().map_or_else(
            || "this machine".into(),
            |h| format!("{}@{} port {}", h.username, h.address, h.port),
        );
        let action = match self.backup {
            Some((local, remote)) => format!(
                "Back up the running image to {}. Pull the reviewed digest of {}.",
                match (local, remote) {
                    (true, true) => "this machine and the SSH server",
                    (false, true) => "the SSH server",
                    _ => "this machine",
                },
                s.track
            ),
            None => "Roll back to the retained local image.".to_string(),
        };
        format!(
            "Docker · {host} · {} / {}\nTrust this definition before approval: {}\nFile SHA-256 {}\nCurrent {}\nTarget {}\n{action}\nRecreate only this service. Expect downtime. Wait up to {}s for Docker health, otherwise check running state only. Failed verification triggers an image rollback. This does not restore data. Replacement and recovery cannot be cancelled.",
            s.project,
            s.name,
            s.file,
            self.revision,
            s.image,
            self.destination,
            self.wait.as_secs()
        )
    }

    async fn current(&self, t: &Target) -> Result<Option<Service>> {
        let s = &self.service;
        let mut matching = inventory(t)
            .await?
            .into_iter()
            .filter(|x| x.project == s.project && x.name == s.name);
        let first = matching.next();
        ensure!(matching.next().is_none(), CHANGED);
        Ok(first)
    }

    async fn check(&self, t: &Target) -> Result<()> {
        ensure!(
            self.current(t).await?.as_ref() == Some(&self.service),
            CHANGED
        );
        ensure!(revision(t, &self.service).await? == self.revision, CHANGED);
        Ok(())
    }

    async fn prepare(&self, t: &Target, progress: &Report) -> Result<String> {
        let s = &self.service;
        self.check(t).await?;
        if self.backup.is_some() {
            ensure!(
                registry(t, &s.track).await? == self.destination,
                "Registry tag changed. Review the new digest."
            );
        }
        // A registry update can leave this exact image dangling. Give it a
        // recovery reference before export, even if the tracked tag has moved.
        let keep = recovery(&s.image);
        t.run(
            &mut t.docker(&["image", "tag", &s.image, &keep])?,
            "The running image could not be pinned. Check that it is still present in the engine and can be tagged",
        )
        .await?;
        if let Some((local, remote)) = self.backup {
            progress.phase("Saving and verifying the running image…");
            backup::save(t, &s.image, local, remote).await?;
            progress.phase("Pulling the approved digest…");
            t.pull(
                &self.destination,
                "Failed to pull the approved image. Service unchanged",
            )
            .await?;
        }
        let candidate = image_id(t, &self.destination).await?;
        if self.backup.is_none() {
            ensure!(candidate == s.previous, CHANGED);
        }
        ensure!(
            image_id(t, &keep).await? == s.image,
            "Recovery image changed"
        );
        self.check(t).await?;
        Ok(candidate)
    }

    async fn replace(
        &self,
        t: &Target,
        reference: &str,
        expected: &str,
        previous: &str,
    ) -> Result<&'static str> {
        let s = &self.service;
        let overlay = serde_json::json!({"services": {(&s.name):{
            "image":reference,
            "labels":{"io.rs-termix.track":s.track,"io.rs-termix.previous":previous,"io.rs-termix.base-hash":s.hash}
        }}});
        let wait = self.wait.as_secs().to_string();
        let mut cmd = t.docker(&[
            "compose",
            "-p",
            &s.project,
            "-f",
            &s.file,
            "-f",
            "-",
            "up",
            "-d",
            "--no-deps",
            "--no-build",
            "--pull",
            "never",
            "--force-recreate",
            "--wait",
            "--wait-timeout",
            &wait,
            "--scale",
            &format!("{}=1", s.name),
            &s.name,
        ])?;
        const FAILED: &str = "Compose failed to recreate the service or wait for health";
        cmd.stdin_piped();
        let (mut running, errors) = t.spawn(&mut cmd, "Could not start Compose").await?;
        let mut input = running.stdin.take().context("Compose input unavailable")?;
        let overlay = serde_json::to_vec(&overlay)?;
        // An early exit breaks the pipe. Its own error is the useful one.
        let sent = async {
            input.write_all(&overlay).await?;
            input.shutdown().await
        }
        .await;
        drop(input);
        t.finish(running, errors, FAILED).await?;
        sent.context(FAILED)?;
        let first = self.current(t).await?.context(HEALTH)?;
        verify(&first, expected, s.health != "none")?;
        // A restarted process may briefly report running between failures.
        sleep(Duration::from_secs(3)).await;
        let settled = self.current(t).await?.context(HEALTH)?;
        ensure!(
            first.id == settled.id && first.restarts == settled.restarts,
            HEALTH
        );
        verify(
            &settled,
            expected,
            first.health != "none" || s.health != "none",
        )
    }

    async fn recover(&self, t: &Target, candidate: &str) -> Result<&'static str> {
        let s = &self.service;
        ensure!(revision(t, s).await? == self.revision, CHANGED);
        if let Some(now) = self.current(t).await? {
            if now.id == s.id && now.image == s.image {
                verify(&now, &s.image, s.health != "none")?;
                return Ok("original container remained active");
            }
            ensure!(
                now.image == candidate
                    && now.file == s.file
                    && now.previous == s.image
                    && now.hash == s.hash,
                CHANGED
            );
        }
        let keep = recovery(&s.image);
        ensure!(
            image_id(t, &keep).await? == s.image,
            "Recovery image is missing"
        );
        self.replace(t, &keep, &s.image, &s.previous).await
    }

    pub(super) async fn run(self, t: &Target) -> Ended {
        let progress = t.job.report.clone();
        progress.phase("Rechecking the approved Compose service and image…");
        let stopped = || {
            Ended::stopped(
                "Cancelled before service replacement. Check for any completed archives or pulls."
                    .into(),
            )
        };
        let prepare = async {
            match self.prepare(t, &progress).await {
                Ok(id) => Ok(id),
                Err(e) if e.downcast_ref::<Stopped>() == Some(&Stopped::Cancelled) => {
                    Err(stopped())
                }
                Err(e) => Err(Ended::failed(
                    format!("Failed. {e} Service replacement was not started."),
                    &e,
                )),
            }
        };
        let unconfirmed = Err(Ended::stopped(Stopped::Unconfirmed.to_string()));
        let candidate = match jobs::drive(&t.job, Err(stopped()), unconfirmed, prepare).await {
            Ok(id) => id,
            Err(ended) => return ended,
        };
        // No cancel from here on.
        if t.job.cancelled() {
            return Ended::stopped("Cancelled before service replacement.".into());
        }
        if candidate == self.service.image {
            return Ended::done(
                "Completed. The service already runs that image. No recreation needed.".into(),
            );
        }
        progress.phase(BUSY);
        let cause = match timeout(
            self.wait + SLACK,
            self.replace(t, &self.destination, &candidate, &self.service.image),
        )
        .await
        {
            Ok(Ok(health)) => {
                return Ended::done(format!(
                    "Completed. {} · {health} · {candidate}",
                    if self.backup.is_some() {
                        "Updated"
                    } else {
                        "Rolled back"
                    }
                ));
            }
            Ok(Err(e)) => {
                // The disconnect notice can trail the failed command.
                if ssh_error(&e) == Some(&SshError::Closed)
                    && let Some(lease) = &t.lease
                {
                    let mut closed = lease.closed();
                    let _ = timeout(Duration::from_secs(2), closed.wait_for(Option::is_some)).await;
                }
                e
            }
            Err(_) => {
                return Ended::stopped(format!(
                    "Timed out waiting for Compose. Outcome unknown. Inspect the service and retained image {} before recovery.",
                    recovery(&self.service.image)
                ));
            }
        };
        progress.phase("Update failed. Restoring the original image and verifying health…");
        // Recovery needs a live connection. Sign in outside its timeout.
        let fresh = t.reconnected().await;
        let t = fresh.as_ref().unwrap_or(t);
        let failure = cause.to_string();
        let failure = failure.trim_end_matches('.');
        let detail = match timeout(self.wait + SLACK, self.recover(t, &candidate)).await {
            Ok(Ok("original container remained active")) => {
                format!("Failed. {failure}. Original container remained active.")
            }
            Ok(Ok(health)) => format!(
                "Failed. {failure}. Automatically rolled back to {} · {health}. Volume data was not reverted.",
                self.service.image
            ),
            _ => format!(
                "Failed. {failure}. Could not verify rollback. Inspect the service and retained image {} before retrying.",
                recovery(&self.service.image)
            ),
        };
        Ended::failed(detail, &cause)
    }
}

fn verify(service: &Service, expected: &str, require_health: bool) -> Result<&'static str> {
    ensure!(
        service.image == expected && service.state == "running" && service.restarts == 0,
        HEALTH
    );
    match service.health.as_str() {
        "healthy" => Ok("healthy"),
        "none" if !require_health => Ok("running, no health check configured"),
        _ => bail!(HEALTH),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn immutable_registry_references_preserve_registry_ports() {
        let digest = format!("sha256:{}", "a".repeat(64));
        for name in ["localhost:5000/web", "localhost:5000/web:stable"] {
            assert_eq!(
                pinned(name, &digest).unwrap(),
                format!("localhost:5000/web@{digest}")
            );
        }
        assert!(pinned("nginx@sha256:deadbeef", &digest).is_err());
        assert!(pinned("--help", &digest).is_err());
        assert!(pinned("redis:latest", "sha256:short").is_err());
    }

    #[test]
    fn reject_unsafe_files_services_and_false_health() {
        let file = if cfg!(windows) {
            r"C:\apps\compose.yaml"
        } else {
            "/app/compose.yaml"
        };
        let digest = "a".repeat(64);
        let line = format!(
            "{digest}\tsha256:{digest}\trunning\tnone\t0\tproject\tapi\tFalse\t\"nginx:alpine\"\t{}\t{digest}\t\t\t",
            serde_json::to_string(file).unwrap()
        );
        let mut service = parse(&line).unwrap();
        assert!(
            verify(&service, &service.image, false)
                .unwrap()
                .contains("no health check")
        );
        assert!(verify(&service, &service.image, true).is_err());
        service.health = "unhealthy".into();
        assert!(verify(&service, &service.image, false).is_err());
        service.health = "healthy".into();
        service.restarts = 1;
        assert!(verify(&service, &service.image, false).is_err());
        assert!(parse(&line.replace("\tapi\t", "\t--bad\t")).is_none());
        assert!(parse(&line.replace("\tFalse\t", "\tTrue\t")).is_none());
        for bad in [
            "-f",
            "/tmp/../etc/file.yaml",
            "compose.yaml",
            "https://example.com/a.yml",
            "/tmp/1.yaml,/tmp/2.yaml",
        ] {
            assert!(!file_ok(bad));
        }
    }
}
