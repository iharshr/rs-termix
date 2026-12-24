//! Docker archives are streamed, with their digest embedded in a strict filename.
use super::{Row, Target};
use anyhow::{Context, Result, bail, ensure};
use sha2::{Digest, Sha256};
use std::{
    path::{Path, PathBuf},
    process::Stdio,
};
use tokio::{
    fs::{self, File, OpenOptions},
    io::{AsyncRead, AsyncReadExt, AsyncSeekExt, AsyncWriteExt},
    process::Command,
};

pub(super) const REMOTE_DIR: &str = "\"$HOME/.local/share/rs-termix/docker-backups\"";

pub(super) struct Temporary(pub(super) PathBuf);
impl Drop for Temporary {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

fn hex(s: &str) -> bool {
    s.len() == 64
        && s.bytes()
            .all(|c| c.is_ascii_digit() || (b'a'..=b'f').contains(&c))
}

fn parts(file: &str) -> Result<(&str, &str)> {
    let p: Vec<_> = file.split('.').collect();
    ensure!(
        p.len() == 4
            && (hex(p[0]) || volume_label(p[0]).is_some())
            && hex(p[1])
            && p[2].len() == 32
            && p[2].bytes().all(|c| c.is_ascii_hexdigit())
            && p[3] == "tar",
        "Invalid Docker backup name"
    );
    Ok((p[0], p[1]))
}

pub(super) fn volume_prefix(name: &str) -> String {
    format!(
        "vol-{}",
        name.bytes().map(|b| format!("{b:02x}")).collect::<String>()
    )
}
fn volume_label(prefix: &str) -> Option<String> {
    let encoded = prefix.strip_prefix("vol-")?;
    if !encoded.is_ascii() || encoded.len() % 2 != 0 || encoded.len() > 256 {
        return None;
    }
    let bytes = (0..encoded.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(&encoded[i..i + 2], 16).ok())
        .collect::<Option<Vec<_>>>()?;
    let name = String::from_utf8(bytes).ok()?;
    super::volume::valid(&name).ok()?;
    Some(name)
}
pub(super) fn volume_digest(file: &str) -> Result<&str> {
    let (prefix, digest) = parts(file)?;
    ensure!(volume_label(prefix).is_some(), "Choose a volume archive");
    Ok(digest)
}

async fn directory(dir: &Path) -> Result<()> {
    fs::create_dir_all(dir)
        .await
        .context("Cannot create Docker backup directory")?;
    let m = fs::symlink_metadata(dir)
        .await
        .context("Cannot inspect Docker backup directory")?;
    ensure!(
        m.is_dir() && !m.file_type().is_symlink(),
        "Docker backup directory must be a real directory"
    );
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700))
            .await
            .context("Cannot secure Docker backup directory")?;
    }
    Ok(())
}

pub(super) async fn temporary(dir: &Path) -> Result<(Temporary, File)> {
    directory(dir).await?;
    let path = dir.join(format!(".{}.partial", uuid::Uuid::new_v4().simple()));
    let mut opts = OpenOptions::new();
    opts.write(true).read(true).create_new(true);
    #[cfg(unix)]
    opts.mode(0o600);
    let f = opts
        .open(&path)
        .await
        .context("Cannot create Docker backup")?;
    Ok((Temporary(path), f))
}

pub(super) async fn stream<R: AsyncRead + Unpin>(
    reader: &mut R,
    file: &mut File,
) -> Result<(String, u64)> {
    let mut digest = Sha256::new();
    let mut buffer = vec![0u8; 65536];
    let mut size = 0;
    loop {
        let n = reader
            .read(&mut buffer)
            .await
            .context("Docker backup stream failed")?;
        if n == 0 {
            break;
        }
        file.write_all(&buffer[..n])
            .await
            .context("Cannot write Docker backup")?;
        digest.update(&buffer[..n]);
        size += n as u64;
    }
    file.flush().await.context("Cannot flush Docker backup")?;
    Ok((format!("{:x}", digest.finalize()), size))
}

pub(super) async fn verify(file: &mut File, expected: &str) -> Result<()> {
    file.rewind().await.context("Cannot read Docker backup")?;
    let mut hash = Sha256::new();
    let mut buf = vec![0u8; 65536];
    loop {
        let n = file
            .read(&mut buf)
            .await
            .context("Cannot read Docker backup")?;
        if n == 0 {
            break;
        }
        hash.update(&buf[..n]);
    }
    ensure!(
        format!("{:x}", hash.finalize()) == expected,
        "Docker backup checksum mismatch; load refused"
    );
    file.rewind().await.context("Cannot read Docker backup")?;
    Ok(())
}

pub(super) fn quiet(command: &mut Command) {
    command.stderr(Stdio::null()).kill_on_drop(true);
}

pub(super) fn valid_name(name: &str) -> bool {
    parts(name).is_ok_and(|(prefix, _)| hex(prefix))
}

pub(super) async fn verified_file(dir: &Path, name: &str) -> Result<File> {
    let (_, expected) = parts(name)?;
    let metadata = fs::symlink_metadata(dir)
        .await
        .context("Cannot inspect backup directory")?;
    ensure!(
        metadata.is_dir() && !metadata.file_type().is_symlink(),
        "Invalid backup directory"
    );
    let path = dir.join(name);
    let metadata = fs::symlink_metadata(&path)
        .await
        .context("Cannot inspect backup")?;
    ensure!(
        metadata.is_file() && !metadata.file_type().is_symlink(),
        "Backup must be a regular file"
    );
    let mut file = File::open(path).await.context("Cannot open backup")?;
    verify(&mut file, expected).await?;
    Ok(file)
}

pub(super) async fn remote_output(target: &Target, script: &str, limit: u64) -> Result<Vec<u8>> {
    let mut cmd = target.ssh(script)?;
    quiet(&mut cmd);
    cmd.stdin(Stdio::null()).stdout(Stdio::piped());
    let mut child = cmd
        .spawn()
        .context("Cannot start remote backup operation")?;
    let mut data = Vec::new();
    child
        .stdout
        .take()
        .context("Cannot read remote backup operation")?
        .take(limit + 1)
        .read_to_end(&mut data)
        .await
        .context("Remote backup operation failed")?;
    ensure!(
        data.len() as u64 <= limit,
        "Remote backup response exceeds limit"
    );
    ensure!(
        child
            .wait()
            .await
            .context("Remote backup operation failed")?
            .success(),
        "Remote backup operation failed"
    );
    Ok(data)
}

pub(super) async fn save_remote_command(
    target: &Target,
    image: &str,
    docker: &str,
    local: bool,
) -> Result<String> {
    let token = uuid::Uuid::new_v4().simple().to_string();
    let script = format!(
        "set -eu; umask 077; d={REMOTE_DIR}; mkdir -p \"$d\"; test ! -L \"$d\"; chmod 700 \"$d\"; p=\"$d/.{token}.partial\"; (set -C; : > \"$p\"); trap 'rm -f -- \"$p\"' EXIT HUP INT TERM; {docker} > \"$p\"; test -s \"$p\"; h=$(sha256sum \"$p\"); h=${{h%% *}}; n=\"{image}.$h.{token}.tar\"; ln \"$p\" \"$d/$n\"; printf '%s' \"$n\""
    );
    let output = remote_output(target, &script, 1024).await?;
    let name = std::str::from_utf8(&output).context("Invalid remote backup result")?;
    let (saved_image, digest) = parts(name)?;
    ensure!(
        saved_image == image && name.ends_with(&format!(".{token}.tar")),
        "Unexpected remote archive"
    );
    if local {
        let (temp, mut file) = temporary(&target.dir).await?;
        let script = format!(
            "set -eu; d={REMOTE_DIR}; test ! -L \"$d\"; test -f \"$d/{name}\"; test ! -L \"$d/{name}\"; cat \"$d/{name}\""
        );
        let mut cmd = target.ssh(&script)?;
        quiet(&mut cmd);
        cmd.stdin(Stdio::null()).stdout(Stdio::piped());
        let mut child = cmd.spawn().context("Cannot download Docker backup")?;
        let (actual, _) = stream(
            &mut child
                .stdout
                .take()
                .context("Cannot download Docker backup")?,
            &mut file,
        )
        .await?;
        ensure!(
            child
                .wait()
                .await
                .context("Backup download failed")?
                .success(),
            "Backup download failed"
        );
        ensure!(
            actual == digest,
            "Docker backup checksum mismatch. The remote copy may still exist."
        );
        file.sync_all().await.context("Cannot persist backup")?;
        verify(&mut file, digest).await?;
        fs::hard_link(&temp.0, target.dir.join(name))
            .await
            .context("Cannot publish backup without overwriting")?;
    }
    Ok(format!("Saved Docker archive; SHA-256 {digest}"))
}

pub(super) async fn save(target: &Target, id: &str, local: bool, remote: bool) -> Result<String> {
    let image = id
        .strip_prefix("sha256:")
        .filter(|s| hex(s))
        .context("Invalid immutable Docker image ID")?;
    ensure!(local || remote, "Choose a backup destination");
    ensure!(
        !remote || target.remote(),
        "Remote backup requires an SSH target"
    );
    if remote {
        return save_remote_command(
            target,
            image,
            &target.remote_command(&["image", "save", id])?,
            local,
        )
        .await;
    }
    let (temp, mut file) = temporary(&target.dir).await?;
    let mut command = target.docker(&["image", "save", id])?;
    quiet(&mut command);
    command.stdout(Stdio::piped()).stdin(Stdio::null());
    let mut child = command.spawn().context("Cannot start Docker image save")?;
    let (digest, size) = stream(
        &mut child
            .stdout
            .take()
            .context("Cannot read Docker image save")?,
        &mut file,
    )
    .await?;
    ensure!(
        child
            .wait()
            .await
            .context("Docker image save failed")?
            .success(),
        "Docker image save failed"
    );
    ensure!(size > 0, "Docker returned an empty image archive");
    file.sync_all()
        .await
        .context("Cannot persist Docker backup")?;
    verify(&mut file, &digest).await?;
    let name = format!("{image}.{digest}.{}.tar", uuid::Uuid::new_v4().simple());
    if local {
        fs::hard_link(&temp.0, target.dir.join(&name))
            .await
            .context("Cannot publish Docker backup without overwriting")?;
    }
    Ok(format!("Saved {size} bytes; SHA-256 {digest}"))
}

pub(super) async fn load(target: &Target, name: &str, remote: bool) -> Result<String> {
    ensure!(valid_name(name), "Choose an image archive");
    let (_, expected) = parts(name)?;
    if remote {
        ensure!(target.remote(), "Remote backup requires an SSH target");
        let docker = target.remote_command(&["image", "load"])?;
        let script = format!(
            "set -eu; d={REMOTE_DIR}; test ! -L \"$d\"; p=\"$d/{name}\"; test -f \"$p\"; test ! -L \"$p\"; printf '%s  %s\\n' '{expected}' \"$p\" | sha256sum -c - >/dev/null; {docker} < \"$p\" > /dev/null"
        );
        remote_output(target, &script, 1024).await?;
        return Ok("Docker image archive verified and loaded".into());
    }
    let mut file = verified_file(&target.dir, name).await?;
    let mut cmd = target.docker(&["image", "load"])?;
    quiet(&mut cmd);
    cmd.stdin(Stdio::piped()).stdout(Stdio::null());
    let mut child = cmd.spawn().context("Cannot start Docker image load")?;
    let mut input = child
        .stdin
        .take()
        .context("Cannot write Docker image load")?;
    tokio::io::copy(&mut file, &mut input)
        .await
        .context("Docker image load failed")?;
    input.shutdown().await.context("Docker image load failed")?;
    drop(input);
    ensure!(
        child
            .wait()
            .await
            .context("Docker image load failed")?
            .success(),
        "Docker image load failed"
    );
    Ok("Docker image archive verified and loaded".into())
}

fn row(name: &str, remote: bool) -> Option<Row> {
    let (image, _) = parts(name).ok()?;
    if let Some(volume) = volume_label(image) {
        return Some(Row {
            kind: if remote { "vol_remote" } else { "vol_local" }.into(),
            id: name.into(),
            name: format!("Volume {volume}"),
            image: volume,
            status: "SHA-256 checked before restore".into(),
            ..Row::default()
        });
    }
    Some(Row {
        kind: if remote { "remote" } else { "local" }.into(),
        id: name.into(),
        name: format!("Image {} · copy {}", &image[..12], &name[130..138]),
        image: format!("sha256:{image}"),
        status: "SHA-256 checked before load".into(),
        ..Row::default()
    })
}

pub(super) async fn list(target: &Target) -> Result<Vec<Row>> {
    let mut rows = Vec::new();
    if fs::try_exists(&target.dir)
        .await
        .context("Cannot inspect Docker backups")?
    {
        let dir = fs::symlink_metadata(&target.dir)
            .await
            .context("Cannot inspect Docker backups")?;
        ensure!(
            dir.is_dir() && !dir.file_type().is_symlink(),
            "Invalid backup directory"
        );
        let mut entries = fs::read_dir(&target.dir)
            .await
            .context("Cannot list Docker backups")?;
        while let Some(entry) = entries
            .next_entry()
            .await
            .context("Cannot list Docker backups")?
        {
            if rows.len() >= 1000 {
                break;
            }
            if entry
                .file_type()
                .await
                .context("Cannot inspect Docker backup")?
                .is_file()
                && let Some(row) = row(&entry.file_name().to_string_lossy(), false)
            {
                rows.push(row);
            }
        }
    }
    if target.remote() {
        let script = format!(
            "set -eu; d={REMOTE_DIR}; if test -d \"$d\"; then test ! -L \"$d\"; find \"$d\" -maxdepth 1 -type f -name '*.tar' -exec basename {{}} \\;; fi"
        );
        let mut cmd = target.ssh(&script)?;
        quiet(&mut cmd);
        cmd.stdin(Stdio::null()).stdout(Stdio::piped());
        let mut child = cmd.spawn().context("Cannot list remote backups")?;
        let mut bytes = Vec::new();
        child
            .stdout
            .take()
            .context("Cannot list remote backups")?
            .take(1024 * 1024 + 1)
            .read_to_end(&mut bytes)
            .await
            .context("Cannot list remote backups")?;
        if bytes.len() > 1024 * 1024 {
            bail!("Remote backup listing exceeds limit");
        }
        ensure!(
            child
                .wait()
                .await
                .context("Cannot list remote backups")?
                .success(),
            "Cannot list remote backups"
        );
        let listing = std::str::from_utf8(&bytes).context("Invalid remote backup listing")?;
        rows.extend(listing.lines().filter_map(|s| row(s, true)).take(1000));
    }
    Ok(rows)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn volume_archive_is_verified_but_never_loaded_as_image() {
        let dir =
            std::env::temp_dir().join(format!("rs-termix-volume-test-{}", uuid::Uuid::new_v4()));
        let (temp, mut file) = temporary(&dir).await.unwrap();
        let (digest, _) = stream(&mut b"synthetic volume archive".as_slice(), &mut file)
            .await
            .unwrap();
        let name = format!(
            "{}.{}.{}.tar",
            volume_prefix("test.data-1"),
            digest,
            uuid::Uuid::new_v4().simple()
        );
        fs::hard_link(&temp.0, dir.join(&name)).await.unwrap();
        assert!(!valid_name(&name));
        assert_eq!(volume_digest(&name).unwrap(), digest);
        assert_eq!(row(&name, false).unwrap().kind, "vol_local");
        assert_eq!(row(&name, true).unwrap().kind, "vol_remote");
        verified_file(&dir, &name).await.unwrap();
        let target = Target {
            identity: None,
            host: None,
            dir: dir.clone(),
        };
        assert!(load(&target, &name, false).await.is_err());
        assert!(load(&target, &name, true).await.is_err());
        file.write_all(b"corruption").await.unwrap();
        assert!(verified_file(&dir, &name).await.is_err());
        drop(file);
        drop(temp);
        fs::remove_dir_all(dir).await.unwrap();
    }

    #[test]
    fn volume_names_are_bounded_and_cannot_inject_paths() {
        for prefix in ["vol-", "vol-ff", "vol-2f", "vol-2428696429", "vol-éé"] {
            assert!(volume_label(prefix).is_none());
        }
        let name = format!(
            "{}.{}.{}.tar",
            volume_prefix(&"a".repeat(64)),
            "b".repeat(64),
            "c".repeat(32)
        );
        assert!(name.len() <= 255);
        assert!(volume_digest(&name).is_ok());
    }

    #[test]
    fn filenames_reject_paths_and_shell_input() {
        let good = format!(
            "{}.{}.{}.tar",
            "a".repeat(64),
            "b".repeat(64),
            "c".repeat(32)
        );
        assert!(parts(&good).is_ok());
        for value in [
            "../image.tar",
            "/tmp/image.tar",
            "x;echo bad",
            "image.tar",
            "",
        ] {
            assert!(parts(value).is_err());
        }
        assert!(parts(&good.replace('c', "$")).is_err());
    }

    #[tokio::test]
    pub(super) async fn streaming_large_archive_verifies_and_detects_corruption() {
        let dir =
            std::env::temp_dir().join(format!("rs-termix-backup-test-{}", uuid::Uuid::new_v4()));
        let (temp, mut file) = temporary(&dir).await.unwrap();
        let data = vec![0x5a; 9 * 1024 * 1024 + 13];
        let (hash, size) = stream(&mut data.as_slice(), &mut file).await.unwrap();
        assert_eq!(size, data.len() as u64);
        assert_eq!(hash, format!("{:x}", Sha256::digest(&data)));
        verify(&mut file, &hash).await.unwrap();
        file.write_all(b"bad").await.unwrap();
        assert!(verify(&mut file, &hash).await.is_err());
        drop(file);
        drop(temp);
        fs::remove_dir(dir).await.unwrap();
    }

    #[tokio::test]
    async fn partials_clean_up_and_publication_cannot_overwrite() {
        let dir =
            std::env::temp_dir().join(format!("rs-termix-backup-test-{}", uuid::Uuid::new_v4()));
        let (temp, file) = temporary(&dir).await.unwrap();
        let path = temp.0.clone();
        let destination = dir.join("existing.tar");
        fs::write(&destination, b"original").await.unwrap();
        assert!(fs::hard_link(&temp.0, &destination).await.is_err());
        assert_eq!(fs::read(&destination).await.unwrap(), b"original");
        drop(file);
        drop(temp);
        assert!(!path.exists());
        fs::remove_file(destination).await.unwrap();
        fs::remove_dir(dir).await.unwrap();
    }
}
