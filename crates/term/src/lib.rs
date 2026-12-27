//! Terminal emulation for the desktop: state, policy, selection, search, links
//! and drawing. It knows neither Slint nor SSH, and no type of the crates it is
//! built on is public, so they can be replaced without touching the callers.
//!
//! Everything a server sends is untrusted. Limits live in `guard.rs`. Never log
//! titles, replies or terminal bytes.
//!
//! # Memory
//!
//! Whatever a server sends, a terminal of 60 rows takes at most **64 MiB**, with the
//! exceptions that are named here:
//!
//! - The history has at most 2,400,000 cells of 24 bytes, 55 MiB. This is all that
//!   plain, coloured and wide text needs. Very narrow lines are fewer, because each
//!   takes 48 bytes more.
//! - Combining marks, underline colours and links (OSC 8) need more than the cell
//!   has. They get 5 MiB, and on the alternate screen another 1 MiB. Cells with the
//!   same marks and underline colour share one block, so ordinary text in any
//!   language and underlines in an editor hardly use this. It holds 45,000 to
//!   80,000 cells that share nothing, or 15,000 links with addresses of 100 bytes.
//! - The rest is for the lines themselves, tables and what the allocator loses. A
//!   program that overwrites thousands of links again and again, with cells that need
//!   a block between them, can leave holes in the memory: up to 65 MiB were measured,
//!   and 66 are the limit of the test, 68 at the peak.
//!
//! When this budget is used up, new cells lose only what does not fit: the mark is
//! left out, the underline takes the colour of the text, the link is not attached.
//! Characters, colours and all other attributes stay. There is room again once older
//! cells left the history, were cleared or overwritten.
//!
//! While a history that a program cleared fills again, some widths take lines too many
//! until the end of a piece of output: for that moment up to 18 MiB more (76 MiB
//! measured at 799 columns, 84 are the limit of the test).
//!
//! Not in this figure: 48 bytes for each cell of rows beyond 60, up to 2 MiB that the
//! parser holds back during a synchronized update, and glyphs (`Fonts`). A change of
//! the width that joins or splits a history of wrapped lines works on a copy, and can
//! leave up to 8 MiB more with the allocator, after a peak of up to 90 MiB.

mod boxes;
mod core;
mod fonts;
mod guard;
mod links;
mod raster;
mod search;

pub use crate::core::Core;
pub use crate::fonts::{Face, Finder, Fonts};
pub use crate::links::check as check_link;
pub use crate::raster::Raster;

/// Smallest and largest grid. The core needs two columns for wide characters.
pub const MIN_COLUMNS: u16 = 2;
pub const MAX_COLUMNS: u16 = 1_000;
pub const MIN_ROWS: u16 = 1;
pub const MAX_ROWS: u16 = 500;

/// Lines of history: the default and the largest value of the setting.
pub const DEFAULT_SCROLLBACK: usize = 10_000;
pub const MAX_SCROLLBACK: usize = 100_000;

/// `Core::feed` works through its input in pieces of this size. A caller that
/// wants to look at commands in between offers no more than this at once.
pub const PIECE: usize = 32 * 1024;

/// Cells of history for each terminal, whatever the setting says.
const HISTORY_CELLS: usize = 2_400_000;
const CELL_BYTES: usize = 24;
/// What a line needs beside its cells, with the overhead of the allocator.
const LINE_BYTES: usize = 48;
/// Lines below 96 columns reach this before the number of cells.
const HISTORY_BYTES: usize = HISTORY_CELLS * CELL_BYTES + 25_000 * LINE_BYTES;

/// Lines of history that a terminal of this width really keeps.
pub fn history_limit(scrollback: usize, columns: u16) -> usize {
    let columns = usize::from(columns.clamp(MIN_COLUMNS, MAX_COLUMNS));
    scrollback
        .min(MAX_SCROLLBACK)
        .min(HISTORY_CELLS / columns)
        .min(HISTORY_BYTES / (columns * CELL_BYTES + LINE_BYTES))
}

/// Memory of a full history of plain text, for "up to N MB" in the settings. Marks,
/// underline colours and links can add 6 MiB, see the documentation of the crate.
pub fn history_bytes(scrollback: usize, columns: u16) -> usize {
    let columns = columns.clamp(MIN_COLUMNS, MAX_COLUMNS);
    history_limit(scrollback, columns) * usize::from(columns) * CELL_BYTES
}

macro_rules! flags {
    ($(#[$meta:meta])* $name:ident: $int:ty { $($(#[$doc:meta])* $flag:ident = $bit:expr,)* }) => {
        $(#[$meta])*
        #[derive(Clone, Copy, Default, PartialEq, Eq, Hash)]
        pub struct $name($int);

        impl $name {
            $($(#[$doc])* pub const $flag: Self = Self(1 << $bit);)*

            pub const fn empty() -> Self {
                Self(0)
            }

            pub const fn bits(self) -> $int {
                self.0
            }

            /// Unknown bits are dropped.
            pub const fn from_bits(bits: $int) -> Self {
                Self(bits & (0 $(| 1 << $bit)*))
            }

            /// Whether all flags of `other` are set.
            pub const fn contains(self, other: Self) -> bool {
                self.0 & other.0 == other.0
            }

            /// Whether at least one flag of `other` is set.
            pub const fn intersects(self, other: Self) -> bool {
                self.0 & other.0 != 0
            }

            pub fn set(&mut self, other: Self, on: bool) {
                if on {
                    self.0 |= other.0;
                } else {
                    self.0 &= !other.0;
                }
            }
        }

        impl std::ops::BitOr for $name {
            type Output = Self;

            fn bitor(self, other: Self) -> Self {
                Self(self.0 | other.0)
            }
        }

        impl std::fmt::Debug for $name {
            fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                let mut list = f.debug_set();
                $(if self.contains(Self::$flag) {
                    list.entry(&format_args!(stringify!($flag)));
                })*
                list.finish()
            }
        }
    };
}

flags! {
    /// What the program asked for, as far as keys, mouse and paste need it. Fits
    /// an `AtomicU32` through `bits` and `from_bits`.
    Modes: u32 {
        APP_CURSOR = 0,
        APP_KEYPAD = 1,
        BRACKETED_PASTE = 2,
        FOCUS = 3,
        ALT_SCREEN = 4,
        ALT_SCROLL = 5,
        MOUSE_CLICK = 6,
        MOUSE_DRAG = 7,
        MOUSE_MOTION = 8,
        SGR_MOUSE = 9,
        UTF8_MOUSE = 10,
        NEWLINE = 11,
    }
}

flags! {
    /// Attributes of a character. Underlines are in `Slot::underline`.
    Attrs: u8 {
        BOLD = 0,
        DIM = 1,
        ITALIC = 2,
        REVERSE = 3,
        HIDDEN = 4,
        STRIKE = 5,
    }
}

flags! {
    /// What the app lays over a character.
    Marks: u8 {
        SELECTED = 0,
        /// Part of any search match.
        MATCH = 1,
        /// Part of the current search match.
        CURRENT = 2,
        /// Part of the link under the pointer.
        LINK = 3,
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct Rgb {
    pub r: u8,
    pub g: u8,
    pub b: u8,
}

impl Rgb {
    pub const fn new(r: u8, g: u8, b: u8) -> Self {
        Self { r, g, b }
    }
}

/// Straight alpha.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct Rgba {
    pub r: u8,
    pub g: u8,
    pub b: u8,
    pub a: u8,
}

/// The colours of the app. This crate has none of its own.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Palette {
    pub background: Rgb,
    pub foreground: Rgb,
    pub cursor: Rgb,
    pub cursor_text: Rgb,
    pub selection: Rgba,
    pub selection_text: Rgb,
    /// Background tint of an ordinary search match.
    pub matched: Rgba,
    pub match_line: Rgb,
    pub match_current: Rgb,
    pub match_current_text: Rgb,
    pub ansi: [Rgb; 16],
}

/// A colour as the program named it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Color {
    Foreground,
    Background,
    Indexed(u8),
    Rgb(Rgb),
}

/// The palette with everything the program changed through OSC 4, 10, 11 and 12.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Colors {
    /// `background`, `foreground`, `cursor` and `ansi` are the changed ones.
    pub palette: Palette,
    indexed: [Rgb; 256],
}

impl Colors {
    pub fn new(palette: Palette) -> Self {
        let mut indexed = [Rgb::default(); 256];
        indexed[..16].copy_from_slice(&palette.ansi);
        let step = |n: usize| if n == 0 { 0 } else { 55 + 40 * n as u8 };
        for (i, color) in indexed[16..232].iter_mut().enumerate() {
            *color = Rgb::new(step(i / 36), step(i / 6 % 6), step(i % 6));
        }
        for (i, color) in indexed[232..].iter_mut().enumerate() {
            let grey = 8 + 10 * i as u8;
            *color = Rgb::new(grey, grey, grey);
        }
        Self { palette, indexed }
    }

    pub fn resolve(&self, color: Color) -> Rgb {
        match color {
            Color::Foreground => self.palette.foreground,
            Color::Background => self.palette.background,
            Color::Indexed(index) => self.indexed[usize::from(index)],
            Color::Rgb(rgb) => rgb,
        }
    }

    fn set_indexed(&mut self, index: u8, color: Rgb) {
        self.indexed[usize::from(index)] = color;
        if let Some(ansi) = self.palette.ansi.get_mut(usize::from(index)) {
            *ansi = color;
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum Underline {
    #[default]
    None,
    Single,
    Double,
    Curly,
    Dotted,
    Dashed,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum Width {
    #[default]
    Narrow,
    /// The character also covers the next slot, which is a `Spacer`.
    Wide,
    Spacer,
}

/// One place of the grid as it is drawn. `Cell` is a position.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Slot {
    /// A space where nothing is to be drawn.
    pub c: char,
    /// Combining characters over `c`.
    pub combining: Option<Box<[char]>>,
    pub fg: Color,
    pub bg: Color,
    pub underline: Underline,
    /// `None`: the colour of the text.
    pub underline_color: Option<Color>,
    pub attrs: Attrs,
    pub width: Width,
    pub marks: Marks,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CursorShape {
    Block,
    /// Outline of a block: the pane has no focus.
    Hollow,
    Bar,
    Underline,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Cursor {
    pub column: u16,
    pub shape: CursorShape,
    /// It covers two slots.
    pub wide: bool,
}

/// One visible row. Two equal rows look the same with the same `Colors`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Row {
    pub slots: Vec<Slot>,
    /// Only if the cursor is on this row and visible.
    pub cursor: Option<Cursor>,
}

/// The visible rows, kept by the caller between two calls of `Core::snapshot`.
#[derive(Clone, Debug, Default)]
pub struct View {
    pub columns: u16,
    pub rows: Vec<Row>,
    /// `None` only before the first snapshot.
    pub colors: Option<Colors>,
    /// Indexes of the rows that look different since the last snapshot.
    pub changed: Vec<u16>,
    stamp: u64,
}

/// Size of the grid, and of a cell in physical pixels for size reports.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Size {
    pub columns: u16,
    pub rows: u16,
    pub cell: (u32, u32),
}

/// A position in the visible grid, from the top left. `right` is the half of the
/// cell the pointer is in.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Cell {
    pub column: u16,
    pub row: u16,
    pub right: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Scroll {
    /// Positive: back into the history.
    Lines(i32),
    /// Positive: back into the history.
    Page(i32),
    Top,
    Bottom,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Characters,
    Words,
    /// Whole lines, including wrapped ones.
    Lines,
    Block,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Select {
    Start {
        at: Cell,
        kind: Kind,
    },
    Extend {
        at: Cell,
    },
    /// Everything, including the history.
    All,
    Clear,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Step {
    /// The match below. After the last one, the first.
    Next,
    /// The match above. After the first one, the last.
    Previous,
}

/// A checked `http` or `https` address.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Link {
    /// The full address, with the host in ASCII. Open exactly this one.
    pub address: String,
    /// The host in ASCII (`xn--`), without user name and port. It is what a
    /// "don't ask again" is remembered for.
    pub host: String,
    /// Bytes of `address` that are the host.
    pub host_range: std::ops::Range<usize>,
    /// The address contains a user name, which can be made to look like a host.
    pub has_user: bool,
    /// The visible text, if it reads like a different address.
    pub shown: Option<String>,
}
