//! The one-click plan: init when needed, plan, show. It decides only the order
//! of the steps; running the tool is behind [`Tool`].
use std::{
    fs::{self, File},
    future::Future,
    io::Read,
    path::Path,
};

use anyhow::{Context, Result, bail, ensure};
use tokio::sync::watch;

use super::{
    files::{FILE_ERROR, no_link},
    plan::{self, Summary},
    runner::Cancelled,
};

/// Append to the result when `lock_updated` is set.
pub const LOCK_UPDATED: &str = "Dependency lock file updated";
/// A failed plan that says one of these is worth one `init`.
const NEEDS_INIT: [&str; 4] = [
    "Backend initialization required",
    "Required plugins are not installed",
    "Module not installed",
    "Inconsistent dependency lock file",
];
const LOCK_FILE: &str = ".terraform.lock.hcl";
const MAX_LOCK: u64 = 4 * 1024 * 1024;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Phase {
    Init,
    Plan,
    /// Its standard output holds unmasked values: never log it.
    Show,
}

pub struct Run {
    pub success: bool,
    /// Parsed only after `Show`.
    pub stdout: Vec<u8>,
    /// What this run alone printed for the user, both streams, redacted. Empty
    /// is fine for `Show`.
    pub output: String,
}

pub trait Tool: Send {
    /// Run the tool in the selected file's directory. A cancel or a failure to
    /// run is an error; a tool that exits unsuccessfully is not.
    fn run(&mut self, phase: Phase, args: &[String]) -> impl Future<Output = Result<Run>> + Send;
    /// The input fingerprint. Fails for a project that must not be run.
    fn fingerprint(&mut self) -> impl Future<Output = Result<String>> + Send;
    /// Digest of the saved plan file.
    fn digest(&mut self) -> impl Future<Output = Result<String>> + Send;
}

#[derive(Clone, Copy)]
pub struct Inputs<'a> {
    /// The selected file's directory.
    pub directory: &'a Path,
    /// The selected file, if it is a `.tfvars` file.
    pub var_file: Option<&'a Path>,
    /// Where the saved plan goes.
    pub plan: &'a Path,
}

#[derive(Debug)]
pub struct Preview {
    pub summary: Summary,
    /// Fingerprint taken after the last `init`.
    pub stamp: String,
    pub digest: String,
    pub lock_updated: bool,
}

fn init_args() -> Vec<String> {
    ["init", "-input=false", "-no-color"]
        .map(String::from)
        .into()
}

fn plan_args(inputs: Inputs<'_>) -> Vec<String> {
    let mut args: Vec<String> = ["plan", "-input=false", "-no-color", "-lock-timeout=30s"]
        .map(String::from)
        .into();
    args.push(format!("-out={}", inputs.plan.display()));
    if let Some(file) = inputs.var_file {
        args.push(format!("-var-file={}", file.display()));
    }
    args
}

fn show_args(plan: &Path) -> Vec<String> {
    vec![
        "show".into(),
        "-json".into(),
        plan.to_string_lossy().into_owned(),
    ]
}

fn live(cancel: &watch::Receiver<bool>) -> Result<()> {
    if *cancel.borrow() {
        return Err(Cancelled.into());
    }
    Ok(())
}

/// The lock file's content, or a link's target. None if there is none.
async fn lock_state(directory: &Path) -> Result<Option<(bool, Vec<u8>)>> {
    let path = directory.join(LOCK_FILE);
    tokio::task::spawn_blocking(move || {
        let meta = match fs::symlink_metadata(&path) {
            Ok(meta) => meta,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(_) => bail!(FILE_ERROR),
        };
        if !no_link(&meta) {
            let target = fs::read_link(&path).context(FILE_ERROR)?;
            return Ok(Some((true, target.into_os_string().into_encoded_bytes())));
        }
        ensure!(meta.is_file(), FILE_ERROR);
        let mut bytes = Vec::new();
        File::open(&path)
            .context(FILE_ERROR)?
            .take(MAX_LOCK + 1)
            .read_to_end(&mut bytes)
            .context(FILE_ERROR)?;
        ensure!(bytes.len() as u64 <= MAX_LOCK, FILE_ERROR);
        Ok(Some((false, bytes)))
    })
    .await
    .context(FILE_ERROR)?
}

/// Returns whether `init` changed the lock file.
async fn init(
    tool: &mut impl Tool,
    directory: &Path,
    cancel: &watch::Receiver<bool>,
) -> Result<bool> {
    live(cancel)?;
    let before = lock_state(directory).await?;
    let run = tool.run(Phase::Init, &init_args()).await?;
    live(cancel)?;
    // Keep tool text out of this message: it also feeds the assistant.
    ensure!(
        run.success,
        "terraform init failed. Check the local tool output. If the backend changed, use the single steps under Advanced."
    );
    Ok(lock_state(directory).await? != before)
}

pub async fn preview(
    tool: &mut impl Tool,
    inputs: Inputs<'_>,
    cancel: &watch::Receiver<bool>,
) -> Result<Preview> {
    live(cancel)?;
    // Before anything runs, so that a blocked project runs nothing.
    let mut stamp = tool.fingerprint().await?;
    let mut initialized = false;
    let mut lock_updated = false;
    let mut needs_init = fs::symlink_metadata(inputs.directory.join(".terraform"))
        .is_err_and(|e| e.kind() == std::io::ErrorKind::NotFound);
    loop {
        if needs_init {
            lock_updated = init(tool, inputs.directory, cancel).await?;
            initialized = true;
            live(cancel)?;
            stamp = tool.fingerprint().await?;
        }
        live(cancel)?;
        let run = tool.run(Phase::Plan, &plan_args(inputs)).await?;
        live(cancel)?;
        if run.success {
            break;
        }
        needs_init = !initialized && NEEDS_INIT.iter().any(|phrase| run.output.contains(phrase));
        ensure!(
            needs_init,
            "terraform plan failed. Check the local tool output and verify actual infrastructure before retrying."
        );
    }
    // The bytes hashed here must still be present after they were rendered.
    let digest = tool.digest().await?;
    live(cancel)?;
    let shown = tool.run(Phase::Show, &show_args(inputs.plan)).await?;
    live(cancel)?;
    ensure!(
        shown.success,
        "Saved plan inspection failed; check the local tool output"
    );
    let summary = plan::summarize(&shown.stdout)?;
    ensure!(
        tool.fingerprint().await? == stamp,
        "Files or tools changed during preview. Check the changes and generate a new preview."
    );
    ensure!(
        tool.digest().await? == digest,
        "Plan changed while being inspected. Generate a fresh plan."
    );
    live(cancel)?;
    Ok(Preview {
        summary,
        stamp,
        digest,
        lock_updated,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::projects::deps::hash_tree;
    use sha2::{Digest, Sha256};
    use std::path::PathBuf;

    const PLAN: &str = r#"{"format_version":"1.2","resource_changes":[{"address":"a.b","change":{"actions":["create"]}}]}"#;

    #[derive(Clone, Copy, PartialEq, Debug)]
    enum At {
        Fingerprint,
        Init,
        Plan,
        Digest,
        Show,
    }

    struct Scripted {
        directory: PathBuf,
        /// One entry per plan: None succeeds, Some fails with that output.
        plans: Vec<Option<&'static str>>,
        init_ok: bool,
        show_ok: bool,
        /// What init writes into the lock file.
        lock: Option<&'static str>,
        /// Which call returns a different value: fingerprint or digest number.
        changed: Option<(At, usize)>,
        /// Cancel during this call; a tool run then fails as the runtime's does.
        cancel: Option<(At, usize)>,
        sender: watch::Sender<bool>,
        calls: Vec<At>,
        args: Vec<Vec<String>>,
        inits: usize,
    }

    impl Scripted {
        fn call(&mut self, at: At) -> (usize, bool) {
            self.calls.push(at);
            let n = self.calls.iter().filter(|c| **c == at).count();
            let cancel = self.cancel == Some((at, n));
            if cancel {
                self.sender.send_replace(true);
            }
            (n, cancel)
        }
        fn value(&mut self, at: At) -> String {
            let (n, _) = self.call(at);
            match at {
                _ if self.changed == Some((at, n)) => "other".into(),
                // The fingerprint follows the number of inits.
                At::Fingerprint => format!("stamp-{}", self.inits),
                _ => "digest".into(),
            }
        }
    }

    impl Tool for Scripted {
        async fn run(&mut self, phase: Phase, args: &[String]) -> Result<Run> {
            let at = match phase {
                Phase::Init => At::Init,
                Phase::Plan => At::Plan,
                Phase::Show => At::Show,
            };
            self.args.push(args.to_vec());
            let (n, cancel) = self.call(at);
            if cancel {
                return Err(Cancelled.into());
            }
            let mut run = Run {
                success: true,
                stdout: Vec::new(),
                output: String::new(),
            };
            match phase {
                Phase::Init => {
                    self.inits += 1;
                    run.success = self.init_ok;
                    run.output = "SECRET init output".into();
                    fs::create_dir_all(self.directory.join(".terraform"))?;
                    if let Some(lock) = self.lock {
                        fs::write(self.directory.join(LOCK_FILE), lock)?;
                    }
                }
                Phase::Plan => {
                    if let Some(Some(error)) = self.plans.get(n - 1) {
                        run.success = false;
                        run.output = format!("SECRET\nError: {error}\n");
                    }
                }
                Phase::Show => {
                    run.success = self.show_ok;
                    run.stdout = PLAN.into();
                }
            }
            Ok(run)
        }
        async fn fingerprint(&mut self) -> Result<String> {
            Ok(self.value(At::Fingerprint))
        }
        async fn digest(&mut self) -> Result<String> {
            Ok(self.value(At::Digest))
        }
    }

    struct Fixture {
        temp: tempfile::TempDir,
        tool: Scripted,
        cancel: watch::Receiver<bool>,
    }

    fn fixture(initialized: bool) -> Fixture {
        let temp = tempfile::tempdir().unwrap();
        if initialized {
            fs::create_dir(temp.path().join(".terraform")).unwrap();
        }
        let (sender, cancel) = watch::channel(false);
        let tool = Scripted {
            directory: temp.path().into(),
            plans: Vec::new(),
            init_ok: true,
            show_ok: true,
            lock: None,
            changed: None,
            cancel: None,
            sender,
            calls: Vec::new(),
            args: Vec::new(),
            inits: 0,
        };
        Fixture { temp, tool, cancel }
    }

    impl Fixture {
        async fn run(&mut self) -> Result<Preview> {
            let inputs = Inputs {
                directory: self.temp.path(),
                var_file: None,
                plan: Path::new("/private/plan"),
            };
            preview(&mut self.tool, inputs, &self.cancel).await
        }
    }

    use At::{Digest as D, Fingerprint as F, Init as I, Plan as P, Show as S};

    #[tokio::test]
    async fn an_initialized_folder_is_only_planned_and_shown() {
        let mut f = fixture(true);
        let out = f.run().await.unwrap();
        assert_eq!(f.tool.calls, [F, P, D, S, F, D]);
        assert_eq!(
            (out.stamp.as_str(), out.digest.as_str()),
            ("stamp-0", "digest")
        );
        assert!(!out.lock_updated && out.summary.create == 1);
        assert_eq!(
            f.tool.args,
            [
                vec![
                    "plan",
                    "-input=false",
                    "-no-color",
                    "-lock-timeout=30s",
                    "-out=/private/plan"
                ],
                vec!["show", "-json", "/private/plan"],
            ]
        );
    }

    #[tokio::test]
    async fn init_comes_first_and_the_fingerprint_after_it_counts() {
        let mut f = fixture(false);
        f.tool.lock = Some("locked");
        let out = f.run().await.unwrap();
        assert_eq!(f.tool.calls, [F, I, F, P, D, S, F, D]);
        assert_eq!(out.stamp, "stamp-1");
        assert!(out.lock_updated);
        assert_eq!(f.tool.args[0], ["init", "-input=false", "-no-color"]);
    }

    #[tokio::test]
    async fn an_unchanged_lock_file_is_not_reported() {
        let mut f = fixture(false);
        fs::write(f.temp.path().join(LOCK_FILE), "same").unwrap();
        f.tool.lock = Some("same");
        assert!(!f.run().await.unwrap().lock_updated);
        let mut f = fixture(false);
        fs::write(f.temp.path().join(LOCK_FILE), "old").unwrap();
        f.tool.lock = Some("new");
        assert!(f.run().await.unwrap().lock_updated);
    }

    #[tokio::test]
    async fn each_known_failure_leads_to_one_init_and_a_new_plan() {
        for phrase in NEEDS_INIT {
            let mut f = fixture(true);
            f.tool.plans = vec![Some(phrase)];
            f.tool.lock = Some("new");
            let out = f.run().await.unwrap();
            assert_eq!(f.tool.calls, [F, P, I, F, P, D, S, F, D]);
            assert_eq!(out.stamp, "stamp-1");
            assert!(out.lock_updated);
            assert_eq!(f.tool.args[0], f.tool.args[2]);
        }
    }

    #[tokio::test]
    async fn a_second_init_is_never_tried() {
        for initialized in [false, true] {
            let mut f = fixture(initialized);
            f.tool.plans = vec![
                Some(NEEDS_INIT[0]),
                Some(NEEDS_INIT[1]),
                Some(NEEDS_INIT[2]),
            ];
            let error = f.run().await.unwrap_err().to_string();
            assert!(error.starts_with("terraform plan failed."));
            assert!(!error.contains("SECRET"));
            assert_eq!(f.tool.calls.iter().filter(|c| **c == I).count(), 1);
            assert!(!f.tool.calls.contains(&S));
        }
    }

    #[tokio::test]
    async fn other_failures_end_the_run() {
        let mut f = fixture(true);
        f.tool.plans = vec![Some("Unsupported argument")];
        assert!(f.run().await.is_err());
        assert_eq!(f.tool.calls, [F, P]);

        for initialized in [false, true] {
            let mut f = fixture(initialized);
            f.tool.init_ok = false;
            f.tool.plans = vec![Some(NEEDS_INIT[0])];
            let error = f.run().await.unwrap_err().to_string();
            assert!(error.starts_with("terraform init failed.") && !error.contains("SECRET"));
            assert_eq!(f.tool.calls.last(), Some(&I));
        }

        let mut f = fixture(true);
        f.tool.show_ok = false;
        assert!(f.run().await.is_err());
        assert_eq!(f.tool.calls, [F, P, D, S]);
    }

    #[tokio::test]
    async fn changes_during_the_preview_are_refused() {
        for (change, expected) in [((F, 2), "Files or tools"), ((D, 2), "Plan changed")] {
            let mut f = fixture(true);
            f.tool.changed = Some(change);
            let error = f.run().await.unwrap_err().to_string();
            assert!(error.starts_with(expected), "{error}");
        }
    }

    /// A real tree and its real fingerprint; init and plan write the lock.
    struct Real {
        root: PathBuf,
        plan_writes_lock: bool,
    }

    impl Tool for Real {
        async fn run(&mut self, phase: Phase, _: &[String]) -> Result<Run> {
            let lock = self.root.join(LOCK_FILE);
            match phase {
                Phase::Init => {
                    fs::create_dir(self.root.join(".terraform"))?;
                    fs::write(lock, "init")?;
                }
                Phase::Plan if self.plan_writes_lock => fs::write(lock, "plan")?,
                _ => {}
            }
            Ok(Run {
                success: true,
                stdout: PLAN.into(),
                output: String::new(),
            })
        }
        async fn fingerprint(&mut self) -> Result<String> {
            let mut h = Sha256::new();
            hash_tree(&self.root, &mut h)?;
            Ok(format!("{:x}", h.finalize()))
        }
        async fn digest(&mut self) -> Result<String> {
            Ok("digest".into())
        }
    }

    #[tokio::test]
    async fn a_plan_that_changes_the_lock_file_is_refused() {
        for plan_writes_lock in [false, true] {
            let temp = tempfile::tempdir().unwrap();
            let root = temp.path().canonicalize().unwrap();
            fs::write(root.join("main.tf"), "").unwrap();
            let (_sender, cancel) = watch::channel(false);
            let mut tool = Real {
                root: root.clone(),
                plan_writes_lock,
            };
            let inputs = Inputs {
                directory: &root,
                var_file: None,
                plan: Path::new("/private/plan"),
            };
            match preview(&mut tool, inputs, &cancel).await {
                // The lock that init wrote is accepted and reported.
                Ok(out) => assert!(!plan_writes_lock && out.lock_updated),
                Err(e) => {
                    assert!(plan_writes_lock);
                    assert!(e.to_string().starts_with("Files or tools"), "{e}");
                }
            }
        }
    }

    #[tokio::test]
    async fn cancel_before_the_start_runs_nothing() {
        let mut f = fixture(false);
        f.tool.sender.send_replace(true);
        assert!(f.run().await.unwrap_err().is::<Cancelled>());
        assert!(f.tool.calls.is_empty());
    }

    #[tokio::test]
    async fn cancel_in_each_step_stops_there() {
        // The full sequence with a failed first plan, cancelled at each call.
        let all = [F, P, I, F, P, D, S, F, D];
        for (index, at) in all.iter().enumerate() {
            let n = all[..=index].iter().filter(|c| *c == at).count();
            let mut f = fixture(true);
            f.tool.plans = vec![Some(NEEDS_INIT[0])];
            f.tool.cancel = Some((*at, n));
            let error = f.run().await.unwrap_err();
            assert!(error.is::<Cancelled>(), "{at:?} {n}: {error}");
            // The last comparisons only read, so both may still happen.
            let end = if index == 7 { 9 } else { index + 1 };
            assert_eq!(f.tool.calls, all[..end], "{at:?} {n}");
        }
        let mut f = fixture(false);
        f.tool.cancel = Some((I, 1));
        assert!(f.run().await.unwrap_err().is::<Cancelled>());
        assert_eq!(f.tool.calls, [F, I]);
    }

    #[test]
    fn a_tfvars_file_is_passed_and_no_upgrade_flag_exists() {
        let inputs = Inputs {
            directory: Path::new("/p"),
            var_file: Some(Path::new("/p/prod.tfvars")),
            plan: Path::new("/private/plan"),
        };
        assert_eq!(
            plan_args(inputs).last().unwrap(),
            "-var-file=/p/prod.tfvars"
        );
        assert_eq!(plan_args(inputs).len(), 6);
        assert_eq!(init_args(), ["init", "-input=false", "-no-color"]);
    }
}
