//! Scripts for jobs on a server. The guard ends the current step when stdin
//! closes, so a cancel and a lost connection both stop the work there.
use super::backup::REMOTE_DIR;
use super::{
    select::{EngineInfo, Flavor},
    values::{ArchiveName, ArchivePrefix, Checked, ContextName, EngineEndpoint, ImageRef, Token},
};
use anyhow::{Result, bail};

/// Tested with dash, bash and BusyBox ash. The copy is exact: do not edit it.
pub(crate) const GUARD: &str = r#"b=; undo() { :; }
stop() { trap '' TERM HUP INT; if [ "$b" ]; then c=$!; kill -TERM $c 2>/dev/null || :; undo </dev/null >/dev/null 2>&1 3<&- || :; wait $c 2>/dev/null || :; fi; exit 143; }
step() { b=1; "$@" </dev/null 3<&- & if wait $!; then b=; else s=$?; b=; return $s; fi; }
exec 3<&0; trap stop TERM HUP INT; trap 'kill $w 2>/dev/null || :' EXIT
(trap - TERM HUP INT EXIT; cat <&3; kill -TERM $$) >/dev/null 2>&1 & w=$!
"#;

/// One word for a POSIX shell.
pub(super) fn quote(text: &str) -> String {
    format!("'{}'", text.replace('\'', "'\\''"))
}

/// One argument: text of this program, a checked value, or both joined.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Arg(String);

impl From<&'static str> for Arg {
    fn from(fixed: &'static str) -> Self {
        Self(fixed.into())
    }
}
impl From<&dyn Checked> for Arg {
    fn from(value: &dyn Checked) -> Self {
        Self(value.text().into())
    }
}
impl<T: Checked> From<&T> for Arg {
    fn from(value: &T) -> Self {
        Self(value.text().into())
    }
}
impl Arg {
    /// Such as `type=volume,src=` + name + `,dst=/volume`.
    pub fn joined(before: &'static str, value: &impl Checked, after: &'static str) -> Self {
        Self(format!("{before}{}{after}", value.text()))
    }
}

/// One simple command. `input` and `output` name shell variables of the body
/// that hold a path.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Command {
    words: Vec<Arg>,
    input: Option<&'static str>,
    output: Option<Output>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Output {
    File(&'static str),
    Nowhere,
}

impl Command {
    pub fn new(program: &'static str) -> Self {
        Self {
            words: vec![program.into()],
            input: None,
            output: None,
        }
    }

    /// The CLI with the flags of its engine, each checked again.
    pub fn engine(program: &'static str, info: &EngineInfo) -> Result<Self> {
        let flags: Vec<_> = info.flags.iter().map(String::as_str).collect();
        let command = Self::new(program);
        Ok(match (info.flavor, flags.as_slice()) {
            (Flavor::Docker, ["--context", name]) => {
                command.arg("--context").arg(&ContextName::parse(name)?)
            }
            (Flavor::Docker, ["--host", endpoint]) => {
                command.arg("--host").arg(&EngineEndpoint::parse(endpoint)?)
            }
            (Flavor::Podman, []) => command,
            _ => bail!("Select the Docker engine again."),
        })
    }

    pub fn arg(mut self, arg: impl Into<Arg>) -> Self {
        self.words.push(arg.into());
        self
    }

    pub fn args(mut self, args: &[&'static str]) -> Self {
        self.words.extend(args.iter().map(|&arg| arg.into()));
        self
    }

    pub fn input(mut self, variable: &'static str) -> Self {
        self.input = Some(variable);
        self
    }

    pub fn output(mut self, variable: &'static str) -> Self {
        self.output = Some(Output::File(variable));
        self
    }

    pub fn quiet(mut self) -> Self {
        self.output = Some(Output::Nowhere);
        self
    }

    fn words(&self) -> String {
        let words: Vec<_> = self.words.iter().map(|word| quote(&word.0)).collect();
        words.join(" ")
    }

    fn step(&self) -> String {
        let mut step = String::from("step ");
        if let Some(variable) = self.input {
            // `step` itself starts its command without input.
            step.push_str(&format!("sh -c 'exec \"$@\" <\"$0\"' \"${variable}\" "));
        }
        step.push_str(&self.words());
        match self.output {
            Some(Output::File(variable)) => step.push_str(&format!(" > \"${variable}\"")),
            Some(Output::Nowhere) => step.push_str(" > /dev/null"),
            None => {}
        }
        step
    }
}

/// A job's script. Everything in it is text of this program or a [`Checked`]
/// value.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct Body {
    exports: String,
    undo: String,
    lines: Vec<String>,
}

impl Body {
    /// One command and nothing else.
    pub fn simple(command: &Command) -> Self {
        Self::default().step(command)
    }

    /// Always placed before the first step.
    pub fn export(mut self, name: &'static str, value: impl Into<Arg>) -> Self {
        let value = quote(&value.into().0);
        self.exports.push_str(&format!("export {name}={value}; "));
        self
    }

    /// Runs on cancel, before the wait for the step. For a helper container,
    /// which ignores the signal that its CLI forwards.
    pub fn undo(mut self, command: &Command) -> Self {
        self.undo = format!("undo() {{ {}; }}; ", command.words());
        self
    }

    /// Shell text of this program.
    pub fn fixed(mut self, line: &'static str) -> Self {
        self.lines.push(line.into());
        self
    }

    pub fn set(mut self, variable: &'static str, value: impl Into<Arg>) -> Self {
        self.lines
            .push(format!("{variable}={}", quote(&value.into().0)));
        self
    }

    pub fn step(mut self, command: &Command) -> Self {
        self.lines.push(command.step());
        self
    }

    /// For `sh -c`.
    pub fn script(&self) -> String {
        format!(
            "{GUARD}{}{}{}",
            self.exports,
            self.undo,
            self.lines.join("; ")
        )
    }

    /// The command for the server, for any login shell that has POSIX quotes.
    pub fn remote(&self) -> String {
        format!("exec /bin/sh -c {}", quote(&self.script()))
    }
}

const ARCHIVES: &str = "set -eu; umask 077";
/// Replaces the guard's own trap, so it ends the watcher first.
const CLEAN_SAVE: &str = "trap 'kill $w 2>/dev/null || :; rm -f -- \"$p\" \"$s\"' EXIT";
const CLEAN_LOAD: &str = "trap 'kill $w 2>/dev/null || :; rm -f -- \"$s\"' EXIT";
const HASHED: &str = "read -r h _ < \"$s\"";

fn directory() -> String {
    format!("d={REMOTE_DIR}")
}

/// `command` writes an archive to stdout. The body publishes it in the backup
/// folder as `PREFIX.DIGEST.TOKEN.tar` and prints that name. A cancel at any
/// point leaves neither the archive nor a partial file.
pub(crate) fn save_archive(command: &Command, prefix: &ArchivePrefix, token: &Token) -> Body {
    let mut body = Body::default().fixed(ARCHIVES);
    body.lines.push(directory());
    body.fixed("mkdir -p \"$d\"; test ! -L \"$d\"; chmod 700 \"$d\"")
        .set("t", token)
        .set("i", prefix)
        .fixed("p=\"$d/.$t.partial\"; s=\"$p.sum\"")
        .fixed(CLEAN_SAVE)
        .fixed("(set -C; : > \"$p\")")
        .step(&command.clone().output("p"))
        .fixed("test -s \"$p\"")
        .step(&Command::new("sha256sum").input("p").output("s"))
        .fixed(HASHED)
        .fixed("n=\"$i.$h.$t.tar\"; ln \"$p\" \"$d/$n\"; printf %s \"$n\"")
}

/// [`save_archive`], and a note beside an image archive with its tag. An image
/// reference holds nothing that JSON would escape.
pub(crate) fn save_tagged(
    command: &Command,
    prefix: &ArchivePrefix,
    token: &Token,
    tag: &ImageRef,
) -> Body {
    save_archive(command, prefix, token)
        .set("g", tag)
        .fixed("printf '{\"tag\":\"%s\"}' \"$g\" > \"$d/$n.json\" || :")
}

/// Checks the archive against the digest in its name, then runs `command` with
/// the archive as its input.
pub(crate) fn load_archive(command: &Command, file: &ArchiveName, token: &Token) -> Body {
    let mut body = Body::default().fixed(ARCHIVES);
    body.lines.push(directory());
    let mut body = body
        .fixed("test ! -L \"$d\"")
        .set("t", token)
        .set("f", file)
        .fixed("p=\"$d/$f\"; s=\"$d/.$t.sum\"; test -f \"$p\"; test ! -L \"$p\"")
        .fixed(CLEAN_LOAD)
        .step(&Command::new("sha256sum").input("p").output("s"))
        .fixed(HASHED);
    body.lines
        .push(format!("test \"$h\" = {}", quote(file.digest())));
    body.step(&command.clone().input("p").quiet())
}

/// A private `PATH` for tests that run shell scripts. No test can reach a real
/// container CLI through it.
#[cfg(all(test, target_os = "linux"))]
pub(super) mod testing {
    use std::{
        fs,
        os::unix::fs::{PermissionsExt, symlink},
        path::{Path, PathBuf},
        process::Command,
        sync::atomic::{AtomicUsize, Ordering},
    };

    pub struct Bin(PathBuf);

    impl Bin {
        pub fn new() -> Self {
            static NEXT: AtomicUsize = AtomicUsize::new(0);
            let id = NEXT.fetch_add(1, Ordering::Relaxed);
            let dir = std::env::temp_dir().join(format!("rsdk-{}-{id}", std::process::id()));
            fs::create_dir_all(dir.join("bin")).unwrap();
            fs::create_dir_all(dir.join("home")).unwrap();
            for tool in [
                "sh",
                "cat",
                "sleep",
                "rm",
                "ln",
                "mkdir",
                "chmod",
                "sha256sum",
            ] {
                let found = ["/usr/bin", "/bin"]
                    .iter()
                    .map(|dir| Path::new(dir).join(tool))
                    .find(|file| file.exists())
                    .unwrap();
                symlink(found, dir.join("bin").join(tool)).unwrap();
            }
            Self(dir)
        }

        pub fn path(&self, name: &str) -> PathBuf {
            self.0.join(name)
        }

        pub fn script(&self, name: &str, text: &str) {
            let file = self.0.join("bin").join(name);
            fs::write(&file, text).unwrap();
            fs::set_permissions(&file, fs::Permissions::from_mode(0o755)).unwrap();
        }

        pub fn command(&self, shell: &Path) -> Command {
            let mut command = Command::new(shell);
            command
                .env_clear()
                .env("PATH", self.0.join("bin"))
                .env("HOME", self.0.join("home"))
                .env("MARK", &self.0);
            command
        }

        /// Processes that a script of this folder left behind.
        pub fn left(&self) -> Vec<String> {
            let mark = format!("MARK={}\0", self.0.display());
            let mut left = Vec::new();
            for entry in fs::read_dir("/proc").into_iter().flatten().flatten() {
                let environment = fs::read(entry.path().join("environ")).unwrap_or_default();
                if environment
                    .windows(mark.len())
                    .any(|w| w == mark.as_bytes())
                {
                    let line = fs::read(entry.path().join("cmdline")).unwrap_or_default();
                    left.push(String::from_utf8_lossy(&line).replace('\0', " "));
                }
            }
            left
        }
    }

    impl Drop for Bin {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    /// `/bin/sh`, bash and dash where installed, and the paths in
    /// `RS_TERMIX_TEST_SHELLS`, separated by colons.
    pub fn shells() -> Vec<PathBuf> {
        let mut shells: Vec<_> = ["/bin/sh", "/usr/bin/bash", "/usr/bin/dash"]
            .map(PathBuf::from)
            .into_iter()
            .filter(|shell| shell.exists())
            .collect();
        if let Some(more) = std::env::var_os("RS_TERMIX_TEST_SHELLS") {
            for shell in std::env::split_paths(&more) {
                assert!(shell.exists(), "{}", shell.display());
                shells.push(shell);
            }
        }
        shells
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::docker::values::{ImageRef, VolumeName, Workdir};
    use sha2::{Digest, Sha256};

    #[test]
    fn the_guard_is_the_tested_one() {
        assert_eq!(
            format!("{:x}", Sha256::digest(GUARD)),
            "3d95519629d2b4c2fa98e9bf15fccaf52134f58c6b98f72f1510cd5077352342"
        );
    }

    #[test]
    fn bodies_quote_every_word() {
        let path = Workdir::parse("/srv/it's $(id) `x`").unwrap();
        let command = Command::new("docker").arg("exec").arg(&path);
        assert_eq!(
            command.step(),
            r#"step 'docker' 'exec' '/srv/it'\''s $(id) `x`'"#
        );
        let image = ImageRef::parse("demo:v1").unwrap();
        let command = Command::new("docker").args(&["image", "pull"]).arg(&image);
        let body = Body::simple(&command).export("COMPOSE_REMOVE_ORPHANS", "0");
        assert_eq!(
            body.script(),
            format!(
                "{GUARD}export COMPOSE_REMOVE_ORPHANS='0'; step 'docker' 'image' 'pull' 'demo:v1'"
            )
        );
        let volume = VolumeName::parse("data").unwrap();
        let mount = Arg::joined("type=volume,src=", &volume, ",dst=/volume");
        let command = Command::new("docker").arg(mount).input("p").output("q");
        assert_eq!(
            command.step(),
            r#"step sh -c 'exec "$@" <"$0"' "$p" 'docker' 'type=volume,src=data,dst=/volume' > "$q""#
        );
    }

    #[test]
    fn engine_flags_are_checked_again() {
        let info = |flavor, flags: &[&str]| EngineInfo {
            label: String::new(),
            flavor,
            endpoint: String::new(),
            version: String::new(),
            rootless: false,
            compose: None,
            buildx: None,
            flags: flags.iter().map(|flag| flag.to_string()).collect(),
        };
        let words = |info| Command::engine("docker", &info).map(|command| command.words());
        assert_eq!(
            words(info(Flavor::Docker, &["--context", "default"])).unwrap(),
            "'docker' '--context' 'default'"
        );
        assert_eq!(words(info(Flavor::Podman, &[])).unwrap(), "'docker'");
        for bad in [
            info(Flavor::Docker, &[]),
            info(Flavor::Docker, &["--host", "ssh://nas"]),
            info(Flavor::Docker, &["--context", "a", "--host", "unix:///x"]),
            info(Flavor::Docker, &["--config", "/tmp"]),
            info(Flavor::Podman, &["--context", "default"]),
        ] {
            assert!(words(bad).is_err());
        }
    }

    #[cfg(target_os = "linux")]
    mod run {
        use super::*;
        use crate::docker::guard::testing::{Bin, shells};
        use crate::docker::values::{ContainerId, ImageId};
        use std::{
            fs,
            io::Read,
            path::Path,
            process::{ChildStdin, Stdio},
            time::{Duration, Instant},
        };

        /// Stands in for the CLI: `save SECONDS EXIT` writes and waits, `load`
        /// copies its input, `rm` ends a helper that ignores TERM.
        const DOCKER: &str = r#"#!/bin/sh
case $1 in
save) trap 'echo term >>"$HOME/term"; kill $!; exit 143' TERM
  echo DATA; sleep "$2" & wait $!; exit "$3";;
load) cat >"$HOME/loaded";;
stubborn) trap '' TERM; echo $$ >"$HOME/pid"; while [ ! -e "$HOME/gone" ]; do sleep 0.1; done;;
rm) echo "$*" >>"$HOME/undone"; : >"$HOME/gone";;
esac
"#;

        fn token() -> Token {
            Token::parse(&"0123456789abcdef".repeat(2)).unwrap()
        }

        struct Ended {
            code: Option<i32>,
            out: String,
            took: Duration,
        }

        fn start(bin: &Bin, shell: &Path, body: &Body, wrapped: bool) -> std::process::Child {
            let line = if wrapped {
                body.remote()
            } else {
                body.script()
            };
            bin.command(shell)
                .args(["-c", &line])
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .stderr(Stdio::null())
                .spawn()
                .unwrap()
        }

        fn wait(mut child: std::process::Child, stdin: Option<ChildStdin>) -> Ended {
            let begun = Instant::now();
            let mut out = String::new();
            let mut stdout = child.stdout.take().unwrap();
            stdout.read_to_string(&mut out).unwrap();
            let code = child.wait().unwrap().code();
            drop(stdin);
            Ended {
                code,
                out,
                took: begun.elapsed(),
            }
        }

        fn finish(bin: &Bin, shell: &Path, body: &Body, wrapped: bool) -> Ended {
            let mut child = start(bin, shell, body, wrapped);
            let stdin = child.stdin.take();
            wait(child, stdin)
        }

        fn eventually(what: &str, check: impl Fn() -> bool) {
            let begun = Instant::now();
            while !check() {
                assert!(begun.elapsed() < Duration::from_secs(10), "{what}");
                std::thread::sleep(Duration::from_millis(20));
            }
        }

        /// Cancels once `ready` holds, and expects a quick and complete end.
        fn cancel(bin: &Bin, shell: &Path, body: &Body, ready: impl Fn() -> bool) -> Ended {
            let mut child = start(bin, shell, body, false);
            eventually("the step did not start", ready);
            drop(child.stdin.take());
            let ended = wait(child, None);
            assert_eq!(ended.code, Some(143), "{}", shell.display());
            assert!(ended.took < Duration::from_secs(5));
            eventually("a process was left", || bin.left().is_empty());
            ended
        }

        fn running(bin: &Bin, line: &str) -> bool {
            bin.left().iter().any(|found| found.contains(line))
        }

        fn backups(bin: &Bin) -> Vec<String> {
            let dir = bin.path("home/.local/share/rs-termix/docker-backups");
            let entries = fs::read_dir(dir).into_iter().flatten().flatten();
            entries
                .map(|entry| entry.file_name().into_string().unwrap())
                .collect()
        }

        fn prefix() -> ArchivePrefix {
            ArchivePrefix::image(&ImageId::parse(&format!("sha256:{}", "a".repeat(64))).unwrap())
        }

        fn save(seconds: &'static str, exit: &'static str) -> Body {
            let command = Command::new("docker").args(&["save", seconds, exit]);
            save_archive(&command, &prefix(), &token())
        }

        #[test]
        fn a_two_second_job_completes_with_its_exit_code() {
            for shell in shells() {
                for wrapped in [false, true] {
                    let bin = Bin::new();
                    let command = Command::new("sh").args(&["-c", "sleep 2; echo out; exit 3"]);
                    let ended = finish(&bin, &shell, &Body::simple(&command), wrapped);
                    assert_eq!((ended.code, ended.out.as_str()), (Some(3), "out\n"));
                    assert!(ended.took >= Duration::from_millis(1900));
                    eventually("a process was left", || bin.left().is_empty());
                }
            }
        }

        #[test]
        fn cancel_ends_a_plain_command() {
            for shell in shells() {
                let bin = Bin::new();
                let body = Body::simple(&Command::new("sleep").arg("30"));
                cancel(&bin, &shell, &body, || running(&bin, "sleep 30"));
            }
        }

        #[test]
        fn an_archive_is_published_and_loaded() {
            for shell in shells() {
                let bin = Bin::new();
                bin.script("docker", DOCKER);
                let ended = finish(&bin, &shell, &save("0", "0"), true);
                assert_eq!(ended.code, Some(0));
                assert_eq!(backups(&bin), [ended.out.as_str()]);
                let file = ArchiveName::parse(&ended.out).unwrap();
                assert_eq!(file.digest(), format!("{:x}", Sha256::digest("DATA\n")));

                let load = Command::new("docker").arg("load");
                let body = load_archive(&load, &file, &token());
                assert_eq!(finish(&bin, &shell, &body, true).code, Some(0));
                let loaded = bin.path("home/loaded");
                assert_eq!(fs::read_to_string(&loaded).unwrap(), "DATA\n");
                assert_eq!(backups(&bin).len(), 1);

                // A damaged archive is never loaded.
                fs::remove_file(&loaded).unwrap();
                let dir = bin.path("home/.local/share/rs-termix/docker-backups");
                fs::write(dir.join(&ended.out), "DATA!").unwrap();
                assert_eq!(finish(&bin, &shell, &body, true).code, Some(1));
                assert!(!loaded.exists());
                assert_eq!(backups(&bin).len(), 1);
            }
        }

        #[test]
        fn a_failed_save_publishes_nothing() {
            for shell in shells() {
                let bin = Bin::new();
                bin.script("docker", DOCKER);
                let ended = finish(&bin, &shell, &save("0", "5"), false);
                assert_eq!((ended.code, ended.out.as_str()), (Some(5), ""));
                assert!(backups(&bin).is_empty());
                eventually("a process was left", || bin.left().is_empty());
            }
        }

        #[test]
        fn cancel_while_saving_or_hashing_publishes_nothing() {
            for shell in shells() {
                let bin = Bin::new();
                bin.script("docker", DOCKER);
                let ended = cancel(&bin, &shell, &save("30", "0"), || running(&bin, "sleep 30"));
                assert_eq!(ended.out, "");
                assert!(backups(&bin).is_empty(), "{:?}", backups(&bin));
                assert!(bin.path("home/term").exists());

                fs::remove_file(bin.path("bin/sha256sum")).unwrap();
                bin.script("sha256sum", "#!/bin/sh\nexec sleep 31\n");
                let ended = cancel(&bin, &shell, &save("0", "0"), || running(&bin, "sleep 31"));
                assert_eq!(ended.out, "");
                assert!(backups(&bin).is_empty(), "{:?}", backups(&bin));
            }
        }

        #[test]
        fn undo_ends_a_helper_that_ignores_the_signal() {
            for shell in shells() {
                let bin = Bin::new();
                bin.script("docker", DOCKER);
                let name = Arg::joined("rs-termix-", &token(), "");
                let undo = Command::new("docker").args(&["rm", "--force"]).arg(name);
                let body = Body::simple(&Command::new("docker").arg("stubborn")).undo(&undo);
                cancel(&bin, &shell, &body, || bin.path("home/pid").exists());
                let undone = fs::read_to_string(bin.path("home/undone")).unwrap();
                assert_eq!(
                    undone,
                    format!("rm --force rs-termix-{}\n", token().as_str())
                );
            }
        }

        #[test]
        fn exports_and_hostile_paths_reach_the_command_unchanged() {
            let path = Workdir::parse("/srv/it's $(id) `x` \"y\" \\ *").unwrap();
            let id = ContainerId::parse(&"b".repeat(64)).unwrap();
            for shell in shells() {
                let bin = Bin::new();
                let show = Command::new("sh")
                    .args(&["-c", "printf \"%s|\" \"$WHERE\" \"$@\"", "sh"])
                    .arg(&path)
                    .arg(&id);
                let body = Body::simple(&show).export("WHERE", &path);
                let ended = finish(&bin, &shell, &body, true);
                let expected = format!("{0}|{0}|{1}|", path.as_str(), id.as_str());
                assert_eq!((ended.code, ended.out), (Some(0), expected));
            }
        }
    }
}
