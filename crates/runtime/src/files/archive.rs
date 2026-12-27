//! A streaming tar writer: ustar headers, with pax records for what does not fit
//! them. The size of the archive need not be known, only that of each file when
//! it starts. Names come from a server, so an entry that could be unpacked
//! outside its folder is left out, and links are written after everything else.

use super::tree::{disguising, dot_part, truncated};
use std::cmp::Reverse;
use std::collections::{BTreeSet, HashSet};
use std::io;
use std::pin::Pin;
use std::task::{Context, Poll, ready};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};

/// The list of what was left out or is not as it was, present only then. Nothing
/// but links follows it.
pub(crate) const ERRORS_NAME: &str = "rs-termix-errors.txt";
const BLOCK: usize = 512;
/// Largest number that eleven octal digits hold.
const OCTAL: u64 = 0o777_7777_7777;
/// Longest list of problems that is kept.
const REPORT: usize = 1024 * 1024;
/// Most links held back until the end, and most bytes of their paths and targets.
const LINKS: usize = 50_000;
const LINK_BYTES: usize = 16 * 1024 * 1024;
static ZEROS: [u8; 32 * 1024] = [0; 32 * 1024];

const UNSAFE: &str = "skipped: the name cannot be stored safely";
const TAKEN: &str = "skipped: the link's name is used by another entry";
const TOO_MANY_LINKS: &str = "skipped: too many links for one archive";
const UNREADABLE: &str = "could not be read";
const INCOMPLETE: &str = "could not be read completely; the rest is zeros";
const SHRANK: &str = "became shorter while it was read; the rest is zeros";
const GREW: &str = "became longer while it was read; the end is missing";

/// What the archive keeps about an item besides its name.
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct Meta {
    pub(crate) mode: Option<u32>,
    /// Seconds since 1970.
    pub(crate) modified: Option<i64>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Kind {
    File,
    Folder,
    Link,
}

/// A link that waits for the end of the archive.
struct Link {
    path: String,
    target: String,
    meta: Meta,
}

/// Writes entries one after the other. A failed or abandoned write leaves the
/// archive unfinished, and every later call fails.
///
/// Links are held back and written by [`TarWriter::finish`], deepest first.
/// Whatever names a target file system treats as equal, nothing is then unpacked
/// through a link of this archive.
pub(crate) struct TarWriter<W> {
    sink: W,
    /// Set while a part of an entry, or a file, is not finished.
    broken: bool,
    /// Lower-cased paths of files and folders. A claim is never given back.
    stored: BTreeSet<String>,
    links: Vec<Link>,
    /// Exact paths of `links`.
    linked: HashSet<String>,
    link_bytes: usize,
    report: String,
    unlisted: u64,
}

impl<W: AsyncWrite + Unpin> TarWriter<W> {
    pub(crate) fn new(sink: W) -> Self {
        Self {
            sink,
            broken: false,
            stored: BTreeSet::new(),
            links: Vec::new(),
            linked: HashSet::new(),
            link_bytes: 0,
            report: String::new(),
            unlisted: 0,
        }
    }

    /// List a problem with an item in [`ERRORS_NAME`]. `reason` is our own text.
    pub(crate) fn note(&mut self, path: &str, reason: &'static str) {
        // One item takes one line, in its own order, whatever its name holds.
        let path: String = path
            .chars()
            .take(4096)
            .map(|c| if disguising(c) { '\u{fffd}' } else { c })
            .collect();
        let line = format!("{path}: {reason}\n");
        if self.unlisted == 0 && self.report.len() + line.len() <= REPORT {
            self.report.push_str(&line);
        } else {
            self.unlisted += 1;
        }
    }

    fn ready(&self) -> io::Result<()> {
        if self.broken {
            Err(io::Error::other("the archive is incomplete"))
        } else {
            Ok(())
        }
    }

    /// Claim the path for a file or folder, or note why it gets none.
    fn claim(&mut self, path: &str) -> bool {
        if !safe(path) {
            self.note(path, UNSAFE);
            return false;
        }
        self.stored.insert(path.to_lowercase());
        true
    }

    /// Whether a file or folder is at or below this lower-cased path. A link
    /// there could take its place where case does not count.
    fn holds(&self, key: &str) -> bool {
        let below = format!("{key}/");
        self.stored.contains(key)
            || self
                .stored
                .range(below.clone()..)
                .next()
                .is_some_and(|path| path.starts_with(&below))
    }

    async fn put(&mut self, bytes: &[u8]) -> io::Result<()> {
        self.ready()?;
        self.broken = true;
        self.sink.write_all(bytes).await?;
        self.broken = false;
        Ok(())
    }

    pub(crate) async fn folder(&mut self, path: &str, meta: Meta) -> io::Result<()> {
        self.ready()?;
        if !self.claim(path) {
            return Ok(());
        }
        self.put(&header(Kind::Folder, path, meta, 0, "")).await
    }

    /// Store a link as a link. Its target is kept as the server gave it. It is
    /// written by [`TarWriter::finish`], which leaves it out if a file or folder
    /// has its name.
    pub(crate) async fn link(&mut self, path: &str, target: &str, meta: Meta) -> io::Result<()> {
        self.ready()?;
        let bytes = self.link_bytes.saturating_add(path.len() + target.len());
        if target.is_empty() || target.contains('\0') {
            self.note(path, "skipped: the link has no usable target");
        } else if !safe(path) {
            self.note(path, UNSAFE);
        } else if self.links.len() >= LINKS || bytes > LINK_BYTES {
            self.note(path, TOO_MANY_LINKS);
        } else if !self.linked.insert(path.into()) {
            self.note(path, TAKEN);
        } else {
            self.link_bytes = bytes;
            self.links.push(Link {
                path: path.into(),
                target: target.into(),
                meta,
            });
        }
        Ok(())
    }

    /// Start a file of `size` bytes, as known before it is read. Write its
    /// content into the result, then call [`FileEntry::end`]. None: the name is
    /// refused and noted, so there is nothing to read.
    pub(crate) fn file(
        &mut self,
        path: &str,
        meta: Meta,
        size: u64,
    ) -> io::Result<Option<FileEntry<'_, W>>> {
        self.ready()?;
        if !self.claim(path) {
            return Ok(None);
        }
        // Until `end`, so that a dropped entry cannot go unnoticed.
        self.broken = true;
        Ok(Some(FileEntry {
            head: header(Kind::File, path, meta, size, ""),
            sent: 0,
            started: false,
            path: path.into(),
            size,
            remaining: size,
            grew: false,
            tar: self,
        }))
    }

    #[allow(dead_code)] // The pulled form. Downloads push into the entry.
    /// [`TarWriter::file`] for content that is pulled from a reader. Only a
    /// failure of the archive itself is an error.
    pub(crate) async fn file_from(
        &mut self,
        path: &str,
        meta: Meta,
        size: u64,
        source: &mut (dyn AsyncRead + Send + Unpin),
    ) -> io::Result<()> {
        let Some(mut entry) = self.file(path, meta, size)? else {
            return Ok(());
        };
        let mut buffer = vec![0; 32 * 1024];
        let mut failed = false;
        // One byte more than planned shows that the file grew.
        let mut source = source.take(size.saturating_add(1));
        loop {
            match source.read(&mut buffer).await {
                Ok(0) => break,
                Ok(read) => {
                    entry
                        .write_all(buffer.get(..read).unwrap_or_default())
                        .await?
                }
                Err(_) => {
                    failed = true;
                    break;
                }
            }
        }
        entry.end(failed).await
    }

    /// Write the list of problems, the links and the end of the archive.
    pub(crate) async fn finish(mut self) -> io::Result<W> {
        self.ready()?;
        let mut links = std::mem::take(&mut self.links);
        links.retain(|link| {
            let taken = self.holds(&link.path.to_lowercase());
            if taken {
                self.note(&link.path, TAKEN);
            }
            !taken
        });
        // Only a shallower link can be on the way to a deeper one. `\` counts,
        // as it separates on Windows.
        links.sort_by_cached_key(|link| Reverse(link.path.matches(['/', '\\']).count()));
        if !self.report.is_empty() || self.unlisted > 0 {
            if self.unlisted > 0 {
                let more = format!("{} more items are not listed here.\n", self.unlisted);
                self.report.push_str(&more);
            }
            let mut name = ERRORS_NAME.to_owned();
            let mut number = 1;
            while self.stored.contains(&name)
                || self.linked.iter().any(|path| path.to_lowercase() == name)
            {
                number += 1;
                name = format!("rs-termix-errors ({number}).txt");
            }
            let report = std::mem::take(&mut self.report).into_bytes();
            let size = report.len() as u64;
            self.put(&header(Kind::File, &name, Meta::default(), size, ""))
                .await?;
            self.put(&report).await?;
            self.put(zeros(padding(size))).await?;
        }
        for link in links {
            let head = header(Kind::Link, &link.path, link.meta, 0, &link.target);
            self.put(&head).await?;
        }
        self.put(zeros(2 * BLOCK as u64)).await?;
        self.sink.flush().await?;
        Ok(self.sink)
    }
}

/// The content of one file. Its header goes out with the first byte, so a file
/// that could not be opened at all leaves no entry. Without [`FileEntry::end`]
/// the archive stays unfinished.
pub(crate) struct FileEntry<'a, W> {
    tar: &'a mut TarWriter<W>,
    head: Vec<u8>,
    sent: usize,
    /// Set once the sink was asked to take a byte of this entry.
    started: bool,
    path: String,
    size: u64,
    remaining: u64,
    grew: bool,
}

impl<W: AsyncWrite + Unpin> FileEntry<'_, W> {
    fn poll_head(&mut self, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        while let Some(rest) = self.head.get(self.sent..).filter(|rest| !rest.is_empty()) {
            self.started = true;
            let written = ready!(Pin::new(&mut self.tar.sink).poll_write(cx, rest))?;
            if written == 0 {
                return Poll::Ready(Err(io::ErrorKind::WriteZero.into()));
            }
            self.sent += written;
        }
        Poll::Ready(Ok(()))
    }

    /// Pad what is missing and note what differs. `failed`: the source reported
    /// an error. An error here means that the archive itself cannot go on.
    pub(crate) async fn end(mut self, failed: bool) -> io::Result<()> {
        if failed && !self.started {
            // Nothing was written, so the file is left out.
            self.tar.broken = false;
            self.tar.note(&self.path, UNREADABLE);
            return Ok(());
        }
        std::future::poll_fn(|cx| self.poll_head(cx)).await?;
        // A sink that already failed fails again here or below.
        let mut missing = self.remaining;
        while missing > 0 {
            let chunk = zeros(missing);
            self.tar.sink.write_all(chunk).await?;
            missing -= chunk.len() as u64;
        }
        self.tar.sink.write_all(zeros(padding(self.size))).await?;
        self.tar.broken = false;
        if failed {
            self.tar.note(&self.path, INCOMPLETE);
        } else if self.remaining > 0 {
            self.tar.note(&self.path, SHRANK);
        } else if self.grew {
            self.tar.note(&self.path, GREW);
        }
        Ok(())
    }
}

impl<W: AsyncWrite + Unpin> AsyncWrite for FileEntry<'_, W> {
    /// Bytes beyond the planned size are accepted and dropped.
    fn poll_write(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        data: &[u8],
    ) -> Poll<io::Result<usize>> {
        if data.is_empty() {
            return Poll::Ready(Ok(0));
        }
        ready!(self.poll_head(cx))?;
        let room = usize::try_from(self.remaining)
            .unwrap_or(usize::MAX)
            .min(data.len());
        if room == 0 {
            self.grew = true;
            return Poll::Ready(Ok(data.len()));
        }
        let part = data.get(..room).unwrap_or_default();
        let written = ready!(Pin::new(&mut self.tar.sink).poll_write(cx, part))?;
        self.remaining -= written as u64;
        Poll::Ready(Ok(written))
    }

    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.tar.sink).poll_flush(cx)
    }

    /// Closes nothing: the archive goes on. Use [`FileEntry::end`].
    fn poll_shutdown(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        self.poll_flush(cx)
    }
}

/// Relative and without `.` or `..` parts, so that it stays in its folder, also
/// where `\` separates and `C:` names a drive. A name such as `a\b` is kept.
fn safe(path: &str) -> bool {
    // Any character before the colon, as Windows path rules read it.
    let drive = |part: &str| part.chars().nth(1) == Some(':');
    !path.contains('\0')
        && path
            .split('/')
            .all(|part| !part.is_empty() && !part.starts_with('\\'))
        && !dot_part(path)
        && !path.split(['/', '\\']).any(drive)
}

fn padding(size: u64) -> u64 {
    (BLOCK as u64 - size % BLOCK as u64) % BLOCK as u64
}

/// At most `length` zero bytes.
fn zeros(length: u64) -> &'static [u8] {
    let length = usize::try_from(length).unwrap_or(usize::MAX);
    ZEROS.get(..length).unwrap_or(&ZEROS)
}

/// One pax record. Its length counts its own digits.
fn record(key: &str, value: &str) -> String {
    let rest = key.len() + value.len() + 3;
    let mut length = rest + 1;
    while length != rest + length.to_string().len() {
        length = rest + length.to_string().len();
    }
    format!("{length} {key}={value}\n")
}

fn put_bytes(block: &mut [u8; BLOCK], at: usize, width: usize, value: &[u8]) {
    for (to, from) in block.iter_mut().skip(at).take(width).zip(value) {
        *to = *from;
    }
}

/// Zero-filled octal with a closing NUL.
fn put_octal(block: &mut [u8; BLOCK], at: usize, width: usize, value: u64) {
    let digits = format!("{value:0w$o}", w = width - 1);
    put_bytes(block, at, width - 1, digits.as_bytes());
}

fn ustar(flag: u8, name: &str, mode: u32, size: u64, modified: u64, link: &str) -> [u8; BLOCK] {
    let mut block = [0; BLOCK];
    let fits = |text: &str| truncated(text, 100).len();
    put_bytes(&mut block, 0, fits(name), name.as_bytes());
    put_octal(&mut block, 100, 8, u64::from(mode));
    put_octal(&mut block, 108, 8, 0);
    put_octal(&mut block, 116, 8, 0);
    put_octal(&mut block, 124, 12, size);
    put_octal(&mut block, 136, 12, modified);
    put_bytes(&mut block, 156, 1, &[flag]);
    put_bytes(&mut block, 157, fits(link), link.as_bytes());
    put_bytes(&mut block, 257, 8, b"ustar\x0000");
    // The checksum counts its own field as spaces.
    put_bytes(&mut block, 148, 8, b"        ");
    let sum: u64 = block.iter().map(|byte| u64::from(*byte)).sum();
    put_octal(&mut block, 148, 7, sum);
    block
}

/// Every block that goes before the content of an entry.
fn header(kind: Kind, path: &str, meta: Meta, size: u64, target: &str) -> Vec<u8> {
    let (flag, default) = match kind {
        Kind::File => (b'0', 0o644),
        Kind::Folder => (b'5', 0o755),
        Kind::Link => (b'2', 0o777),
    };
    // No setuid, setgid or sticky bit: the owner is not kept, so they would act
    // for whoever unpacks, root included.
    let mode = meta.mode.unwrap_or(default) & 0o777;
    let name = match kind {
        Kind::Folder => format!("{path}/"),
        _ => path.to_owned(),
    };
    let mut records = String::new();
    // A pax record is UTF-8 by definition, a ustar field has no character set.
    let pax = |text: &str| text.len() > 100 || !text.is_ascii();
    if pax(&name) {
        records.push_str(&record("path", &name));
    }
    if pax(target) {
        records.push_str(&record("linkpath", target));
    }
    if size > OCTAL {
        records.push_str(&record("size", &size.to_string()));
    }
    let modified = meta.modified.unwrap_or(0);
    let fitting = u64::try_from(modified).ok().filter(|time| *time <= OCTAL);
    if fitting.is_none() {
        records.push_str(&record("mtime", &modified.to_string()));
    }
    let modified = fitting.unwrap_or(0);
    let mut out = Vec::new();
    if !records.is_empty() {
        let length = records.len() as u64;
        out.extend(ustar(b'x', "PaxHeader", 0o644, length, modified, ""));
        out.extend(records.as_bytes());
        out.extend(zeros(padding(length)));
    }
    let size = if size > OCTAL { 0 } else { size };
    out.extend(ustar(flag, &name, mode, size, modified, target));
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::Path;
    use std::process::Command;
    use std::sync::{Arc, Mutex};

    fn meta(mode: u32, modified: i64) -> Meta {
        Meta {
            mode: Some(mode),
            modified: Some(modified),
        }
    }

    fn run(program: &str, args: &[&str], folder: &Path) -> String {
        let out = Command::new(program)
            .args(args)
            .current_dir(folder)
            .output()
            .unwrap();
        assert!(
            out.status.success() && out.stderr.is_empty(),
            "{program} {args:?}: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        String::from_utf8(out.stdout).unwrap()
    }

    /// Lists `a.tar` with Python: type, mode, mtime, size, name, link target.
    const LIST: &str = "import tarfile\nwith tarfile.open('a.tar', encoding='utf-8') as t:\n for m in t:\n  print(m.type.decode(), oct(m.mode), int(m.mtime), m.size, m.name, m.linkname, sep='|')\n";

    fn python(folder: &Path, script: &str) -> String {
        run("python3", &["-I", "-c", script], folder)
    }

    struct Failing(Vec<u8>);
    impl AsyncRead for Failing {
        fn poll_read(
            mut self: Pin<&mut Self>,
            _: &mut Context<'_>,
            buffer: &mut tokio::io::ReadBuf<'_>,
        ) -> Poll<io::Result<()>> {
            if self.0.is_empty() {
                return Poll::Ready(Err(io::Error::other("synthetic")));
            }
            buffer.put_slice(&std::mem::take(&mut self.0));
            Poll::Ready(Ok(()))
        }
    }

    #[tokio::test]
    async fn system_tar_and_python_read_it_back() {
        let long = format!("top/{}", "n".repeat(150));
        let longer = format!(
            "top/{}/{}/é-{}",
            "d".repeat(120),
            "e".repeat(120),
            "f".repeat(60)
        );
        let target = format!("/synthetic/{}", "t".repeat(140));
        let mut tar = TarWriter::new(Vec::new());
        tar.folder("top", meta(0o750, 1_700_000_000)).await.unwrap();
        for (path, content) in [(&long, "long"), (&longer, "longer")] {
            let size = content.len() as u64;
            tar.file_from(
                path,
                meta(0o600, 1_700_000_001),
                size,
                &mut content.as_bytes(),
            )
            .await
            .unwrap();
        }
        tar.folder(&format!("top/{}", "d".repeat(120)), Meta::default())
            .await
            .unwrap();
        tar.link("top/short", "../elsewhere", meta(0o777, 5))
            .await
            .unwrap();
        tar.link("top/far", &target, Meta::default()).await.unwrap();
        tar.file_from("top/empty", meta(0o755, -10), 0, &mut &b""[..])
            .await
            .unwrap();
        // The pushed form, as a remote read uses it, over two writes.
        let mut entry = tar
            .file("top/pushed", meta(0o4755, 1 << 34), 600)
            .unwrap()
            .unwrap();
        entry.write_all(&[b'a'; 500]).await.unwrap();
        entry.write_all(&[b'b'; 100]).await.unwrap();
        entry.end(false).await.unwrap();
        tar.file_from("top/shrunk", Meta::default(), 1000, &mut &b"only this"[..])
            .await
            .unwrap();
        tar.file_from("top/grown", Meta::default(), 3, &mut &b"abcdef"[..])
            .await
            .unwrap();
        tar.file_from("top/denied", Meta::default(), 10, &mut Failing(Vec::new()))
            .await
            .unwrap();
        tar.file_from(
            "top/cut",
            Meta::default(),
            10,
            &mut Failing(b"abc".to_vec()),
        )
        .await
        .unwrap();
        tar.note("top/pipe\nline", "skipped: not a file, folder or link");
        tar.file_from("after", Meta::default(), 2, &mut &b"ok"[..])
            .await
            .unwrap();
        let bytes = tar.finish().await.unwrap();
        assert_eq!(bytes.len() % BLOCK, 0);

        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("a.tar"), &bytes).unwrap();
        let listed = python(dir.path(), LIST);
        let rows: Vec<Vec<&str>> = listed.lines().map(|l| l.split('|').collect()).collect();
        let names: Vec<_> = rows.iter().map(|r| r[4]).collect();
        let deep = format!("top/{}", "d".repeat(120));
        assert_eq!(
            names,
            [
                "top",
                &long,
                &longer,
                &deep,
                "top/empty",
                "top/pushed",
                "top/shrunk",
                "top/grown",
                "top/cut",
                "after",
                ERRORS_NAME,
                "top/short",
                "top/far"
            ]
        );
        assert_eq!(rows[0][..3], ["5", "0o750", "1700000000"]);
        assert_eq!(rows[1][..4], ["0", "0o600", "1700000001", "4"]);
        assert_eq!(rows[4][..4], ["0", "0o755", "-10", "0"]);
        assert_eq!(
            rows[5][..4],
            ["0", "0o755", &(1u64 << 34).to_string(), "600"]
        );
        assert_eq!(
            rows[11],
            ["2", "0o777", "5", "0", "top/short", "../elsewhere"]
        );
        assert_eq!(rows[12][5], target);

        let out = dir.path().join("out");
        std::fs::create_dir(&out).unwrap();
        // GNU tar warns about the far-future and negative times, rightly.
        run("tar", &["--warning=no-timestamp", "-xf", "../a.tar"], &out);
        let read = |path: &str| std::fs::read(out.join(path)).unwrap();
        assert_eq!(read(&long), b"long");
        assert_eq!(read(&longer), b"longer");
        assert_eq!(
            read("top/pushed"),
            [[b'a'; 500].as_slice(), &[b'b'; 100]].concat()
        );
        assert_eq!(
            read("top/shrunk"),
            [b"only this".as_slice(), &[0; 991]].concat()
        );
        assert_eq!(read("top/grown"), b"abc");
        assert_eq!(read("top/cut"), b"abc\0\0\0\0\0\0\0");
        assert_eq!(read("after"), b"ok");
        assert!(!out.join("top/denied").exists());
        assert_eq!(
            std::fs::read_link(out.join("top/short")).unwrap(),
            Path::new("../elsewhere")
        );
        assert_eq!(
            std::fs::read_link(out.join("top/far")).unwrap(),
            Path::new(&target)
        );
        assert_eq!(
            String::from_utf8(read(ERRORS_NAME)).unwrap(),
            format!(
                "top/shrunk: {SHRANK}\ntop/grown: {GREW}\ntop/denied: {UNREADABLE}\n\
                 top/cut: {INCOMPLETE}\ntop/pipe\u{fffd}line: skipped: not a file, folder or link\n"
            )
        );
    }

    #[tokio::test]
    async fn a_clean_archive_has_no_errors_entry() {
        let mut tar = TarWriter::new(Vec::new());
        tar.folder("a", Meta::default()).await.unwrap();
        let bytes = tar.finish().await.unwrap();
        assert_eq!(bytes.len(), 3 * BLOCK);
        assert!(!bytes.windows(9).any(|w| w == b"rs-termix"));
    }

    /// The stored names, decoded as `encoding` where no pax record declares one.
    fn names(bytes: &[u8], encoding: &str) -> Vec<String> {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("a.tar"), bytes).unwrap();
        let script = format!(
            "import tarfile,sys\nsys.stdout.reconfigure(encoding='utf-8')\nfor m in tarfile.open('a.tar', encoding='{encoding}'): print(m.name.replace(chr(10), '<LF>'))"
        );
        python(dir.path(), &script)
            .lines()
            .map(str::to_owned)
            .collect()
    }

    async fn add(tar: &mut TarWriter<Vec<u8>>, path: &str) {
        tar.file_from(path, Meta::default(), 2, &mut &b"ok"[..])
            .await
            .unwrap();
    }

    async fn link(tar: &mut TarWriter<Vec<u8>>, path: &str) {
        tar.link(path, "/synthetic/outside", Meta::default())
            .await
            .unwrap();
    }

    #[tokio::test]
    async fn entries_that_could_escape_are_left_out() {
        let mut tar = TarWriter::new(Vec::new());
        for path in [
            "",
            "/abs",
            "..",
            "a/../../b",
            "a//b",
            "./a",
            "a\0b",
            // Paths under Windows rules.
            "top/..\\..\\..\\evil",
            "a\\.\\b",
            "..\\evil",
            "C:\\evil",
            "c:evil",
            "1:2",
            "top/C:/evil",
            "top\\C:\\evil",
            "\\evil",
            "top/\\evil",
            "\\\\srv\\share\\evil",
        ] {
            tar.folder(path, Meta::default()).await.unwrap();
            assert!(tar.file(path, Meta::default(), 1).unwrap().is_none());
            link(&mut tar, path).await;
        }
        for path in ["a\\b", "ab:c", "..."] {
            add(&mut tar, path).await;
        }
        tar.link("empty", "", Meta::default()).await.unwrap();
        let bytes = tar.finish().await.unwrap();
        assert_eq!(names(&bytes, "utf-8"), ["a\\b", "ab:c", "...", ERRORS_NAME]);
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("a.tar"), bytes).unwrap();
        // Python's Windows path rules, as its extractall() applies them there.
        let outside = python(
            dir.path(),
            "import tarfile,ntpath\nfor m in tarfile.open('a.tar'):\n p=ntpath.normpath(ntpath.join('C:\\\\u\\\\out',m.name))\n if not p.startswith('C:\\\\u\\\\out\\\\'): print(m.name)",
        );
        assert_eq!(outside, "");
    }

    #[tokio::test]
    async fn a_link_never_takes_the_place_of_a_file_or_folder() {
        let mut tar = TarWriter::new(Vec::new());
        // Before or after the link, exact or in another case: the data stays.
        link(&mut tar, "way").await;
        add(&mut tar, "way/file").await;
        link(&mut tar, "Docs").await;
        tar.folder("docs", Meta::default()).await.unwrap();
        add(&mut tar, "docs/a").await;
        add(&mut tar, "Deep/er/a").await;
        link(&mut tar, "deep").await;
        add(&mut tar, "name").await;
        link(&mut tar, "name").await;
        // Neighbours in the order of names are not below it.
        add(&mut tar, "doc.txt").await;
        link(&mut tar, "doc").await;
        link(&mut tar, "twice").await;
        link(&mut tar, "twice").await;
        assert_eq!(
            names(&tar.finish().await.unwrap(), "utf-8"),
            [
                "way/file",
                "docs",
                "docs/a",
                "Deep/er/a",
                "name",
                "doc.txt",
                ERRORS_NAME,
                "doc",
                "twice"
            ]
        );
    }

    /// Names that some file systems take for one another, though they differ here.
    #[tokio::test]
    async fn nothing_is_unpacked_through_a_link_under_an_equivalent_name() {
        for (first, inside) in [
            ("caf\u{e9}", "cafe\u{301}/x"),
            ("way.", "way/x"),
            ("\u{17f}", "s/x"),
            ("Way", "way\\x"),
        ] {
            let mut tar = TarWriter::new(Vec::new());
            link(&mut tar, first).await;
            add(&mut tar, inside).await;
            assert_eq!(
                names(&tar.finish().await.unwrap(), "utf-8"),
                [inside, first]
            );
            // A link inside a link is made before the outer one.
            let mut tar = TarWriter::new(Vec::new());
            link(&mut tar, first).await;
            link(&mut tar, inside).await;
            assert_eq!(
                names(&tar.finish().await.unwrap(), "utf-8"),
                [inside, first]
            );
        }
    }

    #[tokio::test]
    async fn an_unreadable_twin_keeps_the_path_taken() {
        let mut tar = TarWriter::new(Vec::new());
        tar.folder("dir", Meta::default()).await.unwrap();
        let twin = tar.file("DIR", Meta::default(), 4).unwrap().unwrap();
        twin.end(true).await.unwrap();
        link(&mut tar, "dir").await;
        assert_eq!(
            names(&tar.finish().await.unwrap(), "utf-8"),
            ["dir", ERRORS_NAME]
        );

        // The list does not replace the user's own file of that name.
        let mut tar = TarWriter::new(Vec::new());
        add(&mut tar, ERRORS_NAME).await;
        let twin = tar
            .file("RS-TERMIX-ERRORS.TXT", Meta::default(), 4)
            .unwrap()
            .unwrap();
        twin.end(true).await.unwrap();
        assert_eq!(
            names(&tar.finish().await.unwrap(), "utf-8"),
            [ERRORS_NAME, "rs-termix-errors (2).txt"]
        );

        // Nor a user's link.
        let mut tar = TarWriter::new(Vec::new());
        link(&mut tar, ERRORS_NAME).await;
        tar.note("x", "skipped");
        assert_eq!(
            names(&tar.finish().await.unwrap(), "utf-8"),
            ["rs-termix-errors (2).txt", ERRORS_NAME]
        );
    }

    #[tokio::test]
    async fn links_that_are_held_are_bounded() {
        let mut tar = TarWriter::new(Vec::new());
        for number in 0..=LINKS {
            tar.link(&number.to_string(), "t", Meta::default())
                .await
                .unwrap();
        }
        assert_eq!(tar.links.len(), LINKS);
        assert_eq!(tar.report, format!("{LINKS}: {TOO_MANY_LINKS}\n"));

        let mut tar = TarWriter::new(Vec::new());
        let target = "t".repeat(LINK_BYTES);
        tar.link("a", &target, Meta::default()).await.unwrap();
        assert!(tar.links.is_empty());
        assert_eq!(tar.report, format!("a: {TOO_MANY_LINKS}\n"));
    }

    #[tokio::test]
    async fn special_mode_bits_are_not_stored() {
        let mut tar = TarWriter::new(Vec::new());
        tar.folder("shared", meta(0o3775, 0)).await.unwrap();
        tar.file_from("tool", meta(0o106_755, 0), 2, &mut &b"ok"[..])
            .await
            .unwrap();
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("a.tar"), tar.finish().await.unwrap()).unwrap();
        let modes: Vec<_> = python(dir.path(), LIST)
            .lines()
            .map(|l| l.split('|').nth(1).unwrap().to_owned())
            .collect();
        assert_eq!(modes, ["0o775", "0o755"]);
    }

    #[tokio::test]
    async fn non_ascii_names_declare_utf8() {
        let mut tar = TarWriter::new(Vec::new());
        add(&mut tar, "café.txt").await;
        tar.link("way", "zürich", Meta::default()).await.unwrap();
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("a.tar"), tar.finish().await.unwrap()).unwrap();
        let listed = python(
            dir.path(),
            "import tarfile,sys\nsys.stdout.reconfigure(encoding='utf-8')\nfor m in tarfile.open('a.tar', encoding='cp850'): print(m.name, m.linkname, sep='|')",
        );
        assert_eq!(listed, "café.txt|\nway|zürich\n");
    }

    #[tokio::test]
    async fn the_list_holds_no_bidi_controls() {
        let mut tar = TarWriter::new(Vec::new());
        tar.note("gpj\u{202e}exe\u{2028}a\u{2066}b", "skipped");
        assert_eq!(tar.report, "gpj\u{fffd}exe\u{fffd}a\u{fffd}b: skipped\n");
    }

    #[tokio::test]
    async fn an_entry_that_is_not_ended_is_not_silent() {
        let mut tar = TarWriter::new(Vec::new());
        drop(tar.file("lost", Meta::default(), 4).unwrap().unwrap());
        assert!(tar.folder("next", Meta::default()).await.is_err());
        assert!(tar.finish().await.is_err());
    }

    /// Lengths around the ustar field, and names with a line break.
    #[tokio::test]
    async fn boundary_names_are_read_back() {
        let mut wanted = Vec::new();
        let mut tar = TarWriter::new(Vec::new());
        for n in [98, 99, 100, 101, 102, 155, 255, 256, 257, 4000] {
            let path = "p".repeat(n);
            tar.folder(&path, Meta::default()).await.unwrap();
            wanted.push(path);
            for path in ["q".repeat(n), format!("{}é", "r".repeat(n - 1))] {
                add(&mut tar, &path).await;
                wanted.push(path);
            }
        }
        let path = format!("a\n12 path=x\n{}", "z".repeat(120));
        add(&mut tar, &path).await;
        wanted.push(path.replace('\n', "<LF>"));
        add(&mut tar, "b\nc").await;
        wanted.push("b<LF>c".into());
        let bytes = tar.finish().await.unwrap();
        assert_eq!(names(&bytes, "utf-8"), wanted);
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("a.tar"), &bytes).unwrap();
        let listed = run("tar", &["-tf", "a.tar"], dir.path());
        assert_eq!(listed.lines().count(), wanted.len());
    }

    /// A sink that takes a few bytes at a time, as a socket may.
    #[derive(Clone, Default)]
    struct Short(Arc<Mutex<Vec<u8>>>);
    impl AsyncWrite for Short {
        fn poll_write(
            self: Pin<&mut Self>,
            _: &mut Context<'_>,
            data: &[u8],
        ) -> Poll<io::Result<usize>> {
            let taken = data.len().min(7);
            self.0.lock().unwrap().extend(&data[..taken]);
            Poll::Ready(Ok(taken))
        }
        fn poll_flush(self: Pin<&mut Self>, _: &mut Context<'_>) -> Poll<io::Result<()>> {
            Poll::Ready(Ok(()))
        }
        fn poll_shutdown(self: Pin<&mut Self>, _: &mut Context<'_>) -> Poll<io::Result<()>> {
            Poll::Ready(Ok(()))
        }
    }

    #[tokio::test]
    async fn size_boundaries_and_short_writes() {
        for (size, blocks) in [((1u64 << 33) - 1, 1), (1 << 33, 3), (u64::MAX, 3)] {
            let out = Short::default();
            let mut tar = TarWriter::new(out.clone());
            let mut entry = tar.file("f", Meta::default(), size).unwrap().unwrap();
            entry.write_all(b"x").await.unwrap();
            drop(entry);
            let bytes = out.0.lock().unwrap().clone();
            assert_eq!(bytes.len(), blocks * BLOCK + 1);
            assert_eq!(
                String::from_utf8_lossy(&bytes).contains(&format!(" size={size}\n")),
                blocks == 3
            );
        }
        let out = Short::default();
        let mut tar = TarWriter::new(out.clone());
        tar.file_from("f", Meta::default(), 600, &mut &[b'x'; 600][..])
            .await
            .unwrap();
        tar.finish().await.unwrap();
        assert_eq!(names(&out.0.lock().unwrap(), "utf-8"), ["f"]);
    }

    #[tokio::test]
    async fn a_nine_gib_size_is_read_without_writing_nine_gib() {
        use std::io::{Seek, SeekFrom, Write};
        const SIZE: u64 = 9 * 1024 * 1024 * 1024;
        let dir = tempfile::tempdir().unwrap();
        let mut file = std::fs::File::create(dir.path().join("a.tar")).unwrap();
        let head = header(Kind::File, "big", meta(0o644, 7), SIZE, "");
        file.write_all(&head).unwrap();
        // A hole stands for the content; the next entry follows it.
        file.seek(SeekFrom::Current(i64::try_from(SIZE).unwrap()))
            .unwrap();
        let mut tar = TarWriter::new(Vec::new());
        tar.file_from("next", Meta::default(), 2, &mut &b"ok"[..])
            .await
            .unwrap();
        file.write_all(&tar.finish().await.unwrap()).unwrap();
        drop(file);

        let listed = python(dir.path(), LIST);
        assert!(
            listed.starts_with(&format!("0|0o644|7|{SIZE}|big|\n")),
            "{listed}"
        );
        assert!(listed.contains("|2|next|"), "{listed}");
        let listed = run("tar", &["-tvf", "a.tar", "--seek"], dir.path());
        assert!(listed.contains(&SIZE.to_string()), "{listed}");
        assert!(listed.contains("next"), "{listed}");
    }

    #[tokio::test]
    async fn a_broken_or_abandoned_archive_stays_broken() {
        // The other end goes away, as a closed browser download does.
        let (near, far) = tokio::io::duplex(64);
        drop(far);
        let mut tar = TarWriter::new(near);
        let mut entry = tar.file("a", Meta::default(), 4).unwrap().unwrap();
        assert!(entry.write_all(b"data").await.is_err());
        assert!(entry.end(true).await.is_err());
        assert!(tar.folder("b", Meta::default()).await.is_err());
        assert!(tar.finish().await.is_err());

        let mut tar = TarWriter::new(Vec::new());
        let mut entry = tar.file("a", Meta::default(), 4).unwrap().unwrap();
        entry.write_all(b"da").await.unwrap();
        drop(entry);
        assert!(tar.finish().await.is_err());
    }

    #[test]
    fn pax_lengths_count_themselves() {
        for length in [1, 4, 5, 6, 90, 91, 92, 93, 990, 991, 992] {
            let text = record("path", &"a".repeat(length));
            let stated: usize = text.split(' ').next().unwrap().parse().unwrap();
            assert_eq!(stated, text.len());
        }
    }
}
