//! The destination each saved host last used from this device. Sync can move a
//! host to another server, and the first connection there needs a review.
use anyhow::{Context, Result, ensure};
use rs_termix_core::Host;
use std::{
    cell::RefCell,
    collections::HashMap,
    fs,
    io::{Read, Write},
    path::{Path, PathBuf},
    sync::Mutex,
};

const MAX_FILE: u64 = 4 * 1024 * 1024;
static WRITING: Mutex<()> = Mutex::new(());

type Seen = HashMap<String, String>;

pub(super) fn label(host: &Host) -> String {
    if host.address.contains(':') {
        return format!("{}@[{}]:{}", host.username, host.address, host.port);
    }
    format!("{}@{}:{}", host.username, host.address, host.port)
}

/// Kept beside the workspace file, never synced.
pub(super) struct Destinations {
    file: PathBuf,
    seen: RefCell<Seen>,
}
impl Destinations {
    pub(super) fn open(db: &Path) -> Self {
        let mut file = db.as_os_str().to_owned();
        file.push(".destinations.json");
        let file = PathBuf::from(file);
        let seen = read(&file).unwrap_or_else(|_| {
            log::warn!("could not read the last used destinations");
            Seen::new()
        });
        Self {
            file,
            seen: RefCell::new(seen),
        }
    }

    /// Where the host was before, if the user has not accepted its present
    /// destination. `shown` counts as long as nothing is recorded.
    pub(super) fn moved(&self, host: &Host, shown: &str) -> Option<String> {
        if host.id.is_empty() {
            return None;
        }
        let seen = self.seen.borrow();
        let last = seen.get(&host.id).map_or(shown, String::as_str);
        (last != label(host)).then(|| last.to_owned())
    }

    /// The user saved, reviewed or reached this destination.
    pub(super) fn accept(&self, host: &Host) {
        let label = label(host);
        if host.id.is_empty() || self.seen.borrow().get(&host.id) == Some(&label) {
            return;
        }
        self.set(host.id.clone(), Some(label));
    }

    pub(super) fn remove(&self, id: &str) {
        if self.seen.borrow().contains_key(id) {
            self.set(id.to_owned(), None);
        }
    }

    fn set(&self, id: String, value: Option<String>) {
        change(&mut self.seen.borrow_mut(), &id, value.clone());
        let file = self.file.clone();
        tokio::task::spawn_blocking(move || {
            if store(&file, &id, value).is_err() {
                log::warn!("could not save the last used destination");
            }
        });
    }
}

fn change(seen: &mut Seen, id: &str, value: Option<String>) {
    match value {
        Some(value) => seen.insert(id.to_owned(), value),
        None => seen.remove(id),
    };
}

fn read(file: &Path) -> Result<Seen> {
    let input = match fs::File::open(file) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Seen::new()),
        input => input?,
    };
    let mut bytes = vec![];
    input.take(MAX_FILE + 1).read_to_end(&mut bytes)?;
    ensure!(bytes.len() as u64 <= MAX_FILE, "File too large");
    Ok(serde_json::from_slice(&bytes)?)
}

/// Changes one entry, so that another window's entries stay.
fn store(file: &Path, id: &str, value: Option<String>) -> Result<()> {
    let _guard = WRITING.lock().unwrap_or_else(|e| e.into_inner());
    let mut seen = read(file).unwrap_or_default();
    change(&mut seen, id, value);
    replace(file, &serde_json::to_vec(&seen)?)
}

/// Replaces a file of this device, readable by the user alone, in one step.
pub(super) fn replace(file: &Path, bytes: &[u8]) -> Result<()> {
    let mut temp = file.as_os_str().to_owned();
    temp.push(format!(".{}.tmp", uuid::Uuid::new_v4()));
    let temp = PathBuf::from(temp);
    let mut options = fs::OpenOptions::new();
    options.create_new(true).write(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let mut output = options.open(&temp)?;
    let result = output
        .write_all(bytes)
        .and_then(|()| output.sync_all())
        .and_then(|()| {
            drop(output);
            fs::rename(&temp, file)
        });
    if result.is_err() {
        let _ = fs::remove_file(&temp);
    }
    result.context("Could not replace the file")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn entries_survive_and_only_a_move_is_reported() {
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("lab.db");
        let mut host = Host {
            id: "a".into(),
            name: "Lab".into(),
            address: "one.invalid".into(),
            username: "demo".into(),
            port: 22,
            folder: String::new(),
            tags: vec![],
            pinned: false,
        };
        let first = Destinations::open(&db);
        assert_eq!(first.moved(&host, &label(&host)), None);
        assert_eq!(
            first.moved(&host, "old@two.invalid:22").as_deref(),
            Some("old@two.invalid:22")
        );
        store(&first.file, "a", Some(label(&host))).unwrap();
        store(&first.file, "b", Some("other".into())).unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = fs::metadata(&first.file).unwrap().permissions().mode();
            assert_eq!(mode & 0o777, 0o600);
        }

        let second = Destinations::open(&db);
        assert_eq!(second.moved(&host, "ignored"), None);
        host.name = "Renamed".into();
        assert_eq!(second.moved(&host, "ignored"), None);
        host.port = 2222;
        assert_eq!(
            second.moved(&host, &label(&host)).as_deref(),
            Some("demo@one.invalid:22")
        );
        // Quick Connect has no saved destination.
        host.id = String::new();
        assert_eq!(second.moved(&host, "ignored"), None);

        store(&second.file, "a", None).unwrap();
        assert_eq!(read(&second.file).unwrap().len(), 1);
        fs::write(&second.file, "not json").unwrap();
        assert!(Destinations::open(&db).seen.borrow().is_empty());
        assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 1);
    }
}
