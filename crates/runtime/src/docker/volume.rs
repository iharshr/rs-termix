//! Named volume archives use an isolated helper and separate archive namespace.
use super::{Op, Row, Target, backup, failure::Failure};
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
        "{detail}\nDefault Docker context. Uses the alpine:3.22 helper with networking disabled. Docker will pull it if missing."
    ))
}
fn helper(mount: &str, restore: bool) -> Vec<String> {
    let mut args: Vec<String> = [
        "run",
        "--rm",
        "--pull=missing",
        "--network",
        "none",
        "--read-only",
        "--security-opt",
        "no-new-privileges",
        "--mount",
    ]
    .into_iter()
    .map(str::to_owned)
    .collect();
    args.push(mount.into());
    if restore {
        args.push("-i".into());
    }
    args.extend(["alpine:3.22", "tar"].into_iter().map(str::to_owned));
    args.extend(
        if restore {
            ["-xpf", "-", "-C", "/volume"]
        } else {
            ["-cpf", "-", "-C", "/volume"]
        }
        .into_iter()
        .map(str::to_owned),
    );
    if !restore {
        args.push(".".into());
    }
    args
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
            let args = helper(
                &format!("type=volume,src={name},dst=/volume,readonly,volume-nocopy"),
                false,
            );
            let refs: Vec<_> = args.iter().map(String::as_str).collect();
            let prefix = backup::volume_prefix(&name);
            if remote {
                return backup::save_remote_command(
                    target,
                    &prefix,
                    &target.remote_command(&refs)?,
                    local,
                )
                .await;
            }
            let (temp, mut file) = backup::temporary(&target.dir).await?;
            let mut cmd = target.docker(&refs)?;
            cmd.stdout_piped();
            let (mut running, errors) =
                target.spawn(&mut cmd, "Cannot start volume backup").await?;
            let (digest, size) = backup::stream(
                &mut running.stdout.take().context("Missing backup stream")?,
                &mut file,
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
            output(
                target,
                &[
                    "volume",
                    "create",
                    "--label",
                    &format!("rs-termix.restore={token}"),
                    &name,
                ],
            )
            .await?;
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
            ensure!(
                label.trim() == token,
                "Volume creation raced with another creator; restore refused"
            );
            let args = helper(
                &format!("type=volume,src={name},dst=/volume,volume-nocopy"),
                true,
            );
            let refs: Vec<_> = args.iter().map(String::as_str).collect();
            let mut cmd = if remote {
                let docker = target.remote_command(&refs)?;
                let script = format!(
                    "set -eu; d={}; test ! -L \"$d\"; p=\"$d/{file}\"; test -f \"$p\"; test ! -L \"$p\"; printf '%s  %s\\n' '{expected}' \"$p\" | sha256sum -c - >/dev/null; {docker} < \"$p\"",
                    backup::REMOTE_DIR
                );
                target.ssh(&script)?
            } else {
                target.docker(&refs)?
            };
            if !remote {
                cmd.stdin_piped();
            }
            const FAILED: &str = "Volume restore failed; new volume may contain partial data";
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
        let args = helper(
            "type=volume,src=data,dst=/volume,readonly,volume-nocopy",
            false,
        );
        assert!(args.iter().any(|s| s == "none"));
        assert!(!args.iter().any(|s| s == "sh"));
    }
}
