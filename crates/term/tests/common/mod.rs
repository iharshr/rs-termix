//! Shared by the test files. Not every file uses everything.
#![allow(dead_code)]
use rs_termix_term::*;
use std::fmt::Write;

/// Colours that tests can tell apart. The crate has none of its own.
pub fn palette() -> Palette {
    let grey = |n| Rgb::new(n, n, n);
    Palette {
        background: grey(1),
        foreground: grey(2),
        cursor: grey(3),
        cursor_text: grey(4),
        selection: Rgba {
            r: 5,
            g: 5,
            b: 5,
            a: 128,
        },
        selection_text: grey(6),
        matched: Rgba {
            r: 7,
            g: 7,
            b: 7,
            a: 128,
        },
        match_line: grey(8),
        match_current: grey(9),
        match_current_text: grey(10),
        ansi: std::array::from_fn(|i| Rgb::new(i as u8, 100, 200)),
    }
}

pub fn size(columns: u16, rows: u16) -> Size {
    Size {
        columns,
        rows,
        cell: (8, 17),
    }
}

pub fn core(columns: u16, rows: u16) -> Core {
    Core::new(size(columns, rows), DEFAULT_SCROLLBACK, palette())
}

/// A core that has processed `text`, with LF as a new line.
pub fn with(columns: u16, rows: u16, text: &str) -> Core {
    let mut core = core(columns, rows);
    core.feed(text.replace('\n', "\r\n").as_bytes());
    core
}

pub fn at(column: u16, row: u16) -> Cell {
    Cell {
        column,
        row,
        right: false,
    }
}

pub fn right(column: u16, row: u16) -> Cell {
    Cell {
        right: true,
        ..at(column, row)
    }
}

pub fn view(core: &mut Core) -> View {
    let mut view = View::default();
    core.snapshot(&mut view);
    view
}

/// Columns and rows that carry a mark.
pub fn marked(core: &mut Core, mark: Marks) -> Vec<(u16, u16)> {
    let view = view(core);
    let mut found = Vec::new();
    for (y, row) in view.rows.iter().enumerate() {
        for (x, slot) in row.slots.iter().enumerate() {
            if slot.marks.contains(mark) {
                found.push((x as u16, y as u16));
            }
        }
    }
    found
}

pub fn color(color: Color) -> String {
    match color {
        Color::Foreground => "fg".into(),
        Color::Background => "bg".into(),
        Color::Indexed(index) => index.to_string(),
        Color::Rgb(Rgb { r, g, b }) => format!("{r:02x}{g:02x}{b:02x}"),
    }
}

/// How a cell looks beside its character. Empty for plain text.
fn style(slot: &Slot) -> String {
    let mut out = String::new();
    if slot.fg != Color::Foreground {
        let _ = write!(out, " fg={}", color(slot.fg));
    }
    if slot.bg != Color::Background {
        let _ = write!(out, " bg={}", color(slot.bg));
    }
    if slot.attrs != Attrs::empty() {
        let _ = write!(out, " {:?}", slot.attrs);
    }
    if slot.underline != Underline::None {
        let _ = write!(out, " underline={:?}", slot.underline);
    }
    if let Some(underline) = slot.underline_color {
        let _ = write!(out, " underline_color={}", color(underline));
    }
    out
}

/// Everything a program can change, as text that a person can check.
pub fn dump(core: &mut Core) -> String {
    let title = core.take_title();
    let view = view(core);
    let (columns, rows) = core.size();
    let mut out = String::new();
    let _ = writeln!(out, "size {columns}x{rows}");
    let _ = writeln!(out, "history {}", core.scrolled().1);
    let _ = writeln!(out, "title {title:?}");
    let _ = writeln!(out, "modes {:?}", core.modes());
    let cursor = view.rows.iter().find_map(|row| row.cursor);
    let _ = writeln!(
        out,
        "cursor {:?} {cursor:?} blinks={}",
        core.cursor_position(),
        core.cursor_blinks()
    );
    let _ = writeln!(
        out,
        "replies {:?}",
        String::from_utf8(core.take_replies()).unwrap()
    );
    let plain = Colors::new(palette());
    let mut changed: Vec<Color> = (0..=255).map(Color::Indexed).collect();
    changed.extend([Color::Foreground, Color::Background]);
    for name in changed {
        let now = core.colors().resolve(name);
        if now != plain.resolve(name) {
            let _ = writeln!(out, "colour {} = {}", color(name), color(Color::Rgb(now)));
        }
    }
    if core.colors().palette.cursor != plain.palette.cursor {
        let _ = writeln!(
            out,
            "colour cursor = {}",
            color(Color::Rgb(core.colors().palette.cursor))
        );
    }
    for (y, row) in view.rows.iter().enumerate() {
        let text: String = row
            .slots
            .iter()
            .filter(|slot| slot.width != Width::Spacer)
            .flat_map(|slot| {
                std::iter::once(slot.c).chain(slot.combining.iter().flatten().copied())
            })
            .collect();
        let _ = writeln!(out, "{y:2} |{text}|");
    }
    for (y, row) in view.rows.iter().enumerate() {
        let mut from = 0;
        while from < row.slots.len() {
            let look = |x: usize| {
                let link = core.link_at(at(x as u16, y as u16));
                let mut look = style(&row.slots[x]);
                if let Some(link) = link {
                    let _ = write!(look, " link={}", link.address);
                }
                if row.slots[x].width != Width::Narrow {
                    look.push_str(" wide");
                }
                look
            };
            let first = look(from);
            let mut end = from + 1;
            while end < row.slots.len() && look(end) == first {
                end += 1;
            }
            if !first.is_empty() {
                let _ = writeln!(out, "row {y} columns {from}..{end}:{first}");
            }
            from = end;
        }
    }
    // The end of the history and everything above it, as it would be copied.
    if core.scrolled().1 > 0 {
        core.select(Select::All);
        let _ = writeln!(
            out,
            "all text\n{}",
            core.selection_text().unwrap_or_default()
        );
        core.select(Select::Clear);
    }
    out
}
