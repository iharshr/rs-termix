//! `testdata/NAME.vt` is what a program sent, `NAME.txt` what must be on the screen.
//!
//! `less`, `vim` and `tmux` were recorded with synthetic files and without user
//! settings, the others are written by hand. After a change that is meant, run the
//! test with `UPDATE_GOLDEN=1` and read the difference.
mod common;
use common::*;
use rs_termix_term::Core;
use std::{collections::BTreeSet, fs, path::Path};

const STREAMS: &[(&str, u16, u16)] = &[
    ("alternate", 40, 10),
    ("attributes", 40, 10),
    ("colours", 40, 10),
    ("combining", 40, 10),
    ("editing", 40, 10),
    ("erase", 40, 10),
    ("graphics", 40, 10),
    ("invalid", 40, 10),
    ("less", 80, 24),
    ("links", 40, 10),
    ("misc", 40, 10),
    ("modes", 40, 10),
    ("regions", 40, 10),
    ("repeat", 40, 10),
    ("reset", 40, 10),
    ("scrollback", 40, 10),
    ("synchronized", 40, 10),
    ("tabs", 40, 10),
    ("tmux", 80, 24),
    ("vim", 80, 24),
    ("wide", 40, 10),
];

fn processed(input: &[u8], columns: u16, rows: u16, piece: usize) -> Core {
    let mut core = core(columns, rows);
    for piece in input.chunks(piece) {
        core.feed(piece);
    }
    core.stop_sync();
    core
}

#[test]
fn streams_give_the_expected_screen() {
    let folder = Path::new(env!("CARGO_MANIFEST_DIR")).join("testdata");
    let update = std::env::var_os("UPDATE_GOLDEN").is_some();
    let mut wrong = Vec::new();
    for (name, columns, rows) in STREAMS {
        let input = fs::read(folder.join(format!("{name}.vt"))).unwrap();
        let expected = folder.join(format!("{name}.txt"));
        if update {
            let found = dump(&mut processed(&input, *columns, *rows, 32_768));
            fs::write(&expected, found).unwrap();
        }
        let expected = fs::read_to_string(expected).unwrap();
        for piece in [1, 7, 32_768] {
            let found = dump(&mut processed(&input, *columns, *rows, piece));
            if found != expected {
                let difference = found
                    .lines()
                    .zip(expected.lines())
                    .find(|(found, expected)| found != expected);
                wrong.push(format!("{name} in pieces of {piece}: {difference:#?}"));
            }
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

/// Git may have converted the line ends, which the comparison above would only show
/// as a confusing difference.
#[test]
fn streams_are_not_damaged() {
    // They have no CR.
    let without = ["modes", "reset", "synchronized"];
    let folder = Path::new(env!("CARGO_MANIFEST_DIR")).join("testdata");
    for (name, ..) in STREAMS {
        let input = fs::read(folder.join(format!("{name}.vt"))).unwrap();
        assert!(
            input.contains(&b'\r') != without.contains(name),
            "testdata/{name}.vt was changed: its carriage returns are not as recorded. \
             Check that crates/term/.gitattributes marks it as -text, then restore it \
             with `git checkout`"
        );
        let expected = fs::read(folder.join(format!("{name}.txt"))).unwrap();
        assert!(
            !expected.contains(&b'\r'),
            "testdata/{name}.txt was changed: it has carriage returns"
        );
    }
}

#[test]
fn every_stream_is_tested() {
    let folder = Path::new(env!("CARGO_MANIFEST_DIR")).join("testdata");
    let files: BTreeSet<String> = fs::read_dir(folder)
        .unwrap()
        .map(|file| file.unwrap().file_name().into_string().unwrap())
        .collect();
    let listed = STREAMS
        .iter()
        .flat_map(|(name, ..)| [format!("{name}.vt"), format!("{name}.txt")])
        .collect();
    assert_eq!(files, listed);
}
