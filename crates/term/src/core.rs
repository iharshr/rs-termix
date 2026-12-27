//! The state of one terminal and everything that can be asked of it.
use crate::{
    Attrs, Cell, Color, Colors, Cursor, CursorShape, Kind, Link, MAX_COLUMNS, MAX_ROWS,
    MAX_SCROLLBACK, MIN_COLUMNS, MIN_ROWS, Marks, Modes, PIECE, Palette, Rgb, Row, Scroll, Select,
    Size, Slot, Step, Underline, View, Width,
    guard::{
        CutCharacter, Guard, OscLimit, Outbox, Policy, Term, blank, fit, on_alternate, on_main,
        spare, trim,
    },
    history_limit, links,
    search::{Match, Place, Rows, Search},
};
use alacritty_terminal::{
    grid::{Dimensions, Scroll as CoreScroll},
    index::{Column, Line as CoreLine, Point as CorePoint, Side},
    selection::{Selection, SelectionRange, SelectionType},
    term::{
        Config, Osc52, TermDamage, TermMode,
        cell::{Cell as CoreCell, Flags as CellFlags, Hyperlink, LineLength},
    },
    vte::ansi::{
        Color as VteColor, CursorShape as VteShape, NamedColor, Processor, StdSyncHandler,
    },
};
use std::{
    collections::HashSet,
    time::{Duration, Instant},
};

/// Ends of a word. Not `:`, so that addresses and `file:line` are one word.
const SEPARATORS: &str = ",│`|\"' ()[]{}<>\t";

/// How long a synchronized update may hold the output back.
const MAX_SYNC: Duration = Duration::from_millis(150);

/// The state of one terminal. It belongs to one thread, does no input or output
/// and never waits. After `feed`, look at `take_replies`, `take_title`,
/// `take_bell`, `modes` and `deadline`; to draw, call `snapshot`.
pub struct Core {
    term: Term,
    processor: Processor<StdSyncHandler>,
    limit: OscLimit,
    cut: CutCharacter,
    policy: Policy,
    outbox: Outbox,
    /// When the synchronized update that is going on started.
    sync_start: Option<Instant>,
    scrollback: usize,
    /// Number of the first row of the screen, see `Rows`.
    base: i64,
    followed: Option<Followed>,
    alternate: bool,
    picked: Option<Picked>,
    search: Option<Search>,
    hover: Option<Cell>,
    focused: bool,
    cursor_on: bool,
    /// The next snapshot must look at every row.
    refresh: bool,
    dirty: bool,
    stamp: u64,
}

/// State of the main screen before output was processed. The terminal counts lines
/// that enter the history only in the position of a view that is scrolled back, so
/// the view is put there while it works. The history of the main screen cannot be
/// reached while the alternate one is active, so this may last for many pieces.
struct Followed {
    /// Where the user had scrolled to.
    offset: usize,
    /// What the position was set to: 1, or 0 without a history.
    start: usize,
    /// Rows changed their numbers in another way.
    lost: bool,
}

/// The selection as it was last looked at.
struct Picked {
    selection: Selection,
    range: SelectionRange,
    /// Content of the selected rows that were on the screen, last one first. Rows
    /// in the history cannot change.
    sums: Vec<u64>,
}

struct Grid {
    columns: usize,
    rows: usize,
}

impl Dimensions for Grid {
    fn total_lines(&self) -> usize {
        self.rows
    }

    fn screen_lines(&self) -> usize {
        self.rows
    }

    fn columns(&self) -> usize {
        self.columns
    }
}

fn config(history: usize) -> Config {
    Config {
        scrolling_history: history,
        semantic_escape_chars: SEPARATORS.to_owned(),
        // The guard refuses it as well.
        osc52: Osc52::Disabled,
        kitty_keyboard: false,
        ..Config::default()
    }
}

fn clamp(size: Size) -> Size {
    Size {
        columns: size.columns.clamp(MIN_COLUMNS, MAX_COLUMNS),
        rows: size.rows.clamp(MIN_ROWS, MAX_ROWS),
        cell: size.cell,
    }
}

impl Core {
    /// `scrollback` is the setting in lines. Sizes outside of the limits are moved
    /// into them, here and in `resize`.
    pub fn new(size: Size, scrollback: usize, palette: Palette) -> Self {
        let size = clamp(size);
        let policy = Policy::new(palette, size);
        let outbox = policy.outbox.clone();
        let grid = Grid {
            columns: usize::from(size.columns),
            rows: usize::from(size.rows),
        };
        let scrollback = scrollback.min(MAX_SCROLLBACK);
        let history = history_limit(scrollback, size.columns);
        let mut term = Term::new(config(history), &grid, outbox.clone());
        trim(term.grid_mut(), history);
        Self {
            term,
            processor: Processor::new(),
            limit: OscLimit::default(),
            cut: CutCharacter::default(),
            policy,
            outbox,
            sync_start: None,
            scrollback,
            base: 0,
            followed: None,
            alternate: false,
            picked: None,
            search: None,
            hover: None,
            focused: true,
            cursor_on: true,
            refresh: true,
            dirty: true,
            stamp: 0,
        }
    }

    /// Processes output of the server. Not generic and not inlined, so that the
    /// parser is compiled with the optimisation level of this crate.
    #[inline(never)]
    pub fn feed(&mut self, bytes: &[u8]) {
        for piece in bytes.chunks(PIECE) {
            self.piece(piece, Instant::now());
        }
    }

    fn piece(&mut self, bytes: &[u8], now: Instant) {
        if self.sync_deadline().is_some_and(|deadline| deadline <= now) {
            self.stop_sync();
        }
        let bytes = &*self.cut.join(bytes);
        if bytes.is_empty() {
            return;
        }
        let waiting = self.processor.sync_bytes_count();
        let synchronized = self.sync_deadline().is_some();
        self.outbox.received(bytes.len(), now);
        self.run(bytes.len(), |processor, limit, guard| {
            limit.feed(bytes, |bytes| processor.advance(guard, bytes));
        });
        let ended = std::mem::take(&mut self.policy.sync_ended);
        if self.processor.sync_timeout().sync_timeout().is_none() {
            self.sync_start = None;
        } else if ended || self.sync_start.is_none() {
            self.sync_start = Some(now);
        }
        // All of it waits for the end of a synchronized update.
        if synchronized && self.processor.sync_bytes_count() == waiting + bytes.len() {
            return;
        }
        self.dirty = true;
    }

    /// Lets `work` change the terminal and brings everything else up to date.
    fn run(
        &mut self,
        bytes: usize,
        work: impl FnOnce(&mut Processor<StdSyncHandler>, &mut OscLimit, &mut Guard<'_>),
    ) {
        self.follow();
        let waiting = self.processor.sync_bytes_count();
        let size = (self.term.columns(), self.term.screen_lines());
        let history = history_limit(self.scrollback, self.size().0);
        self.policy.allow(bytes, waiting, size, history);
        work(
            &mut self.processor,
            &mut self.limit,
            &mut Guard {
                term: &mut self.term,
                policy: &mut self.policy,
            },
        );
        self.policy.tidy(&mut self.term);
        self.settle();
    }

    /// Our own message, for example about the connection. An unfinished sequence
    /// of the server is dropped first, and queries in it are not answered. An
    /// unfinished character shows as U+FFFD, so this also ends a stream.
    pub fn print(&mut self, bytes: &[u8]) {
        self.outbox.mute(true);
        self.stop_sync();
        if self.limit.open() {
            self.feed(b"\x7f");
        }
        self.feed(b"\x18");
        self.feed(bytes);
        self.outbox.mute(false);
    }

    /// When `tick` wants to be called, if at all.
    pub fn deadline(&self) -> Option<Instant> {
        match (self.sync_deadline(), self.policy.title_due()) {
            (Some(a), Some(b)) => Some(a.min(b)),
            (a, b) => a.or(b),
        }
    }

    /// Shows a synchronized update whose end did not come in time. Afterwards ask
    /// `take_title` again.
    pub fn tick(&mut self) {
        if self
            .sync_deadline()
            .is_some_and(|deadline| deadline <= Instant::now())
        {
            self.stop_sync();
        }
    }

    fn sync_deadline(&self) -> Option<Instant> {
        // The time of the parser starts again whenever the program asks for another
        // update, which could freeze the screen for ever.
        self.sync_start.map(|start| start + MAX_SYNC)
    }

    /// Ends a synchronized update now.
    pub fn stop_sync(&mut self) {
        if self.sync_deadline().is_some() {
            self.run(0, |processor, _, guard| processor.stop_sync(guard));
            self.sync_start = None;
            self.policy.sync_ended = false;
            self.dirty = true;
        }
    }

    /// Bytes to send to the server, in order.
    pub fn take_replies(&mut self) -> Vec<u8> {
        self.outbox.take()
    }

    /// The title if it changed, at most ten times a second. `None` inside: there is
    /// no title any more. It is chosen by the server: show it as text only.
    pub fn take_title(&mut self) -> Option<Option<String>> {
        self.policy.take_title(Instant::now())
    }

    /// Whether the bell rang, at most twice a second.
    pub fn take_bell(&mut self) -> bool {
        self.policy.take_bell(Instant::now())
    }

    pub fn modes(&self) -> Modes {
        let mode = self.term.mode();
        let mut modes = Modes::empty();
        for (from, to) in [
            (TermMode::APP_CURSOR, Modes::APP_CURSOR),
            (TermMode::APP_KEYPAD, Modes::APP_KEYPAD),
            (TermMode::BRACKETED_PASTE, Modes::BRACKETED_PASTE),
            (TermMode::FOCUS_IN_OUT, Modes::FOCUS),
            (TermMode::ALT_SCREEN, Modes::ALT_SCREEN),
            (TermMode::ALTERNATE_SCROLL, Modes::ALT_SCROLL),
            (TermMode::MOUSE_REPORT_CLICK, Modes::MOUSE_CLICK),
            (TermMode::MOUSE_DRAG, Modes::MOUSE_DRAG),
            (TermMode::MOUSE_MOTION, Modes::MOUSE_MOTION),
            (TermMode::SGR_MOUSE, Modes::SGR_MOUSE),
            (TermMode::UTF8_MOUSE, Modes::UTF8_MOUSE),
            (TermMode::LINE_FEED_NEW_LINE, Modes::NEWLINE),
        ] {
            modes.set(to, mode.contains(from));
        }
        modes
    }

    // Size and history.

    /// Columns and rows.
    pub fn size(&self) -> (u16, u16) {
        (self.term.columns() as u16, self.term.screen_lines() as u16)
    }

    /// Returns whether columns or rows changed, so that the server must be told.
    pub fn resize(&mut self, size: Size) -> bool {
        let size = clamp(size);
        self.policy.cell = size.cell;
        let old = self.size();
        if old == (size.columns, size.rows) {
            return false;
        }
        let limit = history_limit(self.scrollback, size.columns);
        let (columns, rows) = (usize::from(size.columns), usize::from(size.rows));
        let history = if size.columns > old.0 {
            // Wider rows need the smaller history before they are allocated. The main
            // screen cannot be looked at while the alternate one is active. Then rows
            // that would have been joined are lost as well.
            let keep = if self.alternate {
                limit
            } else {
                self.kept(size, limit)
            };
            self.term.set_options(config(keep));
            on_main(&mut self.term, |term| fit(term.grid_mut(), columns));
            // Room for lines that leave a screen that becomes lower.
            keep + usize::from(old.1)
        } else {
            // More rows are needed for the same text.
            limit
        };
        self.term.set_options(config(history));
        // Lines for the change of the height: those that are added, and as many that
        // move into the history.
        let lines = 2 * usize::from(old.1.abs_diff(size.rows));
        if lines > 0 {
            on_main(&mut self.term, |term| {
                spare(term.grid_mut(), lines, history, columns);
            });
        }
        let alternate = self.term.mode().contains(TermMode::ALT_SCREEN);
        on_alternate(&mut self.term, |grid| {
            if !alternate {
                blank(grid, rows, columns);
            } else if lines > 0 {
                spare(grid, lines, 0, columns);
            }
        });
        self.term.resize(Grid { columns, rows });
        if alternate {
            let grid = self.term.grid_mut();
            grid.truncate();
            fit(grid, columns);
        }
        self.term.set_options(config(limit));
        self.pack(size.columns != old.0);
        self.policy.top = 0;
        self.term.selection = None;
        self.renumber();
        true
    }

    /// Frees memory that the main screen no longer needs.
    fn pack(&mut self, copy: bool) {
        let history = history_limit(self.scrollback, self.size().0);
        let policy = &mut self.policy;
        on_main(&mut self.term, |term| {
            policy.pack(term, history, copy);
        });
    }

    /// How many lines of the history fit into `limit` once wrapped lines were joined
    /// for a wider `size`.
    fn kept(&self, size: Size, limit: usize) -> usize {
        let grid = self.term.grid();
        let (old, new) = (grid.columns(), usize::from(size.columns));
        let room = limit + usize::from(size.rows);
        // New rows of the lines below, and cells of this one.
        let (mut below, mut cells) = (0, 0);
        let mut kept = 0_usize;
        for line in (grid.topmost_line().0..=grid.bottommost_line().0).rev() {
            let row = &grid[CoreLine(line)];
            if row[grid.last_column()].flags.contains(CellFlags::WRAPLINE) {
                cells += old;
            } else {
                below += cells.div_ceil(new);
                cells = row.line_length().0.max(1);
            }
            if below + cells.div_ceil(new) > room {
                break;
            }
            kept += 1;
        }
        kept.saturating_sub(grid.screen_lines())
    }

    /// The setting in lines. The oldest lines go if it became smaller.
    pub fn set_scrollback(&mut self, lines: usize) {
        self.scrollback = lines.min(MAX_SCROLLBACK);
        let limit = history_limit(self.scrollback, self.size().0);
        self.term.set_options(config(limit));
        self.pack(false);
        self.keep_selection(None);
        self.changed();
    }

    pub fn clear_scrollback(&mut self) {
        // Reaches the main screen also while the alternate one is active.
        self.term.set_options(config(0));
        self.term
            .set_options(config(history_limit(self.scrollback, self.size().0)));
        self.pack(false);
        self.policy.recount();
        self.term.selection = None;
        self.renumber();
    }

    /// "Reset terminal": modes, colours, character sets, tabs, title and screen.
    /// What was on the main screen moves into the history.
    pub fn reset(&mut self) {
        use std::fmt::Write;
        // Or it would be put in front of the sequences below.
        if self.cut.held() {
            self.print(b"");
        }
        self.stop_sync();
        self.processor = Processor::new();
        self.limit = OscLimit::default();
        let mut sequence = String::from(
            "\x1b[?1049l\x1b[r\x1b[?6l\x1b[4l\x1b[20l\x1b[?1l\x1b>\x1b[?7h\x1b[?25h\
             \x1b[?1000l\x1b[?1002l\x1b[?1003l\x1b[?1004l\x1b[?1005l\x1b[?1006l\x1b[?1007h\
             \x1b[?2004l\x1b[0m\x1b]8;;\x07\x1b(B\x1b)B\x1b*B\x1b+B\x0f\x1b[2J\x1b[3g",
        );
        for column in (0..self.term.columns()).step_by(8) {
            let _ = write!(sequence, "\x1b[{}G\x1bH", column + 1);
        }
        // The cursor style comes last: `?12l` would create one.
        sequence.push_str("\x1b[H\x1b7\x1b[0 q");
        self.outbox.mute(true);
        self.feed(sequence.as_bytes());
        self.outbox.mute(false);
        self.reset_colors();
        self.policy.clear_titles();
    }

    /// Forgets the colours that the program set. For a new session.
    pub fn reset_colors(&mut self) {
        self.policy.reset_colors(&mut self.term);
        self.changed();
    }

    pub fn set_palette(&mut self, palette: Palette) {
        self.policy.set_palette(&self.term, palette);
        self.changed();
    }

    pub fn scroll(&mut self, scroll: Scroll) {
        let rows = self.term.screen_lines() as i32;
        self.term.scroll_display(match scroll {
            Scroll::Lines(lines) => delta(lines),
            Scroll::Page(pages) => delta(pages.saturating_mul(rows)),
            Scroll::Top => CoreScroll::Top,
            Scroll::Bottom => CoreScroll::Bottom,
        });
        self.changed();
    }

    /// Lines between the view and the bottom, and lines of history.
    pub fn scrolled(&self) -> (usize, usize) {
        let grid = self.term.grid();
        (grid.display_offset(), grid.history_size())
    }

    // Following rows, see `Followed`.

    fn follow(&mut self) {
        if self.alternate || self.followed.is_some() {
            return;
        }
        let grid = self.term.grid_mut();
        let offset = grid.display_offset();
        grid.scroll_display(CoreScroll::Bottom);
        grid.scroll_display(CoreScroll::Delta(1));
        self.followed = Some(Followed {
            offset,
            start: grid.display_offset(),
            lost: false,
        });
    }

    fn settle(&mut self) {
        let alternate = self.term.mode().contains(TermMode::ALT_SCREEN);
        let mut lost = std::mem::take(&mut self.policy.cleared);
        if let Some(followed) = &mut self.followed {
            followed.lost |= lost;
        }
        let mut scrolled = 0;
        if !alternate && let Some(followed) = self.followed.take() {
            let limit = history_limit(self.scrollback, self.size().0);
            let grid = self.term.grid_mut();
            let history = grid.history_size();
            let reached = if followed.start == 0 {
                history
            } else {
                grid.display_offset()
            };
            // At the limit there may have been more lines than were counted.
            lost |= followed.lost || reached >= limit;
            scrolled = reached.saturating_sub(followed.start);
            grid.scroll_display(CoreScroll::Bottom);
            if followed.offset > 0 {
                let offset = (followed.offset + scrolled).min(history);
                grid.scroll_display(CoreScroll::Delta(offset as i32));
            }
        }
        self.base += scrolled as i64;
        if alternate != self.alternate {
            self.alternate = alternate;
            self.term.selection = None;
            lost = true;
        }
        self.check_selection(scrolled as i32);
        let rows = Rows {
            grid: self.term.grid(),
            base: self.base,
        };
        if let Some(search) = &mut self.search {
            search.stale = true;
            if lost {
                search.restart(rows);
            }
        }
    }

    /// Rows were moved or removed other than by scrolling.
    fn renumber(&mut self) {
        if let Some(followed) = &mut self.followed {
            followed.lost = true;
        }
        let rows = Rows {
            grid: self.term.grid(),
            base: self.base,
        };
        if let Some(search) = &mut self.search {
            search.restart(rows);
        }
        self.changed();
    }

    fn changed(&mut self) {
        if self.term.selection.is_none() {
            self.picked = None;
        }
        self.refresh = true;
        self.dirty = true;
    }

    fn rows(&self) -> Rows<'_> {
        Rows {
            grid: self.term.grid(),
            base: self.base,
        }
    }

    /// Number of the first visible row.
    fn view_top(&self) -> i64 {
        self.base - self.term.grid().display_offset() as i64
    }

    // Selection.

    fn point(&self, at: Cell) -> (CorePoint, Side) {
        let (columns, rows) = self.size();
        let row = i32::from(at.row.min(rows - 1));
        let line = CoreLine(row - self.term.grid().display_offset() as i32);
        let side = if at.right || at.column >= columns {
            Side::Right
        } else {
            Side::Left
        };
        let column = Column(usize::from(at.column.min(columns - 1)));
        (CorePoint::new(line, column), side)
    }

    pub fn select(&mut self, select: Select) {
        match select {
            Select::Start { at, kind } => {
                let (point, side) = self.point(at);
                let kind = match kind {
                    Kind::Characters => SelectionType::Simple,
                    Kind::Words => SelectionType::Semantic,
                    Kind::Lines => SelectionType::Lines,
                    Kind::Block => SelectionType::Block,
                };
                self.term.selection = Some(Selection::new(kind, point, side));
            }
            Select::Extend { at } => {
                let (point, side) = self.point(at);
                match &mut self.term.selection {
                    Some(selection) => selection.update(point, side),
                    none => *none = Some(Selection::new(SelectionType::Simple, point, side)),
                }
            }
            Select::All => {
                let top = CorePoint::new(self.term.topmost_line(), Column(0));
                let bottom = CorePoint::new(self.term.bottommost_line(), self.term.last_column());
                self.pick(top, bottom);
            }
            Select::Clear => self.term.selection = None,
        }
        self.picked = None;
        self.keep_selection(None);
        self.changed();
    }

    fn pick(&mut self, first: CorePoint, last: CorePoint) {
        let mut selection = Selection::new(SelectionType::Simple, first, Side::Left);
        selection.update(last, Side::Right);
        self.term.selection = Some(selection);
    }

    fn selected_range(&self) -> Option<SelectionRange> {
        let range = self.term.selection.as_ref()?.to_range(&self.term)?;
        // From the right half of a cell to the left half of the next one, across the
        // end of a line or in a block: the terminal returns the end before the start.
        let empty =
            range.start > range.end || range.is_block && range.start.column > range.end.column;
        (!empty).then_some(range)
    }

    /// Remembers what is selected. `range` saves looking for the ends of words and
    /// lines, which can lead through the whole history.
    fn keep_selection(&mut self, range: Option<SelectionRange>) {
        let range = range.or_else(|| self.selected_range());
        self.picked = self
            .term
            .selection
            .as_ref()
            .zip(range)
            .map(|(selection, range)| Picked {
                selection: selection.clone(),
                range,
                sums: (range.start.line.0.max(0)..=range.end.line.0)
                    .rev()
                    .map(|line| self.sum(CoreLine(line), &range))
                    .collect(),
            });
    }

    /// After output: the selection moved with its text, and is dropped if the text
    /// changed.
    fn check_selection(&mut self, scrolled: i32) {
        let Some(picked) = self.picked.take() else {
            return;
        };
        self.refresh = true;
        let Some(selection) = &self.term.selection else {
            return;
        };
        let screen = CoreLine(0)..CoreLine(self.term.screen_lines() as i32);
        let moved = picked
            .selection
            .rotate(&self.term, &screen, scrolled)
            .is_some_and(|expected| expected == *selection);
        let top = self.term.topmost_line();
        let range = if moved {
            let mut range = picked.range;
            range.start.line -= scrolled;
            range.end.line -= scrolled;
            if range.start.line < top {
                range.start.line = top;
                if !range.is_block {
                    range.start.column = Column(0);
                }
            }
            (range.end.line >= top).then_some(range)
        } else {
            self.selected_range()
        };
        let same = range.is_some_and(|range| {
            picked
                .sums
                .iter()
                .enumerate()
                .map(|(up, sum)| (range.end.line - up, sum))
                .take_while(|(line, _)| *line >= range.start.line)
                .all(|(line, sum)| self.sum(line, &range) == *sum)
        });
        if same {
            self.keep_selection(range);
        } else {
            self.term.selection = None;
        }
    }

    /// FNV-1a over the selected characters of a line.
    fn sum(&self, line: CoreLine, range: &SelectionRange) -> u64 {
        let mut sum = 0xcbf2_9ce4_8422_2325_u64;
        let mut add = |c: char| sum = (sum ^ c as u64).wrapping_mul(0x100_0000_01b3);
        let (first, last) = columns(range, line, self.term.last_column());
        for cell in &self.term.grid()[line][first..last + 1] {
            add(cell.c);
            cell.zerowidth().into_iter().flatten().for_each(|c| add(*c));
        }
        sum
    }

    pub fn has_selection(&self) -> bool {
        self.picked.is_some()
    }

    /// The selected text: no spaces at the end of lines, LF between them, wrapped
    /// lines joined.
    pub fn selection_text(&self) -> Option<String> {
        self.picked
            .as_ref()
            .map(|picked| self.range_text(&picked.range))
    }

    // Text.

    fn range_text(&self, range: &SelectionRange) -> String {
        let grid = self.term.grid();
        let mut text = String::new();
        let mut start = 0;
        for line in (range.start.line.0..=range.end.line.0).map(CoreLine) {
            let row = &grid[line];
            let (mut first, last) = columns(range, line, grid.last_column());
            if row[first].flags.contains(CellFlags::WIDE_CHAR_SPACER) && first > 0 {
                first -= 1;
            }
            let mut tab = false;
            for column in first.0..=last.0 {
                let cell = &row[Column(column)];
                // A tab is stored in its first cell. The others are spaces.
                tab &= cell.c == ' ' && !column.is_multiple_of(8);
                if tab || is_spacer(cell) {
                    continue;
                }
                tab = cell.c == '\t';
                text.push(cell.c);
                text.extend(cell.zerowidth().into_iter().flatten());
            }
            let wraps =
                !range.is_block && row[grid.last_column()].flags.contains(CellFlags::WRAPLINE);
            if wraps && line < range.end.line {
                continue;
            }
            text.truncate(start + text[start..].trim_end_matches(' ').len());
            if line < range.end.line {
                text.push('\n');
            }
            start = text.len();
        }
        text
    }

    /// The visible text, without empty lines at the end.
    pub fn text(&self) -> String {
        let grid = self.term.grid();
        let first = CoreLine(-(grid.display_offset() as i32));
        let last = first + grid.screen_lines() - 1;
        let mut text = self.range_text(&SelectionRange::new(
            CorePoint::new(first, Column(0)),
            CorePoint::new(last, grid.last_column()),
            false,
        ));
        text.truncate(text.trim_end_matches('\n').len());
        text
    }

    /// Text of the row with the cursor.
    pub fn cursor_line(&self) -> String {
        let grid = self.term.grid();
        let line = grid.cursor.point.line;
        self.range_text(&SelectionRange::new(
            CorePoint::new(line, Column(0)),
            CorePoint::new(line, grid.last_column()),
            false,
        ))
    }

    // Search.

    /// Looks for `text` and goes to the match nearest to the bottom of the view, or,
    /// if this is already the search, to the next one in the direction of `step`.
    /// Without `case`, case matters only if the text has a capital letter. The
    /// current match is also the selection. An empty text ends the search.
    ///
    /// Call `find_more` afterwards until it returns `false`.
    pub fn find(&mut self, text: &str, case: bool, step: Step) {
        if text.is_empty() {
            self.find_end();
            self.select(Select::Clear);
            return;
        }
        if let Some(search) = &mut self.search
            && search.same(text, case)
        {
            search.request(step);
        } else {
            self.select(Select::Clear);
            self.search = Some(Search::new(text, case, self.rows()));
        }
        self.search_step(false);
    }

    /// Continues the search with about 1,000 lines. `false`: nothing is left to do,
    /// until new output arrives.
    pub fn find_more(&mut self) -> bool {
        self.search_step(true)
    }

    fn search_step(&mut self, advance: bool) -> bool {
        let view_end = self.view_top() + self.term.screen_lines() as i64 - 1;
        let rows = Rows {
            grid: self.term.grid(),
            base: self.base,
        };
        let Some(search) = &mut self.search else {
            return false;
        };
        let before = search.found();
        let done = if advance {
            search.advance(rows)
        } else {
            search.refresh(rows);
            false
        };
        let target = search.settle(view_end, done);
        if search.found() != before || target.is_some() {
            self.changed();
        }
        if let Some(target) = target {
            self.show_match(target);
        }
        !done
    }

    fn show_match(&mut self, target: Match) {
        let (first, last) = (
            self.rows().point(target.start),
            self.rows().point(target.end),
        );
        self.pick(first, last);
        self.picked = None;
        self.keep_selection(None);
        let rows = self.term.screen_lines() as i64;
        let top = self.view_top();
        if target.start.0 < top || target.start.0 >= top + rows {
            // In the middle, so that the lines around it can be read.
            let offset = self.base + rows / 2 - target.start.0;
            self.term.scroll_display(CoreScroll::Bottom);
            self.term
                .scroll_display(CoreScroll::Delta(offset.max(0) as i32));
        }
        self.changed();
    }

    /// Ends the search. The current match stays selected.
    pub fn find_end(&mut self) {
        self.search = None;
        self.changed();
    }

    /// Number of the current match, counted from the oldest one (0: none), and the
    /// matches so far, at most 10,000. `None` without a search.
    pub fn found(&self) -> Option<(usize, usize)> {
        self.search.as_ref().map(Search::found)
    }

    // Links.

    /// The link at a position, checked.
    pub fn link_at(&self, at: Cell) -> Option<Link> {
        self.locate(at).map(|(link, _)| link)
    }

    /// The last link in the view.
    pub fn last_link(&self) -> Option<Link> {
        let rows = self.rows();
        let (columns, screen) = self.size();
        let limit = link_rows(columns);
        let top = self.view_top();
        let mut end = top + i64::from(screen) - 1;
        let hyperlink = |place| {
            let cell = &rows.grid[rows.point(place)];
            cell.extra.as_ref().and_then(|_| cell.hyperlink())
        };
        let mut refused = HashSet::new();
        let (mut text, mut places) = (Vec::new(), Vec::new());
        // One wrapped line after the other, each of them read only once.
        while end >= top {
            let first = rows.line_start(end, end - top);
            let target = (first..=end)
                .rev()
                .flat_map(|row| (0..columns).rev().map(move |column| (row, column)))
                .filter_map(|place| Some((place, hyperlink(place)?)))
                .find(|(_, target)| {
                    let id = target.uri().as_ptr() as usize;
                    if refused.contains(&id) {
                        return false;
                    }
                    let good = links::check(target.uri()).is_some();
                    if !good {
                        refused.insert(id);
                    }
                    good
                });
            let start = rows.line_start(first, limit);
            rows.read(start, end - start + limit, &mut text, &mut places);
            let address = links::find(&text).into_iter().rev().find_map(|range| {
                // A link of the program goes before an address in its text.
                let place = places[range.clone()].iter().rev().find(|place| {
                    (first..=end).contains(&place.0) && hyperlink(**place).is_none()
                })?;
                let address: String = text[range].iter().collect();
                Some((*place, links::check(&address)?))
            });
            match (target, address) {
                (Some((place, _)), Some((other, link))) if other > place => return Some(link),
                (Some((_, target)), _) => {
                    return self.locate_hyperlink(&target).map(|(link, _)| link);
                }
                (None, Some((_, link))) => return Some(link),
                (None, None) => end = first - 1,
            }
        }
        None
    }

    /// Marks the link at a position with `Marks::LINK`, until the pointer leaves it.
    pub fn hover(&mut self, at: Option<Cell>) -> Option<Link> {
        if self.hover != at {
            self.hover = at;
            self.changed();
        }
        at.and_then(|at| self.link_at(at))
    }

    /// The link at a position, and its cells.
    fn locate(&self, at: Cell) -> Option<(Link, Vec<Place>)> {
        let (columns, screen) = self.size();
        if at.column >= columns || at.row >= screen {
            return None;
        }
        let rows = self.rows();
        let mut place = (self.view_top() + i64::from(at.row), at.column);
        let grid = rows.grid;
        if grid[rows.point(place)]
            .flags
            .contains(CellFlags::WIDE_CHAR_SPACER)
            && place.1 > 0
        {
            place.1 -= 1;
        }
        if let Some(target) = grid[rows.point(place)].hyperlink() {
            return self.locate_hyperlink(&target);
        }
        let limit = link_rows(columns);
        let start = rows.line_start(place.0, limit);
        let (mut text, mut places) = (Vec::new(), Vec::new());
        rows.read(start, 2 * limit, &mut text, &mut places);
        let index = places.binary_search(&place).ok()?;
        let range = links::find(&text)
            .into_iter()
            .find(|range| range.contains(&index))?;
        let address: String = text[range.clone()].iter().collect();
        Some((links::check(&address)?, places[range].to_vec()))
    }

    fn locate_hyperlink(&self, target: &Hyperlink) -> Option<(Link, Vec<Place>)> {
        let mut link = links::check(target.uri())?;
        let rows = self.rows();
        let (columns, screen) = self.size();
        let top = self.view_top();
        let mut text = String::new();
        let mut places = Vec::new();
        for row in top..top + i64::from(screen) {
            for column in 0..columns {
                let cell = &rows.grid[rows.point((row, column))];
                if cell.extra.is_none() || cell.hyperlink().as_ref() != Some(target) {
                    continue;
                }
                places.push((row, column));
                if !is_spacer(cell) {
                    text.push(cell.c);
                    text.extend(cell.zerowidth().into_iter().flatten());
                }
            }
        }
        link.shown = links::different(&text, &link);
        Some((link, places))
    }

    // Drawing.

    pub fn set_focus(&mut self, focused: bool) {
        self.focused = focused;
        self.changed();
    }

    /// The phase of a blinking cursor.
    pub fn set_cursor_on(&mut self, on: bool) {
        self.cursor_on = on;
        self.changed();
    }

    /// Whether the program asked for a blinking cursor and it is visible.
    pub fn cursor_blinks(&self) -> bool {
        self.term.cursor_style().blinking && self.cursor().is_some()
    }

    /// Column and row of the cursor on the screen, also while it is not shown, for
    /// the input method.
    pub fn cursor_position(&self) -> (u16, u16) {
        let point = self.term.grid().cursor.point;
        (point.column.0 as u16, point.line.0 as u16)
    }

    /// The colours with the changes of the program.
    pub fn colors(&self) -> &Colors {
        &self.policy.colors
    }

    /// Whether a snapshot may find changes.
    pub fn is_dirty(&self) -> bool {
        self.dirty
    }

    fn cursor(&self) -> Option<Cursor> {
        let grid = self.term.grid();
        if grid.display_offset() > 0 || !self.term.mode().contains(TermMode::SHOW_CURSOR) {
            return None;
        }
        let shape = match self.term.cursor_style().shape {
            VteShape::Hidden => return None,
            _ if !self.focused => CursorShape::Hollow,
            VteShape::Block => CursorShape::Block,
            VteShape::Underline => CursorShape::Underline,
            VteShape::Beam => CursorShape::Bar,
            VteShape::HollowBlock => CursorShape::Hollow,
        };
        let mut point = grid.cursor.point;
        if grid[point].flags.contains(CellFlags::WIDE_CHAR_SPACER) && point.column > 0 {
            point.column -= 1;
        }
        Some(Cursor {
            column: point.column.0 as u16,
            shape,
            wide: grid[point].flags.contains(CellFlags::WIDE_CHAR),
        })
    }

    /// Brings `view` up to date. `view.changed` then lists the rows that look
    /// different, which can be none. Any `View` may be passed; one that is not the
    /// last one is compared as a whole.
    pub fn snapshot(&mut self, view: &mut View) {
        let (columns, rows) = self.size();
        view.changed.clear();
        let recolored = view.colors.as_ref() != Some(&self.policy.colors);
        if recolored {
            view.colors = Some(self.policy.colors.clone());
        }
        let resized = view.columns != columns || view.rows.len() != usize::from(rows);
        view.columns = columns;
        view.rows.resize_with(usize::from(rows), Row::default);
        if let Some(search) = &mut self.search {
            search.refresh(Rows {
                grid: self.term.grid(),
                base: self.base,
            });
        }
        let all = std::mem::take(&mut self.refresh)
            || view.stamp != self.stamp
            || resized
            || self.search.is_some()
            || self.hover.is_some();
        let mut look = vec![all; usize::from(rows)];
        match self.term.damage() {
            TermDamage::Full => look.fill(true),
            TermDamage::Partial(lines) => {
                for line in lines {
                    look[line.line] = true;
                }
            }
        }
        self.term.reset_damage();
        let marks = self.marks();
        let mut spare = Row::default();
        for row in 0..rows {
            let old = &mut view.rows[usize::from(row)];
            if look[usize::from(row)] {
                self.read_row(row, &marks, &mut spare);
                if *old != spare {
                    std::mem::swap(old, &mut spare);
                    view.changed.push(row);
                    continue;
                }
            }
            if recolored || resized {
                view.changed.push(row);
            }
        }
        self.stamp += 1;
        view.stamp = self.stamp;
        self.dirty = false;
    }

    /// Everything the app lays over the visible text.
    fn marks(&self) -> Vec<(Place, Place, Marks)> {
        let mut marks = Vec::new();
        let first = self.view_top();
        let last = first + self.term.screen_lines() as i64 - 1;
        if let Some(search) = &self.search {
            for found in search.within(first, last) {
                let mut mark = Marks::MATCH;
                mark.set(Marks::CURRENT, search.current == Some(found));
                marks.push((found.start, found.end, mark));
            }
        }
        if let Some((_, places)) = self.hover.and_then(|at| self.locate(at)) {
            marks.extend(places.into_iter().map(|place| (place, place, Marks::LINK)));
        }
        marks
    }

    fn read_row(&self, row: u16, marks: &[(Place, Place, Marks)], out: &mut Row) {
        let grid = self.term.grid();
        let line = CoreLine(i32::from(row) - grid.display_offset() as i32);
        let number = self.base + i64::from(line.0);
        out.cursor = self
            .cursor()
            .filter(|_| self.cursor_on && grid.cursor.point.line == line);
        out.slots.clear();
        out.slots.extend((&grid[line]).into_iter().map(slot));
        let last = out.slots.len() - 1;
        let mut mark = |first: usize, end: usize, mark: Marks| {
            for slot in &mut out.slots[first..=end.min(last)] {
                slot.marks = slot.marks | mark;
            }
        };
        if let Some(picked) = &self.picked {
            let range = &picked.range;
            if range.start.line <= line && line <= range.end.line {
                let (first, end) = columns(range, line, grid.last_column());
                mark(first.0, end.0, Marks::SELECTED);
            }
        }
        for (start, end, kind) in marks {
            if start.0 <= number && number <= end.0 {
                let first = if start.0 == number { start.1.into() } else { 0 };
                let end = if end.0 == number { end.1.into() } else { last };
                mark(first, end, *kind);
            }
        }
        // Both halves of a wide character look the same.
        for column in 1..out.slots.len() {
            if out.slots[column].width == Width::Spacer
                && out.slots[column - 1].width == Width::Wide
            {
                let both = out.slots[column - 1].marks | out.slots[column].marks;
                out.slots[column - 1].marks = both;
                out.slots[column].marks = both;
            }
        }
    }
}

fn delta(lines: i32) -> CoreScroll {
    // The terminal adds this to its position without a check.
    CoreScroll::Delta(lines.clamp(-(MAX_SCROLLBACK as i32), MAX_SCROLLBACK as i32))
}

/// Rows around a cell that an address can reach. Further away it would be longer
/// than it may be.
fn link_rows(columns: u16) -> i64 {
    (links::MAX_ADDRESS / usize::from(columns) + 2) as i64
}

fn is_spacer(cell: &CoreCell) -> bool {
    cell.flags
        .intersects(CellFlags::WIDE_CHAR_SPACER | CellFlags::LEADING_WIDE_CHAR_SPACER)
}

/// First and last selected column of a line inside of the range.
fn columns(range: &SelectionRange, line: CoreLine, last: Column) -> (Column, Column) {
    let first = if range.is_block || line == range.start.line {
        range.start.column
    } else {
        Column(0)
    };
    let end = if range.is_block || line == range.end.line {
        range.end.column
    } else {
        last
    };
    (first, end)
}

fn slot(cell: &CoreCell) -> Slot {
    let flags = cell.flags;
    let mut attrs = Attrs::empty();
    for (from, to) in [
        (CellFlags::BOLD, Attrs::BOLD),
        (CellFlags::DIM, Attrs::DIM),
        (CellFlags::ITALIC, Attrs::ITALIC),
        (CellFlags::INVERSE, Attrs::REVERSE),
        (CellFlags::HIDDEN, Attrs::HIDDEN),
        (CellFlags::STRIKEOUT, Attrs::STRIKE),
    ] {
        attrs.set(to, flags.contains(from));
    }
    let underline = [
        (CellFlags::UNDERLINE, Underline::Single),
        (CellFlags::DOUBLE_UNDERLINE, Underline::Double),
        (CellFlags::UNDERCURL, Underline::Curly),
        (CellFlags::DOTTED_UNDERLINE, Underline::Dotted),
        (CellFlags::DASHED_UNDERLINE, Underline::Dashed),
    ]
    .into_iter()
    .find(|(flag, _)| flags.contains(*flag))
    .map_or(Underline::None, |(_, underline)| underline);
    Slot {
        c: if cell.c.is_control() { ' ' } else { cell.c },
        combining: cell
            .zerowidth()
            .filter(|marks| !marks.is_empty())
            .map(Box::from),
        fg: color(cell.fg),
        bg: color(cell.bg),
        underline,
        underline_color: cell.underline_color().map(color),
        attrs,
        width: if flags.contains(CellFlags::WIDE_CHAR) {
            Width::Wide
        } else if flags.contains(CellFlags::WIDE_CHAR_SPACER) {
            Width::Spacer
        } else {
            Width::Narrow
        },
        marks: Marks::empty(),
    }
}

fn color(color: VteColor) -> Color {
    match color {
        VteColor::Spec(rgb) => Color::Rgb(Rgb::new(rgb.r, rgb.g, rgb.b)),
        VteColor::Indexed(index) => Color::Indexed(index),
        VteColor::Named(NamedColor::Background) => Color::Background,
        // The first sixteen are the ANSI colours. The parser produces no others.
        VteColor::Named(name) if (name as usize) < 16 => Color::Indexed(name as u8),
        VteColor::Named(_) => Color::Foreground,
    }
}

#[cfg(test)]
#[path = "tests.rs"]
mod tests;
