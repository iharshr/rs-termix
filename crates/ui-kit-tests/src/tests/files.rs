//! What the kit files themselves promise.
use std::{collections::BTreeSet, fs, path::PathBuf};

fn repo(path: &str) -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .join(path)
}
fn read(path: &str) -> String {
    fs::read_to_string(repo(path)).unwrap_or_else(|e| panic!("read {path}: {e}"))
}

/// The version and features of `slint` in one manifest.
fn slint(manifest: &str) -> (String, BTreeSet<String>) {
    let text = read(manifest);
    let line = text
        .lines()
        .find(|line| line.starts_with("slint ="))
        .expect("the manifest names slint");
    let quoted: Vec<_> = line.split('"').skip(1).step_by(2).collect();
    (
        quoted[0].into(),
        quoted[1..].iter().map(|s| s.to_string()).collect(),
    )
}

#[test]
fn same_slint_as_the_runtime() {
    let ours = slint("crates/ui-kit-tests/Cargo.toml");
    assert_eq!(ours, slint("crates/runtime/Cargo.toml"));
    for manifest in [
        "crates/ui-kit-tests/Cargo.toml",
        "crates/runtime/Cargo.toml",
    ] {
        let text = read(manifest);
        let build = text
            .lines()
            .find(|line| line.starts_with("slint-build ="))
            .expect("the manifest names slint-build");
        assert!(build.contains(&format!("\"{}\"", ours.0)), "{manifest}");
    }
}

#[test]
fn colours_and_text_sizes_come_from_the_tokens() {
    let mut files: Vec<_> = fs::read_dir(repo("crates/runtime/ui/kit"))
        .expect("list the kit")
        .map(|entry| entry.expect("read the kit").path())
        .filter(|path| path.extension().is_some_and(|e| e == "slint"))
        .collect();
    assert_eq!(files.len(), 7, "{files:?}");
    files.push(repo("crates/runtime/ui/widgets.slint"));
    files.push(repo("crates/runtime/ui/gallery.slint"));
    for path in files {
        let text = fs::read_to_string(&path).expect("read a kit file");
        for (number, line) in text.lines().enumerate() {
            let code = line.split("//").next().unwrap_or_default();
            let at = format!("{}:{}", path.display(), number + 1);
            assert!(!code.contains('#'), "{at}: a colour of its own");
            // The windows of the gallery have sizes; its content does not.
            if path.ends_with("gallery.slint") {
                continue;
            }
            for property in ["font-size:", "border-radius:", "border-width:"] {
                if let Some((_, value)) = code.split_once(property) {
                    assert!(
                        !value
                            .split("px")
                            .next()
                            .is_some_and(|v| { v.trim().parse::<f32>().is_ok_and(|v| v != 0.) }),
                        "{at}: a size of its own"
                    );
                }
            }
            // `Metrics` is the one place for sizes that have no token.
            let sizes = code
                .split(|c: char| !(c.is_ascii_alphanumeric() || c == '.' || c == '-'))
                .filter_map(|word| word.strip_suffix("px")?.parse::<f32>().ok())
                .filter(|px| *px != 0.);
            if !code.contains("out property <length>") {
                assert_eq!(sizes.count(), 0, "{at}: a size of its own: {code}");
            }
        }
    }
}
