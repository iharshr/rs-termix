//! No project tooling runs during discovery or source editing.
use super::{
    Reply, Request, ToolError, deps, id,
    output::Log,
    process::{self, Control},
    runner, source, tools,
};
use anyhow::{Context, Result, bail, ensure};
use base64::{Engine, engine::general_purpose::STANDARD};
use sha2::{Digest, Sha256};
use std::{
    collections::BTreeMap,
    ffi::OsStr,
    fs::{self, File, OpenOptions},
    io::{Read, Write},
    path::{Path, PathBuf},
    sync::Mutex,
    time::{Duration, SystemTime},
};
use tokio::process::Command;

pub(super) const MAX_SOURCE: usize = 256 * 1024;
pub(super) const FILE_ERROR: &str =
    "Project file unavailable or unsafe. Check the folder, permissions and links.";
const TOO_LARGE: &str = "Project too large. Select a smaller project or subdirectory.";
const GIT_ERROR: &str = "GitHub checkout failed. Check Git, network, branch and repository access.";
pub(super) struct Project {
    pub root: PathBuf,
    pub files: Vec<String>,
    /// Where installed tools are looked up.
    pub tools: Vec<PathBuf>,
}

fn source_file(name: &str) -> bool {
    matches!(
        Path::new(name).extension().and_then(OsStr::to_str),
        Some("tf" | "tfvars" | "yaml" | "yml" | "ini")
    ) || matches!(name, "hosts" | "inventory")
}

pub(super) fn no_link(meta: &fs::Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        if meta.file_attributes() & 0x400 != 0 {
            return false;
        }
    }
    !meta.is_symlink()
}

fn regular(path: &Path) -> Result<fs::Metadata> {
    let meta = fs::symlink_metadata(path).context(FILE_ERROR)?;
    ensure!(meta.is_file() && no_link(&meta), FILE_ERROR);
    Ok(meta)
}

pub(super) fn check_root(root: &Path) -> Result<()> {
    ensure!(
        root.parent().is_some()
            && root.canonicalize().context(FILE_ERROR)? == root
            && root.is_dir(),
        FILE_ERROR
    );
    Ok(())
}

// Read only regular files selected from a fresh listing. Never accept client paths
// merely because stripping a textual prefix would put them inside the project.
fn selected(root: &Path, file: &str) -> Result<PathBuf> {
    check_root(root)?;
    let mut p = root.to_owned();
    for part in file.split('/') {
        ensure!(
            !part.is_empty() && !matches!(part, "." | "..") && !part.contains(['\\', ':']),
            FILE_ERROR
        );
        p.push(part);
        ensure!(
            no_link(&fs::symlink_metadata(&p).context(FILE_ERROR)?),
            FILE_ERROR
        );
    }
    regular(&p)?;
    ensure!(p.canonicalize().context(FILE_ERROR)? == p, FILE_ERROR);
    Ok(p)
}

fn read_file(path: &Path) -> Result<String> {
    let mut buf = Vec::new();
    File::open(path)
        .context(FILE_ERROR)?
        .take(MAX_SOURCE as u64 + 1)
        .read_to_end(&mut buf)
        .context(FILE_ERROR)?;
    ensure!(
        buf.len() <= MAX_SOURCE && !buf.contains(&0),
        "Select a UTF-8 file of at most 256 KiB"
    );
    String::from_utf8(buf).context("File is not UTF-8")
}

fn hash(bytes: &[u8]) -> String {
    format!("{:x}", Sha256::digest(bytes))
}

fn read_reply(file: &str, text: String, detail: &str) -> Reply {
    Reply {
        fields: source::fields(file, &text),
        revision: hash(text.as_bytes()),
        text,
        detail: detail.into(),
        ..Default::default()
    }
}

fn write_reviewed(root: &Path, req: &Request) -> Result<()> {
    let target = selected(root, &req.file)?;
    let meta = regular(&target)?;
    ensure!(!meta.permissions().readonly(), "Selected file is read-only");
    let temp = target.with_file_name(format!(".rs-termix-{}.tmp", id()));
    let mut opts = OpenOptions::new();
    opts.create_new(true).write(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.mode(0o600);
    }
    let mut output = opts
        .open(&temp)
        .context("Cannot write a temporary file in this directory")?;
    let result = (|| {
        output
            .write_all(req.text.as_bytes())
            .context("Could not write project draft")?;
        output
            .set_permissions(meta.permissions())
            .context(FILE_ERROR)?;
        output.sync_all().context("Could not sync project draft")?;
        drop(output);
        ensure!(
            selected(root, &req.file)? == target
                && hash(read_file(&target)?.as_bytes()) == req.revision,
            "File changed before save. Review the current version."
        );
        fs::rename(&temp, &target).context("Cannot replace the selected project file")
    })();
    if result.is_err() {
        let _ = fs::remove_file(temp);
    }
    result
}

pub(super) fn frame(h: &mut Sha256, bytes: &[u8]) {
    h.update((bytes.len() as u64).to_le_bytes());
    h.update(bytes);
}
fn digest_file(h: &mut Sha256, path: &Path, remaining: &mut u64) -> Result<()> {
    let meta = regular(path)?;
    let size = meta.len();
    *remaining = remaining.checked_sub(size).context(TOO_LARGE)?;
    h.update(size.to_le_bytes());
    let f = File::open(path).context(FILE_ERROR)?;
    let copied = std::io::copy(&mut f.take(size.saturating_add(1)), h).context(FILE_ERROR)?;
    ensure!(copied == size, "File changed while reading it");
    Ok(())
}

// Bound both the directory traversal and the number of results. Runs are
// fingerprinted by `deps::hash_tree`, which covers much more than this listing.
fn walk(root: &Path) -> Result<Vec<String>> {
    check_root(root)?;
    let mut todo = vec![String::new()];
    let mut files = Vec::new();
    let mut entries = 0usize;
    while let Some(prefix) = todo.pop() {
        let path = root.join(&prefix);
        ensure!(
            no_link(&fs::symlink_metadata(&path).context(FILE_ERROR)?),
            FILE_ERROR
        );
        let mut children = Vec::new();
        for entry in fs::read_dir(&path).context(FILE_ERROR)? {
            entries += 1;
            ensure!(entries <= 20000, TOO_LARGE);
            let name = entry
                .context(FILE_ERROR)?
                .file_name()
                .into_string()
                .map_err(|_| anyhow::anyhow!(FILE_ERROR))?;
            if matches!(
                name.as_str(),
                ".git" | ".terraform" | ".venv" | "venv" | "node_modules" | "__pycache__"
            ) {
                continue;
            }
            ensure!(
                !name.contains(['\\', ':']) && !name.chars().any(char::is_control),
                FILE_ERROR
            );
            children.push(name);
        }
        children.sort_unstable();
        for name in children {
            let rel = format!("{prefix}{name}");
            ensure!(
                rel.len() <= 2048 && rel.matches('/').count() <= 32,
                TOO_LARGE
            );
            let meta = fs::symlink_metadata(root.join(&rel)).context(FILE_ERROR)?;
            if !no_link(&meta) || !(meta.is_file() || meta.is_dir()) {
                continue;
            }
            if meta.is_dir() {
                todo.push(format!("{rel}/"));
            } else if !name.starts_with('.') && source_file(&name) {
                files.push(rel);
                ensure!(files.len() <= 1000, TOO_LARGE);
            }
        }
    }
    files.sort_unstable();
    Ok(files)
}

/// Hashes of installed tools by path, so that a large binary is read once for
/// as long as its size and modification time stay.
type ToolHashes = BTreeMap<PathBuf, (u64, SystemTime, [u8; 32])>;
static TOOL_HASHES: Mutex<ToolHashes> = Mutex::new(BTreeMap::new());

fn tool_hash(path: &Path) -> Result<[u8; 32]> {
    let meta = regular(path)?;
    let seen = (meta.len(), meta.modified().context(FILE_ERROR)?);
    let lock = || {
        TOOL_HASHES
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    };
    if let Some((size, time, hash)) = lock().get(path)
        && (*size, *time) == seen
    {
        return Ok(*hash);
    }
    let mut h = Sha256::new();
    digest_file(&mut h, path, &mut (512 * 1024 * 1024))?;
    let hash: [u8; 32] = h.finalize().into();
    let mut hashes = lock();
    if hashes.len() >= 16 {
        hashes.clear();
    }
    hashes.insert(path.to_owned(), (seen.0, seen.1, hash));
    Ok(hash)
}

fn executable(name: &str, root: &Path, dirs: &[PathBuf]) -> Result<PathBuf> {
    let path = tools::locate(name, dirs)
        .with_context(|| format!("Install {name} on the runtime machine and put it on PATH."))?;
    ensure!(
        !path
            .canonicalize()
            .context("Cannot resolve installed tool")?
            .starts_with(root),
        "Install the tool outside the project directory."
    );
    Ok(path)
}

impl Project {
    pub async fn read(&self, file: &str) -> Result<Reply> {
        let root = self.root.clone();
        let file = file.to_owned();
        tokio::task::spawn_blocking(move || {
            let text = read_file(&selected(&root, &file)?)?;
            Ok(read_reply(
                &file,
                text,
                "Editing a local draft. Save changes before running.",
            ))
        })
        .await
        .context(FILE_ERROR)?
    }
    pub async fn save(&self, req: &Request) -> Result<Reply> {
        let root = self.root.clone();
        let req = req.clone();
        tokio::task::spawn_blocking(move || {
            write_reviewed(&root, &req)?;
            Ok(read_reply(
                &req.file,
                req.text,
                "Saved locally. No commands ran or changes were published.",
            ))
        })
        .await
        .context(FILE_ERROR)?
    }
    pub async fn fingerprint(&self, req: &Request) -> Result<(PathBuf, String)> {
        let root = self.root.clone();
        let cli = runner::tool(req);
        let inventory = req.inventory.clone();
        let file = req.file.clone();
        let revision = req.revision.clone();
        let dirs = self.tools.clone();
        tokio::task::spawn_blocking(move || {
            let mut h = Sha256::new();
            let tool = executable(cli, &root, &dirs)?;
            frame(&mut h, tool.as_os_str().as_encoded_bytes());
            frame(
                &mut h,
                &tool_hash(&tool.canonicalize().context(FILE_ERROR)?)?,
            );
            for (key, value) in runner::environment() {
                frame(&mut h, key.as_bytes());
                frame(&mut h, value.as_bytes());
            }
            if !inventory.is_empty() {
                selected(&root, &inventory)?;
            }
            deps::hash_tree(&root, &mut h)?;
            ensure!(
                hash(read_file(&selected(&root, &file)?)?.as_bytes()) == revision,
                "Source changed during review"
            );
            Ok((tool, format!("{:x}", h.finalize())))
        })
        .await
        .context("Could not verify the project snapshot")?
    }
}

fn private_dir(path: &Path) -> Result<()> {
    #[cfg_attr(not(unix), allow(unused_mut))]
    let mut builder = fs::DirBuilder::new();
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        builder.mode(0o700);
    }
    builder
        .create(path)
        .context("Cannot create private project storage")
}

pub(super) struct Plan {
    pub path: PathBuf,
}
impl Plan {
    pub fn new() -> Result<Self> {
        let directory = std::env::temp_dir().join(format!("{PLAN_PREFIX}{}", id()));
        private_dir(&directory)?;
        Ok(Self {
            path: directory.join("plan"),
        })
    }
    pub async fn digest(&self) -> Result<String> {
        digest_of(self.path.clone()).await
    }
}
/// The digest of a saved plan file.
pub(super) async fn digest_of(path: PathBuf) -> Result<String> {
    tokio::task::spawn_blocking(move || {
        let mut h = Sha256::new();
        digest_file(&mut h, &path, &mut (512 * 1024 * 1024))?;
        Ok(format!("{:x}", h.finalize()))
    })
    .await
    .context("Could not verify saved plan")?
}
impl Drop for Plan {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.path);
        if let Some(parent) = self.path.parent() {
            let _ = fs::remove_dir(parent);
        }
    }
}

const PLAN_PREFIX: &str = "rs-termix-plan-";

/// Remove saved plan folders that an earlier run left in `temp`: ours by name
/// and owner, and older than `age`.
pub(super) fn sweep(temp: &Path, age: Duration) {
    let Ok(entries) = fs::read_dir(temp) else {
        return;
    };
    for entry in entries.flatten() {
        let ours = entry
            .file_name()
            .to_str()
            .and_then(|name| name.strip_prefix(PLAN_PREFIX))
            .is_some_and(|id| id.len() == 32 && id.bytes().all(|b| b.is_ascii_hexdigit()));
        // Does not follow a link.
        let Ok(meta) = entry.metadata() else { continue };
        let old = meta
            .modified()
            .ok()
            .and_then(|time| time.elapsed().ok())
            .is_some_and(|elapsed| elapsed > age);
        if ours && old && meta.is_dir() && no_link(&meta) && owned(&meta) {
            let _ = fs::remove_dir_all(entry.path());
        }
    }
}

#[cfg(target_os = "linux")]
fn owned(meta: &fs::Metadata) -> bool {
    use std::os::unix::fs::MetadataExt;
    meta.uid() == rustix::process::getuid().as_raw()
}

#[cfg(target_os = "macos")]
fn owned(meta: &fs::Metadata) -> bool {
    use std::os::unix::fs::MetadataExt;
    // SAFETY: getuid has no preconditions.
    meta.uid() == unsafe { libc::getuid() }
}

/// The temporary folder of Windows belongs to one account. Elsewhere the owner
/// cannot be told, so nothing is removed.
#[cfg(not(any(target_os = "linux", target_os = "macos")))]
fn owned(_: &fs::Metadata) -> bool {
    cfg!(windows)
}

/// A new checkout, removed again unless the project was opened.
struct Checkout(Option<PathBuf>);
impl Drop for Checkout {
    fn drop(&mut self) {
        if let Some(path) = &self.0 {
            let _ = fs::remove_dir_all(path);
        }
    }
}

fn github_repo(input: &str, branch: &str) -> Result<String> {
    let input = input
        .strip_prefix("https://github.com/")
        .unwrap_or(input)
        .trim_end_matches('/');
    let input = input.strip_suffix(".git").unwrap_or(input);
    let valid = |v: &str| {
        !v.is_empty()
            && v.len() <= 100
            && !v.starts_with(['-', '.'])
            && !v.ends_with('.')
            && !v.contains("..")
            && !v.ends_with(".lock")
            && v.bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b))
    };
    let Some((owner, repo)) = input.split_once('/') else {
        bail!("Enter an absolute folder or GitHub owner/repository")
    };
    ensure!(
        valid(owner) && valid(repo),
        "Enter a GitHub owner/repository without credentials or query parameters"
    );
    ensure!(
        branch.is_empty() || (branch.len() <= 240 && branch.split('/').all(valid)),
        "Enter a simple GitHub branch or tag"
    );
    Ok(input.to_string())
}

async fn clone_github(base: &Path, req: &Request, dirs: &[PathBuf]) -> Result<(Checkout, String)> {
    let repo = github_repo(req.source.trim(), req.branch.trim())?;
    fs::create_dir_all(base).context("Cannot create the projects directory")?;
    ensure!(
        no_link(&fs::symlink_metadata(base).context(FILE_ERROR)?),
        FILE_ERROR
    );
    let base = base.canonicalize().context(FILE_ERROR)?;
    let dir = base.join(format!("{}-{}", repo.replace('/', "-"), &id()[..12]));
    private_dir(&dir)?;
    let checkout = Checkout(Some(dir.clone()));
    let mut command = Command::new(executable("git", &dir, dirs)?);
    command.current_dir(&base).env_clear();
    let base_keys = ["PATH", "SystemRoot", "WINDIR", "TEMP", "TMP", "TMPDIR"];
    for key in base_keys.iter().chain(runner::PROXY) {
        if let Some(value) = std::env::var_os(key) {
            command.env(key, value);
        }
    }
    command
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env(
            "GIT_CONFIG_GLOBAL",
            if cfg!(windows) { "NUL" } else { "/dev/null" },
        )
        .env("GIT_TERMINAL_PROMPT", "0")
        .env("GIT_ALLOW_PROTOCOL", "https")
        .args([
            "-c",
            "http.followRedirects=false",
            "-c",
            "credential.helper=",
            "-c",
            "core.hooksPath=.git/disabled-hooks",
            "clone",
            "--quiet",
            "--depth=1",
            "--single-branch",
            "--no-recurse-submodules",
            "--template=",
        ]);
    if !req.branch.trim().is_empty() {
        command.args(["--branch", req.branch.trim()]);
    }
    let mut secrets = runner::secrets();
    // Use a separate read-only credential scoped to one explicitly named repo.
    // It never enters a URL, .git/config, the project tools or profile sync.
    if std::env::var("RS_TERMIX_PROJECTS_GITHUB_REPO").is_ok_and(|v| v.eq_ignore_ascii_case(&repo))
    {
        let token = std::env::var("RS_TERMIX_PROJECTS_GITHUB_TOKEN")
            .ok()
            .filter(|s| !s.is_empty())
            .context("Set the project repository read token")?;
        let header = STANDARD.encode(format!("x-access-token:{token}"));
        secrets.extend([token, header.clone()]);
        command
            .env("GIT_CONFIG_COUNT", "1")
            .env("GIT_CONFIG_KEY_0", "http.https://github.com/.extraheader")
            .env(
                "GIT_CONFIG_VALUE_0",
                format!("Authorization: Basic {header}"),
            );
    }
    command
        .arg("--")
        .arg(format!("https://github.com/{repo}.git"))
        .arg(&dir);
    let (_sender, control) = Control::new(Duration::from_secs(180), Log::new(secrets));
    let result = process::run(command, &control, true).await;
    if !matches!(&result, Ok((status, _)) if status.success()) {
        return Err(ToolError {
            message: GIT_ERROR.into(),
            output: control.output(),
        }
        .into());
    }
    Ok((checkout, control.output()))
}

pub(super) async fn connect(
    base: &Path,
    req: &Request,
    dirs: &[PathBuf],
) -> Result<(Project, String, String)> {
    let tools = dirs.to_vec();
    let input = req.source.trim();
    ensure!(
        !input.is_empty(),
        "Choose a local directory or GitHub repository"
    );
    let local = Path::new(input).is_absolute();
    let (mut checkout, output) = if local {
        ensure!(
            req.branch.trim().is_empty(),
            "Clear the GitHub branch to open a local folder"
        );
        (Checkout(None), String::new())
    } else {
        clone_github(base, req, dirs).await?
    };
    let root = checkout.0.clone().unwrap_or_else(|| PathBuf::from(input));
    tokio::task::spawn_blocking(move || {
        let root = root
            .canonicalize()
            .context("Cannot open the project directory on this machine")?;
        let files = walk(&root)?;
        // Opened: the checkout stays.
        checkout.0.take();
        let from = if local {
            "Local folder"
        } else {
            "GitHub checkout saved locally"
        };
        let detail = format!(
            "{from} • {} supported files. Browse mode. Nothing has run.",
            files.len()
        );
        Ok((Project { root, files, tools }, detail, output))
    })
    .await
    .context(FILE_ERROR)?
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::projects::Manager;
    use rs_termix_core::Store;

    struct Temp(PathBuf);
    impl Temp {
        fn new() -> Self {
            let root = std::env::temp_dir().join(format!("rs-termix-source-{}", id()));
            private_dir(&root).unwrap();
            Self(root.canonicalize().unwrap())
        }
    }
    impl Drop for Temp {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn reject_ambiguous_urls_and_git_options() {
        assert_eq!(
            github_repo("https://github.com/example/infra.git", "release/v1").unwrap(),
            "example/infra"
        );
        assert_eq!(github_repo("example/infra", "").unwrap(), "example/infra");
        for name in [
            "git@github.com:example/repo",
            "https://other.invalid/a/b",
            "https://token@github.com/a/b",
            "a/b?ref=token",
            "../infra",
            "a/b/../../escape",
            "--config/evil",
            "a/%2f",
        ] {
            assert!(github_repo(name, "").is_err());
        }
        for branch in [
            "--config",
            "bad branch",
            "x//y",
            "feature/../bad",
            ".git/HEAD",
            "foo\nconfig",
        ] {
            assert!(github_repo("example/infra", branch).is_err());
        }
    }

    #[test]
    fn input_stamp_covers_non_editor_files_and_inventory() {
        let temp = Temp::new();
        let dir = &temp.0;
        fs::create_dir(dir.join("infra")).unwrap();
        fs::create_dir(dir.join(".git")).unwrap();
        fs::write(dir.join(".git/config"), "ignore").unwrap();
        fs::write(dir.join("infra/main.tf"), "").unwrap();
        fs::write(dir.join("hosts"), "[local]").unwrap();
        fs::write(dir.join("config.tpl"), "v1").unwrap();
        assert_eq!(walk(dir).unwrap(), ["hosts", "infra/main.tf"]);
        let stamp = || {
            let mut h = Sha256::new();
            deps::hash_tree(dir, &mut h).unwrap();
            h.finalize()
        };
        let before = stamp();
        fs::write(dir.join("config.tpl"), "v2").unwrap();
        assert_ne!(before, stamp());
        let changed = stamp();
        fs::write(dir.join("hosts"), "[group]").unwrap();
        assert_ne!(changed, stamp());
        assert!(selected(dir, "../hosts").is_err());
    }

    #[cfg(unix)]
    #[test]
    fn no_links_in_runs_or_edits() {
        let dir = Temp::new();
        let untrusted = Temp::new();
        fs::write(untrusted.0.join("secret.tf"), "outside").unwrap();
        std::os::unix::fs::symlink(&untrusted.0, dir.0.join("alias")).unwrap();
        assert!(walk(&dir.0).unwrap().is_empty());
        assert!(deps::hash_tree(&dir.0, &mut Sha256::new()).is_err());
        assert!(selected(&dir.0, "alias/secret.tf").is_err());
        assert!(
            write_reviewed(
                &dir.0,
                &Request {
                    file: "alias/secret.tf".into(),
                    revision: hash(b"outside"),
                    text: "changed".into(),
                    ..Default::default()
                }
            )
            .is_err()
        );
        assert_eq!(
            fs::read_to_string(untrusted.0.join("secret.tf")).unwrap(),
            "outside"
        );
    }

    #[tokio::test]
    async fn restricted_plan_is_bound_to_its_bytes_and_removed_on_drop() {
        let plan = Plan::new().unwrap();
        let path = plan.path.clone();
        fs::write(&path, b"one").unwrap();
        let digest = plan.digest().await.unwrap();
        fs::write(&path, b"two").unwrap();
        assert_ne!(digest, plan.digest().await.unwrap());
        drop(plan);
        assert!(!path.exists() && !path.parent().unwrap().exists());
    }

    #[tokio::test]
    async fn edits_bind_to_file_revision_and_exact_draft() {
        let temp = Temp::new();
        let base = temp.0.join("folder");
        fs::create_dir(&base).unwrap();
        let path = base.join("main.tf");
        fs::write(&path, "# original\n").unwrap();
        let db = temp.0.join("db.sqlite");
        let store = Store::open(&db).await.unwrap();
        let manager = Manager::new(&db, store.clone(), true);
        let connected = manager
            .request(Request {
                action: "connect".into(),
                source: base.display().to_string(),
                ..Default::default()
            })
            .await
            .unwrap();
        assert_eq!(connected.files, ["main.tf"]);
        assert_eq!(store.project_paths(None).await.unwrap(), [connected.source]);
        let mut req = Request {
            project: connected.project,
            action: "read".into(),
            file: "main.tf".into(),
            ..Default::default()
        };
        let original = manager.request(req.clone()).await.unwrap();
        req.revision = original.revision;
        req.action = "save".into();
        req.text = "# draft\n".into();
        let preview = manager.request(req.clone()).await.unwrap();
        assert!(!preview.ticket.is_empty() && !preview.running);
        assert_eq!(fs::read_to_string(&path).unwrap(), original.text);
        let mut changed = req.clone();
        changed.ticket = preview.ticket;
        changed.text = "# another draft".into();
        assert!(manager.request(changed).await.is_err());
        req.ticket = manager.request(req.clone()).await.unwrap().ticket;
        fs::write(&path, "# external\n").unwrap();
        assert!(manager.request(req.clone()).await.is_err());
        assert_eq!(fs::read_to_string(&path).unwrap(), "# external\n");
        req.ticket.clear();
        req.revision = hash(b"# external\n");
        req.ticket = manager.request(req.clone()).await.unwrap().ticket;
        assert!(manager.request(req.clone()).await.is_ok());
        assert!(manager.request(req).await.is_err());
        assert_eq!(fs::read_to_string(&path).unwrap(), "# draft\n");
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn only_old_plan_folders_of_ours_are_swept() {
        let temp = Temp::new();
        let stale = temp.0.join(format!("{PLAN_PREFIX}{}", id()));
        let other = temp.0.join(format!("{PLAN_PREFIX}mine"));
        for dir in [&stale, &other] {
            fs::create_dir(dir).unwrap();
            fs::write(dir.join("plan"), "x").unwrap();
        }
        let link = temp.0.join(format!("{PLAN_PREFIX}{}", id()));
        std::os::unix::fs::symlink(&other, &link).unwrap();
        sweep(&temp.0, Duration::from_secs(3600));
        assert!(stale.exists());
        std::thread::sleep(Duration::from_millis(50));
        sweep(&temp.0, Duration::from_millis(10));
        assert!(!stale.exists() && other.join("plan").exists() && link.exists());
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn a_failed_clone_leaves_no_folder() {
        let temp = Temp::new();
        let (bin, base) = (temp.0.join("bin"), temp.0.join("checkouts"));
        fs::create_dir(&bin).unwrap();
        std::os::unix::fs::symlink("/bin/false", bin.join("git")).unwrap();
        let req = Request {
            source: "example/infra".into(),
            ..Default::default()
        };
        let error = connect(&base, &req, &[bin]).await.err().unwrap();
        assert!(error.is::<ToolError>(), "{error}");
        assert_eq!(fs::read_dir(&base).unwrap().count(), 0);
    }
}
