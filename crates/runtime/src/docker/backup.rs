//! Docker archives are streamed, with their digest embedded in a strict filename.
use super::{
    Row, Target, guard,
    jobs::Report,
    values::{ArchiveName, ArchivePrefix, ImageId, ImageRef, Token},
};
use anyhow::{Context, Result, bail, ensure};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    path::{Path, PathBuf},
    time::UNIX_EPOCH,
};
use tokio::{
    fs::{self, File, OpenOptions},
    io::{AsyncRead, AsyncReadExt, AsyncSeekExt, AsyncWriteExt},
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

pub(super) fn parts(file: &str) -> Result<(&str, &str)> {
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
    progress: &Report,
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
        progress.bytes(n as u64);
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
    cmd.stdout_piped();
    let (mut running, errors) = target
        .spawn(&mut cmd, "Cannot start remote backup operation")
        .await?;
    let mut data = Vec::new();
    running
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
    target
        .finish(running, errors, "Remote backup operation failed")
        .await?;
    Ok(data)
}

/// Run a job body on the server and give back what it printed.
pub(super) async fn run_body(target: &Target, body: &guard::Body, action: &str) -> Result<String> {
    let invocation = target.ssh(&body.remote())?;
    let mut output = String::new();
    target
        .run_cancellable(invocation, action, &target.job.cancel, &mut |line| {
            if output.len() < 1024 {
                output.push_str(line);
            }
        })
        .await?;
    Ok(output)
}

/// `command` writes the archive to its output on the server.
pub(super) async fn save_remote(
    target: &Target,
    prefix: &ArchivePrefix,
    command: &guard::Command,
    token: &Token,
    helper: Option<&guard::Command>,
    local: bool,
    tag: Option<&ImageRef>,
) -> Result<String> {
    let mut body = match tag {
        Some(tag) => guard::save_tagged(command, prefix, token, tag),
        None => guard::save_archive(command, prefix, token),
    };
    if let Some(remove) = helper {
        body = body.undo(remove);
    }
    let name = run_body(target, &body, "Cannot start remote backup operation").await?;
    let name = name.as_str();
    let image = prefix.as_str();
    let (saved_image, digest) = parts(name)?;
    ensure!(
        saved_image == image && name.ends_with(&format!(".{}.tar", token.as_str())),
        "Unexpected remote archive"
    );
    if local {
        let (temp, mut file) = temporary(&target.dir).await?;
        let script = format!(
            "set -eu; d={REMOTE_DIR}; test ! -L \"$d\"; test -f \"$d/{name}\"; test ! -L \"$d/{name}\"; cat \"$d/{name}\""
        );
        let mut cmd = target.ssh(&script)?;
        cmd.stdout_piped();
        let (mut running, errors) = target
            .spawn(&mut cmd, "Cannot download Docker backup")
            .await?;
        let (actual, _) = stream(
            &mut running
                .stdout
                .take()
                .context("Cannot download Docker backup")?,
            &mut file,
            &target.job.report,
        )
        .await?;
        target
            .finish(running, errors, "Backup download failed")
            .await?;
        ensure!(
            actual == digest,
            "Docker backup checksum mismatch. The remote copy may still exist."
        );
        file.sync_all().await.context("Cannot persist backup")?;
        verify(&mut file, digest).await?;
        fs::hard_link(&temp.0, target.dir.join(name))
            .await
            .context("Cannot publish backup without overwriting")?;
        if let Some(tag) = tag {
            note(&target.dir, name, tag).await;
        }
    }
    Ok(format!("Saved Docker archive; SHA-256 {digest}"))
}

/// Names a job's partial file and helper container.
pub(super) fn token() -> Result<Token> {
    Token::parse(&uuid::Uuid::new_v4().simple().to_string())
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
    let tag = tag_of(target, id).await;
    if remote {
        let value = ImageId::parse(id)?;
        let command = target.command()?.args(&["image", "save"]).arg(&value);
        let prefix = ArchivePrefix::image(&value);
        let tag = tag.as_ref();
        return save_remote(target, &prefix, &command, &token()?, None, local, tag).await;
    }
    let (temp, mut file) = temporary(&target.dir).await?;
    let mut command = target.docker(&["image", "save", id])?;
    command.stdout_piped();
    let (mut running, errors) = target
        .spawn(&mut command, "Cannot start Docker image save")
        .await?;
    let (digest, size) = stream(
        &mut running
            .stdout
            .take()
            .context("Cannot read Docker image save")?,
        &mut file,
        &target.job.report,
    )
    .await?;
    target
        .finish(running, errors, "Docker image save failed")
        .await?;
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
        if let Some(tag) = &tag {
            note(&target.dir, &name, tag).await;
        }
    }
    Ok(format!("Saved {size} bytes; SHA-256 {digest}"))
}

pub(super) async fn load(target: &Target, name: &str, remote: bool) -> Result<String> {
    ensure!(valid_name(name), "Choose an image archive");
    if remote {
        ensure!(target.remote(), "Remote backup requires an SSH target");
        let command = target.command()?.args(&["image", "load"]);
        let body = guard::load_archive(&command, &ArchiveName::parse(name)?, &token()?);
        run_body(target, &body, "Docker image load failed").await?;
        return Ok("Docker image archive verified and loaded".into());
    }
    let mut file = verified_file(&target.dir, name).await?;
    let mut cmd = target.docker(&["image", "load"])?;
    cmd.stdin_piped();
    let (mut running, errors) = target
        .spawn(&mut cmd, "Cannot start Docker image load")
        .await?;
    let mut input = running
        .stdin
        .take()
        .context("Cannot write Docker image load")?;
    let sent = async {
        tokio::io::copy(&mut file, &mut input).await?;
        input.shutdown().await
    }
    .await;
    drop(input);
    target
        .finish(running, errors, "Docker image load failed")
        .await?;
    sent.context("Docker image load failed")?;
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

/// The tag an image is known by, for the note beside its archive.
async fn tag_of(target: &Target, id: &str) -> Option<ImageRef> {
    let args = ["image", "inspect", "--format", "{{json .RepoTags}}", id];
    let tags: Vec<String> =
        serde_json::from_str(target.read(&args, false).await.ok()?.trim()).ok()?;
    tags.iter()
        .filter_map(|tag| ImageRef::parse(tag).ok())
        .find(|tag| !super::listing::recovery_tag(tag))
}

#[derive(Serialize, Deserialize)]
struct Note {
    tag: String,
}

fn note_path(dir: &Path, name: &str) -> PathBuf {
    dir.join(format!("{name}.json"))
}

/// Without it the archive is as good, so a failure is not one of the backup.
async fn note(dir: &Path, name: &str, tag: &ImageRef) {
    let note = Note {
        tag: tag.as_str().into(),
    };
    let Ok(text) = serde_json::to_vec(&note) else {
        return;
    };
    let mut options = OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    options.mode(0o600);
    if let Ok(mut file) = options.open(note_path(dir, name)).await {
        let _ = file.write_all(&text).await;
        let _ = file.flush().await;
    }
}

fn noted(text: &[u8]) -> Option<String> {
    let note: Note = serde_json::from_slice(text).ok()?;
    ImageRef::parse(&note.tag).ok()?;
    Some(note.tag)
}

/// What is known about one archive.
#[derive(Clone, Debug, Serialize, PartialEq, Eq)]
pub(crate) struct BackupRow {
    pub(crate) file: String,
    /// On the SSH server, not on this machine.
    pub(crate) remote: bool,
    /// `image` or `volume`.
    pub(crate) kind: &'static str,
    /// The image ID, or the name of the volume.
    pub(crate) subject: String,
    pub(crate) size: u64,
    /// Seconds since 1970. 0 if unknown.
    pub(crate) created: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) tag: Option<String>,
}

fn entry(
    name: &str,
    remote: bool,
    size: u64,
    created: u64,
    tag: Option<String>,
) -> Option<BackupRow> {
    let (prefix, _) = parts(name).ok()?;
    let (kind, subject) = match volume_label(prefix) {
        Some(volume) => ("volume", volume),
        None => ("image", format!("sha256:{prefix}")),
    };
    Some(BackupRow {
        file: name.into(),
        remote,
        kind,
        subject,
        size,
        created,
        tag,
    })
}

async fn local_list(dir: &Path, found: &mut Vec<BackupRow>) -> Result<()> {
    if !fs::try_exists(dir)
        .await
        .context("Cannot inspect Docker backups")?
    {
        return Ok(());
    }
    let data = fs::symlink_metadata(dir)
        .await
        .context("Cannot inspect Docker backups")?;
    ensure!(
        data.is_dir() && !data.file_type().is_symlink(),
        "Invalid backup directory"
    );
    let mut entries = fs::read_dir(dir)
        .await
        .context("Cannot list Docker backups")?;
    while let Some(item) = entries
        .next_entry()
        .await
        .context("Cannot list Docker backups")?
    {
        let name = item.file_name().to_string_lossy().into_owned();
        if parts(&name).is_err() || found.len() >= 10_000 {
            continue;
        }
        // Does not follow a link.
        let data = item
            .metadata()
            .await
            .context("Cannot inspect Docker backup")?;
        if !data.is_file() {
            continue;
        }
        let created = data.modified().ok();
        let created = created.and_then(|t| t.duration_since(UNIX_EPOCH).ok());
        let mut tag = None;
        let note = note_path(dir, &name);
        if fs::symlink_metadata(&note)
            .await
            .is_ok_and(|m| m.is_file() && m.len() <= 1024)
        {
            tag = fs::read(&note).await.ok().and_then(|text| noted(&text));
        }
        let created = created.map_or(0, |t| t.as_secs());
        found.extend(entry(&name, false, data.len(), created, tag));
    }
    Ok(())
}

async fn remote_list(target: &Target, found: &mut Vec<BackupRow>) -> Result<()> {
    let script = format!(
        "set -eu; d={REMOTE_DIR}; if test -d \"$d\"; then test ! -L \"$d\"; for f in \"$d\"/*.tar; do \
         test -f \"$f\" || continue; test ! -L \"$f\" || continue; \
         m=$(stat -c '%s %Y' \"$f\" 2>/dev/null || stat -f '%z %m' \"$f\" 2>/dev/null || echo '0 0'); t=; \
         if test -f \"$f.json\" && test ! -L \"$f.json\"; then t=$(head -c 1024 \"$f.json\" | tr -d '\\n\\t'); fi; \
         printf '%s\\t%s\\t%s\\n' \"${{f##*/}}\" \"$m\" \"$t\"; done; fi"
    );
    let command = format!("exec /bin/sh -c {}", guard::quote(&script));
    let mut cmd = target.ssh(&command)?;
    cmd.stdout_piped();
    let (mut running, errors) = target.spawn(&mut cmd, "Cannot list remote backups").await?;
    let mut bytes = Vec::new();
    running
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
    target
        .finish(running, errors, "Cannot list remote backups")
        .await?;
    let listing = std::str::from_utf8(&bytes).context("Invalid remote backup listing")?;
    found.extend(listing.lines().filter_map(|line| {
        let mut fields = line.splitn(3, '\t');
        let name = fields.next()?;
        let mut data = fields.next().unwrap_or_default().split_whitespace();
        let mut number = || data.next().and_then(|n| n.parse().ok()).unwrap_or(0);
        let (size, created) = (number(), number());
        let tag = fields.next().and_then(|text| noted(text.as_bytes()));
        entry(name, true, size, created, tag)
    }));
    Ok(())
}

/// Newest first: the rows of the older pages, and what is known of each.
pub(super) async fn list(target: &Target) -> Result<(Vec<Row>, Vec<BackupRow>)> {
    let mut found = Vec::new();
    local_list(&target.dir, &mut found).await?;
    if target.remote() {
        remote_list(target, &mut found).await?;
    }
    found.sort_by(|a, b| b.created.cmp(&a.created).then_with(|| a.file.cmp(&b.file)));
    found.truncate(1000);
    let rows = found
        .iter()
        .filter_map(|b| row(&b.file, b.remote))
        .collect();
    Ok((rows, found))
}

/// Remove one archive and its note. Nothing else can be named.
pub(super) async fn delete(target: &Target, name: &str, remote: bool) -> Result<String> {
    parts(name)?;
    if remote {
        ensure!(target.remote(), "Remote backup requires an SSH target");
        let script = format!(
            "set -eu; d={REMOTE_DIR}; test ! -L \"$d\"; p=\"$d/{name}\"; test -f \"$p\"; test ! -L \"$p\"; rm -f -- \"$p\" \"$p.json\""
        );
        let command = format!("exec /bin/sh -c {}", guard::quote(&script));
        remote_output(target, &command, 1024).await?;
    } else {
        let folder = fs::symlink_metadata(&target.dir)
            .await
            .context("Cannot inspect backup directory")?;
        ensure!(folder.is_dir(), "Invalid backup directory");
        let path = target.dir.join(name);
        let data = fs::symlink_metadata(&path)
            .await
            .context("That backup is not there any more.")?;
        ensure!(data.is_file(), "Backup must be a regular file");
        fs::remove_file(&path)
            .await
            .context("Cannot delete the backup")?;
        let _ = fs::remove_file(note_path(&target.dir, name)).await;
    }
    Ok("Backup deleted.".into())
}

/// Held back until the digest matches, so that a damaged archive never
/// completes.
const HELD: usize = 64 * 1024;

/// An archive as it is sent: hashed on the way, the end only if it is whole.
pub(super) fn checked(
    file: File,
    expected: String,
) -> impl futures_util::Stream<Item = std::io::Result<Vec<u8>>> + Send {
    let start = Some((file, Sha256::new(), Vec::new()));
    futures_util::stream::try_unfold(start, move |state| {
        let expected = expected.clone();
        async move {
            let Some((mut file, mut hash, mut held)) = state else {
                return Ok(None);
            };
            let mut chunk = vec![0u8; 64 * 1024];
            loop {
                let read = file.read(&mut chunk).await?;
                if read == 0 {
                    if format!("{:x}", hash.finalize()) != expected {
                        return Err(std::io::Error::other("Docker backup checksum mismatch"));
                    }
                    return Ok(Some((held, None)));
                }
                hash.update(&chunk[..read]);
                held.extend_from_slice(&chunk[..read]);
                if held.len() > HELD {
                    let out = held.drain(..held.len() - HELD).collect();
                    return Ok(Some((out, Some((file, hash, held)))));
                }
            }
        }
    })
}

/// A backup of this machine to be sent: the file, its size and its digest.
pub(super) async fn open(dir: &Path, name: &str) -> Result<(File, u64, String)> {
    let (_, expected) = parts(name)?;
    let folder = fs::symlink_metadata(dir)
        .await
        .context("Cannot inspect backup directory")?;
    ensure!(folder.is_dir(), "Invalid backup directory");
    let path = dir.join(name);
    let data = fs::symlink_metadata(&path)
        .await
        .context("Cannot inspect backup")?;
    ensure!(data.is_file(), "Backup must be a regular file");
    let file = File::open(path).await.context("Cannot open backup")?;
    Ok((file, data.len(), expected.into()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn volume_archive_is_verified_but_never_loaded_as_image() {
        let dir =
            std::env::temp_dir().join(format!("rs-termix-volume-test-{}", uuid::Uuid::new_v4()));
        let (temp, mut file) = temporary(&dir).await.unwrap();
        let (digest, _) = stream(
            &mut b"synthetic volume archive".as_slice(),
            &mut file,
            &Report::default(),
        )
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
        let mut target = Target::test(None);
        target.dir = dir.clone();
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
        let (hash, size) = stream(&mut data.as_slice(), &mut file, &Report::default())
            .await
            .unwrap();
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
    async fn a_damaged_archive_never_completes_and_delete_takes_its_note() {
        use futures_util::StreamExt;
        let dir =
            std::env::temp_dir().join(format!("rs-termix-checked-test-{}", uuid::Uuid::new_v4()));
        let data = vec![7u8; 300 * 1024];
        let digest = format!("{:x}", Sha256::digest(&data));
        let name = format!("{}.{digest}.{}.tar", "a".repeat(64), "c".repeat(32));
        fs::create_dir_all(&dir).await.unwrap();
        for damaged in [false, true] {
            let mut bytes = data.clone();
            if damaged {
                bytes[0] = 0;
            }
            fs::write(dir.join(&name), &bytes).await.unwrap();
            let (file, size, expected) = open(&dir, &name).await.unwrap();
            let mut stream = std::pin::pin!(checked(file, expected));
            let (mut sent, mut failed) = (0, false);
            while let Some(chunk) = stream.next().await {
                match chunk {
                    Ok(chunk) => sent += chunk.len() as u64,
                    Err(_) => failed = true,
                }
            }
            assert_eq!(failed, damaged);
            assert_eq!(sent == size, !damaged, "{sent}");
        }
        let tag = ImageRef::parse("demo:v1").unwrap();
        note(&dir, &name, &tag).await;
        let mut found = Vec::new();
        local_list(&dir, &mut found).await.unwrap();
        assert_eq!(found[0].tag.as_deref(), Some("demo:v1"));
        let mut target = Target::test(None);
        target.dir = dir.clone();
        delete(&target, &name, false).await.unwrap();
        assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 0);
        assert!(delete(&target, "../x.tar", false).await.is_err());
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
