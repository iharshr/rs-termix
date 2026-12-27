//! The input fingerprint of a project tree. Ordinary files count by content.
//! Dependency folders are too large for that and count by path, size and
//! modification time. No link is ever followed.
use std::{
    collections::BTreeMap,
    ffi::{OsStr, OsString},
    fs::{self, File, Metadata},
    io::Read,
    path::{Path, PathBuf},
    time::UNIX_EPOCH,
};

use anyhow::{Context, Result, anyhow, ensure};
use sha2::{Digest, Sha256};

use super::files::{FILE_ERROR, check_root, frame, no_link};

const FOLDERS: [&str; 4] = [".terraform", ".venv", "venv", "node_modules"];

#[derive(Clone, Copy)]
struct Limits {
    entries: usize,
    bytes: u64,
    /// Shared by all dependency folders.
    dependencies: usize,
}

const LIMITS: Limits = Limits {
    entries: 20_000,
    bytes: 2 * 1024 * 1024 * 1024,
    dependencies: 200_000,
};

/// One cap, with what each folder has used of it.
struct Tally {
    left: u64,
    used: BTreeMap<Vec<u8>, u64>,
}

impl Tally {
    fn new(limit: u64) -> Self {
        Self {
            left: limit,
            used: BTreeMap::new(),
        }
    }
    /// False once the cap is passed. The amount is recorded either way.
    fn add(&mut self, folder: &[u8], amount: u64) -> bool {
        let used = self.used.entry(folder.to_vec()).or_default();
        *used = used.saturating_add(amount);
        let left = self.left.checked_sub(amount);
        self.left = left.unwrap_or(0);
        left.is_some()
    }
    /// The deepest folder that holds more than half of what its parent holds,
    /// subfolders included. Empty, the root, if the use is spread out.
    fn dominating(&self) -> Vec<u8> {
        let mut totals: BTreeMap<&[u8], u64> = BTreeMap::new();
        for (folder, amount) in &self.used {
            let mut at = folder.as_slice();
            loop {
                let total = totals.entry(at).or_default();
                *total = total.saturating_add(*amount);
                if at.is_empty() {
                    break;
                }
                at = parent(at);
            }
        }
        let mut at: &[u8] = b"";
        while let Some((child, _)) = totals.iter().find(|(child, total)| {
            !child.is_empty()
                && parent(child) == at
                && total.saturating_mul(2) > totals.get(at).copied().unwrap_or_default()
        }) {
            at = child;
        }
        at.to_vec()
    }
    fn largest(&self) -> Vec<u8> {
        self.used
            .iter()
            .max_by_key(|(_, amount)| **amount)
            .map(|(folder, _)| folder.clone())
            .unwrap_or_default()
    }
}

/// The relative path one level up, empty for the root.
fn parent(rel: &[u8]) -> &[u8] {
    let mut parts = rel.rsplitn(2, |b| *b == b'/');
    parts.next();
    parts.next().unwrap_or_default()
}

struct Budget {
    entries: Tally,
    bytes: Tally,
    dependencies: Tally,
}

/// Python's caches. The walk skips them, so no link may lead into one.
fn is_cache(name: &OsStr, meta: &Metadata) -> bool {
    meta.is_dir() && name == "__pycache__"
        || meta.is_file() && name.as_encoded_bytes().ends_with(b".pyc")
}

struct Folder {
    path: PathBuf,
    /// Relative to the root with `/`, empty for the root itself.
    rel: Vec<u8>,
    depth: usize,
    /// The dependency folder this is or is part of.
    within: Option<Vec<u8>>,
}

/// Feed everything a run can read from `root`, except `.git` and Python's
/// caches, into `h`. Fails for a link that leaves the project, a special file
/// or a project over the caps. Blocking.
pub fn hash_tree(root: &Path, h: &mut Sha256) -> Result<()> {
    hash_within(root, h, LIMITS)
}

/// A relative path for a message.
fn shown(rel: &[u8]) -> String {
    String::from_utf8_lossy(rel)
        .chars()
        .map(|c| if c.is_control() { '?' } else { c })
        .take(200)
        .collect()
}

fn too_large(rel: &[u8]) -> anyhow::Error {
    let folder = if rel.is_empty() {
        "The project folder".into()
    } else {
        shown(rel)
    };
    anyhow!("{folder} is too large to check before a run.")
}

fn hash_within(root: &Path, h: &mut Sha256, limits: Limits) -> Result<()> {
    check_root(root)?;
    let mut budget = Budget {
        entries: Tally::new(limits.entries as u64),
        bytes: Tally::new(limits.bytes),
        dependencies: Tally::new(limits.dependencies as u64),
    };
    let mut todo = vec![Folder {
        path: root.to_owned(),
        rel: Vec::new(),
        depth: 0,
        within: None,
    }];
    while let Some(folder) = todo.pop() {
        // It can have been exchanged since it was listed.
        let meta = fs::symlink_metadata(&folder.path).context(FILE_ERROR)?;
        ensure!(no_link(&meta) && meta.is_dir(), FILE_ERROR);
        let mut listed = list(&folder, &mut budget)?.into_iter();
        while let Some((name, meta)) = listed.next() {
            let path = folder.path.join(&name);
            let mut rel = folder.rel.clone();
            if !rel.is_empty() {
                rel.push(b'/');
            }
            rel.extend_from_slice(name.as_encoded_bytes());
            // Provider and package trees nest deeper than sources do.
            let (depth, length) = match folder.within {
                Some(_) => (128, 4096),
                None => (32, 2048),
            };
            ensure!(
                folder.depth <= depth && rel.len() <= length,
                too_large(folder.within.as_deref().unwrap_or(&folder.rel))
            );
            if !no_link(&meta) {
                frame(h, b"link");
                frame(h, &rel);
                hash_link(root, &path, &rel, folder.within.is_some(), h)?;
            } else if meta.is_dir() {
                let within = folder.within.clone().or_else(|| {
                    FOLDERS
                        .iter()
                        .any(|f| name.as_os_str() == *f)
                        .then(|| rel.clone())
                });
                if within.is_some() {
                    frame(h, b"folder");
                    frame(h, &rel);
                }
                todo.push(Folder {
                    path,
                    rel,
                    depth: folder.depth + 1,
                    within,
                });
            } else {
                ensure!(
                    meta.is_file(),
                    "Run blocked by a special file: {}",
                    shown(&rel)
                );
                if folder.within.is_some() {
                    frame(h, b"stat");
                    frame(h, &rel);
                    hash_stat(&meta, h)?;
                } else {
                    frame(h, b"file");
                    frame(h, &rel);
                    let (file, size) = open_unchanged(&path)?;
                    if !budget.bytes.add(&folder.rel, size) {
                        // Count the rest of this folder before blaming one.
                        let rest = listed
                            .filter(|(_, m)| m.is_file())
                            .fold(0, |sum: u64, (_, m)| sum.saturating_add(m.len()));
                        budget.bytes.add(&folder.rel, rest);
                        return Err(too_large(&budget.bytes.dominating()));
                    }
                    hash_content(file, size, h)?;
                }
            }
        }
    }
    Ok(())
}

/// The entries of one folder that count, sorted by name.
fn list(folder: &Folder, budget: &mut Budget) -> Result<Vec<(OsString, Metadata)>> {
    let mut entries = Vec::new();
    let mut reader = fs::read_dir(&folder.path).context(FILE_ERROR)?;
    while let Some(entry) = reader.next() {
        let entry = entry.context(FILE_ERROR)?;
        let name = entry.file_name();
        // Does not follow a link.
        let meta = entry.metadata().context(FILE_ERROR)?;
        // A link with a cache name still has to pass the link rules.
        let cache = no_link(&meta) && is_cache(&name, &meta);
        // Every entry counts before it is skipped, so the walk stays bounded.
        // Caches do not use up the content cap.
        let (tally, key) = match &folder.within {
            Some(top) => (&mut budget.dependencies, top),
            None if cache => (&mut budget.dependencies, &folder.rel),
            None => (&mut budget.entries, &folder.rel),
        };
        if !tally.add(key, 1) {
            // Count the rest of this folder, no further than the cap itself,
            // before blaming one.
            let limit = tally
                .used
                .values()
                .fold(0, |a: u64, b| a.saturating_add(*b));
            let rest = reader.take(usize::try_from(limit).unwrap_or(usize::MAX));
            tally.add(key, rest.count() as u64);
            let blamed = if folder.within.is_some() {
                tally.largest()
            } else {
                tally.dominating()
            };
            return Err(too_large(&blamed));
        }
        if cache || name.as_os_str() == ".git" {
            continue;
        }
        if folder.within.is_none() {
            ensure!(
                name.to_str()
                    .is_some_and(|n| !n.contains(['\\', ':']) && !n.chars().any(char::is_control)),
                FILE_ERROR
            );
        }
        entries.push((name, meta));
    }
    entries.sort_unstable_by(|a, b| a.0.cmp(&b.0));
    Ok(entries)
}

/// Whether the walk skips this path, relative to the root.
fn skipped(root: &Path, inside: &Path) -> bool {
    let mut at = root.to_owned();
    inside.components().any(|component| {
        let name = component.as_os_str();
        at.push(name);
        // These file systems find a name in any case.
        let name = if cfg!(any(target_os = "macos", windows)) {
            name.to_ascii_lowercase()
        } else {
            name.to_owned()
        };
        name == ".git" || fs::symlink_metadata(&at).is_ok_and(|meta| is_cache(&name, &meta))
    })
}

/// Inside a dependency folder a link is only its target text. Elsewhere it must
/// lead to something in the project that is itself checked.
fn hash_link(root: &Path, path: &Path, rel: &[u8], dependency: bool, h: &mut Sha256) -> Result<()> {
    let target = fs::read_link(path).context(FILE_ERROR)?;
    frame(h, target.as_os_str().as_encoded_bytes());
    if dependency {
        return Ok(());
    }
    // A loop or a missing target does not resolve and is refused too.
    let resolved = path.canonicalize().ok();
    let inside = resolved
        .as_deref()
        .and_then(|p| p.strip_prefix(root).ok())
        .filter(|p| !skipped(root, p));
    let Some(inside) = inside else {
        return Err(anyhow!(
            "Run blocked by a link that does not stay inside the project: {}",
            shown(rel)
        ));
    };
    // The text can pass through a link outside the project that changes.
    frame(h, inside.as_os_str().as_encoded_bytes());
    Ok(())
}

fn hash_stat(meta: &Metadata, h: &mut Sha256) -> Result<()> {
    let modified = meta.modified().context(FILE_ERROR)?;
    let (before, age) = match modified.duration_since(UNIX_EPOCH) {
        Ok(age) => (0u8, age),
        Err(e) => (1, e.duration()),
    };
    h.update([before]);
    h.update(meta.len().to_le_bytes());
    h.update(age.as_secs().to_le_bytes());
    h.update(age.subsec_nanos().to_le_bytes());
    Ok(())
}

/// Opens a file whose content counts. It can have been exchanged since it was
/// listed, so it is checked again directly before and after it is opened.
fn open_unchanged(path: &Path) -> Result<(File, u64)> {
    let meta = fs::symlink_metadata(path).context(FILE_ERROR)?;
    ensure!(no_link(&meta) && meta.is_file(), FILE_ERROR);
    // A folder above it may have become a link.
    ensure!(path.canonicalize().context(FILE_ERROR)? == path, FILE_ERROR);
    let mut options = File::options();
    options.read(true);
    // Never follow a link or wait for a pipe that took the file's place.
    #[cfg(target_os = "linux")]
    {
        use rustix::fs::OFlags;
        use std::os::unix::fs::OpenOptionsExt;
        options.custom_flags((OFlags::NOFOLLOW | OFlags::NONBLOCK).bits() as i32);
    }
    #[cfg(target_os = "macos")]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
    }
    let file = options.open(path).context(FILE_ERROR)?;
    let meta = file.metadata().context(FILE_ERROR)?;
    ensure!(meta.is_file(), FILE_ERROR);
    Ok((file, meta.len()))
}

fn hash_content(file: File, size: u64, h: &mut Sha256) -> Result<()> {
    h.update(size.to_le_bytes());
    let copied = std::io::copy(&mut file.take(size.saturating_add(1)), h).context(FILE_ERROR)?;
    ensure!(copied == size, "File changed while reading it");
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{fs::FileTimes, time::Duration};

    struct Tree {
        _temp: tempfile::TempDir,
        root: PathBuf,
        /// Only the symlink tests look outside the project.
        #[cfg(unix)]
        outside: PathBuf,
    }

    impl Tree {
        fn new() -> Self {
            let temp = tempfile::tempdir().unwrap();
            let base = temp.path().canonicalize().unwrap();
            let root = base.join("project");
            fs::create_dir(&root).unwrap();
            #[cfg(unix)]
            let outside = base.join("outside");
            #[cfg(unix)]
            fs::create_dir(&outside).unwrap();
            Self {
                _temp: temp,
                root,
                #[cfg(unix)]
                outside,
            }
        }
        /// Writes a file with a fixed modification time.
        fn write(&self, rel: &str, text: &str) -> &Self {
            let path = self.root.join(rel);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(&path, text).unwrap();
            self.touch(rel, 1_000_000);
            self
        }
        fn touch(&self, rel: &str, seconds: u64) {
            File::options()
                .write(true)
                .open(self.root.join(rel))
                .unwrap()
                .set_times(FileTimes::new().set_modified(UNIX_EPOCH + Duration::from_secs(seconds)))
                .unwrap();
        }
        #[cfg(unix)]
        fn link(&self, rel: &str, target: impl AsRef<Path>) {
            let path = self.root.join(rel);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            let _ = fs::remove_file(&path);
            std::os::unix::fs::symlink(target, path).unwrap();
        }
        fn try_stamp(&self, limits: Limits) -> Result<String> {
            let mut h = Sha256::new();
            hash_within(&self.root, &mut h, limits)?;
            Ok(format!("{:x}", h.finalize()))
        }
        fn stamp(&self) -> String {
            self.try_stamp(LIMITS).unwrap()
        }
        fn error(&self) -> String {
            self.try_stamp(LIMITS).unwrap_err().to_string()
        }
    }

    #[test]
    fn ordinary_files_count_by_content_and_name() {
        let t = Tree::new();
        t.write("main.tf", "one")
            .write(".terraform.lock.hcl", "aaa");
        let first = t.stamp();
        assert_eq!(first, t.stamp());
        t.write("main.tf", "two");
        let second = t.stamp();
        assert_ne!(first, second);
        t.write(".terraform.lock.hcl", "bbb");
        let third = t.stamp();
        assert_ne!(second, third);
        t.touch("main.tf", 2_000_000);
        assert_eq!(third, t.stamp());
        fs::rename(t.root.join("main.tf"), t.root.join("other.tf")).unwrap();
        assert_ne!(third, t.stamp());
    }

    #[test]
    fn dependency_folders_count_by_path_size_and_time() {
        for folder in [".terraform", ".venv", "venv", "web/node_modules"] {
            let t = Tree::new();
            let file = format!("{folder}/a/b");
            t.write(&file, "one");
            let first = t.stamp();
            // Same size and time: the content is not read.
            t.write(&file, "two");
            assert_eq!(first, t.stamp(), "{folder}");
            t.touch(&file, 2_000_000);
            let second = t.stamp();
            assert_ne!(first, second);
            t.write(&file, "three");
            assert_ne!(first, t.stamp());
            t.write(&format!("{folder}/a/c"), "");
            let third = t.stamp();
            fs::create_dir(t.root.join(folder).join("empty")).unwrap();
            assert_ne!(third, t.stamp());
        }
        // Only these names: elsewhere the content counts.
        let t = Tree::new();
        t.write("venv2/a", "one");
        let first = t.stamp();
        t.write("venv2/a", "two");
        assert_ne!(first, t.stamp());
    }

    #[test]
    fn git_and_python_caches_are_ignored() {
        let t = Tree::new();
        t.write("main.tf", "").write(".venv/lib/x.py", "");
        let first = t.stamp();
        for rel in [
            "__pycache__/m.cpython.pyc",
            "m.pyc",
            ".venv/lib/__pycache__/x.pyc",
            ".venv/lib/x.pyc",
            "lib/__pycache__/anything",
            ".git/config",
        ] {
            t.write(rel, "cache");
        }
        fs::remove_dir_all(t.root.join("lib/__pycache__")).unwrap();
        fs::remove_dir(t.root.join("lib")).unwrap();
        assert_eq!(first, t.stamp());
    }

    #[cfg(unix)]
    #[test]
    fn dependency_links_count_by_their_target_text() {
        let t = Tree::new();
        t.write("main.tf", "");
        fs::write(t.outside.join("python"), "v1").unwrap();
        t.link(".venv/bin/python", t.outside.join("python"));
        t.link("node_modules/.bin/gone", "../missing");
        t.link(".terraform/loop", "loop");
        let first = t.stamp();
        fs::write(t.outside.join("python"), "v2").unwrap();
        assert_eq!(first, t.stamp());
        t.link(".venv/bin/python", "/usr/bin/python3");
        assert_ne!(first, t.stamp());
    }

    #[cfg(unix)]
    #[test]
    fn a_link_inside_the_project_counts_as_a_link() {
        let t = Tree::new();
        t.write("shared/a.tf", "").write("shared/b.tf", "");
        t.link("env/a.tf", "../shared/a.tf");
        t.link("env/up", "..");
        t.link("here", ".");
        let first = t.stamp();
        t.link("env/a.tf", "../shared/b.tf");
        assert_ne!(first, t.stamp());
    }

    #[cfg(unix)]
    #[test]
    fn a_link_that_leaves_or_loops_blocks_the_run_and_names_itself() {
        let t = Tree::new();
        t.write("main.tf", "").write(".git/hidden", "");
        fs::write(t.outside.join("secret"), "").unwrap();
        t.link("node_modules/out", &t.outside);
        for (rel, target) in [
            ("modules/out", t.outside.join("secret")),
            ("modules/up", "../../outside".into()),
            ("modules/loop", "loop".into()),
            ("modules/gone", "nothing".into()),
            ("modules/git", "../.git/hidden".into()),
            // Through a link that only counts as text.
            ("modules/through", "../node_modules/out".into()),
            (".venv", t.outside.clone()),
            ("__pycache__", t.outside.clone()),
            ("module.pyc", t.outside.join("secret")),
        ] {
            t.link(rel, &target);
            let error = t.error();
            assert!(
                error.ends_with(&format!("inside the project: {rel}")),
                "{error}"
            );
            assert!(!error.contains("secret") && !error.contains("outside"));
            fs::remove_file(t.root.join(rel)).unwrap();
        }
        t.stamp();
        // A two-link loop.
        t.link("a", "b");
        t.link("b", "a");
        assert!(t.error().starts_with("Run blocked by a link"));
    }

    #[cfg(unix)]
    #[test]
    fn special_files_block_the_run() {
        let t = Tree::new();
        t.write("main.tf", "");
        for rel in ["socket", ".venv/socket"] {
            fs::create_dir_all(t.root.join(rel).parent().unwrap()).unwrap();
            let socket = std::os::unix::net::UnixListener::bind(t.root.join(rel)).unwrap();
            assert_eq!(t.error(), format!("Run blocked by a special file: {rel}"));
            drop(socket);
            fs::remove_file(t.root.join(rel)).unwrap();
        }
    }

    #[test]
    fn caps_name_the_folder_and_are_separate() {
        let t = Tree::new();
        for i in 0..5 {
            t.write(&format!("frontend/assets/{i}"), "1234");
            t.write(&format!("web/node_modules/pkg/{i}"), "1234");
        }
        let limits = |entries, bytes, dependencies| Limits {
            entries,
            bytes,
            dependencies,
        };
        // frontend, assets and its five files, web, node_modules; the
        // dependency folder holds pkg and its five files and no content bytes.
        t.try_stamp(limits(9, 20, 6)).unwrap();
        let error = |l| t.try_stamp(l).unwrap_err().to_string();
        assert_eq!(
            error(limits(9, 19, 6)),
            "frontend/assets is too large to check before a run."
        );
        assert_eq!(
            error(limits(9, 20, 5)),
            "web/node_modules is too large to check before a run."
        );
        assert!(error(limits(1, 20, 6)).starts_with("The project folder is"));
        assert_eq!(
            (LIMITS.entries, LIMITS.bytes, LIMITS.dependencies),
            (20_000, 2 << 30, 200_000)
        );
    }

    /// Both visiting orders: the walk reads the last name first.
    #[test]
    fn a_cap_blames_the_large_folder_in_either_order() {
        for (large, small) in [("zlarge", "asmall"), ("alarge", "zsmall")] {
            // The second size is close enough that a partial count would
            // blame the smaller folder.
            for small_files in [5, 20] {
                let t = Tree::new();
                for (folder, files) in [(large, 30), (small, small_files)] {
                    for i in 0..files {
                        t.write(&format!("{folder}/{i}"), "1234");
                        t.write(&format!("{folder}-deps/node_modules/{i}"), "");
                    }
                }
                let error = |entries, bytes, dependencies| {
                    t.try_stamp(Limits {
                        entries,
                        bytes,
                        dependencies,
                    })
                    .unwrap_err()
                    .to_string()
                };
                let message =
                    |folder: &str| format!("{folder} is too large to check before a run.");
                let total = 30 + small_files;
                assert_eq!(error(total - 1, 1000, 1000), message(large));
                assert_eq!(error(1000, total as u64 * 4 - 1, 1000), message(large));
                assert_eq!(
                    error(1000, 1000, total - 1),
                    message(&format!("{large}-deps/node_modules"))
                );
            }
        }
    }

    #[test]
    fn a_cap_names_the_root_when_no_folder_stands_out() {
        let t = Tree::new();
        for folder in ["a", "b", "c"] {
            for i in 0..4 {
                t.write(&format!("{folder}/{i}"), "");
            }
        }
        let error = t
            .try_stamp(Limits {
                entries: 14,
                ..LIMITS
            })
            .unwrap_err()
            .to_string();
        assert!(error.starts_with("The project folder is"), "{error}");
    }

    #[test]
    fn skipped_caches_are_still_counted() {
        let t = Tree::new();
        for i in 0..4 {
            t.write(&format!("lib/{i}.pyc"), "");
        }
        let limits = |dependencies| Limits {
            entries: 1,
            bytes: 0,
            dependencies,
        };
        // Only `lib` itself uses the content caps.
        t.try_stamp(limits(4)).unwrap();
        assert_eq!(
            t.try_stamp(limits(3)).unwrap_err().to_string(),
            "lib is too large to check before a run."
        );
    }

    #[cfg(unix)]
    #[test]
    fn a_link_into_a_skipped_cache_blocks_the_run() {
        let t = Tree::new();
        t.write("__pycache__/real.tf", "")
            .write("real.pyc", "")
            .write("sub/__pycache__/x/y", "");
        for target in [
            "__pycache__/real.tf",
            "__pycache__",
            "real.pyc",
            "sub/__pycache__/x",
        ] {
            t.link("main.tf", target);
            assert!(
                t.error().ends_with("inside the project: main.tf"),
                "{target}"
            );
        }
        // Only a real cache: a folder with such a file name is read.
        t.write("kept.pyc/real.tf", "one");
        t.link("main.tf", "kept.pyc/real.tf");
        let first = t.stamp();
        t.write("kept.pyc/real.tf", "two");
        assert_ne!(first, t.stamp());
    }

    /// What can take a listed file's place before it is read.
    #[cfg(unix)]
    #[test]
    fn a_file_exchanged_after_listing_is_not_opened() {
        let t = Tree::new();
        t.write("sub/file", "inside");
        fs::write(t.outside.join("file"), "secret").unwrap();
        let path = t.root.join("sub/file");
        assert_eq!(open_unchanged(&path).unwrap().1, 6);
        let refused = || open_unchanged(&path).unwrap_err().to_string() == FILE_ERROR;

        t.link("sub/file", t.outside.join("file"));
        assert!(refused(), "link");

        fs::remove_file(&path).unwrap();
        let made = std::process::Command::new("mkfifo").arg(&path).status();
        assert!(made.unwrap().success());
        // Returns instead of waiting for a writer.
        assert!(refused(), "pipe");

        fs::remove_dir_all(t.root.join("sub")).unwrap();
        t.link("sub", &t.outside);
        assert!(refused(), "linked folder");
    }

    #[test]
    fn depth_is_bounded() {
        let t = Tree::new();
        let deep = "d/".repeat(40);
        t.write(&format!("node_modules/{deep}f"), "");
        t.stamp();
        t.write(&format!("{deep}f"), "");
        assert!(t.error().ends_with("is too large to check before a run."));
    }

    #[test]
    fn the_root_must_be_a_canonical_folder() {
        let t = Tree::new();
        t.write("f", "");
        let mut h = Sha256::new();
        assert!(hash_tree(&t.root.join("f"), &mut h).is_err());
        assert!(hash_tree(&t.root.join("missing"), &mut h).is_err());
        assert!(hash_tree(&t.root.join("../project"), &mut h).is_err());
        assert!(hash_tree(&t.root, &mut h).is_ok());
    }
}
