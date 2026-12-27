//! The policy between the parser and the terminal. A server controls every byte
//! that arrives here, so each limit on memory, replies and effects is in this file.
use crate::{Colors, HISTORY_CELLS, PIECE, Palette, Rgb, Size, links};
use alacritty_terminal::{
    Term as CoreTerm,
    event::{Event, EventListener},
    grid::{Dimensions, Grid, Row, Scroll as CoreScroll},
    index::{Column, Line as CoreLine, Point as CorePoint},
    term::{
        TermMode,
        cell::{Cell as CoreCell, CellExtra, Flags as CellFlags, Hyperlink as CoreLink},
    },
    vte::ansi::{
        Attr, CharsetIndex, ClearMode, Color as VteColor, CursorShape, CursorStyle, Handler,
        Hyperlink, LineClearMode, Mode, ModifyOtherKeys, NamedColor, NamedPrivateMode, PrivateMode,
        Rgb as VteRgb, ScpCharPath, ScpUpdateMode, StandardCharset, TabulationClearMode,
        cursor_icon::CursorIcon,
    },
};
use std::{
    borrow::Cow,
    collections::HashSet,
    sync::{Arc, Mutex, MutexGuard, PoisonError},
    time::{Duration, Instant},
};
use unicode_width::UnicodeWidthChar;

/// Bytes of an OSC string that reach the parser, which keeps them in memory.
const MAX_OSC: usize = 8 * 1024;
const MAX_COMBINING: usize = 8;
const MAX_TITLE: usize = 120;
const MAX_TITLES: usize = 16;
const TITLE_INTERVAL: Duration = Duration::from_millis(100);
const BELL_INTERVAL: Duration = Duration::from_millis(500);
/// Reply bytes for each `PIECE` of output.
const MAX_REPLY: usize = 4 * 1024;
/// Replies that the caller has not taken yet.
const MAX_WAITING_REPLIES: usize = 64 * 1024;
const MAX_LINK_ID: usize = 250;
/// Memory for what cells need beyond their 24 bytes: combining marks, underline
/// colours and links. The crate documentation has the sum with the cells. The
/// alternate screen has its own share, because the main screen cannot be counted
/// while it is hidden.
pub(crate) const MAIN_EXTRAS: usize = 5 << 20;
pub(crate) const ALT_EXTRAS: usize = 1 << 20;
/// Places for blocks that later cells can share. Few combinations of marks and
/// colours are in use at a time, also in languages that need marks all the time.
const SHARED: usize = 4_096;
/// Lines that the terminal allocates at a time, and keeps for reuse at most.
const SPARE_LINES: usize = 1_000;
/// Room for an address in bytes. Few sizes, so that the room of an old one fits a new
/// one. With the overhead of the allocator the sizes are 32, 128, 512 and 2,096.
const ADDRESS_ROOM: [usize; 4] = [24, 120, 504, links::MAX_ADDRESS.next_multiple_of(8)];
/// How often a piece of output may free such lines.
const FREE_SPARES: usize = 4;
/// Cells that may be counted again for each byte of input.
const COUNTED: usize = 8;
/// Work that a piece of output may cause beyond its own length, in screens.
const FREE_SCREENS: usize = 64;
/// The same in cells, for very large grids: 64 screens of 1,000 × 500 cells would
/// keep the thread busy for almost a second.
const FREE_CELLS: usize = 2_000_000;
/// What an allocation of `size` bytes takes, with the overhead of the allocator.
const fn block(size: usize) -> usize {
    let size = (size + 8).next_multiple_of(16);
    if size < 32 { 32 } else { size }
}

/// `Arc` keeps two counters beside its content.
const COUNTERS: usize = 2 * size_of::<usize>();

pub(crate) type Term = CoreTerm<Outbox>;

/// Bytes for the server, in order. The terminal writes here through its listener,
/// the guard directly.
#[derive(Clone, Default)]
pub(crate) struct Outbox(Arc<Mutex<Replies>>);

#[derive(Default)]
struct Replies {
    bytes: Vec<u8>,
    /// Output and replies since `since`.
    received: usize,
    sent: usize,
    since: Option<Instant>,
    muted: bool,
}

impl Outbox {
    fn lock(&self) -> MutexGuard<'_, Replies> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Counts output that is about to be parsed. The allowance starts again after
    /// a piece of output, or after a second, so that a quiet program that asks for
    /// the cursor position now and then always gets its answer.
    pub(crate) fn received(&self, bytes: usize, now: Instant) {
        let mut replies = self.lock();
        replies.received += bytes;
        let old = replies
            .since
            .is_none_or(|since| now.duration_since(since) >= Duration::from_secs(1));
        if replies.received > PIECE || old {
            replies.received = bytes;
            replies.sent = 0;
            replies.since = Some(now);
        }
    }

    /// Sends all of `reply` or nothing: half a sequence would be read as keys.
    fn push(&self, reply: &str) {
        let mut replies = self.lock();
        if replies.muted
            || replies.sent + reply.len() > MAX_REPLY
            || replies.bytes.len() + reply.len() > MAX_WAITING_REPLIES
        {
            return;
        }
        replies.sent += reply.len();
        replies.bytes.extend_from_slice(reply.as_bytes());
    }

    pub(crate) fn mute(&self, muted: bool) {
        self.lock().muted = muted;
    }

    pub(crate) fn take(&self) -> Vec<u8> {
        std::mem::take(&mut self.lock().bytes)
    }
}

impl EventListener for Outbox {
    fn send_event(&self, event: Event) {
        // Everything else is handled by the guard or has no meaning here.
        if let Event::PtyWrite(reply) = event {
            self.push(&reply);
        }
    }
}

/// The budget for what cells need beyond their own size. Each block is charged when
/// it is made. Nothing tells when one is freed, so once the budget is used up, the
/// blocks that are left are counted.
#[derive(Default)]
pub(crate) struct Extras {
    pub(crate) main: usize,
    pub(crate) alternate: usize,
    /// Input since the last count, which has to pay for the next one.
    pub(crate) input: usize,
    /// Cells whose block can be used again, by `place`. Empty until the first one.
    /// Emptied with each count and each change of the screen, or blocks would be
    /// used that no screen was charged for.
    shared: Vec<CoreCell>,
    /// Lines that leave the history without a new one taking their place stay
    /// allocated with their content. They were all used again, and so emptied, once
    /// the history of the main screen has this size.
    clean: usize,
}

impl Extras {
    fn budget(&mut self, alternate: bool) -> (&mut usize, usize) {
        if alternate {
            (&mut self.alternate, ALT_EXTRAS)
        } else {
            (&mut self.main, MAIN_EXTRAS)
        }
    }

    pub(crate) fn any(&self) -> bool {
        self.main | self.alternate != 0
    }

    /// Lines were hidden, see `clean`.
    fn hidden(&mut self, history: usize) {
        self.clean = history + SPARE_LINES;
    }

    /// Counts what the active screen needs. `history` is the limit in lines, `spares`
    /// says how often hidden lines may still be freed before they were used again.
    pub(crate) fn count(&mut self, term: &mut Term, history: usize, spares: &mut usize) {
        let alternate = term.mode().contains(TermMode::ALT_SCREEN);
        let size = term.history_size();
        if alternate || size >= history {
            term.grid_mut().truncate();
        } else if size < self.clean {
            if *spares == 0 {
                // Unknown, so everything that was charged still counts. The next
                // piece of output can free the lines.
                return;
            }
            *spares -= 1;
            trim(term.grid_mut(), history);
        }
        if !alternate {
            self.clean = 0;
        }
        self.input = 0;
        self.shared.clear();
        // The cursors and saved cursors of both screens may share blocks of cells, which
        // then count only in part. It is also never 0 again, see `any`.
        let (used, limit) = self.budget(alternate);
        *used = (stored(term) + 4 * extra_cost(0)).min(limit);
    }
}

/// What the guard remembers between two pieces of output.
pub(crate) struct Policy {
    pub(crate) outbox: Outbox,
    base: Palette,
    pub(crate) colors: Colors,
    pub(crate) cell: (u32, u32),
    title: Option<String>,
    announced: Option<String>,
    announced_at: Option<Instant>,
    titles: Vec<Option<String>>,
    bell: bool,
    bell_at: Option<Instant>,
    /// First line of the scroll region. The terminal does not tell.
    pub(crate) top: usize,
    /// The history was cleared, so lines cannot be followed across this piece.
    pub(crate) cleared: bool,
    /// A synchronized update ended, although another one may have started.
    pub(crate) sync_ended: bool,
    /// What may still be done in this piece, see `allow`.
    characters: usize,
    /// Of `characters`, kept for text that was really sent.
    reserve: usize,
    fills: usize,
    spares: usize,
    /// The terminal may have freed the lines that `trim` had prepared.
    untrimmed: bool,
    /// Limit of the history in lines.
    history: usize,
    pub(crate) extras: Extras,
}

impl Policy {
    pub(crate) fn new(palette: Palette, size: Size) -> Self {
        Self {
            outbox: Outbox::default(),
            colors: Colors::new(palette.clone()),
            base: palette,
            cell: size.cell,
            title: None,
            announced: None,
            announced_at: None,
            titles: Vec::new(),
            bell: false,
            bell_at: None,
            top: 0,
            cleared: false,
            sync_ended: false,
            characters: 0,
            reserve: 0,
            fills: 0,
            spares: 0,
            untrimmed: false,
            history: 0,
            extras: Extras::default(),
        }
    }

    /// Limits what a few bytes can ask for, or one piece could keep the thread busy
    /// for seconds: "repeat the last character" up to 65,535 times, and changes of
    /// the whole screen. Both are counted in cells. Programs repeat at most a line
    /// at a time and clear the screen a few times.
    ///
    /// `waiting` bytes came earlier, in a synchronized update that may end now. They
    /// paid for a count when they came.
    pub(crate) fn allow(
        &mut self,
        new: usize,
        waiting: usize,
        size: (usize, usize),
        history: usize,
    ) {
        let bytes = new + waiting;
        self.fills = (FREE_SCREENS * size.0 * size.1).min(FREE_CELLS);
        self.spares = FREE_SPARES;
        self.reserve = bytes;
        self.characters = bytes + self.fills;
        self.history = history;
        self.extras.input = self.extras.input.saturating_add(new);
    }

    /// Pays for a change of `cells`, if possible.
    fn pay(&mut self, cells: usize) -> bool {
        let left = self.fills.checked_sub(cells);
        self.fills = left.unwrap_or(self.fills);
        left.is_some()
    }

    pub(crate) fn set_palette(&mut self, term: &Term, palette: Palette) {
        self.base = palette;
        self.colors = Colors::new(self.base.clone());
        for index in 0..=CURSOR {
            if let Some(color) = term.colors()[index] {
                self.color(index, Some(color));
            }
        }
    }

    /// `None` restores the colour of the app.
    fn color(&mut self, index: usize, color: Option<VteRgb>) {
        let color = color.map(|c| Rgb::new(c.r, c.g, c.b));
        match index {
            0..=255 => {
                let color = color.unwrap_or_else(|| {
                    Colors::new(self.base.clone()).resolve(crate::Color::Indexed(index as u8))
                });
                self.colors.set_indexed(index as u8, color);
            }
            FOREGROUND => {
                self.colors.palette.foreground = color.unwrap_or(self.base.foreground);
            }
            BACKGROUND => {
                self.colors.palette.background = color.unwrap_or(self.base.background);
            }
            CURSOR => self.colors.palette.cursor = color.unwrap_or(self.base.cursor),
            _ => {}
        }
    }

    pub(crate) fn reset_colors(&mut self, term: &mut Term) {
        for index in 0..=CURSOR {
            Handler::reset_color(term, index);
        }
        self.colors = Colors::new(self.base.clone());
    }

    /// Counts again before the next mark, colour or link is refused.
    pub(crate) fn recount(&mut self) {
        self.extras.input = usize::MAX;
    }

    /// Lets the main screen take only the memory that it needs, after its size or its
    /// history was changed from outside. `copy` replaces all lines as well: a change of
    /// the width leaves them with up to twice their size.
    pub(crate) fn pack(&mut self, term: &mut Term, history: usize, copy: bool) {
        self.extras.clean = 0;
        self.untrimmed = false;
        let grid = term.grid_mut();
        grid.truncate();
        if copy {
            fit(grid, grid.columns());
        }
        trim(grid, history);
    }

    /// After a piece of output: the same if its lines may be too many.
    pub(crate) fn tidy(&mut self, term: &mut Term) {
        if self.untrimmed && !term.mode().contains(TermMode::ALT_SCREEN) {
            // If the history is full already, the others have to move together.
            let full = term.history_size() >= self.history;
            self.pack(term, self.history, full);
        }
    }

    pub(crate) fn clear_titles(&mut self) {
        self.title = None;
        self.titles.clear();
    }

    /// The new title if it changed. After a change the next one waits, and only
    /// the last of those that came meanwhile is reported.
    pub(crate) fn take_title(&mut self, now: Instant) -> Option<Option<String>> {
        if self.title == self.announced || self.title_due().is_some_and(|due| now < due) {
            return None;
        }
        self.announced.clone_from(&self.title);
        self.announced_at = Some(now);
        Some(self.title.clone())
    }

    /// When a title that waits may be reported.
    pub(crate) fn title_due(&self) -> Option<Instant> {
        (self.title != self.announced)
            .then_some(self.announced_at?)
            .map(|at| at + TITLE_INTERVAL)
    }

    pub(crate) fn take_bell(&mut self, now: Instant) -> bool {
        let rang = std::mem::take(&mut self.bell)
            && self
                .bell_at
                .is_none_or(|at| now.duration_since(at) >= BELL_INTERVAL);
        if rang {
            self.bell_at = Some(now);
        }
        rang
    }
}

const FOREGROUND: usize = 256;
const BACKGROUND: usize = 257;
const CURSOR: usize = 258;

pub(crate) struct Guard<'a> {
    pub(crate) term: &'a mut Term,
    pub(crate) policy: &'a mut Policy,
}

impl Guard<'_> {
    fn alternate(&self) -> bool {
        self.term.mode().contains(TermMode::ALT_SCREEN)
    }

    /// Runs something that can scroll. The terminal moves a view that is scrolled
    /// back with every scrolling, also when no line enters the history. That would
    /// shift what the user reads, so it is undone.
    #[inline]
    fn scrolling(&mut self, inside: bool, run: impl FnOnce(&mut Term)) {
        if !inside {
            return run(self.term);
        }
        let before = self.term.grid().display_offset();
        run(self.term);
        let moved = self.term.grid().display_offset() as i32 - before as i32;
        if moved > 0 {
            self.term
                .grid_mut()
                .scroll_display(CoreScroll::Delta(-moved));
        }
    }

    /// Runs something that blanks `lines` lines; the first one is paid for by the
    /// bytes of the sequence. Blanking a line again costs nothing as long as it is
    /// not written to and keeps its colour, and a line that enters the history costs
    /// memory if the history grows. So without an allowance the lines get the
    /// default background, and the history loses its oldest lines instead of growing.
    /// The text on the screen is right in any case.
    fn fill(&mut self, lines: usize, inside: bool, run: impl FnOnce(&mut Term)) {
        if self
            .policy
            .pay(lines.saturating_sub(1) * self.term.columns())
        {
            return self.scrolling(inside, run);
        }
        let grow = !inside && !self.alternate();
        let grid = self.term.grid_mut();
        if grow {
            grid.update_history(grid.history_size());
            self.policy.extras.hidden(grid.history_size());
            self.policy.cleared = true;
        }
        let normal = VteColor::Named(NamedColor::Background);
        let background = std::mem::replace(&mut grid.cursor.template.bg, normal);
        self.scrolling(inside, run);
        let grid = self.term.grid_mut();
        grid.cursor.template.bg = background;
        if grow {
            grid.update_history(self.policy.history);
        }
    }

    fn clear_all(&mut self) {
        let rows = self.term.screen_lines();
        if self.alternate() {
            return self.fill(rows, true, |term| term.clear_screen(ClearMode::All));
        }
        // The terminal looks at every blank cell to find what must be moved into the
        // history.
        if self.policy.pay(rows * self.term.columns()) {
            return self.term.clear_screen(ClearMode::All);
        }
        self.policy.fills = 0;
        self.fill(rows, true, |term| {
            let home = CorePoint::new(CoreLine(0), Column(0));
            let cursor = std::mem::replace(&mut term.grid_mut().cursor.point, home);
            term.clear_screen(ClearMode::Below);
            term.grid_mut().cursor.point = cursor;
            term.selection = None;
        });
    }

    /// Adds a combining mark to the character before the cursor, as the terminal
    /// would, unless the cell is full. Counting marks in the input is not enough: the
    /// cursor can come back to the same cell.
    fn mark(&mut self, mark: char) {
        let grid = self.term.grid();
        let mut point = grid.cursor.point;
        if !grid.cursor.input_needs_wrap {
            point.column.0 = point.column.saturating_sub(1);
        }
        if grid[point].flags.contains(CellFlags::WIDE_CHAR_SPACER) {
            point.column.0 = point.column.saturating_sub(1);
        }
        let cell = &grid[point];
        let old = cell.zerowidth().unwrap_or_default();
        let count = old.len();
        if count >= MAX_COMBINING {
            return;
        }
        let mut marks = [mark; MAX_COMBINING];
        marks[..count].copy_from_slice(old);
        let (color, link) = (cell.underline_color(), cell.hyperlink());
        let extra = self.extra(&marks[..=count], color, link, 0);
        if extra.is_some() {
            self.term.grid_mut()[point].extra = extra;
        }
    }

    /// The block for a cell with these properties. `None` if it needs none, or if
    /// there is no room. `link_cost` is not 0 for a link that is new.
    fn extra(
        &mut self,
        marks: &[char],
        color: Option<VteColor>,
        link: Option<CoreLink>,
        link_cost: usize,
    ) -> Option<Arc<CellExtra>> {
        if marks.is_empty() && color.is_none() && link.is_none() {
            return None;
        }
        // A link would be kept alive by it.
        let place = link.is_none().then(|| place(marks, color));
        if let Some(cell) = place.and_then(|place| self.policy.extras.shared.get(place))
            && cell.zerowidth() == Some(marks)
            && cell.underline_color() == color
        {
            return cell.extra.clone();
        }
        if !self.afford(extra_cost(marks.len()) + link_cost) {
            return None;
        }
        let mut cell = CoreCell::default();
        cell.set_underline_color(color);
        cell.set_hyperlink(link);
        for mark in marks {
            cell.push_zerowidth(*mark);
        }
        if let Some(place) = place {
            let shared = &mut self.policy.extras.shared;
            if shared.is_empty() {
                shared.resize(SHARED, CoreCell::default());
            }
            shared[place].clone_from(&cell);
        }
        cell.extra
    }

    /// Charges the active screen, if there is room.
    fn afford(&mut self, cost: usize) -> bool {
        let alternate = self.alternate();
        let cells = self.term.total_lines() * self.term.columns();
        let extras = &mut self.policy.extras;
        let (used, limit) = extras.budget(alternate);
        // Counting walks over the whole history, so it must be paid for by input.
        // That also makes it happen once in a piece of output at most.
        if *used + cost > limit && extras.input >= cells / COUNTED {
            extras.count(self.term, self.policy.history, &mut self.policy.spares);
        }
        let used = extras.budget(alternate).0;
        let fits = *used + cost <= limit;
        if fits {
            *used += cost;
        }
        fits
    }

    /// What characters are written with from now on. Without room for both, the
    /// colour is more important than the link.
    fn style(&mut self, color: Option<VteColor>, link: Option<CoreLink>, link_cost: usize) {
        let linked = link.is_some();
        let mut extra = self.extra(&[], color, link, link_cost);
        if extra.is_none() && linked {
            extra = self.extra(&[], color, None, 0);
        }
        self.term.grid_mut().cursor.template.extra = extra;
    }

    /// Before a character is written: over the second half of a wide one, the
    /// terminal blanks the cell before it, which should be the first half, and makes a
    /// block of its own for that cell if it shared one. It does the same over a first
    /// half in the last column, where inserting blanks can move it.
    fn split(&mut self) {
        let grid = self.term.grid();
        let mut point = grid.cursor.point;
        let mode = self.term.mode();
        if grid.cursor.input_needs_wrap && mode.contains(TermMode::LINE_WRAP) {
            return;
        }
        let row = &grid[point.line];
        let spacer = |column| {
            row[Column(column)]
                .flags
                .contains(CellFlags::WIDE_CHAR_SPACER)
        };
        // Inserting moves the last cells of the line to the cursor first.
        let last = row.len() - 1;
        let split = spacer(point.column.0)
            || point.column.0 == last && row[point.column].flags.contains(CellFlags::WIDE_CHAR)
            || mode.contains(TermMode::INSERT) && (spacer(last) || spacer(last.saturating_sub(1)));
        if !split || point.column.0 == 0 {
            return;
        }
        point.column.0 -= 1;
        let shares = |extra: &Arc<CellExtra>| Arc::strong_count(extra) > 1;
        if grid[point].extra.as_ref().is_some_and(shares) && !self.afford(extra_cost(0)) {
            self.term.grid_mut()[point].extra = None;
        }
    }

    /// After a wide character: if its second half fell on that of another one, the
    /// terminal blanked the new character and copied its block.
    fn join(&mut self) {
        let grid = self.term.grid_mut();
        let mut point = grid.cursor.point;
        let back = if grid.cursor.input_needs_wrap { 1 } else { 2 };
        point.column.0 = point.column.saturating_sub(back);
        let extra = &grid.cursor.template.extra;
        if extra.is_some() && grid[point].extra == *extra {
            let extra = extra.clone();
            grid[point].extra = extra;
        }
    }

    /// After a history of `lines` was cleared. Freeing them is expensive for a few
    /// bytes, because the next ones are allocated again, so it is limited.
    fn free_history(&mut self, lines: usize) {
        let limit = self.policy.history;
        // The terminal has done it already if there were more than the first step.
        if lines > limit % SPARE_LINES && steps_matter(limit, self.term.columns()) {
            self.policy.untrimmed = true;
        }
        if self.policy.extras.main == 0 {
            return;
        }
        if self.policy.spares > 0 {
            self.policy.spares -= 1;
            trim(self.term.grid_mut(), self.policy.history);
            self.policy.extras.clean = 0;
        } else {
            self.policy.extras.hidden(0);
        }
        self.policy.recount();
    }

    /// Lines that a change of this mode blanks. Changing the width also resets the
    /// scroll region.
    fn lines_of(&mut self, mode: PrivateMode) -> usize {
        if mode != PrivateMode::Named(NamedPrivateMode::ColumnMode) {
            return 0;
        }
        self.policy.top = 0;
        self.term.screen_lines()
    }

    /// Entering clears the alternate screen, and with it what its cells needed.
    fn swap(&mut self, enter: bool) {
        if self.alternate() != enter {
            if enter {
                // Without an allowance the cursor of the main screen loses its
                // background colour as well.
                let rows = self.term.screen_lines();
                self.fill(rows, true, |term| term.swap_alt());
            } else {
                self.term.swap_alt();
            }
            self.policy.extras.alternate = 0;
            self.policy.extras.shared.clear();
        }
    }
}

/// Runs something on the main screen, also while the alternate one is active. The
/// terminal gives no access then, and clears the alternate screen on the way back, so
/// it gets another one for that time. What it does to the cursors of the main screen
/// it did already when the program changed the screen.
pub(crate) fn on_main(term: &mut Term, work: impl FnOnce(&mut Term)) {
    if !term.mode().contains(TermMode::ALT_SCREEN) {
        return work(term);
    }
    let alternate = std::mem::replace(term.grid_mut(), Grid::new(1, 1, 0));
    term.swap_alt();
    work(term);
    term.swap_alt();
    *term.grid_mut() = alternate;
}

/// Runs something on the grid of the alternate screen, which is blank while the main
/// one is active.
pub(crate) fn on_alternate(term: &mut Term, work: impl FnOnce(&mut Grid<CoreCell>)) {
    if term.mode().contains(TermMode::ALT_SCREEN) {
        return work(term.grid_mut());
    }
    // Changing the screen saves the cursor.
    let saved = term.grid().saved_cursor.clone();
    term.swap_alt();
    work(term.grid_mut());
    term.swap_alt();
    term.grid_mut().saved_cursor = saved;
}

/// A blank grid of another size, for an alternate screen that is not shown. Only the
/// saved cursor outlives the time in between.
pub(crate) fn blank(old: &mut Grid<CoreCell>, rows: usize, columns: usize) {
    let mut new = Grid::new(rows, columns, 0);
    let mut saved = std::mem::take(&mut old.saved_cursor);
    let point = &mut saved.point;
    point.line = point.line.min(CoreLine(rows as i32 - 1));
    point.column = point.column.min(Column(columns - 1));
    new.saved_cursor = saved;
    *old = new;
}

/// Whether the history may not have more lines than its limit, not even blank ones that
/// come with the last step of 1,000.
fn steps_matter(limit: usize, columns: usize) -> bool {
    (limit + SPARE_LINES) * columns > HISTORY_CELLS
}

/// Frees lines that are kept for reuse. If the history has less than its `limit` of
/// lines and steps matter, it gets the odd rest now, so that the last one ends there.
pub(crate) fn trim(grid: &mut Grid<CoreCell>, limit: usize) {
    let columns = grid.columns();
    let rest = limit.saturating_sub(grid.history_size()) % SPARE_LINES;
    if rest > 0 && steps_matter(limit, columns) {
        spare(grid, rest, limit, columns);
    } else {
        grid.truncate();
    }
}

/// Keeps exactly `count` blank lines for reuse, fewer than 1,000, each with room for
/// `room` columns. The terminal itself would allocate at least 1,000 when it needs
/// one. `limit` is that of the history.
pub(crate) fn spare(grid: &mut Grid<CoreCell>, count: usize, limit: usize, room: usize) {
    let (rows, columns, history) = (grid.screen_lines(), grid.columns(), grid.history_size());
    let count = count.min(SPARE_LINES - 1);
    // There is no other way to a grid with a certain number of lines. They are one
    // cell long until the real ones take their places.
    let mut new = Grid::new(rows, 1, history + count);
    new.scroll_up(&(CoreLine(0)..CoreLine(rows as i32)), history + count);
    new.truncate();
    grid.truncate();
    for line in (grid.topmost_line().0..=grid.bottommost_line().0).map(CoreLine) {
        new[line] = std::mem::take(&mut grid[line]);
    }
    for line in 1..=count {
        let mut cells = Vec::with_capacity(room.max(columns));
        cells.resize(columns, CoreCell::default());
        new[CoreLine(-((history + line) as i32))] = Row::from_vec(cells, 0);
    }
    new.resize(false, rows, columns);
    // Hides the blank lines.
    new.update_history(history);
    new.update_history(limit);
    new.scroll_display(CoreScroll::Delta(grid.display_offset() as i32));
    new.cursor = std::mem::take(&mut grid.cursor);
    new.saved_cursor = std::mem::take(&mut grid.saved_cursor);
    *grid = new;
}

/// Gives each line room for exactly this number of columns, or for what it has if
/// that is more. A line that grows by itself takes twice its size.
pub(crate) fn fit(grid: &mut Grid<CoreCell>, columns: usize) {
    let mut lines: Vec<CoreLine> = (grid.topmost_line().0..=grid.bottommost_line().0)
        .map(CoreLine)
        .collect();
    // In the order of their addresses, so that the room of the lines before can be
    // used for the next ones. Otherwise every second line may need new memory.
    lines.sort_unstable_by_key(|line| grid[*line][..].as_ptr() as usize);
    for line in lines {
        let row = &mut grid[line];
        let length = row.len();
        let mut cells = Vec::with_capacity(columns.max(length));
        cells.extend(row[..].iter().cloned());
        *row = Row::from_vec(cells, length);
    }
}

/// Memory of the block of a cell with this number of marks.
fn extra_cost(marks: usize) -> usize {
    let marks = match marks {
        0 => 0,
        1..=4 => block(4 * size_of::<char>()),
        _ => block(MAX_COMBINING * size_of::<char>()),
    };
    block(COUNTERS + size_of::<CellExtra>()) + marks
}

fn link_cost(link: &CoreLink) -> usize {
    // The number that the terminal makes up as an id grows once, to twice its size.
    block(COUNTERS + 2 * size_of::<String>())
        + block(2 * link.id().len())
        + block(address_room(link.uri().len()))
}

/// `length` is at most `links::MAX_ADDRESS`.
fn address_room(length: usize) -> usize {
    let room = ADDRESS_ROOM.iter().find(|room| **room >= length);
    *room.unwrap_or(&length)
}

/// Where a block is kept for later cells: FNV-1a over what is in it.
fn place(marks: &[char], color: Option<VteColor>) -> usize {
    let color = match color {
        None => 0,
        Some(VteColor::Named(name)) => 1 << 24 | name as u32,
        Some(VteColor::Indexed(index)) => 2 << 24 | u32::from(index),
        Some(VteColor::Spec(VteRgb { r, g, b })) => u32::from_be_bytes([3, r, g, b]),
    };
    let sum = marks
        .iter()
        .map(|mark| u32::from(*mark))
        .chain([color])
        .fold(0xcbf2_9ce4_8422_2325_u64, |sum, part| {
            (sum ^ u64::from(part)).wrapping_mul(0x100_0000_01b3)
        });
    (sum ^ sum >> 32) as usize % SHARED
}

/// Memory that the cells of the active screen and its history need beyond their
/// own size.
fn stored(term: &Term) -> usize {
    let grid = term.grid();
    // Each cell counts for its part of a block that many share, in fractions,
    // because there may be more cells than bytes.
    const ONE: u64 = 1 << 24;
    let mut parts = 0;
    let mut links = 0;
    let mut seen = HashSet::new();
    // Blocks whose link was looked at. Looking again is right, but slow.
    let mut recent = [0; 1_024];
    for line in grid.topmost_line().0..=grid.bottommost_line().0 {
        for cell in &grid[CoreLine(line)] {
            let Some(extra) = &cell.extra else {
                continue;
            };
            let marks = cell.zerowidth().map_or(0, <[char]>::len);
            parts += extra_cost(marks) as u64 * ONE / Arc::strong_count(extra) as u64;
            let address = Arc::as_ptr(extra) as usize;
            let place = &mut recent[address / 64 % 1_024];
            if *place != address {
                *place = address;
                if let Some(link) = cell.hyperlink()
                    && seen.insert(link.uri().as_ptr() as usize)
                {
                    links += link_cost(&link);
                }
            }
        }
    }
    (parts / ONE) as usize + links
}

/// Passes calls on unchanged. The trait has an empty default for every method, so
/// one that is missing here would silently switch a feature off; the comparison
/// with the bare terminal in the tests is what notices.
macro_rules! forward {
    ($($name:ident($($arg:ident: $type:ty),*);)*) => {
        $(#[inline] fn $name(&mut self $(, $arg: $type)*) {
            Handler::$name(self.term $(, $arg)*)
        })*
    };
}

impl Handler for Guard<'_> {
    forward! {
        set_cursor_style(a: Option<CursorStyle>);
        set_cursor_shape(a: CursorShape);
        goto(a: i32, b: usize);
        goto_line(a: i32);
        goto_col(a: usize);
        insert_blank(a: usize);
        move_up(a: usize);
        move_down(a: usize);
        device_status(a: usize);
        move_forward(a: usize);
        move_backward(a: usize);
        move_down_and_cr(a: usize);
        move_up_and_cr(a: usize);
        backspace();
        carriage_return();
        substitute();
        newline();
        set_horizontal_tabstop();
        erase_chars(a: usize);
        delete_chars(a: usize);
        move_forward_tabs(a: u16);
        save_cursor_position();
        restore_cursor_position();
        clear_line(a: LineClearMode);
        clear_tabs(a: TabulationClearMode);
        set_tabs(a: u16);
        reverse_index();
        set_mode(a: Mode);
        unset_mode(a: Mode);
        report_mode(a: Mode);
        set_keypad_application_mode();
        unset_keypad_application_mode();
        set_active_charset(a: CharsetIndex);
        configure_charset(a: CharsetIndex, b: StandardCharset);
        text_area_size_chars();
        set_mouse_cursor_icon(a: CursorIcon);
        set_modify_other_keys(a: ModifyOtherKeys);
        report_modify_other_keys();
        set_scp(a: ScpCharPath, b: ScpUpdateMode);
    }

    #[inline]
    fn input(&mut self, c: char) {
        if self.policy.characters == 0 {
            return;
        }
        self.policy.characters -= 1;
        if self.term.mode().contains(TermMode::INSERT) {
            // Moves the rest of the line for each character.
            let left = self.policy.characters;
            let cost = self.term.columns();
            self.policy.characters = left.saturating_sub(cost).max(left.min(self.policy.reserve));
        }
        let width = if c.is_ascii() { Some(1) } else { c.width() };
        if width == Some(0) {
            return self.mark(c);
        }
        // Almost all output needs no blocks.
        let any = self.policy.extras.any();
        if any {
            self.split();
        }
        self.scrolling(self.policy.top != 0, |term| term.input(c));
        if any && width == Some(2) {
            self.join();
        }
    }

    // The terminal would make a new block for each change.
    #[inline]
    fn terminal_attribute(&mut self, attribute: Attr) {
        let template = &mut self.term.grid_mut().cursor.template;
        match attribute {
            Attr::UnderlineColor(color) => {
                if color != template.underline_color() {
                    let link = template.hyperlink();
                    self.style(color, link, 0);
                }
            }
            Attr::Reset => {
                if template.underline_color().is_some() {
                    let link = template.hyperlink();
                    self.style(None, link, 0);
                }
                let extra = self.term.grid_mut().cursor.template.extra.take();
                self.term.terminal_attribute(Attr::Reset);
                self.term.grid_mut().cursor.template.extra = extra;
            }
            _ => self.term.terminal_attribute(attribute),
        }
    }

    #[inline]
    fn put_tab(&mut self, count: u16) {
        self.scrolling(self.policy.top != 0, |term| term.put_tab(count));
    }

    #[inline]
    fn linefeed(&mut self) {
        self.scrolling(self.policy.top != 0, |term| term.linefeed());
    }

    fn scroll_up(&mut self, lines: usize) {
        let count = lines.min(self.term.screen_lines());
        self.fill(count, self.policy.top != 0, |term| term.scroll_up(lines));
    }

    fn delete_lines(&mut self, lines: usize) {
        let inside = self.term.grid().cursor.point.line.0 != 0;
        let count = lines.min(self.term.screen_lines());
        self.fill(count, inside, |term| term.delete_lines(lines));
    }

    fn scroll_down(&mut self, lines: usize) {
        let count = lines.min(self.term.screen_lines());
        self.fill(count, true, |term| term.scroll_down(lines));
    }

    fn insert_blank_lines(&mut self, lines: usize) {
        let count = lines.min(self.term.screen_lines());
        self.fill(count, true, |term| term.insert_blank_lines(lines));
    }

    fn decaln(&mut self) {
        if self
            .policy
            .pay(self.term.screen_lines() * self.term.columns())
        {
            self.term.decaln();
        }
    }

    fn move_backward_tabs(&mut self, count: u16) {
        // Without a tab stop the terminal would look for one `count` times.
        for _ in 0..count {
            let before = self.term.grid().cursor.point.column;
            self.term.move_backward_tabs(1);
            if self.term.grid().cursor.point.column == before {
                break;
            }
        }
    }

    fn set_scrolling_region(&mut self, top: usize, bottom: Option<usize>) {
        // The terminal accepts a region that starts below the screen and is then
        // empty. Others ignore it.
        let rows = self.term.screen_lines();
        let bottom = bottom.unwrap_or(rows).min(rows);
        if top < bottom {
            self.policy.top = top.saturating_sub(1);
            self.term.set_scrolling_region(top, Some(bottom));
        }
    }

    fn clear_screen(&mut self, mode: ClearMode) {
        let line = self.term.grid().cursor.point.line.0 as usize;
        match mode {
            ClearMode::All => self.clear_all(),
            ClearMode::Below => {
                let lines = self.term.screen_lines() - line;
                self.fill(lines, true, |term| term.clear_screen(mode));
            }
            ClearMode::Above => self.fill(line + 1, true, |term| term.clear_screen(mode)),
            ClearMode::Saved => {
                let lines = self.term.history_size();
                self.term.clear_screen(mode);
                if !self.alternate() {
                    self.policy.cleared = true;
                    if lines > 0 {
                        self.free_history(lines);
                    }
                }
            }
        }
    }

    fn reset_state(&mut self) {
        // That of the main screen is not known while it is hidden.
        let lines = if self.alternate() {
            self.policy.history
        } else {
            self.term.history_size()
        };
        self.term.reset_state();
        self.policy.reset_colors(self.term);
        self.policy.clear_titles();
        self.policy.top = 0;
        self.policy.cleared = true;
        if lines > 0 {
            self.free_history(lines);
        }
        self.policy.extras.alternate = 0;
        self.policy.extras.shared.clear();
    }

    fn set_private_mode(&mut self, mode: PrivateMode) {
        match mode {
            PrivateMode::Unknown(47 | 1047)
            | PrivateMode::Named(NamedPrivateMode::SwapScreenAndSetRestoreCursor) => {
                self.swap(true);
            }
            PrivateMode::Unknown(1048) => self.term.save_cursor_position(),
            _ => {
                let lines = self.lines_of(mode);
                self.fill(lines, true, |term| term.set_private_mode(mode));
            }
        }
    }

    fn unset_private_mode(&mut self, mode: PrivateMode) {
        match mode {
            // The next program that enters finds a clear screen in any case.
            PrivateMode::Unknown(47 | 1047)
            | PrivateMode::Named(NamedPrivateMode::SwapScreenAndSetRestoreCursor) => {
                self.swap(false);
            }
            PrivateMode::Unknown(1048) => self.term.restore_cursor_position(),
            _ => {
                if mode == PrivateMode::Named(NamedPrivateMode::SyncUpdate) {
                    self.policy.sync_ended = true;
                }
                let lines = self.lines_of(mode);
                self.fill(lines, true, |term| term.unset_private_mode(mode));
            }
        }
    }

    fn report_private_mode(&mut self, mode: PrivateMode) {
        if let PrivateMode::Unknown(number @ (47 | 1047)) = mode {
            let state = if self.alternate() { 1 } else { 2 };
            self.policy
                .outbox
                .push(&format!("\x1b[?{number};{state}$y"));
        } else {
            self.term.report_private_mode(mode);
        }
    }

    fn identify_terminal(&mut self, intermediate: Option<char>) {
        if intermediate == Some('>') {
            // Fixed, so it does not tell the version of a component. It is the
            // answer of xterm.js, so programs treat both terminals alike.
            self.policy.outbox.push("\x1b[>0;276;0c");
        } else {
            self.term.identify_terminal(intermediate);
        }
    }

    fn text_area_size_pixels(&mut self) {
        let (width, height) = self.policy.cell;
        if width > 0 && height > 0 {
            let height = height as usize * self.term.screen_lines();
            let width = width as usize * self.term.columns();
            self.policy
                .outbox
                .push(&format!("\x1b[4;{height};{width}t"));
        }
    }

    fn set_color(&mut self, index: usize, color: VteRgb) {
        self.term.set_color(index, color);
        self.policy.color(index, Some(color));
    }

    fn reset_color(&mut self, index: usize) {
        // "Reset all" comes as 256 calls.
        if self.term.colors()[index].is_some() {
            self.term.reset_color(index);
            self.policy.color(index, None);
        }
    }

    fn dynamic_color_sequence(&mut self, prefix: String, index: usize, terminator: &str) {
        let colors = &self.policy.colors;
        let Rgb { r, g, b } = match index {
            0..=255 => colors.resolve(crate::Color::Indexed(index as u8)),
            FOREGROUND => colors.palette.foreground,
            BACKGROUND => colors.palette.background,
            CURSOR => colors.palette.cursor,
            _ => return,
        };
        self.policy.outbox.push(&format!(
            "\x1b]{prefix};rgb:{r:02x}{r:02x}/{g:02x}{g:02x}/{b:02x}{b:02x}{terminator}"
        ));
    }

    fn bell(&mut self) {
        self.policy.bell = true;
    }

    // The titles stay here. The terminal would keep 4,096 of any length.
    fn set_title(&mut self, title: Option<String>) {
        self.policy.title = title
            .map(|title| {
                title
                    .chars()
                    .filter(|c| !c.is_control() && !links::deceptive(*c))
                    .take(MAX_TITLE)
                    .collect::<String>()
            })
            .filter(|title| !title.is_empty());
    }

    fn push_title(&mut self) {
        if self.policy.titles.len() == MAX_TITLES {
            self.policy.titles.remove(0);
        }
        self.policy.titles.push(self.policy.title.clone());
    }

    fn pop_title(&mut self) {
        if let Some(title) = self.policy.titles.pop() {
            self.policy.title = title;
        }
    }

    fn set_hyperlink(&mut self, link: Option<Hyperlink>) {
        let link = link
            .filter(|link| links::storable(&link.uri))
            .map(|mut link| {
                link.id = link.id.filter(|id| id.len() <= MAX_LINK_ID);
                let mut address = String::with_capacity(address_room(link.uri.len()));
                address.push_str(&link.uri);
                link.uri = address;
                CoreLink::from(link)
            });
        let color = self.term.grid().cursor.template.underline_color();
        let cost = link.as_ref().map_or(0, link_cost);
        self.style(color, link, cost);
    }

    // Not forwarded on purpose, and so without an effect or an answer: the
    // clipboard (any file shown on any server could replace what the user pastes
    // next, or read local secrets) and the kitty keyboard protocol.
}

/// The start of a character at the end of a piece of output, which waits for the
/// next one. vte 0.15 loses text that follows a character it gets in two pieces.
#[derive(Default)]
pub(crate) struct CutCharacter {
    bytes: [u8; 3],
    len: usize,
}

impl CutCharacter {
    pub(crate) fn held(&self) -> bool {
        self.len > 0
    }

    /// What waited, followed by `piece`, without a character that is not complete
    /// yet. Bytes that cannot become one do not wait.
    pub(crate) fn join<'a>(&mut self, piece: &'a [u8]) -> Cow<'a, [u8]> {
        let mut joined = match self.len {
            0 => Cow::Borrowed(piece),
            len => Cow::Owned([&self.bytes[..len], piece].concat()),
        };
        let end = complete(&joined);
        self.len = joined.len() - end;
        self.bytes[..self.len].copy_from_slice(&joined[end..]);
        match &mut joined {
            Cow::Borrowed(bytes) => *bytes = &bytes[..end],
            Cow::Owned(bytes) => bytes.truncate(end),
        }
        joined
    }
}

/// Length without the unfinished character at the end, which has 3 bytes at most.
fn complete(bytes: &[u8]) -> usize {
    let from = bytes.len().saturating_sub(3);
    // Continuation bytes are 0b10xx_xxxx.
    let Some(start) = bytes[from..].iter().rposition(|b| b & 0xc0 != 0x80) else {
        return bytes.len();
    };
    match std::str::from_utf8(&bytes[from + start..]) {
        Err(error) if error.error_len().is_none() => from + start,
        _ => bytes.len(),
    }
}

/// Ends an OSC string that is too long and swallows the rest of it. The parser
/// keeps such a string in memory until it ends. The states follow the parser byte
/// by byte, or a string could start unnoticed or plain text could be swallowed.
#[derive(Default)]
pub(crate) struct OscLimit {
    state: OscState,
    len: usize,
}

#[derive(Clone, Copy, Default, PartialEq)]
enum OscState {
    #[default]
    Other,
    Escape,
    String,
    Skip,
}

const ESC: u8 = 0x1b;

impl OscLimit {
    /// Inside a string that has not ended.
    pub(crate) fn open(&self) -> bool {
        self.state == OscState::String
    }

    pub(crate) fn feed(&mut self, bytes: &[u8], mut out: impl FnMut(&[u8])) {
        // `start..at` was looked at and not passed on yet.
        let (mut start, mut at) = (0, 0);
        while at < bytes.len() {
            match self.state {
                OscState::Other => match memchr::memchr(ESC, &bytes[at..]) {
                    Some(offset) => {
                        at += offset + 1;
                        self.state = OscState::Escape;
                    }
                    None => at = bytes.len(),
                },
                OscState::Escape => {
                    self.state = match bytes[at] {
                        b']' => {
                            self.len = 0;
                            OscState::String
                        }
                        0x18 | 0x1a | 0x20..=0x7e => OscState::Other,
                        // Control and undefined bytes leave the parser waiting.
                        _ => OscState::Escape,
                    };
                    at += 1;
                }
                OscState::String => {
                    let room = MAX_OSC - self.len;
                    let rest = &bytes[at..];
                    match rest.iter().take(room + 1).position(|b| ends_osc(*b)) {
                        Some(offset) => {
                            self.state = after_osc(rest[offset]);
                            at += offset + 1;
                        }
                        None if rest.len() <= room => {
                            self.len += rest.len();
                            at = bytes.len();
                        }
                        None => {
                            out(&bytes[start..at + room]);
                            // The parser still acts on what it has. DEL makes a cut
                            // address or colour invalid, CAN ends the string.
                            out(b"\x7f\x18");
                            at += room;
                            start = at;
                            self.state = OscState::Skip;
                        }
                    }
                }
                OscState::Skip => {
                    let end = bytes[at..].iter().position(|b| ends_osc(*b));
                    at = end.map_or(bytes.len(), |offset| at + offset);
                    start = at;
                    if let Some(end) = bytes.get(at) {
                        self.state = after_osc(*end);
                        at += 1;
                        // Only ESC means something outside of a string.
                        if *end != ESC {
                            start = at;
                        }
                    }
                }
            }
        }
        if start < bytes.len() {
            out(&bytes[start..]);
        }
    }
}

fn ends_osc(byte: u8) -> bool {
    matches!(byte, 0x07 | 0x18 | 0x1a | ESC)
}

fn after_osc(end: u8) -> OscState {
    if end == ESC {
        OscState::Escape
    } else {
        OscState::Other
    }
}
