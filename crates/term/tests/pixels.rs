//! Rows compared with the hashes in `pixels.txt`, at scales 1, 1.5 and 2.
//!
//! After a change that is meant, run the test with `UPDATE_GOLDEN=1`. To see what is
//! drawn, set `PIXELS_OUT` to a folder: it gets one PPM image for each scene and scale.
#[path = "common/draw.rs"]
mod draw;
use draw::*;
use rs_termix_term::*;
use std::{fmt::Write, fs, path::Path};

fn scenes() -> Vec<(&'static str, Core)> {
    let printable: String = (' '..='~').collect();
    let text = |columns, rows, text: &str| screen(columns, rows, &format!("\x1b[?25l{text}"));
    let boxes: String = ('\u{2500}'..='\u{259f}').collect();
    let mut selected = text(
        20,
        2,
        "select \x1b[31mred\x1b[0m \x1b[42mgreen\nplain \x1b[4munder",
    );
    let at = |column, row| Cell {
        column,
        row,
        right: false,
    };
    selected.select(Select::Start {
        at: at(2, 0),
        kind: Kind::Characters,
    });
    selected.select(Select::Extend { at: at(9, 1) });
    let mut found = text(20, 2, "one two \x1b[44mone\x1b[0m\ntwo one");
    found.find("one", true, Step::Next);
    while found.find_more() {}
    let cursor = |style: &str, focus: bool| {
        let mut core = screen(6, 1, &format!("cursor\x1b[1;3H\x1b[{style} q"));
        core.set_focus(focus);
        core
    };
    vec![
        ("ascii", text(32, 3, &printable)),
        ("bold", text(32, 3, &format!("\x1b[1m{printable}"))),
        ("italic", text(32, 3, &format!("\x1b[3m{printable}"))),
        (
            "underlines",
            text(
                24,
                2,
                "\x1b[4mone\x1b[0m \x1b[4:2mtwo\x1b[0m \x1b[4:3mcurly\x1b[0m \x1b[4:4mdots\x1b[0m \x1b[4:5mdash\n\x1b[0;9mstrike\x1b[0m \x1b[4;58;5;1mjpg",
            ),
        ),
        (
            "attributes",
            text(
                24,
                2,
                "\x1b[31mred \x1b[1mbold \x1b[0;31;2mdim \x1b[0;31;7mreverse\n\x1b[0;8mhidden\x1b[0;38;5;200;48;2;1;60;90m256 true",
            ),
        ),
        ("boxes", text(32, 5, &boxes)),
        (
            "table",
            text(
                12,
                5,
                "┌──┬──┐╭──╮\n│  │▒▒││\u{e0b0}\u{e0b1}│\n├──╆━━┪│\u{e0b2}\u{e0b3}│\n╞══╪══╡╰──╯\n└──┴──┘╱╲╳",
            ),
        ),
        (
            "latin",
            text(
                24,
                2,
                "áéîõüçñßøžłşğ ΑΩαω ЖЯжя\ne\u{301}o\u{308}n\u{303}E\u{301} ←↑→↓ ●✓…",
            ),
        ),
        ("selection", selected),
        ("search", found),
        ("block", cursor("2", true)),
        ("bar", cursor("6", true)),
        ("underline", cursor("4", true)),
        ("hollow", cursor("2", false)),
    ]
}

/// FNV-1a.
fn hash(bytes: &[u8]) -> u64 {
    bytes.iter().fold(0xcbf2_9ce4_8422_2325, |hash, &byte| {
        (hash ^ u64::from(byte)).wrapping_mul(0x100_0000_01b3)
    })
}

#[test]
fn rows_have_the_expected_pixels() {
    let mut found = String::new();
    for (name, mut core) in scenes() {
        let view = snap(&mut core);
        for scale in [1.0, 1.5, 2.0] {
            let picture = paint(&mut raster(scale), &view);
            assert!(picture.complete.iter().all(|&row| row), "{name}");
            let (width, height) = (picture.width, picture.height);
            let hash = hash(&picture.data);
            writeln!(found, "{name} {scale} {width}x{height} {hash:016x}").unwrap();
            if let Some(folder) = std::env::var_os("PIXELS_OUT") {
                let file = Path::new(&folder).join(format!("{name}-{scale}.ppm"));
                fs::write(file, picture.ppm()).unwrap();
            }
        }
    }
    let file = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/pixels.txt");
    if std::env::var_os("UPDATE_GOLDEN").is_some() {
        fs::write(&file, &found).unwrap();
    }
    let expected = fs::read_to_string(&file).unwrap();
    let wrong: Vec<_> = found
        .lines()
        .filter(|line| !expected.lines().any(|other| other == *line))
        .collect();
    assert!(
        wrong.is_empty(),
        "these look different:\n{}",
        wrong.join("\n")
    );
    assert_eq!(found.lines().count(), expected.lines().count());
}
