//! Named volume archives use an isolated helper and separate archive namespace.
use super::{
    Op, Row, Target, backup,
    failure::{Failure, Kind},
    guard::{self, Arg},
    listing::{self, Listing, VolumeRow},
    values::{ArchiveName, ArchivePrefix, Token, VolumeName},
};
use anyhow::{Context, Result, bail, ensure};
use tokio::io::AsyncWriteExt;

pub(super) fn valid(name: &str) -> Result<()> {
    ensure!(
        !name.is_empty()
            && name.len() <= 64
            && name.as_bytes()[0].is_ascii_alphanumeric()
            && name
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"_.-".contains(&b)),
        "Invalid Docker volume name"
    );
    Ok(())
}
async fn output(target: &Target, args: &[&str]) -> Result<String> {
    target
        .read(args, false)
        .await
        .map_err(|e| Failure::in_step(e, "Docker volume operation failed."))
}

/// Whether the CLI ran and said no, so that it created nothing. After a timeout
/// or a lost connection to the server or the daemon the engine may have acted.
fn refused(error: &anyhow::Error) -> bool {
    error.downcast_ref::<Failure>().is_some_and(|failure| {
        failure.ssh.is_none()
            && !matches!(
                failure.kind,
                Kind::SshConnection | Kind::DaemonDown | Kind::Timeout
            )
    })
}

pub(super) async fn list(target: &Target) -> Result<Vec<Row>> {
    let data = output(
        target,
        &["volume", "ls", "--format", "{{.Name}}\t{{.Driver}}"],
    )
    .await?;
    data.lines()
        .take(1000)
        .filter(|line| {
            line.split_once('\t')
                .is_some_and(|(name, _)| valid(name).is_ok())
        })
        .map(|line| {
            let (name, driver) = line.split_once('\t').context("Invalid volume listing")?;
            valid(name)?;
            Ok(Row {
                kind: "volume".into(),
                id: name.into(),
                name: name.into(),
                image: driver.chars().take(128).collect(),
                status: "Named volume".into(),
                ..Row::default()
            })
        })
        .collect()
}
/// Every volume with the time it was created, which stands in for an ID.
pub(super) async fn details(target: &Target) -> Result<Listing<VolumeRow>> {
    named(target, &["volume", "ls", "--format", listing::VOLUMES]).await
}

/// As [`details`], of the volumes that the listing `args` names.
pub(super) async fn named(target: &Target, args: &[&str]) -> Result<Listing<VolumeRow>> {
    let listed = target.read_whole(args, listing::LISTING_LIMIT).await?;
    let mut volumes = listing::volumes(&listed);
    for chunk in volumes.rows.chunks_mut(64) {
        let mut args = vec!["volume", "inspect", "--format", listing::VOLUME_DETAILS];
        let names: Vec<_> = chunk.iter().map(|v| v.name.clone()).collect();
        args.extend(names.iter().map(VolumeName::as_str));
        let found = target.read_whole(&args, listing::LISTING_LIMIT).await?;
        listing::volume_details(chunk, &found);
    }
    Ok(volumes)
}

pub(super) fn review(target: &Target, op: &Op) -> Result<String> {
    let (name, remote, detail) = match op {
        Op::VolumeBackup {
            name,
            local,
            remote,
            live,
        } => {
            ensure!(*local || *remote, "Choose a backup destination");
            (
                name,
                *remote,
                format!(
                    "Back up named volume {name} to {}. The archive is unencrypted. {}",
                    match (*local, *remote) {
                        (true, true) => "this machine and the SSH server",
                        (false, true) => "the SSH server",
                        _ => "this machine",
                    },
                    if *live {
                        "Live backup allowed. Concurrent writes can produce an inconsistent archive."
                    } else {
                        "Keep all containers using this volume stopped until the backup finishes."
                    }
                ),
            )
        }
        Op::VolumeRestore { file, remote, name } => {
            backup::volume_digest(file)?;
            (
                name,
                *remote,
                format!(
                    "Verify and restore trusted volume archive {file} into NEW volume {name}. No existing volume is overwritten. Inspect any partially restored volume before retrying."
                ),
            )
        }
        _ => bail!("Not a volume modification"),
    };
    valid(name)?;
    ensure!(
        !remote || target.remote(),
        "Remote archive requires an SSH target"
    );
    Ok(format!(
        "{detail}\nUses the alpine:3.22 helper with networking disabled. Docker will pull it if missing."
    ))
}
/// The container that reads or writes the volume. It is named after the job, so
/// that a cancel can remove it.
fn helper_name(token: &Token) -> String {
    format!("rs-termix-{}", token.as_str())
}

const ISOLATED: [&str; 7] = [
    "--pull=missing",
    "--network",
    "none",
    "--read-only",
    "--security-opt",
    "no-new-privileges",
    "--mount",
];

fn mount(restore: bool) -> (&'static str, &'static str) {
    let after = if restore {
        ",dst=/volume,volume-nocopy"
    } else {
        ",dst=/volume,readonly,volume-nocopy"
    };
    ("type=volume,src=", after)
}

fn tar(restore: bool) -> &'static [&'static str] {
    if restore {
        &["-i", "alpine:3.22", "tar", "-xpf", "-", "-C", "/volume"]
    } else {
        &["alpine:3.22", "tar", "-cpf", "-", "-C", "/volume", "."]
    }
}

fn helper(volume: &VolumeName, token: &Token, restore: bool) -> Vec<String> {
    let (before, after) = mount(restore);
    let mut args = vec![
        "run".into(),
        "--rm".into(),
        "--name".into(),
        helper_name(token),
    ];
    args.extend(ISOLATED.map(str::to_owned));
    args.push(format!("{before}{}{after}", volume.as_str()));
    args.extend(tar(restore).iter().map(|&a| a.to_owned()));
    args
}

/// [`helper`] for the script of a job, and the command that removes it.
fn scripted(
    target: &Target,
    volume: &VolumeName,
    token: &Token,
    restore: bool,
) -> Result<(guard::Command, guard::Command)> {
    let (before, after) = mount(restore);
    // The token is checked, so the name is.
    let name = || Arg::joined("rs-termix-", token, "");
    let run = target
        .command()?
        .args(&["run", "--rm", "--name"])
        .arg(name())
        .args(&ISOLATED)
        .arg(Arg::joined(before, volume, after))
        .args(tar(restore));
    let remove = target
        .command()?
        .args(&["container", "rm", "--force"])
        .arg(name());
    Ok((run, remove))
}
pub(super) async fn execute(target: &Target, op: Op) -> Result<String> {
    review(target, &op)?;
    match op {
        Op::VolumeBackup {
            name,
            local,
            remote,
            live,
        } => {
            let source = output(
                target,
                &["volume", "inspect", "--format", "{{.Name}}", &name],
            )
            .await?;
            ensure!(
                source.trim() == name,
                "Source volume changed. Refresh to retry."
            );
            if !live {
                ensure!(
                    output(target, &["ps", "-q", "--filter", &format!("volume={name}")])
                        .await?
                        .trim()
                        .is_empty(),
                    "Volume has running containers; stop writers or explicitly permit a live backup"
                );
            }
            let volume = VolumeName::parse(&name)?;
            let token = backup::token()?;
            let prefix = backup::volume_prefix(&name);
            if remote {
                let (run, remove) = scripted(target, &volume, &token, false)?;
                let prefix = ArchivePrefix::volume(&volume);
                let remove = Some(&remove);
                return backup::save_remote(target, &prefix, &run, &token, remove, local, None)
                    .await;
            }
            let args = helper(&volume, &token, false);
            let refs: Vec<_> = args.iter().map(String::as_str).collect();
            target.job.helper(Some(helper_name(&token)));
            let (temp, mut file) = backup::temporary(&target.dir).await?;
            let mut cmd = target.docker(&refs)?;
            cmd.stdout_piped();
            let (mut running, errors) =
                target.spawn(&mut cmd, "Cannot start volume backup").await?;
            let (digest, size) = backup::stream(
                &mut running.stdout.take().context("Missing backup stream")?,
                &mut file,
                &target.job.report,
            )
            .await?;
            target
                .finish(running, errors, "Volume backup failed")
                .await?;
            ensure!(size > 0, "Volume backup failed");
            file.sync_all().await?;
            backup::verify(&mut file, &digest).await?;
            let filename = format!("{prefix}.{digest}.{}.tar", uuid::Uuid::new_v4().simple());
            tokio::fs::hard_link(&temp.0, target.dir.join(filename))
                .await
                .context("Cannot publish volume archive without overwriting")?;
            Ok(format!("Saved volume {name}; SHA-256 {digest}"))
        }
        Op::VolumeRestore { file, remote, name } => {
            let expected = backup::volume_digest(&file)?;
            // Verify before creating anything. Local verified handle remains open.
            let mut source = if remote {
                None
            } else {
                Some(backup::verified_file(&target.dir, &file).await?)
            };
            if remote {
                let script = format!(
                    "set -eu; d={}; test ! -L \"$d\"; p=\"$d/{file}\"; test -f \"$p\"; test ! -L \"$p\"; printf '%s  %s\\n' '{expected}' \"$p\" | sha256sum -c - >/dev/null",
                    backup::REMOTE_DIR
                );
                backup::remote_output(target, &script, 1024).await?;
            }
            let token = uuid::Uuid::new_v4().simple().to_string();
            let existing = output(target, &["volume", "ls", "--format", "{{.Name}}"]).await?;
            ensure!(
                !existing.lines().any(|line| line == name),
                "Restore requires a new volume name"
            );
            // Offered for removal if the job does not finish. Set before the
            // create, which a cancel may interrupt after the engine acted. The
            // removal review requires this token on the volume.
            target.job.partial(Some((name.clone(), token.clone())));
            let created = output(
                target,
                &[
                    "volume",
                    "create",
                    "--label",
                    &format!("rs-termix.restore={token}"),
                    &name,
                ],
            )
            .await;
            if created.as_ref().is_err_and(refused) {
                target.job.partial(None);
            }
            created?;
            let label = output(
                target,
                &[
                    "volume",
                    "inspect",
                    "--format",
                    "{{index .Labels \"rs-termix.restore\"}}",
                    &name,
                ],
            )
            .await?;
            if label.trim() != token {
                target.job.partial(None);
                bail!("Volume creation raced with another creator; restore refused");
            }
            let volume = VolumeName::parse(&name)?;
            let token = backup::token()?;
            const FAILED: &str = "Volume restore failed; new volume may contain partial data";
            if remote {
                let (run, remove) = scripted(target, &volume, &token, true)?;
                let file = ArchiveName::parse(&file)?;
                let body = guard::load_archive(&run, &file, &token).undo(&remove);
                backup::run_body(target, &body, FAILED).await?;
                target.job.partial(None);
                return Ok(format!("Verified and restored volume {name}"));
            }
            let args = helper(&volume, &token, true);
            let refs: Vec<_> = args.iter().map(String::as_str).collect();
            let mut cmd = target.docker(&refs)?;
            cmd.stdin_piped();
            target.job.helper(Some(helper_name(&token)));
            let (mut running, errors) = target
                .spawn(&mut cmd, "Cannot start volume restore")
                .await?;
            let mut sent = Ok(());
            if let Some(ref mut source) = source {
                let mut stdin = running.stdin.take().context("Missing restore stream")?;
                sent = async {
                    tokio::io::copy(source, &mut stdin).await?;
                    stdin.shutdown().await
                }
                .await;
            }
            target.finish(running, errors, FAILED).await?;
            sent.context(FAILED)?;
            target.job.partial(None);
            Ok(format!("Verified and restored volume {name}"))
        }
        _ => bail!("Not a volume modification"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn validates_names_and_mounts() {
        for name in ["", "-v", "../x", "a,b", "a/b", "a;id", "$(id)", "é"] {
            assert!(valid(name).is_err());
        }
        valid("data_1.foo-bar").unwrap();
        let volume = VolumeName::parse("data").unwrap();
        let token = Token::parse(&"0".repeat(32)).unwrap();
        let args = helper(&volume, &token, false);
        assert!(
            args.iter()
                .any(|s| s == "type=volume,src=data,dst=/volume,readonly,volume-nocopy")
        );
        assert!(args.iter().any(|s| s == "none"));
        assert!(!args.iter().any(|s| s == "sh"));
    }
}
