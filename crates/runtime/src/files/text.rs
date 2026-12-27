//! Open and save for the editor. The content of a file never appears in an
//! error or in `Debug` output, and a draft is never kept here.

use super::{
    Active, Bounded, EntryKind, FileFailure, Manager, Meter, Publish, Result, remote::Remote,
};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::sync::Arc;

/// The largest file of the web editor.
pub(crate) const WEB_LIMIT: usize = 1024 * 1024;
/// The largest file of the desktop editor, whose text field lays out all of it.
#[cfg_attr(not(feature = "desktop"), allow(dead_code))] // The window's editor.
pub(crate) const DESKTOP_LIMIT: usize = 256 * 1024;
const NOT_A_FILE: &str = "Only regular files can be edited.";

const BOM: &[u8] = b"\xef\xbb\xbf";
const CHOOSE: &str = "Choose LF or CRLF for the line ends before saving.";

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) enum Encoding {
    #[serde(rename = "utf-8")]
    Utf8,
    #[serde(rename = "utf-8-bom")]
    Utf8Bom,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub(crate) enum Newline {
    Lf,
    Crlf,
    /// Both kinds, or a carriage return on its own. Saving needs a choice.
    Mixed,
}

/// A file as the editor gets it.
#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Document {
    /// With LF line ends only.
    pub(crate) text: String,
    pub(crate) encoding: Encoding,
    pub(crate) newline: Newline,
    /// Of the bytes on the server.
    pub(crate) revision: String,
}

impl std::fmt::Debug for Document {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Document")
            .field("encoding", &self.encoding)
            .field("newline", &self.newline)
            .finish_non_exhaustive()
    }
}

/// The reply to opening a file.
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct TextFile {
    /// Canonical, with links followed. Save with this path.
    pub(crate) path: String,
    #[serde(flatten)]
    pub(crate) document: Document,
    pub(crate) mode: Option<u32>,
    /// None: only the save can tell.
    pub(crate) writable: Option<bool>,
}
/// The reply to a save.
#[derive(Debug, Serialize)]
pub(crate) struct Saved {
    pub(crate) revision: String,
}
/// What the editor sends to save.
pub(crate) struct Draft {
    pub(crate) path: String,
    pub(crate) text: String,
    /// Of the bytes that were opened. Empty: a new file.
    pub(crate) revision: String,
    pub(crate) newline: Newline,
    pub(crate) encoding: Encoding,
}

impl Manager {
    pub(super) async fn read_text(
        &self,
        active: &Active,
        path: String,
        limit: usize,
    ) -> Result<TextFile> {
        self.cache
            .reading(active, |remote| load(remote, path.clone(), limit))
            .await
    }

    /// Save over exactly what was opened, or create a new file.
    pub(super) async fn save_text(
        &self,
        active: &Active,
        draft: Draft,
        limit: usize,
    ) -> Result<Saved> {
        let bytes = save(&draft.text, draft.encoding, draft.newline, limit)
            .map_err(|e| too_long(e, limit))?;
        let remote = self.cache.session(active).await?;
        let path = draft.path.as_str();
        let how = if draft.revision.is_empty() {
            Publish::New { mode: None }
        } else {
            let there = remote.stat(path, false).await?;
            let there = there.ok_or(FileFailure::NotFound)?;
            // A link now, or too large to have been opened: not what it was.
            if there.kind != EntryKind::File || there.size > limit as u64 {
                return Err(FileFailure::FileChanged);
            }
            let current = contents(&*remote, path, limit).await;
            let current = current.map_err(|e| match e {
                FileFailure::TooLong(_) => FileFailure::FileChanged,
                e => e,
            })?;
            unchanged(&current, &draft.revision)?;
            // Keeps owner and mode, and refuses a file that may not be written.
            Publish::Replace
        };
        let meter = Meter::default();
        let mut source = &bytes[..];
        let written = remote.write(path, &mut source, how, &meter).await;
        self.after_write(active, &*remote, &meter, written)?;
        Ok(Saved {
            revision: revision(&bytes),
        })
    }
}

fn too_long(failure: FileFailure, limit: usize) -> FileFailure {
    match failure {
        FileFailure::TooLarge => FileFailure::TooLong(limit),
        failure => failure,
    }
}

/// At most `limit` bytes of a file, whatever size it tells.
async fn contents(remote: &dyn Remote, path: &str, limit: usize) -> Result<Vec<u8>> {
    let mut sink = Bounded::new(limit);
    let read = remote.read(path, &mut sink, &Meter::default()).await;
    if sink.over {
        return Err(FileFailure::TooLong(limit));
    }
    read?;
    Ok(sink.data)
}

async fn load(remote: Arc<dyn Remote>, path: String, limit: usize) -> Result<TextFile> {
    let path = remote.resolve(&path).await?;
    let entry = remote.stat(&path, false).await?;
    let entry = entry.ok_or(FileFailure::NotFound)?;
    if entry.kind != EntryKind::File {
        return Err(FileFailure::Unsupported(NOT_A_FILE));
    }
    if entry.size > limit as u64 {
        return Err(FileFailure::TooLong(limit));
    }
    let bytes = contents(&*remote, &path, limit).await?;
    let document = open(&bytes, limit).map_err(|e| too_long(e, limit))?;
    let writable = remote.writable(&path).await?;
    Ok(TextFile {
        path,
        document,
        mode: entry.mode,
        writable,
    })
}

/// SHA-256 of the bytes, in lower-case hex.
pub(crate) fn revision(bytes: &[u8]) -> String {
    Sha256::digest(bytes)
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

/// Refuse to save over bytes other than those that were opened.
pub(crate) fn unchanged(current: &[u8], expected: &str) -> Result<(), FileFailure> {
    if revision(current) == expected {
        Ok(())
    } else {
        Err(FileFailure::FileChanged)
    }
}

/// Read a file for the editor. The caller need not read more than `limit + 1`
/// bytes to have a larger file refused.
pub(crate) fn open(bytes: &[u8], limit: usize) -> Result<Document, FileFailure> {
    if bytes.len() > limit {
        return Err(FileFailure::TooLarge);
    }
    let (encoding, body) = match bytes.strip_prefix(BOM) {
        Some(body) => (Encoding::Utf8Bom, body),
        None => (Encoding::Utf8, bytes),
    };
    let body = std::str::from_utf8(body).map_err(|_| FileFailure::NotText)?;
    if body.contains('\0') {
        return Err(FileFailure::NotText);
    }
    Ok(Document {
        text: with_lf(body),
        encoding,
        newline: newline(body),
        revision: revision(bytes),
    })
}

fn newline(text: &str) -> Newline {
    let pairs = text.matches("\r\n").count();
    let returns = text.matches('\r').count();
    let feeds = text.matches('\n').count();
    if returns == 0 {
        Newline::Lf
    } else if pairs == returns && pairs == feeds {
        Newline::Crlf
    } else {
        Newline::Mixed
    }
}

/// Every CRLF, CR or LF as one LF, which is also what a text field makes of them.
fn with_lf(text: &str) -> String {
    text.replace("\r\n", "\n").replace('\r', "\n")
}

/// The bytes to write. `newline` is the file's own, or the user's choice for a
/// mixed file. A result that could not be opened again is refused.
pub(crate) fn save(
    text: &str,
    encoding: Encoding,
    newline: Newline,
    limit: usize,
) -> Result<Vec<u8>, FileFailure> {
    let end = match newline {
        Newline::Lf => "\n",
        Newline::Crlf => "\r\n",
        Newline::Mixed => return Err(FileFailure::Unsupported(CHOOSE)),
    };
    // Line ends never shrink the text below half, so this bounds the work.
    if text.len() / 2 > limit {
        return Err(FileFailure::TooLarge);
    }
    if text.contains('\0') {
        return Err(FileFailure::NotText);
    }
    let mut text = with_lf(text);
    if newline == Newline::Crlf {
        text = text.replace('\n', end);
    }
    let bom = match encoding {
        Encoding::Utf8 => &[][..],
        Encoding::Utf8Bom => BOM,
    };
    if text.len() + bom.len() > limit {
        return Err(FileFailure::TooLarge);
    }
    Ok([bom, text.as_bytes()].concat())
}

#[cfg(test)]
mod tests {
    use super::*;

    const LIMIT: usize = 1024;

    #[test]
    fn bom_and_newlines_are_detected() {
        for (bytes, text, encoding, ends) in [
            (&b""[..], "", Encoding::Utf8, Newline::Lf),
            (b"a", "a", Encoding::Utf8, Newline::Lf),
            (b"a\nb\n", "a\nb\n", Encoding::Utf8, Newline::Lf),
            (b"a\r\nb", "a\nb", Encoding::Utf8, Newline::Crlf),
            (b"\xef\xbb\xbf", "", Encoding::Utf8Bom, Newline::Lf),
            (
                b"\xef\xbb\xbfa\r\n",
                "a\n",
                Encoding::Utf8Bom,
                Newline::Crlf,
            ),
            (b"a\r\nb\n", "a\nb\n", Encoding::Utf8, Newline::Mixed),
            (b"a\rb", "a\nb", Encoding::Utf8, Newline::Mixed),
            (b"a\r\r\n", "a\n\n", Encoding::Utf8, Newline::Mixed),
        ] {
            let document = open(bytes, LIMIT).unwrap();
            assert_eq!(
                (document.text.as_str(), document.encoding, document.newline),
                (text, encoding, ends),
                "{bytes:?}"
            );
            assert_eq!(document.revision, revision(bytes));
        }
    }

    #[test]
    fn binary_and_other_encodings_are_not_text() {
        for bytes in [
            &b"a\0b"[..],
            b"caf\xe9\n",
            b"\xff\xfea\0",
            b"\xef\xbb\xbf\0",
        ] {
            assert_eq!(open(bytes, LIMIT).unwrap_err(), FileFailure::NotText);
        }
        assert_eq!(
            save("a\0", Encoding::Utf8, Newline::Lf, LIMIT),
            Err(FileFailure::NotText)
        );
    }

    #[test]
    fn the_limit_is_exact() {
        for limit in [256 * 1024, 1024 * 1024] {
            for (size, fits) in [(limit - 1, true), (limit, true), (limit + 1, false)] {
                let text = "a".repeat(size);
                let opened = open(text.as_bytes(), limit);
                let saved = save(&text, Encoding::Utf8, Newline::Lf, limit);
                assert_eq!(opened.is_ok(), fits, "{size}");
                assert_eq!(saved.is_ok(), fits, "{size}");
                if !fits {
                    assert_eq!(opened.unwrap_err(), FileFailure::TooLarge);
                    assert_eq!(saved.unwrap_err(), FileFailure::TooLarge);
                }
            }
        }
        // The BOM and the carriage returns count.
        assert!(save("abc", Encoding::Utf8Bom, Newline::Lf, 5).is_err());
        assert!(save("a\n", Encoding::Utf8, Newline::Crlf, 2).is_err());
        assert!(save("a\r\n", Encoding::Utf8, Newline::Lf, 2).is_ok());
        assert!(save(&"a".repeat(100), Encoding::Utf8, Newline::Lf, 2).is_err());
    }

    #[test]
    fn every_choice_round_trips_byte_for_byte() {
        for bom in [&b""[..], BOM, b"\xef\xbb\xbf\xef\xbb\xbf"] {
            for end in ["\n", "\r\n"] {
                for body in ["", "a", "é€\t x", "a|b", "a|b|", "|", "||a||"] {
                    let bytes = [bom, body.replace('|', end).as_bytes()].concat();
                    let document = open(&bytes, LIMIT).unwrap();
                    assert!(!document.text.contains('\r'));
                    assert_eq!(
                        save(&document.text, document.encoding, document.newline, LIMIT).unwrap(),
                        bytes,
                        "{bytes:?}"
                    );
                }
            }
        }
    }

    /// Pseudo-random bytes: no panic, and what saves without a choice is exact.
    #[test]
    fn random_bytes_round_trip() {
        let mut seed = 1u64;
        let mut next = move |n: usize| {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            (seed % n as u64) as usize
        };
        let atoms = [0xef, 0xbb, 0xbf, 13, 10, 13, 10, b'a', 0xc3, 0xa9, 0, 0xff];
        for _ in 0..20_000 {
            let raw: Vec<u8> = (0..next(12)).map(|_| atoms[next(atoms.len())]).collect();
            if let Ok(d) = open(&raw, 64)
                && let Ok(saved) = save(&d.text, d.encoding, d.newline, 64)
            {
                assert_eq!(saved, raw);
            }
        }
    }

    #[test]
    fn mixed_is_converted_only_by_choice() {
        let document = open(b"a\r\nb\nc\rd", LIMIT).unwrap();
        assert_eq!(
            save(&document.text, document.encoding, document.newline, LIMIT),
            Err(FileFailure::Unsupported(CHOOSE))
        );
        let as_lf = save(&document.text, document.encoding, Newline::Lf, LIMIT).unwrap();
        assert_eq!(as_lf, b"a\nb\nc\nd");
        let as_crlf = save(&document.text, document.encoding, Newline::Crlf, LIMIT).unwrap();
        assert_eq!(as_crlf, b"a\r\nb\r\nc\r\nd");
    }

    #[test]
    fn revisions_and_the_wire_form() {
        assert_eq!(
            revision(b"abc"),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
        assert_eq!(unchanged(b"abc", &revision(b"abc")), Ok(()));
        assert_eq!(
            unchanged(b"abd", &revision(b"abc")),
            Err(FileFailure::FileChanged)
        );
        assert_eq!(unchanged(b"", ""), Err(FileFailure::FileChanged));
        let document = open(b"\xef\xbb\xbfsynthetic-secret\r\n", LIMIT).unwrap();
        assert!(!format!("{document:?}").contains("synthetic"));
        let json = serde_json::to_value(&document).unwrap();
        assert_eq!(json["encoding"], "utf-8-bom");
        assert_eq!(json["newline"], "crlf");
        assert_eq!(json["text"], "synthetic-secret\n");
    }
}
