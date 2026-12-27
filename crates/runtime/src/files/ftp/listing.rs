//! Folder listings: the facts of MLSD and MLST, and the text of LIST as Unix and
//! DOS servers write it. Everything here comes from the server and is untrusted.

use super::super::{Entry, EntryKind};
use std::time::{SystemTime, UNIX_EPOCH};

const DAY: i64 = 86_400;
/// Longest cleaned form of a name that cannot be used.
const SHOWN: usize = 255;

#[derive(Debug, PartialEq, Eq)]
pub(super) enum Row<'a> {
    /// The name as the server wrote it, and the item with its cleaned name.
    Entry(&'a str, Entry),
    /// Understood, but not an item: the folder itself, its parent or a total.
    Known,
    Unknown,
}

pub(super) fn now() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs() as i64)
}
/// The root folder: the only item that has no name of its own.
pub(super) fn root() -> Entry {
    Entry {
        name: "/".into(),
        usable: true,
        ..entry("", EntryKind::Folder)
    }
}
/// A line that was not understood. It is shown, so that nothing is missing
/// silently, but nothing can be done with it.
pub(super) fn unread(line: &str) -> Entry {
    Entry {
        name: shown(line),
        usable: false,
        ..entry("", EntryKind::Other)
    }
}
/// An item that exists although the listing does not show it. Its kind is not
/// known: it may be a link.
pub(super) fn unlisted(name: &str, size: u64) -> Entry {
    Entry {
        size,
        usable: false,
        ..entry(name, EntryKind::Other)
    }
}
fn odd(c: char) -> bool {
    c.is_control()
        || matches!(c, '/' | '\u{61c}' | '\u{200e}' | '\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}')
        // Bytes that were not UTF-8.
        || c == char::REPLACEMENT_CHARACTER
}
fn shown(name: &str) -> String {
    let clean = |c| {
        if odd(c) {
            char::REPLACEMENT_CHARACTER
        } else {
            c
        }
    };
    name.chars().take(SHOWN).map(clean).collect()
}
fn entry(name: &str, kind: EntryKind) -> Entry {
    let usable = !(name.is_empty()
        || name.len() > super::PATH
        || matches!(name, "." | "..")
        || name.chars().any(odd));
    Entry {
        name: if usable { name.to_owned() } else { shown(name) },
        kind,
        size: 0,
        modified: None,
        mode: None,
        owner: None,
        link_folder: false,
        usable,
    }
}

enum Place {
    Item,
    Here,
}
/// `type=file;size=5;modify=20260112103300;UNIX.mode=0644; name`
fn facts_line(line: &str) -> Option<(&str, Entry, Place)> {
    let (mut facts, mut name) = line.split_once(' ')?;
    let mut clear = true;
    // Anyone who can make a link on the server chooses its target, which may hold
    // spaces and semicolons. It must not decide where the name starts.
    let lower = facts.to_ascii_lowercase();
    if lower.contains("=slink:") || lower.contains("=symlink:") {
        clear = match line.split_once("; ") {
            Some(parts) => {
                (facts, name) = parts;
                !name.contains("; ")
            }
            None => !name.contains(' '),
        };
    }
    let mut row = entry(name, EntryKind::Other);
    row.usable &= clear;
    let mut place = Place::Item;
    let mut typed = false;
    let (mut uid, mut gid) = (None, None);
    for (key, value) in facts.split(';').filter_map(|fact| fact.split_once('=')) {
        match key.to_ascii_lowercase().as_str() {
            // Only the first: another one can be a part of a link target.
            "type" if !typed => {
                typed = true;
                let value = value.to_ascii_lowercase();
                row.kind = match value.as_str() {
                    "file" => EntryKind::File,
                    "dir" => EntryKind::Folder,
                    "cdir" | "pdir" => {
                        place = Place::Here;
                        EntryKind::Folder
                    }
                    _ if value.starts_with("os.unix=slink")
                        || value.starts_with("os.unix=symlink") =>
                    {
                        EntryKind::Link
                    }
                    _ => EntryKind::Other,
                };
            }
            "size" => row.size = value.parse().unwrap_or(0),
            "modify" => row.modified = compact(value),
            "unix.mode" => {
                row.mode = u32::from_str_radix(value, 8).ok().map(|mode| mode & 0o7777);
            }
            "unix.uid" => uid = value.parse().ok(),
            "unix.gid" => gid = value.parse().ok(),
            _ => {}
        }
    }
    row.owner = uid.zip(gid);
    typed.then_some((name, row, place))
}
/// One line of MLSD.
pub(super) fn facts(line: &str, _now: i64) -> Row<'_> {
    match facts_line(line) {
        Some((name, entry, Place::Item)) => Row::Entry(name, entry),
        Some((_, _, Place::Here)) => Row::Known,
        None if line.is_empty() => Row::Known,
        None => Row::Unknown,
    }
}
/// The answer to MLST about one item. Servers repeat the path in various forms, so
/// the name is the one that was asked for.
pub(super) fn single(line: &str, name: &str) -> Option<Entry> {
    let (_, found, _) = facts_line(line)?;
    let named = entry(name, found.kind);
    Some(Entry {
        name: named.name,
        usable: named.usable,
        ..found
    })
}

/// One line of LIST.
pub(super) fn list(line: &str, now: i64) -> Row<'_> {
    let total = line
        .strip_prefix("total ")
        .is_some_and(|n| n.trim().bytes().all(|b| b.is_ascii_digit()));
    if line.is_empty() || total {
        return Row::Known;
    }
    match unix(line, now).or_else(|| dos(line)) {
        Some(("." | "..", _)) => Row::Known,
        Some((name, row)) => {
            let named = entry(name, row.kind);
            let entry = Entry {
                name: named.name,
                usable: named.usable && row.usable,
                ..row
            };
            Row::Entry(name, entry)
        }
        None => Row::Unknown,
    }
}

/// Words with their end in the line. The name starts after the last one we need.
fn words(line: &str) -> Vec<(usize, &str)> {
    let mut words = Vec::new();
    let mut start = 0;
    for part in line.split([' ', '\t']) {
        let end = start + part.len();
        if !part.is_empty() {
            words.push((end, part));
        }
        start = end + 1;
        // Enough for any owner and group names in front of the date.
        if words.len() == 24 {
            break;
        }
    }
    words
}

/// `lrwxrwxrwx 1 user group 7 Jan 12 10:33 name -> target`
fn unix(line: &str, now: i64) -> Option<(&str, Entry)> {
    let kind = match line.bytes().next()? {
        b'-' => EntryKind::File,
        b'd' => EntryKind::Folder,
        b'l' => EntryKind::Link,
        b'b' | b'c' | b'p' | b's' | b'D' => EntryKind::Other,
        _ => return None,
    };
    let mode = mode(line.get(1..10)?)?;
    let words = words(line);
    let word = |i: usize| words.get(i).map(|(_, word)| *word);
    let end = |i: usize| words.get(i).map(|(end, _)| *end);
    // Owner and group names may hold spaces or be missing: look for a number that
    // is followed by a date.
    let (size, modified, end) = (2..words.len()).find_map(|i| {
        let size: u64 = word(i - 1)?.parse().ok()?;
        let (a, b) = (word(i)?, word(i + 1)?);
        if let Some((year, month, day)) = iso(a) {
            return Some((size, time(year, month, day, clock(b)?), end(i + 1)?));
        }
        let c = word(i + 2)?;
        let (month, day) = month(a)
            .zip(number(b, 31))
            .or_else(|| month(b).zip(number(a, 31)))?;
        let when = match clock(c) {
            Some(clock) => recent(now, month, day, clock),
            None => time(number(c, 9999).filter(|y| *y >= 1900)?, month, day, 0),
        };
        Some((size, when, end(i + 2)?))
    })?;
    let mut name = line.get(end + 1..).filter(|name| !name.is_empty())?;
    let mut row = Entry {
        size,
        modified,
        mode: Some(mode),
        owner: word(2)
            .and_then(|uid| uid.parse().ok())
            .zip(word(3).and_then(|gid| gid.parse().ok()))
            // With one name only, the second number is the size.
            .filter(|_| word(4).is_some_and(|w| w.parse::<u64>().is_ok() || w.ends_with(','))),
        ..entry("", kind)
    };
    row.usable = true;
    if kind == EntryKind::Link {
        // A second arrow leaves open where the name ends.
        let (link, target) = name.split_once(" -> ")?;
        row.usable = !target.contains(" -> ");
        row.link_folder = target.ends_with('/');
        name = link;
    }
    Some((name, row))
}

/// `01-12-26  10:33AM       <DIR>          name`
fn dos(line: &str) -> Option<(&str, Entry)> {
    let words = words(line);
    let ((_, date), (_, hour), (end, size)) = (words.first()?, words.get(1)?, words.get(2)?);
    let (year, month, day) = iso(date).or_else(|| american(date))?;
    let modified = time(year, month, day, clock(hour)?);
    let rest = line.get(end + 1..)?;
    let (name, mut row) = match size.to_ascii_uppercase().as_str() {
        "<DIR>" => (rest.trim_start(), entry("", EntryKind::Folder)),
        kind @ ("<SYMLINKD>" | "<JUNCTION>" | "<SYMLINK>") => {
            let mut link = entry("", EntryKind::Link);
            link.link_folder = kind != "<SYMLINK>";
            let rest = rest.trim_start();
            (rest.split_once(" [").map_or(rest, |(name, _)| name), link)
        }
        _ => {
            let mut file = entry("", EntryKind::File);
            file.size = size.replace(',', "").parse().ok()?;
            (rest, file)
        }
    };
    row.modified = modified;
    row.usable = true;
    (!name.is_empty()).then_some((name, row))
}

fn mode(text: &str) -> Option<u32> {
    let mut mode = 0;
    for (i, c) in text.bytes().enumerate() {
        let bit = 0o400 >> i;
        let special = 0o4000 >> (i / 3);
        mode |= match (i % 3, c) {
            (_, b'-') => 0,
            (0, b'r') | (1, b'w') | (2, b'x') => bit,
            (2, b's' | b't') => bit | special,
            (2, b'S' | b'T' | b'l' | b'L') => special,
            _ => return None,
        };
    }
    Some(mode)
}
fn number(text: &str, most: i64) -> Option<i64> {
    let digits = !text.is_empty() && text.bytes().all(|b| b.is_ascii_digit());
    text.parse()
        .ok()
        .filter(|n| digits && (1..=most).contains(n))
}
fn month(text: &str) -> Option<i64> {
    const MONTHS: [&str; 12] = [
        "jan", "feb", "mar", "apr", "may", "jun", "jul", "aug", "sep", "oct", "nov", "dec",
    ];
    let text = text.to_ascii_lowercase();
    (1..).zip(MONTHS).find(|(_, m)| *m == text).map(|(n, _)| n)
}
fn iso(text: &str) -> Option<(i64, i64, i64)> {
    let mut parts = text.split('-');
    let year = parts.next().filter(|year| year.len() == 4)?;
    let date = (
        number(year, 9999)?,
        number(parts.next()?, 12)?,
        number(parts.next()?, 31)?,
    );
    parts.next().is_none().then_some(date)
}
fn american(text: &str) -> Option<(i64, i64, i64)> {
    let mut parts = text.split(['-', '/']);
    let (month, day) = (number(parts.next()?, 12)?, number(parts.next()?, 31)?);
    let text = parts.next().filter(|_| parts.next().is_none())?;
    let year = text.parse::<u16>().ok().map(i64::from)?;
    match text.len() {
        2 if year < 70 => Some((2000 + year, month, day)),
        2 => Some((1900 + year, month, day)),
        4 => Some((year, month, day)),
        _ => None,
    }
}
/// Seconds of the day from `10:33`, `10:33:05` or `10:33PM`.
fn clock(text: &str) -> Option<i64> {
    let upper = text.to_ascii_uppercase();
    let (digits, half) = match (upper.strip_suffix("AM"), upper.strip_suffix("PM")) {
        (Some(digits), _) => (digits, Some(0)),
        (_, Some(digits)) => (digits, Some(12)),
        _ => (upper.as_str(), None),
    };
    let mut parts = digits.split(':').map(|part| part.parse::<u8>().ok());
    let (hour, minute) = (i64::from(parts.next()??), i64::from(parts.next()??));
    let second = i64::from(parts.next().unwrap_or(Some(0))?);
    let hour = match half {
        Some(half) => (1..=12).contains(&hour).then_some(hour % 12 + half)?,
        None => hour,
    };
    (hour < 24 && minute < 60 && second <= 60 && parts.next().is_none())
        .then_some(hour * 3600 + minute * 60 + second)
}
/// `YYYYMMDDHHMMSS`, always UTC, with optional fractions.
fn compact(text: &str) -> Option<i64> {
    let part = |from: usize, to: usize| {
        text.get(from..to)
            .filter(|t| t.bytes().all(|b| b.is_ascii_digit()))?
            .parse::<i64>()
            .ok()
    };
    let (hour, minute, second) = (part(8, 10)?, part(10, 12)?, part(12, 14)?);
    if hour > 23 || minute > 59 || second > 60 {
        return None;
    }
    time(
        part(0, 4)?,
        part(4, 6)?,
        part(6, 8)?,
        hour * 3600 + minute * 60 + second,
    )
}
/// Seconds since 1970, from a Gregorian date with years that start in March.
fn time(year: i64, month: i64, day: i64, seconds: i64) -> Option<i64> {
    if !(1..=12).contains(&month) || !(1..=31).contains(&day) {
        return None;
    }
    let year = year - i64::from(month < 3);
    let month = (month + 9) % 12;
    let days = 365 * year + year / 4 - year / 100 + year / 400 + (153 * month + 2) / 5 + day - 1;
    Some((days - 719_468) * DAY + seconds)
}
/// LIST leaves out the year of recent files: the last one that is not in the
/// future. The server's time zone is unknown, so the time can be off by hours.
fn recent(now: i64, month: i64, day: i64, clock: i64) -> Option<i64> {
    let guess = 1970 + now / (365 * DAY + DAY / 4);
    (guess - 1..=guess + 1)
        .rev()
        .filter_map(|year| time(year, month, day, clock))
        .find(|when| *when <= now + DAY)
}

#[cfg(test)]
mod tests {
    use super::*;
    // 2026-12-25 12:00 UTC
    const NOW: i64 = 1_798_200_000;

    fn row(line: &str) -> Entry {
        match list(line, NOW) {
            Row::Entry(_, entry) => entry,
            other => panic!("{line}: {other:?}"),
        }
    }
    #[test]
    fn unix_listings_are_read() {
        let file = row("-rw-r--r--   1 1000     100          1234 Jan 12 10:33 a  file.txt");
        assert_eq!(file.name, "a  file.txt");
        assert_eq!((file.kind, file.size), (EntryKind::File, 1234));
        assert_eq!((file.mode, file.owner), (Some(0o644), Some((1000, 100))));
        assert_eq!(file.modified, Some(1_768_214_000 - 20));
        // Not in the future, so last year.
        let last = row("-rw------- 1 u g 1 Dec 31 23:59 x").modified;
        assert_eq!(last, time(2025, 12, 31, 86_340));
        let named = row("drwxr-sr-t+ 2 domain users staff 4096 12 Jan 2024 docs");
        assert_eq!(
            (named.name.as_str(), named.kind),
            ("docs", EntryKind::Folder)
        );
        assert_eq!((named.mode, named.owner), (Some(0o3755), None));
        assert_eq!(named.modified, time(2024, 1, 12, 0));
        let iso = row("-rwsr-x--- 1 0 0 9 2026-02-03 04:05 tool");
        assert_eq!(
            (iso.mode, iso.modified),
            (Some(0o4750), time(2026, 2, 3, 14_700))
        );
        assert_eq!(row("-rw-r--r-- 1 user 77 Jan 1 2020 nogroup").owner, None);
        assert_eq!(row("-rw-r--r-- 1 501 77 Jan 1 2020 nogroup").owner, None);
        assert_eq!(
            row("crw-rw---- 1 0 5 4, 64 Jan 1 2020 tty").kind,
            EntryKind::Other
        );
        assert_eq!(row("-rw-r--r-- 1 u g 1 Jan 1 2020  lead").name, " lead");
    }
    #[test]
    fn links_come_from_the_arrow() {
        let link = row("lrwxrwxrwx 1 u g 7 Jan 12 2026 current -> /srv/v2");
        assert_eq!(
            (link.name.as_str(), link.kind),
            ("current", EntryKind::Link)
        );
        assert!(link.usable);
        assert!(!row("lrwxrwxrwx 1 u g 7 Jan 12 2026 a -> b -> c").usable);
        assert_eq!(row("-rw-r--r-- 1 u g 7 Jan 12 2026 a -> b").name, "a -> b");
    }
    #[test]
    fn dos_listings_are_read() {
        let folder = row("01-12-26  10:33PM       <DIR>          Program Files");
        assert_eq!(
            (folder.name.as_str(), folder.kind),
            ("Program Files", EntryKind::Folder)
        );
        assert_eq!(folder.modified, time(2026, 1, 12, 22 * 3600 + 33 * 60));
        let file = row("01-12-1998  12:05AM            1,234 a b.txt");
        assert_eq!((file.name.as_str(), file.size), ("a b.txt", 1234));
        assert_eq!(file.modified, time(1998, 1, 12, 300));
        let link = row("2026-01-12  10:33    <JUNCTION>     data [D:\\data]");
        assert_eq!(
            (link.name.as_str(), link.kind, link.link_folder),
            ("data", EntryKind::Link, true)
        );
    }
    #[test]
    fn other_lines_are_skipped_without_panic() {
        for line in [
            "total 12",
            "",
            "drwxr-xr-x 2 u g 1 Jan 1 2020 .",
            "drwxr-xr-x 2 u g 1 Jan 1 2020 ..",
        ] {
            assert_eq!(list(line, NOW), Row::Known, "{line}");
        }
        for line in [
            "-",
            "ls: cannot access '-a'",
            "-rw-r--r--",
            "drwxéé",
            "-rw-r--r-- 1 u g 7 Jan 12 2026",
            "-rw-r--r-- 1 u g 7 Jan 12 2026 ",
            "99-99-99 10:00 5 x",
            "01-12-26 10:33AM",
            "é",
        ] {
            assert_eq!(list(line, NOW), Row::Unknown, "{line}");
        }
    }
    #[test]
    fn facts_are_read() {
        let Row::Entry(_, file) = facts(
            "Type=file;Size=5;Modify=20260112103300.5;UNIX.mode=0100640;UNIX.uid=7;UNIX.gid=8;x; a b ",
            0,
        ) else {
            panic!()
        };
        assert_eq!((file.name.as_str(), file.size), ("a b ", 5));
        assert_eq!((file.mode, file.owner), (Some(0o640), Some((7, 8))));
        assert_eq!(file.modified, Some(1_768_213_980));
        for (kind, expected) in [
            ("OS.unix=slink:/x", EntryKind::Link),
            ("OS.unix=symlink", EntryKind::Link),
            ("OS.unix=chr-1/2", EntryKind::Other),
            ("dir", EntryKind::Folder),
        ] {
            let Row::Entry(_, row) = facts(&format!("type={kind}; n"), 0) else {
                panic!()
            };
            assert_eq!(row.kind, expected);
        }
        assert_eq!(facts("type=cdir; /x", 0), Row::Known);
        assert_eq!(facts("nonsense", 0), Row::Unknown);
        assert_eq!(facts("no facts", 0), Row::Unknown);
    }
    #[test]
    fn odd_names_are_shown_but_not_usable() {
        for name in [
            "/",
            "//",
            "a/b",
            "..",
            "a\u{7}",
            "x\u{202e}txt",
            "bad\u{fffd}",
            "",
        ] {
            let line = format!("type=file; {name}");
            let Row::Entry(raw, row) = facts(&line, 0) else {
                panic!()
            };
            assert!(!row.usable, "{name:?}");
            assert_eq!(raw, name);
            assert!(!row.name.contains(['/', '\u{7}', '\u{202e}']));
        }
        let Row::Entry(_, long) = facts(&format!("type=file; {}", "n".repeat(4097)), 0) else {
            panic!()
        };
        assert!(!long.usable && long.name.len() == SHOWN);
        assert!(!row("drwxr-xr-x 2 u g 1 Jan 1 2020 /").usable);
        assert!(!row("01-12-26  10:33AM       <DIR>          /").usable);
        let line = unread(&format!("a/b\u{202e}{}", "n".repeat(4097)));
        assert!(!line.usable && line.name.chars().count() == SHOWN);
        assert!(!line.name.contains(['/', '\u{202e}']));
        assert!(root().usable && root().name == "/");
    }
    #[test]
    fn a_link_target_decides_neither_name_nor_kind() {
        use EntryKind::{File, Link};
        for (line, name, kind, usable) in [
            ("type=OS.unix=slink:/a b;size=1; link", "link", Link, true),
            ("type=OS.unix=slink:/a;type=dir; link", "link", Link, true),
            ("type=OS.unix=slink:/a; b;size=1; link", "", Link, false),
            ("type=OS.unix=slink:/a b link", "", Link, false),
            ("type=OS.unix=slink:/a link", "link", Link, true),
            ("type=OS.unix=slink:/a; my link", "my link", Link, true),
            ("type=file;size=5; a; b", "a; b", File, true),
            ("type=file;size=5 a; b", "a; b", File, true),
        ] {
            let Row::Entry(_, row) = facts(line, 0) else {
                panic!()
            };
            assert_eq!((row.kind, row.usable), (kind, usable), "{line}");
            assert!(!usable || row.name == name, "{line}");
        }
    }
}
