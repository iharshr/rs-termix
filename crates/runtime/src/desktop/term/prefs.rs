//! The terminal's settings of this device: a small file beside the database,
//! never synced, and not part of layouts or MCP.
use super::worker::{FONT_MAX, FONT_MIN, FONT_PX};
use rs_termix_term::{DEFAULT_SCROLLBACK, MAX_SCROLLBACK};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use std::{
    fs,
    io::{Read, Write},
    path::{Path, PathBuf},
};

const MAX_FILE: u64 = 4096;

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub(in super::super) struct Prefs {
    pub(in super::super) font_px: f32,
    pub(in super::super) copy_on_select: bool,
    /// Lines of history of each terminal.
    pub(in super::super) scrollback: usize,
    /// macOS only: Option sends Escape instead of typing characters.
    pub(in super::super) option_as_meta: bool,
}

impl Default for Prefs {
    fn default() -> Self {
        Self {
            font_px: FONT_PX,
            copy_on_select: false,
            scrollback: DEFAULT_SCROLLBACK,
            option_as_meta: false,
        }
    }
}

pub(super) fn file(db: &Path) -> PathBuf {
    let mut file = db.as_os_str().to_owned();
    file.push(".terminal.json");
    file.into()
}

/// The defaults if there is no file, or if it is not a small JSON object with
/// values of the right types. Fields that this version does not know are passed
/// over. Nothing of the file goes into a message.
pub(super) fn read(file: &Path) -> Prefs {
    let mut bytes = Vec::new();
    let read = fs::File::open(file).and_then(|f| f.take(MAX_FILE + 1).read_to_end(&mut bytes));
    let mut prefs: Prefs = read
        .ok()
        .filter(|length| *length as u64 <= MAX_FILE)
        // An object first: an array would fill the fields in their order.
        .and_then(|_| serde_json::from_slice::<Map<String, Value>>(&bytes).ok())
        .and_then(|object| serde_json::from_value(object.into()).ok())
        .unwrap_or_default();
    prefs.font_px = if prefs.font_px.is_finite() {
        prefs.font_px.clamp(FONT_MIN, FONT_MAX)
    } else {
        FONT_PX
    };
    prefs.scrollback = prefs.scrollback.min(MAX_SCROLLBACK);
    prefs
}

/// Replaces the file in one step, readable by its owner alone. Failing only
/// loses the setting for the next start.
pub(super) fn write(file: &Path, prefs: Prefs) {
    let mut temp = file.as_os_str().to_owned();
    temp.push(format!(".{}.tmp", uuid::Uuid::new_v4()));
    let temp = PathBuf::from(temp);
    let mut options = fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    let written = serde_json::to_vec(&prefs).ok().is_some_and(|bytes| {
        options
            .open(&temp)
            .and_then(|mut created| created.write_all(&bytes))
            .is_ok()
            && fs::rename(&temp, file).is_ok()
    });
    if !written {
        let _ = fs::remove_file(&temp);
        log::warn!("could not save the terminal settings");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_small_object_of_the_right_types_is_read() {
        let dir = tempfile::tempdir().unwrap();
        let file = file(&dir.path().join("lab.db"));
        let read_back = |bytes: &[u8]| {
            fs::write(&file, bytes).unwrap();
            read(&file)
        };
        let later = read_back(br#"{"copy_on_select":true,"added_later":[1]}"#);
        assert!(later.copy_on_select);
        for broken in [
            &br#"{"copy_on_select":true,"font_px":"17"}"#[..],
            br#"{"copy_on_select":true,"scrollback":-1}"#,
            br#"[17.0,true,500,true]"#,
        ] {
            assert_eq!(read_back(broken), Prefs::default());
        }
        let mut long = br#"{"copy_on_select":true}"#.to_vec();
        long.resize(MAX_FILE as usize + 1, b' ');
        assert_eq!(read_back(&long), Prefs::default());
    }

    #[test]
    fn the_file_holds_the_settings_alone_and_for_its_owner() {
        let dir = tempfile::tempdir().unwrap();
        let file = file(&dir.path().join("lab.db"));
        // Also over a file that others could read.
        fs::write(&file, b"{}").unwrap();
        write(&file, Prefs::default());
        let stored: serde_json::Map<String, serde_json::Value> =
            serde_json::from_slice(&fs::read(&file).unwrap()).unwrap();
        // No "don't ask again" of a paste or a link: those end with the run.
        let mut names: Vec<&str> = stored.keys().map(String::as_str).collect();
        names.sort_unstable();
        let kept = ["copy_on_select", "font_px", "option_as_meta", "scrollback"];
        assert_eq!(names, kept);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = fs::metadata(&file).unwrap().permissions().mode();
            assert_eq!(mode & 0o777, 0o600);
        }
        assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 1);
    }

    #[test]
    fn settings_survive_and_bad_values_are_limited() {
        let dir = tempfile::tempdir().unwrap();
        let file = file(&dir.path().join("lab.db"));
        assert_eq!(read(&file), Prefs::default());
        let prefs = Prefs {
            font_px: 17.0,
            copy_on_select: true,
            scrollback: 500,
            option_as_meta: true,
        };
        write(&file, prefs);
        assert_eq!(read(&file), prefs);
        fs::write(&file, b"{\"font_px\":400}").unwrap();
        assert_eq!(read(&file).font_px, FONT_MAX);
        fs::write(&file, b"not json").unwrap();
        assert_eq!(read(&file), Prefs::default());
    }
}
