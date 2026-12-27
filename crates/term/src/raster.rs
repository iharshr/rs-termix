//! Cells to pixels.
use crate::{
    Attrs, Color, Colors, CursorShape, Fonts, Marks, Rgb, Rgba, Row, Slot, Underline, Width,
    fonts::{self, Glyph, Metrics, Style},
};

/// Draws the rows of one terminal.
pub struct Raster {
    fonts: Fonts,
    /// Kept between calls, so that drawing allocates nothing.
    looks: Vec<Look>,
}

/// How a cell is drawn, with all colours resolved.
#[derive(Clone, Copy)]
struct Look {
    fg: Rgb,
    bg: Rgb,
    /// Of the underline.
    line: Rgb,
    underline: Underline,
    strike: bool,
    hidden: bool,
    /// The line below an ordinary search match.
    matched: bool,
}

impl Raster {
    pub fn new(fonts: Fonts) -> Self {
        Self {
            fonts,
            looks: Vec::new(),
        }
    }

    pub fn cell(&self) -> (u32, u32) {
        self.fonts.cell()
    }

    /// To change the size and for the fallback fonts. After a new size, or an answer
    /// to `Fonts::missing`, rows that were drawn before are out of date.
    pub fn fonts(&mut self) -> &mut Fonts {
        &mut self.fonts
    }

    /// Draws one row into `out`: three bytes for each pixel, `slots × cell width`
    /// pixels wide and one cell high.
    ///
    /// `false`: the row has to be drawn again. Either `out` has another size, as after
    /// a change of the cell size, and was left alone. Or a character was left out
    /// because its font is not known yet; then draw the row again after the answers to
    /// `Fonts::missing`.
    ///
    /// Not generic and not inlined, so that it is compiled with the optimisation level
    /// of this crate.
    #[inline(never)]
    pub fn row(&mut self, row: &Row, colors: &Colors, out: &mut [u8]) -> bool {
        let metrics = self.fonts.metrics();
        let slots = &row.slots;
        let size = slots.len() * metrics.width * metrics.height * 3;
        if out.len() != size {
            return false;
        }
        if slots.is_empty() {
            return true;
        }
        let mut canvas = Canvas {
            width: slots.len() * metrics.width,
            height: metrics.height,
            out,
        };
        self.look_at(row, colors);
        canvas.backgrounds(&self.looks, metrics.width);

        let mut complete = true;
        for (column, slot) in slots.iter().enumerate() {
            if column > 0 && covered(slots, column) {
                continue;
            }
            let next = slots.get(column + 1);
            let wide = next.is_some() && covered(slots, column + 1);
            let look = self.looks[column];
            let span = Span {
                x: column * metrics.width,
                width: metrics.width * if wide { 2 } else { 1 },
            };
            if look.underline != Underline::None {
                canvas.underline(&look, span, &metrics, &mut self.fonts);
            }
            if !look.hidden && (slot.c != ' ' || slot.combining.is_some()) {
                // An icon may use the next cell if nothing is there. On another
                // background its colour could be invisible.
                let room = !wide
                    && is_icon(slot.c)
                    && next.is_some_and(is_empty)
                    && self.looks[column + 1].bg == look.bg
                    && !row
                        .cursor
                        .is_some_and(|cursor| usize::from(cursor.column) == column + 1);
                complete &= self.character(slot, look.fg, span, room, &mut canvas);
            }
            if look.strike {
                canvas.fill(span.x, span.width, metrics.strike, metrics.line, look.fg);
            }
            // Over everything, because the tint alone is hard to see.
            if look.matched {
                let height = metrics.hair.min(metrics.height);
                let color = colors.palette.match_line;
                canvas.fill(span.x, span.width, metrics.height - height, height, color);
            }
        }
        if let Some(cursor) = row.cursor {
            let x = usize::from(cursor.column) * metrics.width;
            let width = metrics.width * if cursor.wide { 2 } else { 1 };
            let color = colors.palette.cursor;
            let (line, thick, height) = (metrics.line, metrics.cursor, metrics.height);
            match cursor.shape {
                // Part of the colours of the cell.
                CursorShape::Block => {}
                CursorShape::Bar => canvas.fill(x, thick.min(width), 0, height, color),
                CursorShape::Underline => {
                    let thick = thick.min(height);
                    canvas.fill(x, width, height - thick, thick, color);
                }
                CursorShape::Hollow => {
                    canvas.fill(x, width, 0, line, color);
                    canvas.fill(x, width, height.saturating_sub(line), line, color);
                    canvas.fill(x, line, 0, height, color);
                    canvas.fill(x + width.saturating_sub(line), line, 0, height, color);
                }
            }
        }
        complete
    }

    /// Fills `looks`.
    fn look_at(&mut self, row: &Row, colors: &Colors) {
        self.looks.clear();
        for column in 0..row.slots.len() {
            let look = if column > 0 && covered(&row.slots, column) {
                self.looks[column - 1]
            } else {
                look(&row.slots[column], colors)
            };
            self.looks.push(look);
        }
        if let Some(cursor) = row.cursor
            && cursor.shape == CursorShape::Block
        {
            let first = usize::from(cursor.column);
            let last = first + usize::from(cursor.wide);
            for look in self.looks.iter_mut().take(last + 1).skip(first) {
                look.bg = colors.palette.cursor;
                look.fg = colors.palette.cursor_text;
                look.line = look.fg;
                look.matched = false;
            }
        }
    }

    /// `false` if a font is not known yet.
    fn character(
        &mut self,
        slot: &Slot,
        color: Rgb,
        span: Span,
        room: bool,
        canvas: &mut Canvas<'_>,
    ) -> bool {
        let style = Style {
            bold: slot.attrs.contains(Attrs::BOLD),
            italic: slot.attrs.contains(Attrs::ITALIC),
        };
        let wide = slot.width == Width::Wide;
        let mut marks = slot.combining.as_deref().unwrap_or_default();
        let mut base = slot.c;
        // The font knows better where an accent belongs, above all on a capital.
        if let [mark, rest @ ..] = marks
            && let Some(whole) = self.fonts.composed(base, *mark)
        {
            (base, marks) = (whole, rest);
        }
        let mut complete = true;
        let mut pen = (span.x + span.width) as i32;
        if !fonts::is_blank(base) {
            match self.fonts.glyph(base, style, wide) {
                Ok(glyph) => {
                    let spare = (span.width as i32 - glyph.advance).max(0) / 2;
                    let limit = Span {
                        width: span.width * if room { 2 } else { 1 },
                        ..span
                    };
                    let x = span.x as i32 + spare;
                    pen -= spare;
                    canvas.glyph(&glyph, self.fonts.pixels(&glyph), x, limit, color);
                }
                Err(fonts::Waiting) => complete = false,
            }
        }
        for &mark in marks {
            if fonts::is_blank(mark) {
                continue;
            }
            match self.fonts.glyph(mark, style, wide) {
                Ok(glyph) => {
                    // Marks without a width of their own are drawn to the left, over
                    // the character before.
                    let x = if glyph.advance == 0 {
                        pen
                    } else {
                        span.x as i32 + (span.width as i32 - glyph.advance).max(0) / 2
                    };
                    canvas.glyph(&glyph, self.fonts.pixels(&glyph), x, span, color);
                }
                Err(fonts::Waiting) => complete = false,
            }
        }
        complete
    }
}

/// Whether the wide character before covers this cell.
fn covered(slots: &[Slot], column: usize) -> bool {
    slots[column].width == Width::Spacer && slots[column - 1].width == Width::Wide
}

fn is_empty(slot: &Slot) -> bool {
    slot.c == ' ' && slot.combining.is_none() && slot.width == Width::Narrow
}

/// Private use, where fonts for programs have their icons.
fn is_icon(c: char) -> bool {
    matches!(c, '\u{e000}'..='\u{f8ff}' | '\u{f0000}'..='\u{10ffff}') && !crate::boxes::covers(c)
}

fn look(slot: &Slot, colors: &Colors) -> Look {
    let palette = &colors.palette;
    let attrs = slot.attrs;
    let fg = match slot.fg {
        Color::Indexed(index @ 0..8) if attrs.contains(Attrs::BOLD) => Color::Indexed(index + 8),
        color => color,
    };
    let (mut fg, mut bg) = (colors.resolve(fg), colors.resolve(slot.bg));
    if attrs.contains(Attrs::DIM) {
        fg = Rgb::new(dim(fg.r), dim(fg.g), dim(fg.b));
    }
    if attrs.contains(Attrs::REVERSE) {
        std::mem::swap(&mut fg, &mut bg);
    }
    let mut line = slot
        .underline_color
        .map_or(fg, |color| colors.resolve(color));
    // Later marks lie over earlier ones.
    let mut matched = false;
    if slot.marks.contains(Marks::MATCH) {
        bg = over(palette.matched, bg);
        matched = true;
    }
    for (mark, back, front) in [
        (
            Marks::SELECTED,
            over(palette.selection, palette.background),
            palette.selection_text,
        ),
        (
            Marks::CURRENT,
            palette.match_current,
            palette.match_current_text,
        ),
    ] {
        if slot.marks.contains(mark) {
            (fg, bg, line, matched) = (front, back, front, false);
        }
    }
    let mut underline = slot.underline;
    if underline == Underline::None && slot.marks.contains(Marks::LINK) {
        underline = Underline::Single;
    }
    let hidden = attrs.contains(Attrs::HIDDEN);
    Look {
        fg,
        bg,
        line,
        underline: if hidden { Underline::None } else { underline },
        strike: attrs.contains(Attrs::STRIKE) && !hidden,
        hidden,
        matched,
    }
}

fn dim(value: u8) -> u8 {
    (u16::from(value) * 2 / 3) as u8
}

fn mix(under: u8, over: u8, alpha: u8) -> u8 {
    let alpha = u32::from(alpha);
    ((u32::from(under) * (255 - alpha) + u32::from(over) * alpha + 127) / 255) as u8
}

/// Lays a colour over the first pixels of `row`, as many as `mask` has. Most of the
/// time of a frame is spent here.
fn blend_row(row: &mut [[u8; 3]], over: [u8; 3], mask: &[u8]) {
    // Three values at once, each in 16 bits of its own.
    const ONES: u64 = 0x1_0001_0001;
    let lanes = |[r, g, b]: [u8; 3]| u64::from(r) | u64::from(g) << 16 | u64::from(b) << 32;
    let color = lanes(over);
    for (pixel, &alpha) in row.iter_mut().zip(mask) {
        match alpha {
            0 => {}
            255 => *pixel = over,
            _ => {
                let alpha = u64::from(alpha);
                let sum = lanes(*pixel) * (255 - alpha) + color * alpha + 127 * ONES;
                // Exactly `sum / 255` for sums below 65,535: the same as `mix`.
                let whole = sum + ONES + ((sum >> 8) & (0xff * ONES));
                *pixel = [(whole >> 8) as u8, (whole >> 24) as u8, (whole >> 40) as u8];
            }
        }
    }
}

fn over(color: Rgba, under: Rgb) -> Rgb {
    Rgb::new(
        mix(under.r, color.r, color.a),
        mix(under.g, color.g, color.a),
        mix(under.b, color.b, color.a),
    )
}

/// Pixels of a character from left to right.
#[derive(Clone, Copy)]
struct Span {
    x: usize,
    width: usize,
}

struct Canvas<'a> {
    width: usize,
    height: usize,
    out: &'a mut [u8],
}

impl Canvas<'_> {
    fn backgrounds(&mut self, looks: &[Look], cell: usize) {
        let line = self.width * 3;
        let (first, rest) = self.out.split_at_mut(line);
        for (look, pixels) in looks.iter().zip(first.chunks_exact_mut(cell * 3)) {
            for pixel in pixels.as_chunks_mut::<3>().0 {
                *pixel = [look.bg.r, look.bg.g, look.bg.b];
            }
        }
        for below in rest.chunks_exact_mut(line) {
            below.copy_from_slice(first);
        }
    }

    fn pixels(&mut self, x: usize, width: usize, y: usize) -> &mut [[u8; 3]] {
        let end = (x + width).min(self.width);
        if y >= self.height || x >= end {
            return &mut [];
        }
        let line = y * self.width;
        let bytes = &mut self.out[(line + x) * 3..(line + end) * 3];
        bytes.as_chunks_mut::<3>().0
    }

    fn fill(&mut self, x: usize, width: usize, y: usize, height: usize, color: Rgb) {
        for y in y..y + height {
            self.pixels(x, width, y).fill([color.r, color.g, color.b]);
        }
    }

    /// Draws the part of a glyph that lies in `limit`. `x` is its position.
    fn glyph(&mut self, glyph: &Glyph, data: &[u8], x: i32, limit: Span, color: Rgb) {
        let left = x + glyph.left;
        let first = (limit.x as i32).max(left);
        let end = ((limit.x + limit.width).min(self.width) as i32).min(left + glyph.width as i32);
        let top = glyph.top.max(0);
        let below = (self.height as i32).min(glyph.top + glyph.height as i32);
        if first >= end || top >= below {
            return;
        }
        let (skip, width) = ((first - left) as usize, (end - first) as usize);
        let over = [color.r, color.g, color.b];
        let size = if glyph.color { 4 } else { 1 };
        let masks = data
            .chunks_exact(glyph.width * size)
            .skip((top - glyph.top) as usize);
        let pixels = self.out.as_chunks_mut::<3>().0;
        let rows = pixels[top as usize * self.width..below as usize * self.width]
            .chunks_exact_mut(self.width);
        for (row, mask) in rows.zip(masks) {
            let row = &mut row[first as usize..];
            let mask = &mask[skip * size..(skip + width) * size];
            if glyph.color {
                for (pixel, [r, g, b, a]) in row.iter_mut().zip(mask.as_chunks::<4>().0) {
                    for (under, over) in pixel.iter_mut().zip([r, g, b]) {
                        let rest = u32::from(*under) * u32::from(255 - a) / 255;
                        *under = (u32::from(*over) + rest).min(255) as u8;
                    }
                }
            } else {
                blend_row(row, over, mask);
            }
        }
    }

    fn underline(&mut self, look: &Look, span: Span, metrics: &Metrics, fonts: &mut Fonts) {
        let (line, color) = (metrics.line, look.line);
        let y = metrics.underline;
        match look.underline {
            Underline::None => {}
            Underline::Single => self.fill(span.x, span.width, y, line, color),
            Underline::Double => {
                let y = y.min(metrics.height.saturating_sub(3 * line));
                self.fill(span.x, span.width, y, line, color);
                self.fill(span.x, span.width, y + 2 * line, line, color);
            }
            Underline::Curly => {
                let wave = fonts.wave();
                for x in (span.x..span.x + span.width).step_by(metrics.width) {
                    self.glyph(&wave, fonts.pixels(&wave), x as i32, span, color);
                }
            }
            Underline::Dotted => {
                // Counted from the start of the row, so that cells of an odd width join.
                for x in (span.x..span.x + span.width).filter(|x| x / line % 2 == 0) {
                    self.fill(x, 1, y, line, color);
                }
            }
            Underline::Dashed => {
                // One dash for each cell.
                let dash = metrics.width - metrics.width / 3;
                for x in (span.x..span.x + span.width).step_by(metrics.width) {
                    self.fill(x, dash, y, line, color);
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_piece_of_a_row_is_mixed_like_one_value() {
        let mask: Vec<u8> = (0..=255).collect();
        for under in 0..=255 {
            for over in [0, 1, 100, 127, 128, 254, 255] {
                let mut pixels = vec![[under, 255, over]; 300];
                blend_row(&mut pixels, [over, 0, under], &mask);
                assert!(pixels[256..].iter().all(|&p| p == [under, 255, over]));
                for (pixel, &alpha) in pixels.into_iter().zip(&mask) {
                    let expected = [
                        mix(under, over, alpha),
                        mix(255, 0, alpha),
                        mix(over, under, alpha),
                    ];
                    assert_eq!(pixel, expected, "{under} {over} {alpha}");
                }
            }
        }
    }
}
