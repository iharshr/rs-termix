//! Literal search. The history never changes, so its matches are collected once,
//! from the newest line back, a limited number of lines at a time. Matches on the
//! screen are found again after each change.
use crate::Step;
use alacritty_terminal::{
    grid::{Dimensions, Grid},
    index::{Column, Line as CoreLine, Point as CorePoint},
    term::cell::{Cell as CoreCell, Flags as CellFlags},
};
use std::collections::VecDeque;

pub(crate) const MAX_MATCHES: usize = 10_000;
/// Lines for each step.
const LINES: i64 = 1_000;
/// Rows that are joined to one line at most.
const MAX_JOIN: i64 = 1_000;
const MAX_NEEDLE: usize = 256;

const SPACERS: CellFlags = CellFlags::WIDE_CHAR_SPACER.union(CellFlags::LEADING_WIDE_CHAR_SPACER);

/// Rows by a number that stays with them while output scrolls: `base` is the
/// number of the first row of the screen.
#[derive(Clone, Copy)]
pub(crate) struct Rows<'a> {
    pub(crate) grid: &'a Grid<CoreCell>,
    pub(crate) base: i64,
}

/// Row number and column.
pub(crate) type Place = (i64, u16);

impl Rows<'_> {
    pub(crate) fn top(&self) -> i64 {
        self.base - self.grid.history_size() as i64
    }

    pub(crate) fn bottom(&self) -> i64 {
        self.base + self.grid.screen_lines() as i64 - 1
    }

    pub(crate) fn point(&self, place: Place) -> CorePoint {
        CorePoint::new(
            CoreLine((place.0 - self.base) as i32),
            Column(usize::from(place.1)),
        )
    }

    pub(crate) fn wraps(&self, row: i64) -> bool {
        self.grid[CoreLine((row - self.base) as i32)][self.grid.last_column()]
            .flags
            .contains(CellFlags::WRAPLINE)
    }

    /// First row of the wrapped line that contains `row`, at most `limit` rows up.
    pub(crate) fn line_start(&self, row: i64, limit: i64) -> i64 {
        let end = self.top().max(row - limit);
        let mut start = row;
        while start > end && self.wraps(start - 1) {
            start -= 1;
        }
        start
    }

    /// Reads the wrapped line that starts at `row`, at most `limit` rows. Returns
    /// the row after it. A tab counts as its spaces. Blanks at the end are left out
    /// if the line ends there.
    pub(crate) fn read(
        &self,
        row: i64,
        limit: i64,
        text: &mut Vec<char>,
        places: &mut Vec<Place>,
    ) -> i64 {
        text.clear();
        places.clear();
        let end = self.bottom().min(row + limit - 1);
        let mut row = row;
        loop {
            let line = &self.grid[CoreLine((row - self.base) as i32)];
            for (column, cell) in line.into_iter().enumerate() {
                if cell.flags.intersects(SPACERS) {
                    continue;
                }
                let place = (row, column as u16);
                text.push(if cell.c == '\t' { ' ' } else { cell.c });
                places.push(place);
                for mark in cell.zerowidth().into_iter().flatten() {
                    text.push(*mark);
                    places.push(place);
                }
            }
            row += 1;
            if !self.wraps(row - 1) {
                break;
            }
            if row > end {
                return row;
            }
        }
        let used = text.iter().rposition(|c| *c != ' ').map_or(0, |i| i + 1);
        text.truncate(used);
        places.truncate(used);
        row
    }
}

/// First and last cell of a match.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) struct Match {
    pub(crate) start: Place,
    pub(crate) end: Place,
}

pub(crate) struct Search {
    text: String,
    case: bool,
    needle: Vec<char>,
    sensitive: bool,
    /// Matches in the rows `low..high` of the history.
    old: VecDeque<Match>,
    low: i64,
    high: i64,
    /// Older matches were left out.
    full: bool,
    /// Matches from the first line that reaches into the screen on.
    live: Vec<Match>,
    pub(crate) stale: bool,
    pub(crate) current: Option<Match>,
    /// A step that needs matches that were not collected yet. `None` inside: the
    /// first match, near the bottom of the view.
    wanted: Option<Option<Step>>,
}

fn fold(c: char) -> char {
    if c.is_ascii() {
        return c.to_ascii_lowercase();
    }
    let mut lower = c.to_lowercase();
    match (lower.next(), lower.next()) {
        (Some(one), None) => one,
        _ => c,
    }
}

impl Search {
    pub(crate) fn new(text: &str, case: bool, rows: Rows<'_>) -> Self {
        let sensitive = case || text.chars().any(char::is_uppercase);
        let mut search = Self {
            text: text.to_owned(),
            case,
            needle: text
                .chars()
                .take(MAX_NEEDLE)
                .map(|c| if c == '\t' { ' ' } else { c })
                .map(|c| if sensitive { c } else { fold(c) })
                .collect(),
            sensitive,
            old: VecDeque::new(),
            low: 0,
            high: 0,
            full: false,
            live: Vec::new(),
            stale: true,
            current: None,
            wanted: Some(None),
        };
        search.restart(rows);
        search
    }

    pub(crate) fn same(&self, text: &str, case: bool) -> bool {
        self.text == text && self.case == case
    }

    /// Row numbers changed their meaning: another screen, a resize, a cleared
    /// history.
    pub(crate) fn restart(&mut self, rows: Rows<'_>) {
        self.old.clear();
        self.low = rows.line_start(rows.base, MAX_JOIN);
        self.high = self.low;
        self.full = false;
        self.stale = true;
        self.current = None;
    }

    /// Finds the matches that start in the lines from `from` on until `to` is
    /// reached, but not in the row `end` or after it. Returns the row where the next
    /// scan goes on.
    fn scan(
        &self,
        rows: Rows<'_>,
        from: i64,
        to: i64,
        end: i64,
        mut found: impl FnMut(Match),
    ) -> i64 {
        let (mut text, mut places) = (Vec::new(), Vec::new());
        // A line that is read in parts can have a match across two of them. A
        // character takes at most two cells, and one cell of a row can be left empty.
        let columns = rows.grid.columns() as i64;
        let more = 2 * self.needle.len() as i64 / (columns - 1) + 2;
        let mut row = from;
        while row < to {
            let limit = MAX_JOIN.min(end - row);
            let next = rows.read(row, limit + more, &mut text, &mut places);
            row = next.min(row + limit);
            if !self.sensitive {
                text.iter_mut().for_each(|c| *c = fold(*c));
            }
            let mut at = 0;
            while at + self.needle.len() <= text.len() && places[at].0 < row {
                if text[at..].starts_with(&self.needle) {
                    let end = at + self.needle.len();
                    found(Match {
                        start: places[at],
                        end: places[end - 1],
                    });
                    at = end;
                } else {
                    at += 1;
                }
            }
        }
        row
    }

    /// Drops what left the history and looks at the screen again if it changed.
    pub(crate) fn refresh(&mut self, rows: Rows<'_>) {
        let top = rows.top();
        while self.old.front().is_some_and(|m| m.start.0 < top) {
            self.old.pop_front();
        }
        self.low = self.low.max(top);
        self.high = self.high.max(self.low);
        if self.current.is_some_and(|m| m.start.0 < top) {
            self.current = None;
        }
        if !std::mem::take(&mut self.stale) {
            return;
        }
        let from = rows.line_start(rows.base, MAX_JOIN);
        let mut live = std::mem::take(&mut self.live);
        live.clear();
        let end = rows.bottom() + 1;
        self.scan(rows, from, end, end, |m| live.push(m));
        self.live = live;
        if self
            .current
            .is_some_and(|m| m.start.0 >= from && self.live.binary_search(&m).is_err())
        {
            self.current = None;
        }
    }

    /// Collects matches from the next lines of the history. `true`: all done.
    pub(crate) fn advance(&mut self, rows: Rows<'_>) -> bool {
        self.refresh(rows);
        let live = rows.line_start(rows.base, MAX_JOIN);
        if self.high < live {
            // Lines that left the screen.
            let mut found = Vec::new();
            let end = (self.high + LINES).min(live);
            self.high = self.scan(rows, self.high, end, live, |m| found.push(m));
            self.old.extend(found);
            while self.old.len() > MAX_MATCHES {
                self.old.pop_front();
                self.full = true;
            }
        } else if self.low > rows.top() && !self.full {
            let from = rows.line_start((self.low - LINES).max(rows.top()), MAX_JOIN);
            let mut found = Vec::new();
            self.scan(rows, from, self.low, self.low, |m| found.push(m));
            self.low = from;
            for m in found.into_iter().rev() {
                if self.old.len() == MAX_MATCHES {
                    self.full = true;
                    break;
                }
                self.old.push_front(m);
            }
        }
        self.high >= live && (self.low <= rows.top() || self.full)
    }

    /// All matches known so far, oldest first.
    fn all(&self) -> impl DoubleEndedIterator<Item = Match> + '_ {
        self.old.iter().chain(&self.live).copied()
    }

    pub(crate) fn request(&mut self, step: Step) {
        self.wanted = Some(Some(step));
    }

    /// Moves to the match that was asked for, if it is known. `view_end` is the
    /// last visible row, `done` tells that no more matches will come.
    pub(crate) fn settle(&mut self, view_end: i64, done: bool) -> Option<Match> {
        let step = self.wanted?;
        let near = || self.all().rfind(|m| m.start.0 <= view_end);
        let first = || done.then(|| self.all().next()).flatten();
        let target = match (step, self.current) {
            (None, _) | (_, None) => near().or_else(first),
            (Some(Step::Next), Some(current)) => {
                let after = self.old.partition_point(|m| *m <= current);
                let live = self.live.partition_point(|m| *m <= current);
                self.old
                    .get(after)
                    .or_else(|| self.live.get(live))
                    .copied()
                    .or_else(first)
            }
            (Some(Step::Previous), Some(current)) => {
                let live = self.live.partition_point(|m| *m < current);
                let before = self.old.partition_point(|m| *m < current);
                let older = match live.checked_sub(1) {
                    Some(index) => self.live.get(index),
                    None => before.checked_sub(1).and_then(|index| self.old.get(index)),
                };
                older
                    .copied()
                    .or_else(|| done.then(|| self.all().next_back()).flatten())
            }
        };
        if target.is_some() {
            self.current = target;
            self.wanted = None;
        } else if done {
            self.wanted = None;
        }
        target
    }

    /// Number of the current match, or 0, and the count.
    pub(crate) fn found(&self) -> (usize, usize) {
        let count = (self.old.len() + self.live.len()).min(MAX_MATCHES);
        let index = self.current.map_or(0, |current| {
            if let Ok(index) = self.old.binary_search(&current) {
                index + 1
            } else if let Ok(index) = self.live.binary_search(&current) {
                self.old.len() + index + 1
            } else {
                0
            }
        });
        (index.min(count), count)
    }

    /// Matches that touch the rows `first..=last`.
    pub(crate) fn within(&self, first: i64, last: i64) -> impl Iterator<Item = Match> + '_ {
        let from = self.old.partition_point(|m| m.end.0 < first);
        self.old
            .range(from..)
            .chain(&self.live)
            .copied()
            .skip_while(move |m| m.end.0 < first)
            .take_while(move |m| m.start.0 <= last)
    }

    #[cfg(test)]
    pub(crate) fn stored(&self) -> usize {
        self.old.len() + self.live.len()
    }
}
