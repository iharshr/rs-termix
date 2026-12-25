//! The text a user can attach to a bug report.
use super::{LOG_NAME, bounded, crash_files, data_dir, log_dir, redact, rotated, system, utc};
use std::{
    fmt::Write as _,
    fs,
    io::Read as _,
    path::{Path, PathBuf},
    process::Stdio,
    time::{Duration, SystemTime},
};
use tokio::io::AsyncReadExt as _;

const LOG_TAIL: usize = 64 * 1024;
const CRASH_BYTES: usize = 32 * 1024;
const TOOL_TIMEOUT: Duration = Duration::from_secs(5);

/// Collect one redacted text bundle for the catalog at `db`. It runs only
/// `--version` on installed tools and never opens the catalog as a database,
/// so it also works when the catalog is locked or damaged.
pub(crate) async fn report(db: &Path) -> String {
    let dir = data_dir(db);
    let tools = futures_util::future::join_all(TOOLS.iter().map(|tool| describe(tool, &dir))).await;
    let mut out = format!(
        "rs-termix diagnostics\ntime: {}\nversion: {}\nsystem: {}\nbuild: {}, desktop {}\ndata directory: {}\n\n[tools]\n",
        utc(SystemTime::now()),
        env!("CARGO_PKG_VERSION"),
        system(),
        if cfg!(debug_assertions) {
            "debug"
        } else {
            "release"
        },
        if cfg!(feature = "desktop") {
            "enabled"
        } else {
            "disabled"
        },
        redact(&dir.display().to_string()),
    );
    for tool in tools {
        let _ = writeln!(out, "{tool}");
    }
    let _ = write!(out, "\n[catalog]\n{}\n[latest crash]\n", catalog(db));
    let logs = log_dir(db);
    out.push_str(&match crash_files(&logs).last().map(fs::read) {
        Some(Ok(bytes)) => section(&bounded(
            &redact(&String::from_utf8_lossy(&bytes)),
            CRASH_BYTES,
        )),
        Some(Err(_)) => "unreadable\n".into(),
        None => "none\n".into(),
    });
    out.push_str("\n[log]\n");
    out.push_str(&section(&log_tail(&logs)));
    out
}
fn section(text: &str) -> String {
    match text.trim_end() {
        "" => "empty\n".into(),
        text => format!("{text}\n"),
    }
}

fn log_tail(dir: &Path) -> String {
    let mut bytes = fs::read(rotated(dir, 1)).unwrap_or_default();
    bytes.extend(fs::read(dir.join(LOG_NAME)).unwrap_or_default());
    let start = match bytes.len().saturating_sub(LOG_TAIL) {
        0 => 0,
        // Begin on a whole record.
        cut => bytes[cut..]
            .iter()
            .position(|b| *b == b'\n')
            .map_or(bytes.len(), |n| cut + n + 1),
    };
    // Records are redacted when written. Repeat it in case the file was edited.
    redact(&String::from_utf8_lossy(&bytes[start..]))
}

fn catalog(db: &Path) -> String {
    let Ok(meta) = fs::metadata(db) else {
        return "missing\n".into();
    };
    if !meta.is_file() {
        return "not a regular file\n".into();
    }
    let mut out = format!("size: {} bytes\n", meta.len());
    let mut wal = db.as_os_str().to_owned();
    wal.push("-wal");
    if let Ok(meta) = fs::metadata(wal) {
        let _ = writeln!(out, "write-ahead log: {} bytes", meta.len());
    }
    // The fixed file header from the SQLite format documentation.
    let mut header = [0; 100];
    let read = fs::File::open(db).and_then(|mut f| f.read_exact(&mut header));
    if read.is_err() || !header.starts_with(b"SQLite format 3\0") {
        out.push_str("header: not a readable SQLite database\n");
        return out;
    }
    let number = |at: usize| u32::from_be_bytes(header[at..at + 4].try_into().unwrap());
    let page_size = match u16::from_be_bytes([header[16], header[17]]) {
        1 => 65_536,
        n => u32::from(n),
    };
    let _ = writeln!(
        out,
        "page size: {page_size}\npages: {}\nschema changes: {}\nuser version: {}",
        number(28),
        number(40),
        number(60)
    );
    out
}

struct Tool {
    name: &'static str,
    version: &'static str,
}
const TOOLS: [Tool; 6] = [
    Tool {
        name: "ssh",
        version: "-V",
    },
    Tool {
        name: "docker",
        version: "--version",
    },
    Tool {
        name: "openconnect",
        version: "--version",
    },
    Tool {
        name: "terraform",
        version: "--version",
    },
    Tool {
        name: "ansible-playbook",
        version: "--version",
    },
    Tool {
        name: "git",
        version: "--version",
    },
];

/// Locations the application uses regardless of PATH, then PATH itself.
fn find(name: &str) -> Option<PathBuf> {
    let exe = format!("{name}{}", std::env::consts::EXE_SUFFIX);
    let mut dirs = Vec::new();
    match name {
        "ssh" => {
            return Some(crate::terminal::ssh_binary().into()).filter(|p: &PathBuf| p.is_file());
        }
        "openconnect" if cfg!(windows) => {
            if let Some(dir) = std::env::current_exe()
                .ok()
                .as_deref()
                .and_then(Path::parent)
            {
                dirs.push(dir.join("vpn"));
            }
        }
        "openconnect" => dirs.extend(["/usr/bin", "/usr/sbin"].map(PathBuf::from)),
        _ => {}
    }
    let path = std::env::var_os("PATH").unwrap_or_default();
    dirs.extend(std::env::split_paths(&path).filter(|dir| dir.is_absolute()));
    dirs.into_iter().map(|d| d.join(&exe)).find(|p| p.is_file())
}
async fn describe(tool: &Tool, dir: &Path) -> String {
    let Some(path) = find(tool.name) else {
        return format!("{}: not found", tool.name);
    };
    let version = tokio::time::timeout(TOOL_TIMEOUT, version(&path, tool.version, dir))
        .await
        .unwrap_or_else(|_| "version check timed out".into());
    format!(
        "{}: {} ({version})",
        tool.name,
        redact(&path.display().to_string())
    )
}
/// The first bytes of a stream. Closes it afterwards, so that a tool which
/// prints without end stops instead of holding the other stream open.
async fn start_of(stream: impl tokio::io::AsyncRead + Unpin) -> Vec<u8> {
    let mut bytes = Vec::new();
    let _ = stream.take(4096).read_to_end(&mut bytes).await;
    bytes
}
async fn version(path: &Path, argument: &str, dir: &Path) -> String {
    let mut command = tokio::process::Command::new(path);
    command
        .arg(argument)
        .env_clear()
        .env("LC_ALL", "C")
        // Terraform otherwise asks a public service about newer versions.
        .env("CHECKPOINT_DISABLE", "1")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    // Never pass provider keys or tokens from the environment.
    for key in [
        "PATH",
        "HOME",
        "USERPROFILE",
        "SystemRoot",
        "WINDIR",
        "TEMP",
        "TMP",
        "TMPDIR",
    ] {
        if let Some(value) = std::env::var_os(key) {
            command.env(key, value);
        }
    }
    // Some tools read configuration from the working directory.
    if dir.is_dir() {
        command.current_dir(dir);
    }
    #[cfg(windows)]
    command.creation_flags(0x08000000); // CREATE_NO_WINDOW
    let Ok(mut child) = command.spawn() else {
        return "could not start".into();
    };
    let (Some(stdout), Some(stderr)) = (child.stdout.take(), child.stderr.take()) else {
        return "no version output".into();
    };
    let (mut output, errors) = tokio::join!(start_of(stdout), start_of(stderr));
    // OpenSSH prints its version to stderr.
    output.extend(errors);
    let text = redact(&String::from_utf8_lossy(&output));
    let line = text.lines().map(str::trim).find(|l| !l.is_empty());
    let line: String = line
        .unwrap_or("no version output")
        .chars()
        .filter(|c| !c.is_control())
        .collect();
    bounded(&line, 160)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn bundle_describes_a_data_directory_without_secrets() {
        let root = tempfile::tempdir().unwrap();
        let db = root.path().join("hosts.sqlite3");
        rs_termix_core::Store::open(&db).await.unwrap();
        let logs = root.path().join("logs");
        fs::create_dir(&logs).unwrap();
        fs::write(logs.join("rs-termix.log.1"), "older record\n").unwrap();
        fs::write(
            logs.join(LOG_NAME),
            "started\npassword=hunter2\nlast record\n",
        )
        .unwrap();
        fs::write(logs.join("rs-termix-crash-1.txt"), "message: boom\n").unwrap();
        let text = report(&db).await;
        for expected in [
            concat!("version: ", env!("CARGO_PKG_VERSION")),
            std::env::consts::ARCH,
            root.path().to_str().unwrap(),
            "[tools]\nssh: ",
            "\nansible-playbook: ",
            "page size: 4096",
            "[latest crash]\nmessage: boom\n",
            "[log]\nolder record\nstarted\npassword=[redacted]\nlast record\n",
        ] {
            assert!(text.contains(expected), "{expected}\n{text}");
        }
        assert!(!text.contains("hunter2"));
    }
    #[tokio::test]
    async fn bundle_survives_missing_and_damaged_data() {
        let root = tempfile::tempdir().unwrap();
        let db = root.path().join("absent/hosts.sqlite3");
        let text = report(&db).await;
        assert!(text.contains("[catalog]\nmissing\n") && text.contains("[log]\nempty\n"));
        assert!(!db.parent().unwrap().exists());
        let db = root.path().join("hosts.sqlite3");
        fs::write(&db, "not a database").unwrap();
        assert!(catalog(&db).contains("size: 14 bytes\nheader: not a readable"));
    }
    #[test]
    fn log_tail_starts_on_a_whole_record() {
        let root = tempfile::tempdir().unwrap();
        let record = "a short log record\n";
        fs::write(root.path().join(LOG_NAME), record.repeat(10_000)).unwrap();
        let tail = log_tail(root.path());
        assert!(tail.len() <= LOG_TAIL && tail.len() > LOG_TAIL - 2 * record.len());
        assert!(tail.lines().all(|l| l == record.trim_end()));
    }
    #[cfg(unix)]
    #[tokio::test]
    async fn tool_versions_are_bounded_and_isolated() {
        use std::os::unix::fs::PermissionsExt as _;
        let root = tempfile::tempdir().unwrap();
        let script = root.path().join("tool");
        // Write in a child so that a concurrent fork cannot hold the script open.
        let status = std::process::Command::new("/bin/sh")
            .args(["-c", "cat > \"$1\"", "sh"])
            .arg(&script)
            .stdin(Stdio::piped())
            .spawn()
            .and_then(|mut child| {
                use std::io::Write as _;
                child.stdin.take().unwrap().write_all(
                    b"#!/bin/sh\necho \"tool $1 ${CARGO_MANIFEST_DIR:-clean}\" >&2\n[ \"$1\" = long ] && exec yes long\n",
                )?;
                child.wait()
            })
            .unwrap();
        assert!(status.success());
        fs::set_permissions(&script, fs::Permissions::from_mode(0o700)).unwrap();
        assert_eq!(version(&script, "-V", root.path()).await, "tool -V clean");
        assert!(version(&script, "long", root.path()).await.len() < 200);
        assert_eq!(
            version(&root.path().join("absent"), "-V", root.path()).await,
            "could not start"
        );
    }
}
