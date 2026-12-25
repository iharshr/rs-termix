//! Per-session VT state and bounded software rasterization, independent of a window.
use ab_glyph::{Font, FontRef, PxScale, ScaleFont, point};
use slint::{Image, Rgb8Pixel, SharedPixelBuffer};
use std::{cell::RefCell, collections::HashMap, num::NonZeroU16};
const CW: u32 = 9;
const CH: u32 = 18;
const MAX_COLS: u16 = 240;
const MAX_ROWS: u16 = 100;
const FG: [u8; 3] = [218, 224, 235];
const BG: [u8; 3] = [15, 19, 28];
struct Raster {
    x: i32,
    y: i32,
    w: u32,
    alpha: Vec<u8>,
}
pub(super) struct Screen {
    parser: vt100::Parser,
    font: FontRef<'static>,
    glyphs: RefCell<HashMap<char, Raster>>,
}
impl Screen {
    pub(super) fn new() -> Self {
        Self {
            parser: vt100::Parser::new(nz(24), nz(80), 2000),
            font: FontRef::try_from_slice(include_bytes!("../../fonts/JetBrainsMono-Regular.ttf"))
                .expect("bundled terminal font"),
            glyphs: RefCell::new(HashMap::new()),
        }
    }
    pub(super) fn process(&mut self, bytes: &[u8]) {
        self.parser.process(bytes);
    }

    pub(super) fn size(&self) -> (u16, u16) {
        let (rows, columns) = self.parser.screen().size();
        (columns.get(), rows.get())
    }
    /// Logical pixels below the row of the cursor.
    pub(super) fn room(&self) -> f32 {
        let screen = self.parser.screen();
        let used = screen.cursor_position().0 + 1;
        (u32::from(screen.size().0.get().saturating_sub(used)) * CH) as f32
    }
    /// Pixel bounds become cells. The cap bounds both VT state and pixel allocation.
    pub(super) fn resize(&mut self, width: u32, height: u32) -> Option<(u16, u16)> {
        let cols = (width / CW).clamp(1, u32::from(MAX_COLS)) as u16;
        let rows = (height / CH).clamp(1, u32::from(MAX_ROWS)) as u16;
        if self.parser.screen().size() == (nz(rows), nz(cols)) {
            return None;
        }
        self.parser.set_size(nz(rows), nz(cols));
        Some((cols, rows))
    }
    /// Slint wheel deltas are logical pixels; preserve at least one line per event.
    pub(super) fn scroll(&mut self, delta: f32) {
        if !delta.is_finite() || delta == 0.0 {
            return;
        }
        let lines = (delta.abs() / CH as f32).ceil().clamp(1.0, 2000.0) as usize;
        let old = self.parser.screen().scrollback();
        self.parser.screen_mut().set_scrollback(if delta > 0.0 {
            old.saturating_add(lines)
        } else {
            old.saturating_sub(lines)
        });
    }
    pub(super) fn bottom(&mut self) {
        self.parser.screen_mut().set_scrollback(0);
    }
    pub(super) fn text(&self) -> String {
        self.parser.screen().contents()
    }
    pub(super) fn paste(&self, text: &str) -> Vec<u8> {
        // Strip ESC and C1 controls, including injected bracket terminators. Keep
        // human text, tabs and newlines; normalize CRLF rather than doubling Enter.
        let clean = text.replace("\r\n", "\n").replace('\r', "\n");
        let clean: String = clean
            .chars()
            .filter(|c| !c.is_control() || *c == '\t' || *c == '\n')
            .collect();
        if self.parser.screen().bracketed_paste() {
            format!("\x1b[200~{clean}\x1b[201~").into_bytes()
        } else {
            clean.replace('\n', "\r").into_bytes()
        }
    }
    pub(super) fn encode(&self, text: &str, ctrl: bool, alt: bool, shift: bool) -> Vec<u8> {
        use slint::platform::Key;
        let mut chars = text.chars();
        let Some(c) = chars.next() else { return vec![] };
        let single = chars.next().is_none();
        let modifier = 1 + u8::from(shift) + 2 * u8::from(alt) + 4 * u8::from(ctrl);
        if single {
            let directional = [
                (Key::UpArrow, 'A'),
                (Key::DownArrow, 'B'),
                (Key::RightArrow, 'C'),
                (Key::LeftArrow, 'D'),
                (Key::Home, 'H'),
                (Key::End, 'F'),
            ];
            for (key, end) in directional {
                if c == char::from(key) {
                    return if modifier > 1 {
                        format!("\x1b[1;{modifier}{end}").into_bytes()
                    } else if self.parser.screen().application_cursor() {
                        format!("\x1bO{end}").into_bytes()
                    } else {
                        format!("\x1b[{end}").into_bytes()
                    };
                }
            }
            for (key, n) in [
                (Key::Insert, 2),
                (Key::Delete, 3),
                (Key::PageUp, 5),
                (Key::PageDown, 6),
                (Key::F5, 15),
                (Key::F6, 17),
                (Key::F7, 18),
                (Key::F8, 19),
                (Key::F9, 20),
                (Key::F10, 21),
                (Key::F11, 23),
                (Key::F12, 24),
            ] {
                if c == char::from(key) {
                    return if modifier > 1 {
                        format!("\x1b[{n};{modifier}~").into_bytes()
                    } else {
                        format!("\x1b[{n}~").into_bytes()
                    };
                }
            }
            for (key, end) in [
                (Key::F1, 'P'),
                (Key::F2, 'Q'),
                (Key::F3, 'R'),
                (Key::F4, 'S'),
            ] {
                if c == char::from(key) {
                    return if modifier > 1 {
                        format!("\x1b[1;{modifier}{end}").into_bytes()
                    } else {
                        format!("\x1bO{end}").into_bytes()
                    };
                }
            }
            if c == char::from(Key::Backtab) || c == char::from(Key::Tab) && shift {
                return b"\x1b[Z".to_vec();
            }
        }
        let mut out = if single && (c == char::from(Key::Return) || c == '\r' || c == '\n') {
            vec![b'\r']
        } else if single && c == char::from(Key::Backspace) {
            vec![if ctrl { 8 } else { 127 }]
        } else if single && c == char::from(Key::Escape) {
            vec![27]
        } else if single && c == char::from(Key::Tab) {
            vec![9]
        } else if single && ctrl {
            match c.to_ascii_uppercase() {
                '@' | ' ' | '2' => vec![0],
                'A'..='Z' | '['..='_' => vec![(c.to_ascii_uppercase() as u8) & 31],
                '?' | '8' => vec![127],
                '3' => vec![27],
                '4' => vec![28],
                '5' => vec![29],
                '6' => vec![30],
                '7' => vec![31],
                _ => vec![],
            }
        } else {
            // Slint encodes modifier/media keys in the private-use area; never
            // send those synthetic key markers to a remote shell.
            text.chars()
                .filter(|c| !(('\u{e000}'..='\u{f8ff}').contains(c)) && !c.is_control())
                .collect::<String>()
                .into_bytes()
        };
        if alt && !out.is_empty() {
            out.insert(0, 27);
        }
        out
    }
    pub(super) fn image(&self) -> Image {
        let screen = self.parser.screen();
        let (rows, cols) = screen.size();
        let (rows, cols) = (rows.get(), cols.get());
        let width = u32::from(cols) * CW;
        let height = u32::from(rows) * CH;
        let mut buffer = SharedPixelBuffer::<Rgb8Pixel>::new(width, height);
        let pixels = buffer.make_mut_slice();
        for row in 0..rows {
            for col in 0..cols {
                let Some(cell) = screen.cell(row, col) else {
                    continue;
                };
                let bg = if cell.inverse() {
                    color(cell.fgcolor(), FG, cell.bold())
                } else {
                    color(cell.bgcolor(), BG, false)
                };
                let x = u32::from(col) * CW;
                let y = u32::from(row) * CH;
                for py in y..y + CH {
                    for px in x..x + CW {
                        pixels[(py * width + px) as usize] = Rgb8Pixel::new(bg[0], bg[1], bg[2]);
                    }
                }
            }
        }
        // Paint glyphs after all cell backgrounds, so a double-width glyph is
        // not erased by the background of its continuation cell.
        let mut cache = self.glyphs.borrow_mut();
        for row in 0..rows {
            for col in 0..cols {
                let Some(cell) = screen.cell(row, col) else {
                    continue;
                };
                if cell.is_wide_continuation() {
                    continue;
                }
                let mut fg = color(cell.fgcolor(), FG, cell.bold());
                if cell.inverse() {
                    fg = color(cell.bgcolor(), BG, false);
                }
                if cell.dim() {
                    for v in &mut fg {
                        *v = (*v as u16 * 2 / 3) as u8;
                    }
                }
                let x = i32::from(col) * CW as i32;
                let y = i32::from(row) * CH as i32;
                let scaled = self.font.as_scaled(PxScale::from(16.0));
                let mut advance = 0.0f32;
                for (index, ch) in cell.contents().chars().enumerate() {
                    let glyph_advance = scaled.h_advance(self.font.glyph_id(ch));
                    let offset = if index > 0 && glyph_advance == 0.0 {
                        advance.round() as i32
                    } else {
                        0
                    };
                    if index == 0 {
                        advance = glyph_advance;
                    }
                    if cache.len() >= 2048 && !cache.contains_key(&ch) {
                        cache.clear();
                    }
                    let glyph = cache.entry(ch).or_insert_with(|| self.raster(ch));
                    for (i, &a) in glyph.alpha.iter().enumerate() {
                        if a == 0 {
                            continue;
                        }
                        let px = x + offset + glyph.x + (i as u32 % glyph.w) as i32;
                        let py = y + glyph.y + (i as u32 / glyph.w) as i32;
                        if px < x
                            || px >= x + CW as i32 * if cell.is_wide() { 2 } else { 1 }
                            || py < y
                            || py >= y + CH as i32
                            || px < 0
                            || px >= width as i32
                            || py < 0
                            || py >= height as i32
                        {
                            continue;
                        }
                        blend(&mut pixels[(py as u32 * width + px as u32) as usize], fg, a);
                        if cell.bold()
                            && px + 1 < width as i32
                            && px + 1 < x + CW as i32 * if cell.is_wide() { 2 } else { 1 }
                        {
                            blend(
                                &mut pixels[(py as u32 * width + px as u32 + 1) as usize],
                                fg,
                                a / 2,
                            );
                        }
                    }
                }
                if cell.underline() {
                    for px in
                        x as u32..((x as u32 + CW * if cell.is_wide() { 2 } else { 1 }).min(width))
                    {
                        pixels[((y as u32 + CH - 2) * width + px) as usize] =
                            Rgb8Pixel::new(fg[0], fg[1], fg[2]);
                    }
                }
            }
        }
        if !screen.hide_cursor() && screen.scrollback() == 0 {
            let (row, col) = screen.cursor_position();
            if row < rows && col < cols {
                for y in u32::from(row) * CH + CH - 2..u32::from(row + 1) * CH {
                    for x in u32::from(col) * CW..u32::from(col + 1) * CW {
                        pixels[(y * width + x) as usize] = Rgb8Pixel::new(220, 230, 245);
                    }
                }
            }
        }
        Image::from_rgb8(buffer)
    }
    fn raster(&self, ch: char) -> Raster {
        let scaled = self.font.as_scaled(PxScale::from(16.0));
        let mut glyph = scaled.scaled_glyph(ch);
        glyph.position = point(0.0, scaled.ascent() + 1.0);
        if let Some(outlined) = self.font.outline_glyph(glyph) {
            let bounds = outlined.px_bounds();
            let w = bounds.width() as u32;
            let h = bounds.height() as u32;
            let mut alpha = vec![0; (w * h) as usize];
            outlined.draw(|x, y, a| alpha[(y * w + x) as usize] = (a * 255.0) as u8);
            Raster {
                x: bounds.min.x as i32,
                y: bounds.min.y as i32,
                w,
                alpha,
            }
        } else {
            Raster {
                x: 0,
                y: 0,
                w: 0,
                alpha: vec![],
            }
        }
    }
}
fn nz(value: u16) -> NonZeroU16 {
    NonZeroU16::new(value).expect("positive terminal dimension")
}
fn blend(pixel: &mut Rgb8Pixel, color: [u8; 3], alpha: u8) {
    let a = u32::from(alpha);
    let inv = 255 - a;
    pixel.r = ((u32::from(pixel.r) * inv + u32::from(color[0]) * a) / 255) as u8;
    pixel.g = ((u32::from(pixel.g) * inv + u32::from(color[1]) * a) / 255) as u8;
    pixel.b = ((u32::from(pixel.b) * inv + u32::from(color[2]) * a) / 255) as u8;
}
fn color(color: vt100::Color, default: [u8; 3], bold: bool) -> [u8; 3] {
    const ANSI: [[u8; 3]; 16] = [
        [22, 26, 34],
        [214, 78, 82],
        [93, 190, 122],
        [222, 182, 93],
        [91, 147, 225],
        [179, 122, 211],
        [83, 183, 194],
        [201, 207, 219],
        [99, 108, 127],
        [255, 112, 117],
        [128, 221, 153],
        [248, 211, 124],
        [135, 179, 255],
        [212, 160, 245],
        [126, 221, 229],
        [244, 247, 255],
    ];
    match color {
        vt100::Color::Default => default,
        vt100::Color::Rgb(r, g, b) => [r, g, b],
        vt100::Color::Idx(i) => match i {
            0..=7 => ANSI[usize::from(i) + if bold { 8 } else { 0 }],
            8..=15 => ANSI[usize::from(i)],
            16..=231 => {
                let i = i - 16;
                let levels = [0, 95, 135, 175, 215, 255];
                [
                    levels[usize::from(i / 36)],
                    levels[usize::from(i / 6 % 6)],
                    levels[usize::from(i % 6)],
                ]
            }
            232..=255 => [8 + (i - 232) * 10; 3],
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn key(key: slint::platform::Key) -> String {
        char::from(key).to_string()
    }
    #[test]
    fn screen_ansi_unicode_and_resize() {
        let mut s = Screen::new();
        s.process(b"\x1b[31;44;1mred\x1b[0m\r\n");
        s.process("café 界".as_bytes());
        assert!(s.text().contains("café 界"));
        let cell = s.parser.screen().cell(0, 0).unwrap();
        assert_eq!(cell.fgcolor(), vt100::Color::Idx(1));
        assert_eq!(cell.bgcolor(), vt100::Color::Idx(4));
        assert!(cell.bold());
        assert_eq!(s.resize(720, 432), None);
        assert_eq!(s.resize(u32::MAX, u32::MAX), Some((MAX_COLS, MAX_ROWS)));
        assert_eq!(s.resize(0, 0), Some((1, 1)));
    }
    #[test]
    fn screen_keys_application_and_modifiers() {
        use slint::platform::Key;
        let mut s = Screen::new();
        assert_eq!(s.encode(&key(Key::Return), false, false, false), b"\r");
        assert_eq!(s.encode(&key(Key::Backspace), false, false, false), [127]);
        assert_eq!(s.encode(&key(Key::UpArrow), false, false, false), b"\x1b[A");
        s.process(b"\x1b[?1h");
        assert_eq!(s.encode(&key(Key::UpArrow), false, false, false), b"\x1bOA");
        assert_eq!(
            s.encode(&key(Key::UpArrow), true, false, false),
            b"\x1b[1;5A"
        );
        assert_eq!(s.encode(&key(Key::F12), false, false, false), b"\x1b[24~");
        assert_eq!(s.encode(&key(Key::Tab), false, false, true), b"\x1b[Z");
        assert_eq!(s.encode("c", true, false, false), [3]);
        assert_eq!(s.encode("x", false, true, false), b"\x1bx");
        assert_eq!(s.encode("é", false, false, false), "é".as_bytes());
        assert!(s.encode(&key(Key::Shift), false, false, true).is_empty());
    }
    #[test]
    fn screen_room_is_what_the_cursor_left_free() {
        let mut s = Screen::new();
        assert_eq!(s.room(), 23.0 * 18.0);
        s.process(b"one\r\ntwo\r\n");
        assert_eq!(s.room(), 21.0 * 18.0);
        s.process(&b"line\r\n".repeat(40));
        assert_eq!(s.room(), 0.0);
    }
    #[test]
    fn screen_paste_and_bounded_scrollback() {
        let mut s = Screen::new();
        assert_eq!(s.paste("a\r\nb\x03"), b"a\rb");
        s.process(b"\x1b[?2004h");
        let paste = s.paste("hello\x1b[201~\u{009b}bye");
        assert_eq!(paste, b"\x1b[200~hello[201~bye\x1b[201~");
        for _ in 0..2100 {
            s.process(b"line\r\n");
        }
        s.scroll(f32::MAX);
        assert!(s.parser.screen().scrollback() <= 2000);
        s.bottom();
        assert_eq!(s.parser.screen().scrollback(), 0);
    }
    #[test]
    fn screen_raster_and_ansi_palette() {
        let s = Screen::new();
        let glyph = s.raster('M');
        assert!(!glyph.alpha.is_empty());
        assert!(glyph.alpha.iter().any(|a| *a > 0));
        assert_eq!(color(vt100::Color::Idx(196), FG, false), [255, 0, 0]);
        assert_eq!(color(vt100::Color::Idx(255), FG, false), [238, 238, 238]);
        assert_eq!(color(vt100::Color::Rgb(1, 2, 3), FG, false), [1, 2, 3]);
    }
}
