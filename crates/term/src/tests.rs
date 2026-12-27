//! Tests that need the inside: comparison with the bare terminal, limits and time.
use super::*;
use crate::{
    Rgba,
    guard::{ALT_EXTRAS, MAIN_EXTRAS},
    search::MAX_MATCHES,
};
use alacritty_terminal::{
    Term as CoreTerm,
    event::{Event, EventListener, WindowSize},
    vte::ansi::Rgb as VteRgb,
};
use std::{
    fmt::Write,
    path::Path,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};

fn palette() -> Palette {
    let grey = |n| Rgb::new(n, n, n);
    Palette {
        background: grey(1),
        foreground: grey(2),
        cursor: grey(3),
        cursor_text: grey(4),
        selection: Rgba::default(),
        selection_text: grey(6),
        matched: Rgba::default(),
        match_line: grey(8),
        match_current: grey(9),
        match_current_text: grey(10),
        ansi: std::array::from_fn(|i| grey(20 + i as u8)),
    }
}

fn core(columns: u16, rows: u16, scrollback: usize) -> Core {
    let size = Size {
        columns,
        rows,
        cell: (8, 17),
    };
    Core::new(size, scrollback, palette())
}

/// Answers like the guard, but without any policy.
#[derive(Clone, Default)]
struct Bare(Arc<Mutex<String>>, Arc<AtomicBool>);

impl EventListener for Bare {
    fn send_event(&self, event: Event) {
        let reply = match event {
            // The version is replaced by the guard.
            Event::PtyWrite(reply) => reply.replace("\x1b[>0;2600;1c", "\x1b[>0;276;0c"),
            Event::ColorRequest(index, reply) => {
                let colors = Colors::new(palette());
                let Rgb { r, g, b } = match index {
                    0..=255 => colors.resolve(Color::Indexed(index as u8)),
                    256 => palette().foreground,
                    257 => palette().background,
                    _ => palette().cursor,
                };
                reply(VteRgb { r, g, b })
            }
            Event::TextAreaSizeRequest(reply) => reply(WindowSize {
                num_lines: 10,
                num_cols: 40,
                cell_width: 8,
                cell_height: 17,
            }),
            Event::Bell => {
                self.1.store(true, Ordering::Relaxed);
                return;
            }
            _ => return,
        };
        self.0.lock().unwrap().push_str(&reply);
    }
}

/// Everything that a program can change in the terminal itself.
fn state<T>(term: &CoreTerm<T>) -> String {
    let grid = term.grid();
    let mut out = format!(
        "{:?} {:?} {:?} {:?} {} {:?} {:?} {:?}\n",
        term.mode(),
        term.cursor_style(),
        grid.cursor.point,
        grid.saved_cursor.point,
        grid.cursor.input_needs_wrap,
        grid.cursor.template.flags,
        (grid.cursor.template.fg, grid.cursor.template.bg),
        (0..269).map(|i| term.colors()[i]).collect::<Vec<_>>(),
    );
    for line in grid.topmost_line().0..=grid.bottommost_line().0 {
        for cell in &grid[CoreLine(line)] {
            let _ = write!(
                out,
                "{:?}{:?}{:?}{:?}{:?}{:?}{:?};",
                cell.c,
                cell.zerowidth().unwrap_or_default(),
                cell.fg,
                cell.bg,
                cell.flags,
                cell.underline_color(),
                cell.hyperlink().map(|link| link.uri().to_owned()),
            );
        }
        out.push('\n');
    }
    out
}

fn bare_term(columns: usize, rows: usize, input: &[u8]) -> (CoreTerm<Bare>, Bare) {
    let listener = Bare::default();
    let grid = Grid { columns, rows };
    let mut term = CoreTerm::new(config(1_000), &grid, listener.clone());
    let mut processor: Processor<StdSyncHandler> = Processor::new();
    // Whole: vte 0.15 can lose characters after one that is cut between two pieces.
    processor.advance(&mut term, input);
    processor.stop_sync(&mut term);
    (term, listener)
}

fn bare(input: &[u8]) -> (String, String) {
    let (term, listener) = bare_term(40, 10, input);
    let mut replies = listener.0.lock().unwrap().clone();
    if listener.1.load(Ordering::Relaxed) {
        replies.push_str("bell");
    }
    (state(&term), replies)
}

fn guarded(input: &[u8]) -> (String, String) {
    let mut core = core(40, 10, 1_000);
    core.feed(input);
    core.stop_sync();
    let mut replies = String::from_utf8(core.take_replies()).unwrap();
    if core.take_bell() {
        replies.push_str("bell");
    }
    (state(&core.term), replies)
}

#[test]
fn guard_changes_nothing_that_it_should_not() {
    let folder = Path::new(env!("CARGO_MANIFEST_DIR")).join("testdata");
    let mut compared = 0;
    for file in std::fs::read_dir(folder).unwrap() {
        let path = file.unwrap().path();
        let name = path.file_stem().unwrap().to_str().unwrap();
        // These test what the guard does differently.
        if path.extension().unwrap() != "vt"
            || ["alternate", "combining", "links", "reset"].contains(&name)
        {
            continue;
        }
        let input = std::fs::read(&path).unwrap();
        assert!(guarded(&input) == bare(&input), "{name}");
        compared += 1;
    }
    assert!(compared > 10);
}

/// The trait has empty defaults, so a method that is not passed on is silent. Each
/// one is called here in a state in which it changes something.
#[test]
fn every_call_reaches_the_terminal() {
    let calls: &[(&str, &str)] = &[
        ("input", "abc"),
        ("set_cursor_style", "\x1b[3 q"),
        ("set_cursor_shape", "\x1b]50;CursorShape=1\x07"),
        ("goto", "\x1b[2;3H"),
        ("goto_line", "\x1b[2d"),
        ("goto_col", "\x1b[2G"),
        ("insert_blank", "\x1b[H\x1b[2@"),
        ("move_up", "\x1b[2A"),
        ("move_down", "\x1b[H\x1b[2B"),
        ("identify_terminal", "\x1b[c"),
        ("identify_terminal secondary", "\x1b[>c"),
        ("device_status", "\x1b[6n"),
        ("device_status ready", "\x1b[5n"),
        ("move_forward", "\x1b[2C"),
        ("move_backward", "\x1b[2D"),
        ("move_down_and_cr", "\x1b[3;3H\x1b[2E"),
        ("move_up_and_cr", "\x1b[2F"),
        ("put_tab", "\x1b[H\x1b[2K\t"),
        ("backspace", "\x08"),
        ("carriage_return", "\r"),
        ("linefeed", "\n"),
        ("bell", "\x07"),
        ("set_horizontal_tabstop", "\x1b[3G\x1bH"),
        ("scroll_up", "\x1b[2S"),
        ("scroll_down", "\x1b[2T"),
        ("insert_blank_lines", "\x1b[2L"),
        ("delete_lines", "\x1b[2;1H\x1b[2M"),
        ("erase_chars", "\x1b[H\x1b[2X"),
        ("delete_chars", "\x1b[H\x1b[2P"),
        ("move_backward_tabs", "\x1b[2Z"),
        ("move_forward_tabs", "\x1b[2I"),
        ("save_cursor_position", "\x1b7"),
        ("restore_cursor_position", "\x1b8"),
        ("clear_line", "\x1b[2K"),
        ("clear_screen", "\x1b[2J"),
        ("clear_screen saved", "\x1b[3J"),
        ("clear_tabs", "\x1b[3g"),
        // The colours are reset by the guard only.
        ("reset_state", "\x1b]104\x07\x1bc"),
        ("reverse_index", "\x1bM"),
        ("terminal_attribute", "\x1b[1;31m"),
        ("set_mode", "\x1b[4h"),
        ("unset_mode", "\x1b[20l"),
        ("report_mode", "\x1b[4$p"),
        ("set_private_mode", "\x1b[?1h"),
        ("unset_private_mode", "\x1b[?25l"),
        ("report_private_mode", "\x1b[?25$p"),
        ("set_scrolling_region", "\x1b[2;4r"),
        ("set_keypad_application_mode", "\x1b="),
        ("unset_keypad_application_mode", "\x1b=\x1b>"),
        ("set_active_charset", "\x0f"),
        ("configure_charset", "\x1b)B"),
        ("set_color", "\x1b]4;1;#010203\x07"),
        ("dynamic_color_sequence", "\x1b]4;1;?\x07\x1b]12;?\x07"),
        ("reset_color", "\x1b]104;2\x07"),
        ("decaln", "\x1b#8"),
        ("text_area_size_pixels", "\x1b[14t"),
        ("text_area_size_chars", "\x1b[18t"),
        ("set_hyperlink", "\x1b]8;;http://a.example\x07x\x1b]8;;\x07"),
    ];
    // History, modes and text, so that each call finds something to change.
    let before: String = (0..14).map(|i| format!("line {i}\r\n")).collect::<String>()
        + "\x1b[5;5H\x1b7\x1b[7;9H\x1b[20h\x1b)0\x0e\x1b]4;2;#040506\x07qqq";
    // Shows tab stops, character sets, the region and insert mode.
    let after = "q\tq\x1b[9;1H\n\nq\x1b[1;1Hi";
    for (name, call) in calls {
        let with = format!("{before}{call}{after}");
        assert!(guarded(with.as_bytes()) == bare(with.as_bytes()), "{name}");
        let without = format!("{before}{after}");
        let cursor_only = format!("{before}{call}");
        assert!(
            bare(with.as_bytes()) != bare(without.as_bytes())
                || bare(cursor_only.as_bytes()) != bare(before.as_bytes())
                // Switches the mode on first, so nothing is left.
                || name.starts_with("unset_keypad"),
            "{name} has no effect here"
        );
    }
}

// OSC strings.

fn limited(bytes: &[u8], piece: usize) -> Vec<u8> {
    let mut limit = OscLimit::default();
    let mut out = Vec::new();
    for piece in bytes.chunks(piece) {
        limit.feed(piece, |bytes| out.extend_from_slice(bytes));
    }
    out
}

/// Longest run that the parser would keep as an OSC string.
fn longest_osc(bytes: &[u8]) -> usize {
    #[derive(Default)]
    struct Longest(usize);
    impl alacritty_terminal::vte::Perform for Longest {
        fn osc_dispatch(&mut self, params: &[&[u8]], _: bool) {
            self.0 = self.0.max(params.iter().map(|p| p.len() + 1).sum());
        }
    }
    let mut longest = Longest::default();
    let mut parser = alacritty_terminal::vte::Parser::new();
    parser.advance(&mut longest, bytes);
    parser.advance(&mut longest, b"\x18");
    longest.0
}

#[test]
fn osc_strings_are_cut() {
    let long = "a".repeat(20_000);
    for start in [
        "\x1b]0;",
        // The parser still waits for the `]` after these.
        "\x1b\0]0;",
        "\x1b\x7f]0;",
        "\x1b\u{e9}]0;",
        "\x1b\x1b]0;",
        "\x1b[12\x1b]0;",
        "\x1bPq\x1b]0;",
        "\x1b]8;;http://x\x1b]0;",
        "\x1b(\x1b]0;",
    ] {
        for end in ["\x07", "\x1b\\", "\x18", "\x1a", ""] {
            for piece in [1, 7, 4_096, 32_768] {
                let input = format!("{start}{long}{end}after");
                let out = limited(input.as_bytes(), piece);
                assert!(longest_osc(input.as_bytes()) > 19_000, "{start:?}");
                assert!(
                    longest_osc(&out) <= 8 * 1024 + 2,
                    "{start:?} {end:?} {piece}"
                );
                assert!(out.len() < 9_000);
                assert_eq!(
                    out.ends_with(b"after"),
                    !end.is_empty(),
                    "{start:?} {end:?}"
                );
            }
        }
    }
}

#[test]
fn everything_else_passes_the_limit_unchanged() {
    let text = "plain text ".repeat(3_000);
    for input in [
        format!("\x1b]0;{}\x07", "a".repeat(8 * 1024 - 2)),
        format!("\x1b]0;x\x1a{text}"),
        format!("\x1b]0;x\x18{text}"),
        format!("\x1b]0;x\x07{text}"),
        format!("\x1b]0;x\x1b\\{text}"),
        format!("\x1b(]{text}"),
        format!("\x1b[0]{text}"),
        format!("\x1b\x18]{text}"),
        format!("]{text}\x1b"),
    ] {
        for piece in [1, 7, 8_192, 32_768] {
            assert!(
                limited(input.as_bytes(), piece) == input.as_bytes(),
                "{:?}",
                &input[..9]
            );
        }
    }
}

#[test]
fn a_cut_address_is_not_a_link() {
    // The limit would leave a valid but shorter address.
    let mut core = core(40, 10, 0);
    let id = "i".repeat(8 * 1024 - 30);
    core.feed(format!("\x1b]8;id={id};https://a.example/{}\x07x", "p".repeat(500)).as_bytes());
    assert!(
        core.term.grid()[CoreLine(0)][Column(0)]
            .hyperlink()
            .is_none()
    );
}

// Limits of memory and time.

#[test]
fn combining_marks_are_limited_for_each_cell() {
    let mut core = core(20, 4, 0);
    core.feed(format!("a{}", "\u{301}".repeat(1_000)).as_bytes());
    let marks = |core: &Core, column| {
        let cell = &core.term.grid()[CoreLine(0)][Column(column)];
        cell.zerowidth().map_or(0, <[char]>::len)
    };
    assert_eq!(marks(&core, 0), 8);
    // Coming back to the cell does not start a new count.
    core.feed(b"\r\x1b[C");
    for _ in 0..100 {
        core.feed("b\x1b[D\u{301}\u{301}\u{301}".as_bytes());
    }
    assert_eq!(marks(&core, 0), 8);
    core.feed(format!("\x1b[4G界{}", "\u{301}".repeat(100)).as_bytes());
    assert_eq!(marks(&core, 3), 8);
    // At the last column the cursor stays on the cell.
    core.feed(format!("\x1b[20Gz{}", "\u{301}".repeat(100)).as_bytes());
    assert_eq!(marks(&core, 19), 8);
    // No character is overlooked, for example the soft hyphen, U+00AD.
    let mut joined = 0;
    for c in '\u{80}'..=char::MAX {
        core.feed(format!("\x1b[2J\x1b[Ha{}", String::from(c).repeat(12)).as_bytes());
        let most = (0..20).map(|column| marks(&core, column)).max().unwrap();
        assert!(most <= 8, "{c:?}: {most}");
        joined += usize::from(most > 0);
    }
    assert!(joined > 1_000, "{joined}");
}

fn link_bytes(core: &Core) -> usize {
    let grid = core.term.grid();
    let mut seen = std::collections::HashMap::new();
    for line in grid.topmost_line().0..=grid.bottommost_line().0 {
        for cell in &grid[CoreLine(line)] {
            if let Some(link) = cell.hyperlink() {
                seen.insert(link.uri().as_ptr() as usize, link.uri().len());
            }
        }
    }
    seen.values().sum()
}

#[test]
fn link_addresses_have_a_budget() {
    let mut core = core(20, 4, 100_000);
    let address = "x".repeat(2_000);
    let flood = |core: &mut Core, count: usize| {
        let mut most = 0;
        for n in 0..count {
            core.feed(
                format!("\x1b]8;;http://a.example/{n}{address}\x07link\x1b]8;;\x07\r\n").as_bytes(),
            );
            if n % 2_000 == 0 {
                most = most.max(link_bytes(core));
            }
        }
        most.max(link_bytes(core))
    };
    // 40 MB of addresses, all of which would stay in the history.
    let most = flood(&mut core, 20_000);
    assert!((4 << 20..=MAIN_EXTRAS).contains(&most), "{most}");
    // The text is there, only the links are missing.
    core.feed(b"end");
    assert!(core.text().ends_with("link\nend"));
    // Once the old lines are gone there is room again.
    core.clear_scrollback();
    core.feed(b"\x1b[2J\x1b[3J");
    flood(&mut core, 2_000);
    assert!(link_bytes(&core) > 3_000_000);

    // Also when the program clears them.
    flood(&mut core, 8_000);
    core.feed(b"\x1b[H\x1b[2J\x1b[3J");
    flood(&mut core, 1);
    let first = &core.term.grid()[CoreLine(0)][Column(0)];
    assert!(first.hyperlink().is_some());

    // The alternate screen has its own share and gets it back.
    core.feed(b"\x1b[?1049h");
    for _ in 0..3 {
        flood(&mut core, 2_500);
        let grid = core.term.grid();
        assert!(grid[CoreLine(2)][Column(0)].hyperlink().is_some());
    }
}

#[test]
fn links_of_the_alternate_screen_have_a_budget() {
    let mut core = core(100, 60, 0);
    core.feed(b"\x1b[?1049h");
    // 12 MB, all of which would fit on the screen.
    for n in 0..6_000 {
        let address = "x".repeat(2_000);
        core.feed(format!("\x1b]8;;http://a.example/{n}{address}\x07l").as_bytes());
    }
    let stored = link_bytes(&core);
    assert!(
        (ALT_EXTRAS * 3 / 4..=ALT_EXTRAS).contains(&stored),
        "{stored}"
    );
}

// The budget for marks, underline colours and links.

/// What the allocator gives for this many bytes.
fn allocated(bytes: usize) -> usize {
    (bytes + 8).next_multiple_of(16).max(32)
}

/// Memory of everything that the cells of the active screen refer to, each block
/// once. Counted in another way than the guard does.
fn blocks(core: &Core) -> usize {
    let grid = core.term.grid();
    let (mut cells, mut links) = (HashSet::new(), HashSet::new());
    let mut sum = 0;
    for line in grid.topmost_line().0..=grid.bottommost_line().0 {
        for cell in &grid[CoreLine(line)] {
            let Some(extra) = &cell.extra else { continue };
            if !cells.insert(Arc::as_ptr(extra)) {
                continue;
            }
            sum += allocated(56);
            match cell.zerowidth().unwrap().len() {
                0 => {}
                1..=4 => sum += allocated(16),
                _ => sum += allocated(32),
            }
            if let Some(link) = cell.hyperlink()
                && links.insert(link.uri().as_ptr())
            {
                sum += allocated(64) + allocated(link.id().len()) + allocated(link.uri().len());
            }
        }
    }
    sum
}

fn charged(core: &Core) -> usize {
    if core.alternate {
        core.policy.extras.alternate
    } else {
        core.policy.extras.main
    }
}

/// Cells with an underline colour of their own, from the `first` colour on.
fn colored(first: usize, count: usize) -> String {
    let mut out = String::new();
    for n in first..first + count {
        let [.., r, g, b] = n.to_be_bytes();
        let _ = write!(out, "\x1b[4;58;2;{r};{g};{b}mu");
    }
    out + "\x1b[m"
}

/// More cells with a block of their own than the main screen may have.
const TOO_MANY: usize = MAIN_EXTRAS / 64 + 5_000;

fn last_color(core: &Core) -> Option<VteColor> {
    let grid = core.term.grid();
    let mut column = grid.cursor.point.column;
    if !grid.cursor.input_needs_wrap {
        column -= 1;
    }
    grid[grid.cursor.point.line][column].underline_color()
}

#[test]
fn without_room_only_the_extras_are_lost() {
    let marks = |n: usize| {
        let mark = |shift: usize| char::from_u32(0x300 + (n >> shift & 63) as u32).unwrap();
        format!("e{}{}{}", mark(0), mark(6), mark(12))
    };
    let mut various = String::new();
    for n in 0..TOO_MANY {
        various += &marks(n);
        if n % 7 == 0 {
            various += "\x1b[1;31m界\x1b[m\x1b[44m \x1b[m";
        }
    }
    let mut links = String::new();
    for n in 0..30_000 {
        let _ = write!(
            links,
            "\x1b]8;;http://a.example/{n:0100}\x07\x1b[32mlink\x1b[m "
        );
    }
    links += "\x1b]8;;\x07";
    // Both halves of wide characters, inserting and more in one stream.
    let mut mixed = String::new();
    for n in 0..TOO_MANY {
        mixed += &colored(n, 1);
        if n % 5 == 0 {
            mixed += &format!("\x1b[4;58;5;{}m界界\x1b[3Dx\x1b[C\x1b[m", n % 256);
        }
        if n % 9 == 0 {
            mixed += "\x1b[4h界y\x1b[4l\x1b[2D\x1b[P";
        }
    }
    for (name, output) in [
        ("colours", colored(0, TOO_MANY)),
        ("marks", various),
        ("links", links),
        ("mixed", mixed),
    ] {
        let mut core = core(100, 30, 1_000);
        let (bare, _) = bare_term(100, 30, output.as_bytes());
        core.feed(output.as_bytes());
        assert!(blocks(&core) <= MAIN_EXTRAS, "{name}");
        assert!(blocks(&core) > MAIN_EXTRAS / 2, "{name}");
        let grid = core.term.grid();
        assert_eq!(grid.cursor.point, bare.grid().cursor.point, "{name}");
        let mut lost = 0;
        for line in grid.topmost_line().0..=grid.bottommost_line().0 {
            for column in 0..100 {
                let cell = &grid[CoreLine(line)][Column(column)];
                let other = &bare.grid()[CoreLine(line)][Column(column)];
                assert!(
                    (cell.c, cell.fg, cell.bg, cell.flags)
                        == (other.c, other.fg, other.bg, other.flags),
                    "{name}: {line} {column}: {cell:?} {other:?}"
                );
                // Never something else than the program asked for.
                let mut all = other.zerowidth().unwrap_or_default().iter();
                let mut some = cell.zerowidth().unwrap_or_default().iter();
                assert!(some.all(|mark| all.any(|other| other == mark)), "{name}");
                let color = cell.underline_color();
                assert!(color.is_none() || color == other.underline_color());
                let address = |cell: &CoreCell| cell.hyperlink().map(|link| link.uri().to_owned());
                assert!(cell.hyperlink().is_none() || address(cell) == address(other));
                lost += usize::from(cell.extra.is_none() && other.extra.is_some());
            }
        }
        assert!(lost > 100, "{name}: {lost}");
    }
}

#[test]
fn room_comes_back() {
    let full = |core: &mut Core| {
        core.feed(colored(0, TOO_MANY).as_bytes());
        assert!(blocks(core) <= MAIN_EXTRAS);
        core.feed(colored(1 << 23, 1).as_bytes());
        assert_eq!(last_color(core), None);
    };
    let works = |core: &mut Core, name: &str| {
        // A new colour each time, or the block could be one that exists.
        core.feed(colored(1 << 22, 20_000).as_bytes());
        assert!(last_color(core).is_some(), "{name}");
        assert!(blocks(core) <= MAIN_EXTRAS, "{name}");
    };
    let mut scrolled = core(100, 30, 1_000);
    full(&mut scrolled);
    scrolled.feed("text\r\n".repeat(1_100).as_bytes());
    works(&mut scrolled, "scrolled out");

    for clear in ["\x1b[H\x1b[2J\x1b[3J", "\x1bc", "\x1b[?1049h\x1bc"] {
        let mut core = core(100, 30, 1_000);
        full(&mut core);
        core.feed(clear.as_bytes());
        works(&mut core, clear);
    }

    let mut cleared = core(100, 30, 1_000);
    full(&mut cleared);
    cleared.clear_scrollback();
    works(&mut cleared, "cleared by the user");

    // Also while the main screen is hidden.
    let mut hidden = core(100, 30, 1_000);
    full(&mut hidden);
    hidden.feed(b"\x1b[?1049h");
    hidden.clear_scrollback();
    hidden.feed(b"\x1b[?1049l");
    works(&mut hidden, "cleared behind the alternate screen");

    // The whole budget on one large screen without a history.
    let mut large = core(1_000, 200, 0);
    full(&mut large);
    large.feed(b"\x1b[H");
    large.feed("x".repeat(200_000).as_bytes());
    works(&mut large, "overwritten");
}

/// Many short pieces that clear the history must not free and allocate lines again
/// each time, but what is hidden in these lines must not be forgotten either.
#[test]
fn hidden_lines_are_not_forgotten() {
    for clear in ["\x1b[3J", "\x1bc"] {
        let mut core = core(100, 30, 10_000);
        // Uses up the allowance for clearing first.
        let waste = "\n\x1b[3J".repeat(4);
        core.feed(colored(0, 70_000).as_bytes());
        let before = charged(&core);
        assert!(core.term.history_size() < 1_000);
        core.feed(format!("{waste}{}{clear}", colored(0, 1)).as_bytes());
        let mut seed = 0;
        for _ in 0..60 {
            core.feed(colored(seed, 2_000).as_bytes());
            seed += 2_000;
            assert!(charged(&core) <= MAIN_EXTRAS);
            assert!(blocks(&core) <= charged(&core));
            // There is room again, long before the lines were used again, until the
            // new cells need all of it.
            assert!(!(40_000..70_000).contains(&seed) || last_color(&core).is_some());
        }
        assert!(before > MAIN_EXTRAS / 2);
    }
}

/// The same with a program that never scrolls again, so that the lines are not reused.
#[test]
fn hidden_lines_are_freed_without_scrolling() {
    for clears in [1, 4, 6, 100] {
        let mut core = core(200, 60, 10_000);
        core.feed(colored(0, 120_000).as_bytes());
        assert_eq!(last_color(&core), None);
        core.feed("\n\x1b[3J".repeat(clears).as_bytes());
        let mut found = None;
        for round in 0..20 {
            let text = "x".repeat(200 * 59);
            core.feed(format!("\x1b[H{text}{}", colored(1 << 22 | round, 1)).as_bytes());
            assert_eq!(core.term.history_size(), 0);
            assert!(blocks(&core) <= charged(&core));
            if last_color(&core).is_some() {
                found = found.or(Some(round));
            }
        }
        assert!(found.is_some_and(|round| round <= 1), "{clears}: {found:?}");
    }
}

/// Output that waits for the end of a synchronized update pays once for a count.
#[test]
fn waiting_output_pays_once() {
    let mut core = core(80, 24, 100);
    let mut sent = 0;
    for _ in 0..3 {
        for piece in ["\x1b[?2026h"].into_iter().chain(["x"; 200]) {
            core.feed(piece.as_bytes());
            sent += piece.len();
        }
        core.stop_sync();
    }
    assert_eq!(core.policy.extras.input, sent);
}

/// Lines are prepared before a resize and freed after it. That must not show.
#[test]
fn a_resize_does_what_the_terminal_does() {
    let mut seed = 11_u32;
    let mut random = |below: usize| {
        seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
        (seed >> 8) as usize % below
    };
    for round in 0..150 {
        let mut core = core(20, 8, 1_000);
        let (mut term, _) = bare_term(20, 8, b"");
        let mut processor: Processor<StdSyncHandler> = Processor::new();
        for step in 0..30 {
            let n = random(1 << 20);
            let output = match random(9) {
                0 => "word ".repeat(n % 60),
                1 => format!("{n}\r\n").repeat(1 + n % 40),
                2 => format!("\x1b[{};{}H", 1 + n % 40, 1 + n % 60),
                // Only the position that ESC 8 goes back to may differ, after a resize
                // behind the alternate screen: it follows the cursor.
                3 => ["\x1b[?1049h", "\x1b[?1049l\x1b7"][n % 2].into(),
                4 => ["\x1b7", "\x1b8"][n % 2].into(),
                // Not a background colour: after a resize the terminal itself can leave
                // it on lines that are blanked. Lines that were replaced do not have that.
                5 => format!("\x1b[{}m界界", 31 + n % 3),
                _ => {
                    let (columns, rows) = match n % 3 {
                        0 => core.size(),
                        1 => (10 + random(40) as u16, core.size().1),
                        _ => (10 + random(40) as u16, 8),
                    };
                    let rows = if n % 3 == 1 {
                        rows
                    } else {
                        1 + random(40) as u16
                    };
                    core.resize(Size {
                        columns,
                        rows,
                        cell: (8, 17),
                    });
                    let (columns, rows) = (columns.into(), rows.into());
                    term.resize(Grid { columns, rows });
                    assert!(state(&core.term) == state(&term), "{round} {step}");
                    continue;
                }
            };
            core.feed(output.as_bytes());
            processor.advance(&mut term, output.as_bytes());
            assert!(
                state(&core.term) == state(&term),
                "{round} {step} {output:?}"
            );
        }
    }
}

#[test]
fn the_alternate_screen_has_its_own_share() {
    let mut core = core(200, 200, 1_000);
    core.feed(colored(0, TOO_MANY).as_bytes());
    let main = blocks(&core);
    for round in 0..3 {
        core.feed(b"\x1b[?1049h");
        core.feed(colored(1 << 20, 1).as_bytes());
        assert!(last_color(&core).is_some());
        // 40,000 cells do not fit.
        core.feed(b"\x1b[H");
        core.feed(colored(1 << 21 | round, 39_000).as_bytes());
        let alternate = blocks(&core);
        assert!((ALT_EXTRAS * 3 / 4..=ALT_EXTRAS).contains(&alternate));
        // Overwriting gives it back.
        core.feed(b"\x1b[H");
        core.feed("x".repeat(40_000).as_bytes());
        core.feed(colored(1 << 22, 10_000).as_bytes());
        assert!(last_color(&core).is_some());
        core.feed(b"\x1b[?1049l");
        assert_eq!(blocks(&core), main);
        assert!(charged(&core) >= main);
    }
}

#[test]
fn a_resize_keeps_the_budget() {
    let mut core = core(100, 30, 10_000);
    core.feed(colored(0, TOO_MANY).as_bytes());
    for (columns, rows) in [(37, 30), (240, 60), (11, 5), (200, 50), (100, 30)] {
        core.resize(Size {
            columns,
            rows,
            cell: (8, 17),
        });
        core.feed(colored(1 << 22, 3_000).as_bytes());
        assert!(blocks(&core) <= charged(&core), "{columns}");
        assert!(charged(&core) <= MAIN_EXTRAS, "{columns}");
    }
    // The main screen is reached behind the alternate one, and nothing else changes.
    let mut hidden = self::core(20, 6, 100);
    let mut plain = self::core(20, 6, 100);
    let text = "one\r\ntwo\x1b[31m\x1b7\r\n".repeat(20) + "a wrapped line of text\x1b[4;58;5;3m";
    for core in [&mut hidden, &mut plain] {
        core.feed(text.as_bytes());
        core.scroll(Scroll::Lines(7));
    }
    hidden.feed(b"\x1b[?1049h\x1b[2;3Halternate\x1b7\x1b[3;1H");
    let before = state(&hidden.term);
    on_main(&mut hidden.term, |term| fit(term.grid_mut(), 20));
    hidden.pack(true);
    assert!(state(&hidden.term) == before);
    hidden.feed(b"\x1b[?1049l");
    plain.feed(b"\x1b[?1049h\x1b[?1049l");
    assert!(state(&hidden.term) == state(&plain.term));
    assert_eq!(hidden.scrolled(), plain.scrolled());
    hidden.feed(b"\x1b[?1049h");
    hidden.clear_scrollback();
    hidden.feed(b"\x1b[?1049l");
    assert_eq!(hidden.scrolled().1, 0);
    // Lines that no longer fit give their room back.
    core.set_scrollback(100);
    core.feed(colored(1 << 23, 20_000).as_bytes());
    assert!(last_color(&core).is_some());
}

/// Whatever the program does, the cells never have more than was charged.
#[test]
fn the_charge_covers_all_cells() {
    let mut seed = 7_u32;
    let mut random = |below: usize| {
        seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
        (seed >> 8) as usize % below
    };
    for (scrollback, rows) in [(0, 8), (30, 8), (3_000, 8), (3_000, 1)] {
        let mut core = core(20, rows, scrollback);
        for step in 0..6_000 {
            let n = random(1 << 20);
            let output = match random(29) {
                0..=3 => colored(n, 1 + n % 30),
                4 => format!("\x1b[4;58;5;{}m", n % 8),
                5 => format!("\x1b]8;;http://a.example/{n}\x07"),
                6 => "\x1b]8;;\x07".into(),
                7 => "\x1b[m".into(),
                8 => "\x1b[59m".into(),
                9 | 10 => "界".repeat(1 + n % 15),
                11 | 12 => format!("a\u{301}{}", "\u{302}\u{303}".repeat(n % 5)),
                13 => "text ".repeat(n % 9),
                14 => format!("\x1b[{};{}H", 1 + n % 8, 1 + n % 21),
                15 => format!("\x1b[{}D", 1 + n % 3),
                16 => format!("\x1b[{}P", 1 + n % 3),
                17 => format!("\x1b[{}@", 1 + n % 3),
                18 => ["\x1b[4h", "\x1b[4l", "\x1b[?7l", "\x1b[?7h"][n % 4].into(),
                19 => ["\x1b7", "\x1b8", "\x1b[5b", "\t"][n % 4].into(),
                20 => ["\x1b[?1049h", "\x1b[?1049l"][n % 2].into(),
                21 => ["\x1b[2J", "\x1b[3J", "\x1b[K", "\x1b[2;5r", "\x1b[r"][n % 5].into(),
                22 => ["\x1b[2S", "\x1b[T", "\x1b[2M", "\x1b[L"][n % 4].into(),
                23 if n % 9 == 0 => "\x1bc".into(),
                24 if n % 9 == 0 => {
                    let columns = 10 + (n >> 5) as u16 % 20;
                    core.resize(Size {
                        columns,
                        rows: rows + (n >> 9) as u16 % 3,
                        cell: (8, 17),
                    });
                    continue;
                }
                25 => {
                    // As if the budget had been used up.
                    let size = history_limit(core.scrollback, core.size().0);
                    core.policy.extras.count(&mut core.term, size, &mut 1);
                    let (used, all) = (charged(&core), blocks(&core));
                    // The cursors may share up to four of the blocks.
                    assert!(used + 1_500 >= all, "{step}: {used} {all}");
                    continue;
                }
                26 => format!(
                    "\x1b[99G\x1b[D界\x1b[99G\x1b[D\x1b[@{}",
                    ["x", "界", ""][n % 3]
                ),
                27 => {
                    // Moves a coloured cell in front of the last one.
                    format!("\x1b[4;58;5;{}m\x1b[99G\x1b[Da\x1b[m", n % 8)
                }
                _ => "\r\n".into(),
            };
            core.feed(output.as_bytes());
            let (used, all) = (charged(&core), blocks(&core));
            assert!(used + 1_500 >= all, "{step} {output:?}: {used} {all}");
        }
    }
}

/// Blocks that the terminal makes by itself, and blocks that could be used on a
/// screen that did not pay for them.
#[test]
fn no_block_is_free() {
    // Each half that is overwritten gets a copy of the block of the whole line.
    for mode in ["", "\x1b[4h"] {
        let mut core = core(100, 30, 1_000);
        for _ in 0..200 {
            let line = format!("\x1b[4;58;5;1m{}\x1b[m\r", "界".repeat(50));
            core.feed(format!("{line}{mode}{}\x1b[4l\r\n", "\x1b[Cx".repeat(50)).as_bytes());
        }
        assert!(blocks(&core) <= charged(&core), "{mode:?}");
        assert!(!mode.is_empty() || blocks(&core) > 200 * 40 * 64);
    }
    // The first half of a wide character in the last column: the cell before it gets a
    // copy, which is then moved to the left.
    for written in ["x", "界"] {
        let mut core = core(100, 30, 1_000);
        for _ in 0..50 {
            let step = format!(
                "\x1b[m\x1b[99G界\x1b[99G\x1b[@\x1b[4;58;5;1ma\x1b[m{written}\x1b[A\x1b[100G\r\x1b[P"
            );
            core.feed(format!("\x1b[9H{}\x1b[30H\n", step.repeat(100)).as_bytes());
        }
        assert!(blocks(&core) <= charged(&core), "{written:?}");
    }
    // What the alternate screen paid for is not used on the main one, or the other
    // way round.
    let mut core = core(100, 30, 1_000);
    for round in 0..20 {
        let colors = colored(round * 1_000, 1_000);
        core.feed(format!("\x1b[?1049h{colors}\x1b[?1049l{colors}").as_bytes());
        assert!(blocks(&core) <= charged(&core), "{round}");
        let colors = colored((1 << 20) + round * 1_000, 1_000);
        core.feed(format!("{colors}\x1b[?1049h{colors}").as_bytes());
        assert!(blocks(&core) <= charged(&core), "{round}");
        core.feed(b"\x1b[?1049l");
    }
}

/// Output of ordinary programs, as much as the history keeps.
#[test]
fn ordinary_output_keeps_everything() {
    // `ls --hyperlink` with colours.
    let mut listing = String::new();
    for n in 0..9_000 {
        let _ = write!(
            listing,
            "\x1b]8;;http://host.example/home/user/projects/something/file-{n}.txt\x07\
             \x1b[0m\x1b[01;34mfile-{n}.txt\x1b[0m\x1b]8;;\x07  "
        );
    }
    // An editor that marks words with a curly line, on every line.
    let mut editor = String::new();
    for n in 0..40_000 {
        let color = ["58;2;255;85;85", "58:5:3", "58;2;80;250;123"][n % 3];
        let _ = write!(editor, "let \x1b[4:3;{color}mvalue\x1b[24;59m = {n}; ");
    }
    // Decomposed accents and scripts that need marks all the time.
    let words = "Cafe\u{301} u\u{308}ber n\u{303}andu\u{301} ที่นี่ผู้คน हिन्दी में שָׁלוֹם ";
    let text = words.repeat(20_000);
    for (name, output) in [("listing", listing), ("editor", editor), ("text", text)] {
        let mut core = core(240, 60, 1_000);
        core.feed(output.as_bytes());
        let (bare, _) = bare_term(240, 60, output.as_bytes());
        assert!(state(&core.term) == state(&bare), "{name}");
        assert!(core.term.history_size() > 300, "{name}");
    }
    // Each cell of a screen with a link or a colour of its own.
    let mut links = String::new();
    for n in 0..240 * 60 {
        let _ = write!(links, "\x1b]8;;http://a.example/{n}\x07x");
    }
    for (start, output) in [("", links), ("\x1b[?1049h", colored(0, 240 * 60))] {
        let mut core = core(240, 60, 1_000);
        core.feed(start.as_bytes());
        core.feed(output.as_bytes());
        let (bare, _) = bare_term(240, 60, format!("{start}{output}").as_bytes());
        assert!(state(&core.term) == state(&bare), "{start:?}");
    }
}

#[test]
fn long_link_ids_are_dropped() {
    let mut core = core(20, 4, 0);
    for (length, kept) in [(250, true), (251, false)] {
        let id = "i".repeat(length);
        core.feed(format!("\r\x1b]8;id={id};http://a.example\x07x").as_bytes());
        let link = core.term.grid()[CoreLine(0)][Column(0)].hyperlink();
        assert_eq!(link.unwrap().id() == id, kept, "{length}");
    }
}

#[test]
fn link_budget_follows_a_short_history() {
    // Links that left the history are not counted for ever.
    let mut core = core(20, 4, 50);
    for n in 0..20_000 {
        let address = "x".repeat(2_000);
        core.feed(
            format!("\x1b]8;;http://a.example/{n}{address}\x07link\x1b]8;;\x07\r\n").as_bytes(),
        );
    }
    let last = &core.term.grid()[CoreLine(2)][Column(0)];
    assert!(last.hyperlink().is_some());
}

#[test]
fn repeating_a_character_is_limited() {
    let mut core = core(200, 60, 100);
    let before = core.base;
    core.feed(b"y");
    // 4,000 times 65,535 characters are 262 million.
    core.feed("\x1b[65535b".repeat(4_000).as_bytes());
    let written = (core.base - before + 60) * 200;
    assert!(written < 1_000_000, "{written}");
    // Later output is not affected.
    core.feed(b"\r\nend\x1b[5b");
    assert_eq!(core.cursor_line(), "endddddd");
}

#[test]
fn the_largest_grid_does_not_multiply_the_work() {
    for output in ["y\x1b[65535b", "\x1b[499S"] {
        let mut core = core(1_000, 500, 100_000);
        core.feed(output.repeat(PIECE / output.len()).as_bytes());
        // Four screens instead of 64, which would fill the history of 2,400 lines.
        let grown = core.term.history_size();
        assert!((1_000..=2_100).contains(&grown), "{output:?}: {grown}");
    }
}

/// Every one of these is a few bytes long and changes the whole screen.
#[test]
fn changes_of_the_whole_screen_are_limited() {
    // Each clearing moves one screen into the history, and "S" as well.
    for (output, lines) in [
        ("\x1b[Hx\x1b[2J", 1),
        ("\x1b[99S", 10),
        ("\x1b[H\x1b[99M", 10),
    ] {
        let mut core = core(40, 10, 100_000);
        let count = PIECE / output.len();
        core.feed(output.repeat(count).as_bytes());
        let grown = core.term.history_size();
        assert!(
            (60 * lines..=72 * lines).contains(&grown),
            "{output:?}: {grown}"
        );
        // The screen is right all the same, and the history goes on afterwards.
        core.feed(output.repeat(count).as_bytes());
        core.feed(b"\x1b[Hend");
        assert_eq!(core.text(), "end", "{output:?}");
        let before = core.term.history_size();
        core.feed(b"\x1b[10;1H\n\n\n");
        assert_eq!(core.term.history_size(), before + 3);
    }
    // Clearing never leaves old text, only the background colour is given up.
    for clear in [
        "\x1b[2J",
        "\x1b[H\x1b[J",
        "\x1b[99;99H\x1b[1J",
        "\x1b[99T",
        "\x1b[99S",
        "\x1b[H\x1b[99L",
        "\x1b[H\x1b[99M",
        "\x1b[?3h",
        "\x1b[?3l",
    ] {
        for start in ["", "\x1b[?1049h"] {
            let mut core = core(40, 10, 100);
            core.feed(start.as_bytes());
            let output = format!("\x1b[5;5Hold\x1b[41m{clear}");
            core.feed(output.repeat(60).as_bytes());
            let last = |core: &Core| core.term.grid()[CoreLine(9)][Column(39)].bg;
            assert_eq!(color(last(&core)), Color::Indexed(1), "{clear:?}");
            let colors = format!("{output}\x1b[42m{clear}");
            core.feed(colors.repeat(PIECE / colors.len()).as_bytes());
            assert_eq!(core.text(), "", "{clear:?}");
            assert_eq!(color(last(&core)), Color::Background, "{clear:?}");
            // The colour of the program is kept.
            core.feed(b"\x1b[Hx");
            let first = &core.term.grid()[CoreLine(0)][Column(0)];
            assert_eq!(color(first.bg), Color::Indexed(2), "{clear:?}");
        }
    }
    // The alternate screen takes the background of the main one.
    let enter = "old\x1b[?47l\x1b[41m\x1b[?47hold\x1b[?47l\x1b[42m\x1b[?47h";
    let mut core = core(40, 10, 100);
    core.feed(enter.as_bytes());
    let last = |core: &Core| core.term.grid()[CoreLine(9)][Column(39)].bg;
    assert_eq!(color(last(&core)), Color::Indexed(2));
    core.feed(enter.repeat(PIECE / enter.len()).as_bytes());
    assert_eq!(core.text(), "");
    assert_eq!(color(last(&core)), Color::Background);
    core.feed(b"\x1b[Hx");
    let first = &core.term.grid()[CoreLine(0)][Column(0)];
    assert_eq!(color(first.bg), Color::Indexed(2));
    // The test pattern has no other use, so it is left out.
    let mut core = self::core(40, 10, 0);
    core.feed("\x1b#8".repeat(100).as_bytes());
    assert!(core.text().starts_with("EEE"));
    core.feed(("\x1b#8".repeat(100) + "\x1b[2J\x1b#8").as_bytes());
    assert_eq!(core.text(), "");
}

#[test]
fn text_is_never_left_out() {
    // Whatever was used up before, in the same piece.
    for waste in [
        "\x1b[2J".repeat(500),
        "\x1b[41m\x1b[J".repeat(500),
        "\x1b#8".repeat(500),
    ] {
        for mode in ["\x1b[4l", "\x1b[4h"] {
            let mut core = core(80, 10, 0);
            let text = "abcdefghij".repeat(2_000);
            core.feed(format!("{waste}{mode}\x1b[m\x1b[H\x1b[2J{text}end").as_bytes());
            assert!(core.text().ends_with("abcdefghijend"), "{mode:?}");
        }
    }
}

/// Generous, so that only something that is a hundred times too slow fails.
#[test]
fn a_piece_of_output_is_never_slow() {
    for sequence in [
        "\x1b[2J",
        "\x1b#8",
        "\x1b[41m\x1b[2J\x1b[42m\x1b[2J",
        "\x1b[41m\x1b[?47h\x1b[?47l\x1b[42m\x1b[?47h\x1b[?47l",
        "\x1b[999S\x1b[999S\x1b[999S\x1b[3J",
        "\x1bc\x1b[S",
        "\x1b[4hx\x1b[65535b\r",
        "\x1b[4;58;5;1m\n\x1b[3Ju",
        "\x1b[4;58;5;1m\n\x1bcu",
        "\x1b[?47h\x1b[4;58;5;1mu\x1b[?47lu",
    ] {
        let mut core = self::core(400, 120, 100_000);
        let start = Instant::now();
        core.feed(sequence.repeat(PIECE / sequence.len()).as_bytes());
        let time = start.elapsed();
        assert!(time < Duration::from_secs(5), "{sequence:?}: {time:?}");
    }
    // Looks for a tab stop that does not exist. More of them would take hours.
    let mut core = core(400, 120, 0);
    let start = Instant::now();
    core.feed(b"\x1b[3g\x1b[999C");
    core.feed("\x1b[65535Z".repeat(60).as_bytes());
    let time = start.elapsed();
    assert!(time < Duration::from_secs(5), "{time:?}");
}

#[test]
fn looking_for_the_last_link_is_fast() {
    let mut core = core(1_000, 500, 1_000);
    core.feed("some text ".repeat(100_000).as_bytes());
    let start = Instant::now();
    assert_eq!(core.last_link(), None);
    // And with a link that is refused.
    let address = "x".repeat(2_000);
    core.feed(format!("\x1b]8;;http://a%2eexample/{address}\x07").as_bytes());
    core.feed("some text ".repeat(100_000).as_bytes());
    assert_eq!(core.last_link(), None);
    let time = start.elapsed();
    assert!(time < Duration::from_secs(5), "{time:?}");
}

#[test]
fn replies_are_limited() {
    let start = Instant::now();
    let flood = "\x1b[c\x1b[6n\x1b]4;1;?\x07".repeat(3_000);
    let flood = &flood.as_bytes()[..PIECE];
    for piece in [1, 100, PIECE] {
        let mut core = core(40, 10, 0);
        for bytes in flood.chunks(piece) {
            core.piece(bytes, start);
        }
        let replies = core.take_replies();
        assert!(
            (3_000..=4_096).contains(&replies.len()),
            "{}",
            replies.len()
        );
        // No reply is cut in the middle.
        assert!(replies.ends_with(b"c") || replies.ends_with(b"R") || replies.ends_with(b"\x07"));
        // The next piece has its own allowance.
        for bytes in flood.chunks(piece) {
            core.piece(bytes, start);
        }
        assert!((3_000..=4_096).contains(&core.take_replies().len()));
    }
    // Long output is processed in pieces.
    let mut long = core(40, 10, 0);
    long.feed(&flood.repeat(2));
    assert!(long.take_replies().len() > 6_000);
    // A quiet program that asks often is still answered.
    let mut core = core(40, 10, 0);
    for second in 0..3 {
        for _ in 0..600 {
            core.piece(b"\x1b[6n", start + Duration::from_secs(second));
        }
        core.take_replies();
        core.piece(
            b"\x1b[6n",
            start + Duration::from_secs(second) + Duration::from_secs(1),
        );
        assert_eq!(core.take_replies(), b"\x1b[1;1R");
    }
    // Nobody takes them.
    for second in 0..100 {
        core.piece(flood, start + Duration::from_secs(10 + second));
    }
    assert!(core.take_replies().len() <= 64 * 1024);
}

#[test]
fn titles_are_cleaned_and_limited() {
    let start = Instant::now();
    let at = |ms| start + Duration::from_millis(ms);
    let mut core = core(40, 10, 0);
    assert_eq!(core.policy.take_title(start), None);
    core.feed(format!("\x1b]0;a\u{9b}\u{202e}\x01b{}\x07", "c".repeat(500)).as_bytes());
    let title = core.policy.take_title(at(0)).unwrap().unwrap();
    assert_eq!(title, format!("ab{}", "c".repeat(118)));
    assert_eq!(core.policy.take_title(at(1)), None);
    assert_eq!(core.deadline(), None);
    // A thousand changes in a second give ten, and the last one is not lost.
    let mut changes = 0;
    for ms in 1..=1_000 {
        core.feed(format!("\x1b]2;{ms}\x07").as_bytes());
        changes += usize::from(core.policy.take_title(at(ms)).is_some());
    }
    assert!((9..=10).contains(&changes), "{changes}");
    core.feed(b"\x1b]2;last\x07");
    assert_eq!(core.policy.take_title(at(1_001)), None);
    let due = core.deadline().unwrap();
    assert!(due <= at(1_101));
    assert_eq!(core.policy.take_title(due), Some(Some("last".into())));
    core.feed(b"\x1b]2;\x07");
    assert_eq!(core.policy.take_title(at(2_000)), Some(None));
}

#[test]
fn title_stack_is_limited() {
    let mut core = core(40, 10, 0);
    for n in 0..100 {
        core.feed(format!("\x1b]2;title {n}\x07\x1b[22t").as_bytes());
    }
    core.feed(b"\x1b]2;now\x07");
    let mut now = Instant::now();
    core.policy.take_title(now);
    for n in (84..100).rev() {
        core.feed(b"\x1b[23t");
        now += Duration::from_secs(1);
        let title = core.policy.take_title(now);
        assert_eq!(title, Some(Some(format!("title {n}"))));
    }
    core.feed(b"\x1b[23t");
    assert_eq!(core.policy.title_due(), None);
}

#[test]
fn bell_rings_twice_a_second_at_most() {
    let start = Instant::now();
    let mut core = core(40, 10, 0);
    let mut rings = 0;
    for ms in 0..2_000 {
        core.feed(b"\x07");
        rings += usize::from(core.policy.take_bell(start + Duration::from_millis(ms)));
    }
    assert_eq!(rings, 4);
    assert!(!core.policy.take_bell(start + Duration::from_secs(9)));
}

#[test]
fn a_synchronized_update_ends_by_itself() {
    let mut core = core(40, 10, 0);
    let mut view = View::default();
    core.snapshot(&mut view);
    core.feed(b"\x1b[?2026h");
    core.snapshot(&mut view);
    core.feed(b"hidden");
    assert!(!core.is_dirty());
    assert_eq!(core.text(), "");
    let deadline = core.deadline().unwrap();
    assert!(deadline <= Instant::now() + Duration::from_millis(150));
    core.tick();
    assert_eq!(core.text(), "", "too early");
    // More output after the deadline must not wait for `tick`.
    core.piece(b" more", deadline);
    assert_eq!(core.text(), "hidden more");
    assert_eq!(core.deadline(), None);
    core.feed(b"\x1b[?2026h!");
    std::thread::sleep(Duration::from_millis(160));
    core.tick();
    assert!(core.is_dirty());
    assert_eq!(core.text(), "hidden more!");
}

#[test]
fn a_synchronized_update_cannot_be_prolonged() {
    let start = Instant::now();
    let at = |ms| start + Duration::from_millis(ms);
    let mut core = core(40, 10, 0);
    core.piece(b"\x1b[?2026ha", at(0));
    core.piece(b"b\x1b[?2026h", at(50));
    core.piece(b"c\x1b[?2026h", at(100));
    assert_eq!(core.deadline(), Some(at(150)));
    core.piece(b"d", at(150));
    assert_eq!(core.text(), "abcd");
    // One that starts in the piece in which the last one ended has its own time.
    core.piece(b"\x1b[?2026he", at(200));
    core.piece(b"f\x1b[?2026l\x1b[?2026hg", at(300));
    assert_eq!(core.text(), "abcdef");
    core.piece(b"h", at(400));
    assert_eq!(core.text(), "abcdef");
    assert!(core.deadline().unwrap() > at(400));
    core.piece(b"i\x1b[?2026l", at(420));
    assert_eq!((core.text().as_str(), core.deadline()), ("abcdefghi", None));
    core.piece(b"\x1b[?2026hj", at(1_000));
    core.piece(b"k", at(1_100));
    assert_eq!(core.text(), "abcdefghi");
}

#[test]
fn search_keeps_a_limited_number_of_matches() {
    let mut core = core(80, 10, 50_000);
    let line = "x ".repeat(39) + "\r\n";
    for _ in 0..1_000 {
        core.feed(line.as_bytes());
    }
    core.find("x", false, Step::Next);
    while core.find_more() {}
    let stored = |core: &Core| core.search.as_ref().unwrap().stored();
    assert_eq!(core.found().unwrap().1, MAX_MATCHES);
    assert!(stored(&core) <= MAX_MATCHES + 800);
    // The newest ones are kept, so the current match is among them.
    assert_eq!(core.found().unwrap().0, MAX_MATCHES);
    for _ in 0..500 {
        core.feed(line.as_bytes());
        core.find_more();
    }
    while core.find_more() {}
    assert!(stored(&core) <= MAX_MATCHES + 800);
}

/// The number of a row must follow its text, or matches point to other lines.
#[test]
fn rows_are_followed_exactly() {
    for scrollback in [0, 1, 5, 40, 1_000] {
        let mut core = core(20, 6, scrollback);
        let mut lines = 0_i64;
        for (output, count) in [
            ("a\r\n", 0),
            ("1\r\n2\r\n3\r\n4\r\n", 0),
            ("5\r\n6\r\n", 2),
            // Wrapped lines, inner regions, and lines that do not enter the history.
            ("0123456789012345678901234", 1),
            ("\r\n\x1b[2;4r\x1b[4;1H\n\n\n\x1b[3S\x1b[r\x1b[6;1H", 1),
            ("\x1b[3;1H\x1b[2M\x1b[6;1H", 0),
            ("\x1b[2S", 2),
            ("\x1b[?1049h\n\n\n\n\n\n\n\n\n\n\x1b[?1049l", 0),
        ] {
            core.feed(output.as_bytes());
            lines += count;
            if scrollback > 5 {
                assert_eq!(core.base, lines, "{output:?} with {scrollback}");
            }
        }
    }
}
