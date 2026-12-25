//! Locating the installed tools. GUI launches often inherit a minimal PATH, so
//! the usual install locations are searched after it.
use std::{
    path::{Path, PathBuf},
    time::Duration,
};

use serde::Serialize;
use tokio::process::Command;

use super::{
    output::Log,
    process::{self, Control},
    runner,
};

const TOOLS: [&str; 3] = ["terraform", "ansible-playbook", "git"];
const VERSION_TIMEOUT: Duration = Duration::from_secs(5);

#[derive(Clone, Debug, Default, Serialize)]
pub struct ToolStatus {
    pub name: String,
    pub found: bool,
    pub path: String,
    /// First line of `--version`; empty if the tool did not answer in time.
    pub version: String,
}

/// Absolute PATH entries followed by well-known install locations.
pub(super) fn search_dirs() -> Vec<PathBuf> {
    let path = std::env::var_os("PATH").unwrap_or_default();
    let mut dirs: Vec<PathBuf> = std::env::split_paths(&path).collect();
    let home = std::env::var_os(if cfg!(windows) { "USERPROFILE" } else { "HOME" });
    let mut add = |base: Option<std::ffi::OsString>, rest: &str| {
        if let Some(base) = base {
            dirs.push(Path::new(&base).join(rest));
        }
    };
    if cfg!(windows) {
        add(std::env::var_os("ProgramFiles"), "Git/cmd");
        add(std::env::var_os("LOCALAPPDATA"), "Microsoft/WinGet/Links");
        add(std::env::var_os("ProgramData"), "chocolatey/bin");
        add(home, "scoop/shims");
    } else {
        for dir in [
            "/opt/homebrew/bin",
            "/usr/local/bin",
            "/home/linuxbrew/.linuxbrew/bin",
            "/usr/bin",
            "/snap/bin",
        ] {
            add(Some(dir.into()), "");
        }
        for dir in [
            ".local/bin",
            "bin",
            ".tfenv/bin",
            ".asdf/shims",
            ".local/share/mise/shims",
        ] {
            add(home.clone(), dir);
        }
    }
    dirs.retain(|dir| dir.is_absolute());
    dirs
}

fn runnable(path: &Path) -> bool {
    let Ok(meta) = path.metadata() else {
        return false;
    };
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        meta.is_file() && meta.permissions().mode() & 0o111 != 0
    }
    #[cfg(not(unix))]
    {
        meta.is_file()
    }
}

pub(super) fn locate(name: &str, dirs: &[PathBuf]) -> Option<PathBuf> {
    let exe = format!("{name}{}", std::env::consts::EXE_SUFFIX);
    dirs.iter()
        .filter(|dir| dir.is_absolute())
        .map(|dir| dir.join(&exe))
        .find(|path| runnable(path))
}

/// A shim that hangs must not hold up the whole report for long.
async fn status(name: &str, dirs: &[PathBuf]) -> ToolStatus {
    let mut result = ToolStatus {
        name: name.into(),
        ..Default::default()
    };
    let Some(path) = locate(name, dirs) else {
        return result;
    };
    result.found = true;
    result.path = path.display().to_string();
    let (_sender, mut control) = Control::new(VERSION_TIMEOUT, Log::new(runner::secrets()));
    control.grace = process::PROBE;
    let mut command = Command::new(&path);
    runner::prepare(&mut command)
        .current_dir(std::env::temp_dir())
        .arg("--version");
    if let Ok((exit, stdout)) = process::run(command, &control, false).await
        && exit.success()
    {
        let mut line = Log::new(runner::secrets());
        line.line(stdout.split(|b| *b == b'\n').next().unwrap_or_default());
        result.version = line.render().trim().chars().take(200).collect();
    }
    result
}

pub(super) async fn probe(dirs: &[PathBuf]) -> Vec<ToolStatus> {
    let [terraform, ansible, git] = TOOLS;
    let (a, b, c) = tokio::join!(
        status(terraform, dirs),
        status(ansible, dirs),
        status(git, dirs)
    );
    vec![a, b, c]
}
