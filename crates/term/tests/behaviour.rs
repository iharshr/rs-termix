//! What a user notices: scrolling, selection, search, links, frames.
mod common;
use common::*;
use rs_termix_term::*;

fn lines(range: std::ops::Range<usize>) -> String {
    range.map(|i| format!("line {i}\r\n")).collect()
}

fn select(core: &mut Core, kind: Kind, from: Cell, to: Cell) -> String {
    core.select(Select::Start { at: from, kind });
    core.select(Select::Extend { at: to });
    core.selection_text().unwrap_or_default()
}

fn find_all(core: &mut Core) {
    while core.find_more() {}
}

// Policy.

#[test]
fn the_clipboard_cannot_be_reached() {
    let mut core = with(
        40,
        6,
        "\x1b]52;c;aGVsbG8=\x07\x1b]52;c;?\x07\x1b]52;p;?\x1b\\x",
    );
    assert_eq!(core.take_replies(), b"");
    assert_eq!(core.text(), "x");
}

#[test]
fn some_queries_get_no_answer() {
    for query in [
        "\x1b[20t",
        "\x1b[21t",
        "\x1b[13t",
        "\x1b[11t",
        "\x1b[?u",
        "\x1b[?4m",
        "\x1b[>q",
        "\x1bP$qm\x1b\\",
        "\x1bP+q544e\x1b\\",
        "\x1b[=c",
        "\x05",
    ] {
        let mut core = with(40, 6, "\x1b]0;title\x07\x1b]1;icon\x07");
        core.feed(query.as_bytes());
        assert_eq!(core.take_replies(), b"", "{query:?}");
    }
}

#[test]
fn answers_come_in_order() {
    let mut core = with(40, 6, "ab");
    core.feed(
        b"\x1b[c\x1b]11;?\x07\x1b[>c\x1b]4;1;?\x1b\\\x1b[6n\x1b[14t\x1b[18t\x1b[?47$p\x1b[?1047h\x1b[?1047$p",
    );
    assert_eq!(
        String::from_utf8(core.take_replies()).unwrap(),
        "\x1b[?6c\x1b]11;rgb:0101/0101/0101\x07\x1b[>0;276;0c\x1b]4;1;rgb:0101/6464/c8c8\x1b\\\
         \x1b[1;3R\x1b[4;102;320t\x1b[8;6;40t\x1b[?47;2$y\x1b[?1047;1$y"
    );
    assert_eq!(core.take_replies(), b"");
    // An answer names the colour that the program set.
    core.feed(b"\x1b]10;#102030\x07\x1b]10;?\x07");
    assert_eq!(core.take_replies(), b"\x1b]10;rgb:1010/2020/3030\x07");
}

#[test]
fn colours_of_the_program() {
    let mut core = core(20, 4);
    let mut seen = view(&mut core);
    let plain = Colors::new(palette());
    core.feed(b"\x1b]4;1;#102030;200;#405060\x07\x1b]10;#010101\x07");
    core.snapshot(&mut seen);
    // Each row may look different now.
    assert_eq!(seen.changed, [0, 1, 2, 3]);
    let colors = seen.colors.clone().unwrap();
    assert_eq!(colors.resolve(Color::Indexed(1)), Rgb::new(16, 32, 48));
    assert_eq!(colors.palette.ansi[1], Rgb::new(16, 32, 48));
    assert_eq!(colors.resolve(Color::Indexed(200)), Rgb::new(64, 80, 96));
    // Another theme keeps them.
    let mut other = palette();
    other.background = Rgb::new(99, 99, 99);
    core.set_palette(other.clone());
    assert_eq!(core.colors().palette.background, other.background);
    assert_eq!(
        core.colors().resolve(Color::Indexed(1)),
        Rgb::new(16, 32, 48)
    );
    core.set_palette(palette());
    for reset in ["\x1bc", "\x1b]104\x07\x1b]110\x07"] {
        let mut core = core_with_colours();
        core.feed(reset.as_bytes());
        assert_eq!(*core.colors(), plain, "{reset:?}");
    }
    let mut again = core_with_colours();
    again.reset_colors();
    assert_eq!(*again.colors(), plain);
    let mut again = core_with_colours();
    again.reset();
    assert_eq!(*again.colors(), plain);

    fn core_with_colours() -> Core {
        with(20, 4, "\x1b]4;1;#102030;200;#405060\x07\x1b]10;#010101\x07")
    }
}

#[test]
fn colour_table() {
    let colors = Colors::new(palette());
    for (index, rgb) in [
        (16, (0, 0, 0)),
        (17, (0, 0, 95)),
        (21, (0, 0, 255)),
        (123, (135, 255, 255)),
        (231, (255, 255, 255)),
        (232, (8, 8, 8)),
        (255, (238, 238, 238)),
    ] {
        assert_eq!(
            colors.resolve(Color::Indexed(index)),
            Rgb::new(rgb.0, rgb.1, rgb.2)
        );
    }
}

#[test]
fn both_screens_by_every_mode() {
    for (enter, leave) in [
        ("47", "47"),
        ("1047", "1047"),
        ("1049", "1049"),
        ("1049", "47"),
        ("47", "1049"),
    ] {
        let mut core = with(20, 4, "main");
        core.feed(format!("\x1b[?{enter}h").as_bytes());
        assert!(core.modes().contains(Modes::ALT_SCREEN));
        assert_eq!(core.text(), "", "{enter}");
        core.feed(b"\x1b[Halt");
        core.feed(format!("\x1b[?{leave}l+").as_bytes());
        assert!(!core.modes().contains(Modes::ALT_SCREEN));
        assert_eq!(core.text(), "main+", "{enter} {leave}");
        core.feed(format!("\x1b[?{enter}h").as_bytes());
        assert_eq!(core.text(), "", "{enter} again");
    }
}

#[test]
fn modes_survive_an_integer() {
    let core = with(20, 4, "\x1b[?1;1000;1006;2004h");
    let modes = core.modes();
    assert_eq!(Modes::from_bits(modes.bits()), modes);
    assert_eq!(
        modes,
        Modes::APP_CURSOR
            | Modes::MOUSE_CLICK
            | Modes::SGR_MOUSE
            | Modes::BRACKETED_PASTE
            | Modes::ALT_SCROLL
    );
    assert_eq!(Modes::from_bits(u32::MAX).bits(), 0xfff);
}

// Size and history.

#[test]
fn sizes_are_limited() {
    let mut core = core(80, 24);
    assert!(core.resize(size(0, 0)));
    assert_eq!(core.size(), (2, 1));
    core.feed("界\r\nab界\r\n".as_bytes());
    assert!(core.resize(size(u16::MAX, u16::MAX)));
    assert_eq!(core.size(), (1_000, 500));
    assert!(!core.resize(size(1_000, 500)));
    assert_eq!(Core::new(size(0, 0), 0, palette()).size(), (2, 1));
}

#[test]
fn history_is_limited() {
    assert_eq!(history_limit(DEFAULT_SCROLLBACK, 80), 10_000);
    assert_eq!(history_limit(DEFAULT_SCROLLBACK, 240), 10_000);
    assert_eq!(history_limit(DEFAULT_SCROLLBACK, 480), 5_000);
    assert_eq!(history_limit(usize::MAX, 20), 100_000);
    assert_eq!(history_bytes(usize::MAX, 240), 57_600_000);
    // Each line needs some memory of its own, which counts if there are many.
    assert_eq!(history_limit(usize::MAX, 24), 94_230);
    for columns in MIN_COLUMNS..=MAX_COLUMNS {
        let lines = history_limit(usize::MAX, columns);
        assert!(history_bytes(usize::MAX, columns) + 48 * lines <= 58_800_000);
    }
    let mut core = Core::new(size(1_000, 5), 100_000, palette());
    core.feed("x\r\n".repeat(5_000).as_bytes());
    assert_eq!(core.scrolled(), (0, 2_400));
    // Narrower: more lines. Wider again: the oldest ones go.
    core.resize(size(100, 5));
    core.feed("x\r\n".repeat(30_000).as_bytes());
    assert_eq!(core.scrolled(), (0, 24_000));
    core.resize(size(1_000, 5));
    assert_eq!(core.scrolled(), (0, 2_400));
    core.set_scrollback(10);
    assert_eq!(core.scrolled(), (0, 10));
    core.set_scrollback(0);
    core.feed(lines(0..50).as_bytes());
    assert_eq!(core.scrolled(), (0, 0));
}

#[test]
fn a_new_width_keeps_what_fits() {
    let first = |core: &mut Core| {
        core.scroll(Scroll::Top);
        let line = core.text().lines().next().unwrap().to_owned();
        core.scroll(Scroll::Bottom);
        line.trim_start_matches('.').parse::<usize>().unwrap()
    };
    // Full lines, so each of them needs two rows at half the width.
    for (rows, other) in [(10, 10), (10, 4), (4, 10)] {
        let mut core = Core::new(size(200, rows), 100_000, palette());
        for n in 0..15_000 {
            core.feed(format!("{n:.>200}\r\n").as_bytes());
        }
        assert_eq!(core.scrolled().1, 12_000);
        let oldest = first(&mut core);
        core.resize(size(100, other));
        let history = core.scrolled().1;
        assert!((23_980..=24_000).contains(&history), "{history}");
        core.resize(size(200, rows));
        let history = core.scrolled().1;
        assert!((11_980..=12_000).contains(&history), "{history}");
        let now = first(&mut core);
        if other > rows {
            // Nothing is lost for the lines that leave the lower screen.
            assert_eq!((history, now), (12_000, oldest));
        }
        assert!((oldest..oldest + 20).contains(&now), "{oldest} {now}");
    }
}

#[test]
fn the_view_stays_while_output_arrives() {
    let mut core = core(20, 5);
    core.feed(lines(0..50).as_bytes());
    core.scroll(Scroll::Lines(20));
    let text = core.text();
    assert!(text.starts_with("line 26\n"), "{text}");
    for output in [
        "more\r\nand more\r\n",
        "\x1b[2;4r\x1b[4;1H\n\n\n\x1b[2S\x1b[r",
        "\x1b[3;1H\x1b[2M\x1b[2L",
        "\x1b[2;4r\x1b[4;1H012345678901234567890123456789\x1b[r",
        // A tab after the last column wraps.
        "\x1b[2;4r\x1b[4;1H01234567890123456789\t\x1b[r",
        "\x1b[?1049h\r\n\r\n\r\n\r\n\r\n\r\nx\x1b[?1049l",
        "\x1b[5;1H\x1b[?1049h",
        "\x1b[?1049l\r\n\r\n",
        "\x1b[2J",
    ] {
        core.feed(output.as_bytes());
        if !core.modes().contains(Modes::ALT_SCREEN) {
            assert_eq!(core.text(), text, "{output:?}");
        }
    }
    core.scroll(Scroll::Bottom);
    assert_eq!(core.scrolled().0, 0);
    core.scroll(Scroll::Page(1));
    assert_eq!(core.scrolled().0, 5);
    core.scroll(Scroll::Page(-1));
    core.scroll(Scroll::Lines(-3));
    assert_eq!(core.scrolled().0, 0);
    core.scroll(Scroll::Top);
    assert!(core.text().starts_with("line 0\n"));
    // Lines at the top that leave the history move the view.
    core.set_scrollback(10);
    assert_eq!(core.scrolled(), (10, 10));
    core.feed(b"\x1b[3J");
    assert_eq!(core.scrolled(), (0, 0));
}

#[test]
fn clear_scrollback_keeps_the_screen() {
    let mut core = core(20, 5);
    core.feed(lines(0..50).as_bytes());
    let screen = core.text();
    core.clear_scrollback();
    assert_eq!((core.scrolled(), core.text()), ((0, 0), screen.clone()));
    core.feed(lines(0..20).as_bytes());
    // The history belongs to the main screen, also while a program covers it.
    core.feed(b"\x1b[?1049h\x1b[Hprogram");
    core.clear_scrollback();
    assert_eq!(core.text(), "program");
    core.feed(b"\x1b[?1049l");
    assert_eq!(core.scrolled(), (0, 0));
    core.feed(lines(0..20).as_bytes());
    assert_eq!(core.scrolled().1, 20);
}

#[test]
fn reset_keeps_the_history() {
    let mut core = core(20, 5);
    core.feed(lines(0..8).as_bytes());
    let modes = "\x1b[31;1m\x1b[2;3r\x1b[?6;1;1000;1003;1004;1006;2004h\x1b[4;20h\x1b=\x1b(0\x1b)0\x0e\
                 \x1b[3g\x1b[?25l\x1b[?7l\x1b[?1007l\x1b[5 q\x1b]0;t\x07\x1b]8;;http://a.example\x07";
    core.feed(modes.as_bytes());
    core.feed(b"\x1b[?1049halt\x1b]0;unfinished");
    core.reset();
    core.feed(b"q\tq\r\nr");
    assert_eq!(core.text(), "q\tq\nr");
    assert_eq!(core.modes(), Modes::ALT_SCROLL);
    assert_eq!(core.take_replies(), b"");
    let view = view(&mut core);
    assert_eq!(
        view.rows[1].cursor.map(|c| c.shape),
        Some(CursorShape::Block)
    );
    assert!(!core.cursor_blinks());
    let slot = &view.rows[0].slots[0];
    assert_eq!((slot.fg, slot.attrs), (Color::Foreground, Attrs::empty()));
    assert_eq!(core.link_at(at(0, 0)), None);
    core.select(Select::All);
    let all = core.selection_text().unwrap();
    assert!(
        all.starts_with("line 0\n") && all.contains("line 7\n"),
        "{all}"
    );
    // The scroll region is gone, and long lines wrap.
    core.feed(b"\x1b[5;1H\r\n\r\n0123456789012345678901234");
    assert!(core.text().ends_with("0123456789012345678901234"));
}

// Selection.

#[test]
fn selects_characters_words_lines_and_blocks() {
    let mut core = with(
        20,
        6,
        "one /usr/lib-x:12 b \n\"quoted\",│bar│\nab界cd\n0123456789012345678901234\n\tt  x",
    );
    let characters = Kind::Characters;
    assert_eq!(select(&mut core, characters, at(0, 0), at(2, 0)), "on");
    assert_eq!(select(&mut core, characters, at(0, 0), right(2, 0)), "one");
    assert_eq!(
        select(&mut core, characters, right(0, 0), right(2, 0)),
        "ne"
    );
    assert_eq!(select(&mut core, characters, right(2, 0), at(0, 0)), "one");
    assert_eq!(select(&mut core, characters, at(1, 0), at(1, 0)), "");
    assert!(!core.has_selection());
    assert_eq!(
        select(&mut core, characters, at(18, 0), right(3, 1)),
        "b\n\"quo"
    );
    // Both halves of a wide character are one.
    assert_eq!(select(&mut core, characters, at(3, 2), right(4, 2)), "界c");
    assert_eq!(select(&mut core, characters, at(1, 2), right(2, 2)), "b界");
    assert_eq!(
        select(&mut core, characters, at(0, 5), right(19, 5)),
        "\tt  x"
    );
    let words = Kind::Words;
    assert_eq!(
        select(&mut core, words, at(6, 0), at(6, 0)),
        "/usr/lib-x:12"
    );
    assert_eq!(select(&mut core, words, at(3, 1), at(3, 1)), "quoted");
    assert_eq!(select(&mut core, words, at(11, 1), at(11, 1)), "bar");
    assert_eq!(
        select(&mut core, words, at(1, 0), at(6, 0)),
        "one /usr/lib-x:12"
    );
    // Wrapped lines are one word and one line.
    let long = "0123456789012345678901234";
    assert_eq!(select(&mut core, words, at(1, 4), at(1, 4)), long);
    assert_eq!(select(&mut core, Kind::Lines, at(1, 4), at(1, 4)), long);
    assert_eq!(
        select(&mut core, Kind::Lines, at(1, 0), at(1, 1)),
        "one /usr/lib-x:12 b\n\"quoted\",│bar│"
    );
    assert_eq!(
        select(&mut core, Kind::Block, at(1, 0), right(2, 3)),
        "ne\nqu\nb界\n12"
    );
    assert_eq!(
        select(&mut core, Kind::Block, right(2, 3), at(1, 0)),
        "ne\nqu\nb界\n12"
    );
    core.select(Select::Start {
        at: at(0, 0),
        kind: characters,
    });
    core.select(Select::Extend { at: right(0, 0) });
    assert_eq!(marked(&mut core, Marks::SELECTED), [(0, 0)]);
    // Both halves are drawn as selected.
    select(&mut core, characters, at(3, 2), right(3, 2));
    assert_eq!(marked(&mut core, Marks::SELECTED), [(2, 2), (3, 2)]);
    core.select(Select::Clear);
    assert_eq!(core.selection_text(), None);
    assert_eq!(marked(&mut core, Marks::SELECTED), []);
    // Positions outside of the grid are moved into it.
    assert_eq!(select(&mut core, characters, at(16, 0), at(500, 0)), "2 b");
}

#[test]
fn trailing_spaces_are_not_copied() {
    let mut core = with(20, 6, "a   \n\x1b[44mb   \x1b[0m\nc");
    core.select(Select::All);
    assert_eq!(core.selection_text().unwrap(), "a\nb\nc\n\n\n");
    // Spaces at the end of a wrapped row belong to the line.
    let mut core = with(10, 6, "0123456   x");
    core.select(Select::All);
    assert!(core.selection_text().unwrap().starts_with("0123456   x\n"));
}

#[test]
fn a_selection_follows_its_text() {
    for scrollback in [10, 100, 10_000] {
        for kind in [Kind::Characters, Kind::Words, Kind::Lines] {
            let mut core = Core::new(size(20, 5), scrollback, palette());
            core.feed(lines(0..200).as_bytes());
            let text = select(&mut core, kind, at(0, 1), right(5, 1));
            assert!(text.starts_with("line 1"), "{text}");
            // Into the history, one line or many at a time.
            for output in ["\r\n", "a\r\nb\r\n", "\x1b[H\x1b[2S", "c"] {
                core.feed(output.as_bytes());
                assert_eq!(
                    core.selection_text().as_ref(),
                    Some(&text),
                    "{kind:?} {output:?}"
                );
            }
            // Out of the history.
            core.feed(lines(0..12_000).as_bytes());
            assert_eq!(core.selection_text(), None, "{kind:?}");
        }
    }
    // Partly out of the history.
    let mut core = Core::new(size(20, 5), 10, palette());
    core.feed(lines(0..50).as_bytes());
    core.select(Select::All);
    core.feed(b"\n\n\n");
    let text = core.selection_text().unwrap();
    assert!(text.starts_with("line 39\n"), "{text}");
}

#[test]
fn a_selection_ends_when_its_text_changes() {
    let fresh = || {
        let mut core = with(20, 5, "one two\nthree\nfour");
        assert_eq!(select(&mut core, Kind::Words, at(5, 0), at(5, 0)), "two");
        core
    };
    for (output, kept) in [
        ("\x1b[1;5Hx", false),
        ("\x1b[1;5Ht", true),
        ("\x1b[1;1Hx", true),
        ("\x1b[1;8Hy", true),
        ("\x1b[2;1Hx", true),
        ("\x1b[1;1H\x1b[K", false),
        ("\x1b[2K", true),
        ("\x1b[1;1H\x1b[P", false),
        ("\x1b[1;1H\x1b[L", true),
        ("\x1b[1;6H\u{301}", false),
        ("\x1b[2J", false),
        ("\x1b[?1049h", false),
        ("\x1b[31m\x07\x1b[6n", true),
        ("\x1bc", false),
    ] {
        let mut core = fresh();
        core.feed(output.as_bytes());
        assert_eq!(core.has_selection(), kept, "{output:?}");
        assert_eq!(
            !marked(&mut core, Marks::SELECTED).is_empty(),
            kept,
            "{output:?}"
        );
    }
    let mut core = fresh();
    core.resize(size(20, 4));
    assert!(!core.has_selection());
    let mut core = fresh();
    core.resize(size(20, 5));
    assert!(core.has_selection());
}

#[test]
fn select_all_has_the_history() {
    let mut core = core(20, 5);
    core.feed(lines(0..50).as_bytes());
    core.select(Select::All);
    assert_eq!(
        core.selection_text().unwrap(),
        lines(0..50).replace('\r', "")
    );
}

// Text.

#[test]
fn text_of_the_view() {
    let mut core = with(10, 5, "0123456789abc\n  two  \n\n");
    assert_eq!(core.text(), "0123456789abc\n  two");
    assert_eq!(core.cursor_line(), "");
    core.feed("\x1b[3;1H界e\u{301}".as_bytes());
    assert_eq!(core.cursor_line(), "界e\u{301}wo");
    assert_eq!(core.cursor_position(), (3, 2));
    core.feed(b"\x1b[5;1H\r\n\r\n");
    core.scroll(Scroll::Lines(1));
    assert_eq!(core.text(), "abc\n界e\u{301}wo");
}

// Search.

#[test]
fn finds_text_on_the_screen() {
    let mut core = with(20, 6, "Foo foo\nfoofoo\nbar\nstraße STRASSE\n界foo");
    core.find("foo", false, Step::Next);
    find_all(&mut core);
    // It starts with the last one, near the prompt.
    assert_eq!(core.found(), Some((5, 5)));
    assert_eq!(core.selection_text().unwrap(), "foo");
    assert_eq!(marked(&mut core, Marks::CURRENT), [(2, 4), (3, 4), (4, 4)]);
    assert_eq!(marked(&mut core, Marks::MATCH).len(), 15);
    for (step, index) in [
        (Step::Next, 1),
        (Step::Next, 2),
        (Step::Previous, 1),
        (Step::Previous, 5),
        (Step::Previous, 4),
        (Step::Previous, 3),
    ] {
        core.find("foo", false, step);
        find_all(&mut core);
        assert_eq!(core.found(), Some((index, 5)), "{step:?}");
    }
    assert_eq!(marked(&mut core, Marks::CURRENT), [(0, 1), (1, 1), (2, 1)]);
    for (text, case, count) in [
        ("Foo", false, 1),
        ("foo", true, 4),
        ("FOO", false, 0),
        ("STRASSE", false, 1),
        ("ße", false, 1),
        ("界", false, 1),
        ("界f", false, 1),
        ("o f", false, 1),
        ("foo\nfoo", false, 0),
        ("foofoo", false, 1),
    ] {
        core.find(text, case, Step::Next);
        find_all(&mut core);
        assert_eq!(core.found().unwrap().1, count, "{text}");
        assert_eq!(core.has_selection(), count > 0, "{text}");
    }
    // Closing keeps the match selected, but nothing marked.
    core.find("bar", false, Step::Next);
    core.find_end();
    assert_eq!(core.found(), None);
    assert_eq!(core.selection_text().unwrap(), "bar");
    assert_eq!(marked(&mut core, Marks::MATCH), []);
    core.find("bar", false, Step::Next);
    core.find("", false, Step::Next);
    assert_eq!((core.found(), core.has_selection()), (None, false));
    assert!(!core.find_more());
}

#[test]
fn wrapped_lines_are_searched_as_one() {
    let mut core = core(10, 4);
    core.feed("01234567界needle 界 xxneedle\r\n".as_bytes());
    core.feed(lines(0..30).as_bytes());
    core.find("needle", false, Step::Next);
    find_all(&mut core);
    assert_eq!(core.found(), Some((2, 2)));
    assert_eq!(core.selection_text().unwrap(), "needle");
    core.find("needle", false, Step::Previous);
    // The view moved to it.
    assert!(core.text().contains("01234567界needle"));
    assert_eq!(marked(&mut core, Marks::CURRENT).len(), 6);
    core.find("界n", false, Step::Next);
    find_all(&mut core);
    assert_eq!(core.found(), Some((1, 1)));
}

#[test]
fn finds_text_in_a_long_history() {
    let mut core = core(20, 5);
    core.feed(lines(0..9_000).as_bytes());
    core.find("line 1234", false, Step::Next);
    assert_eq!(core.found(), Some((0, 0)));
    let mut steps = 1;
    while core.find_more() {
        steps += 1;
    }
    // A limited part at a time.
    assert!((8..=11).contains(&steps), "{steps}");
    assert_eq!(core.found(), Some((1, 1)));
    assert!(core.text().contains("line 1234"));
    core.find("line 8", false, Step::Next);
    find_all(&mut core);
    // 8, 80 to 89, 800 to 899 and 8000 to 8999, looking from line 1234.
    assert_eq!(core.found(), Some((111, 1_111)));
    core.find("line 8", false, Step::Next);
    assert_eq!(core.found(), Some((112, 1_111)));
    assert!(core.text().contains("line 8000"));
}

/// Longer than the part of a line that is looked at as one.
#[test]
fn very_long_lines_are_searched_once() {
    let dashes = |count| "-".repeat(count) + "ab c";
    for (columns, unit, needle, count) in [
        (80, dashes(317), "ab c", 500),
        (80, dashes(21), "ab c", 6_667),
        (7, dashes(11), "ab c", 2_000),
        // Blanks that are not at the end of the line belong to it.
        (80, format!("ab{:238}", ""), "ab  ", 1_500),
    ] {
        // No two matches are at the same place in a row, so some cross its end.
        let line = unit.repeat(count) + ".";
        let mut fresh = core(columns, 24);
        fresh.feed(line.as_bytes());
        fresh.find(needle, false, Step::Next);
        find_all(&mut fresh);
        assert_eq!(fresh.found(), Some((count, count)));

        let mut followed = core(columns, 24);
        followed.find(needle, false, Step::Next);
        for piece in line.as_bytes().chunks(3_001) {
            followed.feed(piece);
            followed.find_more();
        }
        find_all(&mut followed);
        assert_eq!(followed.found().unwrap().1, count);
        // Every match has its number.
        for number in (1..count).rev().take(1_200) {
            fresh.find(needle, false, Step::Previous);
            assert_eq!(fresh.found(), Some((number, count)));
        }
        fresh.find_end();
        fresh.scroll(Scroll::Bottom);
        followed.find_end();
        followed.scroll(Scroll::Bottom);
        assert_eq!(fresh.text(), followed.text());
    }
}

#[test]
fn matches_follow_the_output() {
    for scrollback in [30, 10_000] {
        let mut core = Core::new(size(20, 5), scrollback, palette());
        core.feed(lines(0..100).as_bytes());
        core.feed(b"needle a\r\n");
        core.find("needle", false, Step::Next);
        find_all(&mut core);
        assert_eq!(core.found(), Some((1, 1)));
        for i in 0..20 {
            core.feed(format!("text {i}\r\n").as_bytes());
            core.find_more();
            assert_eq!(core.found(), Some((1, 1)), "{scrollback} {i}");
            assert_eq!(core.selection_text().unwrap(), "needle");
        }
        core.feed(b"needle b");
        find_all(&mut core);
        assert_eq!(core.found(), Some((1, 2)));
        core.find("needle", false, Step::Next);
        assert_eq!(core.found(), Some((2, 2)));
        // It disappears from the screen.
        core.feed(b"\r\x1b[K");
        find_all(&mut core);
        assert_eq!(core.found(), Some((0, 1)));
        core.feed(lines(0..40).as_bytes());
        find_all(&mut core);
        let left = usize::from(scrollback > 30);
        assert_eq!(core.found(), Some((0, left)), "{scrollback}");
        // More output at once than the history has lines.
        core.feed(b"needle c\r\n");
        core.feed(lines(0..12_000).as_bytes());
        find_all(&mut core);
        assert_eq!(core.found(), Some((0, 0)));
        core.feed(b"needle d\r\n");
        core.resize(size(30, 5));
        find_all(&mut core);
        assert_eq!(core.found().unwrap().1, 1);
        // The other screen has other text.
        core.feed(b"\x1b[?1049hneedle needle");
        find_all(&mut core);
        assert_eq!(core.found().unwrap().1, 2);
        core.feed(b"\x1b[?1049l");
        find_all(&mut core);
        assert_eq!(core.found().unwrap().1, 1);
    }
}

// Links.

#[test]
fn links_in_text() {
    let mut core = with(
        20,
        6,
        "see (https://a.example/wrapped/path), ok\nhttps://user@b.example/ü x\nfile:///etc/passwd",
    );
    let link = core.link_at(at(6, 0)).unwrap();
    assert_eq!(link.address, "https://a.example/wrapped/path");
    assert_eq!(&link.address[link.host_range.clone()], "a.example");
    assert_eq!((link.has_user, link.shown.clone()), (false, None));
    assert_eq!(core.link_at(at(3, 1)), Some(link));
    for outside in [
        at(4, 0),
        at(0, 0),
        at(15, 1),
        at(3, 5),
        at(99, 0),
        at(0, 99),
    ] {
        assert_eq!(core.link_at(outside), None, "{outside:?}");
    }
    let last = core.last_link().unwrap();
    assert_eq!((last.host.as_str(), last.has_user), ("b.example", true));
    core.hover(Some(at(6, 0)));
    let expected: Vec<_> = (5..20)
        .map(|x| (x, 0))
        .chain((0..15).map(|x| (x, 1)))
        .collect();
    assert_eq!(marked(&mut core, Marks::LINK), expected);
    core.hover(None);
    assert_eq!(marked(&mut core, Marks::LINK), []);
}

#[test]
fn links_of_the_program() {
    let osc = |address: &str, text: &str| format!("\x1b]8;;{address}\x07{text}\x1b]8;;\x07 ");
    let mut core = with(
        60,
        6,
        &(osc("https://evil.example/", "https://bank.example")
            + &osc("https://a.example/x", "docs")
            + "\n"
            + &osc("file:///etc/passwd", "local")
            + &osc("javascript:alert(1)", "script")
            + &osc("https://a.example/\u{202e}x", "hidden")
            + &osc(&format!("https://a.example/{}", "x".repeat(2_100)), "long")
            + &osc("HTTP://A.example", "last")),
    );
    let bank = core.link_at(at(3, 0)).unwrap();
    assert_eq!(bank.host, "evil.example");
    assert_eq!(bank.shown.as_deref(), Some("https://bank.example"));
    let docs = core.link_at(at(22, 0)).unwrap();
    assert_eq!(
        (docs.address.as_str(), docs.shown),
        ("https://a.example/x", None)
    );
    for column in [0, 7, 14, 21] {
        assert_eq!(core.link_at(at(column, 1)), None, "{column}");
    }
    assert_eq!(core.last_link().unwrap().address, "http://a.example");
    // Moving the pointer marks the whole link and only it.
    assert_eq!(core.hover(Some(at(22, 0))).unwrap().host, "a.example");
    assert_eq!(
        marked(&mut core, Marks::LINK),
        [(21, 0), (22, 0), (23, 0), (24, 0)]
    );
    // The link under the pointer changes without a movement.
    core.feed(b"\x1b[H\x1b[2K");
    assert_eq!(marked(&mut core, Marks::LINK), []);
}

#[test]
fn links_in_the_history() {
    let mut core = with(20, 4, "https://a.example/one\n");
    core.feed(lines(0..20).as_bytes());
    assert_eq!(core.last_link(), None);
    core.scroll(Scroll::Top);
    assert_eq!(
        core.link_at(at(0, 1)).unwrap().address,
        "https://a.example/one"
    );
    // Scrolled so that only its end is visible.
    core.scroll(Scroll::Lines(-1));
    assert_eq!(
        core.link_at(at(0, 0)).unwrap().address,
        "https://a.example/one"
    );
}

// Frames: work, not time.

#[test]
fn only_changed_rows_are_reported() {
    let mut core = with(20, 5, "one\ntwo\nthree");
    let mut seen = view(&mut core);
    assert_eq!(seen.changed.len(), 5);
    assert!(!core.is_dirty());
    let mut changed = |core: &mut Core| {
        core.snapshot(&mut seen);
        seen.changed.clone()
    };
    assert_eq!(changed(&mut core), []);
    core.feed(b"x");
    assert!(core.is_dirty());
    assert_eq!(changed(&mut core), [2]);
    core.feed(b"\r\n");
    assert_eq!(changed(&mut core), [2, 3]);
    core.feed(b"\x1b[1;1Hy");
    assert_eq!(changed(&mut core), [0, 3]);
    // Programs repaint the same again and again.
    core.feed(b"\x1b[2J\x1b[Hyne\r\ntwo\r\nthreex\x1b[1;2H");
    assert_eq!(changed(&mut core), []);
    core.set_focus(false);
    assert_eq!(changed(&mut core), [0]);
    core.set_cursor_on(false);
    assert_eq!(changed(&mut core), [0]);
    core.set_cursor_on(false);
    assert_eq!(changed(&mut core), []);
    select(&mut core, Kind::Words, at(0, 2), at(0, 2));
    assert_eq!(changed(&mut core), [2]);
    core.find("two", false, Step::Next);
    assert_eq!(changed(&mut core), [1, 2]);
    core.find("", false, Step::Next);
    assert_eq!(changed(&mut core), [1]);
    core.resize(size(20, 6));
    assert_eq!(changed(&mut core).len(), 6);
    // A new view is complete, and the old one can still be used.
    assert_eq!(view(&mut core).changed.len(), 6);
    assert_eq!(changed(&mut core), []);
}

/// The end of a wrapped match or link can change without its first row.
#[test]
fn marks_change_in_rows_that_did_not() {
    for hover in [true, false] {
        let mut core = with(10, 4, "https://a.example/needle\n");
        if hover {
            core.hover(Some(at(0, 0)));
        } else {
            core.find("a.example/need", false, Step::Next);
            // A selection would make it look at every row.
            core.select(Select::Clear);
        }
        let mut seen = view(&mut core);
        core.feed(b"\x1b[2;1H ");
        core.snapshot(&mut seen);
        assert_eq!(seen.changed[..2], [0, 1], "{hover}");
        assert!(seen.rows == view(&mut core).rows);
    }
}

#[test]
fn the_cursor() {
    let mut core = with(20, 5, "a");
    let cursor = |core: &mut Core| view(core).rows.iter().find_map(|row| row.cursor);
    let block = Cursor {
        column: 1,
        shape: CursorShape::Block,
        wide: false,
    };
    assert_eq!(cursor(&mut core), Some(block));
    for (style, shape, blinks) in [
        (1, CursorShape::Block, true),
        (2, CursorShape::Block, false),
        (3, CursorShape::Underline, true),
        (4, CursorShape::Underline, false),
        (5, CursorShape::Bar, true),
        (6, CursorShape::Bar, false),
        (0, CursorShape::Block, false),
    ] {
        core.feed(format!("\x1b[{style} q").as_bytes());
        assert_eq!(
            cursor(&mut core),
            Some(Cursor { shape, ..block }),
            "{style}"
        );
        assert_eq!(core.cursor_blinks(), blinks, "{style}");
    }
    core.set_focus(false);
    assert_eq!(cursor(&mut core).unwrap().shape, CursorShape::Hollow);
    core.set_focus(true);
    core.feed("\x1b[1 q\r界\x1b[D".as_bytes());
    let wide = cursor(&mut core).unwrap();
    assert_eq!((wide.column, wide.wide), (0, true));
    core.set_cursor_on(false);
    assert_eq!((cursor(&mut core), core.cursor_blinks()), (None, true));
    core.set_cursor_on(true);
    core.feed(b"\x1b[?25l");
    assert_eq!((cursor(&mut core), core.cursor_blinks()), (None, false));
    core.feed(b"\x1b[?25h");
    core.feed(lines(0..10).as_bytes());
    core.scroll(Scroll::Lines(1));
    assert_eq!(cursor(&mut core), None);
    core.scroll(Scroll::Bottom);
    assert!(cursor(&mut core).is_some());
    // Also if its line can still be seen.
    core.feed(b"\x1b[H\x1b[1 q");
    core.scroll(Scroll::Lines(1));
    assert_eq!((cursor(&mut core), core.cursor_blinks()), (None, false));
    core.scroll(Scroll::Bottom);
    assert!(cursor(&mut core).is_some() && core.cursor_blinks());
}
