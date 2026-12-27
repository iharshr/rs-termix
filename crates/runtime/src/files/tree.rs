//! The rules for names, plans and listings. Nothing here touches the network:
//! every name and path that comes from a server or a page is untrusted.

use super::{Entry, EntryKind, FileFailure, PlannedEntry};
use sha2::{Digest, Sha256};
use std::cmp::Ordering;
use std::collections::HashSet;
use std::ffi::OsStr;

/// Most entries read from one folder.
pub(crate) const LIST_CAP: usize = 100_000;
/// Entries in one reply of a listing.
pub(crate) const PAGE: usize = 5_000;
/// Most entries in one upload plan.
pub(crate) const PLAN_CAP: usize = 50_000;
/// Longest name that can be addressed, and longest relative path of a plan.
const NAME_BYTES: usize = 4096;
/// Longest name that common local file systems take.
const LOCAL_NAME_BYTES: usize = 255;
/// Highest number tried for a top folder that exists.
const TOP_FOLDERS: u32 = 1000;

const BAD_PLAN: &str = "The upload holds a path that cannot be used.";
const TOO_MANY: &str = "An upload can hold at most 50,000 items. Upload subfolders separately.";
const BAD_PLAN_SIZE: &str = "The upload is too large to count.";
const PROTECTED: &str = "The root folder, your home folder and the folders above it cannot be deleted or changed with everything inside.";
const BAD_PATH: &str = "The server did not give a full path for this item.";
const BAD_CURSOR: &str = "The folder list is out of date. Open the folder again.";

/// Whose naming rules a downloaded file has to satisfy.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Platform {
    Unix,
    Windows,
}

impl Platform {
    pub(crate) const CURRENT: Self = if cfg!(windows) {
        Self::Windows
    } else {
        Self::Unix
    };
}

/// The remote name as a local file name on this device, or `None` to skip it.
/// It is always a single component, so it cannot leave its folder.
pub(crate) fn local_name(name: &str) -> Option<&OsStr> {
    local_name_on(name, Platform::CURRENT)
}

/// [`local_name`] with the rules of the given platform.
pub(crate) fn local_name_on(name: &str, platform: Platform) -> Option<&OsStr> {
    // A name that reads as another one is not put on this device.
    if matches!(name, "" | "." | "..") || name.chars().any(|c| c == '/' || disguising(c)) {
        return None;
    }
    if platform == Platform::Windows
        && (name.contains(['\\', ':', '*', '?', '"', '<', '>', '|'])
            || name.ends_with(['.', ' '])
            || reserved_device(name))
    {
        return None;
    }
    Some(OsStr::new(name))
}

/// Windows opens a device for these names, whatever follows the first dot.
fn reserved_device(name: &str) -> bool {
    let stem = name.split('.').next().unwrap_or_default();
    let stem = stem.trim_end_matches(' ').to_ascii_uppercase();
    if matches!(
        stem.as_str(),
        "CON" | "PRN" | "AUX" | "NUL" | "CONIN$" | "CONOUT$"
    ) {
        return true;
    }
    stem.strip_prefix("COM")
        .or_else(|| stem.strip_prefix("LPT"))
        .is_some_and(|rest| {
            let mut rest = rest.chars();
            matches!(rest.next(), Some('0'..='9' | '¹' | '²' | '³')) && rest.next().is_none()
        })
}

/// The names to create a top folder under, in order: the name itself, then
/// `name (2)` and so on. The caller creates each exclusively and takes the first
/// that did not exist. Nothing when the name cannot be used on this device.
pub(crate) fn top_folder_names(name: &str) -> impl Iterator<Item = String> {
    let usable = local_name(name).is_some();
    (1..=TOP_FOLDERS)
        .take_while(move |_| usable)
        .map(move |number| {
            let suffix = if number == 1 {
                String::new()
            } else {
                format!(" ({number})")
            };
            let room = LOCAL_NAME_BYTES.saturating_sub(suffix.len());
            // A name that is already too long is left to fail as it is.
            let base = if number == 1 || name.len() <= room {
                name
            } else {
                truncated(name, room)
            };
            format!("{base}{suffix}")
        })
}

/// The longest prefix of at most `bytes` that ends between characters.
pub(crate) fn truncated(text: &str, bytes: usize) -> &str {
    let mut end = bytes.min(text.len());
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    text.get(..end).unwrap_or_default()
}

/// What an upload plan holds.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct PlanTotals {
    pub(crate) files: u64,
    pub(crate) folders: u64,
    pub(crate) bytes: u64,
}

/// Refuse the whole plan if any entry could name something outside the chosen
/// folder, is neither a file nor a folder, or if there are too many.
pub(crate) fn validate_plan(entries: &[PlannedEntry]) -> Result<PlanTotals, FileFailure> {
    if entries.len() > PLAN_CAP {
        return Err(FileFailure::Unsupported(TOO_MANY));
    }
    let mut totals = PlanTotals::default();
    for entry in entries {
        if !valid_relative(&entry.path) {
            return Err(FileFailure::Unsupported(BAD_PLAN));
        }
        match entry.kind {
            EntryKind::File => {
                totals.files += 1;
                totals.bytes = totals
                    .bytes
                    .checked_add(entry.size)
                    .ok_or(FileFailure::Unsupported(BAD_PLAN_SIZE))?;
            }
            EntryKind::Folder => totals.folders += 1,
            EntryKind::Link | EntryKind::Other => {
                return Err(FileFailure::Unsupported(BAD_PLAN));
            }
        }
    }
    Ok(totals)
}

/// A relative path whose parts are all real names. A leading, trailing or double
/// slash gives an empty part.
pub(crate) fn valid_relative(path: &str) -> bool {
    path.len() <= NAME_BYTES
        && !path.chars().any(char::is_control)
        && path.split('/').all(|part| !part.is_empty())
        && !dot_part(path)
}

/// Whether a part is `.` or `..`. `\` separates too, as it does on Windows,
/// which a server or the device that unpacks may run.
pub(crate) fn dot_part(path: &str) -> bool {
    path.split(['/', '\\'])
        .any(|part| matches!(part, "." | ".."))
}

/// A name as it may be shown.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Shown {
    pub(crate) name: String,
    /// False: the shown name does not address the item, so it has no actions.
    pub(crate) usable: bool,
}

/// Characters that reorder or break the text around them.
pub(crate) fn disguising(c: char) -> bool {
    c.is_control()
        || matches!(
            c,
            '\u{61c}' | '\u{200e}' | '\u{200f}' | '\u{2028}'..='\u{202e}' | '\u{2066}'..='\u{2069}'
        )
}

/// The display form of a name from a server. It never fails: what cannot be
/// shown or addressed is replaced by U+FFFD and marked.
pub(crate) fn shown_name(raw: &[u8]) -> Shown {
    if raw.len() <= NAME_BYTES
        && let Ok(name) = std::str::from_utf8(raw)
        && !matches!(name, "" | "." | "..")
        && !name.chars().any(|c| c == '/' || disguising(c))
    {
        return Shown {
            name: name.into(),
            usable: true,
        };
    }
    // Only as much of an endless name as can be shown is looked at.
    let start = raw.get(..NAME_BYTES).unwrap_or(raw);
    let cleaned: String = String::from_utf8_lossy(start)
        .chars()
        .map(|c| {
            if c == '/' || disguising(c) {
                char::REPLACEMENT_CHARACTER
            } else {
                c
            }
        })
        .collect();
    Shown {
        name: truncated(&cleaned, NAME_BYTES).into(),
        usable: false,
    }
}

/// Case-blind order in which runs of digits count as numbers, so `file2` comes
/// before `file10`. Names that this finds equal are ordered by their bytes.
pub(crate) fn natural_cmp(a: &str, b: &str) -> Ordering {
    let mut left = a.chars().flat_map(char::to_lowercase).peekable();
    let mut right = b.chars().flat_map(char::to_lowercase).peekable();
    loop {
        let (x, y) = match (left.peek().copied(), right.peek().copied()) {
            (Some(x), Some(y)) => (x, y),
            (None, None) => return a.cmp(b),
            (None, Some(_)) => return Ordering::Less,
            (Some(_), None) => return Ordering::Greater,
        };
        let order = if x.is_ascii_digit() && y.is_ascii_digit() {
            number_cmp(&mut left, &mut right)
        } else {
            left.next();
            right.next();
            // All digits sort alike against a character that is not one.
            let rank = |c: char| if c.is_ascii_digit() { '0' } else { c };
            rank(x).cmp(&rank(y))
        };
        if order != Ordering::Equal {
            return order;
        }
    }
}

/// Compare the two numbers that start here, of any length, and consume them.
fn number_cmp<I: Iterator<Item = char>>(
    left: &mut std::iter::Peekable<I>,
    right: &mut std::iter::Peekable<I>,
) -> Ordering {
    while left.next_if_eq(&'0').is_some() {}
    while right.next_if_eq(&'0').is_some() {}
    let mut first = Ordering::Equal;
    loop {
        let x = left.next_if(char::is_ascii_digit);
        let y = right.next_if(char::is_ascii_digit);
        match (x, y) {
            (Some(x), Some(y)) => first = first.then(x.cmp(&y)),
            // The longer number is the larger one.
            (Some(_), None) => return Ordering::Greater,
            (None, Some(_)) => return Ordering::Less,
            (None, None) => return first,
        }
    }
}

/// Folders and links to folders first, then by natural name.
pub(crate) fn listing_cmp(a: &Entry, b: &Entry) -> Ordering {
    let file = |e: &Entry| !(e.kind == EntryKind::Folder || e.link_folder);
    file(a)
        .cmp(&file(b))
        .then_with(|| natural_cmp(&a.name, &b.name))
}

/// Gathers the rows of one folder up to [`LIST_CAP`].
#[derive(Default)]
pub(crate) struct Collector {
    entries: Vec<Entry>,
    truncated: bool,
}

impl Collector {
    /// False once a row had to be left out, so the reading can stop.
    pub(crate) fn add(&mut self, rows: Vec<Entry>) -> bool {
        // Links to folders come once more, and replace their earlier rows.
        let (linked, mut rows): (Vec<_>, Vec<_>) = rows.into_iter().partition(|r| r.link_folder);
        if !linked.is_empty() {
            let mut names: HashSet<&str> = linked.iter().map(|r| r.name.as_str()).collect();
            for entry in &mut self.entries {
                if entry.kind == EntryKind::Link && names.remove(entry.name.as_str()) {
                    entry.link_folder = true;
                }
            }
            let names: HashSet<String> = names.into_iter().map(str::to_owned).collect();
            rows.extend(linked.into_iter().filter(|r| names.contains(&r.name)));
        }
        let room = LIST_CAP.saturating_sub(self.entries.len());
        self.truncated |= rows.len() > room;
        self.entries.extend(rows.into_iter().take(room));
        !self.truncated
    }

    pub(crate) fn finish(mut self) -> Snapshot {
        self.entries.sort_by(listing_cmp);
        Snapshot {
            id: uuid::Uuid::new_v4().simple().to_string(),
            unusable: self.entries.iter().filter(|e| !e.usable).count(),
            entries: self.entries,
            truncated: self.truncated,
        }
    }
}

/// One folder as it was read, sorted. Pages come from this, so a change on the
/// server cannot move a row from one page to another.
pub(crate) struct Snapshot {
    id: String,
    entries: Vec<Entry>,
    unusable: usize,
    truncated: bool,
}

/// One reply of a listing.
#[derive(Debug)]
pub(crate) struct Page<'a> {
    pub(crate) entries: &'a [Entry],
    /// For the next page. None on the last one.
    pub(crate) cursor: Option<String>,
    pub(crate) total: usize,
    pub(crate) unusable: usize,
    /// Only the first [`LIST_CAP`] entries were read.
    pub(crate) truncated: bool,
}

impl Snapshot {
    /// Whether this cursor was given out by this snapshot.
    pub(crate) fn owns(&self, cursor: &str) -> bool {
        self.offset(cursor).is_some()
    }

    fn offset(&self, cursor: &str) -> Option<usize> {
        let (id, offset) = cursor.split_once(':')?;
        let offset: usize = offset.parse().ok()?;
        (id == self.id && offset < self.entries.len()).then_some(offset)
    }

    /// The first page, or the one that `cursor` names.
    pub(crate) fn page(&self, cursor: Option<&str>) -> Result<Page<'_>, FileFailure> {
        let start = match cursor {
            None => 0,
            Some(cursor) => self
                .offset(cursor)
                .ok_or(FileFailure::Unsupported(BAD_CURSOR))?,
        };
        let end = self.entries.len().min(start + PAGE);
        Ok(Page {
            entries: self.entries.get(start..end).unwrap_or_default(),
            cursor: (end < self.entries.len()).then(|| format!("{}:{end}", self.id)),
            total: self.entries.len(),
            unusable: self.unusable,
            truncated: self.truncated,
        })
    }
}

/// The parts of a canonical path. None if it is relative or not canonical.
fn parts(path: &str) -> Option<Vec<&str>> {
    let rest = path.strip_prefix('/')?;
    let parts: Vec<_> = rest.split('/').filter(|part| !part.is_empty()).collect();
    (!parts.iter().any(|part| matches!(*part, "." | ".."))).then_some(parts)
}

/// Whether a delete plan may hold this item. `path` is the canonical path of the
/// item's parent with the item's name, and `home` is canonical too. `/`, the
/// home folder and every folder above it are refused.
pub(crate) fn refuse_protected(path: &str, home: &str) -> Result<(), FileFailure> {
    let (Some(path), Some(home)) = (parts(path), parts(home)) else {
        return Err(FileFailure::Unsupported(BAD_PATH));
    };
    // The root has no parts, so it is above everything.
    if home.starts_with(&path) {
        return Err(FileFailure::Unsupported(PROTECTED));
    }
    Ok(())
}

/// The folder of an absolute path and the name in it, which can be addressed.
pub(crate) fn item_path(path: &str) -> Option<(&str, &str)> {
    let path = path.trim_end_matches('/');
    let (parent, name) = path.rsplit_once('/')?;
    let parent = if parent.is_empty() { "/" } else { parent };
    let usable = path.starts_with('/') && !matches!(name, "" | "." | "..");
    usable.then_some((parent, name))
}

/// One item as a delete or a permission change found it.
#[derive(Clone, Debug)]
pub(crate) struct Found {
    pub(crate) name: String,
    pub(crate) kind: EntryKind,
    pub(crate) size: u64,
    pub(crate) modified: Option<i64>,
}
impl Found {
    pub(crate) fn of(entry: &Entry) -> Self {
        Self {
            name: entry.name.clone(),
            kind: entry.kind,
            size: entry.size,
            modified: entry.modified,
        }
    }
    /// Whether the server still has what was looked at. The size and time of a
    /// folder change with what is removed from it, so only its kind counts.
    pub(crate) fn still(&self, now: &Entry) -> bool {
        now.kind == self.kind
            && (self.kind == EntryKind::Folder
                || (now.size == self.size && now.modified == self.modified))
    }
}

/// The planned items of one folder, which is named by its canonical path.
pub(crate) struct Batch {
    pub(crate) folder: String,
    pub(crate) items: Vec<Found>,
}
impl Batch {
    /// How far below the root the folder is. Deeper ones are done first.
    pub(crate) fn depth(&self) -> usize {
        self.folder.split('/').filter(|p| !p.is_empty()).count()
    }
}

/// Exactly what a review shows, and what runs after it.
pub(crate) struct Plan {
    /// Deepest first.
    pub(crate) batches: Vec<Batch>,
    pub(crate) files: u64,
    pub(crate) folders: u64,
    /// Links and other entries.
    pub(crate) links: u64,
    pub(crate) bytes: u64,
}
impl Plan {
    pub(crate) fn new(mut batches: Vec<Batch>) -> Self {
        batches.retain(|batch| !batch.items.is_empty());
        for batch in &mut batches {
            batch.items.sort_by(|a, b| a.name.cmp(&b.name));
        }
        batches.sort_by(|a, b| {
            b.depth()
                .cmp(&a.depth())
                .then_with(|| a.folder.cmp(&b.folder))
        });
        let mut plan = Self {
            batches: Vec::new(),
            files: 0,
            folders: 0,
            links: 0,
            bytes: 0,
        };
        for item in batches.iter().flat_map(|batch| &batch.items) {
            match item.kind {
                EntryKind::File => {
                    plan.files += 1;
                    plan.bytes = plan.bytes.saturating_add(item.size);
                }
                EntryKind::Folder => plan.folders += 1,
                EntryKind::Link | EntryKind::Other => plan.links += 1,
            }
        }
        plan.batches = batches;
        plan
    }
    /// Over everything the review shows and binds. `what` names the change.
    pub(crate) fn digest(&self, what: &str) -> String {
        let mut hash = Sha256::new();
        let mut add = |text: &[u8]| {
            hash.update((text.len() as u64).to_be_bytes());
            hash.update(text);
        };
        add(what.as_bytes());
        for batch in &self.batches {
            add(batch.folder.as_bytes());
            add(&(batch.items.len() as u64).to_be_bytes());
            for item in &batch.items {
                add(item.name.as_bytes());
                add(&[item.kind as u8]);
                if item.kind != EntryKind::Folder {
                    add(&item.size.to_be_bytes());
                    add(format!("{:?}", item.modified).as_bytes());
                }
            }
        }
        hash.finalize()
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(name: &str, kind: EntryKind) -> Entry {
        Entry {
            name: name.into(),
            kind,
            size: 0,
            modified: None,
            mode: None,
            owner: None,
            link_folder: false,
            usable: true,
        }
    }

    #[test]
    fn local_names_on_every_platform() {
        for platform in [Platform::Unix, Platform::Windows] {
            for bad in [
                "",
                ".",
                "..",
                "a/b",
                "/",
                "../x",
                "a\0b",
                "a\nb",
                "a\tb",
                "a\x1b",
                "a\u{7f}",
                "a\u{85}",
                "gpj\u{202e}exe",
            ] {
                assert_eq!(local_name_on(bad, platform), None, "{bad:?}");
            }
            assert_eq!(
                local_name_on("...", Platform::Unix),
                Some(OsStr::new("..."))
            );
            assert_eq!(local_name_on("...", Platform::Windows), None);
            assert_eq!(local_name(".."), None);
            assert_eq!(local_name("file.txt"), Some(OsStr::new("file.txt")));
            for good in ["a", ".profile", "a b", "é.txt", "CONSOLE", "com10"] {
                assert_eq!(
                    local_name_on(good, platform),
                    Some(OsStr::new(good)),
                    "{good}"
                );
            }
        }
    }

    #[test]
    fn local_names_on_windows() {
        for bad in [
            "CON",
            "con",
            "con.txt",
            "Con .txt",
            "NUL.tar.gz",
            "PRN",
            "aux",
            "COM1",
            "com9.log",
            "LPT0",
            "COM¹",
            "CONOUT$",
            "a:b",
            "a\\b",
            "a*",
            "a?",
            "a\"b",
            "a<",
            "a>",
            "a|b",
            "trailing.",
            "trailing ",
        ] {
            assert_eq!(local_name_on(bad, Platform::Windows), None, "{bad:?}");
            assert!(local_name_on(bad, Platform::Unix).is_some(), "{bad:?}");
        }
        for good in ["COM", "COMA", "LPT12", "xCON", "a.con", " lead"] {
            assert!(local_name_on(good, Platform::Windows).is_some(), "{good}");
        }
    }

    #[test]
    fn an_existing_top_folder_gets_a_number() {
        let names: Vec<_> = top_folder_names("logs").take(3).collect();
        assert_eq!(names, ["logs", "logs (2)", "logs (3)"]);
        assert_eq!(top_folder_names("..").count(), 0);
        assert_eq!(top_folder_names("a/b").count(), 0);
        assert_eq!(top_folder_names("x").count(), 1000);
        let long = "é".repeat(127);
        for name in top_folder_names(&long).skip(1).take(20) {
            assert!(name.len() <= 255 && name.ends_with(')'), "{name}");
        }

        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir(dir.path().join("logs")).unwrap();
        std::fs::write(dir.path().join("logs (2)"), "kept").unwrap();
        let made = top_folder_names("logs")
            .find(|name| std::fs::create_dir(dir.path().join(name)).is_ok());
        assert_eq!(made.as_deref(), Some("logs (3)"));
    }

    fn planned(path: &str, kind: EntryKind, size: u64) -> PlannedEntry {
        PlannedEntry {
            path: path.into(),
            kind,
            size,
        }
    }

    #[test]
    fn plans_refuse_traversal() {
        for path in [
            "",
            "/",
            "/etc/passwd",
            ".",
            "..",
            "../x",
            "a/../b",
            "a/..",
            "a//b",
            "a/",
            "./a",
            "a/.",
            "a\0",
            "a/b\nc",
            "a\x7f",
            // `\` separates on a Windows server.
            "a/..\\..\\..\\evil",
            "..\\a",
            "a\\..",
            "a\\.\\b",
        ] {
            assert_eq!(
                validate_plan(&[
                    planned("ok", EntryKind::File, 1),
                    planned(path, EntryKind::File, 1)
                ]),
                Err(FileFailure::Unsupported(BAD_PLAN)),
                "{path:?}"
            );
        }
        let long = "a/".repeat(2048) + "b";
        assert!(validate_plan(&[planned(&long, EntryKind::File, 1)]).is_err());
        for kind in [EntryKind::Link, EntryKind::Other] {
            assert!(validate_plan(&[planned("a", kind, 0)]).is_err());
        }
        assert!(
            validate_plan(&[
                planned("a", EntryKind::File, u64::MAX),
                planned("b", EntryKind::File, 1)
            ])
            .is_err()
        );
        assert_eq!(
            validate_plan(&[
                planned("empty", EntryKind::Folder, 9),
                planned("empty/...", EntryKind::File, 3),
                planned("a\\b", EntryKind::File, 4),
            ]),
            Ok(PlanTotals {
                files: 2,
                folders: 1,
                bytes: 7
            })
        );
    }

    #[test]
    fn plans_are_capped() {
        let mut entries: Vec<_> = (0..PLAN_CAP)
            .map(|i| planned(&format!("f{i}"), EntryKind::File, 1))
            .collect();
        assert_eq!(validate_plan(&entries).unwrap().files, 50_000);
        entries.push(planned("more", EntryKind::File, 1));
        let refused = validate_plan(&entries).unwrap_err();
        assert_eq!(refused, FileFailure::Unsupported(TOO_MANY));
        // Not the words of the delete review.
        assert!(!refused.to_string().contains("Delete"));
    }

    #[test]
    fn unusable_names_are_cleaned_and_marked() {
        for good in ["a", "é", "a\\b", "👩\u{200d}💻", "\u{fffd}"] {
            let shown = shown_name(good.as_bytes());
            assert!(shown.usable && shown.name == good, "{good:?}");
        }
        for (raw, expected) in [
            (&b"caf\xe9"[..], "caf\u{fffd}"),
            (b"a\nb\0", "a\u{fffd}b\u{fffd}"),
            ("gpj\u{202e}exe".as_bytes(), "gpj\u{fffd}exe"),
            ("a\u{2066}b\u{200f}".as_bytes(), "a\u{fffd}b\u{fffd}"),
            (b"a/b", "a\u{fffd}b"),
            (b"..", ".."),
            (b"", ""),
        ] {
            let shown = shown_name(raw);
            assert_eq!(shown.name, expected);
            assert!(!shown.usable, "{raw:?}");
        }
        assert!(shown_name(&[b'a'; 4096]).usable);
        let long = shown_name(&[b'a'; 4097]);
        assert!(!long.usable && long.name.len() == 4096);
        let wide = shown_name(&[0xff; 100_000]);
        assert!(!wide.usable && wide.name.len() <= 4096);
    }

    #[test]
    fn natural_order() {
        let sorted = [
            "",
            "-a",
            "1",
            "01b",
            "2",
            "10",
            "a",
            "file",
            "File2",
            "file2",
            "file02b",
            "file10",
            "file10a",
            "file99999999999999999999999",
            "file100000000000000000000000",
            "é",
        ];
        let mut names = sorted;
        names.reverse();
        names.sort_by(|a, b| natural_cmp(a, b));
        assert_eq!(names, sorted);
        for a in sorted {
            for b in sorted {
                assert_eq!(natural_cmp(a, b), natural_cmp(b, a).reverse(), "{a} {b}");
            }
        }
        assert_eq!(natural_cmp("a01", "a1"), Ordering::Less);
    }

    /// Pseudo-random names: no panic and a total order.
    #[test]
    fn random_names_are_ordered_and_shown() {
        let mut seed = 1u64;
        let mut next = move |n: usize| {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            (seed % n as u64) as usize
        };
        let atoms = [
            "0", "1", "9", "a", "A", "-", "/", "\r", "\n", "\0", "é", "İ", "ß", "\u{feff}", "٣",
            ".",
        ];
        let strings: Vec<String> = (0..160)
            .map(|_| (0..next(7)).map(|_| atoms[next(atoms.len())]).collect())
            .collect();
        for a in &strings {
            for b in &strings {
                let ab = natural_cmp(a, b);
                assert_eq!(ab, natural_cmp(b, a).reverse());
                assert_eq!(ab == Ordering::Equal, a == b);
                for c in &strings {
                    if ab == Ordering::Less && natural_cmp(b, c) == Ordering::Less {
                        assert_eq!(natural_cmp(a, c), Ordering::Less, "{a:?} {b:?} {c:?}");
                    }
                }
            }
        }
        for _ in 0..20_000 {
            let raw: Vec<u8> = (0..next(12)).map(|_| next(256) as u8).collect();
            shown_name(&raw);
        }
    }

    #[test]
    fn folders_come_first_and_pages_are_stable() {
        let mut rows: Vec<_> = (0..12_000)
            .rev()
            .map(|i| entry(&format!("file{i}"), EntryKind::File))
            .collect();
        rows.push(entry("zoo", EntryKind::Folder));
        let mut link = entry("www", EntryKind::Link);
        link.link_folder = true;
        rows.push(link);
        rows.push(entry("alink", EntryKind::Link));
        let mut odd = entry("odd\u{fffd}", EntryKind::File);
        odd.usable = false;
        rows.push(odd);
        let mut collector = Collector::default();
        assert!(collector.add(rows));
        let snapshot = collector.finish();

        let mut names = Vec::new();
        let mut sizes = Vec::new();
        let mut cursor = None;
        loop {
            let page = snapshot.page(cursor.as_deref()).unwrap();
            assert_eq!(
                (page.total, page.unusable, page.truncated),
                (12_004, 1, false)
            );
            sizes.push(page.entries.len());
            names.extend(page.entries.iter().map(|e| e.name.clone()));
            // Asking again gives the same page.
            let again = snapshot.page(cursor.as_deref()).unwrap();
            assert_eq!(
                again.entries.first().unwrap().name,
                names[names.len() - sizes[sizes.len() - 1]]
            );
            match page.cursor {
                Some(next) => {
                    assert!(snapshot.owns(&next));
                    cursor = Some(next);
                }
                None => break,
            }
        }
        assert_eq!(sizes, [5_000, 5_000, 2_004]);
        assert_eq!(&names[..5], ["www", "zoo", "alink", "file0", "file1"]);
        assert_eq!(
            names[5..13],
            (2..10).map(|i| format!("file{i}")).collect::<Vec<_>>()[..]
        );
        assert_eq!(names.iter().collect::<HashSet<_>>().len(), 12_004);

        let other = Collector::default().finish();
        let cursor = cursor.unwrap();
        assert!(!other.owns(&cursor));
        for bad in [cursor.as_str(), "", "x", ":", "x:5"] {
            assert!(other.page(Some(bad)).is_err());
        }
        assert!(
            snapshot
                .page(Some(&format!("{}:99999", snapshot.id)))
                .is_err()
        );
        assert!(snapshot.page(Some(&format!("{}:-1", snapshot.id))).is_err());
        assert!(other.page(None).unwrap().entries.is_empty());
    }

    #[test]
    fn listings_are_capped() {
        let rows = |n| vec![entry("a", EntryKind::File); n];
        let mut collector = Collector::default();
        assert!(collector.add(rows(LIST_CAP)));
        assert!(!collector.truncated);
        assert!(!collector.add(rows(1)));
        let snapshot = collector.finish();
        let page = snapshot.page(None).unwrap();
        assert_eq!((page.total, page.truncated), (100_000, true));
    }

    #[test]
    fn root_and_home_are_protected() {
        let home = "/home/deploy";
        for path in [
            "/",
            "//",
            "/home",
            "/home/",
            "/home/deploy",
            "/home//deploy/",
        ] {
            assert_eq!(
                refuse_protected(path, home),
                Err(FileFailure::Unsupported(PROTECTED)),
                "{path}"
            );
        }
        for path in [
            "/home/deploy/x",
            "/home/dep",
            "/home/deploy2",
            "/etc",
            "/home/other",
        ] {
            assert_eq!(refuse_protected(path, home), Ok(()), "{path}");
        }
        for (path, home) in [
            ("", home),
            ("etc", home),
            ("/home/deploy/..", home),
            ("/a/./b", home),
            ("/etc", ""),
            ("/etc", "home"),
        ] {
            assert_eq!(
                refuse_protected(path, home),
                Err(FileFailure::Unsupported(BAD_PATH))
            );
        }
        assert!(refuse_protected("/", "/").is_err());
        assert!(refuse_protected("/etc", "/").is_ok());
    }
}
