//! Finding the Docker CLI and, after a failure, other engines on the machine.
use std::{
    ffi::OsStr,
    path::{Path, PathBuf},
};

/// `PATH` first, then the usual install locations. Desktop apps launched from
/// Finder or the Dock get a minimal `PATH` that omits most of them.
pub(super) fn find_docker(
    path: Option<&OsStr>,
    home: Option<&Path>,
    program_files: Option<&Path>,
    windows: bool,
    exists: impl Fn(&Path) -> bool,
) -> Option<PathBuf> {
    let mut dirs: Vec<PathBuf> = path
        .map(|path| std::env::split_paths(path).collect())
        .unwrap_or_default();
    // Never run a CLI from the working directory.
    dirs.retain(|dir| dir.is_absolute());
    if windows {
        dirs.extend(program_files.map(|dir| dir.join("Docker/Docker/resources/bin")));
    } else {
        dirs.extend(["/usr/local/bin", "/opt/homebrew/bin", "/usr/bin"].map(PathBuf::from));
    }
    dirs.extend(home.map(|home| home.join(".docker/bin")));
    let name = if windows { "docker.exe" } else { "docker" };
    dirs.into_iter()
        .map(|dir| dir.join(name))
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

/// Sockets of engines that the default context does not reach.
pub(super) fn local_sockets(home: Option<&Path>, runtime: Option<&Path>) -> Vec<&'static str> {
    [
        (runtime, "docker.sock", "a rootless Docker socket"),
        (runtime, "podman/podman.sock", "a Podman socket"),
        (
            home,
            ".docker/desktop/docker.sock",
            "a Docker Desktop socket",
        ),
        (home, ".docker/run/docker.sock", "a Docker Desktop socket"),
        (home, ".colima/default/docker.sock", "a Colima socket"),
        (home, ".rd/docker.sock", "a Rancher Desktop socket"),
    ]
    .into_iter()
    .filter(|(base, file, _)| base.is_some_and(|base| base.join(file).exists()))
    .map(|(_, _, label)| label)
    .collect()
}

/// Runs in the remote account's shell. Markers start with `:`, which no Docker
/// context name can contain.
pub(super) const REMOTE_SOCKETS: &str = concat!(
    "if test -S \"/run/user/$(id -u)/docker.sock\"; then echo :rootless; fi; ",
    "if test -S \"/run/user/$(id -u)/podman/podman.sock\"; then echo :podman; fi; ",
    "if test -S \"$HOME/.docker/desktop/docker.sock\"; then echo :desktop; fi; ",
    "if test -S \"$HOME/.docker/run/docker.sock\"; then echo :run; fi; ",
    "if test -S \"$HOME/.colima/default/docker.sock\"; then echo :colima; fi; ",
    "if test -S \"$HOME/.rd/docker.sock\"; then echo :rancher; fi",
);

/// Describes what was found, from context names and remote socket markers.
pub(super) fn other_engines(listing: &str, mut found: Vec<&'static str>) -> Option<String> {
    let mut contexts = Vec::new();
    for line in listing.lines().map(str::trim) {
        match line {
            ":rootless" => found.push("a rootless Docker socket"),
            ":podman" => found.push("a Podman socket"),
            ":desktop" | ":run" => found.push("a Docker Desktop socket"),
            ":colima" => found.push("a Colima socket"),
            ":rancher" => found.push("a Rancher Desktop socket"),
            name if name != "default"
                && !name.is_empty()
                && name.len() <= 64
                && name
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b"_.+-".contains(&b))
                && contexts.len() < 3 =>
            {
                contexts.push(name)
            }
            _ => {}
        }
    }
    found.dedup();
    let mut parts: Vec<String> = found.into_iter().map(str::to_owned).collect();
    if !contexts.is_empty() {
        parts.insert(0, format!("Docker context {}", contexts.join(", ")));
    }
    (!parts.is_empty()).then(|| {
        format!(
            "Found {}, but rs-termix currently uses only the default context.",
            parts.join(" and ")
        )
    })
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
            find_docker(Some(path), Some(home), None, false, |file| {
                present.iter().any(|p| file == Path::new(p))
            })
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
            find_docker(None, None, Some(&base), true, |file| file == expected),
            Some(expected.clone())
        );
        assert_eq!(find_docker(None, None, None, true, |_| true), None);
    }

    #[test]
    fn other_engines_lists_only_safe_non_default_contexts() {
        let text = other_engines("default\ndesktop-linux\nbad name\n:rootless\n", Vec::new());
        assert_eq!(
            text.unwrap(),
            "Found Docker context desktop-linux and a rootless Docker socket, but rs-termix currently uses only the default context."
        );
        assert!(other_engines("default\n$(id)\n", Vec::new()).is_none());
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
        for marker in [":desktop", ":run", ":colima", ":rancher"] {
            assert!(output.contains(marker), "{output}");
        }
        assert_eq!(
            local,
            [
                "a Docker Desktop socket",
                "a Docker Desktop socket",
                "a Colima socket",
                "a Rancher Desktop socket",
            ]
        );
        let text = other_engines(":run\n:colima\n:rancher\n:podman\n", Vec::new()).unwrap();
        for name in ["Docker Desktop", "Colima", "Rancher Desktop", "Podman"] {
            assert!(text.contains(name), "{text}");
        }
    }
}
