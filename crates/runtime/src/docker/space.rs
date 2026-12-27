//! Whether an archive is likely to fit. It only warns: the sizes are estimates.
use super::{Op, Target, guard, sample};
use serde::Deserialize;
use std::{path::Path, time::Duration};
use tokio::time::timeout;

const HELPER: &str = "alpine:3.22";

/// What a review of an archive action adds.
pub(super) async fn warnings(target: &Target, op: &Op) -> Vec<String> {
    let mut warnings = Vec::new();
    let (needed, local, remote) = match op {
        Op::Backup { id, local, remote }
        | Op::Update {
            id, local, remote, ..
        } => (image_size(target, id).await, *local, *remote),
        Op::VolumeBackup {
            name,
            local,
            remote,
            ..
        } => (volume_size(target, name).await, *local, *remote),
        _ => (None, false, false),
    };
    if matches!(op, Op::VolumeBackup { .. } | Op::VolumeRestore { .. })
        && missing_helper(target).await
    {
        warnings.push(format!(
            "The helper image {HELPER} is not on this engine. It will be downloaded first."
        ));
    }
    let Some(needed) = needed else {
        return warnings;
    };
    if local {
        let free = local_free(&target.dir);
        warnings.extend(free.and_then(|free| short(needed, free, "on this machine")));
    }
    if remote && target.remote() {
        let free = remote_free(target).await;
        warnings.extend(free.and_then(|free| short(needed, free, "on the server")));
    }
    warnings
}

async fn missing_helper(target: &Target) -> bool {
    let args = ["image", "inspect", "--format", "{{.Id}}", HELPER];
    let read = timeout(Duration::from_secs(15), target.read(&args, false)).await;
    let Ok(Err(error)) = read else { return false };
    error
        .downcast_ref::<super::failure::Failure>()
        .is_some_and(|f| f.kind == super::failure::Kind::NoImage)
}

async fn image_size(target: &Target, id: &str) -> Option<u64> {
    let args = ["image", "inspect", "--format", "{{.Size}}", id];
    let read = timeout(Duration::from_secs(15), target.read(&args, false)).await;
    read.ok()?.ok()?.trim().parse().ok()
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct VolumeUse {
    name: String,
    size: String,
}

async fn volume_size(target: &Target, name: &str) -> Option<u64> {
    let args = ["system", "df", "-v", "--format", "{{json .Volumes}}"];
    let read = timeout(Duration::from_secs(20), target.read(&args, false)).await;
    let volumes: Vec<VolumeUse> = serde_json::from_str(read.ok()?.ok()?.trim()).ok()?;
    let found = volumes.into_iter().find(|volume| volume.name == name)?;
    sample::bytes(&found.size)
}

fn about(bytes: u64) -> String {
    const GIB: f64 = (1u64 << 30) as f64;
    match bytes >= 1 << 30 {
        true => format!("{:.1} GiB", bytes as f64 / GIB),
        false => format!("{} MiB", bytes.div_ceil(1 << 20)),
    }
}

fn short(needed: u64, free: u64, place: &str) -> Option<String> {
    (needed > free).then(|| {
        format!(
            "About {} needed, {} free {place}.",
            about(needed),
            about(free)
        )
    })
}

/// The free space where `dir` is, or will be made.
fn local_free(dir: &Path) -> Option<u64> {
    free_at(dir.ancestors().find(|path| path.is_dir())?)
}

#[cfg(target_os = "linux")]
fn free_at(path: &Path) -> Option<u64> {
    let stat = rustix::fs::statvfs(path).ok()?;
    Some(stat.f_bavail.saturating_mul(stat.f_frsize))
}

#[cfg(target_os = "macos")]
fn free_at(path: &Path) -> Option<u64> {
    use std::os::unix::ffi::OsStrExt;
    let path = std::ffi::CString::new(path.as_os_str().as_bytes()).ok()?;
    let mut stat = std::mem::MaybeUninit::<libc::statvfs>::uninit();
    // SAFETY: the path ends in NUL and `stat` is written before it is read.
    let stat = unsafe {
        if libc::statvfs(path.as_ptr(), stat.as_mut_ptr()) != 0 {
            return None;
        }
        stat.assume_init()
    };
    Some(u64::from(stat.f_bavail).saturating_mul(stat.f_frsize as u64))
}

#[cfg(windows)]
fn free_at(path: &Path) -> Option<u64> {
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::Storage::FileSystem::GetDiskFreeSpaceExW;
    let path: Vec<u16> = path.as_os_str().encode_wide().chain([0]).collect();
    let mut free = 0;
    // SAFETY: the path ends in NUL and only `free` is written.
    let ok = unsafe {
        GetDiskFreeSpaceExW(
            path.as_ptr(),
            &mut free,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
        )
    };
    (ok != 0).then_some(free)
}

#[cfg(not(any(target_os = "linux", target_os = "macos", windows)))]
fn free_at(_: &Path) -> Option<u64> {
    None
}

/// The available kilobytes of `df -kP`, as bytes.
fn df(text: &str) -> Option<u64> {
    let fields: Vec<_> = text.lines().nth(1)?.split_whitespace().collect();
    let percent = fields.iter().rposition(|field| field.ends_with('%'))?;
    let free: u64 = fields.get(percent.checked_sub(1)?)?.parse().ok()?;
    free.checked_mul(1024)
}

async fn remote_free(target: &Target) -> Option<u64> {
    let text = format!(
        "d={}; while test ! -d \"$d\"; do d=$(dirname \"$d\"); done; df -kP \"$d\"",
        super::backup::REMOTE_DIR
    );
    let command = format!("exec /bin/sh -c {}", guard::quote(&text));
    let read = super::backup::remote_output(target, &command, 4096);
    let output = timeout(Duration::from_secs(15), read).await.ok()?.ok()?;
    df(&String::from_utf8_lossy(&output))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn space_is_read_and_warned_about_only_when_short() {
        let text = "Filesystem 1024-blocks Used Available Capacity Mounted on\n\
                    /dev/sda1 100 50 2097152 3% /home/a b\n";
        assert_eq!(df(text), Some(2 << 30));
        assert_eq!(df("Filesystem\n"), None);
        assert_eq!(
            short(4 << 30, 2 << 30, "on the server").unwrap(),
            "About 4.0 GiB needed, 2.0 GiB free on the server."
        );
        assert_eq!(short(1, 2, "here"), None);
        assert!(local_free(&std::env::temp_dir().join("not/there/yet")).is_some());
    }
}
