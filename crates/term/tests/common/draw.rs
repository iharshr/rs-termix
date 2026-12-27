//! Drawing for the test files, with the colours of the app.
#![allow(dead_code)]
use rs_termix_term::*;

const fn hex(value: u32) -> Rgb {
    Rgb::new((value >> 16) as u8, (value >> 8) as u8, value as u8)
}

pub const BACKGROUND: Rgb = hex(0x0c0d0b);
pub const FOREGROUND: Rgb = hex(0xeceee8);
pub const CURSOR: Rgb = hex(0xf59145);
pub const CURSOR_TEXT: Rgb = hex(0x17110b);
pub const WARN: Rgb = hex(0xf0c060);

/// The palette of the app as in the design, except for the ANSI colours: those are
/// the ones of xterm.
pub fn app_palette() -> Palette {
    let alpha = |Rgb { r, g, b }, a| Rgba { r, g, b, a };
    Palette {
        background: BACKGROUND,
        foreground: FOREGROUND,
        cursor: CURSOR,
        cursor_text: CURSOR_TEXT,
        selection: alpha(CURSOR, 0x40),
        selection_text: FOREGROUND,
        matched: alpha(WARN, 0x1f),
        match_line: WARN,
        match_current: WARN,
        match_current_text: CURSOR_TEXT,
        ansi: [
            0x000000, 0xcd0000, 0x00cd00, 0xcdcd00, 0x0000ee, 0xcd00cd, 0x00cdcd, 0xe5e5e5,
            0x7f7f7f, 0xff0000, 0x00ff00, 0xffff00, 0x5c5cff, 0xff00ff, 0x00ffff, 0xffffff,
        ]
        .map(hex),
    }
}

/// A picture of some rows.
pub struct Picture {
    pub width: usize,
    pub height: usize,
    /// Of a cell.
    pub cell: (usize, usize),
    pub data: Vec<u8>,
    /// What `Raster::row` said for each row.
    pub complete: Vec<bool>,
}

impl Picture {
    pub fn at(&self, x: usize, y: usize) -> Rgb {
        assert!(x < self.width && y < self.height, "{x}, {y}");
        let at = (y * self.width + x) * 3;
        Rgb::new(self.data[at], self.data[at + 1], self.data[at + 2])
    }

    /// The pixels of a cell, from left to right and from top to bottom.
    pub fn cell(&self, column: usize, row: usize) -> Vec<Rgb> {
        let (width, height) = self.cell;
        (0..width * height)
            .map(|n| self.at(column * width + n % width, row * height + n / width))
            .collect()
    }

    /// Rows of pixels of the cell in which every pixel has this colour.
    pub fn full_rows(&self, column: usize, row: usize, color: Rgb) -> Vec<usize> {
        let cell = self.cell(column, row);
        let rows = cell.chunks(self.cell.0).enumerate();
        rows.filter(|(_, pixels)| pixels.iter().all(|&pixel| pixel == color))
            .map(|(y, _)| y)
            .collect()
    }

    pub fn ppm(&self) -> Vec<u8> {
        let mut out = format!("P6\n{} {}\n255\n", self.width, self.height).into_bytes();
        out.extend(&self.data);
        out
    }
}

pub fn paint(raster: &mut Raster, view: &View) -> Picture {
    let (width, height) = raster.cell();
    let cell = (width as usize, height as usize);
    let width = usize::from(view.columns) * cell.0;
    let mut data = vec![0x55; width * view.rows.len() * cell.1 * 3];
    let colors = view.colors.as_ref().unwrap();
    let complete = view
        .rows
        .iter()
        .zip(data.chunks_mut(width * cell.1 * 3))
        .map(|(row, out)| raster.row(row, colors, out))
        .collect();
    Picture {
        width,
        height: view.rows.len() * cell.1,
        cell,
        data,
        complete,
    }
}

pub fn screen(columns: u16, rows: u16, text: &str) -> Core {
    let size = Size {
        columns,
        rows,
        cell: (8, 17),
    };
    let mut core = Core::new(size, 100, app_palette());
    core.feed(text.replace('\n', "\r\n").as_bytes());
    core
}

pub fn raster(scale: f32) -> Raster {
    Raster::new(Fonts::new(13.0, scale))
}

pub fn snap(core: &mut Core) -> View {
    let mut view = View::default();
    core.snapshot(&mut view);
    view
}

/// Text without a cursor.
pub fn drawn(columns: u16, rows: u16, scale: f32, text: &str) -> Picture {
    let mut core = screen(columns, rows, &format!("\x1b[?25l{text}"));
    paint(&mut raster(scale), &snap(&mut core))
}
