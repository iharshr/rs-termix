//! Whatever arrives, nothing panics and what is shown stays consistent.
mod common;
use common::*;
use rs_termix_term::*;

struct Random(u64);

impl Random {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }

    fn below(&mut self, end: u64) -> u64 {
        self.next() % end
    }

    fn pick<'a, T>(&mut self, items: &'a [T]) -> &'a T {
        &items[self.below(items.len() as u64) as usize]
    }

    fn cell(&mut self) -> Cell {
        Cell {
            column: self.below(30) as u16,
            row: self.below(12) as u16,
            right: self.below(2) == 0,
        }
    }

    fn output(&mut self, out: &mut Vec<u8>) {
        match self.below(12) {
            0 => out.extend((0..self.below(20)).map(|_| self.next() as u8)),
            1 => {
                let part = self.pick(&[
                    "\x1b]8;;https://a.example/x\x07",
                    "\x1b]8;;https://a%2eexample/x\x07",
                    "\x1b]8;;\x07",
                    "\x1b]0;",
                    "\x1b]",
                    "\x07",
                    "\x1b\\",
                    "\x1bP",
                    "\x1b_",
                    "\x1b",
                    "\x18",
                ]);
                out.extend_from_slice(part.as_bytes());
            }
            2 => {
                let part = self.pick(&[
                    "界",
                    "e\u{301}",
                    "\u{200d}",
                    "👩",
                    "\t",
                    "\u{85}",
                    "ab ab",
                    "https://b.example/",
                    " ",
                    "\u{fe0f}",
                    "한",
                ]);
                out.extend_from_slice(part.as_bytes());
            }
            3 | 4 => out.extend_from_slice(b"\r\n"),
            5 => {
                let mode = self.pick(&[
                    "1", "4", "6", "7", "12", "20", "25", "47", "1047", "1048", "1049", "2004",
                    "3", "1000",
                ]);
                let private = self.pick(&["?", ""]);
                let end = self.pick(&["h", "l", "$p"]);
                out.extend_from_slice(format!("\x1b[{private}{mode}{end}").as_bytes());
            }
            6 => {
                let part = self.pick(&[
                    "\x1b7", "\x1b8", "\x1bD", "\x1bE", "\x1bM", "\x1bH", "\x1bc", "\x1b#8",
                    "\x1b(0", "\x1b(B", "\x0e", "\x0f",
                ]);
                out.extend_from_slice(part.as_bytes());
            }
            _ => {
                let end = *self.pick(b"@ABCDEFGHIJKLMPSTXZ`abcdefghlmnrstu");
                let mut number = || match self.below(6) {
                    0 => self.next() % 100_000,
                    1 => 0,
                    _ => self.next() % 14,
                };
                let sequence = format!("\x1b[{};{}{}", number(), number(), char::from(end));
                out.extend_from_slice(sequence.as_bytes());
            }
        }
    }

    fn command(&mut self, core: &mut Core) {
        match self.below(16) {
            0 => {
                core.resize(size(self.below(40) as u16, self.below(15) as u16));
            }
            1 => core.scroll(Scroll::Lines(self.below(20) as i32 - 10)),
            2 => core.scroll(*self.pick(&[
                Scroll::Top,
                Scroll::Bottom,
                Scroll::Page(1),
                Scroll::Lines(i32::MIN),
                Scroll::Page(i32::MAX),
            ])),
            3 | 4 => {
                let kind = *self.pick(&[Kind::Characters, Kind::Words, Kind::Lines, Kind::Block]);
                let at = self.cell();
                core.select(Select::Start { at, kind });
                let at = self.cell();
                core.select(Select::Extend { at });
            }
            5 => core.select(*self.pick(&[Select::All, Select::Clear])),
            6 | 7 => {
                let step = *self.pick(&[Step::Next, Step::Previous]);
                core.find(self.pick(&["a", "界", "b a", "\u{301}", ""]), false, step);
            }
            8 | 9 => {
                core.find_more();
            }
            10 => {
                core.hover(Some(self.cell()));
            }
            11 => {
                core.link_at(self.cell());
                let (columns, rows) = core.size();
                let last = (0..rows)
                    .rev()
                    .flat_map(|row| (0..columns).rev().map(move |column| at(column, row)))
                    .find_map(|cell| core.link_at(cell));
                assert_eq!(core.last_link(), last);
            }
            12 => core.set_scrollback(self.below(40) as usize),
            13 => core.clear_scrollback(),
            14 => core.reset(),
            _ => core.stop_sync(),
        }
    }
}

/// Names the seed if something in between panics.
struct Note(u64);

impl Drop for Note {
    fn drop(&mut self) {
        if std::thread::panicking() {
            eprintln!("seed {}", self.0);
        }
    }
}

fn seeds(count: u64, test: impl Fn(u64) + Sync) {
    const THREADS: u64 = 4;
    std::thread::scope(|scope| {
        for thread in 0..THREADS {
            let test = &test;
            scope.spawn(move || {
                for seed in (1 + thread..=count).step_by(THREADS as usize) {
                    let _note = Note(seed);
                    test(seed);
                }
            });
        }
    });
}

#[test]
fn random_output_and_commands() {
    seeds(10_000, |seed| {
        let mut random = Random(seed.wrapping_mul(0x9e37_79b9_7f4a_7c15));
        let mut core = Core::new(size(20, 6), 30, palette());
        let mut seen = View::default();
        for _ in 0..12 {
            let mut output = Vec::new();
            for _ in 0..random.below(12) {
                random.output(&mut output);
            }
            core.feed(&output);
            random.command(&mut core);
            // What changed must be reported: a view that is brought up to date
            // equals one that is read as a whole.
            let old = seen.rows.clone();
            core.snapshot(&mut seen);
            for (y, row) in seen.rows.iter().enumerate() {
                let changed = seen.changed.contains(&(y as u16));
                assert!(changed || old.get(y) == Some(row), "seed {seed}, row {y}");
                assert_eq!(row.slots.len(), usize::from(core.size().0));
            }
            let (offset, history) = core.scrolled();
            assert!(
                offset <= history && history <= 40,
                "seed {seed}: {offset} of {history}"
            );
            core.text();
            core.cursor_line();
            assert_eq!(core.selection_text().is_some(), core.has_selection());
        }
        let whole = view(&mut core);
        assert!(whole.rows == seen.rows, "seed {seed}");
        assert!(core.take_replies().len() <= 64 * 1024);
    });
}

/// Matches that were followed through scrolling equal those of a new search.
#[test]
fn search_follows_random_output() {
    seeds(3_000, |seed| {
        let mut random = Random(seed.wrapping_mul(0x9e37_79b9_7f4a_7c15));
        let scrollback = *random.pick(&[0, 1, 8, 60, 2_000]);
        let mut core = Core::new(size(12, 6), scrollback, palette());
        core.find("a", false, Step::Next);
        for _ in 0..25 {
            let mut output = Vec::new();
            for _ in 0..random.below(20) {
                random.output(&mut output);
            }
            core.feed(&output);
            if random.below(3) == 0 {
                core.find_more();
            }
            if random.below(20) == 0 {
                core.resize(size(4 + random.below(20) as u16, 6));
            }
        }
        while core.find_more() {}
        let followed = core.found().unwrap().1;
        core.scroll(Scroll::Bottom);
        let marks = marked(&mut core, Marks::MATCH);
        core.find_end();
        core.find("a", false, Step::Next);
        while core.find_more() {}
        assert_eq!(core.found().unwrap().1, followed, "seed {seed}");
        core.scroll(Scroll::Bottom);
        assert_eq!(marked(&mut core, Marks::MATCH), marks, "seed {seed}");
    });
}

#[test]
fn numbers_out_of_range() {
    let mut core = core(20, 6);
    for number in [
        "",
        "0",
        "65535",
        "65536",
        "99999999999999999999",
        "-1",
        ":::",
        ";;;;",
    ] {
        for end in b'@'..=b'~' {
            for prefix in ["", "?", ">", "=", "<"] {
                for suffix in ["", " ", "$", "!", "\""] {
                    let end = char::from(end);
                    core.feed(format!("ab\x1b[{prefix}{number};{number}{suffix}{end}").as_bytes());
                }
            }
        }
        view(&mut core);
    }
    let many = "1;".repeat(100_000);
    core.feed(format!("\x1b[{many}mafter").as_bytes());
    assert!(core.text().contains("after"));
}

#[test]
fn input_may_be_split_anywhere() {
    let input = "é界\x1b[1;38:2::1:2:3m👩\u{200d}💻\x1b]8;;https://a.example/ü\x1b\\x\x1b]8;;\x07\
                 \x1b(0q\x1b(B\x1b]0;tïtle\x07\u{85}\x1bPé\x1b\\z\x1b[?2026h한\x1b[?2026l€\t\x1b[6n"
        .as_bytes();
    let expected = {
        let mut core = core(20, 6);
        core.feed(input);
        dump(&mut core)
    };
    for first in 0..=input.len() {
        for second in first..=input.len() {
            let mut core = core(20, 6);
            core.feed(&input[..first]);
            core.feed(&input[first..second]);
            core.feed(&input[second..]);
            assert_eq!(dump(&mut core), expected, "split at {first} and {second}");
        }
    }
}

/// vte 0.15 loses characters when one is cut between two pieces.
#[test]
fn a_character_may_be_cut_between_pieces() {
    let mut wrong = Vec::new();
    for input in [
        "é",
        "éé",
        "ééé",
        "éaé",
        "дом и сад",
        "界界界",
        "界a界",
        "a界b€c",
        "😀😀",
        "é😀a界é",
        "éa\u{301}é",
        "e\u{301}é a\u{308}ö",
    ] {
        let mut whole = core(40, 3);
        whole.feed(input.as_bytes());
        for at in 0..=input.len() {
            let mut split = core(40, 3);
            split.feed(&input.as_bytes()[..at]);
            split.feed(&input.as_bytes()[at..]);
            if split.text() != whole.text() {
                wrong.push(format!("{input:?} at {at}: {:?}", split.text()));
            }
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

#[test]
fn a_broken_character_does_not_wait() {
    for input in [
        &b"a\xc3b"[..],
        b"a\xffb",
        b"a\xe2\x82b",
        b"a\xc3\xc3\xa9b",
        // An escape sequence instead of the rest of a character.
        b"a\xc3\x1b[1mb",
        // Too long a form, a surrogate and a number beyond the last character.
        b"a\xe0\x80b",
        b"a\xed\xa0\x80b",
        b"a\xf4\x90b",
        // A byte that only continues a character.
        b"a\x9bm",
    ] {
        let mut whole = core(20, 3);
        whole.feed(input);
        for at in 0..=input.len() {
            let mut split = core(20, 3);
            split.feed(&input[..at]);
            split.feed(&input[at..]);
            assert_eq!(split.text(), whole.text(), "{input:?} at {at}");
        }
        let mut single = core(20, 3);
        for byte in input.chunks(1) {
            single.feed(byte);
        }
        assert_eq!(single.text(), whole.text(), "{input:?} byte by byte");
    }
}

#[test]
fn a_character_may_be_cut_in_a_synchronized_update() {
    let mut core = core(20, 3);
    // The second piece is nothing but the start of a character.
    for piece in [&b"\x1b[?2026ha"[..], b"\xc3", b"\xa9b\x1b[?2026l"] {
        core.feed(piece);
    }
    assert_eq!(core.text(), "a\u{e9}b");
}

#[test]
fn a_character_may_come_in_three_pieces() {
    let mut core = core(20, 3);
    for piece in [&b"a\xf0"[..], b"\x9f\x98", b"\x80b"] {
        core.feed(piece);
    }
    assert_eq!(core.text(), "a😀b");
}

#[test]
fn an_unfinished_character_ends_with_the_stream() {
    let mut core = core(20, 3);
    core.feed(b"a\xc3");
    assert_eq!(core.text(), "a");
    core.print(b"closed");
    assert_eq!(core.text(), "a\u{fffd}closed");
}

#[test]
fn reset_takes_an_unfinished_character_along() {
    let mut core = core(20, 3);
    core.feed(b"a\xc3");
    core.reset();
    core.feed(b"b");
    assert_eq!(core.text(), "b");
    core.select(Select::All);
    assert_eq!(core.selection_text().unwrap().trim_end(), "a\u{fffd}\nb");
}

#[test]
fn unfinished_sequences_end() {
    for start in [
        "\x1b]0;",
        "\x1bP",
        "\x1b_",
        "\x1b^",
        "\x1bX",
        "\x1b[",
        "\x1b",
        "\x1b[?2026h",
    ] {
        let mut core = core(20, 6);
        core.feed(b"old");
        core.feed(start.as_bytes());
        core.feed(&b"a".repeat(100));
        core.print(b"\x1b[2J\x1b[H\x1b[cours");
        assert_eq!(core.text(), "ours", "{start:?}");
        assert_eq!(core.take_replies(), b"");
        core.feed(b"\x1b[c");
        assert_eq!(core.take_replies(), b"\x1b[?6c");
    }
}
