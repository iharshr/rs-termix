//! Optional first-install bootstrap. Use only a signed-in system GitHub CLI.
//! Never read its token, execute a shell, clone, push, or accept a target name.
use anyhow::{Context, Result, ensure};
use std::{path::Path, process::Stdio, time::Duration};
use tokio::process::Command;

const SIGN_IN: &str = "Sign in to GitHub CLI on the runtime machine with the same account or use the private repository link.";
const CREATE: &str = "GitHub CLI could not create rs-termix-config. If it already exists, install the app for that private repository and retry.";

fn binary() -> Option<&'static Path> {
    #[cfg(target_os = "windows")]
    let paths = [r"C:\Program Files\GitHub CLI\gh.exe"];
    #[cfg(target_os = "macos")]
    let paths = ["/opt/homebrew/bin/gh", "/usr/local/bin/gh"];
    #[cfg(not(any(target_os = "windows", target_os = "macos")))]
    let paths = ["/usr/bin/gh", "/usr/local/bin/gh"];
    paths.into_iter().map(Path::new).find(|p| p.is_file())
}

pub(super) fn available() -> bool {
    binary().is_some()
}

async fn run(exe: &Path, args: &[&str], error: &'static str) -> Result<Vec<u8>> {
    let mut command = Command::new(exe);
    command
        .args(args)
        .current_dir(exe.parent().context(error)?)
        .env("GH_HOST", "github.com")
        .env("GH_PROMPT_DISABLED", "1")
        .env("GH_NO_UPDATE_NOTIFIER", "1")
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .stdout(Stdio::piped())
        .kill_on_drop(true);
    // Never take over a token provided by CI, a project or the calling shell.
    for key in [
        "GH_TOKEN",
        "GITHUB_TOKEN",
        "GH_ENTERPRISE_TOKEN",
        "GITHUB_ENTERPRISE_TOKEN",
        "GH_DEBUG",
        "GH_REPO",
        "GH_FORCE_TTY",
        "GH_PAGER",
        "PAGER",
    ] {
        command.env_remove(key);
    }
    // The GUI-subsystem desktop has no console for gh to share.
    #[cfg(windows)]
    command.creation_flags(0x08000000); // CREATE_NO_WINDOW
    let output = tokio::time::timeout(Duration::from_secs(40), command.output())
        .await
        .ok()
        .and_then(Result::ok)
        .context(error)?;
    ensure!(output.status.success() && output.stdout.len() < 4096, error);
    Ok(output.stdout)
}

pub(super) async fn create(login: &str, user_id: u64) -> Result<()> {
    create_with(binary().context(SIGN_IN)?, login, user_id).await
}

async fn create_with(exe: &Path, login: &str, user_id: u64) -> Result<()> {
    ensure!(
        user_id > 0
            && !login.is_empty()
            && !login.starts_with('-')
            && login.len() <= 100
            && login
                .bytes()
                .all(|c| c.is_ascii_alphanumeric() || b"-_".contains(&c)),
        SIGN_IN
    );
    let account = run(
        exe,
        &[
            "api",
            "--hostname",
            "github.com",
            "user",
            "--jq",
            r#"[.id,.login] | @tsv"#,
        ],
        SIGN_IN,
    )
    .await?;
    let account = std::str::from_utf8(&account).ok().context(SIGN_IN)?;
    ensure!(
        account
            .trim_end()
            .eq_ignore_ascii_case(&format!("{user_id}\t{login}")),
        "GitHub CLI is signed into a different account. Switch accounts or create the private repository on GitHub."
    );
    run(
        exe,
        &[
            "repo",
            "create",
            &format!("{login}/rs-termix-config"),
            "--private",
            "--add-readme",
            "--disable-issues",
            "--disable-wiki",
        ],
        CREATE,
    )
    .await?;
    Ok(())
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;
    #[tokio::test]
    async fn bootstrap_requires_matching_local_identity_and_uses_fixed_private_options() {
        let dir = std::env::temp_dir().join(format!("rst-cli-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir(&dir).unwrap();
        let exe = dir.join("gh");
        std::fs::write(
            &exe,
            r#"#!/bin/sh
set -eu
test "$GH_HOST" = github.com
test -z "${GH_TOKEN:-}${GITHUB_TOKEN:-}"
if [ "$1" = api ]; then
    printf '123\tfixture\n'
    exit 0
fi
printf '%s\n' "$@" > called
"#,
        )
        .unwrap();
        std::fs::set_permissions(&exe, std::fs::Permissions::from_mode(0o700)).unwrap();
        for (login, id) in [
            ("unrelated", 123),
            ("fixture", 45),
            ("../fixture", 123),
            ("--help", 123),
        ] {
            assert!(create_with(&exe, login, id).await.is_err());
            assert!(!dir.join("called").exists());
        }
        create_with(&exe, "fixture", 123).await.unwrap();
        assert_eq!(
            std::fs::read_to_string(dir.join("called")).unwrap(),
            "repo\ncreate\nfixture/rs-termix-config\n--private\n--add-readme\n--disable-issues\n--disable-wiki\n"
        );
        std::fs::remove_dir_all(dir).unwrap();
    }
}
