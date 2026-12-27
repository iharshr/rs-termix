//! Memory of a history in which every cell needs a heap block of its own. Each case
//! runs in a process of its own, because the figures are those of the whole process.
//! `cargo test --release -p rs-termix-term --test extras -- --ignored --nocapture`
//!
//! `TERM_EXTRAS_ONLY=fragments` runs only the cases whose name contains this.
//! `TERM_SPEED_FACTOR=2` allows twice the time, for shared machines.
#![cfg(target_os = "linux")]
mod common;
use common::*;
use rs_termix_term::*;
use std::{
    fmt::Write,
    process::Command,
    time::{Duration, Instant},
};

const CASE: &str = "TERM_EXTRAS_CASE";
/// In MiB, for the whole terminal.
const LIMIT: usize = 64;
/// After a history of wrapped lines was joined and split several times. The allocator
/// keeps more than is in use then, also for plain text.
const LIMIT_WRAPPED: usize = 72;
/// After output that is made to leave holes between small blocks.
const LIMIT_FRAGMENTS: usize = 66;
/// The peak during such output. 63.6 to 65.2 were measured.
const PEAK_FRAGMENTS: usize = 68;
/// The peak while a cleared history fills again. The terminal then takes lines 1,000 at
/// a time, and the ones too many go at the end of the piece.
const LIMIT_REFILL: usize = 84;
/// In lines: more than the history keeps.
const LINES: usize = 11_000;

/// In KiB, as the system counts it.
fn figure(name: &str) -> usize {
    let status = std::fs::read_to_string("/proc/self/status").unwrap();
    let line = status.lines().find(|line| line.starts_with(name)).unwrap();
    line.split_whitespace().nth(1).unwrap().parse().unwrap()
}

/// Writes one line; `n` is its number and the width is that of the grid.
type Content = fn(&mut String, usize, usize);

fn marks(out: &mut String, count: usize, columns: usize) {
    for _ in 0..columns {
        out.push('a');
        out.extend(std::iter::repeat_n('\u{301}', count));
    }
}

/// Marks that hardly ever come twice, so that no cells can share them.
fn various_marks(out: &mut String, n: usize, count: usize, columns: usize) {
    for x in 0..columns {
        out.push('a');
        let mut seed = (n * columns + x) as u32;
        for i in 0..count {
            seed = seed.wrapping_mul(2_654_435_761).rotate_left(13) ^ i as u32;
            out.extend(char::from_u32(0x300 + seed % 0x70));
        }
    }
}

fn various_underlines(out: &mut String, n: usize, columns: usize) {
    for x in 0..columns {
        let color = (n * columns + x) as u32;
        let [_, r, g, b] = color.to_be_bytes();
        let _ = write!(out, "\x1b[4;58;2;{r};{g};{b}mu");
    }
    out.push_str("\x1b[m");
}

fn underlines(out: &mut String, n: usize, columns: usize) {
    for x in 0..columns {
        let _ = write!(out, "\x1b[4;58;5;{}mu", (n + x) % 256);
    }
    out.push_str("\x1b[m");
}

fn links(out: &mut String, n: usize, count: usize, length: usize) {
    for x in 0..count {
        let _ = write!(out, "\x1b]8;;http://a.b/{n}/{x}{:x<length$}\x07l", "");
    }
    out.push_str("\x1b]8;;\x07");
}

const CONTENTS: &[(&str, Content)] = &[
    ("plain text", |out, _, columns| {
        out.extend(std::iter::repeat_n('x', columns));
    }),
    ("wide characters", |out, _, columns| {
        out.extend(std::iter::repeat_n('界', columns / 2));
    }),
    ("1 mark on every cell", |out, _, columns| {
        marks(out, 1, columns)
    }),
    ("8 marks on every cell", |out, _, columns| {
        marks(out, 8, columns)
    }),
    ("2 various marks on every cell", |out, n, columns| {
        various_marks(out, n, 2, columns);
    }),
    ("8 various marks on every cell", |out, n, columns| {
        various_marks(out, n, 8, columns);
    }),
    ("underline colour on every cell", underlines),
    ("various underline colours", various_underlines),
    ("short link on every cell", |out, n, columns| {
        links(out, n, columns, 0);
    }),
    ("links of 1,500 bytes", |out, n, columns| {
        links(out, n, 4, 1_500);
        out.extend(std::iter::repeat_n('x', columns - 4));
    }),
    ("one link, marks on every cell", |out, n, columns| {
        let _ = write!(out, "\x1b]8;;http://a.b/{n}\x07");
        marks(out, 1, columns);
        out.push_str("\x1b]8;;\x07");
    }),
    // Overwriting a half copies what both halves share.
    ("halves of wide characters", |out, _, columns| {
        out.push_str("\x1b[4;58;5;1m");
        out.extend(std::iter::repeat_n('界', columns / 2));
        out.push('\r');
        for _ in 0..columns / 2 {
            out.push_str("\x1b[Cx");
        }
        out.push_str("\x1b[m");
    }),
    // The same for a wide character that was moved into the last column, whose
    // second half is gone. The block is then moved away from there.
    ("wide characters in the last column", |out, _, columns| {
        let before = columns - 1;
        for _ in 0..columns {
            let _ = write!(
                out,
                "\x1b[m\x1b[{before}G界\x1b[{before}G\x1b[@\x1b[4;58;5;1ma\x1b[mx\r\x1b[P"
            );
        }
    }),
    // Resetting the attributes inside of a link copies as well.
    ("resets inside of a link", |out, _, columns| {
        out.push_str("\x1b]8;;http://a.b/\x07");
        for _ in 0..columns / 2 {
            out.push_str("\x1b[58;5;1mx\x1b[mx");
        }
        out.push_str("\x1b]8;;\x07");
    }),
    // Blocks of many sizes, one kind after the other.
    ("mix", |out, n, columns| match n / 700 % 4 {
        0 => various_marks(out, n, 1 + n % 8, columns),
        1 => various_underlines(out, n, columns),
        2 => links(out, n, columns, n % 97),
        _ => links(out, n, 8, 1 + n * 37 % 1_900),
    }),
];

fn content(name: &str) -> Content {
    CONTENTS.iter().find(|content| content.0 == name).unwrap().1
}

/// Fills the history and gives the time of the slowest piece.
fn fill(core: &mut Core, content: Content, lines: usize) -> Duration {
    let columns = usize::from(core.size().0);
    let (mut out, mut slowest) = (String::new(), Duration::ZERO);
    for n in 0..lines {
        content(&mut out, n, columns);
        out.push_str("\r\n");
        if out.len() >= PIECE || n + 1 == lines {
            for piece in out.as_bytes().chunks(PIECE) {
                let start = Instant::now();
                core.feed(piece);
                slowest = slowest.max(start.elapsed());
            }
            out.clear();
        }
    }
    slowest
}

/// Links that are overwritten, while a cell with a block of its own stays beside each.
/// Every round has addresses of another length, for which the room of the last ones may
/// not be enough. `most` is the number of links in a round.
fn fragment(core: &mut Core, lengths: &[usize], most: usize) -> Duration {
    let (columns, rows) = core.size();
    let (columns, rows) = (usize::from(columns), usize::from(rows));
    let (mut color, mut slowest) = (0_u32, Duration::ZERO);
    // Always the same string, or this test would leave holes of its own.
    let mut out = String::with_capacity(2 * PIECE);
    let mut send = |out: &mut String, all: bool| {
        if all || out.len() > PIECE {
            let start = Instant::now();
            core.feed(out.as_bytes());
            slowest = slowest.max(start.elapsed());
            out.clear();
        }
    };
    for length in lengths {
        let count = (columns * rows / 2)
            .min(most)
            .min(5_600_000 / (length + 150));
        out.push_str("\x1b[H");
        for n in 0..count {
            color += 1;
            let [_, r, g, b] = color.to_be_bytes();
            let _ = write!(out, "\x1b]8;;http://a.b/{n}{:x<length$}\x07l", "");
            let _ = write!(out, "\x1b]8;;\x07\x1b[4;58;2;{r};{g};{b}mu\x1b[m");
            send(&mut out, false);
        }
        for n in 0..count {
            let (row, column) = (2 * n / columns + 1, 2 * n % columns + 1);
            let _ = write!(out, "\x1b[{row};{column}H ");
            send(&mut out, false);
        }
        let _ = write!(out, "\x1b[{rows}H");
        out.extend(std::iter::repeat_n('\n', rows));
        send(&mut out, true);
    }
    slowest
}

/// Runs the case in this process and prints peak, final memory (KiB) and time (µs).
fn run(case: &str) {
    let mut parts = case.split('|');
    let (kind, columns, name) = (
        parts.next().unwrap(),
        parts.next().unwrap().parse().unwrap(),
        parts.next().unwrap(),
    );
    let before = figure("VmRSS");
    let content = content(name);
    let start = match kind {
        "wider" | "alternate" | "half" => 120,
        // The new width is less than twice the old one.
        "bit wider" | "wrapped" | "behind" => 200,
        _ => columns,
    };
    let start: u16 = start;
    let (scrollback, rows) = match kind {
        "narrow" => (MAX_SCROLLBACK, 60),
        "higher" => (DEFAULT_SCROLLBACK, 59),
        _ => (DEFAULT_SCROLLBACK, 60),
    };
    let mut core = Core::new(size(start, rows), scrollback, palette());
    let mut slowest = Duration::ZERO;
    if kind == "odd cleared" {
        // The history is full again before the piece ends.
        fill(&mut core, content, LINES);
        core.feed(("\n\x1b[3J".repeat(100) + &"x\r\n".repeat(LINES)).as_bytes());
        fill(&mut core, content, LINES);
        core.feed(b"\x1b[3J");
    }
    if kind == "cleared" {
        for clear in ["\x1b[3J", "\x1bc", "\x1b[H\x1b[2J\x1b[3J"] {
            // Both with an allowance for freeing the lines and without.
            for before in ["", &"\n\x1b[3J".repeat(100)] {
                for lines in [700, 1_500] {
                    fill(&mut core, content, lines);
                    core.feed(format!("{before}{clear}").as_bytes());
                }
            }
        }
    }
    let lines = match kind {
        "half" => 5_500,
        "narrow" => MAX_SCROLLBACK + 1_000,
        "empty" => 0,
        _ => LINES,
    };
    slowest = slowest.max(fill(&mut core, content, lines));
    if kind == "alternate" {
        core.feed(b"\x1b[?1049h");
        slowest = slowest.max(fill(&mut core, content, LINES));
    }
    // Only the height, and then more output.
    let heights: &[u16] = match kind {
        "higher" => &[60],
        "lower" => &[59, 60],
        "heights" => &[24, 60, 1, 59, 60],
        "empty" => &[61, 60, 59, 60],
        "behind heights" => &[59, 60, 24, 60],
        _ => &[],
    };
    if kind == "behind heights" {
        core.feed(b"\x1b[?1049h");
    }
    for rows in heights {
        core.resize(size(columns, *rows));
    }
    if kind == "behind heights" {
        core.feed(b"\x1b[?1049l");
    }
    if !heights.is_empty() && kind != "empty" {
        // Before the output as well.
        let used = figure("VmRSS") - before;
        println!("resized: {:.1} MiB", used as f64 / 1024.0);
        assert!(used <= LIMIT * 1024);
        slowest = slowest.max(fill(&mut core, content, 2_000));
    }
    if kind == "fragments" {
        slowest = slowest.max(fragment(&mut core, &[480, 2_000].repeat(4), usize::MAX));
    }
    if kind == "many fragments" {
        let lengths: Vec<usize> = (50..=2_050).step_by(50).collect();
        slowest = slowest.max(fragment(&mut core, &lengths.repeat(5), 2_000));
    }
    if kind == "reviewed fragments" {
        // The patterns with which a review got past the limit: 11 rounds from 100 to
        // 2,000 bytes, then three times from 200 to 2,060 in steps of 150.
        let lengths: Vec<usize> = (100..=2_000).step_by(190).collect();
        slowest = slowest.max(fragment(&mut core, &lengths, usize::MAX));
        let lengths: Vec<usize> = (200..=2_060).step_by(150).collect();
        slowest = slowest.max(fragment(&mut core, &lengths.repeat(3), usize::MAX));
    }
    if kind == "wrapped" {
        // One line of text through the whole history. Joining and splitting it must
        // not leave more either.
        let mut out = String::new();
        for n in 0..LINES {
            content(&mut out, n, start.into());
            core.feed(out.as_bytes());
            out.clear();
        }
        for columns in [240, 170, 230, 200] {
            core.resize(size(columns, 60));
        }
    }
    if kind == "behind" {
        core.feed(b"\x1b[?1049h");
        core.resize(size(columns, 60));
        core.feed(b"\x1b[?1049l");
    } else if start != columns {
        core.resize(size(columns, 60));
        // The lines were not wrapped, so all of them are still there.
        assert_eq!(core.scrolled().1 == 0, kind == "alternate");
    }
    if kind == "half" {
        slowest = slowest.max(fill(&mut core, content, LINES));
    }
    println!(
        "\nRESULT {} {} {}",
        figure("VmHWM") - before,
        figure("VmRSS") - before,
        slowest.as_micros()
    );
}

#[test]
#[ignore = "measures the memory of the whole process"]
fn any_content_stays_within_the_limit() {
    if let Ok(case) = std::env::var(CASE) {
        return run(&case);
    }
    let mut cases = Vec::new();
    for columns in [200, 240] {
        cases.extend(
            CONTENTS
                .iter()
                .map(|(name, _)| format!("full|{columns}|{name}")),
        );
    }
    // A wider window needs more for the text itself.
    for kind in [
        "cleared",
        "wider",
        "bit wider",
        "wrapped",
        "behind",
        "half",
        "alternate",
    ] {
        cases.push(format!("{kind}|240|plain text"));
        cases.push(format!("{kind}|240|8 various marks on every cell"));
        cases.push(format!("{kind}|240|mix"));
    }
    for kind in ["higher", "lower", "heights", "behind heights"] {
        cases.push(format!("{kind}|240|plain text"));
        cases.push(format!("{kind}|240|various underline colours"));
    }
    cases.push("empty|240|plain text".into());
    cases.push("fragments|240|plain text".into());
    cases.push("many fragments|240|plain text".into());
    cases.push("reviewed fragments|240|plain text".into());
    // The largest setting, and widths whose limit is not a multiple of the lines that
    // the terminal allocates at a time.
    for (kind, columns) in [("narrow", 24), ("odd", 250), ("odd", 700), ("odd", 1_000)] {
        cases.push(format!("{kind}|{columns}|plain text"));
        cases.push(format!("{kind}|{columns}|various underline colours"));
    }
    cases.push("odd cleared|700|plain text".into());
    // The width with the most lines too many.
    cases.push("odd cleared|799|plain text".into());
    cases.push("odd cleared|799|various underline colours".into());
    cases.push("odd cleared|1000|various underline colours".into());
    let only = std::env::var("TERM_EXTRAS_ONLY").unwrap_or_default();
    cases.retain(|case| case.contains(&only));
    let factor = std::env::var("TERM_SPEED_FACTOR").ok();
    let factor: f64 = factor.map_or(1.0, |factor| factor.parse().unwrap());
    let mut wrong = Vec::new();
    for case in cases {
        let output = Command::new(std::env::current_exe().unwrap())
            .args([
                "any_content_stays_within_the_limit",
                "--ignored",
                "--nocapture",
            ])
            .env(CASE, &case)
            .output()
            .unwrap();
        assert!(output.status.success(), "{case}: {output:?}");
        let output = String::from_utf8(output.stdout).unwrap();
        let result = output.lines().find_map(|line| line.strip_prefix("RESULT "));
        let figures: Vec<usize> = result
            .unwrap()
            .split(' ')
            .map(|figure| figure.parse().unwrap())
            .collect();
        // Changing the width works on the old and the new rows at once.
        let used = figures[usize::from(!case.starts_with("full"))];
        let slowest = figures[2] as f64 / 1e3;
        let limit = match case.split('|').next().unwrap() {
            "wrapped" => LIMIT_WRAPPED,
            "fragments" | "many fragments" | "reviewed fragments" => LIMIT_FRAGMENTS,
            "empty" => 2,
            _ => LIMIT,
        };
        println!(
            "{case}: {:.1} MiB, peak {:.1} MiB (limit {limit}), slowest piece {slowest:.0} ms",
            figures[1] as f64 / 1024.0,
            figures[0] as f64 / 1024.0,
        );
        let refill = case.starts_with("odd cleared") && figures[0] > LIMIT_REFILL * 1024;
        let fragments = limit == LIMIT_FRAGMENTS && figures[0] > PEAK_FRAGMENTS * 1024;
        if used > limit * 1024 || refill || fragments || slowest > 250.0 * factor {
            wrong.push(case);
        }
    }
    assert!(wrong.is_empty(), "{wrong:#?}");
}
