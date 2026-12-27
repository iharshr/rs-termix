//! No type of the crates below may be public: callers must not depend on them.
use std::{collections::BTreeSet, fs, path::Path};

const HIDDEN: [&str; 5] = ["alacritty_terminal", "vte", "swash", "fontique", "zeno"];

fn words(text: &str) -> impl Iterator<Item = &str> {
    text.split(|c: char| !c.is_alphanumeric() && c != '_')
        .filter(|word| !word.is_empty())
}

/// Names that a file brings in from one of the hidden crates.
fn imported(source: &str) -> BTreeSet<&str> {
    let mut names: BTreeSet<&str> = HIDDEN.into();
    for start in source.match_indices("use ").map(|(at, _)| at + 4) {
        let statement = source[start..].split(';').next().unwrap();
        if !HIDDEN.contains(&words(statement).next().unwrap_or_default()) {
            continue;
        }
        for item in statement.split([',', '{', '}']) {
            // `a::B as C` brings in C, `a::B` brings in B.
            if let Some(name) = words(item).last()
                && !item.trim_end().ends_with("::")
                && name != "_"
            {
                names.insert(name);
            }
        }
    }
    names
}

/// Heads of everything that is public without a restriction, and of trait
/// implementations, which are always public.
fn public(source: &str) -> Vec<String> {
    let mut found = Vec::new();
    let mut lines = source.lines().map(|line| line.trim());
    while let Some(line) = lines.next() {
        let implementation = line.starts_with("impl") && line.contains(" for ");
        if !line.starts_with("pub ") && !implementation {
            continue;
        }
        let mut head = line.to_owned();
        let open = |head: &str| head.matches('(').count() > head.matches(')').count();
        while open(&head) || !head.contains(['{', ';']) && !head.ends_with(',') {
            let Some(next) = lines.next() else { break };
            head.push(' ');
            head.push_str(next);
        }
        found.push(head);
    }
    found
}

fn leaks(source: &str) -> Vec<String> {
    let names = imported(source);
    public(source)
        .into_iter()
        .filter(|head| {
            // A private type may implement a foreign trait.
            let private = head.starts_with("impl")
                && ["for Outbox", "for Grid", "for Guard"]
                    .iter()
                    .any(|own| head.contains(own));
            !private && words(head).any(|word| names.contains(word))
        })
        .collect()
}

#[test]
fn no_foreign_type_is_public() {
    let folder = Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
    let mut seen = 0;
    for file in fs::read_dir(folder).unwrap() {
        let path = file.unwrap().path();
        if path.file_name().unwrap() == "tests.rs" {
            continue;
        }
        let source = fs::read_to_string(&path).unwrap();
        assert_eq!(leaks(&source), Vec::<String>::new(), "{}", path.display());
        seen += public(&source).len();
    }
    assert!(seen > 80, "only {seen} public items were found");
}

#[test]
fn the_check_notices_a_leak() {
    let head = "use alacritty_terminal::{grid::{Dimensions}, term::cell::Cell as CoreCell};\n";
    for item in [
        "pub fn cell(&self) -> &CoreCell {",
        "pub fn lines(\n&self,\nd: impl Dimensions,\n) -> usize {",
        "pub cell: Option<CoreCell>,",
        "pub use alacritty_terminal::Term;",
        "pub type T = vte::Parser;",
        "impl From<CoreCell> for Slot {",
    ] {
        assert_eq!(leaks(&format!("{head}{item}\n")).len(), 1, "{item}");
    }
    assert!(
        leaks(&format!(
            "{head}pub(crate) fn cell() -> CoreCell {{\npub fn a() {{\n"
        ))
        .is_empty()
    );
}

#[test]
fn a_terminal_can_move_to_its_thread() {
    fn send<T: Send + 'static>() {}
    send::<rs_termix_term::Core>();
    send::<rs_termix_term::View>();
    send::<rs_termix_term::Raster>();
    send::<rs_termix_term::Finder>();
    send::<rs_termix_term::Face>();
}
