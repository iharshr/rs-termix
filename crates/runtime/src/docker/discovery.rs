//! Finding the Docker CLI and, after a failure, other engines on the machine.
use std::{
    ffi::OsStr,
    path::{Path, PathBuf},
};

/// `PATH` first, then, with `well_known`, the usual install locations. Desktop
/// apps launched from Finder or the Dock get a minimal `PATH` that omits most
/// of them.
pub(super) fn find(
    program: &str,
    path: Option<&OsStr>,
    home: Option<&Path>,
    program_files: Option<&Path>,
    windows: bool,
    well_known: bool,
    exists: impl Fn(&Path) -> bool,
) -> Option<PathBuf> {
    let mut dirs: Vec<PathBuf> = path
        .map(|path| std::env::split_paths(path).collect())
        .unwrap_or_default();
    // Never run a CLI from the working directory.
    dirs.retain(|dir| dir.is_absolute());
    if well_known {
        if windows {
            dirs.extend(program_files.map(|dir| dir.join("Docker/Docker/resources/bin")));
        } else {
            dirs.extend(["/usr/local/bin", "/opt/homebrew/bin", "/usr/bin"].map(PathBuf::from));
        }
        dirs.extend(home.map(|home| home.join(".docker/bin")));
    }
    let name = if windows {
        format!("{program}.exe")
    } else {
        program.into()
    };
    dirs.into_iter()
        .map(|dir| dir.join(&name))
        .find(|file| exists(file))
}

pub(super) fn executable(file: &Path) -> bool {
    let Ok(metadata) = std::fs::metadata(file) else {
        return false;
    };
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        metadata.is_file() && metadata.permissions().mode() & 0o111 != 0
    }
    #[cfg(not(unix))]
    metadata.is_file()
}

const ROOTLESS: &str = "Rootless Docker";
const PODMAN: &str = "Podman";
const DESKTOP: &str = "Docker Desktop";
const COLIMA: &str = "Colima";
const RANCHER: &str = "Rancher Desktop";

/// Sockets of engines that the account's context may not reach, with their path.
pub(super) fn local_sockets(
    home: Option<&Path>,
    runtime: Option<&Path>,
) -> Vec<(String, &'static str)> {
    [
        (runtime, "docker.sock", ROOTLESS),
        (runtime, "podman/podman.sock", PODMAN),
        (home, ".docker/desktop/docker.sock", DESKTOP),
        (home, ".docker/run/docker.sock", DESKTOP),
        (home, ".colima/default/docker.sock", COLIMA),
        (home, ".rd/docker.sock", RANCHER),
    ]
    .into_iter()
    .filter_map(|(base, file, label)| {
        let file = base?.join(file);
        file.exists()
            .then(|| file.to_str().map(str::to_owned))
            .flatten()
            .map(|path| (path, label))
    })
    .collect()
}

/// Runs in the remote account's shell. Markers start with `:`, which no Docker
/// context name can contain.
pub(super) const REMOTE_SOCKETS: &str = concat!(
    "r=/run/user/$(id -u); ",
    "if test -S \"$r/docker.sock\"; then echo \":rootless $r/docker.sock\"; fi; ",
    "if test -S \"$r/podman/podman.sock\"; then echo \":podman $r/podman/podman.sock\"; fi; ",
    "s=$HOME/.docker/desktop/docker.sock; if test -S \"$s\"; then echo \":desktop $s\"; fi; ",
    "s=$HOME/.docker/run/docker.sock; if test -S \"$s\"; then echo \":run $s\"; fi; ",
    "s=$HOME/.colima/default/docker.sock; if test -S \"$s\"; then echo \":colima $s\"; fi; ",
    "s=$HOME/.rd/docker.sock; if test -S \"$s\"; then echo \":rancher $s\"; fi",
);

/// The path and name of one line that [`REMOTE_SOCKETS`] printed.
pub(super) fn remote_socket(line: &str) -> Option<(String, &'static str)> {
    let (marker, path) = line.split_once(' ')?;
    let label = match marker {
        ":rootless" => ROOTLESS,
        ":podman" => PODMAN,
        ":desktop" | ":run" => DESKTOP,
        ":colima" => COLIMA,
        ":rancher" => RANCHER,
        _ => return None,
    };
    Some((path.into(), label))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(unix)]
    #[test]
    fn finds_docker_on_path_before_well_known_locations() {
        let home = Path::new("/home/demo");
        let path = OsStr::new("relative:/custom/bin:/bin");
        let find = |present: &[&str]| {
            find(
                "docker",
                Some(path),
                Some(home),
                None,
                false,
                true,
                |file| present.iter().any(|p| file == Path::new(p)),
            )
        };
        assert_eq!(
            find(&["/opt/homebrew/bin/docker", "/custom/bin/docker"]),
            Some("/custom/bin/docker".into())
        );
        for file in [
            "/usr/local/bin/docker",
            "/opt/homebrew/bin/docker",
            "/usr/bin/docker",
            "/home/demo/.docker/bin/docker",
        ] {
            assert_eq!(find(&[file]), Some(file.into()));
        }
        assert_eq!(find(&["relative/docker"]), None);
        assert_eq!(find(&[]), None);
    }

    #[test]
    fn finds_docker_desktop_under_program_files() {
        let base = std::env::temp_dir();
        let expected = base.join("Docker/Docker/resources/bin").join("docker.exe");
        assert_eq!(
            find("docker", None, None, Some(&base), true, true, |file| file
                == expected),
            Some(expected.clone())
        );
        assert_eq!(find("docker", None, None, None, true, true, |_| true), None);
    }

    #[cfg(unix)]
    #[test]
    fn local_and_remote_probes_find_the_same_home_sockets() {
        use std::os::unix::net::UnixListener;
        let home = std::env::temp_dir().join(format!("rsd-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&home);
        let sockets: Vec<_> = [
            ".docker/desktop/docker.sock",
            ".docker/run/docker.sock",
            ".colima/default/docker.sock",
            ".rd/docker.sock",
        ]
        .iter()
        .map(|file| {
            let file = home.join(file);
            std::fs::create_dir_all(file.parent().unwrap()).unwrap();
            UnixListener::bind(file).unwrap()
        })
        .collect();
        let local = local_sockets(Some(&home), None);
        let output = std::process::Command::new("/bin/sh")
            .args(["-c", REMOTE_SOCKETS])
            .env("HOME", &home)
            .output()
            .unwrap();
        drop(sockets);
        std::fs::remove_dir_all(&home).unwrap();
        let output = String::from_utf8(output.stdout).unwrap();
        let remote: Vec<_> = output
            .lines()
            .filter_map(remote_socket)
            // The runtime folder of this machine is not the test's.
            .filter(|(path, _)| path.starts_with(home.to_str().unwrap()))
            .collect();
        assert_eq!(remote, local);
        let names: Vec<_> = local.iter().map(|(_, label)| *label).collect();
        assert_eq!(names, [DESKTOP, DESKTOP, COLIMA, RANCHER]);
    }
}
